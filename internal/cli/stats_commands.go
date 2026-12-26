package cli

import (
	"context"
	"encoding/json"
	"path"
	"path/filepath"
	"slices"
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
	var unattributed bool
	switch name {
	case "exec_command", "functions.exec_command", "Bash", "shell", "shell_command", "local_shell":
		command := args.Cmd
		if command == "" && json.Unmarshal(args.Command, &command) != nil {
			var words []string
			if json.Unmarshal(args.Command, &words) == nil {
				command, unattributed = shellScriptArg(words)
				if command == "" {
					// The words are literal: read them as one simple command.
					for i, word := range words {
						words[i] = argvWord(word)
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
		batch.shellBatchIn(ctx, script.Script, 0, dirPrefix, unattributed || script.Unattributed)
	}
	return batch, cwd
}

// A literal shell -c argument is itself a script. An arbitrary argv list is
// not one: a quoted separator passed to a program must remain data. Other
// options, such as -e or -u, change how the script runs, so its commands
// are unattributed.
func shellScriptArg(words []string) (script string, unattributed bool) {
	if len(words) < 3 {
		return "", false
	}
	switch tool, _ := commandTool(words[0]); tool {
	case "sh", "bash", "zsh", "dash":
		if words[1] == "-c" || words[1] == "-lc" {
			return words[2], false
		}
		if strings.HasPrefix(words[1], "-") && strings.HasSuffix(words[1], "c") {
			return words[2], true
		}
	}
	return "", false
}

// Reuse the stats classifiers for each pipeline head. Keep redirects
// attached so writes and heredoc producers stay excluded. Only a stage of an
// allowed shape is counted; see sem.WalkShellStages.
func (b *codexBatch) shellBatch(ctx context.Context, script string, depth int) {
	b.shellBatchIn(ctx, script, depth, "", false)
}

// shellBatchIn reads one script. unattributed counts none of its commands,
// as for a nested script that runs under options or after expansion.
func (b *codexBatch) shellBatchIn(ctx context.Context, script string, depth int, dirPrefix string, unattributed bool) {
	// Options such as -x print, and what the shell runs is unknown.
	b.ambiguous = b.ambiguous || unattributed
	// A cd in an && list moves the later members of that list, which run
	// only if it did. The statements after the list may run without it.
	listStatement, listPrefix := -1, ""
	prefixFor := func(cmd sem.ShellStage) string {
		if cmd.Statement == listStatement {
			return listPrefix
		}
		return dirPrefix
	}
	ambiguous := sem.WalkShellStages(ctx, script, func(cmd sem.ShellStage) bool {
		stage := cmd.Source
		// A wrapper such as time, env, sudo or timeout may print, move or not run
		// the command it wraps.
		// The text classifiers below must read the command the shell runs:
		// a quoted or optional name, or one they skip, is not counted.
		tool, literal := commandTool(cmd.Name)
		if unattributed || !cmd.Attributed || !literal || commandPrefixes[tool] || tool == "timeout" || tool != shellCommandWord(cmd.Command) ||
			strings.HasPrefix(cmd.Name, "-") || !textFilters(cmd.Pipe) {
			// The command may not have run, or not as written. Keep the
			// output visible without counting a call or pricing a result.
			for _, part := range append([]sem.ShellStage{cmd}, cmd.Pipe...) {
				words := strings.Join(append([]string{part.Name}, part.Args...), " ")
				if _, ok := graphVerbFromCommand(words); ok || isExploringShellCommand(words) {
					b.conditional = true
				}
			}
			// Only a neutral true, : or cd under its own name prints nothing:
			// cd -, "cd", ./true or env true may.
			if len(cmd.Pipe) > 0 || !cmd.Neutral() || !silentShellCommand(cmd.Name) {
				b.ambiguous = true
			}
			// A command run through exec, eval or a nested shell is a
			// possible call too, read as unattributed.
			args := shellArgWords(strings.Join(cmd.Args, " "))
			inner, _ := shellScriptArg(append([]string{cmd.Name}, args...))
			if cmd.Name == "exec" || cmd.Name == "eval" {
				inner = strings.Join(args, " ")
			}
			if inner != "" && depth < maxSubstitutionDepth {
				b.shellBatchIn(ctx, inner, depth+1, prefixFor(cmd), true)
			}
			return false
		}
		words := shellArgWords(stage)
		word := shellCommandWord(cmd.Command)
		if writingShellStage(word, cmd.Command, cmd.StdoutRedirected, cmd.Heredoc) {
			// A write is not a located path. Its target may still be the
			// agent's own output, such as /dev/stdout, so it is not priced.
			b.ambiguous = true
			return false
		}
		switch cmd.Name {
		case "cd", "pushd", "popd":
			if cmd.Name == "cd" && cmd.TopLevel {
				// Keep the original spelling for graphCallRootFromCommand: it
				// knows which cd targets are literal and which cannot be priced.
				dirPrefix += cmd.Command + "; "
			} else {
				if cmd.Statement != listStatement {
					listStatement, listPrefix = cmd.Statement, dirPrefix
				}
				if cmd.Name == "cd" && cmd.Neutral() {
					listPrefix += cmd.Command + "; "
				} else {
					listPrefix += "pushd; "
				}
				// The statements after the list may run without the move,
				// and popd has no literal target, so their root becomes
				// unknown instead of wrong. pushd and popd print the stack.
				dirPrefix += "pushd; "
			}
			// pushd, popd and a cd that is not neutral, such as cd -, print.
			b.ambiguous = b.ambiguous || cmd.Name != "cd" || !cmd.Neutral()
			return true
		}
		if cmd.Heredoc {
			// The text classifiers cannot tell a here-document body from
			// commands, so they read the command without it.
			stage, words = cmd.Command, shellArgWords(cmd.Command)
		}
		if strings.ContainsRune(stage, '\n') || len(splitShellSegments(cmd.Command)) != 1 {
			// The text classifiers must read the one command the parser
			// found: a word across lines may split differently for them.
			if _, ok := graphVerbFromCommand(cmd.Name + " " + strings.Join(cmd.Args, " ")); ok || bashExploreCommands[tool] {
				b.conditional = true
			}
			b.ambiguous = true
			return false
		}
		if nested, options := shellScriptArg(words); nested != "" && depth < maxSubstitutionDepth {
			if cmd.StdoutRedirected {
				b.ambiguous = true
			}
			for _, arg := range cmd.Args {
				// The outer shell expands a variable outside single quotes
				// before the nested script is read.
				if strings.Contains(arg, "$") && !(len(arg) > 1 && arg[0] == '\'' && strings.IndexByte(arg[1:], '\'') == len(arg)-2) {
					options = true
					break
				}
			}
			b.shellBatchIn(ctx, nested, depth+1, prefixFor(cmd), unattributed || options)
			return false
		}
		reader := true
		if _, ok := graphVerbFromSegments(stage); ok {
			for i, arg := range cmd.Args {
				// The words that select the lookup must be unquoted, as the
				// text classifiers split at every space inside quotes.
				if i < 2 && strings.ContainsAny(arg, "'\"\\") {
					b.conditional, b.ambiguous = true, true
					return false
				}
				// An unquoted glob that matches nothing, or a leading =, stops
				// zsh before the lookup runs.
				if zshStops(arg) {
					b.conditional, b.ambiguous = true, true
					return false
				}
			}
			// The text classifiers read the root from the words: without the
			// redirects, whose targets they could take for --repo.
			prefix, recorded := prefixFor(cmd), append([]string{cmd.Name}, cmd.Args...)
			// The root logic reads the words unquoted, so judge them that way.
			unquoted := shellArgWords(strings.Join(cmd.Args, " "))
			for i, arg := range unquoted {
				// A variable may expand to --repo, and a home directory in
				// --repo is not literal: either leaves the root unknown.
				repo, ok := strings.CutPrefix(arg, "--repo=")
				if arg == "--repo" && i+1 < len(unquoted) {
					repo, ok = unquoted[i+1], true
				}
				if strings.Contains(arg, "$") || ok && (strings.Contains(repo, "$") || strings.HasPrefix(repo, "~")) {
					// A literal --repo beside it would still name a root, so
					// none is recorded.
					prefix, recorded = prefix+"pushd; ", withoutRepo(cmd.Name, unquoted)
					break
				}
			}
			b.commands = append(b.commands, prefix+strings.Join(recorded, " "))
		} else if bashExploreCommands[shellCommandWord(stage)] {
			b.commands = append(b.commands, stage)
		} else {
			reader = false
		}
		// A counted command whose output went to a file delivered no
		// bytes of its result, and any other command may have printed.
		if (reader && cmd.StdoutRedirected) || (!reader && !silentShellCommand(cmd.Name)) {
			b.ambiguous = true
		}
		return reader
	})
	b.ambiguous = b.ambiguous || ambiguous
}

// textFilters reports later pipeline stages that only reshape the text of
// the stage before them: head or tail with a count, and grep with options
// that only select lines and one pattern. A filter that may read a file,
// run a command or write is not one.
func textFilters(pipe []sem.ShellStage) bool {
	for _, stage := range pipe {
		// A redirect of the filter's own may replace the piped input.
		// An assignment such as GREP_OPTIONS=-n changes what the filter does.
		tool, literal := commandTool(stage.Name)
		if stage.Redirected || !literal || tool != shellCommandWord(stage.Command) || !strings.HasPrefix(stage.Command, stage.Name) {
			return false
		}
		switch tool {
		case "head", "tail":
			for i, arg := range stage.Args {
				value := i > 0 && (stage.Args[i-1] == "-n" || stage.Args[i-1] == "-c")
				switch {
				case arg == "-n" || arg == "-c":
				case value:
					if !digits(strings.TrimPrefix(arg, "+")) {
						return false
					}
				case strings.HasPrefix(arg, "-n") || strings.HasPrefix(arg, "-c"):
					if !digits(strings.TrimPrefix(arg[2:], "+")) {
						return false
					}
				case !strings.HasPrefix(arg, "-") || !digits(arg[1:]):
					return false
				}
			}
		case "grep":
			patterns := 0
			for _, arg := range stage.Args {
				// A glob or brace word may expand into a file operand.
				if arg != "" && arg[0] != '\'' && arg[0] != '"' && strings.ContainsAny(arg, "*?[{") {
					return false
				}
				// A quoted word may still reach grep as an option, and an
				// expanded one may split into a file operand.
				if bare := strings.TrimLeft(arg, "\"'\\"); strings.ContainsRune(arg, '$') || bare != arg && (bare == "" || bare[0] == '-') {
					return false
				}
				switch {
				case len(arg) > 1 && arg[0] == '-' && arg[1] != '-':
					// Options that add or reshape bytes, such as -n or -c,
					// would put bytes the lookup never wrote into its result.
					if strings.Trim(arg[1:], "iEFvwxs") != "" {
						return false
					}
				case strings.HasPrefix(arg, "--"):
					return false
				default:
					patterns++
				}
			}
			if patterns != 1 {
				return false
			}
		default:
			return false
		}
	}
	return true
}

// commandTool is the tool a command name runs: the name itself, or the last
// component of a literal absolute path. A name with a quote or an expansion,
// a relative path, which may name any script, a path through .. and one
// ending in / name no tool.
func commandTool(name string) (string, bool) {
	if name == "" || strings.ContainsAny(name, "'\"\\$`*?[{~=") || strings.HasSuffix(name, "/") ||
		strings.Contains(name, "/") && (!strings.HasPrefix(name, "/") || slices.Contains(strings.Split(name, "/"), "..")) {
		return "", false
	}
	return path.Base(name), true
}

// argvWord spells one word of an argument list for the shell parser: bare
// when no character of it is special there, otherwise single-quoted.
func argvWord(word string) string {
	if word != "" && strings.Trim(word, "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-./:,+@%") == "" {
		return word
	}
	return "'" + strings.ReplaceAll(word, "'", "'\\''") + "'"
}

// withoutRepo is a lookup's words, quoted again, without any --repo.
func withoutRepo(name string, words []string) []string {
	out := []string{name}
	for i := 0; i < len(words); i++ {
		switch {
		case words[i] == "--repo":
			i++
		case strings.HasPrefix(words[i], "--repo="):
		default:
			out = append(out, "'"+strings.ReplaceAll(words[i], "'", "'\\''")+"'")
		}
	}
	return out
}

// zshStops reports a word with a leading = or an unquoted glob character,
// which stop zsh when they match nothing, or a brace, which expands into
// several words.
func zshStops(word string) bool {
	runes := []rune(word)
	quoted := shellQuoteMask(runes)
	for i, r := range runes {
		if !quoted[i] && (r == '*' || r == '?' || r == '[' || r == '{' || i == 0 && r == '=') {
			return true
		}
	}
	return false
}

func digits(s string) bool {
	return s != "" && strings.Trim(s, "0123456789") == ""
}

// Builtins that print nothing on their own leave the batch output attributable.
func silentShellCommand(word string) bool {
	switch word {
	case "cd", "true", ":":
		return true
	}
	return false
}
