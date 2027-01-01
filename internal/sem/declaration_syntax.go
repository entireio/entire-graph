package sem

import (
	"context"
	"iter"
	"maps"
	"path"
	"slices"
	"sort"
	"strconv"
	"strings"

	sitter "github.com/smacker/go-tree-sitter"
)

// SourcePosition uses one-based lines and zero-based byte columns.
type SourcePosition struct{ Line, Column int }

func sourcePosition(p sitter.Point) SourcePosition {
	return SourcePosition{int(p.Row) + 1, int(p.Column)}
}

// DeclarationSyntax is a host-side view of a declaration. It does not
// participate in extraction, resolution or snapshot serialization.
type DeclarationSyntax struct {
	Start, Name, End                     SourcePosition
	Bases, Annotations                   []string
	Trait, Directive                     string
	Public, Private, Static, Override    bool
	Ambient, Expression, Metaclass, Test bool
	Interface, EnumConstant, EnumAlias   bool
	DefinitionRunsCode                   bool
}

// RustModule keeps the alternatives of a conditional path on its own
// declaration. An empty path means normal module lookup.
type RustModule struct {
	Include  string // Literal include paths are relative to the containing source file.
	Name     string
	Paths    []string
	Inline   bool
	Children []RustModule
}

// FileSyntax contains only facts needed after the tree has been released.
type FileSyntax struct {
	declarations            map[string][]*DeclarationSyntax
	CommentLines            map[int]bool
	Prototypes, ImplTargets map[SourcePosition]bool
	Exports                 map[string]bool
	MainPackage             bool
	RustModules             []RustModule
	tests                   [][2]SourcePosition
}

// Declaration joins the syntax tree to the graph by name and source range.
// An ambiguous position cannot justify excluding a name from the search.
func (f FileSyntax) Declaration(symbol SymbolRecord) *DeclarationSyntax {
	list := f.declarations[symbol.Name]
	i := sort.Search(len(list), func(i int) bool { return list[i].Name.Line >= symbol.StartLine })
	if i == len(list) || list[i].Name.Line > symbol.EndLine {
		return nil
	}
	if i+1 < len(list) && list[i+1].Name.Line == list[i].Name.Line {
		return nil
	}
	return list[i]
}

func (p SourcePosition) Before(q SourcePosition) bool {
	return p.Line < q.Line || p.Line == q.Line && p.Column < q.Column
}

func (f FileSyntax) InTest(p SourcePosition) bool {
	i := sort.Search(len(f.tests), func(i int) bool { return p.Before(f.tests[i][1]) })
	return i < len(f.tests) && !p.Before(f.tests[i][0])
}

// InspectFileSyntax parses the exact text being searched. On a missing
// grammar or a parse limit, retain all text as possible mentions and make
// no claims about declarations.
func InspectFileSyntax(ctx context.Context, file, language string, lines []string) FileSyntax {
	// The graph has already resolved aliases and extensionless scripts.
	// Retain the JSX variants where the grammar depends on the extension.
	ext := map[string]string{"C": ".c", "C#": ".cs", "Go": ".go", "Java": ".java", "JavaScript": ".js", "TypeScript": ".ts", "Python": ".py", "Rust": ".rs"}[language]
	if ext == "" || len(lines) == 0 {
		return FileSyntax{}
	}
	if suffix := strings.ToLower(path.Ext(file)); suffix == ".jsx" || suffix == ".tsx" {
		if treeSitterLanguages[suffix].language == language {
			ext = suffix
		}
	}
	spec := treeSitterLanguages[ext]
	if spec.grammar == nil {
		return FileSyntax{}
	}
	size := len(lines) - 1
	for _, line := range lines {
		size += len(line)
		if size > defaultMaxParseBytes {
			return FileSyntax{}
		}
	}
	parseCtx, cancel := context.WithTimeout(ctx, treeSitterParseTimeout)
	defer cancel()
	tree, src := parseScript(parseCtx, strings.Join(lines, "\n"), spec.grammar)
	if tree == nil {
		return FileSyntax{}
	}
	defer tree.Close()
	r := syntaxReader{ctx: ctx, src: src, lines: lines, language: language, expansionBytes: defaultMaxParseBytes}
	r.read(tree.RootNode(), syntaxScope{
		modules: &r.RustModules,
		ambient: strings.HasSuffix(file, ".d.ts") || strings.HasSuffix(file, ".d.mts") || strings.HasSuffix(file, ".d.cts"),
	}, 0)
	if r.cgo {
		r.CommentLines = nil
	}
	return r.FileSyntax
}

func (r *syntaxReader) read(root *sitter.Node, scope syntaxScope, depth int) {
	r.FileSyntax = FileSyntax{
		declarations: map[string][]*DeclarationSyntax{},
		CommentLines: map[int]bool{},
		Prototypes:   map[SourcePosition]bool{},
		ImplTargets:  map[SourcePosition]bool{},
		Exports:      map[string]bool{},
	}
	r.walk(root, scope, depth)
}

type syntaxReader struct {
	FileSyntax
	ctx            context.Context
	src            []byte
	lines          []string
	language       string
	cgo            bool
	expansionBytes int
	expansionDepth int
}

type syntaxScope struct {
	pythonDefinition                     *DeclarationSyntax
	pythonDecoratorRunsCode              bool
	ambient, test, exported, exportNames bool
	trait, directive                     string
	annotations                          []string
	modules                              *[]RustModule
	modulePaths                          []string
	macros                               map[string]rustMacro
}

func (r *syntaxReader) text(n *sitter.Node) string {
	if n == nil {
		return ""
	}
	return n.Content(r.src)
}

func (r *syntaxReader) comment(n *sitter.Node) string {
	if n.HasError() {
		return ""
	}
	start, end := n.StartPoint(), n.EndPoint()
	if strings.TrimSpace(r.lines[start.Row][:start.Column]) != "" {
		return ""
	}
	if r.language == "Go" {
		if fields := strings.Fields(r.text(n)); len(fields) > 0 {
			switch fields[0] {
			case "//export", "//go:linkname", "//go:wasmexport":
				return fields[0]
			}
			if strings.HasPrefix(fields[0], "//go:") {
				return ""
			}
		}
	}
	for row := start.Row; row <= end.Row; row++ {
		if row != end.Row || strings.TrimSpace(r.lines[row][end.Column:]) == "" {
			r.CommentLines[int(row)+1] = true
		}
	}
	return ""
}

// Walk siblings with a cursor. Repeated indexed access to a wide
// recovery node can rescan all preceding siblings for each child.
func syntaxChildren(n *sitter.Node) iter.Seq[*sitter.Node] {
	return func(yield func(*sitter.Node) bool) {
		if n.ChildCount() == 0 {
			return
		}
		cursor := sitter.NewTreeCursor(n)
		defer cursor.Close()
		if !cursor.GoToFirstChild() {
			return
		}
		for yield(cursor.CurrentNode()) && cursor.GoToNextSibling() {
		}
	}
}

// Attributes in Rust and directives in Go are siblings of the item.
// Decorators in Python and export statements wrap the item instead.
func (r *syntaxReader) walk(n *sitter.Node, scope syntaxScope, depth int) {
	if depth >= maxParseWalkDepth || r.ctx.Err() != nil {
		return
	}
	kind := n.Type()
	switch kind {
	case "identifier", "shorthand_property_identifier", "type_identifier":
		if scope.exportNames {
			r.Exports[r.text(n)] = true
		}
	case "class_body", "statement_block":
		scope.exportNames = false
	case "package_clause":
		r.MainPackage = r.text(n.NamedChild(0)) == "main"
	case "import_spec":
		r.cgo = r.cgo || r.language == "Go" && r.text(n.ChildByFieldName("path")) == "\"C\""
	case "ambient_declaration":
		scope.ambient = true
	case "export_statement":
		scope.exported = true
		if n.ChildByFieldName("declaration") == nil {
			scope.exportNames = true
		}
	case "assignment_expression":
		if r.language == "JavaScript" || r.language == "TypeScript" {
			if r.exportTarget(n.ChildByFieldName("left")) {
				scope.exportNames = true
			}
		}
	case "mod_item":
		if r.language == "Rust" && !scope.test {
			if name := r.text(n.ChildByFieldName("name")); name != "" {
				scope.modules = scope.addModule(name, n.ChildByFieldName("body") != nil)
			}
			scope.modulePaths = nil
		}
	case "macro_invocation":
		if r.language == "Rust" && !scope.test {
			r.macroModules(n, scope, depth)
		}
	case "impl_item":
		scope.trait = r.text(n.ChildByFieldName("trait"))
		target := n.ChildByFieldName("type")
		if target != nil && target.Type() == "generic_type" {
			target = target.ChildByFieldName("type")
		}
		if target != nil && target.Type() == "type_identifier" {
			r.ImplTargets[sourcePosition(target.StartPoint())] = true
		}
	case "declaration":
		if r.language == "C" {
			r.prototype(n)
		}
	}
	if name := r.declarationName(n); name != nil {
		d := DeclarationSyntax{
			Start: sourcePosition(n.StartPoint()), Name: sourcePosition(name.StartPoint()), End: sourcePosition(n.EndPoint()),
			Test: scope.test, Ambient: scope.ambient, Public: scope.exported,
			Trait: scope.trait, Directive: scope.directive, Annotations: scope.annotations,
		}
		d.Expression = kind == "function_expression" || kind == "class" || kind == "generator_function"
		d.EnumConstant = kind == "enum_constant"
		if typ := n.ChildByFieldName("type"); typ != nil {
			d.Interface = typ.Type() == "interface_type"
			d.EnumAlias = kind == "type_definition" && typ.Type() == "enum_specifier"
		}
		r.modifiers(n, &d)
		if r.language == "Python" && (kind == "class_definition" || kind == "function_definition") {
			// Every function evaluates its defaults when defined. Within a
			// class, a method header or nested class also affects its owner.
			if outer := scope.pythonDefinition; outer != nil {
				defer func() { outer.DefinitionRunsCode = outer.DefinitionRunsCode || d.DefinitionRunsCode }()
			}
			d.DefinitionRunsCode = scope.pythonDecoratorRunsCode
			scope.pythonDecoratorRunsCode = false
			scope.pythonDefinition = &d
		}
		key := r.text(name)
		if strings.HasPrefix(key, "#") {
			d.Name.Column++
		}
		r.declarations[key] = append(r.declarations[key], &d)
		scope.exported = false
		scope.trait = ""
		scope.annotations = nil
		scope.directive = ""
	}
	// Siblings may append different attributes to the inherited list.
	// Keep earlier declarations independent of later appends.
	scope.annotations = slices.Clip(scope.annotations)
	var deferredBody *sitter.Node
	if scope.pythonDefinition != nil && (kind == "function_definition" || kind == "lambda") {
		// Defaults and annotations can run before the body is called.
		deferredBody = n.ChildByFieldName("body")
	}
	localMacros := false
	pending := scope
	for child := range syntaxChildren(n) {
		if r.ctx.Err() != nil {
			return
		}
		if !child.IsNamed() {
			continue
		}
		switch child.Type() {
		case "comment", "line_comment", "block_comment":
			if directive := r.comment(child); directive != "" {
				pending.directive = directive
			}
			continue
		case "macro_definition":
			if r.language == "Rust" && !pending.test {
				if !localMacros {
					scope.macros = maps.Clone(scope.macros)
					if scope.macros == nil {
						scope.macros = make(map[string]rustMacro)
					}
					localMacros = true
				}
				scope.macros[r.text(child.ChildByFieldName("name"))] = rustMacro{child, r.src}
			}
		case "attribute_item":
			if r.language == "Rust" {
				attr := child.NamedChild(0)
				if attr != nil {
					name := r.text(attr.NamedChild(0))
					pending.annotations = append(pending.annotations, name)
					args := attr.ChildByFieldName("arguments")
					switch name {
					case "path":
						pending.modulePaths = []string{r.rustPath(attr.ChildByFieldName("value"))}
					case "cfg_attr":
						pending.modulePaths = r.conditionalPaths(args, pending.modulePaths)
					}
					if name == "cfg" && args != nil && args.NamedChildCount() == 1 && r.text(args.NamedChild(0)) == "test" {
						pending.test = true
					}
				}
				continue
			}
		case "decorator":
			pending.annotations = append(pending.annotations, r.annotation(child))
			if r.language == "Python" && !pending.pythonDecoratorRunsCode {
				pending.pythonDecoratorRunsCode = r.pythonDecoratorArguments(child, depth+1)
			}
			continue
		case "expression_statement":
			// A C macro before a definition parses as a call missing its semicolon.
			if r.language == "C" && child.HasError() && child.NamedChildCount() == 1 && child.NamedChild(0).Type() == "call_expression" {
				pending.annotations = append(pending.annotations, r.text(child.NamedChild(0).ChildByFieldName("function")))
				continue
			}
		}
		if pending.test && !scope.test {
			r.tests = append(r.tests, [2]SourcePosition{sourcePosition(child.StartPoint()), sourcePosition(child.EndPoint())})
		}
		if deferredBody != nil && child.Equal(deferredBody) {
			pending.pythonDefinition = nil
		} else if owner := pending.pythonDefinition; owner != nil && pythonMayRunCode(child.Type()) {
			owner.DefinitionRunsCode = true
		}
		r.walk(child, pending, depth+1)
		pending = scope
	}
}

func (scope syntaxScope) addModule(name string, inline bool) *[]RustModule {
	mods := append(*scope.modules, RustModule{
		Name: strings.TrimPrefix(name, "r#"), Paths: scope.modulePaths, Inline: inline,
	})
	*scope.modules = mods
	return &mods[len(mods)-1].Children
}

func (r *syntaxReader) rustPath(value *sitter.Node) string {
	if value != nil && value.Type() == "raw_string_literal" {
		return r.text(value.NamedChild(0))
	}
	name, _ := strconv.Unquote(r.text(value))
	return name
}

// cfg_attr arguments are token trees. Only path assignments after the
// predicate apply to the module. For a target-dependent predicate keep
// both possible layouts, without guessing the build configuration.
func (r *syntaxReader) conditionalPaths(args *sitter.Node, paths []string) []string {
	if args == nil {
		return paths
	}
	var group []*sitter.Node
	first, always := true, false
	for token := range syntaxChildren(args) {
		switch token.Type() {
		case "(", "line_comment", "block_comment":
			continue
		case ",", ")":
			if first {
				if len(group) == 2 && group[1].Type() == "token_tree" && group[1].NamedChildCount() == 0 {
					switch r.text(group[0]) {
					case "any":
						return paths
					case "all":
						always = true
					}
				}
				first = false
			} else if len(group) == 3 && r.text(group[0]) == "path" && group[1].Type() == "=" {
				if value := r.rustPath(group[2]); value != "" {
					if always {
						return []string{value}
					}
					if len(paths) == 0 {
						paths = []string{""}
					}
					paths = append(paths, value)
				}
			}
			group = group[:0]
		default:
			group = append(group, token)
		}
	}
	return paths
}

// Keep the definition's source with its nodes. An invocation in an expanded
// item can refer to a macro defined in a different syntax tree.
type rustMacro struct {
	def *sitter.Node
	src []byte
}

// Delimiters of the outer matcher do not participate in arm selection.
func rustTokens(group *sitter.Node) []*sitter.Node {
	var tokens []*sitter.Node
	for token := range syntaxChildren(group) {
		switch token.Type() {
		case "line_comment", "block_comment":
			continue
		}
		if token.StartByte() != group.StartByte() && token.EndByte() != group.EndByte() {
			tokens = append(tokens, token)
		}
	}
	return tokens
}

// Try arms in declaration order. Only a proven mismatch permits trying
// another arm. Stop on matchers whose meaning we cannot determine.
func (m rustMacro) selectArm(args []*sitter.Node, src []byte) (*sitter.Node, map[string]string) {
rules:
	for rule := range syntaxChildren(m.def) {
		if rule.Type() != "macro_rule" {
			continue
		}
		pattern, body := rule.ChildByFieldName("left"), rule.ChildByFieldName("right")
		if pattern == nil || body == nil || rule.HasError() {
			return nil, nil
		}
		tokens := rustTokens(pattern)
		var bindings map[string]string
		for i, token := range tokens {
			if token.Type() != "token_binding_pattern" {
				if token.Type() == "token_repetition_pattern" || token.Type() == "token_tree_pattern" {
					return nil, nil
				}
				if i >= len(args) || token.Content(m.src) != args[i].Content(src) {
					continue rules
				}
				continue
			}
			kind, key := token.ChildByFieldName("type"), token.ChildByFieldName("name")
			if kind == nil || key == nil {
				return nil, nil
			}
			if bindings == nil {
				bindings = make(map[string]string)
			}
			switch kind.Content(m.src) {
			case "item":
				// Only transparent forwarding is safe without parsing the
				// captured item separately. Never infer a fixed output from
				// arbitrary tokens that might not match an item at all.
				output := rustTokens(body)
				if len(args) == 0 {
					continue rules
				}
				if len(tokens) != 1 || len(output) != 1 || output[0].Content(m.src) != key.Content(m.src) {
					return nil, nil
				}
				bindings[key.Content(m.src)] = string(src[args[0].StartByte():args[len(args)-1].EndByte()])
				return body, bindings
			case "ident":
				if i >= len(args) || strings.HasSuffix(args[i].Type(), "_literal") {
					continue rules
				}
				if args[i].Type() != "identifier" {
					return nil, nil
				}
			case "literal":
				if i >= len(args) || args[i].Type() == "identifier" {
					continue rules
				}
				if !strings.HasSuffix(args[i].Type(), "_literal") {
					return nil, nil
				}
			case "tt":
				if i >= len(args) {
					continue rules
				}
			default:
				return nil, nil
			}
			bindings[key.Content(m.src)] = args[i].Content(src)
		}
		if len(tokens) == len(args) {
			return body, bindings
		}
	}
	return nil, nil
}

// Substitute only parsed metavariables. Preserve the spelling and spacing
// of every other token, including strings and comments.
func (m rustMacro) expand(body *sitter.Node, bindings map[string]string, limit int) string {
	var out strings.Builder
	start := body.StartByte() + 1
	var visit func(*sitter.Node, int) bool
	visit = func(group *sitter.Node, depth int) bool {
		if depth >= maxParseWalkDepth {
			return false
		}
		for token := range syntaxChildren(group) {
			switch token.Type() {
			case "metavariable":
				value, ok := bindings[token.Content(m.src)]
				if !ok || out.Len()+int(token.StartByte()-start)+len(value) > limit {
					return false
				}
				out.Write(m.src[start:token.StartByte()])
				out.WriteString(value)
				start = token.EndByte()
			case "token_tree":
				if !visit(token, depth+1) {
					return false
				}
			case "token_repetition":
				return false
			}
		}
		return true
	}
	if !visit(body, 0) || out.Len()+int(body.EndByte()-1-start) > limit {
		return ""
	}
	out.Write(m.src[start : body.EndByte()-1])
	return out.String()
}

func (r *syntaxReader) macroModules(call *sitter.Node, scope syntaxScope, depth int) {
	// Bound recursive expansion separately from ordinary syntax nesting.
	if r.expansionDepth >= 128 || r.expansionBytes <= 0 {
		return
	}
	parent := call.Parent()
	if parent != nil && parent.Type() == "expression_statement" {
		parent = parent.Parent()
	}
	if parent == nil || (parent.Type() != "source_file" && parent.Type() != "declaration_list") || call.HasError() {
		return
	}
	args := call.NamedChild(int(call.NamedChildCount()) - 1)
	if args == nil || args.Type() != "token_tree" {
		return
	}
	name := r.text(call.ChildByFieldName("macro"))
	if macro, ok := scope.macros[name]; ok {
		if body, bindings := macro.selectArm(rustTokens(args), r.src); body != nil {
			r.expandedItems(macro.expand(body, bindings, r.expansionBytes), scope, depth)
		}
		return
	}
	switch {
	case name == "include" || name == "core::include" || name == "std::include":
		tokens := rustTokens(args)
		if len(tokens) == 1 || len(tokens) == 2 && tokens[1].Type() == "," {
			if tokens[0].Type() != "string_literal" && tokens[0].Type() != "raw_string_literal" {
				return
			}
			if file := r.rustPath(tokens[0]); file != "" {
				*scope.modules = append(*scope.modules, RustModule{Include: file})
			}
		}
	case name == "cfg_if" || strings.HasSuffix(name, "::cfg_if"):
		// Only the branch bodies contain items. Attribute arguments
		// and the inputs of arbitrary macros are data.
		for token := range syntaxChildren(args) {
			if token.Type() == "token_tree" && token.Child(0).Type() == "{" {
				r.expandedItems(string(r.src[token.StartByte()+1:token.EndByte()-1]), scope, depth)
			}
		}
	}
}

// Parse selected output as Rust items so attributes and inline scopes obey
// the same rules as written declarations. Only module links escape the
// temporary tree. Charge each parse against a shared per-file budget.
func (r *syntaxReader) expandedItems(items string, scope syntaxScope, depth int) {
	if items == "" || depth >= maxParseWalkDepth || r.ctx.Err() != nil {
		return
	}
	// Count at least a KiB for parser setup, even for tiny expansions.
	r.expansionBytes -= max(len(items), 1024)
	if r.expansionBytes < 0 {
		return
	}
	ctx, cancel := context.WithTimeout(r.ctx, treeSitterParseTimeout)
	defer cancel()
	tree, src := parseScript(ctx, items, treeSitterLanguages[".rs"].grammar)
	if tree == nil {
		return
	}
	defer tree.Close()
	if !tree.RootNode().HasError() {
		nested := syntaxReader{ctx: r.ctx, src: src, lines: strings.Split(items, "\n"), language: "Rust", expansionBytes: r.expansionBytes, expansionDepth: r.expansionDepth + 1}
		nested.read(tree.RootNode(), syntaxScope{modules: scope.modules, macros: scope.macros}, depth+1)
		r.expansionBytes = nested.expansionBytes
	}
}

func (r *syntaxReader) declarationName(n *sitter.Node) *sitter.Node {
	switch n.Type() {
	case "function_definition", "type_definition":
		if r.language == "C" {
			return cDeclaratorName(n)
		}
	case "enum_constant", "function_item", "struct_item", "enum_item", "union_item", "trait_item", "type_item",
		"class_definition", "class_declaration", "interface_declaration", "record_declaration", "struct_declaration", "enum_declaration",
		"method_declaration", "function_declaration", "method_definition", "function_expression", "class", "abstract_class_declaration",
		"type_spec", "type_alias", "type_alias_declaration", "generator_function", "generator_function_declaration", "function_signature",
		"public_field_definition", "field_definition", "property_declaration", "delegate_declaration":
	case "variable_declarator":
		if r.language != "TypeScript" && r.language != "JavaScript" {
			return nil
		}
	case "pair":
		if r.language == "JavaScript" || r.language == "TypeScript" {
			return n.ChildByFieldName("key")
		}
		return nil
	default:
		return nil
	}
	return n.ChildByFieldName("name")
}

func cDeclaratorName(n *sitter.Node) *sitter.Node {
	for n != nil {
		switch n.Type() {
		case "identifier", "type_identifier":
			return n
		case "parenthesized_declarator":
			n = n.NamedChild(0)
		default:
			n = n.ChildByFieldName("declarator")
		}
	}
	return nil
}

func (r *syntaxReader) prototype(n *sitter.Node) {
	if n.HasError() {
		return
	}
	d := n.ChildByFieldName("declarator")
	if d == nil || d.Type() != "function_declarator" {
		return
	}
	name := d.ChildByFieldName("declarator")
	if name == nil || name.Type() != "identifier" {
		return
	}
	static := false
	for child := range syntaxChildren(n) {
		switch child.Type() {
		case "storage_class_specifier":
			static = static || r.text(child) == "static"
		case "attribute_specifier", "attribute_declaration":
			return
		}
	}
	params := d.ChildByFieldName("parameters")
	if static && params != nil && params.EndByte() == d.EndByte() {
		r.Prototypes[sourcePosition(name.StartPoint())] = true
	}
}

func (r *syntaxReader) annotation(n *sitter.Node) string {
	if name := n.ChildByFieldName("name"); name != nil {
		return r.text(name)
	}
	expr := n.NamedChild(0)
	if expr != nil && (expr.Type() == "call" || expr.Type() == "call_expression") {
		expr = expr.ChildByFieldName("function")
	}
	return r.text(expr)
}

func (r *syntaxReader) modifiers(n *sitter.Node, d *DeclarationSyntax) {
	for child := range syntaxChildren(n) {
		switch child.Type() {
		case "class_body", "enum_body":
			if !d.Ambient && (r.language == "JavaScript" || r.language == "TypeScript") {
				d.DefinitionRunsCode = jsInitialization(n, 0)
			}
		case "formal_parameters":
			if r.language == "TypeScript" && n.Type() == "method_definition" && hasParameterDecorator(child) {
				d.DefinitionRunsCode = true
			}
		case "modifiers", "attribute_list":
			r.modifiers(child, d)
		case "modifier", "accessibility_modifier", "storage_class_specifier", "visibility_modifier", "public", "private", "protected", "static", "override_modifier":
			switch r.text(child) {
			case "pub", "public", "protected":
				d.Public = true
			case "private":
				d.Private = true
			case "static":
				d.Static = true
			case "override":
				d.Override = true
			}
		case "annotation", "marker_annotation", "attribute", "decorator":
			d.Annotations = append(d.Annotations, r.annotation(child))
		case "attribute_specifier", "attribute_declaration":
			d.Annotations = append(d.Annotations, "attribute")
		case "superclass", "super_interfaces", "extends_interfaces", "class_heritage", "extends_type_clause", "base_list":
			r.bases(child, d)
		case "argument_list":
			if n.Type() == "class_definition" {
				r.bases(child, d)
			}
		}
	}
}

// Even a decorator treated as a plain annotation can evaluate its arguments.
// Check the values with the same body boundaries as function defaults.
func (r *syntaxReader) pythonDecoratorArguments(decorator *sitter.Node, depth int) bool {
	call := decorator.NamedChild(0)
	if call == nil || call.Type() != "call" {
		return false
	}
	args := call.ChildByFieldName("arguments")
	if args == nil || args.Type() != "argument_list" {
		return true
	}
	var effects DeclarationSyntax
	for arg := range syntaxChildren(args) {
		if !arg.IsNamed() || arg.Type() == "comment" {
			continue
		}
		if arg.Type() != "keyword_argument" && pythonMayRunCode(arg.Type()) {
			return true
		}
		r.walk(arg, syntaxScope{pythonDefinition: &effects}, depth+3)
		if effects.DefinitionRunsCode {
			return true
		}
	}
	return false
}

// The walk checks the children of these containers separately. Treat other
// operations conservatively: even a property read can invoke a descriptor.
func pythonMayRunCode(kind string) bool {
	switch kind {
	case "block", "pass_statement", "expression_statement", "assignment",
		"class_definition", "argument_list", "decorated_definition", "function_definition",
		"lambda", "lambda_parameters", "parameters", "default_parameter", "typed_parameter",
		"typed_default_parameter", "list_splat_pattern", "dictionary_splat_pattern",
		"keyword_separator", "positional_separator", "type", "identifier", "parenthesized_expression", "ellipsis",
		"list", "tuple", "dictionary", "pair", "set", "integer", "float", "true", "false", "none",
		"string", "string_start", "string_content", "string_end", "escape_sequence", "concatenated_string":
		return false
	}
	return true
}

// Follow only the parts evaluated when a class or enum is defined. An
// inline class in one of those expressions has the same boundary of its own.
func jsInitialization(n *sitter.Node, depth int) bool {
	if depth >= maxParseWalkDepth {
		return true
	}
	for child := range syntaxChildren(n) {
		switch child.Type() {
		case "const":
			// A const enum has only compile-time members.
			return false
		case "enum_body":
			for member := range syntaxChildren(child) {
				if member.Type() == "enum_assignment" && enumValueRunsCode(member.ChildByFieldName("value"), depth+1) {
					return true
				}
			}
		case "class_heritage":
			for base := range syntaxChildren(child) {
				if !base.IsNamed() || base.Type() == "comment" || base.Type() == "implements_clause" {
					continue
				}
				// JavaScript gives the expression directly. TypeScript wraps
				// it with separate, erased type arguments.
				if base.Type() == "extends_clause" {
					base = base.ChildByFieldName("value")
				}
				if value := jsValue(base); value != nil && value.Type() != "identifier" && mayRunCode(value, depth+1) {
					return true
				}
			}
		case "class_body":
			if classInitialization(child, depth+1) {
				return true
			}
		}
	}
	return false
}

// Arithmetic on literal values and earlier enum members is common in flags.
// Retain calls and property reads even when nested inside that arithmetic.
func enumValueRunsCode(value *sitter.Node, depth int) bool {
	if depth >= maxParseWalkDepth {
		return true
	}
	value = jsValue(value)
	if value == nil {
		return false
	}
	switch value.Type() {
	case "identifier":
		return false
	case "unary_expression":
		return enumValueRunsCode(value.ChildByFieldName("argument"), depth+1)
	case "binary_expression":
		return enumValueRunsCode(value.ChildByFieldName("left"), depth+1) ||
			enumValueRunsCode(value.ChildByFieldName("right"), depth+1)
	}
	return mayRunCode(value, depth)
}

// Computed keys and decorators run even on instance members. Field values
// wait for construction unless static. Method defaults and bodies wait too.
func classInitialization(body *sitter.Node, depth int) bool {
members:
	for member := range syntaxChildren(body) {
		switch member.Type() {
		case "class_static_block", "decorator":
			return true
		case "field_definition", "public_field_definition", "method_definition":
			static := false
			for child := range syntaxChildren(member) {
				switch child.Type() {
				case "static":
					static = true
				case "decorator":
					return true
				case "declare", "abstract":
					// An erased field has no runtime key or initializer.
					continue members
				case "formal_parameters":
					if hasParameterDecorator(child) {
						return true
					}
				case "computed_property_name":
					if mayRunCode(child, depth) {
						return true
					}
				}
			}
			if static && mayRunCode(member.ChildByFieldName("value"), depth) {
				return true
			}
		}
	}
	return false
}

func hasParameterDecorator(params *sitter.Node) bool {
	for param := range syntaxChildren(params) {
		if param.ChildByFieldName("decorator") != nil {
			return true
		}
	}
	return false
}

// Strip expression wrappers without mistaking a comment or type for a value.
func jsValue(value *sitter.Node) *sitter.Node {
	for value != nil {
		switch value.Type() {
		case "computed_property_name", "parenthesized_expression", "as_expression", "satisfies_expression", "non_null_expression", "type_assertion":
			var expr *sitter.Node
			for child := range syntaxChildren(value) {
				if child.IsNamed() && child.Type() != "comment" && child.Type() != "type_arguments" {
					expr = child
					break
				}
			}
			value = expr
		default:
			return value
		}
	}
	return nil
}

// Creating a function defers its body. Be conservative about other values:
// even reading a property can invoke a getter.
func mayRunCode(value *sitter.Node, depth int) bool {
	value = jsValue(value)
	if value == nil {
		return false
	}
	switch value.Type() {
	case "number", "string", "true", "false", "null", "regex", "arrow_function", "function_expression", "generator_function":
		return false
	case "class":
		return jsInitialization(value, depth+1)
	}
	return true
}

func (r *syntaxReader) bases(list *sitter.Node, d *DeclarationSyntax) {
	for base := range syntaxChildren(list) {
		if !base.IsNamed() {
			continue
		}
		switch base.Type() {
		case "type_list", "extends_clause", "implements_clause":
			r.bases(base, d)
			continue
		case "keyword_argument":
			if r.text(base.ChildByFieldName("name")) == "metaclass" {
				d.Metaclass = true
			}
			continue
		case "comment", "type_arguments":
			continue
		case "subscript", "generic_type", "generic_name":
			base = base.NamedChild(0)
		}
		if name := r.text(base); name != "" {
			d.Bases = append(d.Bases, name)
		}
	}
}

func (r *syntaxReader) exportTarget(n *sitter.Node) bool {
	for n != nil && n.Type() == "member_expression" {
		obj := n.ChildByFieldName("object")
		if obj == nil {
			return false
		}
		if obj.Type() == "identifier" {
			return r.text(obj) == "exports" || r.text(obj) == "module" && r.text(n.ChildByFieldName("property")) == "exports"
		}
		n = obj
	}
	return false
}
