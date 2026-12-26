package sem

import (
	"maps"
	"regexp"
	"strings"

	sitter "github.com/smacker/go-tree-sitter"
)

// Option membership is independent of lexical containment. In particular a
// default export in a JS file may supply the options of several components.
type vueDeclaration struct {
	option        bool
	method        bool
	templateNames []string // public aliases of a function, not an Options API declaration
	computed      bool
	handler       string
	store         bool
	members       map[string]int // public name to declaration byte offset in this factory
}

func (d *vueDeclaration) componentMember() bool {
	return d != nil && d.members == nil && d.templateNames == nil
}

// Keep the parser and cache replay in agreement about sources that can
// carry private component or store declarations.
func mayHaveVueDeclarations(path, content string) bool {
	return isVuePath(path) || strings.Contains(content, "export") && (strings.Contains(content, "default") || strings.Contains(content, "defineStore") || strings.Contains(content, "vue") || strings.Contains(content, "pinia"))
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
	vueStoreDeclarations(root, src, inline, mark, func(n, key *sitter.Node, owner string) {
		if _, ok := byStart[int(n.StartByte())]; ok {
			return
		}
		before := len(entities)
		add(n, key, "")
		if len(entities) > before {
			if n.Type() == "pair" {
				entities[before].Kind = "method"
			}
			entities[before].Name = owner + "." + entities[before].Name
		}
	})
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
		// An ordinary script only exposes helpers registered in methods or
		// returned by setup. A data() return object is unrelated.
		module := map[string]int{}
		for _, e := range entities {
			if e.Kind == "function" && !e.Local {
				module[e.Name] = e.sourceStartByte
			}
		}
		public := map[string]int{}
		setup := map[string]int{}
		ignoreArrow := func(*sitter.Node, *sitter.Node) {}
		for j := 0; j < int(obj.NamedChildCount()); j++ {
			option := obj.NamedChild(j)
			name, fn := option.ChildByFieldName("name"), option
			if option.Type() == "pair" {
				name, fn = option.ChildByFieldName("key"), option.ChildByFieldName("value")
			}
			if validNode(name) && name.Content(src) == "setup" && validNode(fn) {
				setup = vueSetupMembers(fn, src, maps.Clone(module))
			}
			if option.Type() == "method_definition" {
				mark(option, vueDeclaration{option: true})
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
			if section == "methods" {
				vueObjectMembers(group, src, public, module, ignoreArrow, false)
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
		// The setup result shadows methods regardless of option order. Only
		// expose a method to templates if it survives this merge.
		maps.Copy(public, setup)
		for name, pos := range public {
			index, ok := byStart[pos]
			if !ok || (entities[index].Kind != "function" && entities[index].Kind != "method") {
				continue
			}
			if entities[index].vue == nil {
				entities[index].vue = &vueDeclaration{templateNames: []string{name}}
			} else if info := entities[index].vue; info.templateNames != nil {
				info.templateNames = append(info.templateNames, name)
			} else if entities[index].Kind == "method" {
				info.method = true
			}
		}
	}
	return entities
}

// Match setup's public keys to the original declarations, including aliases.
// Parameters and local declarations shadow like-named module bindings.
func vueSetupMembers(fn *sitter.Node, src []byte, locals map[string]int) map[string]int {
	params := fn.ChildByFieldName("parameters")
	if !validNode(params) {
		params = fn.ChildByFieldName("parameter")
	}
	for _, arg := range jsPatternBindingNames(params, src) {
		delete(locals, arg)
	}
	setup := map[string]int{}
	vueReturnedMembers(fn, src, setup, locals, func(*sitter.Node, *sitter.Node) {}, true)
	return setup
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

type vueLocalComponent struct {
	tag, local, loader string
	macro              bool
	pos                int
}

type vueSetupBinding struct {
	name string
	pos  int
}

// Keep the declaration position to identify setup overrides in a
// mixed component. Only runtime declarations at the top level are exposed.
func vueSetupBindings(root *sitter.Node, src []byte) []vueSetupBinding {
	var out []vueSetupBinding
	for i := 0; i < int(root.NamedChildCount()); i++ {
		stmt := root.NamedChild(i)
		pos := int(stmt.StartByte())
		switch stmt.Type() {
		case "lexical_declaration", "variable_declaration":
			for j := 0; j < int(stmt.NamedChildCount()); j++ {
				for _, name := range jsPatternBindingNames(stmt.NamedChild(j).ChildByFieldName("name"), src) {
					out = append(out, vueSetupBinding{name, pos})
				}
			}
		case "class_declaration", "abstract_class_declaration", "enum_declaration":
			if name := stmt.ChildByFieldName("name"); validNode(name) {
				out = append(out, vueSetupBinding{name.Content(src), pos})
			}
		}
	}
	return out
}

var vueLocalLoader = regexp.MustCompile("^" + jsAsyncLoader + "$")

// Only a default export, module.exports or a top-level defineOptions macro can own the
// template's options. Follow simple const references, never nested objects
// or independent defineComponent calls elsewhere in the module.
func vueScriptOptions(root *sitter.Node, src []byte) ([]vueLocalComponent, *sitter.Node) {
	var setup *sitter.Node
	constants := map[string]*sitter.Node{}
	for i := 0; i < int(root.NamedChildCount()); i++ {
		stmt := root.NamedChild(i)
		if stmt.Type() == "class_declaration" {
			if name := stmt.ChildByFieldName("name"); validNode(name) {
				constants[name.Content(src)] = stmt
			}
			continue
		}
		if stmt.Type() != "lexical_declaration" || !validNode(stmt.Child(0)) || stmt.Child(0).Type() != "const" {
			continue
		}
		for j := 0; j < int(stmt.NamedChildCount()); j++ {
			d := stmt.NamedChild(j)
			if name := d.ChildByFieldName("name"); validNode(name) && name.Type() == "identifier" {
				constants[name.Content(src)] = d.ChildByFieldName("value")
			}
		}
	}
	first := func(n *sitter.Node) *sitter.Node {
		for i := 0; i < int(n.NamedChildCount()); i++ {
			if child := n.NamedChild(i); validNode(child) && child.Type() != "comment" {
				return child
			}
		}
		return nil
	}
	resolve := func(n *sitter.Node) *sitter.Node {
		for depth := 0; validNode(n) && depth < 16; depth++ {
			switch n.Type() {
			case "identifier", "shorthand_property_identifier":
				n = constants[n.Content(src)]
			case "parenthesized_expression", "as_expression", "satisfies_expression":
				n = first(n)
			default:
				return n
			}
		}
		return nil
	}
	// A class decorator can appear before export or on the class itself.
	// Never use a named sibling export's registration for this template.
	classOptions := func(stmt, class *sitter.Node) *sitter.Node {
		for _, owner := range []*sitter.Node{stmt, class} {
			for j := 0; j < int(owner.NamedChildCount()); j++ {
				dec := owner.NamedChild(j)
				if dec.Type() != "decorator" {
					continue
				}
				call := first(dec)
				if !validNode(call) || call.Type() != "call_expression" {
					continue
				}
				fn, args := call.ChildByFieldName("function"), call.ChildByFieldName("arguments")
				if validNode(fn) && validNode(args) && (fn.Content(src) == "Component" || fn.Content(src) == "Options") {
					return resolve(first(args))
				}
			}
		}
		return nil
	}
	var out []vueLocalComponent
	for i := 0; i < int(root.NamedChildCount()); i++ {
		stmt := root.NamedChild(i)
		macro := stmt.Type() == "expression_statement"
		var obj *sitter.Node
		if macro {
			obj = first(stmt)
			if validNode(obj) && obj.Type() == "assignment_expression" {
				left := obj.ChildByFieldName("left")
				if !validNode(left) || left.Content(src) != "module.exports" {
					continue
				}
				obj = resolve(obj.ChildByFieldName("right"))
				macro = false
			}
		} else if stmt.Type() == "export_statement" {
			obj = resolve(stmt.ChildByFieldName("value"))
			if !validNode(obj) {
				for j := 0; j < int(stmt.ChildCount()); j++ {
					if child := stmt.Child(j); validNode(child) && child.Type() == "default" {
						obj = stmt.ChildByFieldName("declaration")
						break
					}
				}
			}
			if validNode(obj) && (obj.Type() == "class_declaration" || obj.Type() == "class") {
				obj = classOptions(stmt, obj)
			}
		}
		if !validNode(obj) {
			continue
		}
		if obj.Type() == "call_expression" {
			fn, args := obj.ChildByFieldName("function"), obj.ChildByFieldName("arguments")
			if !validNode(fn) || !validNode(args) {
				continue
			}
			name := fn.Content(src)
			if macro && name != "defineOptions" || !macro && name != "defineComponent" && name != "Vue.defineComponent" && name != "Vue.extend" {
				continue
			}
			obj = resolve(first(args))
		} else if macro {
			continue
		}
		if !validNode(obj) || obj.Type() != "object" {
			continue
		}
		for j := 0; j < int(obj.NamedChildCount()); j++ {
			pair := obj.NamedChild(j)
			key, value := pair.ChildByFieldName("key"), pair.ChildByFieldName("value")
			if pair.Type() == "shorthand_property_identifier" {
				key, value = pair, pair
			}
			if pair.Type() == "method_definition" {
				key, value = pair.ChildByFieldName("name"), pair
			}
			if !macro && validNode(key) && strings.Trim(key.Content(src), "'\"") == "setup" {
				setup = resolve(value)
				continue
			}
			if !validNode(key) || strings.Trim(key.Content(src), "'\"") != "components" {
				continue
			}
			group := resolve(value)
			if !validNode(group) || group.Type() != "object" {
				continue
			}
			// Object properties are last-write-wins. Walk backwards so a
			// repeated or cyclic spread needs only one visit per object.
			seen := map[uint32]bool{}
			keys := map[string]bool{}
			unknown := false
			var pending []*sitter.Node
			push := func(object *sitter.Node) {
				if seen[object.StartByte()] {
					return
				}
				seen[object.StartByte()] = true
				for i := 0; i < int(object.NamedChildCount()); i++ {
					pending = append(pending, object.NamedChild(i))
				}
			}
			push(group)
			for len(pending) > 0 {
				entry := pending[len(pending)-1]
				pending = pending[:len(pending)-1]
				if entry.Type() == "spread_element" {
					if nested := resolve(first(entry)); validNode(nested) && nested.Type() == "object" {
						push(nested)
					} else {
						// Preserve earlier keys as blockers, without guessing a target.
						unknown = true
					}
					continue
				}
				key, val := entry.ChildByFieldName("key"), entry.ChildByFieldName("value")
				switch entry.Type() {
				case "shorthand_property_identifier":
					key, val = entry, entry
				case "method_definition":
					key = entry.ChildByFieldName("name")
				}
				if !validNode(key) || key.Type() != "property_identifier" && key.Type() != "shorthand_property_identifier" && key.Type() != "string" {
					continue
				}
				item := vueLocalComponent{tag: strings.Trim(key.Content(src), "'\""), macro: macro, pos: int(stmt.StartByte())}
				if keys[item.tag] {
					continue
				}
				keys[item.tag] = true
				if !unknown && validNode(val) {
					switch val.Type() {
					case "identifier", "shorthand_property_identifier":
						item.local = val.Content(src)
					case "arrow_function":
						if m := vueLocalLoader.FindStringSubmatch(val.Content(src)); m != nil {
							item.loader = m[1]
						}
					}
				}
				out = append(out, item)
			}
		}
	}
	return out, setup
}
