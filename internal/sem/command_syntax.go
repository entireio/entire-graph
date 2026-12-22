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
	Source      string
	Outer       string
	TopLevel    bool
	Conditional bool // right side of a short-circuit list, execution unconfirmed
}

// WalkShellStages visits pipeline heads and flags conditional branches.
// A redirect can exclude a whole pipeline. Returning false from visit
// skips nested substitutions. The result flags ambiguous output sources.
func WalkShellStages(ctx context.Context, script string, skipRedirect func(string) bool, visit func(ShellStage) bool) (ambiguous bool) {
	commandSyntax(ctx, script, bash.GetLanguage(), func(n *sitter.Node, src []byte) bool {
		parent := n.Parent()
		if parent != nil && n.PrevNamedSibling() != nil {
			switch parent.Type() {
			case "pipeline":
				return false
			case "list":
				visit(ShellStage{Source: n.Content(src), Conditional: true})
				return false
			}
		}
		switch n.Type() {
		case "list", "if_statement", "case_statement", "for_statement", "while_statement", "c_style_for_statement":
			ambiguous = true
			return n.Type() == "list"
		case "redirected_statement":
			return !skipRedirect(n.Content(src))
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
			if parent != nil && parent.Type() == "redirected_statement" {
				n = parent
			}
			return visit(ShellStage{
				Source:   n.Content(src),
				Outer:    maskCommandSubstitutions(ctx, n, src),
				TopLevel: parent != nil && parent.Type() == "program",
			})
		}
		return false
	})
	return ambiguous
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

// WrappedShellScripts extracts literal exec_command inputs from JavaScript
// wrappers and flags outputs that cannot be attributed to one command.
func WrappedShellScripts(ctx context.Context, script string) (scripts []string, ambiguous bool) {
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
				if cmd := wrappedCommand(args, src); cmd != "" {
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

// A spread, computed key or duplicate cmd could replace a literal.
func wrappedCommand(args *sitter.Node, src []byte) string {
	if args.NamedChildCount() == 0 {
		return ""
	}
	obj := args.NamedChild(0)
	if obj.Type() != "object" {
		return ""
	}
	var cmd string
	for i := 0; i < int(obj.NamedChildCount()); i++ {
		pair := obj.NamedChild(i)
		if pair.Type() == "comment" {
			continue
		}
		key, value := pair.ChildByFieldName("key"), pair.ChildByFieldName("value")
		if key == nil || value == nil || key.Type() == "computed_property_name" {
			return ""
		}
		if strings.Trim(key.Content(src), "'\"") == "cmd" {
			if cmd != "" {
				return ""
			}
			cmd = literalCommand(value, src)
			if cmd == "" {
				return ""
			}
		}
	}
	return cmd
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
