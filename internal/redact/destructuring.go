package redact

import (
	"context"
	"strings"
	"unicode"

	sitter "github.com/smacker/go-tree-sitter"
	"github.com/smacker/go-tree-sitter/javascript"
	"github.com/smacker/go-tree-sitter/typescript/tsx"
	"github.com/smacker/go-tree-sitter/typescript/typescript"
)

// Only a closing pattern followed by '=' (or a TypeScript annotation)
// warrants a syntax walk. Parse at most once per quoted source. The normal
// scanner still decides which literal pieces, keys and shapes to rewrite.
func (s *scanState) destructuredValues(at int) {
	if s.text[at] == ':' && !s.syntax.typed {
		return
	}
	if s.text[at] == '=' && at+1 < len(s.text) && (s.text[at+1] == '=' || s.text[at+1] == '>') {
		return
	}
	before := s.beforeTrivia(at)
	end := len(strings.TrimRightFunc(s.text[:before], unicode.IsSpace))
	*s.steps += before - end
	if end == 0 || (s.text[end-1] != ']' && s.text[end-1] != '}') {
		return
	}
	*s.steps += len(s.text)
	s.bound = make([]bool, len(s.text))
	parser := sitter.NewParser()
	defer parser.Close()
	switch {
	case s.syntax.tsx:
		parser.SetLanguage(tsx.GetLanguage())
	case s.syntax.typed:
		parser.SetLanguage(typescript.GetLanguage())
	default:
		parser.SetLanguage(javascript.GetLanguage())
	}
	tree, err := parser.ParseCtx(context.Background(), nil, []byte(s.text))
	if tree != nil {
		defer tree.Close()
	}
	if err != nil || tree == nil {
		// If the parser cannot produce even a partial tree, keep the
		// remainder of the possible credential initializer protected.
		s.startCarry(len(s.stack))
		return
	}
	stack := []*sitter.Node{tree.RootNode()}
	for len(stack) > 0 {
		n := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		var pattern, value *sitter.Node
		switch n.Type() {
		case "assignment_pattern", "assignment_expression":
			pattern, value = n.ChildByFieldName("left"), n.ChildByFieldName("right")
		case "required_parameter", "optional_parameter":
			pattern, value = n.ChildByFieldName("pattern"), n.ChildByFieldName("value")
		case "variable_declarator":
			pattern, value = n.ChildByFieldName("name"), n.ChildByFieldName("value")
		}
		if pattern != nil && value != nil && (pattern.Type() == "object_pattern" || pattern.Type() == "array_pattern") {
			s.matchJS(pattern, value, 0)
		}
		stack = append(stack, jsChildren(n)...)
	}
}

// Cursor iteration keeps wide parameter lists linear. Comments still occupy
// byte positions, which matters when counting holes in an array.
func jsChildren(n *sitter.Node) []*sitter.Node {
	if n.NamedChildCount() == 0 {
		return nil
	}
	cur := sitter.NewTreeCursor(n)
	defer cur.Close()
	var nodes []*sitter.Node
	if cur.GoToFirstChild() {
		for {
			if child := cur.CurrentNode(); child.IsNamed() {
				nodes = append(nodes, child)
			}
			if !cur.GoToNextSibling() {
				break
			}
		}
	}
	return nodes
}

func (s *scanState) jsCredential(n *sitter.Node) bool {
	stack := []*sitter.Node{n}
	for len(stack) > 0 {
		node := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		if node == nil {
			continue
		}
		switch node.Type() {
		case "assignment_pattern", "object_assignment_pattern":
			stack = append(stack, node.ChildByFieldName("left"))
		case "pair_pattern", "object_pattern", "array_pattern", "rest_pattern":
			stack = append(stack, jsChildren(node)...)
		case "comment":
		default:
			if SecretName(s.text[node.StartByte():node.EndByte()]) {
				return true
			}
		}
	}
	return false
}

func (s *scanState) markJS(value *sitter.Node) {
	*s.steps += int(value.EndByte() - value.StartByte())
	for i := value.StartByte(); i < value.EndByte(); i++ {
		s.bound[i] = true
	}
}

// A conditional's test does not supply a destructured value. Opaque calls
// do: if we cannot map their result, protect their literal arguments.
func (s *scanState) matchJS(pattern, value *sitter.Node, depth int) {
	if pattern == nil || value == nil {
		return
	}
	if depth >= maxBracketDepth {
		if s.jsCredential(pattern) {
			s.markJS(value)
		}
		return
	}
	switch pattern.Type() {
	case "assignment_pattern", "object_assignment_pattern":
		s.matchJS(pattern.ChildByFieldName("left"), value, depth+1)
		return
	case "array_pattern", "object_pattern":
	default:
		if s.jsCredential(pattern) {
			s.markJS(value)
		}
		return
	}
	switch value.Type() {
	case "parenthesized_expression", "non_null_expression", "as_expression", "satisfies_expression", "type_assertion":
		for _, child := range jsChildren(value) {
			if child.Type() != "comment" && child.Type() != "type_arguments" {
				s.matchJS(pattern, child, depth+1)
				return
			}
		}
	case "ternary_expression":
		s.matchJS(pattern, value.ChildByFieldName("consequence"), depth+1)
		s.matchJS(pattern, value.ChildByFieldName("alternative"), depth+1)
		return
	case "binary_expression":
		if op := value.ChildByFieldName("operator"); op != nil {
			switch s.text[op.StartByte():op.EndByte()] {
			case "??", "||", "&&":
				s.matchJS(pattern, value.ChildByFieldName("left"), depth+1)
				s.matchJS(pattern, value.ChildByFieldName("right"), depth+1)
				return
			}
		}
	case "object":
		if pattern.Type() == "object_pattern" {
			s.matchJSObject(pattern, value, depth)
			return
		}
	case "array":
		if pattern.Type() == "array_pattern" {
			s.matchJSArray(pattern, value, depth)
			return
		}
	}
	if s.jsCredential(pattern) {
		s.markJS(value)
	}
}

func (s *scanState) jsMember(n *sitter.Node) (string, *sitter.Node) {
	key, local := n, n
	switch n.Type() {
	case "pair", "pair_pattern":
		key, local = n.ChildByFieldName("key"), n.ChildByFieldName("value")
	case "object_assignment_pattern":
		key = n.ChildByFieldName("left")
	case "shorthand_property_identifier_pattern":
	default:
		return "", nil
	}
	if key == nil {
		return "", nil
	}
	name := propertyPrefix(s.text[key.StartByte():key.EndByte()])
	return strings.Trim(name, "'\""), local
}

func (s *scanState) matchJSObject(pattern, value *sitter.Node, depth int) {
	locals := make(map[string]*sitter.Node)
	rest := false
	for _, item := range jsChildren(pattern) {
		if item.Type() == "rest_pattern" {
			rest = s.jsCredential(item)
		} else if key, local := s.jsMember(item); local != nil {
			locals[key] = local
		}
	}
	for _, item := range jsChildren(value) {
		if item.Type() == "spread_element" {
			for _, inner := range jsChildren(item) {
				s.matchJS(pattern, inner, depth+1)
			}
		} else if key, member := s.jsMember(item); member != nil {
			if local := locals[key]; local != nil {
				s.matchJS(local, member, depth+1)
			} else if rest {
				s.markJS(member)
			}
		}
	}
}

// Nil slots are elisions. A trailing comma alone adds no slot.
func jsSlots(array *sitter.Node) []*sitter.Node {
	var slots []*sitter.Node
	cur := sitter.NewTreeCursor(array)
	defer cur.Close()
	empty := true
	if cur.GoToFirstChild() {
		for {
			n := cur.CurrentNode()
			if n.Type() == "," {
				if empty {
					slots = append(slots, nil)
				}
				empty = true
			} else if n.IsNamed() && n.Type() != "comment" {
				slots = append(slots, n)
				empty = false
			}
			if !cur.GoToNextSibling() {
				break
			}
		}
	}
	return slots
}

func (s *scanState) matchJSArray(pattern, value *sitter.Node, depth int) {
	locals := jsSlots(pattern)
	last, rest := -1, false
	for i, local := range locals {
		if local != nil && s.jsCredential(local) {
			last, rest = i, local.Type() == "rest_pattern"
		}
	}
	if last < 0 {
		return
	}
	// Before an unknown spread, index is exact. Afterwards it is a lower
	// bound, so only a remaining sensitive slot can justify a mask.
	index, uncertain := 0, false
	stack := [][]*sitter.Node{jsSlots(value)}
	for len(stack) > 0 {
		top := len(stack) - 1
		if len(stack[top]) == 0 {
			stack = stack[:top]
			continue
		}
		item := stack[top][0]
		stack[top] = stack[top][1:]
		if item != nil && item.Type() == "spread_element" {
			var literal *sitter.Node
			for _, inner := range jsChildren(item) {
				if inner.Type() == "array" {
					literal = inner
					break
				}
			}
			if literal != nil {
				stack = append(stack, jsSlots(literal))
				continue
			}
			uncertain = true
			if rest || index <= last {
				s.markJS(item)
			}
			continue
		}
		if item != nil && (rest || index <= last) {
			if uncertain || (rest && index >= last) {
				s.markJS(item)
			} else {
				s.matchJS(locals[index], item, depth+1)
			}
		}
		index++
	}
}
