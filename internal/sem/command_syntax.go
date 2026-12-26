package sem

import (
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
	if ctx.Err() != nil || script == "" {
		return
	}
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(lang)
	source := []byte(script)
	tree, err := parser.ParseCtx(ctx, nil, source)
	if err != nil {
		return
	}
	defer tree.Close()
	walkCommandSyntax(ctx, tree.RootNode(), source, visit)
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

// ShellStage is one leading pipeline stage. Outer masks command substitutions
// which the walk visits separately, so the consumer can classify each once.
type ShellStage struct {
	Source string
	Outer  string
	// Command is the command without its redirects or heredoc bodies.
	Command string
	// Name is a simple command's name after any builtin or command prefix,
	// and Args are its words other than redirects. Both are empty for a
	// compound stage.
	Name string
	Args []string
	// TopLevel is a statement of the script itself, redirected or not, and
	// not run in the background.
	TopLevel bool
	// PipelineHead leads a pipeline that is itself a statement of the script.
	PipelineHead bool
	// Fallible stops the shell it runs in under errexit when the command
	// fails, which also holds for a pipeline head under pipefail: no
	// short-circuit list, negation, substitution or background job guards
	// it on the way up to the script.
	Fallible bool
	// Start is the stage's first byte. End is the last byte of the pipeline
	// or statement it leads: a stage starting at or after it runs only when
	// that statement did not stop its shell.
	Start, End uint32
	// StdoutRedirected sends standard output to a file rather than to the
	// agent, through this command's own redirect or an enclosing one.
	StdoutRedirected bool
	// Heredoc feeds the command a here-document.
	Heredoc     bool
	Conditional bool // right side of a short-circuit list, execution unconfirmed
	// Unvisited is a branch, loop or function definition whose commands the
	// walk does not visit.
	Unvisited bool
	// Exits reports an exit, return or exec of a command in a conditional or
	// unvisited stage that would end the shell the stage runs in; for a
	// function definition, an exit or exec its calls would run.
	Exits bool
	// SetsErrexit reports a set command in a conditional or unvisited stage
	// that may switch errexit on or off in the shell the stage runs in.
	// ChangesDir reports a cd, pushd or popd there.
	SetsErrexit, ChangesDir bool
	// ShellEnd is the last byte of the innermost subshell, pipeline,
	// substitution or background job around the stage, where a set or cd
	// stops applying. Zero is the script's own shell.
	ShellEnd uint32
}

// WalkShellStages visits pipeline heads and flags conditional branches.
// Redirects are read from the syntax tree, so a heredoc body is data even
// when it contains a ">". Returning false from visit skips nested
// substitutions. The result flags ambiguous output sources.
func WalkShellStages(ctx context.Context, script string, visit func(ShellStage) bool) (ambiguous bool) {
	commandSyntax(ctx, script, bash.GetLanguage(), func(n *sitter.Node, src []byte) bool {
		parent := n.Parent()
		if parent != nil && n.PrevNamedSibling() != nil {
			switch parent.Type() {
			case "pipeline":
				return false
			case "list":
				// Only the last command of the whole list can stop the script.
				stage := unvisitedStage(n, src)
				stage.Conditional, stage.End = true, parent.EndByte()
				if n.Type() == "command" {
					stage.Name, stage.Args = commandWords(n, src)
				}
				if n.NextNamedSibling() == nil {
					stage.Fallible = unguarded(parent)
				}
				visit(stage)
				return false
			}
		}
		switch n.Type() {
		case "list":
			ambiguous = true
			return true
		case "if_statement", "case_statement", "for_statement", "while_statement", "c_style_for_statement":
			// A command in a body that ran may still stop the script.
			ambiguous = true
			stage := unvisitedStage(n, src)
			stage.Unvisited = true
			stage.Fallible = unguarded(n)
			visit(stage)
			return false
		case "function_definition":
			// A call may run the body later. Its return ends only the call.
			body := n.ChildByFieldName("body")
			if body == nil {
				return false
			}
			stage := unvisitedStage(body, src)
			stage.Source, stage.Start, stage.End, stage.Unvisited = n.Content(src), n.StartByte(), n.EndByte(), true
			stage.Exits = scriptCommand(body, src, func(name string, args []string) bool {
				return name != "return" && exitCommand(name, args)
			})
			visit(stage)
			return false
		case "redirected_statement", "negated_command":
			return true
		case "command_substitution":
			// These bytes go to the outer shell, not directly to the agent.
			ambiguous = true
			return true
		case "program":
			ambiguous = ambiguous || n.HasError()
			return true
		case "pipeline", "subshell", "compound_statement", "variable_assignment", "declaration_command", "string":
			return true
		case "command":
			if n.HasError() {
				return false
			}
			stage := ShellStage{Command: n.Content(src)}
			stage.Name, stage.Args = commandWords(n, src)
			statement := n
			if parent != nil && parent.Type() == "redirected_statement" {
				statement = parent
				stage.Heredoc = hasChildType(parent, "heredoc_redirect")
			}
			stage.Source, stage.Outer = statement.Content(src), maskCommandSubstitutions(ctx, statement, src)
			stage.StdoutRedirected = stdoutRedirected(statement, src)
			unit := statement
			if up := statement.Parent(); up != nil {
				stage.TopLevel = up.Type() == "program" && !background(statement)
				if up.Type() == "pipeline" {
					if outer := up.Parent(); outer != nil && outer.Type() == "redirected_statement" {
						up = outer
					}
					unit = up
					stage.PipelineHead = up.Parent() != nil && up.Parent().Type() == "program"
				}
			}
			stage.Start, stage.End = n.StartByte(), unit.EndByte()
			stage.Fallible = unguarded(unit)
			stage.ShellEnd = shellEnd(statement)
			return visit(stage)
		}
		return false
	})
	return ambiguous
}

// unguarded reports whether a failing statement stops the script under
// errexit: every enclosing node up to the script is a group, a subshell, a
// redirect, the head of a pipeline or the substitution of a bare assignment.
// Lists, negations, commands and declarations test or replace the status,
// and nothing waits for a background job.
func unguarded(n *sitter.Node) bool {
	for up := n.Parent(); up != nil; n, up = up, up.Parent() {
		if background(n) {
			return false
		}
		switch up.Type() {
		case "program":
			return true
		case "compound_statement", "redirected_statement", "subshell":
		case "pipeline":
			if up.NamedChild(0).StartByte() != n.StartByte() {
				return false
			}
		case "command_substitution":
			for up.Parent() != nil && up.Parent().Type() == "string" {
				up = up.Parent()
			}
			if up.Parent() == nil || up.Parent().Type() != "variable_assignment" {
				return false
			}
			up = up.Parent()
		default:
			return false
		}
	}
	return false
}

func unvisitedStage(n *sitter.Node, src []byte) ShellStage {
	return ShellStage{
		Source:      n.Content(src),
		Start:       n.StartByte(),
		End:         n.EndByte(),
		Exits:       scriptCommand(n, src, exitCommand),
		SetsErrexit: scriptCommand(n, src, errexitCommand),
		ChangesDir:  scriptCommand(n, src, directoryCommand),
		ShellEnd:    shellEnd(n),
	}
}

// An exec with a command replaces the shell. Without one it only redirects.
func exitCommand(name string, args []string) bool {
	return name == "exit" || name == "return" || (name == "exec" && len(args) > 0)
}

func errexitCommand(name string, args []string) bool {
	_, ok := ErrexitOption(append([]string{name}, args...))
	return ok
}

func directoryCommand(name string, _ []string) bool {
	return name == "cd" || name == "pushd" || name == "popd"
}

// shellEnd is the last byte of the innermost subshell, pipeline,
// substitution or background job around n, or zero in the script's own
// shell.
func shellEnd(n *sitter.Node) uint32 {
	if background(n) {
		return n.EndByte()
	}
	for up := n.Parent(); up != nil; up = up.Parent() {
		switch up.Type() {
		case "subshell", "pipeline", "command_substitution", "process_substitution":
			return up.EndByte()
		}
		if background(up) {
			return up.EndByte()
		}
	}
	return 0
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

// scriptCommand reports a command under n outside any subshell, pipeline,
// substitution or function body, which runs in the shell of n itself, that
// match accepts. A builtin or command prefix is skipped.
func scriptCommand(n *sitter.Node, src []byte, match func(name string, args []string) bool) bool {
	switch n.Type() {
	case "subshell", "pipeline", "command_substitution", "process_substitution", "function_definition":
		return false
	case "command":
		name, words := commandWords(n, src)
		return name != "" && match(name, words)
	}
	for i := 0; i < int(n.NamedChildCount()); i++ {
		if scriptCommand(n.NamedChild(i), src, match) {
			return true
		}
	}
	return false
}

// ErrexitOption reads the words of a set command: ok when it switches
// errexit, on when it switches it on. An o among the flags takes the next
// word as an option name.
func ErrexitOption(words []string) (on, ok bool) {
	if len(words) == 0 || words[0] != "set" {
		return false, false
	}
	for i := 1; i < len(words); i++ {
		opt := words[i]
		if len(opt) < 2 || (opt[0] != '-' && opt[0] != '+') || opt == "--" {
			break
		}
		if strings.Contains(opt[1:], "e") {
			on, ok = opt[0] == '-', true
		}
		if strings.Contains(opt[1:], "o") && i+1 < len(words) {
			i++
			if words[i] == "errexit" {
				on, ok = opt[0] == '-', true
			}
		}
	}
	return on, ok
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
// "2>" and descriptor duplication (">&2") leave standard output alone.
func stdoutRedirected(n *sitter.Node, src []byte) bool {
	for ; n != nil; n = n.Parent() {
		if n.Type() != "redirected_statement" {
			continue
		}
		for i := 0; i < int(n.NamedChildCount()); i++ {
			redirect := n.NamedChild(i)
			if redirect.Type() != "file_redirect" {
				continue
			}
			descriptor, operator := "", ""
			for j := 0; j < int(redirect.ChildCount()); j++ {
				child := redirect.Child(j)
				switch {
				case child.Type() == "file_descriptor":
					descriptor = child.Content(src)
				case !child.IsNamed() && operator == "":
					operator = child.Type()
				}
			}
			switch operator {
			case "&>", "&>>":
				return true
			case ">", ">>", ">|":
				if descriptor == "" || strings.TrimLeft(descriptor, "0") == "1" {
					return true
				}
			}
		}
	}
	return false
}

// Use syntax ranges rather than replacing matching strings, which could
// also occur in quoted arguments. The main walk visits each substitution.
func maskCommandSubstitutions(ctx context.Context, n *sitter.Node, src []byte) string {
	stage := n.Content(src)
	if !strings.Contains(stage, "$(") && !strings.ContainsRune(stage, '`') {
		return stage
	}
	var out strings.Builder
	start := n.StartByte()
	walkCommandSyntax(ctx, n, src, func(node *sitter.Node, src []byte) bool {
		if node.Type() != "command_substitution" {
			return true
		}
		out.Write(src[start:node.StartByte()])
		out.WriteString("_")
		start = node.EndByte()
		return false
	})
	out.Write(src[start:n.EndByte()])
	return out.String()
}

// WrappedScript is one literal exec_command input of a JavaScript wrapper.
// Workdir is its literal working directory, empty when none is given.
type WrappedScript struct {
	Script, Workdir string
}

// WrappedShellScripts extracts literal exec_command inputs from JavaScript
// wrappers and flags outputs that cannot be attributed to one command.
func WrappedShellScripts(ctx context.Context, script string) (scripts []WrappedScript, ambiguous bool) {
	outputs := 0
	commandSyntax(ctx, script, javascript.GetLanguage(), func(n *sitter.Node, src []byte) bool {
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
					scripts = append(scripts, cmd)
				} else {
					ambiguous = true
				}
				return false
			default:
				ambiguous = true
			}
			return true
		}
		return false
	})
	return scripts, ambiguous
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
