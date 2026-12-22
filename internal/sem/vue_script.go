package sem

import (
	"strings"

	sitter "github.com/smacker/go-tree-sitter"
)

// Option membership is independent of lexical containment. In particular a
// default export in a JS file may supply the options of several components.
type vueDeclaration struct {
	computed bool
	handler  string
	store    bool
}

// vueScriptDeclarations reuses the dialect parser's tree. Inspect only
// program declarations and the default export's own option objects: a helper
// object or a method nested in a callback is not a component member.
func vueScriptDeclarations(root *sitter.Node, src []byte, inline bool, entities []Entity) []Entity {
	byStart := map[int]int{}
	for i, e := range entities {
		byStart[e.sourceStartByte] = i
	}
	mark := func(node *sitter.Node, info vueDeclaration) {
		if i, ok := byStart[int(node.StartByte())]; ok {
			entities[i].vue = &info
		}
	}
	add := func(node, key *sitter.Node, handler string) {
		if !validNode(key) || key.Type() != "identifier" && key.Type() != "property_identifier" {
			return
		}
		name := key.Content(src)
		block := node.Content(src)
		e := Entity{
			Kind: "variable", Name: name, Signature: name,
			StartLine: int(node.StartPoint().Row) + 1,
			EndLine:   int(node.EndPoint().Row) + 1,
			BodyHash:  hash(normalize(block)),
		}
		e.Fingerprint = hash(normalize(entityFingerprintSource(e, block)))
		setEntitySourceRange(&e, node, "Vue", src)
		if handler != "" {
			e.vue = &vueDeclaration{handler: handler}
		}
		entities = append(entities, e)
	}
	for i := 0; i < int(root.NamedChildCount()); i++ {
		stmt := root.NamedChild(i)
		decl := stmt
		if stmt.Type() == "export_statement" {
			decl = stmt.ChildByFieldName("declaration")
		}
		if validNode(decl) && (decl.Type() == "lexical_declaration" || decl.Type() == "variable_declaration") {
			for j := 0; j < int(decl.NamedChildCount()); j++ {
				n := decl.NamedChild(j)
				call := n.ChildByFieldName("value")
				if !validNode(call) || call.Type() != "call_expression" {
					continue
				}
				fn := call.ChildByFieldName("function")
				if !validNode(fn) {
					continue
				}
				switch fn.Content(src) {
				case "defineModel":
					if inline && stmt.Type() != "export_statement" {
						add(n, n.ChildByFieldName("name"), "")
					}
				case "defineStore":
					if stmt.Type() == "export_statement" {
						mark(n, vueDeclaration{store: true})
					}
				}
			}
		}
		if stmt.Type() != "export_statement" {
			continue
		}
		obj := stmt.ChildByFieldName("value")
		if !validNode(obj) {
			continue
		}
		if obj.Type() == "call_expression" {
			fn, args := obj.ChildByFieldName("function"), obj.ChildByFieldName("arguments")
			if !validNode(fn) || fn.Content(src) != "defineComponent" || !validNode(args) {
				continue
			}
			obj = args.NamedChild(0)
		}
		if !validNode(obj) || obj.Type() != "object" {
			continue
		}
		for j := 0; j < int(obj.NamedChildCount()); j++ {
			option := obj.NamedChild(j)
			if option.Type() == "method_definition" {
				mark(option, vueDeclaration{})
				continue
			}
			key, group := option.ChildByFieldName("key"), option.ChildByFieldName("value")
			if !validNode(key) || !validNode(group) || group.Type() != "object" {
				continue
			}
			section := key.Content(src)
			if section != "computed" && section != "methods" && section != "watch" {
				continue
			}
			for k := 0; k < int(group.NamedChildCount()); k++ {
				item := group.NamedChild(k)
				if item.Type() == "method_definition" {
					mark(item, vueDeclaration{computed: section == "computed"})
					continue
				}
				if inline && section == "watch" {
					if handler := vueWatchHandler(item.ChildByFieldName("value"), src); handler != "" {
						add(item, item.ChildByFieldName("key"), handler)
					}
				}
			}
		}
	}
	return entities
}

func vueWatchHandler(value *sitter.Node, src []byte) string {
	if !validNode(value) {
		return ""
	}
	if value.Type() == "object" {
		for i := 0; i < int(value.NamedChildCount()); i++ {
			pair := value.NamedChild(i)
			if key := pair.ChildByFieldName("key"); validNode(key) && key.Content(src) == "handler" {
				value = pair.ChildByFieldName("value")
				break
			}
		}
	}
	if validNode(value) && value.Type() == "string" && value.EndByte() > value.StartByte()+2 {
		return string(src[value.StartByte()+1 : value.EndByte()-1])
	}
	return ""
}

// Use the ordinary imported-name resolver for setup factory calls. A store
// remains a variable in the inventory; only defineStore's result is callable.
func vueStoreFactory(candidates []SymbolRecord, modules []string, path string) (SymbolRecord, bool) {
	var target SymbolRecord
	for _, s := range candidates {
		if s.vue == nil || !s.vue.store || !importedNameMatchesFile(modules, path, s.FilePath) {
			continue
		}
		if target.ID != "" {
			return SymbolRecord{}, false
		}
		target = s
	}
	return target, target.ID != ""
}

func vueScriptRelation(from, to SymbolRecord, kind, reason, evidence, detail string) RelationRecord {
	scope, resolution := "file", "exact"
	if from.FilePath != to.FilePath {
		scope, resolution = "module", "import_resolved"
	}
	return RelationRecord{
		RecordType: "relation", FromID: from.ID, ToID: to.ID, Type: kind,
		Confidence: 0.9, Reason: reason, RelationScope: scope, Resolution: resolution,
		TargetKind: "symbol", WarningCodes: []string{},
		Evidence: []Evidence{{
			Kind: evidence, FilePath: from.FilePath, StartLine: from.StartLine,
			EndLine: from.EndLine, Detail: detail,
		}},
	}
}

func vueOptionRelations(from SymbolRecord, block string, methods map[string]SymbolRecord, emit func(RelationRecord)) {
	if handler := from.vue.handler; handler != "" {
		if to, ok := methods[handler]; ok {
			emit(vueScriptRelation(from, to, "CALLS", "Vue watcher names its handler", "watch_handler", handler))
		}
		return
	}
	seen := map[string]bool{}
	code := stripCodeLiteralsAndComments(block)
	for _, m := range vuexThisMemberRe.FindAllStringSubmatchIndex(code, -1) {
		name := code[m[2]:m[3]]
		to := methods[name]
		if to.vue == nil || !to.vue.computed || to.ID == from.ID || seen[name] || strings.HasPrefix(strings.TrimSpace(code[m[1]:]), "(") {
			continue
		}
		seen[name] = true
		emit(vueScriptRelation(from, to, "ACCESSES", "Vue instance reads a computed property", "computed_property", name))
	}
}
