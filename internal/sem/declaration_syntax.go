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
}

// RustModule keeps the alternatives of a conditional path on its own
// declaration. An empty path means normal module lookup.
type RustModule struct {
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
	r := syntaxReader{ctx: ctx, src: src, lines: lines, language: language, FileSyntax: FileSyntax{
		declarations: map[string][]*DeclarationSyntax{},
		CommentLines: map[int]bool{},
		Prototypes:   map[SourcePosition]bool{},
		ImplTargets:  map[SourcePosition]bool{},
		Exports:      map[string]bool{},
	}}
	r.walk(tree.RootNode(), syntaxScope{
		modules: &r.RustModules,
		ambient: strings.HasSuffix(file, ".d.ts") || strings.HasSuffix(file, ".d.mts") || strings.HasSuffix(file, ".d.cts"),
	}, 0)
	if r.cgo {
		r.CommentLines = nil
	}
	return r.FileSyntax
}

type syntaxReader struct {
	FileSyntax
	ctx      context.Context
	src      []byte
	lines    []string
	language string
	cgo      bool
}

type syntaxScope struct {
	ambient, test, exported, exportNames bool
	trait, directive                     string
	annotations                          []string
	modules                              *[]RustModule
	modulePaths                          []string
	macros                               map[string]*sitter.Node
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
						scope.macros = make(map[string]*sitter.Node)
					}
					localMacros = true
				}
				scope.macros[r.text(child.ChildByFieldName("name"))] = child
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

// A macro's token tree contains keywords and delimiters, not mod_item
// nodes. Inspect item tokens at the invocation site. A dormant macro or
// a different arm must not publish a sibling binary's modules.
func (r *syntaxReader) macroModules(call *sitter.Node, scope syntaxScope, depth int) {
	args := call.NamedChild(1)
	if args == nil || args.Type() != "token_tree" {
		return
	}
	name := r.text(call.ChildByFieldName("macro"))
	def := scope.macros[name]
	if def == nil {
		// Conditional item blocks contain the declarations themselves.
		// Arbitrary macro input (for example stringify!) is just data.
		if name == "cfg_if" || strings.HasSuffix(name, "::cfg_if") {
			r.moduleTokens(args, scope, depth, "", "")
		}
		return
	}
	for rule := range syntaxChildren(def) {
		if rule.Type() != "macro_rule" {
			continue
		}
		pattern, body := rule.ChildByFieldName("left"), rule.ChildByFieldName("right")
		if pattern == nil || body == nil {
			continue
		}
		if pattern.ChildCount() == 2 && args.ChildCount() == 2 {
			r.moduleTokens(body, scope, depth, "", "")
			return
		}
		if pattern.ChildCount() != 3 || pattern.Child(1).Type() != "token_binding_pattern" {
			continue
		}
		binding := pattern.Child(1)
		key := r.text(binding.ChildByFieldName("name"))
		switch r.text(binding.ChildByFieldName("type")) {
		case "ident":
			if args.ChildCount() == 3 && args.Child(1).Type() == "identifier" {
				r.moduleTokens(body, scope, depth, key, r.text(args.Child(1)))
				return
			}
		case "item":
			if body.ChildCount() == 3 && r.text(body.Child(1)) == key {
				r.moduleTokens(args, scope, depth, "", "")
				return
			}
		}
	}
}

func (r *syntaxReader) moduleTokens(tokens *sitter.Node, scope syntaxScope, depth int, key, value string) {
	if tokens == nil || depth >= maxParseWalkDepth {
		return
	}
	var keyword bool
	var name string
	for token := range syntaxChildren(tokens) {
		if r.ctx.Err() != nil {
			return
		}
		switch token.Type() {
		case "line_comment", "block_comment":
			continue
		case "identifier", "metavariable":
			if keyword {
				name = r.text(token)
				if name == key {
					name = value
				}
				keyword = false
				continue
			}
		case ";":
			if name != "" {
				scope.addModule(name, false)
			}
		case "token_tree":
			nested := scope
			if name != "" {
				nested.modules = scope.addModule(name, true)
			}
			r.moduleTokens(token, nested, depth+1, key, value)
		}
		keyword, name = token.Type() == "mod", ""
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
