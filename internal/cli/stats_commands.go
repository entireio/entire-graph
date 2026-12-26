package cli

import (
	"context"
	"encoding/json"
	"path/filepath"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
)

type codexBatch struct {
	commands []string
	// Other output may be mixed into this invocation, even if only one
	// command was classifiable (e.g. a computed sibling or an echo).
	ambiguous   bool
	conditional bool
}

// Interpret only the arguments of a normalized tool call. Neither the
// wrapper nor any fragment of the shell command is ever evaluated.
func codexCommands(ctx context.Context, name string, input json.RawMessage, cwd string) (codexBatch, string) {
	if len(input) > transcriptMaxLineBytes {
		return codexBatch{}, cwd
	}
	var args struct {
		Cmd                  string
		Command              json.RawMessage
		Code, Input, Workdir string
	}
	_ = json.Unmarshal(input, &args)
	if args.Workdir != "" {
		if filepath.IsAbs(args.Workdir) {
			cwd = args.Workdir
		} else {
			cwd = filepath.Join(cwd, args.Workdir)
		}
	}
	var batch codexBatch
	var scripts []sem.WrappedScript
	switch name {
	case "exec_command", "functions.exec_command", "Bash", "shell", "shell_command", "local_shell":
		command := args.Cmd
		if command == "" && json.Unmarshal(args.Command, &command) != nil {
			var words []string
			if json.Unmarshal(args.Command, &words) == nil {
				command = shellScriptArg(words)
				if command == "" {
					for i, word := range words {
						words[i] = "'" + strings.ReplaceAll(word, "'", "'\\''") + "'"
					}
					command = strings.Join(words, " ")
				}
			}
		}
		scripts = []sem.WrappedScript{{Script: command}}
	case "exec", "functions.exec":
		script := args.Input
		if script == "" {
			script = args.Code
		}
		if script == "" {
			_ = json.Unmarshal(input, &script)
		}
		scripts, batch.ambiguous = sem.WrappedShellScripts(ctx, script)
	}
	for _, script := range scripts {
		var dirPrefix string
		if script.Workdir != "" {
			// The wrapped call runs in its own directory. Price it as a
			// literal cd before the script, which the root logic resolves
			// against the outer working directory.
			dirPrefix = "cd '" + strings.ReplaceAll(script.Workdir, "'", "'\\''") + "'; "
		}
		batch.shellBatchIn(ctx, script.Script, 0, dirPrefix)
	}
	return batch, cwd
}

// A literal shell -c argument is itself a script. An arbitrary argv list is
// not one: a quoted separator passed to a program must remain data.
func shellScriptArg(words []string) string {
	if len(words) < 3 {
		return ""
	}
	switch filepath.Base(words[0]) {
	case "sh", "bash", "zsh", "dash":
		if strings.HasPrefix(words[1], "-") && strings.HasSuffix(words[1], "c") {
			return words[2]
		}
	}
	return ""
}

// Reuse the stats classifiers for each pipeline head. Keep redirects
// attached so writes and heredoc producers stay excluded. Only the first
// side of && and || is unconditional.
func (b *codexBatch) shellBatch(ctx context.Context, script string, depth int) {
	b.shellBatchIn(ctx, script, depth, "")
}

func (b *codexBatch) shellBatchIn(ctx context.Context, script string, depth int, dirPrefix string) {
	var stop, errexit, unconfirmed bool
	// The end of the first statement that may have stopped the script.
	var unconfirmedFrom uint32
	ambiguous := sem.WalkShellStages(ctx, script, func(cmd sem.ShellStage) bool {
		if stop {
			return false
		}
		stage := cmd.Source
		if !unconfirmed && cmd.Fallible && (cmd.Conditional || cmd.Unvisited) {
			// The last command of a list, or one in a branch or loop body,
			// may fail under errexit or exit, and stop the script without
			// being counted itself.
			switch shellCommandWord(stage) {
			case "set", "true", ":":
				unconfirmed = cmd.Exits && !cmd.Subshell
			default:
				unconfirmed = errexit || (cmd.Exits && !cmd.Subshell)
			}
			unconfirmedFrom = cmd.End
		}
		if cmd.Unvisited {
			return false
		}
		if cmd.Conditional || (unconfirmed && cmd.Start >= unconfirmedFrom) {
			// Keep unsplit output visible without assuming that the shell
			// took a short-circuit branch or continued after a fallible
			// command under errexit, at any depth. The output may hold the
			// dropped stage's output, so no kept command may claim all of it.
			if _, ok := graphVerbFromCommand(stage); ok || isExploringShellCommand(stage) {
				b.conditional = true
			}
			if !silentShellCommand(shellCommandWord(stage)) {
				b.ambiguous = true
			}
			return false
		}
		words := shellArgWords(stage)
		// Under pipefail a failing pipeline head also stops the script, so
		// treat it as fallible too rather than assume it succeeded.
		if !unconfirmed && cmd.Fallible && len(words) != 0 {
			// A top-level exit or false under errexit stops the scan below.
			// Nested in a group or subshell, it may end the script instead.
			switch words[0] {
			case "set", "true", ":":
			case "exit", "return":
				// In a subshell, exit ends only that subshell.
				unconfirmed = !cmd.TopLevel && (errexit || !cmd.Subshell)
			case "false":
				unconfirmed = errexit && !cmd.TopLevel
			default:
				unconfirmed = errexit
			}
			unconfirmedFrom = cmd.End
		}
		word := shellCommandWord(cmd.Command)
		if writingShellStage(word, cmd.Command, cmd.StdoutRedirected, cmd.Heredoc) {
			// A heredoc is data, but cat can still print it alongside a
			// subsequent lookup. It must not turn into a located path.
			if !cmd.StdoutRedirected {
				b.ambiguous = true
			}
			return false
		}
		if cmd.StdoutRedirected {
			// The command ran and is counted, but its output went to a
			// file: no delivered bytes are its result.
			b.ambiguous = true
		}
		if _, _, ok := shellDirectoryCommand(words); ok {
			if cmd.TopLevel {
				// Keep the original spelling for graphCallRootFromCommand: it
				// knows which cd targets are literal and which cannot be priced.
				dirPrefix += cmd.Command + "; "
			} else {
				// In a list, group, subshell or pipeline the move may not
				// apply to later commands. A bare pushd has no literal
				// target, so their root becomes unknown instead of wrong.
				dirPrefix += "pushd; "
			}
			return true
		}
		if cmd.TopLevel && len(words) > 0 {
			switch words[0] {
			case "exit", "return":
				stop = true
				return false
			case "set":
				for i, opt := range words[1:] {
					if len(opt) < 2 || (opt[0] != '-' && opt[0] != '+') || opt == "--" {
						break
					}
					if strings.Contains(opt, "e") || (opt[1:] == "o" && i+2 < len(words) && words[i+2] == "errexit") {
						errexit = opt[0] == '-'
					}
				}
			case "false":
				stop = errexit
			}
		}
		if nested := shellScriptArg(words); nested != "" && depth < maxSubstitutionDepth {
			b.shellBatchIn(ctx, nested, depth+1, dirPrefix)
			return false
		}
		// Classify the outer consumer independently. Passing its nested
		// command to the ordinary classifier would bill the latter twice.
		stage = cmd.Outer
		if _, ok := graphVerbFromSegments(stage); ok {
			b.commands = append(b.commands, dirPrefix+stage)
		} else if bashExploreCommands[shellCommandWord(stage)] {
			b.commands = append(b.commands, stage)
		} else if !silentShellCommand(shellCommandWord(stage)) {
			b.ambiguous = true
		}
		return true
	})
	b.ambiguous = b.ambiguous || ambiguous
}

// Builtins that print nothing on their own leave the batch output attributable.
func silentShellCommand(word string) bool {
	switch word {
	case "cd", "set", "true", "false", ":", "exit", "return":
		return true
	}
	return false
}
