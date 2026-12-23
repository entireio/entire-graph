package sem

import (
	"context"
	"html"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"unicode/utf8"
)

// Empty entries are significant. A conflicting or unresolved registration
// must not fall through to a same-named component from elsewhere.
type vueRegistry map[string]SymbolRecord

func vueTagKey(name string) string {
	return strings.ToLower(strings.ReplaceAll(name, "-", ""))
}

// Setup bindings are case sensitive. A ref named panel cannot hide Panel.
// Try the literal tag, its camelCase spelling and then PascalCase.
func (r vueRegistry) setupTag(tag string) (SymbolRecord, bool) {
	if child, ok := r[tag]; ok || len(r) == 0 {
		return child, ok
	}
	var name strings.Builder
	upper := false
	for i := 0; i < len(tag); i++ {
		ch := tag[i]
		if ch == '-' {
			upper = true
			continue
		}
		if upper && ch >= 'a' && ch <= 'z' {
			ch -= 'a' - 'A'
		}
		name.WriteByte(ch)
		upper = false
	}
	camel := name.String()
	if child, ok := r[camel]; ok || camel == "" || camel[0] < 'a' || camel[0] > 'z' {
		return child, ok
	}
	child, ok := r[strings.ToUpper(camel[:1])+camel[1:]]
	return child, ok
}

func (r vueRegistry) add(key string, target SymbolRecord) {
	if previous, ok := r[key]; ok && previous.ID != target.ID {
		target = SymbolRecord{}
	}
	r[key] = target
}

type vueTemplates struct {
	files     map[string]bool
	records   map[string][]SymbolRecord
	read      contentReader
	manifests manifestImportResolver
	globals   vueRegistry
	full      bool
}

func (v *vueTemplates) resolve(path, spec string) string {
	if file, ok := resolveLocalImport(path, spec, v.files); ok {
		return file
	}
	if file, ok := v.manifests.resolve(path, spec); ok {
		return file.Path
	}
	file, _ := vueAliasSuffixTarget(spec, v.files)
	return file
}

func (v *vueTemplates) binding(path string, specs []string) SymbolRecord {
	// Both literal and expression import scans can report the same require.
	if len(specs) == 0 || slices.ContainsFunc(specs[1:], func(s string) bool { return s != specs[0] }) {
		return SymbolRecord{}
	}
	target, _ := vueComponentRecord(v.records[v.resolve(path, specs[0])])
	return target
}

var (
	vueRegistration = regexp.MustCompile(`\b(?:Vue|app)\s*\.\s*component\s*\(\s*["']([A-Za-z][A-Za-z0-9-]*)["']\s*,\s*([\w$]+)\s*\)`)
	vueAttribute    = regexp.MustCompile(`([^\s=/"']+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?`)
	vueExpression   = regexp.MustCompile(`(?:^|[^\w$.])([A-Za-z_$][\w$]*)(?:\s*\??\.\s*([A-Za-z_$][\w$]*))?`)
	vueInlineScope  = regexp.MustCompile(`=>|[{/]|\b(?:function|const|let|var|catch|class|new)\b`)
	vueExpose       = regexp.MustCompile(`\bdefineExpose\s*\(\s*\{([^{}]*)\}\s*\)`)
)

// Decode once, after splitting attributes so encoded quotes stay in the
// expression. Match the Rust decoder's semicolon-terminated references.
var vueReference = regexp.MustCompile(`&(?:[a-zA-Z][a-zA-Z0-9]*|#[0-9]+|#[xX][0-9a-fA-F]+);`)

func vueAttributeValue(value string) string {
	if !strings.Contains(value, "&") {
		return value
	}
	return vueReference.ReplaceAllStringFunc(value, func(ref string) string {
		if ref[1] != '#' {
			decoded := html.UnescapeString(ref)
			// UnescapeString can expand a legacy prefix of an unknown name.
			if len(decoded) > 1 && strings.HasSuffix(decoded, ";") {
				return ref
			}
			return decoded
		}
		digits, base := ref[2:len(ref)-1], 10
		if digits[0] == 'x' || digits[0] == 'X' {
			digits, base = digits[1:], 16
		}
		n, err := strconv.ParseUint(digits, base, 32)
		if err != nil || n > utf8.MaxRune {
			return ref
		}
		r := rune(n)
		if !utf8.ValidRune(r) || (r < ' ' && !strings.ContainsRune("\t\n\f\r", r)) {
			return ref
		}
		return string(r)
	})
}

// Registration order is not execution order. Accept only a unique target.
func (v *vueTemplates) register(ctx context.Context, path, script string) {
	if !strings.Contains(script, "component") {
		return
	}
	var code string
	var imports map[string][]string
	var scopes *jsScanState
	for _, m := range vueRegistration.FindAllStringSubmatchIndex(script, -1) {
		if imports == nil {
			code = stripCodeLiteralsAndComments(script)
			imports, _ = jsImportBindings(script, true)
			var err error
			scopes, err = scanJSScript(ctx, path, script, nil, jsCallCollisions{})
			if err != nil || scopes.depthTruncated {
				scopes = nil
			}
		}
		if !strings.Contains(code[m[0]:m[2]], "(") {
			continue
		}
		name := script[m[4]:m[5]]
		var target SymbolRecord
		// Only nested bindings shadow a module import. A top-level
		// require or async component is itself a module binding (scope -1).
		if scopes != nil && !scopes.bindingShadowsReceiver(name, m[4], 0) {
			target = v.binding(path, imports[name])
		}
		v.globals.add(vueTagKey(script[m[2]:m[3]]), target)
	}
}

// Vue's compiler checks the case-sensitive HTML, SVG and MathML sets in
// vuejs/core packages/shared/src/domTagConfig.ts, plus Vue built-ins.
// Lowercase names outside these sets can resolve to registered components.
var vueNativeTags = func() map[string]bool {
	tags := map[string]bool{}
	for _, name := range strings.Fields(`
component slot template base-transition BaseTransition transition Transition transition-group TransitionGroup keep-alive
KeepAlive teleport Teleport suspense Suspense html body base head link meta style title address
article aside footer header h1 h2 h3 h4 h5 h6 hgroup nav section div dd dl dt figcaption figure
picture hr img li main ol p pre ul a b abbr bdi bdo br cite code data dfn em i kbd mark q rp rt
ruby s samp small span strong sub sup time u var wbr area audio map track video embed object
param source canvas script noscript del ins caption col colgroup table thead tbody td th tr
button datalist fieldset form input label legend meter optgroup option output progress select
textarea details dialog menu summary tfoot blockquote iframe svg animate animateMotion
animateTransform circle clipPath defs desc ellipse filter foreignObject g image line
linearGradient marker mask metadata path pattern polygon polyline radialGradient rect stop
symbol text textPath tspan use view math mi mn mo ms mtext mrow mfrac msqrt semantics
color-profile discard hatch hatchpath mesh meshgradient meshpatch meshrow solidcolor unknown
feBlend feColorMatrix feComponentTransfer feComposite feConvolveMatrix
feDiffuseLighting feDisplacementMap feDistantLight feDropShadow feFlood feFuncA feFuncB feFuncG
feFuncR feGaussianBlur feImage feMerge feMergeNode feMorphology feOffset fePointLight
feSpecularLighting feSpotLight feTile feTurbulence mpath set switch annotation annotation-xml
maction menclose merror mfenced mmultiscripts mover mpadded mphantom mprescripts mroot mspace
mstyle msub msubsup msup mtable mtd mtr munder munderover
maligngroup malignmark mfraction mglyph mlabeledtr mlongdiv mscarries mscarry msgroup msline
msrow mstack none
`) {
		tags[name] = true
	}
	return tags
}()

// Defer template calls until ordinary script calls have been emitted.
// Their evidence takes precedence, including when the same pair renders.
type vueRenders struct {
	index    map[string]int
	edges    []RelationRecord
	handlers []RelationRecord
}

func (r *vueRenders) add(from, to SymbolRecord, tag string, line int, full bool) {
	i, ok := r.index[to.ID]
	if !ok {
		if r.index == nil {
			r.index = map[string]int{}
		}
		i = len(r.edges)
		r.index[to.ID] = i
		edge := vueScriptRelation(from, to, "CALLS", "Vue opening tag resolved to component declaration", "render_site", tag)
		edge.Evidence = nil
		r.edges = append(r.edges, edge)
	}
	if full {
		appendRelationEvidence(&r.edges[i], Evidence{Kind: "render_site", FilePath: from.FilePath, StartLine: line, EndLine: line, Detail: tag})
	}
}

func (r vueRenders) merge(edge *RelationRecord) {
	if i, ok := r.index[edge.ToID]; ok && edge.Type == "CALLS" {
		delete(r.index, edge.ToID)
		render := &r.edges[i]
		for _, e := range render.Evidence {
			appendRelationEvidence(edge, e)
		}
		edge.EvidenceDropped += render.EvidenceDropped
		render.ToID = ""
	}
}

func (r vueRenders) flush(emit func(RelationRecord)) {
	for _, edge := range r.edges {
		if edge.ToID != "" {
			emit(edge)
		}
	}
	for _, edge := range r.handlers {
		emit(edge)
	}
}

func (v *vueTemplates) scan(ctx context.Context, owner SymbolRecord, raw, script string, scopes *jsScanState, stores *vueStoreScan, emit func(RelationRecord), channels func(SymbolRecord, []channelEvent)) vueRenders {
	var renders vueRenders
	path := owner.FilePath
	if strings.TrimSpace(script) == "" {
		for _, spec := range vueScriptSources(raw) {
			if file := v.resolve(path, spec); file != "" {
				path = file
				script, _ = v.read(path)
				break
			}
		}
	}
	// External scripts have their own byte ranges and report parse failures
	// during their own file scan.
	if path != owner.FilePath {
		scopes = nil
		if strings.Contains(script, "components") {
			scopes, _ = newJSScanState(ctx, path, script)
		}
	}
	bindings := vueRegistry{}
	handlers := map[string]SymbolRecord{}
	options := map[string]SymbolRecord{}
	for _, s := range v.records[path] {
		if s.Kind == "function" && !s.Local && s.Name != "" && s.Name[0] >= 'A' && s.Name[0] <= 'Z' {
			bindings.add(s.Name, s)
		}
		if s.vue != nil {
			if s.vue.option {
				options[s.Name] = s
			}
			if s.vue.method {
				handlers[s.Name] = s
			}
			for _, name := range s.vue.templateNames {
				handlers[name] = s
			}
		}
	}
	// Async option loaders belong to an options object, not the script scope.
	imports, _ := jsImportBindings(script, true)
	for name, specs := range imports {
		bindings.add(name, v.binding(path, specs))
	}
	var setup vueBlock
	// The setup compiler merges both scripts. Bindings declared in the
	// setup block take precedence over the ordinary module scope.
	own := map[string]bool{}
	implicit := vueRegistry{}
	if path == owner.FilePath {
		for _, block := range vueBlocks(raw, "script") {
			if !slices.ContainsFunc(vueAttribute.FindAllStringSubmatch(block.attrs, -1), func(a []string) bool { return a[1] == "setup" }) || block.bodyEnd > len(script) {
				continue
			}
			setup = block
			for name := range imports {
				implicit[name] = bindings[name]
			}
			if scopes != nil {
				for _, binding := range scopes.setupBindings {
					// An async component is both a declaration and an import.
					implicit[binding.name] = bindings[binding.name]
					delete(handlers, binding.name)
					if block.bodyStart <= binding.pos && binding.pos < block.bodyEnd {
						own[binding.name] = true
					}
				}
			}
			for _, s := range v.records[path] {
				if s.Kind != "function" || s.Local {
					continue
				}
				inSetup := block.bodyStart <= s.sourceStartByte && s.sourceStartByte < block.bodyEnd
				if !inSetup && own[s.Name] {
					continue
				}
				if inSetup {
					own[s.Name] = true
				}
				handlers[s.Name] = s
				implicit[s.Name] = bindings[s.Name]
			}
		}
	}
	local := vueRegistry{}
	if scopes != nil {
		for _, item := range scopes.components {
			if item.macro && (item.pos < setup.bodyStart || item.pos >= setup.bodyEnd) {
				continue
			}
			target := bindings[item.local]
			if item.loader != "" {
				target = v.binding(path, []string{item.loader})
			}
			// An unresolved owning key still shadows a global registration.
			local.add(vueTagKey(item.tag), target)
		}
	}
	refs := vueRegistry{}
	handlerIndex := map[string]int{}
	for _, b := range vueBlocks(raw, "template") {
		if vuePre(b.attrs) {
			continue
		}
		tags := vueTemplateTags
		if m := vueLangAttrRe.FindStringSubmatch(b.attrs); m != nil {
			switch strings.ToLower(m[1]) {
			case "html":
			case "pug":
				tags = vuePugTags
			default:
				continue
			}
		}
		tags(raw[b.bodyStart:b.bodyEnd], 1+strings.Count(raw[:b.bodyStart], "\n"), func(tag, attrs string, line int, scope vueTemplateScope) {
			custom := !vueNativeTags[tag] && !vueRawText(tag)
			var child SymbolRecord
			if custom {
				key := vueTagKey(tag)
				var ok bool
				// A setup binding is compiled directly. Only unbound tags
				// use the local and global component registries.
				if child, ok = implicit.setupTag(tag); !ok {
					if child, ok = local[key]; !ok {
						child = v.globals[key]
					}
				}
				if child.ID != "" {
					renders.add(owner, child, tag, line, v.full)
				}
			}
			for _, a := range vueAttribute.FindAllStringSubmatch(attrs, -1) {
				name, value := a[1], vueAttributeValue(a[2]+a[3]+a[4])
				if name == "ref" {
					refs.add(value, child)
					continue
				}
				event, listener := strings.CutPrefix(name, "@")
				if !listener {
					event, listener = strings.CutPrefix(name, "v-on:")
				}
				if listener && v.full {
					// Vue 2 .native listeners attach to the component's root DOM element.
					parts := strings.Split(event, ".")
					event = parts[0]
					if custom && event != "" && !strings.HasPrefix(event, "[") && !slices.Contains(parts[1:], "native") {
						channels(owner, []channelEvent{{Relation: "LISTENS_ON", Name: event}})
					}
					channels(owner, vueChannelEvents(value))
				} else if !listener && !strings.HasPrefix(name, ":") && !strings.HasPrefix(name, "v-") {
					continue
				}
				// A leading object literal would be parsed as a statement block.
				if !listener && strings.HasPrefix(strings.TrimSpace(value), "{") {
					value = "(" + value + ")"
				}
				expr := stripCodeLiteralsAndComments(value)
				// In expressions with local declarations or ambiguous call syntax,
				// require a real call_expression at the candidate's byte offset.
				var inline *jsScanState
				if vueInlineScope.MatchString(expr) {
					var err error
					inline, err = newJSScanStateForContent(ctx, value)
					if err != nil || inline.depthTruncated {
						continue
					}
				}
				for _, m := range vueExpression.FindAllStringSubmatchIndex(expr, -1) {
					if strings.HasSuffix(strings.TrimSpace(expr[:m[2]]), ".") {
						continue
					}
					root, member := expr[m[2]:m[3]], ""
					if scope.shadows(root, name) || inline != nil && (!inline.inlineCalls[m[2]] || inline.bindingShadowsReceiver(root, m[2], -1)) {
						continue
					}
					if m[4] >= 0 {
						member = expr[m[4]:m[5]]
					}
					detail := expr[m[2]:m[1]]
					if !strings.HasPrefix(strings.TrimSpace(expr[m[1]:]), "(") && !(listener && strings.TrimSpace(expr) == detail) {
						continue
					}
					if root == "this" {
						root, member = member, ""
					}
					var to SymbolRecord
					if root == "$options" {
						to = options[member]
					} else if member == "" {
						to = handlers[root]
					}
					if to.ID == "" && root != "$options" && stores != nil && scopes != nil {
						// Direct template bindings override values returned by setup().
						use, visible := scopes.setupValues[root]
						if _, direct := implicit[root]; direct {
							visible = false
							// The module scope excludes its end offset.
							start, end := 0, len(script)-1
							if own[root] {
								start, end = setup.bodyStart, setup.bodyEnd
							}
							for _, b := range stores.locals[root] {
								if b.scope < 0 && start <= b.source.pos && b.source.pos < end {
									use, visible = vueStoreUse{root: root, pos: end}, true
								}
							}
						}
						if visible {
							use.member = member
							to, _ = stores.target(use)
						}
					}
					if to.ID != "" {
						edge := vueScriptRelation(owner, to, "CALLS", "Vue template invokes a script binding", "template_call", detail)
						edge.Evidence[0].StartLine, edge.Evidence[0].EndLine = line, line
						if index, ok := handlerIndex[to.ID]; ok {
							appendRelationEvidence(&renders.handlers[index], edge.Evidence[0])
						} else {
							handlerIndex[to.ID] = len(renders.handlers)
							renders.handlers = append(renders.handlers, edge)
						}
					}
				}
			}
		})
	}
	if len(refs) > 0 {
		// Resolve external refs lazily, reusing the registration scan if present.
		if path != owner.FilePath && scopes == nil && strings.Contains(script, "value") {
			scopes, _ = newJSScanState(ctx, path, script)
		}
		if scopes != nil {
			v.refCalls(path, scopes, setup, refs, emit)
		}
	}
	return renders
}

// A ref can live at script scope or directly in setup(). A nested
// parameter, local or block binding overrides it only at calls in its scope.
func (s *jsScanState) templateRefAt(name string, pos int, setup vueBlock) string {
	for _, ref := range s.templateRefs {
		if ref.Name == name && ref.startByte < pos && pos < ref.endByte && !s.bindingShadowsReceiver(name, pos, ref.startByte+1) {
			if ref.startByte < 0 && setup.bodyEnd > 0 {
				// A setup function can close over a module ref, never the reverse.
				if setup.bodyStart <= ref.decl && ref.decl < setup.bodyEnd && (pos < setup.bodyStart || pos >= setup.bodyEnd) {
					continue
				}
				if ref.literal != "" {
					return ref.literal
				}
				return ref.Name
			}
			return ref.returned
		}
	}
	return ""
}

// Keep template refs distinct from imports. Only explicitly exposed
// members of the component bound to this ref are callable through it.
func (v *vueTemplates) refCalls(path string, scopes *jsScanState, setup vueBlock, refs vueRegistry, emit func(RelationRecord)) {
	for _, call := range scopes.calls {
		if len(call.parts) != 3 || call.parts[1] != "value" {
			continue
		}
		root, name := call.parts[0], call.parts[2]
		key := scopes.templateRefAt(root, call.startByte, setup)
		child := refs[key]
		if key == "" || child.ID == "" {
			continue
		}
		src, _ := v.read(child.FilePath)
		exposed := vueExpose.FindStringSubmatch(stripCodeLiteralsAndComments(src))
		if exposed == nil {
			continue
		}
		for _, field := range strings.Split(exposed[1], ",") {
			if strings.TrimSpace(field) != name {
				continue
			}
			for _, to := range v.records[child.FilePath] {
				if to.Name != name || to.Kind != "function" || to.Local {
					continue
				}
				// A returned handler nested in setup owns its own calls.
				var from SymbolRecord
				for _, s := range v.records[path] {
					if (s.Kind == "function" || s.Kind == "method") && s.sourceStartByte <= call.startByte && call.startByte < s.sourceEndByte && (from.ID == "" || s.sourceStartByte > from.sourceStartByte) {
						from = s
					}
				}
				if from.ID != "" {
					emit(vueScriptRelation(from, to, "CALLS", "Vue template ref invokes an exposed method", "template_ref", name))
				}
			}
		}
	}
}

func vuePre(attrs string) bool {
	if strings.Contains(attrs, "v-pre") {
		for _, a := range vueAttribute.FindAllStringSubmatch(attrs, -1) {
			if a[1] == "v-pre" {
				return true
			}
		}
	}
	return false
}

// A loop binds its aliases on the element and in descendants. Slot props
// bind only in the contents. Levels are HTML depths or Pug indent widths.
type vueTemplateBinding struct {
	name  string
	level int
	slot  bool
}
type vueTemplateScope struct {
	bindings []vueTemplateBinding
	level    int
}

var vueForSeparator = regexp.MustCompile(`\s+(?:in|of)\s+`)

var vueTemplateName = regexp.MustCompile(`(?:^|[,:{\[])\s*(?:\.\.\.)?([A-Za-z_$][\w$]*)`)

func (s *vueTemplateScope) enter(attrs string, level int) {
	s.level = level
	if !strings.Contains(attrs, "v-for") && !strings.Contains(attrs, "slot") && !strings.Contains(attrs, "#") {
		return
	}
	for _, attr := range vueAttribute.FindAllStringSubmatch(attrs, -1) {
		name := attr[1]
		value := vueAttributeValue(attr[2] + attr[3] + attr[4])
		slot := name == "v-slot" || name == "slot-scope" || strings.HasPrefix(name, "v-slot:") || strings.HasPrefix(name, "#")
		if name == "v-for" {
			sep := vueForSeparator.FindStringIndex(value)
			if sep == nil {
				continue
			}
			value = strings.TrimPrefix(strings.TrimSpace(value[:sep[0]]), "(")
		} else if !slot {
			continue
		}
		for _, m := range vueTemplateName.FindAllStringSubmatchIndex(value, -1) {
			// In { save: submit } only submit is a local name.
			if !strings.HasPrefix(strings.TrimSpace(value[m[3]:]), ":") {
				s.bindings = append(s.bindings, vueTemplateBinding{name: value[m[2]:m[3]], level: level, slot: slot})
			}
		}
	}
}

func (s *vueTemplateScope) leave(level int) {
	for len(s.bindings) > 0 && s.bindings[len(s.bindings)-1].level >= level {
		s.bindings = s.bindings[:len(s.bindings)-1]
	}
}

func (s vueTemplateScope) shadows(name, attr string) bool {
	for _, binding := range s.bindings {
		// Evaluate the iterable and Vue 3's v-if in the enclosing scope.
		if binding.level == s.level && (binding.slot || attr == "v-for" || attr == "v-if") {
			continue
		}
		if binding.name == name {
			return true
		}
	}
	return false
}

const vueVoidTags = " area base br col embed hr img input link meta param source track wbr "

// Consume entire tags so quoted attributes, comments and interpolations
// cannot introduce phantom children. Nested slots stay with the SFC owner.
func vueTemplateTags(text string, line int, visit func(string, string, int, vueTemplateScope)) {
	var scope vueTemplateScope
	// Only nested occurrences of the v-pre root name affect its boundary.
	var skipped string
	depth, level := 0, 0
	for i := 0; i < len(text); {
		j := strings.IndexAny(text[i:], "<{")
		if j < 0 {
			return
		}
		at := i + j
		line += strings.Count(text[i:at], "\n")
		next := at + 1
		switch {
		case strings.HasPrefix(text[at:], "<!--"):
			next = vueCommentEnd(text, at)
		case depth == 0 && strings.HasPrefix(text[at:], "{{"):
			end := strings.Index(text[at+2:], "}}")
			if end < 0 {
				return
			}
			next = at + 4 + end
		case depth > 0 && strings.HasPrefix(text[at:], "</"+skipped) && vueTagNameEnds(text, at+2+len(skipped)):
			depth--
		case depth == 0 && level > 0 && strings.HasPrefix(text[at:], "</"):
			scope.leave(level)
			level--
		case text[at] == '<':
			if tag, attrs, end, closed, ok := vueOpenTag(text, at); ok {
				name := text[at+1 : at+1+len(tag)]
				if !closed && vueRawText(name) {
					end = vueRawTextEnd(text, name, end)
					closed = true
				}
				switch {
				case depth > 0:
					if name == skipped && !closed {
						depth++
					}
				case vuePre(attrs):
					if !closed && !strings.Contains(vueVoidTags, " "+name+" ") {
						skipped, depth = name, 1
					}
				default:
					level++
					scope.enter(attrs, level)
					visit(name, attrs, line, scope)
					if closed || strings.Contains(vueVoidTags, " "+name+" ") {
						scope.leave(level)
						level--
					}
				}
				next = end
			}
		}
		line += strings.Count(text[at:next], "\n")
		i = next
	}
}

// A Pug tag starts a line and may have .class and #id suffixes. Quoted
// attributes can span lines and include calls with their own parentheses.
var vuePugTag = regexp.MustCompile(`^([A-Za-z][A-Za-z0-9-]*)(?:[.#][\w-]+)*(?:\(((?:[^)"']|"[^"]*"|'[^']*')*)\))?(\.)?(?:[ \t\r\n]|$)`)

func vuePugTags(text string, line int, visit func(string, string, int, vueTemplateScope)) {
	var scope vueTemplateScope
	// A trailing dot starts an indented block of literal text. Advance by
	// physical lines there, even if the prose looks like a multiline tag.
	blocked := -1
	for text != "" {
		body := strings.TrimLeft(text, " \t")
		indent := len(text) - len(body)
		if !strings.HasPrefix(body, "\n") && !strings.HasPrefix(body, "\r") {
			scope.leave(indent)
			if indent <= blocked {
				blocked = -1
			}
		}
		consumed := 0
		if blocked < 0 {
			if strings.HasPrefix(body, "//") {
				// Both // and //- suppress compilation of indented descendants.
				blocked = indent
			} else if m := vuePugTag.FindStringSubmatch(body); m != nil {
				pre := vuePre(m[2])
				if !pre {
					scope.enter(m[2], indent)
					visit(m[1], m[2], line, scope)
				}
				if pre || m[3] != "" || vueRawText(m[1]) {
					blocked = indent
				}
				consumed = indent + len(strings.TrimSuffix(m[0], "\n"))
			}
		}
		end := strings.IndexByte(text[consumed:], '\n')
		if end < 0 {
			return
		}
		end += consumed + 1
		line += strings.Count(text[:end], "\n")
		text = text[end:]
	}
}
