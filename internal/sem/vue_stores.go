package sem

import (
	"slices"
	"strings"

	sitter "github.com/smacker/go-tree-sitter"
)

// A useX export alone could be a React hook. Check actual imports and
// inline scripts. A namespaced Vuex module can be exported without imports.
func vueStoreContext(root *sitter.Node, src []byte, inline bool) (composition, vuex bool) {
	composition = inline
	for i := 0; i < int(root.NamedChildCount()); i++ {
		stmt := root.NamedChild(i)
		switch stmt.Type() {
		case "import_statement":
			source := stmt.ChildByFieldName("source")
			if !validNode(source) || source.Type() != "string" {
				continue
			}
			switch strings.Trim(source.Content(src), "'\"") {
			case "vue", "pinia":
				composition = true
			case "vuex":
				vuex = true
			}
		case "export_statement":
			obj := stmt.ChildByFieldName("value")
			if !validNode(obj) || obj.Type() != "object" {
				continue
			}
			for j := 0; j < int(obj.NamedChildCount()); j++ {
				option := obj.NamedChild(j)
				key, val := option.ChildByFieldName("key"), option.ChildByFieldName("value")
				if validNode(key) && key.Content(src) == "namespaced" && validNode(val) && val.Type() == "true" {
					vuex = true
				}
			}
		}
	}
	return
}

// Index the public surface at declaration time. Declaration offsets distinguish
// identically named functions, even in two stores exported by the same file.
func vueStoreDeclarations(root *sitter.Node, src []byte, inline bool, mark func(*sitter.Node, vueDeclaration), add func(*sitter.Node, *sitter.Node, string)) {
	composition, vuex := vueStoreContext(root, src, inline)
	composable := func(name *sitter.Node) bool {
		if !composition || !validNode(name) || name.Type() != "identifier" {
			return false
		}
		raw := name.Content(src)
		return len(raw) > 3 && strings.HasPrefix(raw, "use") && raw[3] >= 'A' && raw[3] <= 'Z'
	}
	owner := "getters"
	arrow := func(n, key *sitter.Node) { add(n, key, owner) }
	group := func(obj *sitter.Node, members map[string]int) {
		if !validNode(obj) || obj.Type() != "object" {
			return
		}
		for i := 0; i < int(obj.NamedChildCount()); i++ {
			item := obj.NamedChild(i)
			key := item.ChildByFieldName("name")
			if item.Type() == "pair" {
				val := item.ChildByFieldName("value")
				if !validNode(val) || val.Type() != "arrow_function" {
					continue
				}
				key = item.ChildByFieldName("key")
				arrow(item, key)
			}
			if members != nil && validNode(key) && key.Type() == "property_identifier" {
				members[key.Content(src)] = int(item.StartByte())
			}
		}
	}
	options := func(obj *sitter.Node, members map[string]int) {
		for i := 0; i < int(obj.NamedChildCount()); i++ {
			pair := obj.NamedChild(i)
			key := pair.ChildByFieldName("key")
			if validNode(key) && (key.Content(src) == "getters" || members != nil && key.Content(src) == "actions") {
				group(pair.ChildByFieldName("value"), members)
			}
		}
	}
	factory := func(n, fn *sitter.Node, pinia bool) {
		members := map[string]int{}
		name := n.ChildByFieldName("name")
		if !validNode(name) || name.Type() != "identifier" {
			return
		}
		owner = name.Content(src)
		defer func() { owner = "getters" }()
		if validNode(fn) {
			if fn.Type() == "object" {
				options(fn, members)
			} else {
				vueReturnedMembers(fn, src, members, map[string]int{}, arrow, false)
			}
		}
		if pinia || len(members) > 0 {
			mark(n, vueDeclaration{store: pinia, members: members})
		}
	}
	for i := 0; i < int(root.NamedChildCount()); i++ {
		stmt := root.NamedChild(i)
		export := stmt.Type() == "export_statement"
		decl := stmt
		if export {
			decl = stmt.ChildByFieldName("declaration")
			if obj := stmt.ChildByFieldName("value"); vuex && validNode(obj) && obj.Type() == "object" {
				options(obj, nil)
			}
		}
		if !validNode(decl) {
			continue
		}
		if export && decl.Type() == "function_declaration" {
			if composable(decl.ChildByFieldName("name")) {
				factory(decl, decl, false)
			}
		}
		if decl.Type() != "lexical_declaration" && decl.Type() != "variable_declaration" {
			continue
		}
		for j := 0; j < int(decl.NamedChildCount()); j++ {
			n := decl.NamedChild(j)
			name, val := n.ChildByFieldName("name"), n.ChildByFieldName("value")
			if !validNode(name) || !validNode(val) {
				continue
			}
			if vuex && name.Content(src) == "getters" {
				group(val, nil)
			}
			if val.Type() == "call_expression" {
				fn, args := val.ChildByFieldName("function"), val.ChildByFieldName("arguments")
				if !validNode(fn) || !validNode(args) {
					continue
				}
				if export && fn.Content(src) == "defineStore" {
					// A separately declared options object still produces a
					// callable store, even when its members are unknown.
					var definition *sitter.Node
					for a := 0; a < int(args.NamedChildCount()); a++ {
						arg := args.NamedChild(a)
						if arg.Type() == "object" || arg.Type() == "arrow_function" || arg.Type() == "function_expression" {
							definition = arg
							break
						}
					}
					factory(n, definition, true)
				}
			} else if export && composable(name) && val.Type() == "arrow_function" {
				factory(n, val, false)
			}
		}
	}
}

// A write can replace the initial callable before the object escapes. Treat
// conditional writes and captured writes conservatively. Assigning a property
// such as saved.label does not rebind saved.
func vueRemoveReassigned(body *sitter.Node, src []byte, locals map[string]int) {
	var shadows map[string][]jsBlockScope
	stack := []*sitter.Node{body}
	for len(stack) > 0 && len(locals) > 0 {
		n := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		var target *sitter.Node
		switch n.Type() {
		case "assignment_expression", "augmented_assignment_expression", "for_in_statement":
			target = n.ChildByFieldName("left")
		case "update_expression":
			target = n.ChildByFieldName("argument")
		}
		for validNode(target) && target.Type() == "parenthesized_expression" {
			target = target.NamedChild(0)
		}
		for _, name := range jsPatternBindingNames(target, src) {
			if _, ok := locals[name]; !ok {
				continue
			}
			// Build only on a potential write. Walk the existing tree so even
			// declarations below a write shadow throughout their lexical scope.
			if shadows == nil {
				shadows = vueNestedBindings(body, src)
			}
			pos := target.StartByte()
			if !slices.ContainsFunc(shadows[name], func(b jsBlockScope) bool { return b.start < pos && pos < b.end }) {
				delete(locals, name)
			}
		}
		for i := 0; i < int(n.NamedChildCount()); i++ {
			stack = append(stack, n.NamedChild(i))
		}
	}
}

// Bindings at the factory body itself are the candidates we are checking.
// Only nested declarations can divert a write from one of those candidates.
func vueNestedBindings(body *sitter.Node, src []byte) map[string][]jsBlockScope {
	start, end := int(body.StartByte()), int(body.EndByte())
	w := jsScopeWalker{src: src, state: &jsScanState{}}
	w.walk(body, jsScopeContext{funcStart: start, funcEnd: end}, 0)
	shadows := map[string][]jsBlockScope{}
	add := func(name string, lo, hi int) {
		if lo > start {
			shadows[name] = append(shadows[name], jsBlockScope{uint32(lo), uint32(hi)})
		}
	}
	for _, b := range w.state.bindings {
		add(b.Name, b.startByte, b.endByte)
	}
	for _, d := range w.declarationBindings {
		add(d.name, d.scopeStart, d.scopeEnd)
	}
	return shadows
}

// Follow control flow in the factory only. A return inside a callback or
// helper belongs to that callable and cannot change the factory's result.
func vueBranchReturns(node *sitter.Node) bool {
	stack := []*sitter.Node{node}
	for len(stack) != 0 {
		n := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		switch n.Type() {
		case "return_statement":
			return true
		case "statement_block", "if_statement", "else_clause", "switch_statement", "switch_body", "switch_case", "switch_default",
			"try_statement", "catch_clause", "finally_clause", "while_statement", "do_statement", "for_statement", "for_in_statement", "with_statement", "labeled_statement":
			for i := 0; i < int(n.NamedChildCount()); i++ {
				stack = append(stack, n.NamedChild(i))
			}
		}
	}
	return false
}

// Only a directly returned property exposes a local declaration. Nested helpers
// and names absent from the return object remain private.
func vueReturnedMembers(fn *sitter.Node, src []byte, members, locals map[string]int, arrow func(*sitter.Node, *sitter.Node), setup bool) {
	body := fn.ChildByFieldName("body")
	if !validNode(body) {
		return
	}
	var computed []*sitter.Node
	remember := func(n *sitter.Node) {
		if name := n.ChildByFieldName("name"); validNode(name) && name.Type() == "identifier" {
			locals[name.Content(src)] = int(n.StartByte())
			if value := n.ChildByFieldName("value"); validNode(value) && value.Type() == "call_expression" {
				if callee := value.ChildByFieldName("function"); validNode(callee) && callee.Content(src) == "computed" {
					computed = append(computed, n)
				}
			}
		} else {
			// Destructuring shadows module handlers without supplying a known callable.
			for _, binding := range jsPatternBindingNames(name, src) {
				delete(locals, binding)
			}
		}
	}
	obj := body
	if body.Type() == "statement_block" {
		obj = nil
		for i := 0; i < int(body.NamedChildCount()); i++ {
			n := body.NamedChild(i)
			switch n.Type() {
			case "return_statement":
				if validNode(obj) {
					return
				}
				obj = n.NamedChild(0)
				if !validNode(obj) {
					return
				}
			case "function_declaration":
				remember(n)
			case "lexical_declaration", "variable_declaration":
				for j := 0; j < int(n.NamedChildCount()); j++ {
					remember(n.NamedChild(j))
				}
			default:
				if vueBranchReturns(n) {
					return
				}
			}
		}
		vueRemoveReassigned(body, src, locals)
	}
	if validNode(obj) && obj.Type() == "parenthesized_expression" {
		obj = obj.NamedChild(0)
	}
	if !validNode(obj) || obj.Type() != "object" {
		return
	}
	vueObjectMembers(obj, src, members, locals, arrow, setup)
	for _, n := range computed {
		for _, offset := range members {
			if offset == int(n.StartByte()) {
				arrow(n, n.ChildByFieldName("name"))
				break
			}
		}
	}
}

// Public names can be aliases. Retain the declaration offset so a same-named
// helper in another scope cannot become the target of a template or store call.
func vueObjectMembers(obj *sitter.Node, src []byte, members, locals map[string]int, arrow func(*sitter.Node, *sitter.Node), setup bool) {
	// Object properties apply left to right. A spread or dynamic key can
	// replace any prior binding. A later explicit property establishes its
	// own binding even when its value cannot be resolved.
	for i := 0; i < int(obj.NamedChildCount()); i++ {
		n := obj.NamedChild(i)
		key := n
		switch n.Type() {
		case "comment":
			continue
		case "method_definition":
			key = n.ChildByFieldName("name")
		case "pair":
			key = n.ChildByFieldName("key")
		}
		if validNode(key) && key.Type() == "computed_property_name" {
			key = key.NamedChild(0)
		}
		if !validNode(key) || key.Type() == "spread_element" {
			clear(members)
			continue
		}
		name := key.Content(src)
		if strings.Contains(name, "\\") {
			clear(members)
			continue
		}
		switch key.Type() {
		case "number":
			continue
		case "string":
			delete(members, strings.Trim(name, "'\""))
			continue
		case "property_identifier", "shorthand_property_identifier":
			delete(members, name)
		default:
			clear(members)
			continue
		}
		switch n.Type() {
		case "shorthand_property_identifier":
			if offset, ok := locals[name]; ok {
				members[name] = offset
			} else if setup {
				// Even a non-callable setup value hides a method of that name.
				members[name] = -1
			}
		case "method_definition":
			members[name] = int(n.StartByte())
		case "pair":
			value := n.ChildByFieldName("value")
			if !validNode(value) {
				continue
			}
			if value.Type() == "arrow_function" {
				arrow(n, key)
				members[name] = int(n.StartByte())
			} else if offset, ok := locals[value.Content(src)]; ok {
				members[name] = offset
			} else if setup {
				members[name] = -1
			}
		}
	}
}

// A use and its initializer retain separate positions. A parameter can
// shadow the factory, the receiver, or just the destructured local name.
type vueStoreUse struct {
	root, member  string
	refs          string
	pos           int
	deferredEnd   int
	factory, call bool
}
type vueStoreBinding struct {
	source vueStoreUse
	scope  int
}
type vueStoreScan struct {
	deferred   []int
	invokedEnd int
	handled    map[[2]string]bool // owner ID and local factory name
	factories  map[string]SymbolRecord
	locals     map[string][]vueStoreBinding
	uses       []vueStoreUse
	scopes     map[string][]jsBindingScope
	records    map[string][]SymbolRecord
	refs       map[string]bool
}

func vueStoreImports(path string, imports map[string][]string, aliases map[string]string, byName, records map[string][]SymbolRecord) *vueStoreScan {
	var scan *vueStoreScan
	for local, modules := range imports {
		name := aliases[local]
		if name == "" {
			name = local
		}
		var target SymbolRecord
		for _, s := range byName[name] {
			if s.vue == nil || s.vue.members == nil || !importedNameMatchesFile(modules, path, s.FilePath) {
				continue
			}
			if target.ID != "" {
				target = SymbolRecord{}
				break
			}
			target = s
		}
		if target.ID == "" {
			continue
		}
		if scan == nil {
			scan = &vueStoreScan{factories: map[string]SymbolRecord{}, locals: map[string][]vueStoreBinding{}, records: records, scopes: map[string][]jsBindingScope{}}
		}
		scan.factories[local] = target
	}
	if scan != nil {
		scan.refs = map[string]bool{}
		for local, modules := range imports {
			if local == "storeToRefs" && aliases[local] == "" || aliases[local] == "storeToRefs" {
				for _, mod := range modules {
					if mod == "pinia" {
						scan.refs[local] = true
					}
				}
			}
		}
	}
	return scan
}

func vueStoreSource(n *sitter.Node, src []byte) vueStoreUse {
	if !validNode(n) {
		return vueStoreUse{}
	}
	factory := n.Type() == "call_expression"
	if factory {
		n = n.ChildByFieldName("function")
	}
	if !validNode(n) || (n.Type() != "identifier" && n.Type() != "shorthand_property_identifier") {
		return vueStoreUse{}
	}
	return vueStoreUse{root: n.Content(src), pos: int(n.StartByte()), factory: factory}
}

func (s *vueStoreScan) bind(n *sitter.Node, src []byte, scope int) {
	name, value := n.ChildByFieldName("name"), n.ChildByFieldName("value")
	source := vueStoreSource(value, src)
	if !validNode(name) || source.root == "" {
		return
	}
	if source.factory && s.refs[source.root] {
		args := value.ChildByFieldName("arguments")
		if !validNode(args) || args.NamedChildCount() != 1 {
			return
		}
		helper := source.root
		source = vueStoreSource(args.NamedChild(0), src)
		source.refs = helper
	}
	source.deferredEnd = s.deferredEnd()
	if source.factory {
		if _, ok := s.factories[source.root]; !ok {
			return
		}
	} else if source.deferredEnd == 0 && s.locals[source.root] == nil {
		return
	}
	add := func(local, member string) {
		source.member = member
		s.locals[local] = append(s.locals[local], vueStoreBinding{source, scope})
	}
	switch name.Type() {
	case "identifier":
		add(name.Content(src), "")
	case "object_pattern":
		for i := 0; i < int(name.NamedChildCount()); i++ {
			item := name.NamedChild(i)
			if item.Type() == "shorthand_property_identifier_pattern" {
				add(item.Content(src), item.Content(src))
			} else if item.Type() == "pair_pattern" {
				k, v := item.ChildByFieldName("key"), item.ChildByFieldName("value")
				if validNode(k) && k.Type() == "property_identifier" && validNode(v) && v.Type() == "identifier" {
					add(v.Content(src), k.Content(src))
				}
			}
		}
	}
}

// An inner function can capture a binding initialized after its body.
// Within that body, and in immediately invoked expressions, order still matters.
func (s *vueStoreScan) deferredEnd() int {
	if len(s.deferred) == 0 {
		return 0
	}
	return s.deferred[len(s.deferred)-1]
}

func (s *vueStoreScan) visit(n *sitter.Node, src []byte) {
	for len(s.deferred) > 0 && int(n.StartByte()) >= s.deferredEnd() {
		s.deferred = s.deferred[:len(s.deferred)-1]
	}
	var use vueStoreUse
	switch n.Type() {
	case "call_expression", "new_expression":
		field := "function"
		if n.Type() == "new_expression" {
			field = "constructor"
		}
		fn := n.ChildByFieldName(field)
		for validNode(fn) && fn.Type() == "parenthesized_expression" {
			fn = fn.NamedChild(0)
		}
		if validNode(fn) && (fn.Type() == "arrow_function" || fn.Type() == "function_expression" || fn.Type() == "function") {
			s.invokedEnd = int(fn.EndByte())
		}
		return
	case "function_declaration", "generator_function_declaration", "function", "function_expression", "generator_function", "arrow_function", "method_definition":
		if end := int(n.EndByte()); end != s.invokedEnd {
			s.deferred = append(s.deferred, end)
		}
		s.invokedEnd = 0
		return
	case "member_expression", "subscript_expression":
		use = vueStoreSource(n.ChildByFieldName("object"), src)
		if use.root == "" {
			return
		}
		if k := n.ChildByFieldName("property"); validNode(k) && k.Type() == "property_identifier" {
			use.member = k.Content(src)
		} else if k := n.ChildByFieldName("index"); validNode(k) && k.Type() == "string" && k.EndByte() > k.StartByte()+2 {
			use.member = string(src[k.StartByte()+1 : k.EndByte()-1])
		} else {
			return
		}
	case "identifier", "shorthand_property_identifier":
		use = vueStoreSource(n, src)
	default:
		return
	}
	use.deferredEnd = s.deferredEnd()
	if _, ok := s.factories[use.root]; use.deferredEnd == 0 && !ok && s.locals[use.root] == nil {
		return
	}
	p := n.Parent()
	if !validNode(p) {
		return
	}
	if p.Type() == "call_expression" {
		fn := p.ChildByFieldName("function")
		use.call = validNode(fn) && fn.StartByte() == n.StartByte()
	}
	if n.Type() == "identifier" || n.Type() == "shorthand_property_identifier" {
		switch p.Type() {
		case "import_specifier", "import_clause", "pair_pattern", "formal_parameters", "required_parameter", "optional_parameter", "function_declaration", "member_expression", "subscript_expression", "catch_clause", "object_pattern", "rest_pattern":
			return
		case "variable_declarator", "arrow_function":
			if p.NamedChild(0).StartByte() == n.StartByte() {
				return
			}
		}
		_, factory := s.factories[use.root]
		if factory && !use.call {
			return
		}
		use.factory = factory
	}
	s.uses = append(s.uses, use)
}

func (s *vueStoreScan) target(use vueStoreUse) (SymbolRecord, bool) {
	for hops := 0; hops <= len(s.locals); hops++ {
		scope := -2
		for _, b := range s.scopes[use.root] {
			if b.startByte < use.pos && use.pos < b.endByte && b.startByte > scope {
				scope = b.startByte
			}
		}
		for _, b := range s.scopes[use.refs] {
			if b.startByte < use.pos && use.pos < b.endByte {
				return SymbolRecord{}, false
			}
		}
		if use.factory {
			factory, ok := s.factories[use.root]
			if !ok || scope != -2 {
				return SymbolRecord{}, false
			}
			if use.member == "" {
				return factory, factory.vue.store
			}
			off, ok := factory.vue.members[use.member]
			if ok {
				for _, r := range s.records[factory.FilePath] {
					if r.sourceStartByte == off {
						return r, true
					}
				}
			}
			return SymbolRecord{}, false
		}
		var next vueStoreUse
		for _, b := range s.locals[use.root] {
			if b.scope == scope && (b.source.pos < use.pos || use.deferredEnd != 0 && b.source.pos >= use.deferredEnd) {
				if next.root != "" {
					return SymbolRecord{}, false
				}
				next = b.source
			}
		}
		if next.root == "" || next.member != "" && use.member != "" && use.member != "value" {
			break
		}
		if next.member == "" {
			next.member = use.member
		}
		if next.factory && next.member == "" {
			break
		}
		use = next
	}
	return SymbolRecord{}, false
}

func (s *vueStoreScan) handledFactory(owner, name string) bool {
	return s != nil && s.handled[[2]string{owner, name}]
}

func (s *vueStoreScan) pinia(name string) bool {
	return s != nil && s.factories[name].vue != nil && s.factories[name].vue.store
}

func (s *vueStoreScan) emit(js *jsScanState, top SymbolRecord, emit func(RelationRecord)) {
	for _, b := range js.bindings {
		if _, ok := s.factories[b.Name]; ok || s.locals[b.Name] != nil || s.refs[b.Name] {
			s.scopes[b.Name] = append(s.scopes[b.Name], b)
		}
	}
	seen := map[[3]string]bool{}
	for _, use := range s.uses {
		to, ok := s.target(use)
		if !ok {
			continue
		}
		from := top
		for _, r := range s.records[top.FilePath] {
			if (r.Kind == "function" || r.Kind == "method") && r.sourceStartByte <= use.pos && use.pos < r.sourceEndByte && r.sourceStartByte >= from.sourceStartByte {
				from = r
			}
		}
		kind, reason, evidence, detail := "ACCESSES", "Vue binding resolves to a store or composable member", "store_member", use.root
		if use.call {
			kind = "CALLS"
		}
		if use.member != "" {
			detail += "." + use.member
		}
		if use.factory && use.member == "" {
			if s.handled == nil {
				s.handled = map[[2]string]bool{}
			}
			s.handled[[2]string{from.ID, use.root}] = true
			reason, evidence = "Vue script calls an imported store factory", "store_factory"
			if from.Kind == "component" {
				reason, evidence = "Vue setup calls an imported store factory", "top_level_call_site"
			}
		}
		key := [3]string{from.ID, to.ID, kind}
		if seen[key] {
			continue
		}
		seen[key] = true
		emit(vueScriptRelation(from, to, kind, reason, evidence, detail))
	}
}
