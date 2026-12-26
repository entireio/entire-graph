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
	var stop bool
	var errexit errexitState
	var skip skipSpan
	ambiguous := sem.WalkShellStages(ctx, script, func(cmd sem.ShellStage) bool {
		if stop {
			return false
		}
		stage := cmd.Source
		branch := cmd.Conditional || cmd.Unvisited
		// A stage after one that may have stopped its shell may not run.
		maybe := branch || skip.covers(cmd.Start)
		level := errexit.at(cmd.Start)
		// A set or cd applies to the later commands of its shell. One that
		// may not have run leaves errexit unknown and the root unknown
		// instead of wrong.
		if branch {
			if cmd.SetsErrexit {
				errexit.set(cmd, errexitMaybe)
			}
			if cmd.ChangesDir {
				dirPrefix += "pushd; "
			}
		} else if on, ok := sem.ErrexitOption(append([]string{cmd.Name}, cmd.Args...)); ok {
			next := errexitOff
			if on {
				next = errexitOn
			}
			if maybe && next != level {
				next = errexitMaybe
			}
			errexit.set(cmd, next)
		}
		level = errexit.at(cmd.Start)
		// A stage that fails under errexit, or exits, may stop its shell
		// without being counted itself: the last command of a list, one in
		// a branch or loop body, or under pipefail a pipeline head. An exit
		// or exec ends its shell even where a short-circuit list guards it.
		// A list ending in a command that cannot fail still gives a subshell
		// its status.
		word := cmd.Name
		switch {
		case branch && cmd.Exits:
			skip.add(errexit.span(cmd, cmd.Fallible, true))
		case word == "set" || word == "true" || word == ":":
			if branch && cmd.Fallible {
				skip.add(errexit.span(cmd, true, false))
			}
		case !branch && (word == "exit" || word == "return" || (word == "exec" && len(cmd.Args) > 0)):
			if cmd.TopLevel && !maybe {
				stop = true
				return false
			}
			skip.add(errexit.span(cmd, cmd.Fallible, true))
		case !branch && word == "false" && cmd.TopLevel && !maybe && level == errexitOn:
			stop = true
			return false
		case cmd.Fallible && (branch || word != ""):
			skip.add(errexit.span(cmd, true, level != errexitOff))
		}
		if cmd.Unvisited {
			return false
		}
		if maybe {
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
		word = shellCommandWord(cmd.Command)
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

// errexitLevel is whether set -e is in effect: errexitMaybe follows a set
// that may not have run.
type errexitLevel uint8

const (
	errexitOff errexitLevel = iota
	errexitMaybe
	errexitOn
)

type errexitScope struct {
	end   uint32
	level errexitLevel
}

// errexitState follows set -e through a script. A subshell inherits the
// setting of its parent, and its own set lasts until its last byte.
type errexitState struct {
	script errexitLevel
	scopes []errexitScope // innermost last
}

func (s *errexitState) at(start uint32) errexitLevel {
	for len(s.scopes) > 0 && s.scopes[len(s.scopes)-1].end <= start {
		s.scopes = s.scopes[:len(s.scopes)-1]
	}
	if n := len(s.scopes); n > 0 {
		return s.scopes[n-1].level
	}
	return s.script
}

func (s *errexitState) set(cmd sem.ShellStage, level errexitLevel) {
	if cmd.ShellEnd == 0 {
		s.script = level
		return
	}
	s.at(cmd.Start)
	if n := len(s.scopes); n > 0 && s.scopes[n-1].end == cmd.ShellEnd {
		s.scopes[n-1].level = level
		return
	}
	s.scopes = append(s.scopes, errexitScope{cmd.ShellEnd, level})
}

// span is what a stage that fails or exits may keep from running: from the
// end of its statement when it stops its own shell, otherwise only past the
// end of that shell, whose status it may still decide. A subshell's failure
// stops each enclosing shell that may run under errexit when propagate says
// no guard stands in between. A subshell without a set of its own shares
// its parent's level. A zero to is the rest of the script; an empty span
// keeps nothing from running.
func (s *errexitState) span(cmd sem.ShellStage, propagate, stops bool) skipSpan {
	from, to := cmd.End, cmd.ShellEnd
	if !stops {
		if to == 0 {
			return skipSpan{}
		}
		from = to
	}
	if propagate && to != 0 {
		for i := len(s.scopes) - 1; i >= 0; i-- {
			if s.scopes[i].end > cmd.ShellEnd && s.scopes[i].level != errexitOff {
				to = s.scopes[i].end
			}
		}
		if s.script != errexitOff {
			to = 0
		}
	}
	if to != 0 && from >= to {
		return skipSpan{}
	}
	return skipSpan{true, from, to}
}

// skipSpan is the stages that may not run because an earlier one may have
// stopped its shell: from up to to, or to the end of the script when to is
// zero. Overlapping spans widen it to cover them all.
type skipSpan struct {
	set      bool
	from, to uint32
}

func (s *skipSpan) add(other skipSpan) {
	switch {
	case !other.set:
	case !s.set:
		*s = other
	default:
		s.from = min(s.from, other.from)
		if s.to != 0 && (other.to == 0 || other.to > s.to) {
			s.to = other.to
		}
	}
}

// covers reports whether the stage starting at start may not run. The walk
// visits stages in order, so a span it has passed is dropped.
func (s *skipSpan) covers(start uint32) bool {
	if s.set && s.to != 0 && start >= s.to {
		*s = skipSpan{}
	}
	return s.set && start >= s.from
}

// Builtins that print nothing on their own leave the batch output attributable.
func silentShellCommand(word string) bool {
	switch word {
	case "cd", "set", "true", "false", ":", "exit", "return":
		return true
	}
	return false
}
