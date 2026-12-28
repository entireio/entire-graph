package redact

import (
	"context"
	"math"
	"strconv"
	"strings"
	"unicode"
	"unicode/utf8"

	sitter "github.com/smacker/go-tree-sitter"
	"github.com/smacker/go-tree-sitter/html"
	"github.com/smacker/go-tree-sitter/javascript"
	"github.com/smacker/go-tree-sitter/typescript/tsx"
	"github.com/smacker/go-tree-sitter/typescript/typescript"
)

// The display path also handles partial source on the native engine. Lazily
// parse a bounded window at a possible pattern, escape or getter. A
// quarter-window of overlap keeps context around the next candidate without
// repeatedly parsing a long file. This pass never emits graph records.
const maxJSBytes = 256 << 10

type jsWindow struct {
	start, until int
	marks        []int32
	complete     map[int]bool
}

func (w *jsWindow) masked(pos int) bool {
	i := pos - w.start
	return i >= 0 && i < len(w.marks) && w.marks[i] > 0
}

// These tokens only trigger the bounded parse. The tree distinguishes
// getters from other uses of get, and names from arbitrary escaped text.
func (s *scanState) jsNameAt(at int) {
	if at < s.js.until || !s.syntax.templates || !s.syntax.inline {
		return
	}
	text := s.text[at:]
	if strings.HasPrefix(text, "\\u") || strings.HasPrefix(text, "get") &&
		len(text) > 3 && (isSpace(text[3]) || strings.IndexByte("[\"'/", text[3]) >= 0) &&
		(at == 0 || !identifierByte(s.text[at-1])) {
		s.loadJSWindow(at)
	}
}

func (s *scanState) destructuredValues(at int) {
	if at < s.js.until && s.js.complete == nil {
		return
	}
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
	if at >= s.js.until {
		s.loadJSWindow(at)
	}
	// A clipped window cannot prove which member receives a later
	// value. Protect this initializer until the scanner sees its end.
	if s.js.complete != nil && !s.js.complete[end] {
		s.startCarry(len(s.stack))
	}
}

func (s *scanState) loadJSWindow(at int) {
	start := 0
	if len(s.text) > maxJSBytes {
		start = max(0, at-maxJSBytes/4)
		if start > 0 && s.closed >= start {
			line := strings.LastIndexByte(s.text[start:s.closed], '\n')
			*s.steps += s.closed - start - line
			start += line + 1
		}
	}
	stop := min(start+maxJSBytes, len(s.text))
	text := s.text[start:stop]
	s.js = jsWindow{start: start, until: stop, marks: make([]int32, len(text)+1)}
	if stop < len(s.text) {
		s.js.until -= maxJSBytes / 4
	}
	if start != 0 || stop < len(s.text) {
		s.js.complete = make(map[int]bool)
	}
	m := jsMatcher{
		text: text, marks: s.js.marks, steps: s.steps, offset: start,
		complete: s.js.complete, clipped: stop < len(s.text),
	}
	if !m.parse(s.syntax) {
		s.js.complete = make(map[int]bool)
	}
	// Each matched interval contributed two endpoints, including nested
	// or coincident ranges. Union them in a single forward pass.
	*s.steps += len(text)
	for i := 1; i < len(m.marks); i++ {
		m.marks[i] += m.marks[i-1]
	}
}

type jsMatcher struct {
	text     string
	marks    []int32
	steps    *int
	offset   int
	complete map[int]bool
	clipped  bool
}

func (s *jsMatcher) tree(lang *sitter.Language) *sitter.Tree {
	*s.steps += len(s.text)
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(lang)
	tree, _ := parser.ParseCtx(context.Background(), nil, []byte(s.text))
	return tree
}

func (s *jsMatcher) parse(syntax commentSyntax) bool {
	if syntax.component {
		return s.scripts()
	}
	lang := javascript.GetLanguage()
	if syntax.tsx {
		lang = tsx.GetLanguage()
	} else if syntax.typed {
		lang = typescript.GetLanguage()
	}
	tree := s.tree(lang)
	if tree == nil {
		return false
	}
	defer tree.Close()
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
		case "method_definition", "pair", "pair_pattern":
			// The property itself can be sensitive without a local
			// alias. In a getter only its own returns supply values.
			if key, member := s.jsMember(n); member != nil && key.known && SecretName(key.name) {
				s.eachMemberValue(member, s.markJS)
			}
		}
		if pattern != nil && value != nil {
			if s.complete != nil && !value.HasError() && !value.IsMissing() && (!s.clipped || int(value.EndByte()) < len(s.text)) {
				s.complete[s.offset+int(pattern.EndByte())] = true
			}
			if pattern.Type() == "object_pattern" || pattern.Type() == "array_pattern" {
				s.matchJS(pattern, value, 0)
			} else if strings.Contains(s.text[pattern.StartByte():pattern.EndByte()], "\\") && s.jsCredential(pattern) {
				s.markJS(value)
			}
		}
		stack = append(stack, jsChildren(n)...)
	}
	return true
}

// A component is HTML around one or more scripts. Keep each script's marks
// at the original byte offsets. A clipped start tag can leave a raw_text
// child under an ERROR node. A bare query snippet has no tag at all.
func (s *jsMatcher) scripts() bool {
	if !strings.Contains(s.text, "<") {
		return s.parse(commentSyntax{tsx: true})
	}
	tree := s.tree(html.GetLanguage())
	if tree == nil {
		return false
	}
	defer tree.Close()
	found := false
	for _, block := range jsChildren(tree.RootNode()) {
		if block.Type() != "script_element" && block.Type() != "ERROR" {
			continue
		}
		script := false
		var syntax commentSyntax
		for _, child := range jsChildren(block) {
			switch child.Type() {
			case "start_tag":
				tag := child.NamedChild(0)
				script = tag != nil && strings.EqualFold(s.text[tag.StartByte():tag.EndByte()], "script")
				syntax = s.scriptSyntax(child)
			case "raw_text":
				if !script {
					continue
				}
				found = true
				from, to := child.StartByte(), child.EndByte()
				part := jsMatcher{text: s.text[from:to], marks: s.marks[from : to+1], steps: s.steps,
					offset: s.offset + int(from), complete: s.complete, clipped: s.clipped && int(to) == len(s.text)}
				if strings.Contains(part.text, "=") && !part.parse(syntax) {
					return false
				}
			}
		}
	}
	return found || s.parse(commentSyntax{tsx: true})
}

func (s *jsMatcher) scriptSyntax(tag *sitter.Node) commentSyntax {
	for _, attr := range jsChildren(tag) {
		if attr.Type() != "attribute" || attr.NamedChildCount() < 2 {
			continue
		}
		name, value := attr.NamedChild(0), attr.NamedChild(1)
		if strings.EqualFold(s.text[name.StartByte():name.EndByte()], "lang") {
			lang := strings.Trim(s.text[value.StartByte():value.EndByte()], "'\"")
			switch strings.ToLower(lang) {
			case "ts", "typescript":
				return commentSyntax{typed: true}
			case "tsx", "jsx":
				return commentSyntax{tsx: true}
			}
		}
	}
	return commentSyntax{}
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

func (s *jsMatcher) jsCredential(n *sitter.Node) bool {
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
			name := s.text[node.StartByte():node.EndByte()]
			if decoded, ok := unescapeJSName(name); ok {
				name = decoded
			}
			if SecretName(name) {
				return true
			}
		}
	}
	return false
}

func (s *jsMatcher) markJS(value *sitter.Node) {
	*s.steps += 2
	s.marks[value.StartByte()]++
	s.marks[value.EndByte()]--
}

// A conditional's test does not supply a destructured value. Opaque calls
// do: if we cannot map their result, protect their literal arguments.
func (s *jsMatcher) matchJS(pattern, value *sitter.Node, depth int) {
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

// The zero value is a computed key that may select any member. A
// statically known empty string is still one specific property.
type jsKey struct {
	name  string
	known bool
}

func (s *jsMatcher) jsMember(n *sitter.Node) (jsKey, *sitter.Node) {
	key, local := n, n
	switch n.Type() {
	case "pair", "pair_pattern":
		key, local = n.ChildByFieldName("key"), n.ChildByFieldName("value")
	case "method_definition":
		// The get token is distinct from a method named get.
		if first := n.Child(0); first == nil || first.Type() != "get" {
			return jsKey{}, nil
		}
		key, local = n.ChildByFieldName("name"), n.ChildByFieldName("body")
	case "object_assignment_pattern":
		key = n.ChildByFieldName("left")
	case "shorthand_property_identifier_pattern":
	default:
		return jsKey{}, nil
	}
	if key == nil {
		return jsKey{}, local
	}
	if key.Type() == "computed_property_name" {
		for _, part := range jsChildren(key) {
			if part.Type() != "comment" {
				key = part
				break
			}
		}
		switch key.Type() {
		case "string", "template_string", "number":
		default:
			return jsKey{}, local
		}
	}
	name := s.text[key.StartByte():key.EndByte()]
	if key.Type() == "template_string" && strings.Contains(name, "${") {
		return jsKey{}, local
	}
	if key.Type() == "number" {
		return numericJSKey(name), local
	}
	if key.Type() == "string" || key.Type() == "template_string" {
		if len(name) < 2 {
			return jsKey{}, local
		}
		name = name[1 : len(name)-1]
	}
	name, known := unescapeJSName(name)
	return jsKey{name: name, known: known}, local
}

// Compare the represented name without changing source offsets. Identifiers
// allow Unicode escapes and quoted keys can also use hex escapes.
func unescapeJSName(text string) (string, bool) {
	if !strings.Contains(text, "\\") {
		return text, true
	}
	var out strings.Builder
	for {
		part, rest, found := strings.Cut(text, "\\")
		out.WriteString(part)
		if !found {
			return out.String(), true
		}
		var digits string
		switch {
		case strings.HasPrefix(rest, "u{"):
			digits, text, found = strings.Cut(rest[2:], "}")
			if !found {
				return "", false
			}
		case len(rest) >= 5 && rest[0] == 'u':
			digits, text = rest[1:5], rest[5:]
		case len(rest) >= 3 && rest[0] == 'x':
			digits, text = rest[1:3], rest[3:]
		default:
			return "", false
		}
		n, err := strconv.ParseUint(digits, 16, 32)
		if err != nil || n > utf8.MaxRune {
			return "", false
		}
		r := rune(n)
		if !utf8.ValidRune(r) {
			return "", false
		}
		out.WriteRune(r)
	}
}

// Only numeric tokens undergo Number-to-string conversion. A quoted
// key such as "01" must remain distinct from the number 1.
func numericJSKey(text string) jsKey {
	raw, big := strings.CutSuffix(strings.ReplaceAll(text, "_", ""), "n")
	integer, err := strconv.ParseUint(raw, 0, 64)
	if big {
		if err == nil {
			return jsKey{strconv.FormatUint(integer, 10), true}
		}
		if strings.Trim(raw, "0123456789") == "" {
			return jsKey{raw, true}
		}
		return jsKey{}
	}
	number := float64(integer)
	if err != nil {
		number, err = strconv.ParseFloat(raw, 64)
		if math.IsInf(number, 1) {
			return jsKey{"Infinity", true}
		}
		if err != nil {
			return jsKey{}
		}
	}
	format := byte('f')
	if number >= 1e21 || number != 0 && number < 1e-6 {
		format = 'e'
	}
	name := strconv.FormatFloat(number, format, -1, 64)
	return jsKey{strings.Replace(name, "e-0", "e-", 1), true}
}

// Only the getter's own return expressions can supply the property.
// Keep conditions and returns in nested functions outside the binding.
func (s *jsMatcher) eachMemberValue(member *sitter.Node, visit func(*sitter.Node)) {
	if member.Type() != "statement_block" {
		visit(member)
		return
	}
	stack := []*sitter.Node{member}
	for len(stack) > 0 {
		n := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		*s.steps++
		switch n.Type() {
		case "return_statement":
			for _, value := range jsChildren(n) {
				if value.Type() != "comment" {
					visit(value)
					break
				}
			}
		case "function_declaration", "function_expression", "arrow_function",
			"generator_function", "generator_function_declaration", "method_definition":
			continue
		default:
			stack = append(stack, jsChildren(n)...)
		}
	}
}

func (s *jsMatcher) matchJSObject(pattern, value *sitter.Node, depth int) {
	claimed := make(map[jsKey]bool)
	whole := make(map[jsKey]bool)
	nested := make(map[jsKey][]*sitter.Node)
	rest := false
	for _, item := range jsChildren(pattern) {
		if item.Type() == "rest_pattern" {
			rest = s.jsCredential(item)
		} else if key, local := s.jsMember(item); local != nil {
			// Keep all aliases. Even an ordinary binding claims a key
			// and prevents it from being captured by a rest binding.
			claimed[key] = true
			if key.known && SecretName(key.name) {
				whole[key] = true
			} else if s.jsCredential(local) {
				if local.Type() == "identifier" {
					whole[key] = true
				} else {
					nested[key] = append(nested[key], local)
				}
			}
		}
	}
	for _, item := range jsChildren(value) {
		if item.Type() == "spread_element" {
			for _, inner := range jsChildren(item) {
				s.matchJS(pattern, inner, depth+1)
			}
			continue
		}
		key, member := s.jsMember(item)
		if member == nil {
			continue
		}
		mask := (rest && (!claimed[key] || !key.known)) ||
			whole[jsKey{}] || whole[key] || (!key.known && len(whole) > 0)
		if !mask && len(nested) == 0 {
			continue
		}
		s.eachMemberValue(member, func(value *sitter.Node) {
			if mask {
				s.markJS(value)
				return
			}
			bind := func(nodes []*sitter.Node) {
				for _, local := range nodes {
					s.matchJS(local, value, depth+1)
				}
			}
			if key.known {
				bind(nested[key])
				bind(nested[jsKey{}])
			} else {
				for _, group := range nested {
					bind(group)
				}
			}
		})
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

func (s *jsMatcher) matchJSArray(pattern, value *sitter.Node, depth int) {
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
