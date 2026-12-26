package sem

import (
	"bytes"
	"context"
	"strconv"
	"strings"

	sitter "github.com/smacker/go-tree-sitter"
	"github.com/smacker/go-tree-sitter/bash"
	"github.com/smacker/go-tree-sitter/javascript"
)

// Restrict traversal to unconditional syntax. In particular, neither
// branches, loop bodies nor function definitions prove that a tool ran.
func commandSyntax(ctx context.Context, script string, lang *sitter.Language, visit func(*sitter.Node, []byte) bool) {
	tree, source := parseScript(ctx, script, lang)
	if tree == nil {
		return
	}
	defer tree.Close()
	walkCommandSyntax(ctx, tree.RootNode(), source, visit)
}

func parseScript(ctx context.Context, script string, lang *sitter.Language) (*sitter.Tree, []byte) {
	if ctx.Err() != nil || script == "" {
		return nil, nil
	}
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(lang)
	source := []byte(script)
	tree, err := parser.ParseCtx(ctx, nil, source)
	if err != nil {
		return nil, nil
	}
	return tree, source
}

func walkCommandSyntax(ctx context.Context, root *sitter.Node, source []byte, visit func(*sitter.Node, []byte) bool) {
	stack := []*sitter.Node{root}
	for len(stack) > 0 && ctx.Err() == nil {
		node := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		if node.IsError() || !visit(node, source) {
			continue
		}
		for i := int(node.NamedChildCount()) - 1; i >= 0; i-- {
			stack = append(stack, node.NamedChild(i))
		}
	}
}

// ShellStage is a simple command of a shell script.
type ShellStage struct {
	// Source is the command with its own redirects and Command the command
	// without them.
	Source, Command string
	// Name is the command name after any builtin or command prefix, and Args
	// are its words other than redirects.
	Name string
	Args []string
	// Pipe holds the later stages of a pipeline the stage leads.
	Pipe []ShellStage
	// StdoutRedirected sends standard output to a file rather than to the
	// agent, through this command's own redirect or an enclosing one.
	StdoutRedirected bool
	// Heredoc feeds the command a here-document.
	Heredoc bool
	// TopLevel is a statement of the script itself, outside any list or
	// pipeline, so a directory change applies to the statements after it.
	TopLevel bool
	// Attributed is a stage of an allowed shape (see WalkShellStages): it
	// runs whenever the script runs.
	Attributed bool
	// Statement is the index of the top-level statement holding the stage.
	Statement int
	// Redirected reports a redirect of the command's own, here-strings
	// included.
	Redirected bool
	// assigns reports environment assignments of the command's own.
	assigns bool
}

// shellStateCommands can change whether, where or how later commands run.
var shellStateCommands = map[string]bool{
	"set": true, "trap": true, "exec": true, "eval": true, "source": true, ".": true,
	"exit": true, "return": true, "alias": true, "shopt": true, "coproc": true,
	// A reserved word the parser leaves as a command name is a syntax
	// error to the shell, which then runs nothing.
	"{": true, "}": true, "if": true, "then": true, "elif": true, "else": true, "fi": true,
	"case": true, "esac": true, "for": true, "select": true, "while": true, "until": true,
	"do": true, "done": true, "in": true, "function": true, "[[": true, "]]": true,
}

// WalkShellStages visits the simple commands of a script in order and
// decides from an allow-list of shapes which ones certainly ran, instead of
// modelling what the shell does. A stage is Attributed when it is a simple
// command of plain words (literals and simple variables) with its own
// redirects, optionally piped into more such commands, that is a statement
// of the script or a member of a list at the top level. Every other list
// member must be neutral, those before it joined by &&, and every statement
// before it neutral or a stage that visit accepted by returning true.
// Neutral are cd, pushd and popd, echo and printf with a redirect, true and
// :, and as a statement of its own an export of plain values. A parse
// error, a function definition, a compound command or a shell-state
// command anywhere leaves every stage unattributed, as does
// any other statement before it. Unattributed stages are visited too, also
// in compound commands, function bodies and substitutions. The result flags
// output that may come from a command no attributed stage stands for.
func WalkShellStages(ctx context.Context, script string, visit func(ShellStage) bool) (ambiguous bool) {
	tree, src := parseScript(ctx, script, bash.GetLanguage())
	if tree == nil {
		return false
	}
	defer tree.Close()
	root := tree.RootNode()
	// The parser skips a carriage return or other control character that
	// the shell keeps as part of a word.
	clean := !root.HasError() && !shellState(ctx, root, src) && !strings.ContainsFunc(script, func(r rune) bool {
		return r < 0x20 && r != '\n' && r != '\t'
	})
	for i := 0; i < int(root.NamedChildCount()) && ctx.Err() == nil; i++ {
		n := root.NamedChild(i)
		if n.Type() == "comment" {
			continue
		}
		if clean && !background(n) {
			statement := i
			if keep, ok := attributedStatement(n, src, func(stage ShellStage) bool {
				stage.Statement = statement
				return visit(stage)
			}); ok {
				clean = keep
				continue
			}
		}
		clean, ambiguous = false, true
		walkCommandSyntax(ctx, n, src, func(node *sitter.Node, src []byte) bool {
			if node.Type() == "command" && !pipeTail(node) {
				stage := shellStage(node, src)
				stage.Statement = i
				visit(stage)
			}
			return true
		})
	}
	return ambiguous
}

// attributedStatement visits a top-level statement of an allowed shape. ok
// is false, with nothing visited, for any other shape. keep reports that
// the statements after it stay attributable.
func attributedStatement(n *sitter.Node, src []byte, visit func(ShellStage) bool) (keep, ok bool) {
	switch n.Type() {
	case "declaration_command":
		ok = n.ChildCount() > 1 && n.Child(0).Type() == "export"
		for i := 0; i < int(n.NamedChildCount()) && ok; i++ {
			// CDPATH changes where a later cd goes and makes it print, and
			// GREP_OPTIONS what a grep filter writes.
			assignment := n.NamedChild(i)
			name := assignment.ChildByFieldName("name")
			ok = assignment.Type() == "variable_assignment" && plainWords(assignment, src) &&
				name != nil && name.Content(src) != "CDPATH" && name.Content(src) != "GREP_OPTIONS"
		}
		return ok, ok
	case "list":
		var stages []ShellStage
		var ands []bool
		for m := n; ; m = m.NamedChild(0) {
			if m.Type() != "list" {
				stage, ok := simpleStage(m, src)
				if !ok {
					return false, false
				}
				stages = append(stages, stage)
				break
			}
			stage, ok := simpleStage(m.NamedChild(1), src)
			if !ok || m.NamedChildCount() != 2 {
				return false, false
			}
			stages, ands = append(stages, stage), append(ands, m.Child(1).Type() == "&&")
		}
		// Every member but one must be neutral.
		others := 0
		for _, stage := range stages {
			if !neutral(stage) {
				others++
			}
		}
		keep, reached := true, others <= 1
		for i := len(stages) - 1; i >= 0; i-- {
			stage := stages[i]
			stage.Attributed = reached
			accepted := visit(stage)
			switch {
			case neutral(stage) && (stage.Attributed || !directoryCommand(stage.Name)):
			case stage.Attributed && accepted && !directoryCommand(stage.Name):
				reached = false
			default:
				keep, reached = false, false
			}
			if i > 0 && !ands[i-1] {
				reached = false
			}
		}
		return keep, true
	}
	stage, ok := simpleStage(n, src)
	if !ok {
		return false, false
	}
	stage.Attributed, stage.TopLevel = true, len(stage.Pipe) == 0
	accepted := visit(stage)
	return neutral(stage) || accepted && !directoryCommand(stage.Name), true
}

// Neutral reports a stage that cannot change whether a later command runs
// or what it prints, apart from the directory.
func (s ShellStage) Neutral() bool {
	return neutral(s)
}

func directoryCommand(name string) bool {
	return name == "cd" || name == "pushd" || name == "popd"
}

// neutral commands cannot change whether a later command runs or what it
// prints, apart from the directory, which the caller follows.
func neutral(s ShellStage) bool {
	// A builtin or command prefix hides the name from the text classifiers.
	if len(s.Pipe) != 0 || !strings.HasPrefix(strings.TrimLeft(s.Command, " \t"), s.Name) && !s.assigns {
		return false
	}
	switch s.Name {
	case "true", ":":
		return true
	case "echo", "printf":
		// printf -v assigns a variable.
		return s.Redirected && (s.Name == "echo" || len(s.Args) == 0 || !strings.HasPrefix(strings.TrimLeft(s.Args[0], "'\"\\"), "-"))
	case "cd":
		// One unquoted literal target without a glob: cd -, a CDPATH
		// assignment and a home directory print or move elsewhere.
		return !s.assigns && len(s.Args) == 1 && s.Args[0] != "" &&
			!strings.ContainsAny(s.Args[0], "\"'\\$*?[{") && !strings.ContainsAny(s.Args[0][:1], "-~")
	case "pushd", "popd":
		return !s.assigns
	}
	return false
}

// simpleStage is a command with its own redirects, or a pipeline of them,
// made of plain words only.
func simpleStage(n *sitter.Node, src []byte) (ShellStage, bool) {
	var commands []*sitter.Node
	if n.Type() == "pipeline" {
		for i := 0; i < int(n.NamedChildCount()); i++ {
			commands = append(commands, n.NamedChild(i))
		}
	} else {
		commands = []*sitter.Node{n}
	}
	var stages []ShellStage
	for _, c := range commands {
		statement := c
		if c.Type() == "redirected_statement" {
			c = c.ChildByFieldName("body")
		}
		// A command across lines, by a continuation or a quoted newline, may
		// be read differently by the text classifiers and the root logic.
		if c == nil || c.Type() != "command" || !plainWords(statement, src) || leadingRedirect(c) ||
			strings.ContainsRune(c.Content(src), '\n') {
			return ShellStage{}, false
		}
		stages = append(stages, shellStage(c, src))
	}
	stages[0].Pipe = stages[1:]
	if len(stages[0].Pipe) == 0 {
		stages[0].Pipe = nil
	}
	return stages[0], true
}

// leadingRedirect reports a redirect before the command name, which is not
// a shape stats reads.
func leadingRedirect(c *sitter.Node) bool {
	name := c.ChildByFieldName("name")
	for i := 0; i < int(c.NamedChildCount()); i++ {
		child := c.NamedChild(i)
		if name != nil && child.StartByte() >= name.StartByte() {
			break
		}
		if strings.HasSuffix(child.Type(), "redirect") {
			return true
		}
	}
	return false
}

// plainWords accepts a command with its own redirects made of literals,
// simple variables and redirects only: nothing that runs or computes, no
// substitution, arithmetic, parameter operator or command joined inside a
// here-document redirect, and no escape the text classifiers may read
// differently: an ANSI-C string or an unquoted backslash.
func plainWords(statement *sitter.Node, src []byte) bool {
	if misreadDescriptor(statement) {
		return false
	}
	return plainParts(statement, src)
}

// misreadDescriptor reports a number that touches the redirect after it,
// as in 0</dev/null: the parser reads it as an argument, while the shell
// reads it as the descriptor of that redirect.
func misreadDescriptor(statement *sitter.Node) bool {
	redirects := map[uint32]bool{}
	var numbers []uint32
	var walk func(*sitter.Node)
	walk = func(n *sitter.Node) {
		switch {
		case strings.HasSuffix(n.Type(), "redirect"):
			redirects[n.StartByte()] = true
		case n.Type() == "number":
			numbers = append(numbers, n.EndByte())
		}
		for i := 0; i < int(n.NamedChildCount()); i++ {
			walk(n.NamedChild(i))
		}
	}
	walk(statement)
	for _, end := range numbers {
		if redirects[end] {
			return true
		}
	}
	return false
}

func plainParts(statement *sitter.Node, src []byte) bool {
	for i := 0; i < int(statement.NamedChildCount()); i++ {
		child := statement.NamedChild(i)
		if statement.Type() == "redirected_statement" && child.Type() == "command" && child.StartByte() == statement.StartByte() {
			if !plainParts(child, src) {
				return false
			}
		} else if !plainWord(child, src) {
			return false
		}
	}
	return true
}

// heredocEnds reports a here-document whose end line is its delimiter
// alone, after tabs only for <<-, as the shell requires. The parser also
// ends one at an indented or longer line.
func heredocEnds(n *sitter.Node, src []byte) bool {
	var start, end *sitter.Node
	for i := 0; i < int(n.NamedChildCount()); i++ {
		switch child := n.NamedChild(i); child.Type() {
		case "heredoc_start":
			start = child
		case "heredoc_end":
			end = child
		}
	}
	if start == nil || end == nil {
		return false
	}
	from := bytes.LastIndexByte(src[:end.StartByte()], '\n') + 1
	to := len(src)
	if i := bytes.IndexByte(src[end.StartByte():], '\n'); i >= 0 {
		to = int(end.StartByte()) + i
	}
	line := string(src[from:to])
	if n.ChildCount() > 0 && n.Child(0).Type() == "<<-" {
		line = strings.TrimLeft(line, "\t")
	}
	return line == strings.Trim(start.Content(src), "'\"\\")
}

func plainWord(n *sitter.Node, src []byte) bool {
	switch n.Type() {
	case "heredoc_redirect":
		// A redirect inside it would hide where the output goes.
		// Words or redirects after its start would hide arguments or where
		// the output goes.
		for i := 0; i < int(n.NamedChildCount()); i++ {
			switch n.NamedChild(i).Type() {
			case "heredoc_start", "heredoc_body", "heredoc_end":
			default:
				return false
			}
		}
		if !heredocEnds(n, src) {
			return false
		}
		// With an unquoted delimiter the shell expands the body, and the
		// parser shows no node for a backtick substitution in it.
		for i := 0; i < int(n.NamedChildCount()); i++ {
			child := n.NamedChild(i)
			if child.Type() == "heredoc_start" && strings.ContainsAny(child.Content(src), "'\"\\") {
				break
			}
			if child.Type() == "heredoc_body" && strings.ContainsAny(child.Content(src), "`$\\") {
				return false
			}
		}
	case "file_redirect":
		// The parser reads words after a redirect as more destinations,
		// where the shell passes them to the command.
		// A brace or glob target may expand to several words, and the shell
		// then refuses to run the command.
		destinations := 0
		for i := 0; i < int(n.NamedChildCount()); i++ {
			if child := n.NamedChild(i); child.Type() != "file_descriptor" {
				destinations++
				// zsh also expands a leading = to a command path, and a
				// variable may expand to no word, several or a missing path.
				if target := child.Content(src); strings.Contains(target, "$") || child.Type() != "raw_string" && child.Type() != "string" && (strings.ContainsAny(target, "*?[{") || strings.HasPrefix(target, "=")) {
					return false
				}
			}
		}
		if destinations > 1 {
			return false
		}
		// A duplicate of a descriptor other than 1 or 2, or a closed one,
		// may fail or lose the output.
		descriptor, operator, destination := redirectParts(n, src)
		switch {
		case operator == "<&" || operator == "<&-" || operator == ">&-" || operator == "<>":
			// An input duplicate or a read-write open can replace standard
			// output too, and a closed descriptor loses it.
			return false
		case operator == "<" && descriptor != "" && descriptor != "0":
			return false
		case operator == ">&":
			fd := strings.TrimLeft(destination, "0")
			if destination == "" || destination == "-" || digits(destination) && fd != "1" && fd != "2" {
				return false
			}
		}
	case "expansion":
		// Only ${NAME}: an operator such as ${NAME:?} can stop the shell.
		name := n.NamedChild(0)
		return n.NamedChildCount() == 1 && strings.HasSuffix(name.Type(), "variable_name") &&
			n.EndByte()-n.StartByte() == name.EndByte()-name.StartByte()+3
	case "word":
		// An unquoted backslash may escape a separator the text classifiers
		// would split at.
		if strings.ContainsRune(n.Content(src), '\\') {
			return false
		}
	case "command_name", "number", "raw_string", "string", "string_content", "concatenation", "simple_expansion", "variable_name",
		"special_variable_name", "variable_assignment", "file_descriptor",
		"heredoc_start", "heredoc_body", "heredoc_content", "heredoc_end":
	default:
		return false
	}
	for i := 0; i < int(n.NamedChildCount()); i++ {
		if !plainWord(n.NamedChild(i), src) {
			return false
		}
	}
	return true
}

func shellStage(n *sitter.Node, src []byte) ShellStage {
	stage := ShellStage{Source: n.Content(src), Command: n.Content(src)}
	stage.Name, stage.Args = commandWords(n, src)
	stage.assigns = hasChildType(n, "variable_assignment")
	stage.Redirected = hasChildType(n, "herestring_redirect") || hasChildType(n, "file_redirect")
	if parent := n.Parent(); parent != nil && parent.Type() == "redirected_statement" {
		stage.Source, stage.Redirected = parent.Content(src), true
		stage.Heredoc = hasChildType(parent, "heredoc_redirect")
	}
	stage.StdoutRedirected = stdoutRedirected(n, src)
	return stage
}

// pipeTail reports a command after the first stage of its pipeline, which
// only reshapes the output of the stage before it.
func pipeTail(n *sitter.Node) bool {
	if up := n.Parent(); up != nil && up.Type() == "redirected_statement" {
		n = up
	}
	up := n.Parent()
	return up != nil && up.Type() == "pipeline" && up.NamedChild(0).StartByte() != n.StartByte()
}

// strayCaseEnd reports a ;; outside a case item, which the parser accepts
// and the shell rejects with the whole script.
func strayCaseEnd(n *sitter.Node) bool {
	for i := 0; i < int(n.ChildCount()); i++ {
		child := n.Child(i)
		if child.Type() == ";;" && n.Type() != "case_item" || strayCaseEnd(child) {
			return true
		}
	}
	return false
}

// shellState reports a function definition, a compound command or a
// shell-state command.
func shellState(ctx context.Context, root *sitter.Node, src []byte) (found bool) {
	if strayCaseEnd(root) {
		return true
	}
	walkCommandSyntax(ctx, root, src, func(n *sitter.Node, src []byte) bool {
		switch n.Type() {
		case "function_definition", "if_statement", "while_statement", "for_statement",
			"c_style_for_statement", "case_statement", "compound_statement", "subshell":
			// The parser accepts compound commands the shell rejects with
			// the whole script, such as an empty body.
			found = true
		case "command":
			name, _ := commandWords(n, src)
			found = found || shellStateCommands[name]
		}
		return !found
	})
	return found
}

// background reports a statement terminated by &, which runs in a subshell.
func background(n *sitter.Node) bool {
	next := n.NextSibling()
	return next != nil && next.Type() == "&"
}

// commandWords is the name of a simple command after any builtin or command
// prefix, and its words other than redirects.
func commandWords(n *sitter.Node, src []byte) (string, []string) {
	name := n.ChildByFieldName("name")
	if name == nil {
		return "", nil
	}
	var words []string
	for i := 0; i < int(n.NamedChildCount()); i++ {
		child := n.NamedChild(i)
		if child.StartByte() > name.StartByte() && !strings.HasSuffix(child.Type(), "redirect") {
			words = append(words, child.Content(src))
		}
	}
	word := name.Content(src)
	for (word == "builtin" || word == "command") && len(words) > 0 {
		word, words = words[0], words[1:]
	}
	return word, words
}

func hasChildType(n *sitter.Node, kind string) bool {
	for i := 0; i < int(n.NamedChildCount()); i++ {
		if n.NamedChild(i).Type() == kind {
			return true
		}
	}
	return false
}

// stdoutRedirected reports whether standard output of the statement goes to
// a file: through its own file redirect or one on an enclosing statement.
// "2>" alone and ">&2" alone leave standard output alone.
func stdoutRedirected(n *sitter.Node, src []byte) bool {
	for ; n != nil; n = n.Parent() {
		if n.Type() != "redirected_statement" {
			continue
		}
		// Standard output duplicated to standard error reaches a file when
		// standard error goes to one, in either order.
		toStderr, stderrFile := false, false
		for i := 0; i < int(n.NamedChildCount()); i++ {
			redirect := n.NamedChild(i)
			if redirect.Type() != "file_redirect" {
				continue
			}
			descriptor, operator, destination := redirectParts(redirect, src)
			stdout := descriptor == "" || descriptor == "1"
			switch operator {
			case "&>", "&>>":
				return true
			case ">&-":
				if stdout {
					return true
				}
			case ">&":
				// >&word with a word other than a descriptor or - is &>word.
				if stdout && destination != "-" && !digits(destination) {
					return true
				}
				toStderr = toStderr || stdout && destination == "2"
			case ">", ">>", ">|":
				if stdout {
					return true
				}
				stderrFile = stderrFile || descriptor == "2"
			}
		}
		if toStderr && stderrFile {
			return true
		}
	}
	return false
}

// redirectParts is the descriptor, operator and last destination of a file
// redirect, with leading zeros dropped from the descriptor.
func redirectParts(redirect *sitter.Node, src []byte) (descriptor, operator, destination string) {
	for j := 0; j < int(redirect.ChildCount()); j++ {
		child := redirect.Child(j)
		switch {
		case child.Type() == "file_descriptor":
			descriptor = strings.TrimLeft(child.Content(src), "0")
			if descriptor == "" {
				descriptor = "0"
			}
		case !child.IsNamed() && operator == "":
			operator = child.Type()
		case child.IsNamed():
			destination = child.Content(src)
		}
	}
	return descriptor, operator, destination
}

func digits(s string) bool {
	return s != "" && strings.Trim(s, "0123456789") == ""
}

// WrappedScript is one literal exec_command input of a JavaScript wrapper.
// Workdir is its literal working directory, empty when none is given.
type WrappedScript struct {
	Script, Workdir string
	// Unattributed is set when the wrapper holds a statement, such as a
	// throw, a return or a branch, that may keep a call from running.
	Unattributed bool
}

// WrappedShellScripts extracts literal exec_command inputs from JavaScript
// wrappers and flags outputs that cannot be attributed to one command.
func WrappedShellScripts(ctx context.Context, script string) (scripts []WrappedScript, ambiguous bool) {
	outputs, stops, declared := 0, false, map[string]bool{}
	// Calls that end after stopFrom may not have run.
	stopFrom, ends := uint32(len(script)+1), []uint32{}
	var hidden []WrappedScript
	commandSyntax(ctx, script, javascript.GetLanguage(), func(n *sitter.Node, src []byte) bool {
		if parent := n.Parent(); parent != nil && parent.Type() == "program" {
			switch n.Type() {
			case "comment", "empty_statement":
			case "expression_statement":
				// A call that ends after such code may not have run.
				if at, found := wrapperCall(n.NamedChild(0), src); found {
					stopFrom, ambiguous = min(stopFrom, at), true
				}
			case "lexical_declaration", "variable_declaration":
				for i := 0; i < int(n.NamedChildCount()); i++ {
					decl := n.NamedChild(i)
					name, value := decl.ChildByFieldName("name"), decl.ChildByFieldName("value")
					plain := name != nil && name.Type() == "identifier" && !declared[name.Content(src)] && !wrapperNames[name.Content(src)]
					switch {
					case !plain || value == nil:
						// A pattern may bind a name the calls use, which reaches
						// the calls before it too, and a repeated or reserved
						// name or a const without a value is a syntax error.
						stops, ambiguous = true, true
					case !literalValue(value):
						// An initialiser that runs code may stop the calls
						// after it.
						stopFrom, ambiguous = min(stopFrom, decl.StartByte()), true
					}
					if plain {
						declared[name.Content(src)] = true
					}
				}
			default:
				stops, ambiguous = true, true
			}
		}
		switch n.Type() {
		case "program":
			ambiguous = ambiguous || n.HasError()
			return true
		case "expression_statement", "await_expression", "lexical_declaration", "variable_declaration", "variable_declarator", "arguments", "array", "parenthesized_expression", "member_expression", "assignment_expression":
			return true
		case "if_statement", "switch_statement", "ternary_expression", "binary_expression", "for_statement", "for_in_statement", "while_statement", "do_statement", "try_statement":
			// A sibling may have emitted arbitrary output, but we cannot
			// assume which branch ran, or infer loop iteration counts.
			ambiguous = true
		case "call_expression":
			fn, args := n.ChildByFieldName("function"), n.ChildByFieldName("arguments")
			if fn == nil || args == nil || n.HasError() {
				hidden = append(hidden, hiddenCalls(ctx, n, src)...)
				return false
			}
			switch fn.Content(src) {
			case "text", "notify":
				outputs++
				if outputs > 1 || !directShellOutput(args, src) {
					ambiguous = true
				}
			case "Promise.all", "Promise.allSettled":
			case "tools.exec_command", "functions.exec_command", "exec_command":
				if cmd, ok := wrappedCommand(args, src); ok {
					scripts, ends = append(scripts, cmd), append(ends, n.EndByte())
				} else if cmd, ok := possibleCommand(args, src); ok {
					ambiguous, hidden = true, append(hidden, cmd)
				} else {
					ambiguous = true
				}
				// A command in the options, or in a call not taken up,
				// may run too.
				hidden = append(hidden, hiddenCalls(ctx, args, src)...)
				return false
			default:
				ambiguous = true
			}
			return true
		}
		hidden = append(hidden, hiddenCalls(ctx, n, src)...)
		return false
	})
	for i := range scripts {
		scripts[i].Unattributed = stops || ends[i] > stopFrom
	}
	return append(scripts, hidden...), ambiguous
}

// hiddenCalls are the literal commands under a node the walk does not enter,
// such as a branch or a function body. They may run, so they are reported
// unattributed instead of dropped.
func hiddenCalls(ctx context.Context, n *sitter.Node, src []byte) (calls []WrappedScript) {
	walkCommandSyntax(ctx, n, src, func(m *sitter.Node, src []byte) bool {
		fn, args := m.ChildByFieldName("function"), m.ChildByFieldName("arguments")
		if m.Type() != "call_expression" || fn == nil || args == nil {
			return true
		}
		switch fn.Content(src) {
		case "tools.exec_command", "functions.exec_command", "exec_command":
			if cmd, ok := wrappedCommand(args, src); ok {
				cmd.Unattributed = true
				calls = append(calls, cmd)
			} else if cmd, ok := possibleCommand(args, src); ok {
				calls = append(calls, cmd)
			}
		}
		return true
	})
	return calls
}

// wrapperNames are the names a wrapper's calls and displays go through, and
// names a declaration may not take without a syntax error.
var wrapperNames = map[string]bool{
	"tools": true, "functions": true, "exec_command": true, "text": true, "notify": true, "Promise": true,
	"undefined": true, "NaN": true, "Infinity": true, "await": true,
}

// wrapperCall finds the first node, in evaluation order, of an expression
// other than a direct call of exec_command, text, notify or Promise.all,
// under await or parentheses at most, whose arguments are literals, such
// calls, the output of one or arrays of them. Code there may throw or
// replace what the calls use.
func wrapperCall(n *sitter.Node, src []byte) (at uint32, found bool) {
	for n != nil && (n.Type() == "await_expression" || n.Type() == "parenthesized_expression") && n.NamedChildCount() == 1 {
		n = n.NamedChild(0)
	}
	if n == nil {
		return 0, true
	}
	if n.Type() != "call_expression" {
		return n.StartByte(), true
	}
	fn, args := n.ChildByFieldName("function"), n.ChildByFieldName("arguments")
	if fn == nil || args == nil || args.Type() != "arguments" {
		return n.StartByte(), true
	}
	// A command without a literal cmd, or Promise.all of anything but one
	// array, may throw.
	switch fn.Content(src) {
	case "tools.exec_command", "functions.exec_command", "exec_command":
		if _, ok := wrappedCommand(args, src); !ok || args.NamedChildCount() != 1 {
			return n.StartByte(), true
		}
	case "Promise.all", "Promise.allSettled":
		if args.NamedChildCount() != 1 || args.NamedChild(0).Type() != "array" {
			return n.StartByte(), true
		}
	case "text", "notify":
	default:
		return n.StartByte(), true
	}
	for i := 0; i < int(args.NamedChildCount()); i++ {
		if at, found := wrapperValue(args.NamedChild(i), src); found {
			return at, true
		}
	}
	return 0, false
}

// wrapperValue is wrapperCall for an argument.
func wrapperValue(n *sitter.Node, src []byte) (uint32, bool) {
	switch {
	case literalValue(n):
		return 0, false
	case n.Type() == "member_expression":
		if prop, obj := n.ChildByFieldName("property"), n.ChildByFieldName("object"); prop != nil && obj != nil && prop.Content(src) == "output" {
			return wrapperCall(obj, src)
		}
		return n.StartByte(), true
	case n.Type() == "array":
		for i := 0; i < int(n.NamedChildCount()); i++ {
			if at, found := wrapperValue(n.NamedChild(i), src); found {
				return at, true
			}
		}
		return 0, false
	}
	return wrapperCall(n, src)
}

// possibleCommand is the literal cmd of a call wrappedCommand does not take
// up, such as one with a computed working directory, as unattributed.
func possibleCommand(args *sitter.Node, src []byte) (WrappedScript, bool) {
	if args.NamedChildCount() == 0 || args.NamedChild(0).Type() != "object" {
		return WrappedScript{}, false
	}
	obj := args.NamedChild(0)
	for i := 0; i < int(obj.NamedChildCount()); i++ {
		key, value := obj.NamedChild(i).ChildByFieldName("key"), obj.NamedChild(i).ChildByFieldName("value")
		if key != nil && value != nil && strings.Trim(key.Content(src), "'\"") == "cmd" {
			if script := literalCommand(value, src); script != "" {
				return WrappedScript{Script: script, Unattributed: true}, true
			}
		}
	}
	return WrappedScript{}, false
}

// literalValue reports a string, number, boolean, null, a template without
// substitutions, or an array or object of such values.
func literalValue(n *sitter.Node) bool {
	switch n.Type() {
	case "string", "number", "true", "false", "null", "comment":
		return true
	case "template_string":
		return !hasChildType(n, "template_substitution")
	case "pair":
		key, value := n.ChildByFieldName("key"), n.ChildByFieldName("value")
		return key != nil && value != nil && key.Type() != "computed_property_name" && literalValue(value)
	case "array", "object":
		for i := 0; i < int(n.NamedChildCount()); i++ {
			if !literalValue(n.NamedChild(i)) {
				return false
			}
		}
		return true
	}
	return false
}

// Only a direct display of the command (or its output property) has
// unambiguous provenance. Do not infer data flow through arbitrary JS.
func directShellOutput(args *sitter.Node, src []byte) bool {
	if args.NamedChildCount() != 1 {
		return false
	}
	for n := args.NamedChild(0); n != nil; {
		switch n.Type() {
		case "parenthesized_expression", "await_expression":
			if n.NamedChildCount() != 1 {
				return false
			}
			n = n.NamedChild(0)
		case "member_expression":
			prop := n.ChildByFieldName("property")
			if prop == nil || prop.Content(src) != "output" {
				return false
			}
			n = n.ChildByFieldName("object")
		case "call_expression":
			if fn := n.ChildByFieldName("function"); fn != nil {
				switch fn.Content(src) {
				case "tools.exec_command", "functions.exec_command", "exec_command":
					return true
				}
			}
			return false
		default:
			return false
		}
	}
	return false
}

// A spread, computed key or duplicate cmd or workdir could replace a
// literal. A working directory that is not literal cannot be priced.
func wrappedCommand(args *sitter.Node, src []byte) (WrappedScript, bool) {
	var none WrappedScript
	if args.NamedChildCount() == 0 {
		return none, false
	}
	obj := args.NamedChild(0)
	if obj.Type() != "object" {
		return none, false
	}
	var wrapped WrappedScript
	seenWorkdir := false
	for i := 0; i < int(obj.NamedChildCount()); i++ {
		pair := obj.NamedChild(i)
		if pair.Type() == "comment" {
			continue
		}
		key, value := pair.ChildByFieldName("key"), pair.ChildByFieldName("value")
		if key == nil || value == nil || key.Type() == "computed_property_name" {
			return none, false
		}
		switch strings.Trim(key.Content(src), "'\"") {
		case "cmd":
			if wrapped.Script != "" {
				return none, false
			}
			wrapped.Script = literalCommand(value, src)
			if wrapped.Script == "" {
				return none, false
			}
		case "workdir":
			if seenWorkdir {
				return none, false
			}
			seenWorkdir = true
			wrapped.Workdir = literalCommand(value, src)
			if wrapped.Workdir == "" {
				return none, false
			}
		}
	}
	return wrapped, wrapped.Script != ""
}

func literalCommand(node *sitter.Node, src []byte) string {
	if node.Type() != "string" && node.Type() != "template_string" {
		return ""
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		if node.NamedChild(i).Type() == "template_substitution" {
			return ""
		}
	}
	raw := node.Content(src)
	if len(raw) < 2 {
		return ""
	}
	if raw[0] == '"' {
		s, _ := strconv.Unquote(raw)
		return s
	}
	body := raw[1 : len(raw)-1]
	if !strings.Contains(body, "\\") {
		return body
	}
	var result strings.Builder
	for body != "" {
		r, _, tail, err := strconv.UnquoteChar(body, raw[0])
		if err != nil {
			return ""
		}
		result.WriteRune(r)
		body = tail
	}
	return result.String()
}
