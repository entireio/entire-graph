package sem

import (
	"context"
	"iter"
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

// RustModule identifies an out-of-line module relative to its declaring file.
// Dir is the chain of inline modules enclosing the declaration.
type RustModule struct {
	Dir, Name, Path string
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
	r.walk(tree.RootNode(), syntaxScope{ambient: strings.HasSuffix(file, ".d.ts") || strings.HasSuffix(file, ".d.mts") || strings.HasSuffix(file, ".d.cts")}, 0)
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
	moduleDir, modulePath                string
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
		if r.language == "Rust" {
			name := strings.TrimPrefix(r.text(n.ChildByFieldName("name")), "r#")
			if n.ChildByFieldName("body") == nil {
				if name != "" && !scope.test {
					r.RustModules = append(r.RustModules, RustModule{Dir: scope.moduleDir, Name: name, Path: scope.modulePath})
				}
			} else {
				scope.moduleDir = path.Join(scope.moduleDir, name)
			}
			scope.modulePath = ""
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
		case "attribute_item":
			if r.language == "Rust" {
				attr := child.NamedChild(0)
				if attr != nil {
					name := r.text(attr.NamedChild(0))
					pending.annotations = append(pending.annotations, name)
					if name == "path" {
						pending.modulePath, _ = strconv.Unquote(r.text(attr.ChildByFieldName("value")))
					}
					args := attr.ChildByFieldName("arguments")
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
