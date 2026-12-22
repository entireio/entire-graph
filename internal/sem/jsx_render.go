package sem

import (
	"context"
	"regexp"
	"slices"
	"strings"

	sitter "github.com/smacker/go-tree-sitter"
)

// Only direct object methods and static class methods can be selected on
// the binding itself. A similarly named nested or instance method cannot.
func (w *jsScopeWalker) addJSXMethods(decl, body *sitter.Node) {
	if !validNode(body) || (body.Type() != "class_body" && body.Type() != "object") {
		return
	}
	for i := 0; i < int(body.NamedChildCount()); i++ {
		method := body.NamedChild(i)
		// A function-valued field has a method symbol at the same offset.
		// Non-callable fields are excluded by the symbol-kind check.
		switch method.Type() {
		case "method_definition", "public_field_definition", "field_definition":
		default:
			continue
		}
		if body.Type() == "class_body" {
			static := false
			for j := 0; j < int(method.ChildCount()); j++ {
				if method.Child(j).Type() == "static" {
					static = true
					break
				}
			}
			if !static {
				continue
			}
		}
		w.state.jsxMethodOwners[int(method.StartByte())] = int(decl.StartByte())
	}
}

// Only direct value exports are addressable as namespace members. Keep
// offsets so a same-named private or nested declaration cannot be selected.
func (w *jsScopeWalker) addJSXNamespaceExports(namespace string, body *sitter.Node) {
	add := func(n *sitter.Node) {
		name := n.ChildByFieldName("name")
		if !validNode(name) {
			return
		}
		key := namespace + "." + name.Content(w.src)
		if _, exists := w.state.jsxExports[key]; exists {
			w.state.jsxExports[key] = -1
		} else {
			w.state.jsxExports[key] = int(n.StartByte())
		}
	}
	for i := 0; i < int(body.NamedChildCount()); i++ {
		stmt := body.NamedChild(i)
		if stmt.Type() != "export_statement" {
			continue
		}
		decl := stmt.ChildByFieldName("declaration")
		if !validNode(decl) {
			continue
		}
		switch decl.Type() {
		case "function_declaration", "class_declaration", "abstract_class_declaration":
			add(decl)
		case "lexical_declaration", "variable_declaration":
			for j := 0; j < int(decl.NamedChildCount()); j++ {
				add(decl.NamedChild(j))
			}
		}
	}
}

// The type-only modifier is a keyword token. A runtime import named
// "type" is an identifier, including in `import { type as Child }`.
func jsxTypeOnly(node *sitter.Node) bool {
	for i := 0; i < int(node.ChildCount()); i++ {
		if node.Child(i).Type() == "type" {
			return true
		}
	}
	return false
}

// Retain the import form as well as the module. A namespace is only a
// receiver, a type-only import has no runtime value, and a default binding
// need not share the exported declaration's name.
func (w *jsScopeWalker) addJSXImports(node *sitter.Node) {
	source := node.ChildByFieldName("source")
	if !validNode(source) || jsxTypeOnly(node) {
		return
	}
	module := strings.Trim(source.Content(w.src), "'\"")
	add := func(local, member string) {
		w.state.jsxImports[local] = append(w.state.jsxImports[local], jsImportBinding{Module: module, Imported: member, Namespace: member == "*"})
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		clause := node.NamedChild(i)
		if clause.Type() != "import_clause" {
			continue
		}
		for j := 0; j < int(clause.NamedChildCount()); j++ {
			item := clause.NamedChild(j)
			switch item.Type() {
			case "identifier":
				add(item.Content(w.src), "default")
			case "namespace_import":
				if id := item.NamedChild(0); validNode(id) {
					add(id.Content(w.src), "*")
				}
			case "named_imports":
				for k := 0; k < int(item.NamedChildCount()); k++ {
					spec := item.NamedChild(k)
					name := spec.ChildByFieldName("name")
					if !validNode(name) || jsxTypeOnly(spec) {
						continue
					}
					local := name
					if alias := spec.ChildByFieldName("alias"); validNode(alias) {
						local = alias
					}
					add(local.Content(w.src), name.Content(w.src))
				}
			}
		}
	}
}

// The innermost binding wins, including parameters and destructuring. Only
// declarations with an exact source range can supply a local component.
func (s *jsScanState) jsxBinding(site jsDottedCall) *jsBindingScope {
	var closest *jsBindingScope
	for _, bindings := range [][]jsBindingScope{s.bindings, s.mergedBindings} {
		for i := range bindings {
			b := &bindings[i]
			if b.Name != site.parts[0] || b.startByte >= site.startByte || b.endByte <= site.startByte {
				continue
			}
			// An overload signature contributes no second runtime binding.
			if s.jsxSignatures[b.declarationStart] {
				continue
			}
			if closest == nil || b.startByte > closest.startByte {
				closest = b
			} else if b.startByte == closest.startByte {
				closest = &jsBindingScope{startByte: b.startByte, declarationStart: -1}
			}
		}
	}
	return closest
}

type renderCalls struct {
	positions map[[2]string]int
	edges     []RelationRecord
}

// Collect in opening-tag order. Attach the sites to ordinary calls as they
// stream past, then emit the remaining pairs in first-occurrence order.
func (r *renderCalls) merge(edge *RelationRecord) {
	if edge.Type != "CALLS" {
		return
	}
	i, ok := r.positions[[2]string{edge.FromID, edge.ToID}]
	if !ok {
		return
	}
	delete(r.positions, [2]string{edge.FromID, edge.ToID})
	render := &r.edges[i]
	for _, site := range render.Evidence {
		appendRelationEvidence(edge, site)
	}
	edge.EvidenceDropped += render.EvidenceDropped
	render.FromID = ""
}

func (r *renderCalls) flush(emit func(RelationRecord)) {
	for _, edge := range r.edges {
		if edge.FromID != "" {
			emit(edge)
		}
	}
}

// A wildcard barrel can have a private helper with the same name as an
// exported declaration. Check named bindings before resolving uniqueness.
var jsxValueExport = regexp.MustCompile(`\bexport\s+(?:async\s+)?(?:function|class|const|let|var)\s+([A-Za-z_$][\w$]*)`)

// Only the first declarator directly follows the export keyword. Follow the
// declaration across commas, ignoring declarations inside initializer bodies.
var jsxDeclarationToken = regexp.MustCompile(`\b(export\s+)?(?:const|let|var)\s+|[;{}()\[\]]`)

func jsxNamedExport(source, name string, start int) bool {
	source = stripCodeLiteralsAndComments(source)
	for _, m := range jsxValueExport.FindAllStringSubmatch(source, -1) {
		if m[1] == name {
			return true
		}
	}
	if start > 0 && start <= len(source) && strings.HasSuffix(strings.TrimSpace(source[:start]), ",") {
		exported, depth := false, 0
		for _, match := range jsxDeclarationToken.FindAllStringSubmatchIndex(source[:start], -1) {
			switch source[match[0]] {
			case '(', '{', '[':
				depth++
			case ')', '}', ']':
				depth--
			default:
				if depth == 0 {
					exported = match[2] >= 0
				}
			}
		}
		if exported && depth == 0 {
			return true
		}
	}
	for list := range jsLocalExportLists(source) {
		for _, item := range strings.Split(list, ",") {
			// Only value bindings count. "type Name" exports no runtime component.
			fields := strings.Fields(item)
			if len(fields) == 1 && fields[0] == name || len(fields) == 3 && fields[0] == name && fields[1] == "as" && fields[2] == name {
				return true
			}
		}
	}
	return false
}

var jsxStaticMember = regexp.MustCompile(`^(?:public\s+)?static\s+`)

// Class members carry container IDs. Object methods need the exact binding
// captured by the parser to distinguish nested and sibling object literals.
func jsxImportedMember(receiver *SymbolRecord, methods []SymbolRecord, read contentReader) *SymbolRecord {
	var target *SymbolRecord
	for i := range methods {
		method := &methods[i]
		if method.Kind != "method" || method.bodyless || method.FilePath != receiver.FilePath {
			continue
		}
		switch receiver.Kind {
		case "variable":
			if method.jsObjectOwner == 0 || int(method.jsObjectOwner) != receiver.sourceStartByte {
				continue
			}
		case "class":
			// Fast snapshots discard signatures, but retain the declaration span.
			source, ok := read(receiver.FilePath)
			if !ok || method.ContainerID != receiver.ID || method.sourceEndByte > len(source) ||
				!jsxStaticMember.MatchString(source[method.sourceStartByte:method.sourceEndByte]) {
				continue
			}
		default:
			return nil
		}
		if target != nil {
			return nil
		}
		target = method
	}
	return target
}

func (s *jsScanState) renderCalls(ctx context.Context, path string, symbols []SymbolRecord, global map[string][]SymbolRecord, manifests manifestImportResolver, files map[string]bool, read contentReader, evidence bool) renderCalls {
	read = cachingContentReader(read)
	all, resolved, aliases := s.jsxImportTargets(path, manifests, files, read)
	// A candidate in the immutable global index identifies the file, name
	// and exact declarator. Both positive and negative checks can be reused.
	namedExports := map[*SymbolRecord]bool{}
	calls := renderCalls{positions: map[[2]string]int{}}
	for _, site := range s.renders {
		if ctx.Err() != nil {
			break
		}
		var owner *SymbolRecord
		width := 0
		for i := range symbols {
			sym := &symbols[i]
			start, end := s.symbolByteRange(*sym)
			if start <= site.startByte && site.startByte < end && (owner == nil || end-start < width) {
				width = end - start
				owner = sym
			}
		}
		if owner == nil {
			continue
		}
		tag := strings.Join(site.parts, ".")
		binding := s.jsxBinding(site)
		namespaceMember := false
		if len(site.parts) > 1 && len(s.jsxExports) != 0 {
			if offset, found := s.jsxExports[s.qualifiedNamespaceCall(site)]; found {
				binding = &jsBindingScope{declarationStart: offset}
				namespaceMember = true
			}
		}
		name := aliases[tag]
		imp, field, ok := s.jsxImport(site.parts)
		if binding != nil {
			if !namespaceMember && len(site.parts) > 2 {
				continue
			}
			name = site.parts[len(site.parts)-1]
		} else if !ok {
			continue
		}
		importedMember := binding == nil && field != ""
		var target *SymbolRecord
		for i := range global[name] {
			sym := &global[name][i]
			if sym.bodyless {
				continue
			}
			if binding != nil {
				if sym.FilePath != path || binding.declarationStart < 0 {
					continue
				}
				if !namespaceMember && len(site.parts) == 2 {
					if start, ok := s.jsxMethodOwners[sym.sourceStartByte]; sym.Kind != "method" || !ok || start != binding.declarationStart {
						continue
					}
				} else if sym.sourceStartByte != binding.declarationStart || (sym.Kind != "function" && sym.Kind != "class") {
					continue
				}
			} else {
				if sym.Local || sym.ContainerID != "" || (sym.Kind != "function" && sym.Kind != "class" && !(importedMember && sym.Kind == "variable")) {
					continue
				}
				if !slices.Contains(resolved[tag], resolvedImportPathPrefix+sym.FilePath) {
					continue
				}
				if imp.Imported != "default" && name == imp.Imported {
					source, _ := read(sym.FilePath)
					exported, checked := namedExports[sym]
					if !checked {
						exported = jsxNamedExport(source, name, sym.sourceStartByte)
						namedExports[sym] = exported
					}
					// A barrel may explicitly re-export the default using the
					// same name as its declaration or file-derived identity.
					if !exported && (len(all[tag]) == len(resolved[tag]) || jsLocalExportAliases(sym.FilePath, source)["default"] != name) {
						continue
					}
				}
			}
			if target != nil {
				target = nil
				break
			}
			target = sym
		}
		if target != nil && importedMember {
			target = jsxImportedMember(target, global[field], read)
		}
		if target == nil {
			continue
		}
		key := [2]string{owner.ID, target.ID}
		index, ok := calls.positions[key]
		if !ok {
			scope, resolution := "file", "exact"
			if binding == nil {
				scope, resolution = "module", "import_resolved"
			}
			index = len(calls.edges)
			calls.positions[key] = index
			calls.edges = append(calls.edges, RelationRecord{
				RecordType: "relation", FromID: owner.ID, ToID: target.ID, Type: "CALLS",
				Reason: "JSX opening tag resolved to component declaration", Confidence: 0.95,
				RelationScope: scope, Resolution: resolution, TargetKind: "symbol", WarningCodes: []string{},
			})
		}
		if evidence {
			appendRelationEvidence(&calls.edges[index], Evidence{Kind: "render_site", FilePath: path, StartLine: site.line, EndLine: site.line, Detail: tag})
		}
	}
	return calls
}

// A namespace consumes the first selector as its export. The remaining
// selector, if any, must be a direct member of the resolved declaration.
func (s *jsScanState) jsxImport(parts []string) (jsImportBinding, string, bool) {
	bindings := s.jsxImports[parts[0]]
	if len(bindings) != 1 {
		return jsImportBinding{}, "", false
	}
	binding := bindings[0]
	if binding.Namespace {
		if len(parts) < 2 {
			return jsImportBinding{}, "", false
		}
		parts = parts[1:]
		binding.Imported = parts[0]
	}
	if len(parts) == 2 {
		return binding, parts[1], true
	}
	return binding, "", len(parts) == 1
}

func (s *jsScanState) jsxImportTargets(path string, manifests manifestImportResolver, files map[string]bool, read contentReader) (map[string][]string, map[string][]string, map[string]string) {
	imports := map[string][]string{}
	aliases := map[string]string{}
	for _, site := range s.renders {
		binding, _, ok := s.jsxImport(site.parts)
		if !ok {
			continue
		}
		tag := strings.Join(site.parts, ".")
		imports[tag] = []string{binding.Module}
		aliases[tag] = binding.Imported
	}
	all, resolved := resolvedImportedNameModulesWithAliases(path, imports, manifests, files, read, aliases, nil)
	for tag, member := range aliases {
		if member != "default" {
			continue
		}
		for _, value := range resolved[tag] {
			if target, ok := strings.CutPrefix(value, resolvedImportPathPrefix); ok {
				source, _ := read(target)
				// A named declaration was already resolved by the shared
				// alias resolver. Anonymous defaults have a file-derived ID.
				if anonymous := javascriptDefaultExportEntities(target, source); len(anonymous) == 1 {
					aliases[tag] = anonymous[0].Name
					break
				}
			}
		}
	}
	return all, resolved, aliases
}
