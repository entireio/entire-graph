package sem

import (
	"context"
	"iter"
	"regexp"
	"slices"
	"strings"

	sitter "github.com/smacker/go-tree-sitter"
)

type jsSpecCall struct {
	parts     []string
	pos       int
	callback  int
	mount     string // first component or sole mixin
	assertion string // assertion binding that invokes this callback
}
type jsSpecTest struct {
	root       string
	pos, scope int
	name       string // empty for inline callbacks
	body       int
}
type jsSpecBinding struct {
	name  string
	scope int
}

// Resolve call, apply and bind after hoisted declarations are known.
// Each bind site also identifies the particular function it returns.
type jsSpecFunctionArgs struct {
	id        int
	receiver  string
	ignored   []int
	body      int
	forwarded []jsSpecForwarded
}

type jsSpecForwarded struct {
	index int
	call  jsSpecCall
}

func jsSpecUngroup(n *sitter.Node) *sitter.Node {
	for validNode(n) && n.Type() == "parenthesized_expression" {
		n = jsSpecArgument(n, 0)
	}
	return n
}

func jsSpecBindSite(n *sitter.Node, src []byte) int {
	if validNode(n) && n.Type() == "call_expression" {
		if fn := n.ChildByFieldName("function"); validNode(fn) {
			if prop := fn.ChildByFieldName("property"); validNode(prop) && prop.Content(src) == "bind" {
				return int(prop.StartByte())
			}
		}
	}
	return -1
}

type jsSpecArgumentUse struct {
	owner, body int
	parameter   jsSpecBinding
}

type jsSpecRegistration struct {
	name string
	pos  int
	body int // callback offset or -1 for a direct local helper call
}

type jsSpecScan struct {
	defaults          map[string]bool
	namespaces        map[string]string
	imports           map[string][]string
	aliases, direct   map[string]string
	skippedUntil      uint32
	callbacks         map[int]jsSpecCall
	calls             []jsSpecCall
	wrappers, helpers map[jsSpecBinding]jsSpecCall
	scopes            map[string][]jsBindingScope
	functions         map[jsSpecBinding]int
	functionArgs      []jsSpecFunctionArgs
	appSetups         map[jsSpecBinding]jsSpecCall
	parameters        map[int][]string
	registrations     map[int][]jsSpecRegistration
	tests             []jsSpecTest
}

func newJSSpecScan(imports map[string][]string, aliases, direct map[string]string) *jsSpecScan {
	return &jsSpecScan{
		defaults: map[string]bool{}, namespaces: map[string]string{}, imports: imports, aliases: aliases, direct: direct,
		callbacks: map[int]jsSpecCall{}, appSetups: map[jsSpecBinding]jsSpecCall{}, scopes: map[string][]jsBindingScope{},
		wrappers: map[jsSpecBinding]jsSpecCall{}, helpers: map[jsSpecBinding]jsSpecCall{},
		parameters: map[int][]string{}, functions: map[jsSpecBinding]int{}, registrations: map[int][]jsSpecRegistration{},
	}
}

func (s *jsSpecScan) exported(name string) string {
	if alias := s.aliases[name]; alias != "" {
		return alias
	}
	return name
}

func (s *jsSpecScan) call(n *sitter.Node, src []byte) jsSpecCall {
	if !validNode(n) || n.Type() != "call_expression" {
		return jsSpecCall{}
	}
	fn, args := n.ChildByFieldName("function"), n.ChildByFieldName("arguments")
	if !validNode(fn) || !validNode(args) {
		return jsSpecCall{}
	}
	call := jsSpecCall{parts: jsMemberChainParts(fn, src), pos: int(fn.StartByte())}
	if len(call.parts) != 1 {
		return call
	}
	root := call.parts[0]
	if name := s.exported(root); name != "mount" && name != "shallowMount" {
		return call
	}
	mods := s.imports[root]
	if len(mods) == 0 || mods[0] != "@vue/test-utils" {
		return call
	}
	arg := jsSpecArgument(args, 0)
	if !validNode(arg) {
		return call
	}
	if arg.Type() == "object" {
		for _, pair := range jsSpecChildren(arg) {
			key, val := pair.ChildByFieldName("key"), pair.ChildByFieldName("value")
			if validNode(key) && key.Content(src) == "mixins" && validNode(val) && val.Type() == "array" {
				if mixin := jsSpecArgument(val, 0); validNode(mixin) && !validNode(jsSpecArgument(val, 1)) {
					arg = mixin
					break
				}
			}
		}
	}
	if arg.Type() == "identifier" {
		call.mount = arg.Content(src)
	}
	return call
}

// A registration alone does not exercise its callback. Keep ordinary helper
// calls, including user-defined wrappers, eligible for inline coverage.
func (s *jsSpecScan) deferredCallback(n, args *sitter.Node, index int, src []byte) bool {
	fn := n.ChildByFieldName("function")
	if validNode(fn) && fn.Type() == "member_expression" {
		fn = fn.ChildByFieldName("property")
	}
	if !validNode(fn) || fn.Type() != "identifier" && fn.Type() != "property_identifier" {
		return false
	}
	name := fn.Content(src)
	if fn.Type() == "identifier" {
		// Packages can re-export lifecycle hooks (vue-demi, @vue/reactivity,
		// Nuxt #imports). Only relative helpers override the hook spelling.
		for _, module := range s.imports[name] {
			if strings.HasPrefix(module, "./") || strings.HasPrefix(module, "../") {
				return false
			}
		}
		name = s.exported(name)
	}
	switch name {
	case "watch", "$watch":
		// Vue evaluates the source getter at setup, but normally delays
		// the handler until the watched value changes.
		return index != 0 && !jsSpecImmediateWatch(args, src)
	case "$on", "$once", "on", "once", "addListener", "addEventListener",
		"onBeforeMount", "onMounted", "onBeforeUpdate", "onUpdated", "onBeforeUnmount", "onUnmounted",
		"onActivated", "onDeactivated", "onErrorCaptured", "onRenderTracked", "onRenderTriggered",
		"onServerPrefetch", "onScopeDispose", "onWatcherCleanup", "onBeforeRouteLeave", "onBeforeRouteUpdate":
		return true
	case "fn", "mock", "doMock", "unstable_mockModule", "mockImplementation", "mockImplementationOnce",
		"mockReturnValue", "mockReturnValueOnce", "mockResolvedValue", "mockResolvedValueOnce",
		"mockRejectedValue", "mockRejectedValueOnce":
		return true
	}
	return false
}

func jsSpecImmediateWatch(args *sitter.Node, src []byte) bool {
	options := jsSpecArgument(args, 2)
	if !validNode(options) || options.Type() != "object" {
		return false
	}
	for _, pair := range jsSpecChildren(options) {
		key, value := pair.ChildByFieldName("key"), pair.ChildByFieldName("value")
		if validNode(key) && key.Content(src) == "immediate" && validNode(value) {
			return value.Type() == "true"
		}
	}
	return false
}

// Comments are named tree-sitter children, but occupy no argument,
// statement, or array slot. Filter before indexing or enumerating.
func jsSpecChildren(node *sitter.Node) iter.Seq2[int, *sitter.Node] {
	return func(yield func(int, *sitter.Node) bool) {
		if !validNode(node) {
			return
		}
		index := 0
		for i := 0; i < int(node.NamedChildCount()); i++ {
			child := node.NamedChild(i)
			if child.Type() == "comment" {
				continue
			}
			if !yield(index, child) {
				return
			}
			index++
		}
	}
}

func jsSpecArgument(args *sitter.Node, index int) *sitter.Node {
	for i, child := range jsSpecChildren(args) {
		if i == index {
			return child
		}
	}
	return nil
}

// Vitest can place literal options between the name and body. A fails
// option changes the expected result, while skip and todo disable the body.
func jsSpecBody(args *sitter.Node, src []byte) *sitter.Node {
	cb := jsSpecArgument(args, 1)
	if !validNode(cb) || cb.Type() != "object" {
		return cb
	}
	for _, option := range jsSpecChildren(cb) {
		key, value := option.ChildByFieldName("key"), option.ChildByFieldName("value")
		if !validNode(key) {
			return nil
		}
		switch strings.Trim(key.Content(src), `'"`) {
		case "skip", "todo":
			if !validNode(value) || value.Type() != "false" {
				return nil
			}
		}
	}
	return jsSpecArgument(args, 2)
}

// An assertion owns its arguments even when none run. The outer matcher
// is visited first. The inner expect call must not reactivate data as code.
func (s *jsSpecScan) assertionCall(n *sitter.Node, src []byte, scope int) bool {
	fn := n.ChildByFieldName("function")
	receiver := fn
	var matcher string
	var rejects, resolves bool
	for validNode(receiver) && receiver.Type() == "member_expression" {
		property := receiver.ChildByFieldName("property")
		if !validNode(property) {
			return false
		}
		mod := property.Content(src)
		if matcher == "" {
			matcher = mod
		}
		switch mod {
		case "rejects":
			rejects = true
		case "resolves":
			resolves = true
		}
		receiver = receiver.ChildByFieldName("object")
	}
	if !validNode(receiver) {
		return false
	}
	outer := receiver.Type() == "call_expression"
	root := receiver
	poll := false
	if outer {
		root = receiver.ChildByFieldName("function")
		if validNode(root) && root.Type() == "member_expression" {
			property := root.ChildByFieldName("property")
			if !validNode(property) {
				return false
			}
			switch property.Content(src) {
			case "poll":
				poll = true
			case "soft":
			default:
				return false
			}
			root = root.ChildByFieldName("object")
		}
	}
	if !validNode(root) || root.Type() != "identifier" {
		return false
	}
	name := root.Content(src)
	if mods := s.imports[name]; len(mods) > 0 && mods[0] != "vitest" && mods[0] != "@jest/globals" {
		return false
	}
	switch s.exported(name) {
	case "assert":
		if !outer {
			switch matcher {
			case "throws", "throw", "Throw", "doesNotThrow":
				s.invokeAssertion(n, name, src, scope)
			}
		}
	case "expect":
		if outer {
			throws := matcher == "toThrow" || matcher == "toThrowError" || matcher == "toThrowErrorMatchingSnapshot" || matcher == "toThrowErrorMatchingInlineSnapshot"
			if poll || rejects || !resolves && throws {
				s.invokeAssertion(receiver, name, src, scope)
			}
			if matcher == "toSatisfy" {
				s.invokeAssertion(n, name, src, scope)
			}
		}
	default:
		return false
	}
	return true
}

func (s *jsSpecScan) invokeAssertion(call *sitter.Node, name string, src []byte, scope int) {
	arg := jsSpecArgument(call.ChildByFieldName("arguments"), 0)
	for validNode(arg) && arg.Type() == "parenthesized_expression" {
		arg = jsSpecArgument(arg, 0)
	}
	if !validNode(arg) {
		return
	}
	s.activateCallback(arg, name, src, scope)
}

// Link execution to an enclosing test or helper. This never activates
// registrations, so a nested test cannot become a live test root.
func (s *jsSpecScan) activateCallback(arg *sitter.Node, assertion string, src []byte, scope int) {
	cb := jsSpecCall{pos: int(arg.StartByte()), callback: scope, assertion: assertion}
	switch arg.Type() {
	case "identifier":
		cb.parts = []string{arg.Content(src)}
		s.calls = append(s.calls, cb)
	case "arrow_function", "function", "function_expression":
		s.callbacks[cb.pos] = cb
	}
}

// A Vue setup method runs when its app is mounted, not when it is created.
func (s *jsSpecScan) appSetup(n *sitter.Node, src []byte) (jsSpecCall, bool) {
	fn := n.ChildByFieldName("function")
	if validNode(fn) && fn.Type() == "identifier" && s.exported(fn.Content(src)) == "createApp" {
		if mods := s.imports[fn.Content(src)]; len(mods) > 0 && mods[0] != "vue" && mods[0] != "@vue/runtime-dom" && mods[0] != "vue-demi" {
			return jsSpecCall{}, false
		}
		obj := jsSpecArgument(n.ChildByFieldName("arguments"), 0)
		if validNode(obj) && obj.Type() == "object" {
			for _, item := range jsSpecChildren(obj) {
				key, value := item.ChildByFieldName("key"), item.ChildByFieldName("value")
				if item.Type() == "method_definition" {
					key, value = item.ChildByFieldName("name"), item
				}
				if validNode(key) && key.Content(src) == "setup" && validNode(value) {
					switch value.Type() {
					case "method_definition", "function", "function_expression", "arrow_function":
						return jsSpecCall{assertion: fn.Content(src), pos: int(fn.StartByte()), callback: int(value.StartByte())}, true
					}
				}
			}
		}
	}
	return jsSpecCall{}, false
}

func (s *jsSpecScan) recordFunctionArgs(n, target, property *sitter.Node, scope int, src []byte) {
	target = jsSpecUngroup(target)
	if !validNode(target) {
		return
	}
	site := jsSpecFunctionArgs{id: int(target.StartByte()), body: int(target.StartByte())}
	var method string
	if validNode(property) {
		method = property.Content(src)
		site.id = int(property.StartByte())
	}
	switch target.Type() {
	case "identifier":
		site.receiver = target.Content(src)
	case "arrow_function", "function_expression", "function":
	default:
		return
	}
	if method == "bind" {
		scope = site.id
		s.activateCallback(target, "", src, scope)
	}
	args := n.ChildByFieldName("arguments")
	skip := 0
	if method != "" {
		skip = 1
		for i, arg := range jsSpecChildren(args) {
			arg = jsSpecUngroup(arg)
			if !validNode(arg) {
				continue
			}
			switch arg.Type() {
			case "arrow_function", "function_expression", "function":
				if i == 0 || method == "apply" {
					site.ignored = append(site.ignored, int(arg.StartByte()))
				}
			}
		}
	}
	if method == "apply" {
		args = jsSpecUngroup(jsSpecArgument(args, 1))
		if validNode(args) && args.Type() != "array" {
			args = nil
		}
		skip = 0
	}
	for i, arg := range jsSpecChildren(args) {
		arg = jsSpecUngroup(arg)
		if scope < 0 || i < skip || !validNode(arg) {
			continue
		}
		call := jsSpecCall{callback: scope, pos: int(arg.StartByte())}
		switch arg.Type() {
		case "identifier":
			call.parts = []string{arg.Content(src)}
		case "arrow_function", "function_expression", "function":
			// An inline callback is identified by its body offset alone.
		default:
			continue
		}
		site.forwarded = append(site.forwarded, jsSpecForwarded{i - skip, call})
	}
	if len(site.ignored)+len(site.forwarded) > 0 {
		s.functionArgs = append(s.functionArgs, site)
	}
}

// With no present elements, only a comma token distinguishes a sparse
// array from an empty one. A comma inside a comment does not count.
func jsSpecSparseArray(obj *sitter.Node) bool {
	for i := 0; i < int(obj.ChildCount()); i++ {
		if obj.Child(i).Type() == "," {
			return true
		}
	}
	return false
}

// Synchronous invocations can run during registration or inside a test.
// Only iterators consume argument handling. Calling the receiver of
// .call or .apply leaves its ordinary callback arguments to the visitor.
func (s *jsSpecScan) synchronousInvocation(n *sitter.Node, src []byte, scope int) bool {
	target := n.ChildByFieldName("function")
	if !validNode(target) || target.Type() == "identifier" {
		return false // The main visitor handles ordinary direct calls.
	}
	iterator := false
	if target.Type() == "member_expression" {
		property := target.ChildByFieldName("property")
		if !validNode(property) {
			return false
		}
		obj := target.ChildByFieldName("object")
		switch property.Content(src) {
		case "call", "apply", "bind":
			s.recordFunctionArgs(n, obj, property, scope, src)
			if property.Content(src) == "bind" {
				return false
			}
			target = obj
		case "forEach", "map", "flatMap", "filter", "some", "every", "find", "findIndex", "findLast", "findLastIndex", "reduce", "reduceRight":
			args := n.ChildByFieldName("arguments")
			method := property.Content(src)
			reduce := method == "reduce" || method == "reduceRight"
			if obj := jsSpecUngroup(obj); validNode(obj) && obj.Type() == "array" {
				first := jsSpecArgument(obj, 0)
				// Unlike the other iterators, the find family visits holes.
				if !validNode(first) && !(strings.HasPrefix(method, "find") && jsSpecSparseArray(obj)) {
					return true
				}
				// Without an initial value, the first present element seeds
				// the accumulator. Holes are skipped and a spread has unknown length.
				if reduce && first.Type() != "spread_element" && !validNode(jsSpecArgument(obj, 1)) && !validNode(jsSpecArgument(args, 1)) {
					return true
				}
			}
			iterator = true
			target = jsSpecArgument(args, 0)
		default:
			return false
		}
	} else if target.Type() != "call_expression" && target.Type() != "parenthesized_expression" && target.Type() != "arrow_function" && target.Type() != "function_expression" && target.Type() != "function" {
		return false
	}
	for validNode(target) && target.Type() == "parenthesized_expression" {
		target = jsSpecArgument(target, 0)
	}
	if !validNode(target) {
		return iterator
	}
	if id := jsSpecBindSite(target, src); id >= 0 {
		s.callbacks[id] = jsSpecCall{callback: scope}
		return iterator
	}
	pos := int(target.StartByte())
	switch target.Type() {
	case "identifier":
		s.registrations[scope] = append(s.registrations[scope], jsSpecRegistration{target.Content(src), pos, -1})
	case "function", "function_expression", "arrow_function":
		s.registrations[scope] = append(s.registrations[scope], jsSpecRegistration{"", pos, pos})
	}
	if scope >= 0 {
		s.activateCallback(target, "", src, scope)
	}
	return iterator
}

// Record potential test calls even before their registration. Local test
// functions may be declared before or after the test that uses them.
func (s *jsSpecScan) visit(n *sitter.Node, src []byte, ctx jsScopeContext) {
	// The walker visits parents before children in source order. One end
	// offset covers all descendants without hiding the next active suite.
	if n.StartByte() < s.skippedUntil {
		return
	}
	switch n.Type() {
	case "function_declaration", "function_expression", "arrow_function", "function":
		var params []string
		if arg := n.ChildByFieldName("parameter"); validNode(arg) && arg.Type() == "identifier" {
			params = append(params, arg.Content(src))
		}
		for _, arg := range jsSpecChildren(n.ChildByFieldName("parameters")) {
			if pattern := arg.ChildByFieldName("pattern"); validNode(pattern) {
				arg = pattern
			}
			name := ""
			if arg.Type() == "identifier" {
				name = arg.Content(src)
			}
			params = append(params, name)
		}
		if len(params) > 0 {
			s.parameters[int(n.StartByte())] = params
		}
	}
	switch n.Type() {
	case "import_clause":
		for _, item := range jsSpecChildren(n) {
			switch item.Type() {
			case "identifier":
				s.defaults[item.Content(src)] = true
			case "namespace_import":
				// Only a namespace import exposes the module's exports as members.
				stmt := n.Parent()
				name, module := jsSpecArgument(item, 0), stmt.ChildByFieldName("source")
				if validNode(name) && name.Type() == "identifier" && validNode(module) && !jsxTypeOnly(stmt) {
					s.namespaces[name.Content(src)] = strings.Trim(module.Content(src), "'\"")
				}
			}
		}
	case "function_declaration", "variable_declarator":
		name := n.ChildByFieldName("name")
		if !validNode(name) || name.Type() != "identifier" {
			return
		}
		key := jsSpecBinding{name.Content(src), ctx.lexStart}
		fn := n
		if n.Type() == "variable_declarator" {
			fn = n.ChildByFieldName("value")
			if !validNode(fn) || n.Parent().Child(0).Type() != "const" {
				return
			}
			if id := jsSpecBindSite(fn, src); id >= 0 {
				s.functions[key] = id
				return
			}
			if fn.Type() == "call_expression" {
				if setup, ok := s.appSetup(fn, src); ok {
					s.appSetups[key] = setup
				}
				s.wrappers[key] = s.call(fn, src)
				return
			}
		}
		switch fn.Type() {
		case "function_declaration", "function_expression", "function", "arrow_function":
			s.functions[key] = int(fn.StartByte())
		}
		body := fn.ChildByFieldName("body")
		if !validNode(body) {
			return
		}
		if body.Type() == "statement_block" {
			var last *sitter.Node
			for i := int(body.NamedChildCount()) - 1; i >= 0; i-- {
				last = body.NamedChild(i)
				if last.Type() != "comment" {
					break
				}
			}
			if !validNode(last) || last.Type() != "return_statement" {
				return
			}
			body = jsSpecArgument(last, 0)
		}
		if call := s.call(body, src); call.mount != "" {
			s.helpers[key] = call
		}
	case "call_expression":
		if fn := n.ChildByFieldName("function"); validNode(fn) && fn.Type() == "member_expression" {
			if prop, obj := fn.ChildByFieldName("property"), fn.ChildByFieldName("object"); validNode(prop) && prop.Content(src) == "mount" && validNode(obj) && obj.Type() == "call_expression" {
				if setup, ok := s.appSetup(obj, src); ok {
					s.callbacks[setup.callback] = jsSpecCall{assertion: setup.assertion, pos: setup.pos, callback: ctx.funcStart}
				}
			}
		}
		iterator := s.synchronousInvocation(n, src, ctx.funcStart)
		if !iterator && ctx.funcStart >= 0 && !s.assertionCall(n, src, ctx.funcStart) {
			args := n.ChildByFieldName("arguments")
			if fn := n.ChildByFieldName("function"); validNode(fn) && fn.Type() == "member_expression" {
				if method := fn.ChildByFieldName("property"); validNode(method) && method.Content(src) == "apply" {
					if list := jsSpecArgument(args, 1); validNode(list) && list.Type() == "array" {
						args = list
					}
				}
			} else {
				s.recordFunctionArgs(n, fn, nil, ctx.funcStart, src)
			}
			for i, arg := range jsSpecChildren(args) {
				arg = jsSpecUngroup(arg)
				if !validNode(arg) {
					continue
				}
				switch arg.Type() {
				case "arrow_function", "function", "function_expression":
					next := jsSpecCall{callback: ctx.funcStart}
					if s.deferredCallback(n, args, i, src) {
						fn := n.ChildByFieldName("function")
						if fn.Type() != "identifier" {
							continue
						}
						// A local declaration can shadow a hook even when
						// declared later. Check the complete scopes at emission.
						next = jsSpecCall{parts: []string{fn.Content(src)}, pos: int(fn.StartByte()), callback: ctx.funcStart}
					}
					s.callbacks[int(arg.StartByte())] = next
				}
			}
		}
		call := s.call(n, src)
		parameterized := len(call.parts) == 0
		if parameterized {
			// For .each and .for the outer call supplies the callback.
			// Keep modifiers such as test.only.failing.each on the target.
			fn := n.ChildByFieldName("function")
			inner := s.call(fn, src)
			if len(inner.parts) < 2 {
				return
			}
			if factory := inner.parts[len(inner.parts)-1]; factory != "each" && factory != "for" {
				return
			}
			rows := jsSpecArgument(fn.ChildByFieldName("arguments"), 0)
			if validNode(rows) && rows.Type() == "array" && !validNode(jsSpecArgument(rows, 0)) {
				return
			}
			inner.parts = inner.parts[:len(inner.parts)-1]
			call = inner
		}
		root := call.parts[0]
		mods := s.imports[root]
		framework := len(mods) == 0 || mods[0] == "vitest" || mods[0] == "@jest/globals"
		name := s.exported(root)
		test := framework && (name == "it" || name == "test" || name == "fit")
		suite := framework && (name == "describe" || name == "suite" || name == "xdescribe" || name == "fdescribe")
		if parameterized && !test && !suite {
			return
		}
		if (test || suite) && (name == "xdescribe" || slices.Contains(call.parts[1:], "skip") || slices.Contains(call.parts[1:], "todo")) {
			s.skippedUntil = n.EndByte()
			return
		}
		if test {
			for _, mod := range call.parts[1:] {
				switch mod {
				case "only", "concurrent", "sequential", "fails", "failing":
				default:
					return
				}
			}
		}
		if test || suite {
			cb := jsSpecUngroup(jsSpecBody(n.ChildByFieldName("arguments"), src))
			bound := jsSpecBindSite(cb, src)
			if validNode(cb) && (test && bound >= 0 || cb.Type() == "identifier" || cb.Type() == "arrow_function" || cb.Type() == "function_expression" || cb.Type() == "function") {
				start := int(cb.StartByte())
				// Neither suites nor nested tests run as inline helper callbacks.
				delete(s.callbacks, start)
				if test {
					t := jsSpecTest{root: root, pos: call.pos, scope: ctx.funcStart, body: start}
					if bound >= 0 {
						t.body = bound
					}
					if cb.Type() == "identifier" {
						t.name = cb.Content(src)
					}
					s.tests = append(s.tests, t)
				} else {
					s.registrations[ctx.funcStart] = append(s.registrations[ctx.funcStart], jsSpecRegistration{root, call.pos, start})
					if cb.Type() == "identifier" {
						// Resolve describe(title, register) only if the suite itself is live.
						s.registrations[start] = append(s.registrations[start], jsSpecRegistration{cb.Content(src), start, -1})
					}
				}
			}
		} else {
			if ctx.funcStart >= 0 {
				call.callback = ctx.funcStart
				s.calls = append(s.calls, call)
			}
			if len(call.parts) == 1 {
				s.registrations[ctx.funcStart] = append(s.registrations[ctx.funcStart], jsSpecRegistration{root, call.pos, -1})
			}
		}
	}
}

func (s *jsSpecScan) binding(name string, pos int) jsSpecBinding {
	scope := -2
	for _, b := range s.scopes[name] {
		if b.startByte < pos && pos < b.endByte && b.startByte > scope {
			scope = b.startByte
		}
	}
	return jsSpecBinding{name, scope}
}

// Registration starts at module scope. Follow synchronous callbacks,
// unshadowed suites and direct local calls after resolving hoisted names.
func (s *jsSpecScan) findRegistrations() {
	// Preserve ordinary object methods. On a function, thisArg is data.
	// apply passes an argument list, so only callbacks inside it can run.
	var arguments []jsSpecArgumentUse
	for _, site := range s.functionArgs {
		body := site.body
		act := false
		if site.receiver != "" {
			binding := s.binding(site.receiver, site.id)
			if binding.scope == -2 && s.exported(site.receiver) == "act" {
				mods := s.imports[site.receiver]
				act = len(mods) == 0 || mods[0] == "react" || mods[0] == "react-dom/test-utils" || mods[0] == "@testing-library/react" || mods[0] == "react-test-renderer"
			}
			var ok bool
			body, ok = s.functions[binding]
			if !ok && !act {
				continue
			}
		}
		// Replace provisional inline callbacks with the same invocation
		// evidence required for named arguments of a known helper.
		for _, arg := range site.forwarded {
			inline := len(arg.call.parts) == 0
			if inline {
				delete(s.callbacks, arg.call.pos)
			}
			if act {
				if arg.index == 0 {
					if inline {
						s.callbacks[arg.call.pos] = arg.call
					} else {
						s.calls = append(s.calls, arg.call)
					}
				}
				continue
			}
			params := s.parameters[body]
			if arg.index >= len(params) || params[arg.index] == "" {
				continue
			}
			arguments = append(arguments, jsSpecArgumentUse{arg.call.callback, arg.call.pos, jsSpecBinding{params[arg.index], body}})
			if !inline {
				// Give a named argument the same execution point as an inline body.
				arg.call.callback = arg.call.pos
				s.calls = append(s.calls, arg.call)
			}
		}
		for _, id := range site.ignored {
			delete(s.callbacks, id)
		}
	}
	reached := map[int]bool{}
	stack := []int{-1}
	for len(stack) > 0 {
		scope := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		if reached[scope] {
			continue
		}
		reached[scope] = true
		for _, call := range s.registrations[scope] {
			if call.body >= 0 {
				if call.name == "" || s.binding(call.name, call.pos).scope == -2 {
					stack = append(stack, call.body)
				}
			} else if body, ok := s.functions[s.binding(call.name, call.pos)]; ok {
				stack = append(stack, body)
			}
		}
	}
	// Register only bodies named by a live, unshadowed test. A function
	// can be shared by several registrations, only some of which run.
	roots := map[int]bool{}
	for _, t := range s.tests {
		if !reached[t.scope] || s.binding(t.root, t.pos).scope != -2 {
			continue
		}
		if t.name == "" {
			roots[t.body] = true
		} else if body, ok := s.functions[s.binding(t.name, t.body)]; ok {
			roots[body] = true
		}
	}
	s.keepTestCalls(roots, arguments)
}

// Inline callbacks belong to the enclosing test or helper. Deferred hooks
// have no such owner unless a local declaration shadows the hook.
func (s *jsSpecScan) callOwner(id int) int {
	for {
		cb, ok := s.callbacks[id]
		if !ok {
			return id
		}
		if cb.assertion != "" && s.binding(cb.assertion, cb.pos).scope != -2 {
			return -1
		}
		if len(cb.parts) > 0 && s.binding(cb.parts[0], cb.pos).scope == -2 {
			return -1
		}
		id = cb.callback
	}
}

func (s *jsSpecScan) keepTestCalls(roots map[int]bool, arguments []jsSpecArgumentUse) {
	// Executing a helper can exercise a subject, but cannot register
	// another test. Follow only direct calls to lexical local functions.
	forwarded := map[int][]jsSpecArgumentUse{}
	for _, arg := range arguments {
		owner := s.callOwner(arg.owner)
		forwarded[owner] = append(forwarded[owner], arg)
	}
	invocations := map[int][]jsSpecBinding{}
	helpers := map[int][]int{}
	for i := range s.calls {
		call := &s.calls[i]
		// Hoisted declarations can shadow the assertion itself.
		if call.assertion != "" && s.binding(call.assertion, call.pos).scope != -2 {
			call.callback = -1
			continue
		}
		call.callback = s.callOwner(call.callback)
		if call.callback >= 0 && len(call.parts) == 1 {
			binding := s.binding(call.parts[0], call.pos)
			if target, ok := s.functions[binding]; ok {
				helpers[call.callback] = append(helpers[call.callback], target)
			} else if binding.scope >= 0 {
				invocations[call.callback] = append(invocations[call.callback], binding)
			}
		} else if len(call.parts) == 2 && call.parts[1] == "mount" {
			if setup, ok := s.appSetups[s.binding(call.parts[0], call.pos)]; ok && s.binding(setup.assertion, setup.pos).scope == -2 {
				helpers[call.callback] = append(helpers[call.callback], setup.callback)
			}
		}
	}
	// A callback needs both a live argument site and a live invocation
	// of its lexical parameter. Either can be reached first. Each body
	// enters the traversal once, even through recursive helpers.
	invoked := map[jsSpecBinding]bool{}
	waiting := map[jsSpecBinding][]int{}
	active := map[int]bool{}
	var pending []int
	for root := range roots {
		pending = append(pending, root)
	}
	for len(pending) > 0 {
		owner := pending[len(pending)-1]
		pending = pending[:len(pending)-1]
		if !active[owner] {
			active[owner] = true
			pending = append(pending, helpers[owner]...)
			for _, binding := range invocations[owner] {
				invoked[binding] = true
				pending = append(pending, waiting[binding]...)
				delete(waiting, binding)
			}
			for _, arg := range forwarded[owner] {
				if invoked[arg.parameter] {
					pending = append(pending, arg.body)
				} else {
					waiting[arg.parameter] = append(waiting[arg.parameter], arg.body)
				}
			}
		}
	}
	// Prefer existing direct test evidence, including a setup() call
	// that already identifies the component returned by its helper.
	direct := s.calls[:0]
	var indirect []jsSpecCall
	for _, call := range s.calls {
		if roots[call.callback] {
			direct = append(direct, call)
		} else if active[call.callback] {
			indirect = append(indirect, call)
		}
	}
	s.calls = append(direct, indirect...)
}

func (s *jsSpecScan) mounted(c jsSpecCall) string {
	if len(c.parts) != 1 {
		return ""
	}
	key := s.binding(c.parts[0], c.pos)
	if helper, ok := s.helpers[key]; ok {
		c = helper
	}
	if c.mount != "" && s.binding(c.parts[0], c.pos).scope == -2 && s.binding(c.mount, c.pos).scope == -2 {
		return c.mount
	}
	return ""
}

var jsSpecExport = regexp.MustCompile(`\bexport\s+(?:(?:async\s+)?function(?:\s*\*\s*|\s+)|(?:(?:abstract\s+)?class|const|let|var)\s+)([A-Za-z_$][\w$]*)`)
var jsSpecVariableExport = regexp.MustCompile(`\bexport\s+(?:const|let|var)\b`)
var jsSpecExportList = regexp.MustCompile(`\bexport\s*(?:\{([^}]*)\}|(\*))\s*(from\b)?`)
var jsSpecModule = regexp.MustCompile(`^\s*['"]([^'"]+)['"]`)

type jsSpecTarget struct{ path, name string }
type jsSpecExports struct {
	named          map[string]jsSpecTarget
	stars          []string
	checkVariables bool
}

// Commas can belong to a binding pattern, a type or an initializer. Only
// direct declarators of a module-level export introduce additional names.
func (x jsSpecExports) variableExports(ctx context.Context, path, source string) {
	grammar, src := jsScanGrammar(path, source)
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(grammar)
	parseCtx, cancel := context.WithTimeout(ctx, jsScanParseTimeout)
	defer cancel()
	tree, err := parser.ParseCtx(parseCtx, nil, src)
	if tree != nil {
		defer tree.Close()
	}
	if err != nil || tree == nil {
		return
	}
	for _, stmt := range jsSpecChildren(tree.RootNode()) {
		if ctx.Err() != nil {
			return
		}
		if stmt.Type() != "export_statement" {
			continue
		}
		decl := stmt.ChildByFieldName("declaration")
		if !validNode(decl) || decl.Type() != "lexical_declaration" && decl.Type() != "variable_declaration" {
			continue
		}
		for _, item := range jsSpecChildren(decl) {
			if item.Type() != "variable_declarator" {
				continue
			}
			for _, name := range jsPatternBindingNames(item.ChildByFieldName("name"), src) {
				x.named[name] = jsSpecTarget{path, name}
			}
		}
	}
}

// Keep the binding name at each hop. A path-only import closure cannot
// distinguish export { original as alias } from an unrelated local alias.
func readJSSpecExports(path, source string, resolve func(string, string) string) jsSpecExports {
	out := jsSpecExports{named: map[string]jsSpecTarget{}}
	code := stripCodeLiteralsAndComments(source)
	for _, match := range jsSpecExport.FindAllStringSubmatch(code, -1) {
		out.named[match[1]] = jsSpecTarget{path, match[1]}
	}
	out.checkVariables = strings.Contains(code, ",") && jsSpecVariableExport.MatchString(code)
	for _, m := range jsSpecExportList.FindAllStringSubmatchIndex(code, -1) {
		target := path
		if m[6] >= 0 {
			module := jsSpecModule.FindStringSubmatch(source[m[7]:])
			if module == nil {
				continue
			}
			target = resolve(path, module[1])
		}
		if m[4] >= 0 {
			if target != "" && target != path {
				out.stars = append(out.stars, target)
			}
			continue
		}
		for _, item := range strings.Split(code[m[2]:m[3]], ",") {
			parts := strings.Fields(item)
			if len(parts) == 1 {
				out.named[parts[0]] = jsSpecTarget{target, parts[0]}
			} else if len(parts) == 3 && parts[1] == "as" {
				out.named[parts[2]] = jsSpecTarget{target, parts[0]}
			}
		}
	}
	return out
}

// Explicit bindings, including non-callable classes, shadow star exports.
// Preserve distinct endpoints so the caller can reject ambiguous stars.
func jsSpecTargets(root jsSpecTarget, exports func(jsSpecTarget) jsSpecExports) []jsSpecTarget {
	var targets []jsSpecTarget
	seen := map[jsSpecTarget]bool{}
	var visit func(jsSpecTarget, int)
	visit = func(key jsSpecTarget, depth int) {
		if key.path == "" || depth > 8 || seen[key] {
			return
		}
		seen[key] = true
		x := exports(key)
		if binding, ok := x.named[key.name]; ok {
			if binding.path == key.path {
				targets = append(targets, binding)
			} else {
				visit(binding, depth+1)
			}
			return
		}
		// Resolve a default re-export at its leaf. Star exports never
		// forward the default binding.
		if key.name == "default" {
			targets = append(targets, key)
			return
		}
		for _, path := range x.stars {
			visit(jsSpecTarget{path, key.name}, depth+1)
		}
	}
	visit(root, 0)
	return targets
}

func (s *jsSpecScan) emit(ctx context.Context, file FileRecord, js *jsScanState, stores *vueStoreScan, records map[string][]SymbolRecord, methods map[string]map[string]SymbolRecord, read contentReader, resolve func(string, string) string, emit func(RelationRecord)) {
	for _, b := range js.bindings {
		s.scopes[b.Name] = append(s.scopes[b.Name], b)
	}
	s.findRegistrations()
	members := map[int]vueStoreUse{}
	if stores != nil {
		for _, u := range stores.uses {
			// Direct factory calls still need the same ambiguity check as
			// any other imported function, including re-exported names.
			if u.call && (!u.factory || u.member != "") {
				members[u.pos] = u
			}
		}
	}
	modules := map[string]*vuexStore{}
	defaults := map[string]string{}
	exports := map[string]jsSpecExports{}
	load := func(key jsSpecTarget) jsSpecExports {
		x, cached := exports[key.path]
		var source string
		if !cached {
			source, _ = read(key.path)
			x = readJSSpecExports(key.path, source, resolve)
		}
		// Consult the syntax tree at most once, on a named miss and before
		// following star exports that a later declarator can shadow.
		if _, found := x.named[key.name]; x.checkVariables && !found && key.name != "default" {
			if cached {
				source, _ = read(key.path)
			}
			x.variableExports(ctx, key.path, source)
			x.checkVariables = false
		}
		exports[key.path] = x
		return x
	}
	imported := func(local, group, member string, mount bool) SymbolRecord {
		var target SymbolRecord
		var candidates []jsSpecTarget
		exported := s.exported(local)
		direct := s.direct[local]
		if module := s.namespaces[local]; module != "" {
			if group != "" || member == "" {
				return SymbolRecord{}
			}
			direct, exported = resolve(file.Path, module), member
			if direct == "" {
				return SymbolRecord{}
			}
		} else if s.defaults[local] {
			exported = "default"
		}
		if direct != "" {
			candidates = jsSpecTargets(jsSpecTarget{direct, exported}, load)
		} else {
			for _, mod := range s.imports[local] {
				if path, ok := strings.CutPrefix(mod, resolvedImportPathPrefix); ok {
					candidates = append(candidates, jsSpecTarget{path, exported})
				}
			}
		}
		for _, candidate := range candidates {
			path, name := candidate.path, candidate.name
			if IsConventionalTestPath(path) {
				continue
			}
			if group != "" {
				if modules[path] == nil {
					store := &vuexStore{members: map[string]map[string]SymbolRecord{}}
					if content, ok := read(path); ok {
						store.index("", content, records[path])
					}
					modules[path] = store
				}
				if to := modules[path].members[vuexMemberContainer[group]][member]; to.ID != "" {
					if target.ID != "" {
						return SymbolRecord{}
					}
					target = to
				}
				continue
			}
			isDefault := name == "default"
			if isDefault && !isVuePath(path) {
				if _, ok := defaults[path]; !ok {
					source, _ := read(path)
					defaults[path] = jsLocalExportAliases(path, source)["default"]
				}
				name = defaults[path]
			}
			for _, to := range records[path] {
				if to.ContainerID != "" {
					continue
				}
				if mount {
					if !(to.Kind == "component" && isDefault || to.Kind == "variable" && to.Name == name) {
						continue
					}
				} else if to.Name != name || to.Kind != "function" && !(to.vue != nil && to.vue.store) {
					continue
				}
				if target.ID != "" {
					return SymbolRecord{}
				}
				target = to
			}
		}
		return target
	}
	seen := map[string]bool{}
	for _, call := range s.calls {
		if ctx.Err() != nil {
			return
		}
		root := call.parts[0]
		key := s.binding(root, call.pos)
		detail := strings.Join(call.parts, ".")
		cover := func(to SymbolRecord, detail string) {
			if to.ID == "" || IsConventionalTestPath(to.FilePath) || seen[to.ID] {
				return
			}
			seen[to.ID] = true
			line := js.lineOf(call.pos)
			from := SymbolRecord{ID: file.ID, FilePath: file.Path, StartLine: line, EndLine: line}
			emit(vueScriptRelation(from, to, "TESTS", "test callback exercises an imported subject", "test_call", detail))
		}
		if use, ok := members[call.pos]; ok {
			if target, ok := stores.target(use); ok {
				if !use.factory {
					cover(target, detail)
					continue
				}
				// useStore().save() starts at the same byte as useStore().
				// Resolve the imported factory separately below.
				cover(target, use.root+"()."+use.member)
			}
		}
		var to SymbolRecord
		switch len(call.parts) {
		case 1:
			if local := s.mounted(call); local != "" {
				to = imported(local, "", "", true)
				detail += "(" + local + ")"
			} else if key.scope == -2 {
				to = imported(root, "", "", false)
			}
		case 2:
			if key.scope == -2 && s.namespaces[root] != "" {
				to = imported(root, "", call.parts[1], false)
			}
		case 3:
			group, member := call.parts[1], call.parts[2]
			if group == "vm" {
				if wrapper, ok := s.wrappers[key]; ok && wrapper.pos < call.pos {
					owner := imported(s.mounted(wrapper), "", "", true)
					if owner.ID != "" {
						to = methods[owner.ID][member]
					}
				}
			} else if key.scope == -2 && vuexMemberContainer[group] != "" && s.defaults[root] {
				to = imported(root, group, member, false)
			}
		}
		cover(to, detail)
	}
}
