package sem

import (
	"bytes"
	"go/scanner"
	"go/token"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
)

// typeLikeKind reports whether a symbol kind can participate in OO/type
// relations as a supertype anchor (class, interface, struct, trait, etc.).
func typeLikeKind(kind string) bool {
	switch kind {
	case "class", "interface", "struct", "trait", "type", "enum", "record", "object", "protocol":
		return true
	}
	return false
}

// CallableSignatureTail returns the part of a callable's signature that starts at
// its OWN parameter list — `(start: TextSize, end: TextSize) -> Self` for
// `pub const fn deletion(...)`.
//
// It cannot simply take the first `(`: a Go method signature opens with its
// RECEIVER (`func (e *Edit) Deletion(start, end uint32) *Edit`), so the first
// parenthesis belongs to the receiver and slicing there renders the member as
// `Deletion(e *Edit) Deletion(...)`. The parameter list is the one that opens
// immediately after the member's own name.
func CallableSignatureTail(name, signature string) (string, bool) {
	if name == "" {
		return "", false
	}
	for offset := 0; ; {
		index := strings.Index(signature[offset:], name)
		if index < 0 {
			break
		}
		index += offset
		offset = index + len(name)
		// The occurrence must be the whole identifier, not a substring of a
		// longer one, and it must be followed by a parameter list.
		if index > 0 && isIdentifierByte(signature[index-1]) {
			continue
		}
		rest := strings.TrimLeft(signature[offset:], " \t")
		if strings.HasPrefix(rest, "(") || strings.HasPrefix(rest, "<") {
			return rest, true
		}
	}
	if index := strings.Index(signature, "("); index >= 0 {
		return signature[index:], true
	}
	return "", false
}

func isIdentifierByte(b byte) bool {
	return b == '_' || (b >= '0' && b <= '9') || (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z')
}

// IsTypeLikeKind reports whether a symbol kind names a type — something whose
// members are its public surface. Query-side consumers need the same predicate
// the extractor uses, so the classification of "is this a container of members"
// cannot drift between what the graph builds and what a lookup reads out of it.
func IsTypeLikeKind(kind string) bool { return typeLikeKind(kind) }

// rawSupertype is an unresolved supertype reference parsed from a declaration.
type rawSupertype struct {
	Super      string
	Relation   string // "EXTENDS" or "IMPLEMENTS"
	Confidence float64
}

var (
	extendsClauseRe    = regexp.MustCompile(`(?is)\bextends\b(.*?)(?:\bimplements\b|$)`)
	implementsClauseRe = regexp.MustCompile(`(?is)\bimplements\b(.*)$`)
	pythonBasesRe      = regexp.MustCompile(`\(([^)]*)\)`)
	rustImplForRe      = regexp.MustCompile(`(?m)\bimpl\b(?:\s*<[^>]*>)?\s+([A-Za-z_][\w:]*)(?:<[^>]*>)?\s+for\s+([A-Za-z_]\w*)`)
	rustSupertraitRe   = regexp.MustCompile(`(?m)\btrait\s+([A-Za-z_]\w*)(?:<[^>]*>)?\s*:\s*([^{\n]+)`)
)

// supertypesFromSignature parses EXTENDS/IMPLEMENTS edges from a type symbol's
// declaration signature (the header the parser captured up to the body). This
// covers languages whose inheritance is stated in the class/interface header.
func supertypesFromSignature(language, signature string) []rawSupertype {
	switch language {
	case "Java", "Groovy", "TypeScript", "JavaScript", "PHP":
		return extendsImplementsEdges(signature)
	case "C#":
		return csharpBaseEdges(signature)
	case "Python":
		return pythonBaseEdges(signature)
	default:
		return nil
	}
}

func extendsImplementsEdges(signature string) []rawSupertype {
	signature = stripGenerics(signature)
	var edges []rawSupertype
	if m := extendsClauseRe.FindStringSubmatch(signature); m != nil {
		for _, name := range splitTypeList(m[1]) {
			edges = append(edges, rawSupertype{Super: name, Relation: "EXTENDS", Confidence: 0.9})
		}
	}
	if m := implementsClauseRe.FindStringSubmatch(signature); m != nil {
		for _, name := range splitTypeList(m[1]) {
			edges = append(edges, rawSupertype{Super: name, Relation: "IMPLEMENTS", Confidence: 0.9})
		}
	}
	return edges
}

// csharpBaseEdges parses the C# base list after ':'. C# does not syntactically
// separate the base class from interfaces, so it uses the conventional
// I<Upper> interface-naming heuristic to pick IMPLEMENTS vs EXTENDS, at lower
// confidence.
func csharpBaseEdges(signature string) []rawSupertype {
	signature = stripGenerics(signature)
	if idx := strings.Index(signature, " where "); idx >= 0 {
		signature = signature[:idx]
	}
	colon := strings.Index(signature, ":")
	if colon < 0 {
		return nil
	}
	var edges []rawSupertype
	for _, name := range splitTypeList(signature[colon+1:]) {
		relation := "EXTENDS"
		if len(name) >= 2 && name[0] == 'I' && name[1] >= 'A' && name[1] <= 'Z' {
			relation = "IMPLEMENTS"
		}
		edges = append(edges, rawSupertype{Super: name, Relation: relation, Confidence: 0.7})
	}
	return edges
}

func pythonBaseEdges(signature string) []rawSupertype {
	m := pythonBasesRe.FindStringSubmatch(signature)
	if m == nil {
		return nil
	}
	var edges []rawSupertype
	for _, part := range strings.Split(m[1], ",") {
		part = strings.TrimSpace(part)
		if part == "" || strings.Contains(part, "=") {
			continue // skip keyword args like metaclass=...
		}
		for _, name := range splitTypeList(part) {
			edges = append(edges, rawSupertype{Super: name, Relation: "EXTENDS", Confidence: 0.9})
		}
	}
	return edges
}

// rustSupertypeEdges scans Rust source for trait implementations
// (`impl Trait for Type` → Type IMPLEMENTS Trait) and supertraits
// (`trait T: Super` → T EXTENDS Super). Each edge names the anchor type so the
// caller can resolve it to a symbol. Rust inheritance is not in any single
// symbol signature, so it is scanned from content.
type rustSupertypeEdge struct {
	Anchor     string // the type/trait the relation originates from
	Super      string
	Relation   string
	Confidence float64
}

func rustSupertypeEdges(content string) []rustSupertypeEdge {
	var edges []rustSupertypeEdge
	for _, m := range rustImplForRe.FindAllStringSubmatch(content, -1) {
		trait := lastTypeSegment(m[1])
		anchor := m[2]
		if trait == "" || anchor == "" {
			continue
		}
		edges = append(edges, rustSupertypeEdge{Anchor: anchor, Super: trait, Relation: "IMPLEMENTS", Confidence: 0.9})
	}
	for _, m := range rustSupertraitRe.FindAllStringSubmatch(content, -1) {
		anchor := m[1]
		for _, name := range splitTypeList(m[2]) {
			// Skip lifetime/marker bounds that are not real supertraits.
			if name == "" || strings.HasPrefix(name, "'") {
				continue
			}
			edges = append(edges, rustSupertypeEdge{Anchor: anchor, Super: name, Relation: "EXTENDS", Confidence: 0.85})
		}
	}
	return edges
}

var (
	phpUseTraitRe   = regexp.MustCompile(`(?m)^[ \t]*use[ \t]+([A-Za-z_\\][\w\\]*(?:[ \t]*,[ \t]*[A-Za-z_\\][\w\\]*)*)[ \t]*[;{]`)
	rubyMixinRe     = regexp.MustCompile(`(?m)^[ \t]*(include|prepend|extend)[ \t]+([A-Z][\w:]*(?:[ \t]*,[ \t]*[A-Z][\w:]*)*)[ \t]*(?:#.*)?$`)
	csharpExtRecvRe = regexp.MustCompile(`\(\s*this\s+(?:(?:in|ref|out|scoped)\s+)*([A-Za-z_][\w.]*)`)
	kotlinExtRecvRe = regexp.MustCompile(`\b(?:fun|val|var)\s+(?:<[^>]*>\s*)?([A-Za-z_][\w.]*(?:<[^>]*>)?)\s*\.\s*[A-Za-z_]\w*`)
)

// mixinSupertypeEdges parses "this type acquires the members of that type"
// declarations that live in a type's BODY instead of its header. Header
// inheritance is covered by supertypesFromSignature; horizontal reuse is not,
// and it is how two languages state the member join:
//
//	PHP   `class Edit { use HasContent; }`  — trait composition
//	Ruby  `class Edit; include Ranged; end` — module mixin
//
// Both were invisible, so the members a class really answers to could not be
// reached from the class. The edge is INHERITS (member acquisition), not
// IMPLEMENTS: a trait/module supplies bodies, it is not a contract.
//
// body is the source of the type declaration, header included. It is scanned
// line-anchored so `function () use ($captured)` (a closure capture, which has
// a `(`/`$` on the line) and top-level namespace imports (outside any type
// body, so never passed here) cannot be mistaken for composition.
func mixinSupertypeEdges(language, body string) []rawSupertype {
	var edges []rawSupertype
	seen := map[string]bool{}
	add := func(name string) {
		name = lastTypeSegment(strings.TrimSpace(name))
		if name == "" || seen[name] {
			return
		}
		seen[name] = true
		edges = append(edges, rawSupertype{Super: name, Relation: "INHERITS", Confidence: 0.85})
	}
	switch language {
	case "PHP":
		for _, match := range phpUseTraitRe.FindAllStringSubmatch(body, -1) {
			if strings.ContainsAny(match[0], "($") {
				continue
			}
			for _, name := range strings.Split(match[1], ",") {
				add(name)
			}
		}
	case "Ruby":
		for _, match := range rubyMixinRe.FindAllStringSubmatch(body, -1) {
			for _, name := range strings.Split(match[2], ",") {
				add(name)
			}
		}
	}
	return edges
}

// extensionReceiverTypeName reports the type an extension callable attaches to,
// or "" when the signature declares no receiver. C# extension methods and
// Kotlin extension functions/properties are declared OUTSIDE the type they
// extend, so their container is the static class or the file — correct for
// "where is this declared", useless for "what can I do with an Edit?", which is
// the question the join exists to answer. Callers turn a non-empty result into
// a membership edge from the receiver type to the callable.
//
// Only the receiver is read, never a qualified prefix of the member name: the
// last dotted segment of `com.example.Edit.isEmpty` is the member, so the
// receiver is everything the regex captured before the final `.`.
func extensionReceiverTypeName(language, signature string) string {
	switch language {
	case "C#":
		if !strings.Contains(signature, "static") {
			return ""
		}
		match := csharpExtRecvRe.FindStringSubmatch(signature)
		if match == nil {
			return ""
		}
		return lastTypeSegment(match[1])
	case "Kotlin":
		match := kotlinExtRecvRe.FindStringSubmatch(signature)
		if match == nil {
			return ""
		}
		return lastTypeSegment(stripGenerics(match[1]))
	}
	return ""
}

// testSubjectName derives the name of the unit a test symbol covers from the
// test's name, following common conventions: TestFoo/testFoo -> Foo,
// test_foo -> foo, FooTest/FooTests/FooSpec -> Foo. Returns "" when the name is
// not a recognizable test name.
func testSubjectName(name string) string {
	upper := func(b byte) bool { return b >= 'A' && b <= 'Z' }
	switch {
	case strings.HasPrefix(name, "Test") && len(name) > 4 && upper(name[4]):
		return name[4:]
	case strings.HasPrefix(name, "test_") && len(name) > 5:
		return name[5:]
	case strings.HasPrefix(name, "test") && len(name) > 4 && upper(name[4]):
		return name[4:]
	case strings.HasSuffix(name, "Tests") && len(name) > 5:
		return name[:len(name)-5]
	case strings.HasSuffix(name, "Test") && len(name) > 4:
		return name[:len(name)-4]
	case strings.HasSuffix(name, "Spec") && len(name) > 4:
		return name[:len(name)-4]
	}
	return ""
}

// isTestName reports whether a symbol name is a test name.
func isTestName(name string) bool {
	return testSubjectName(name) != ""
}

var hclRefRe = regexp.MustCompile(`[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_-]*)+`)

// hclReferences returns distinct dotted reference tokens (e.g. aws_vpc.main.id,
// module.network.id) found in an HCL block body.
func hclReferences(block string) []string {
	var out []string
	seen := map[string]bool{}
	for _, m := range hclRefRe.FindAllString(block, -1) {
		if !seen[m] {
			seen[m] = true
			out = append(out, m)
		}
	}
	return out
}

// channelEvent is a pub/sub or event-emitter call to a named channel.
type channelEvent struct {
	Relation string // "EMITS" or "LISTENS_ON"
	Name     string
}

var (
	// The optional `$` admits Vue's instance and event-bus API (`this.$emit`,
	// `EventBus.$on`), which mixins and store modules use from plain .js files.
	emitCallRe   = regexp.MustCompile(`(?i)\.\s*\$?(?:emit|publish|dispatch|broadcast)\s*\(\s*["']([^"']+)["']`)
	listenCallRe = regexp.MustCompile(`(?i)\.\s*\$?(?:on|once|subscribe|addeventlistener|addlistener)\s*\(\s*["']([^"']+)["']`)
)

// channelEvents extracts emit/listen calls naming a channel from a code block.
// These are weak, naming-pattern detections (EventEmitter/Socket.IO/pub-sub),
// so callers emit them at low confidence with a warning code. Emitter and
// listener of the same name share a channel endpoint for matching.
func channelEvents(content string) []channelEvent {
	var out []channelEvent
	seen := map[string]bool{}
	add := func(relation, name string) {
		key := relation + " " + name
		if name == "" || seen[key] {
			return
		}
		seen[key] = true
		out = append(out, channelEvent{Relation: relation, Name: name})
	}
	for _, m := range emitCallRe.FindAllStringSubmatch(content, -1) {
		add("EMITS", m[1])
	}
	for _, m := range listenCallRe.FindAllStringSubmatch(content, -1) {
		add("LISTENS_ON", m[1])
	}
	return out
}

type serviceBoundary struct {
	Relation     string
	Kind         string
	Name         string
	Confidence   float64
	Reason       string
	EvidenceKind string
	WarningCodes []string
}

var (
	graphqlOperationRe          = regexp.MustCompile(`(?is)\b(query|mutation|subscription)\s+([A-Za-z_][A-Za-z0-9_]*)`)
	graphqlOperationSelectionRe = regexp.MustCompile(`(?is)\b(query|mutation|subscription)\b\s*(?:[A-Za-z_][A-Za-z0-9_]*)?\s*(?:\((?:[^{}]|\{[^{}]*\})*\))?\s*(?:@[A-Za-z_][A-Za-z0-9_]*(?:\([^{}]*\))?\s*)*\{`)
	graphqlFragmentRe           = regexp.MustCompile(`(?is)\bfragment\s+([A-Za-z_][A-Za-z0-9_]*)\s+on\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:@[A-Za-z_][A-Za-z0-9_]*(?:\([^{}]*\))?\s*)*\{`)
	trpcProcedureRe             = regexp.MustCompile(`(?m)([A-Za-z_$][\w$]*)\s*:\s*(?:publicProcedure|protectedProcedure|procedure)\s*\.\s*(query|mutation|subscription)\s*\(`)
)

// serviceBoundaryScanLanguage reports whether a language's symbol bodies should
// be scanned with the loose GraphQL operation patterns. It reads the capability
// table directly rather than repeating the language list: a second copy of
// "who supports HANDLES_GRAPHQL" is the very drift this change set exists to
// remove, and it would let the scan emit an edge the capability report says the
// language cannot produce.
func serviceBoundaryScanLanguage(language string) bool {
	return languageSupportsRelation(language, "HANDLES_GRAPHQL")
}

// hostLanguageLiterals returns the string and template-literal contents of a
// symbol body. A GraphQL document is always embedded as a literal — a tagged
// template (gql`…`), a plain quoted string passed to a client, or a Python
// triple-quoted string — never as bare host-language code.
//
// Scanning bodies wholesale is what made the operation patterns match prose:
// `query the columns` in a docstring, `query string` in a comment, and — for
// the selection-set pattern, which looks for `<keyword> <name>? (…)? {` — an
// ordinary method named `query() { … }`. Confining the scan to literals removes
// the bare-code case structurally, and requiring a selection set inside the
// literal removes the prose.
//
// It does NOT remove comments: this walks raw source, so a quoted string inside
// a comment is still a literal to it, and a commented-out operation complete
// with a selection set would still be reported. Stripping comments first was
// rejected as the cure being worse — a `//` inside a URL in a string would
// truncate the literal that carries the operation.
//
// Whole literals are returned rather than spans because the callers match
// against the document, and a returned literal is the unit that either is or is
// not a GraphQL operation.
func hostLanguageLiterals(block string) []hostLanguageLiteral {
	var out []hostLanguageLiteral
	runes := []rune(block)
	for index := 0; index < len(runes); index++ {
		quote := runes[index]
		if quote != '`' && quote != '"' && quote != '\'' {
			continue
		}
		// Python triple quotes: take the whole docstring as one literal so an
		// embedded operation is not cut at an interior newline.
		if quote != '`' && index+2 < len(runes) && runes[index+1] == quote && runes[index+2] == quote {
			if end := indexRunes(runes, index+3, string([]rune{quote, quote, quote})); end >= 0 {
				out = append(out, hostLanguageLiteral{Text: string(runes[index+3 : end])})
				index = end + 2
				continue
			}
		}
		end := -1
		for scan := index + 1; scan < len(runes); scan++ {
			if runes[scan] == '\\' {
				scan++
				continue
			}
			if runes[scan] == quote {
				end = scan
				break
			}
			// A single- or double-quoted literal cannot span a line; a template
			// literal can.
			if quote != '`' && runes[scan] == '\n' {
				break
			}
		}
		if end < 0 {
			continue
		}
		out = append(out, hostLanguageLiteral{Text: string(runes[index+1 : end]), Tag: templateLiteralTag(runes, index)})
		index = end
	}
	return out
}

// hostLanguageLiteral is a string or template literal lifted out of a symbol
// body, with the template's tag when it has one. The tag is what distinguishes
// a GraphQL shorthand operation from an object literal that happens to be in a
// string: `gql`+"`"+`{ viewer { id } }`+"`"+` is an operation, "{ foo: 1 }" is not.
type hostLanguageLiteral struct {
	Text string
	Tag  string
}

// templateLiteralTag returns the identifier immediately preceding a backtick,
// which is the tag of a tagged template. Only the final identifier segment is
// read, so a dotted tag such as `graphql.experimental` reports `experimental`
// and is therefore NOT treated as a GraphQL document — see graphqlDocumentTag.
func templateLiteralTag(runes []rune, backtick int) string {
	if backtick <= 0 || runes[backtick] != '`' {
		return ""
	}
	// A tag may be separated from its template by whitespace or a newline;
	// both are still tagged templates.
	stop := backtick
	for stop > 0 && (runes[stop-1] == ' ' || runes[stop-1] == '\t' || runes[stop-1] == '\n' || runes[stop-1] == '\r') {
		stop--
	}
	end := stop
	// The ASCII check comes first: isJSIdentifierPart takes a byte, so a
	// non-ASCII rune would be truncated before it is rejected.
	for end > 0 && runes[end-1] < 128 && isJSIdentifierPart(byte(runes[end-1])) {
		end--
	}
	return string(runes[end:stop])
}

func indexRunes(runes []rune, from int, want string) int {
	target := []rune(want)
	for index := from; index+len(target) <= len(runes); index++ {
		match := true
		for offset, char := range target {
			if runes[index+offset] != char {
				match = false
				break
			}
		}
		if match {
			return index
		}
	}
	return -1
}

// graphqlDocumentTag reports whether a template tag marks its contents as a
// GraphQL document.
func graphqlDocumentTag(tag string) bool {
	switch strings.ToLower(tag) {
	case "gql", "graphql":
		return true
	default:
		return false
	}
}

// graphqlShorthandRootFields reads the root fields of a shorthand operation —
// a document that is nothing but a selection set. It returns nothing when the
// literal names an operation, because that shape is handled by the keyword
// scan and would otherwise be reported twice.
func graphqlShorthandRootFields(text string) []string {
	trimmed := strings.TrimSpace(text)
	if !strings.HasPrefix(trimmed, "{") {
		return nil
	}
	close := matchingBraceOffset(trimmed, 0)
	if close < 0 {
		return nil
	}
	// "Nothing but a selection set" has to mean it: content after the closing
	// brace makes this something else, and treating it as shorthand anyway
	// would reintroduce the false positives the literal rule just removed.
	if strings.TrimSpace(trimmed[close+1:]) != "" {
		return nil
	}
	return graphqlRootSelectionFields(trimmed[1:close])
}

// GraphQL comments, block strings and quoted argument values can contain
// complete examples of operations. Mask them together so a # inside a string
// cannot hide the rest of the request.
var goGraphQLNonCode = regexp.MustCompile(`(?s)#[^\r\n]*|"""(?:\\"""|.)*?"""|"(?:\\.|[^"\\])*"`)

// goGraphQLDocuments accepts literal first arguments to graphql.NewRequest
// and explicitly marked documents. Go tokenization skips comments and keeps
// a constructor written inside a fixture string from looking like a call.
func goGraphQLDocuments(block string) []hostLanguageLiteral {
	if !strings.Contains(block, "NewRequest") && !strings.Contains(block, "#graphql") {
		return nil
	}
	var lex scanner.Scanner
	file := token.NewFileSet().AddFile("", -1, len(block))
	lex.Init(file, []byte(block), func(token.Position, string) {}, 0)
	var docs []hostLanguageLiteral
	var prev [5]string
	_, kind, value := lex.Scan()
	for kind != token.EOF {
		_, next, nextValue := lex.Scan()
		if kind == token.STRING && prev[4] != "+" && next != token.ADD && next != token.LBRACK {
			// Reject a longer selector (client.graphql.NewRequest) and
			// require the literal to be the entire argument.
			direct := prev[0] != "." && prev[1] == "graphql" && prev[2] == "." &&
				prev[3] == "NewRequest" && prev[4] == "(" && (next == token.RPAREN || next == token.COMMA)
			text, err := strconv.Unquote(value)
			first, _, _ := strings.Cut(text, "\n")
			if err == nil && (direct || strings.TrimSpace(first) == "#graphql") {
				text = goGraphQLNonCode.ReplaceAllString(text, " ")
				docs = append(docs, hostLanguageLiteral{Text: text, Tag: "graphql"})
			}
		}
		if kind != token.IDENT {
			value = kind.String()
		}
		prev = [5]string{prev[1], prev[2], prev[3], prev[4], value}
		kind, value = next, nextValue
	}
	return docs
}

func serviceBoundaries(symbol SymbolRecord, block string) []serviceBoundary {
	var out []serviceBoundary
	seen := map[string]bool{}
	add := func(boundary serviceBoundary) {
		key := boundary.Relation + "\x00" + boundary.Kind + "\x00" + boundary.Name
		if boundary.Name == "" || seen[key] {
			return
		}
		seen[key] = true
		out = append(out, boundary)
	}
	if symbol.Language == "Protocol Buffers" && symbol.Kind == "rpc" {
		add(serviceBoundary{
			Relation:     "HANDLES_GRPC",
			Kind:         "grpc",
			Name:         strings.ReplaceAll(symbol.QualifiedName, ".", "/"),
			Confidence:   0.95,
			Reason:       "protobuf rpc declaration defines a gRPC method",
			EvidenceKind: "grpc_rpc",
		})
	}
	if symbol.Kind == "graphql_resolver" {
		fields := strings.Fields(symbol.Signature)
		if len(fields) >= 4 && fields[0] == "GraphQL" && fields[1] == "resolver" {
			root := strings.ToLower(fields[2])
			if graphqlOperationRoot(root) {
				add(serviceBoundary{
					Relation:     "HANDLES_GRAPHQL",
					Kind:         "graphql",
					Name:         root + " " + fields[3],
					Confidence:   0.85,
					Reason:       "GraphQL resolver root field detected in resolver map",
					EvidenceKind: "graphql_resolver",
				})
			}
		}
	}
	if symbol.Kind == "graphql_schema_field" {
		fields := strings.Fields(symbol.Signature)
		if len(fields) >= 4 && fields[0] == "GraphQL" && fields[1] == "schema" {
			root := strings.ToLower(fields[2])
			if graphqlOperationRoot(root) {
				add(serviceBoundary{
					Relation:     "HANDLES_GRAPHQL",
					Kind:         "graphql",
					Name:         root + " " + fields[3],
					Confidence:   0.9,
					Reason:       "GraphQL schema root field detected in schema document",
					EvidenceKind: "graphql_schema_field",
				})
			}
		}
	}
	// The body-text scans below match prose as readily as code: the operation
	// pattern is `(query|mutation|subscription) <identifier>`, case-insensitive,
	// so a Go doc comment saying "query the cache" or a Java method named
	// `queryString` reads as a GraphQL operation. Restricting them to the
	// languages that declare HANDLES_GRAPHQL — which is also what
	// `capabilities --json` promises — removed 1,245 such edges from cli-cli and
	// 1,057 from spring-framework, targeting names like "query the".
	//
	// The symbol-kind branches above stay ungated: `graphql_resolver` and
	// `graphql_schema_field` are produced only by the GraphQL/JS extractors, so
	// they carry their own evidence of being GraphQL.
	if serviceBoundaryScanLanguage(symbol.Language) {
		// In a GraphQL file the whole body IS the document, so there is no
		// literal to look inside — requiring one silently dropped every
		// operation in a standalone .graphql/.gql document. Host languages
		// still need the literal, because that is where their prose and code
		// false positives come from.
		var scanned []hostLanguageLiteral
		switch symbol.Language {
		case "GraphQL":
			scanned = []hostLanguageLiteral{{Text: block, Tag: "gql"}}
		case "Go":
			scanned = goGraphQLDocuments(block)
		default:
			scanned = hostLanguageLiterals(block)
		}
		for _, literal := range scanned {
			// GraphQL query shorthand omits both the keyword and the name:
			// `{ viewer { id } }` is a query. Only a gql/graphql-tagged
			// template is read that way, because a bare braced string is far
			// more often an object or JSON blob than an operation.
			if graphqlDocumentTag(literal.Tag) {
				for _, field := range graphqlShorthandRootFields(literal.Text) {
					add(serviceBoundary{
						Relation:     "HANDLES_GRAPHQL",
						Kind:         "graphql",
						Name:         "query " + field,
						Confidence:   0.78,
						Reason:       "GraphQL shorthand operation root field detected in tagged literal",
						EvidenceKind: "graphql_operation_field",
					})
				}
			}
			for _, loc := range graphqlOperationRe.FindAllStringSubmatchIndex(literal.Text, -1) {
				if len(loc) < 6 {
					continue
				}
				// The selection set must follow THIS match, not merely exist
				// somewhere in the literal. Checking the whole literal meant one
				// real operation vouched for every other keyword in it, so a
				// docstring holding both `query ListUsers { users { id } }` and
				// the words "query the cache" emitted all three.
				rest := literal.Text[loc[0]:]
				if at := graphqlOperationSelectionRe.FindStringIndex(rest); at == nil || at[0] != 0 {
					continue
				}
				add(serviceBoundary{
					Relation:     "HANDLES_GRAPHQL",
					Kind:         "graphql",
					Name:         strings.ToLower(literal.Text[loc[2]:loc[3]]) + " " + literal.Text[loc[4]:loc[5]],
					Confidence:   0.75,
					Reason:       "GraphQL operation literal detected in symbol body",
					EvidenceKind: "graphql_operation",
				})
			}
			for _, op := range graphqlOperationRootFieldSelections(literal.Text) {
				add(serviceBoundary{
					Relation:     "HANDLES_GRAPHQL",
					Kind:         "graphql",
					Name:         op.Root + " " + op.Field,
					Confidence:   0.78,
					Reason:       "GraphQL operation root field detected in operation literal",
					EvidenceKind: "graphql_operation_field",
				})
			}
		}
	}
	for _, match := range trpcProcedureRe.FindAllStringSubmatch(block, -1) {
		add(serviceBoundary{
			Relation:     "HANDLES_TRPC",
			Kind:         "trpc",
			Name:         match[2] + " " + match[1],
			Confidence:   0.8,
			Reason:       "tRPC procedure declaration detected in symbol body",
			EvidenceKind: "trpc_procedure",
		})
	}
	return out
}

type graphqlOperationSelection struct {
	Root  string
	Field string
}

type graphqlFragmentSelection struct {
	Root   string
	Fields []string
}

func graphqlOperationRootFieldSelections(block string) []graphqlOperationSelection {
	seen := map[string]bool{}
	var out []graphqlOperationSelection
	fragments := graphqlFragmentSelections(block)
	for _, loc := range graphqlOperationSelectionRe.FindAllStringSubmatchIndex(block, -1) {
		if len(loc) < 4 {
			continue
		}
		root := strings.ToLower(block[loc[2]:loc[3]])
		open := strings.LastIndex(block[loc[0]:loc[1]], "{")
		if open < 0 {
			continue
		}
		open += loc[0]
		close := matchingBraceOffset(block, open)
		if close < 0 {
			continue
		}
		body := block[open+1 : close]
		fields := graphqlRootSelectionFields(body)
		for _, spread := range graphqlRootFragmentSpreads(body) {
			fragment := fragments[spread]
			if fragment.Root == root {
				fields = append(fields, fragment.Fields...)
			}
		}
		for _, field := range fields {
			key := root + "\x00" + field
			if seen[key] {
				continue
			}
			seen[key] = true
			out = append(out, graphqlOperationSelection{Root: root, Field: field})
		}
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Root == out[j].Root {
			return out[i].Field < out[j].Field
		}
		return out[i].Root < out[j].Root
	})
	return out
}

func graphqlFragmentSelections(block string) map[string]graphqlFragmentSelection {
	out := map[string]graphqlFragmentSelection{}
	for _, loc := range graphqlFragmentRe.FindAllStringSubmatchIndex(block, -1) {
		if len(loc) < 6 {
			continue
		}
		name := block[loc[2]:loc[3]]
		root := graphqlOperationRootForType(block[loc[4]:loc[5]])
		if root == "" {
			continue
		}
		open := strings.LastIndex(block[loc[0]:loc[1]], "{")
		if open < 0 {
			continue
		}
		open += loc[0]
		close := matchingBraceOffset(block, open)
		if close < 0 {
			continue
		}
		fields := graphqlRootSelectionFields(block[open+1 : close])
		if len(fields) > 0 {
			out[name] = graphqlFragmentSelection{Root: root, Fields: fields}
		}
	}
	return out
}

func graphqlOperationRootForType(typeName string) string {
	switch strings.ToLower(strings.TrimSpace(typeName)) {
	case "query":
		return "query"
	case "mutation":
		return "mutation"
	case "subscription":
		return "subscription"
	default:
		return ""
	}
}

func graphqlRootFragmentSpreads(body string) []string {
	seen := map[string]bool{}
	var spreads []string
	depth := 0
	inString := byte(0)
	escaped := false
	for i := 0; i < len(body); i++ {
		ch := body[i]
		if inString != 0 {
			if escaped {
				escaped = false
				continue
			}
			if ch == '\\' {
				escaped = true
				continue
			}
			if ch == inString {
				inString = 0
			}
			continue
		}
		switch ch {
		case '\'', '"':
			inString = ch
			continue
		case '#':
			for i < len(body) && body[i] != '\n' {
				i++
			}
			continue
		case '{', '(', '[':
			depth++
			continue
		case '}', ')', ']':
			if depth > 0 {
				depth--
			}
			continue
		}
		if depth != 0 || i+3 >= len(body) || body[i:i+3] != "..." {
			continue
		}
		cursor := skipSpace(body, i+3)
		if cursor >= len(body) || !isJSIdentifierStart(body[cursor]) {
			continue
		}
		start := cursor
		cursor++
		for cursor < len(body) && isJSIdentifierPart(body[cursor]) {
			cursor++
		}
		name := body[start:cursor]
		if name == "on" || seen[name] {
			continue
		}
		seen[name] = true
		spreads = append(spreads, name)
	}
	sort.Strings(spreads)
	return spreads
}

func graphqlRootSelectionFields(body string) []string {
	seen := map[string]bool{}
	var fields []string
	depth := 0
	inString := byte(0)
	escaped := false
	for i := 0; i < len(body); i++ {
		ch := body[i]
		if inString != 0 {
			if escaped {
				escaped = false
				continue
			}
			if ch == '\\' {
				escaped = true
				continue
			}
			if ch == inString {
				inString = 0
			}
			continue
		}
		switch ch {
		case '\'', '"':
			inString = ch
			continue
		case '#':
			for i < len(body) && body[i] != '\n' {
				i++
			}
			continue
		case '{', '(', '[':
			depth++
			continue
		case '}', ')', ']':
			if depth > 0 {
				depth--
			}
			continue
		}
		if depth != 0 || !isJSIdentifierStart(ch) {
			continue
		}
		// A GraphQL Name is /[_A-Za-z][_0-9A-Za-z]*/ — it never starts with
		// `$`, and it is never introduced by a host-language escape. Both
		// shapes reach here only from template interpolation:
		// `${fragments.join("\n  ")}` reads as fields named `$` and `n`.
		if ch == '$' || (i > 0 && body[i-1] == '\\') {
			for i+1 < len(body) && isJSIdentifierPart(body[i+1]) {
				i++
			}
			continue
		}
		nameStart := i
		if nameStart >= 3 && body[nameStart-3:nameStart] == "..." {
			// A fragment spread is not a field; graphqlRootFragmentSpreads
			// resolves it separately. Skip the WHOLE spread name: `continue`
			// alone left the loop to resume at its SECOND byte, so
			// `...ViewerFields` emitted a field named `iewerFields` — a symbol
			// naming nothing that exists in the document, which is the worst
			// failure this extractor can produce. The final i-- keeps the
			// loop's own increment landing ON the byte after the name rather
			// than past it, so a `#` comment or a bracket that immediately
			// follows a spread is still seen by the scanner.
			i++
			for i < len(body) && isJSIdentifierPart(body[i]) {
				i++
			}
			i--
			continue
		}
		i++
		for i < len(body) && isJSIdentifierPart(body[i]) {
			i++
		}
		name := body[nameStart:i]
		cursor := skipSpace(body, i)
		if cursor < len(body) && body[cursor] == ':' {
			cursor = skipSpace(body, cursor+1)
			if cursor >= len(body) || !isJSIdentifierStart(body[cursor]) {
				continue
			}
			fieldStart := cursor
			cursor++
			for cursor < len(body) && isJSIdentifierPart(body[cursor]) {
				cursor++
			}
			name = body[fieldStart:cursor]
			i = cursor - 1
		} else {
			// Step back so the loop's increment lands on the character after
			// the name. Without this the following byte is skipped, and when
			// that byte is the `(` of an argument list the depth counter never
			// rises: `updateUser(id: $id)` was then read at depth 0, where
			// `id: $id` looks like an alias and yielded a field named `$id`.
			// The alias branch above already compensates, which is why only
			// argument-carrying fields were affected.
			i--
		}
		switch name {
		case "fragment", "on":
			continue
		}
		if seen[name] {
			continue
		}
		seen[name] = true
		fields = append(fields, name)
	}
	sort.Strings(fields)
	return fields
}

func graphqlOperationRoot(root string) bool {
	switch strings.ToLower(root) {
	case "query", "mutation", "subscription":
		return true
	default:
		return false
	}
}

var (
	awaitCallRe              = regexp.MustCompile(`\bawait\s+([A-Za-z_$][\w$]*)\s*\(`)
	goRoutineCallRe          = regexp.MustCompile(`(?m)\bgo\s+([A-Za-z_]\w*)\s*\(`)
	spawnCallRe              = regexp.MustCompile(`\b(?:Promise\.all|Promise\.race|asyncio\.gather|tokio::spawn|Task\.Run)\s*\([^)]*?([A-Za-z_]\w*)\s*\(`)
	returnCallRe             = regexp.MustCompile(`(?m)\breturn\s+(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	ternaryReturnCallRe      = regexp.MustCompile(`(?m)\breturn\s+[^?\n]+?\?\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\([^:\n]*\)\s*:\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	pythonIfReturnRe         = regexp.MustCompile(`(?m)\breturn\s+(?:await\s+)?([A-Za-z_$][\w$]*)\s*\([^\n]*?\)\s+if\s+[^\n]+?\s+else\s+(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	jsFallbackReturnRe       = regexp.MustCompile(`(?m)\breturn\s+(?:await\s+)?([A-Za-z_$][\w$]*)\s*\([^\n]*?\)\s*(?:\|\||\?\?)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	pythonOrReturnRe         = regexp.MustCompile(`(?m)\breturn\s+(?:await\s+)?([A-Za-z_$][\w$]*)\s*\([^\n]*?\)\s+or\s+(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	ternaryAssignCallRe      = regexp.MustCompile(`(?m)\b(?:const|let|var)?\s*\$?([A-Za-z_$][\w$]*)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*[^?\n]+?\?\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\([^:\n]*\)\s*:\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	pythonIfAssignRe         = regexp.MustCompile(`(?m)\b\$?([A-Za-z_$][\w$]*)\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\([^\n]*?\)\s+if\s+[^\n]+?\s+else\s+(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	jsFallbackAssignRe       = regexp.MustCompile(`(?m)\b(?:const|let|var)?\s*\$?([A-Za-z_$][\w$]*)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\([^\n]*?\)\s*(?:\|\||\?\?)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	pythonOrAssignRe         = regexp.MustCompile(`(?m)\b\$?([A-Za-z_$][\w$]*)\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\([^\n]*?\)\s+or\s+(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	assignCallRe             = regexp.MustCompile(`(?m)\b(?:const|let|var)?\s*\$?([A-Za-z_$][\w$]*)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	destructuredAssignCallRe = regexp.MustCompile(`(?m)\b(?:const|let|var)?\s*(?:\[\s*([^\]\n]+)\s*\]|\(?\s*([A-Za-z_$][\w$]*(?:\s*,\s*[A-Za-z_$][\w$]*)+)\s*\)?)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	returnVarRe              = regexp.MustCompile(`(?m)\breturn\s+\$?([A-Za-z_$][\w$]*)\b`)
	returnPropertyRe         = regexp.MustCompile(`(?m)\breturn\s+\$?([A-Za-z_$][\w$]*)\s*\.\s*([A-Za-z_$][\w$]*)\b`)
	aliasAssignRe            = regexp.MustCompile(`(?m)\b(?:(?:const|let|var)\s+)?\$?([A-Za-z_$][\w$]*)[ \t]*(?:\:[^=\n]+)?[ \t]*(?::=|=)[ \t]*\$?([A-Za-z_$][\w$]*)[ \t]*(?:$|[;\r\n])`)
	destructuredParamAliasRe = regexp.MustCompile(`(?m)\b(?:const|let|var)\s*\{([^{}\n]+)\}\s*(?:\:\s*[^=\n]+)?\s*=\s*\$?([A-Za-z_$][\w$]*)\b`)
	localObjectVarRe         = regexp.MustCompile(`(?m)\b(?:const|let|var)?\s*\$?([A-Za-z_$][\w$]*)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*(?:\{\s*\}|new\s+[A-Za-z_$][\w$]*\s*\(\s*\))`)
	objectLiteralVarRe       = regexp.MustCompile(`(?s)\b(?:const|let|var)?\s*\$?([A-Za-z_$][\w$]*)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*\{([^{}]*)\}`)
	objectFieldAssignRe      = regexp.MustCompile(`(?m)\b\$?([A-Za-z_$][\w$]*)\s*\.\s*([A-Za-z_$][\w$]*)\s*=\s*\$?([A-Za-z_$][\w$]*)\b`)
	localCollectionVarRe     = regexp.MustCompile(`(?m)\b(?:const|let|var)?\s*\$?([A-Za-z_$][\w$]*)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*(?:\[\s*\]|new\s+(?:Array|Set|Map)\s*\(\s*\))`)
	collectionLiteralVarRe   = regexp.MustCompile(`(?s)\b(?:const|let|var)?\s*\$?([A-Za-z_$][\w$]*)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*\[([^\[\]]*)\]`)
	collectionAddRe          = regexp.MustCompile(`(?m)\b\$?([A-Za-z_$][\w$]*)\s*\.\s*(?:push|append|add)\s*\(\s*\$?([A-Za-z_$][\w$]*)\s*\)`)
	collectionSetRe          = regexp.MustCompile(`(?m)\b\$?([A-Za-z_$][\w$]*)\s*\.\s*set\s*\(\s*[^,\n()]+\s*,\s*\$?([A-Za-z_$][\w$]*)\s*\)`)
	collectionCallbackRe     = regexp.MustCompile(`\b\$?([A-Za-z_$][\w$]*)\s*\.\s*(?:map|forEach|filter|flatMap|some|every|find)\s*\(`)
	arrowCallbackParamRe     = regexp.MustCompile(`(?s)^\s*\(?\s*\$?([A-Za-z_$][\w$]*)(?:\s*,[^)]*)?\)?\s*=>`)
	functionCallbackParamRe  = regexp.MustCompile(`(?s)^\s*(?:async\s+)?function(?:\s+[A-Za-z_$][\w$]*)?\s*\(\s*\$?([A-Za-z_$][\w$]*)`)
	simpleIdentifierRe       = regexp.MustCompile(`^\$?[A-Za-z_$][\w$]*$`)
)

func asyncCallNames(body symbolBody) []string {
	stripped := body.stripped
	seen := map[string]struct{}{}
	addMatches := func(re *regexp.Regexp) {
		for _, match := range re.FindAllStringSubmatch(stripped, -1) {
			if len(match) > 1 && match[1] != "" {
				seen[strings.TrimPrefix(match[1], "$")] = struct{}{}
			}
		}
	}
	addMatches(awaitCallRe)
	addMatches(goRoutineCallRe)
	addMatches(spawnCallRe)
	return sortedStringSet(seen)
}

func returnFlowCallNames(body symbolBody) []string {
	stripped := body.stripped
	seen := map[string]struct{}{}
	for _, match := range body.relationMatchIndices(returnCallRe) {
		if len(match) < 4 || match[2] < 0 || match[3] < 0 {
			continue
		}
		if isPythonConditionalReturnLine(stripped, match[0]) || isFallbackReturnLine(stripped, match[0]) {
			continue
		}
		name := stripped[match[2]:match[3]]
		if name != "" {
			seen[strings.TrimPrefix(name, "$")] = struct{}{}
		}
	}
	return sortedStringSet(seen)
}

func isPythonConditionalReturnLine(block string, pos int) bool {
	line := returnLineAt(block, pos)
	return strings.Contains(line, " if ") && strings.Contains(line, " else ")
}

func isFallbackReturnLine(block string, pos int) bool {
	line := returnLineAt(block, pos)
	return strings.Contains(line, " || ") || strings.Contains(line, " ?? ") || strings.Contains(line, " or ")
}

func returnLineAt(block string, pos int) string {
	if pos < 0 || pos >= len(block) {
		return ""
	}
	start := strings.LastIndex(block[:pos], "\n") + 1
	end := strings.Index(block[pos:], "\n")
	if end < 0 {
		end = len(block)
	} else {
		end += pos
	}
	return block[start:end]
}

func isExpressionAssignmentLine(block string, pos int) bool {
	line := returnLineAt(block, pos)
	return strings.Contains(line, " || ") ||
		strings.Contains(line, " ?? ") ||
		strings.Contains(line, " or ") ||
		strings.Contains(line, "?") ||
		(strings.Contains(line, " if ") && strings.Contains(line, " else "))
}

type returnFlowCall struct {
	Name         string
	Reason       string
	EvidenceKind string
	Detail       string
	Direction    string
}

func returnFlowCalls(body symbolBody, params map[string]bool, syntax flowSyntax) []returnFlowCall {
	stripped := body.stripped
	flows := map[string]returnFlowCall{}
	for _, name := range returnFlowCallNames(body) {
		flows[name+"\x00return_flow"] = returnFlowCall{
			Name:         name,
			Reason:       "callee return value flows into caller return value",
			EvidenceKind: "return_flow",
			Detail:       name,
			Direction:    "callee_to_caller",
		}
	}
	for _, flow := range ternaryReturnFlows(body, syntax) {
		flows[flow.Name+"\x00"+flow.EvidenceKind] = flow
	}
	for _, flow := range fallbackReturnFlows(body, syntax) {
		flows[flow.Name+"\x00"+flow.EvidenceKind] = flow
	}
	for _, flow := range expressionAssignedReturnFlows(body, syntax) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	assigned := map[string]string{}
	for _, match := range body.relationMatchIndices(assignCallRe) {
		if len(match) != 6 {
			continue
		}
		if isExpressionAssignmentLine(stripped, match[0]) {
			continue
		}
		varName := strings.TrimPrefix(stripped[match[2]:match[3]], "$")
		callee := strings.TrimPrefix(stripped[match[4]:match[5]], "$")
		if varName != "" && callee != "" {
			assigned[varName] = callee
		}
	}
	for _, match := range body.relationMatchIndices(returnVarRe) {
		if len(match) != 4 {
			continue
		}
		if followsReturnedVariable(stripped, match[1]) {
			continue
		}
		varName := strings.TrimPrefix(stripped[match[2]:match[3]], "$")
		name := assigned[varName]
		if name == "" {
			continue
		}
		flows[name+"\x00assigned_return_flow"] = returnFlowCall{
			Name:         name,
			Reason:       "callee return value assigned to local and returned by caller",
			EvidenceKind: "assigned_return_flow",
			Detail:       name + " -> " + varName,
			Direction:    "callee_to_caller",
		}
	}
	for _, match := range body.relationMatchIndices(returnPropertyRe) {
		if len(match) != 6 {
			continue
		}
		if followsReturnedVariable(stripped, match[1]) {
			continue
		}
		varName := strings.TrimPrefix(stripped[match[2]:match[3]], "$")
		property := strings.TrimPrefix(stripped[match[4]:match[5]], "$")
		name := assigned[varName]
		if name == "" || property == "" {
			continue
		}
		flows[name+"\x00assigned_property_return_flow"] = returnFlowCall{
			Name:         name,
			Reason:       "callee return value assigned to local and returned through property by caller",
			EvidenceKind: "assigned_property_return_flow",
			Detail:       name + " -> " + varName + "." + property,
			Direction:    "callee_to_caller",
		}
	}
	for _, flow := range branchAssignedReturnFlows(body) {
		flows[flow.Name+"\x00assigned_return_flow"] = flow
	}
	for _, flow := range argumentForwardingFlows(body, params) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	for _, flow := range parameterPropertyForwardingFlows(body, params) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	for _, flow := range parameterPropertyAliasForwardingFlows(body, params) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	// One alias map, read by the five scanners below. Each derived its own from
	// the same stripped body and the same parameters, so a body was scanned for
	// alias assignments five times. Behind the same guard those scanners apply,
	// so a symbol with no parameters still costs no scan at all.
	var aliases map[string]string
	if len(params) > 0 {
		aliases = parameterAliasMap(body, params)
	}
	for _, flow := range aliasForwardingFlows(body, params, aliases) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	for _, flow := range destructuredAliasForwardingFlows(body, params) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	for _, flow := range objectFieldForwardingFlows(body, params, aliases) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	for _, flow := range collectionElementForwardingFlows(body, params, aliases) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	for _, flow := range callbackElementForwardingFlows(body, params, aliases) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	for _, flow := range directLiteralForwardingFlows(body, params, aliases) {
		flows[flow.Name+"\x00"+flow.EvidenceKind+"\x00"+flow.Detail] = flow
	}
	out := make([]returnFlowCall, 0, len(flows))
	for _, flow := range flows {
		out = append(out, flow)
	}
	// The comparator must be a total order over every field: `flows` is keyed by
	// name+kind+detail, so several entries can share a name and evidence kind and
	// differ only in detail (`a -> f()` vs `b -> f()` when both params are
	// forwarded to the same callee). Ordering only by name and kind would leave
	// those tied, letting Go's randomized map iteration decide which one survives
	// the later relation dedupe — the evidence payload would then vary run to run.
	sort.Slice(out, func(i, j int) bool {
		if out[i].Name != out[j].Name {
			return out[i].Name < out[j].Name
		}
		if out[i].EvidenceKind != out[j].EvidenceKind {
			return out[i].EvidenceKind < out[j].EvidenceKind
		}
		if out[i].Detail != out[j].Detail {
			return out[i].Detail < out[j].Detail
		}
		if out[i].Direction != out[j].Direction {
			return out[i].Direction < out[j].Direction
		}
		return out[i].Reason < out[j].Reason
	})
	return out
}

func ternaryReturnFlows(body symbolBody, syntax flowSyntax) []returnFlowCall {
	seen := map[string]bool{}
	var flows []returnFlowCall
	addMatches := func(re *regexp.Regexp) {
		for _, match := range body.relationMatches(re) {
			if len(match) != 3 {
				continue
			}
			for _, name := range []string{match[1], match[2]} {
				name = strings.TrimPrefix(name, "$")
				if name == "" || seen[name] {
					continue
				}
				seen[name] = true
				flows = append(flows, returnFlowCall{
					Name:         name,
					Reason:       "callee return value returned through conditional expression",
					EvidenceKind: "conditional_return_flow",
					Detail:       name,
					Direction:    "callee_to_caller",
				})
			}
		}
	}
	if syntax.ternary {
		addMatches(ternaryReturnCallRe)
	}
	if syntax.pythonCond {
		addMatches(pythonIfReturnRe)
	}
	if len(flows) == 0 {
		return nil
	}
	sort.Slice(flows, func(i, j int) bool {
		return flows[i].Name < flows[j].Name
	})
	return flows
}

func fallbackReturnFlows(body symbolBody, syntax flowSyntax) []returnFlowCall {
	seen := map[string]bool{}
	var flows []returnFlowCall
	addMatches := func(re *regexp.Regexp) {
		for _, match := range body.relationMatches(re) {
			if len(match) != 3 {
				continue
			}
			for _, name := range []string{match[1], match[2]} {
				name = strings.TrimPrefix(name, "$")
				if name == "" || seen[name] {
					continue
				}
				seen[name] = true
				flows = append(flows, returnFlowCall{
					Name:         name,
					Reason:       "callee return value returned through fallback expression",
					EvidenceKind: "fallback_return_flow",
					Detail:       name,
					Direction:    "callee_to_caller",
				})
			}
		}
	}
	if syntax.logicalFallback {
		addMatches(jsFallbackReturnRe)
	}
	if syntax.orFallback {
		addMatches(pythonOrReturnRe)
	}
	if len(flows) == 0 {
		return nil
	}
	sort.Slice(flows, func(i, j int) bool {
		return flows[i].Name < flows[j].Name
	})
	return flows
}

type assignmentFlowEvent struct {
	Var          string
	Calls        []string
	Reason       string
	EvidenceKind string
	Pos          int
}

func expressionAssignedReturnFlows(body symbolBody, syntax flowSyntax) []returnFlowCall {
	block := body.stripped
	events := assignmentFlowEvents(body, syntax)
	if len(events) == 0 {
		return nil
	}
	seen := map[string]bool{}
	var flows []returnFlowCall
	for _, match := range body.relationMatchIndices(returnVarRe) {
		if len(match) != 4 {
			continue
		}
		if followsReturnedVariable(block, match[1]) {
			continue
		}
		returned := strings.TrimPrefix(block[match[2]:match[3]], "$")
		var last assignmentFlowEvent
		for _, event := range events {
			if event.Var != returned || event.Pos > match[0] || event.Pos < last.Pos {
				continue
			}
			if event.Pos == last.Pos && last.EvidenceKind != "" && event.EvidenceKind == "" {
				continue
			}
			last = event
		}
		if last.EvidenceKind == "" || len(last.Calls) == 0 {
			continue
		}
		for _, name := range last.Calls {
			key := name + "\x00" + last.EvidenceKind + "\x00" + returned
			if seen[key] {
				continue
			}
			seen[key] = true
			flows = append(flows, returnFlowCall{
				Name:         name,
				Reason:       last.Reason,
				EvidenceKind: last.EvidenceKind,
				Detail:       name + " -> " + returned,
				Direction:    "callee_to_caller",
			})
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func assignmentFlowEvents(body symbolBody, syntax flowSyntax) []assignmentFlowEvent {
	block := body.stripped
	var events []assignmentFlowEvent
	addExpressionMatches := func(re *regexp.Regexp, reason, evidence string) {
		for _, match := range body.relationMatchIndices(re) {
			if len(match) != 8 {
				continue
			}
			variable := strings.TrimPrefix(block[match[2]:match[3]], "$")
			first := strings.TrimPrefix(block[match[4]:match[5]], "$")
			second := strings.TrimPrefix(block[match[6]:match[7]], "$")
			if variable == "" || first == "" || second == "" {
				continue
			}
			events = append(events, assignmentFlowEvent{
				Var:          variable,
				Calls:        []string{first, second},
				Reason:       reason,
				EvidenceKind: evidence,
				Pos:          match[0],
			})
		}
	}
	if syntax.ternary {
		addExpressionMatches(ternaryAssignCallRe, "callee return value assigned through conditional expression and returned by caller", "conditional_assigned_return_flow")
	}
	if syntax.pythonCond {
		addExpressionMatches(pythonIfAssignRe, "callee return value assigned through conditional expression and returned by caller", "conditional_assigned_return_flow")
	}
	if syntax.logicalFallback {
		addExpressionMatches(jsFallbackAssignRe, "callee return value assigned through fallback expression and returned by caller", "fallback_assigned_return_flow")
	}
	if syntax.orFallback {
		addExpressionMatches(pythonOrAssignRe, "callee return value assigned through fallback expression and returned by caller", "fallback_assigned_return_flow")
	}
	for _, match := range body.relationMatchIndices(assignCallRe) {
		if len(match) != 6 {
			continue
		}
		variable := strings.TrimPrefix(block[match[2]:match[3]], "$")
		call := strings.TrimPrefix(block[match[4]:match[5]], "$")
		if variable == "" || call == "" {
			continue
		}
		events = append(events, assignmentFlowEvent{
			Var:   variable,
			Calls: []string{call},
			Pos:   match[0],
		})
	}
	for _, match := range body.relationMatchIndices(destructuredAssignCallRe) {
		if len(match) != 8 {
			continue
		}
		varList := ""
		if match[2] >= 0 {
			varList = block[match[2]:match[3]]
		} else if match[4] >= 0 {
			varList = block[match[4]:match[5]]
		}
		call := strings.TrimPrefix(block[match[6]:match[7]], "$")
		if call == "" {
			continue
		}
		for _, variable := range destructuredAssignmentVariables(varList) {
			events = append(events, assignmentFlowEvent{
				Var:          variable,
				Calls:        []string{call},
				Reason:       "callee return value destructured into local and returned by caller",
				EvidenceKind: "destructured_assigned_return_flow",
				Pos:          match[0],
			})
		}
	}
	sort.Slice(events, func(i, j int) bool {
		return events[i].Pos < events[j].Pos
	})
	return events
}

var (
	destructuredAssignmentVariablesRe  = regexp.MustCompile(`[A-Za-z_$][\w$]*`)
	destructuredAssignmentVariablesRe2 = regexp.MustCompile(`^[A-Za-z_$][\w$]*$`)
)

func destructuredAssignmentVariables(varList string) []string {
	seen := map[string]struct{}{}
	for _, part := range strings.Split(varList, ",") {
		part = strings.TrimSpace(strings.TrimPrefix(part, "..."))
		if part == "" || part == "_" {
			continue
		}
		if strings.ContainsAny(part, "{}[]=:") {
			fields := destructuredAssignmentVariablesRe.FindAllString(part, -1)
			if len(fields) != 1 {
				continue
			}
			part = fields[0]
		}
		if !destructuredAssignmentVariablesRe2.MatchString(part) {
			continue
		}
		seen[strings.TrimPrefix(part, "$")] = struct{}{}
	}
	return sortedStringSet(seen)
}

var branchAssignedReturnFlowsBranchRe = regexp.MustCompile(`(?s)\bif\s*\([^)]*\)\s*\{(.*?)\}\s*else\s*\{(.*?)\}.*?\breturn\s+\$?([A-Za-z_$][\w$]*)\b`)

func branchAssignedReturnFlows(body symbolBody) []returnFlowCall {
	matches := body.relationMatches(branchAssignedReturnFlowsBranchRe)
	if len(matches) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, match := range matches {
		if len(match) != 4 {
			continue
		}
		returned := strings.TrimPrefix(match[3], "$")
		for _, branch := range []string{match[1], match[2]} {
			for _, name := range branchCallAssignments(branch, returned) {
				key := name + "\x00" + returned
				if seen[key] {
					continue
				}
				seen[key] = true
				flows = append(flows, returnFlowCall{
					Name:         name,
					Reason:       "callee return value assigned in branch and returned by caller",
					EvidenceKind: "branch_assigned_return_flow",
					Detail:       name + " -> " + returned,
					Direction:    "callee_to_caller",
				})
			}
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func branchCallAssignments(block, variable string) []string {
	if variable == "" {
		return nil
	}
	re := regexp.MustCompile(`(?m)\b(?:const|let|var)?\s*\$?` + regexp.QuoteMeta(variable) + `\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	seen := map[string]struct{}{}
	for _, match := range re.FindAllStringSubmatch(block, -1) {
		if len(match) == 2 && match[1] != "" {
			seen[strings.TrimPrefix(match[1], "$")] = struct{}{}
		}
	}
	return sortedStringSet(seen)
}

// flowCallSiteRe matches one unnested call site and its argument text. Nine of
// the forwarding-flow scanners below read the same shape out of the same
// stripped body, so they share one pattern rather than each compiling it.
var flowCallSiteRe = regexp.MustCompile(`\b([A-Za-z_$][A-Za-z0-9_$]*)\s*\(([^()\n]*)\)`)

func argumentForwardingFlows(body symbolBody, params map[string]bool) []returnFlowCall {
	if len(params) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, call := range body.forwardingCallFacts() {
		name := call.name
		if dataFlowCallNameIgnored(name) {
			continue
		}
		for _, arg := range call.args {
			arg = strings.TrimPrefix(strings.TrimSpace(arg), "$")
			if !params[arg] {
				continue
			}
			key := name + "\x00" + arg
			if seen[key] {
				continue
			}
			seen[key] = true
			flows = append(flows, returnFlowCall{
				Name:         name,
				Reason:       "caller parameter forwarded into callee argument",
				EvidenceKind: "argument_forward_flow",
				Detail:       arg + " -> " + name + "()",
				Direction:    "caller_to_callee",
			})
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func parameterPropertyForwardingFlows(body symbolBody, params map[string]bool) []returnFlowCall {
	if len(params) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, call := range body.forwardingCallFacts() {
		name := call.name
		if dataFlowCallNameIgnored(name) {
			continue
		}
		for _, arg := range call.args {
			paramName, access, ok := forwardedParameterProperty(arg, params)
			if !ok {
				continue
			}
			key := name + "\x00" + paramName + "\x00" + access
			if seen[key] {
				continue
			}
			seen[key] = true
			flows = append(flows, returnFlowCall{
				Name:         name,
				Reason:       "caller parameter property forwarded into callee argument",
				EvidenceKind: "parameter_property_forward_flow",
				Detail:       paramName + access + " -> " + name + "()",
				Direction:    "caller_to_callee",
			})
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

var (
	forwardedParameterPropertyRe  = regexp.MustCompile(`^([A-Za-z_$][\w$]*)\.([A-Za-z_$][\w$]*)$`)
	forwardedParameterPropertyRe2 = regexp.MustCompile(`^([A-Za-z_$][\w$]*)\[\s*(?:"([^"]+)"|'([^']+)'|([0-9]+))\s*\]$`)
	forwardedParameterPropertyRe3 = regexp.MustCompile(`^([A-Za-z_$][\w$]*)\[\s*\]$`)
)

func forwardedParameterProperty(arg string, params map[string]bool) (string, string, bool) {
	arg = strings.TrimPrefix(strings.TrimSpace(arg), "$")
	if match := forwardedParameterPropertyRe.FindStringSubmatch(arg); len(match) == 3 && params[match[1]] {
		return match[1], "." + match[2], true
	}
	if match := forwardedParameterPropertyRe2.FindStringSubmatch(arg); len(match) == 5 && params[match[1]] {
		key := match[2]
		if key == "" {
			key = match[3]
		}
		if key == "" {
			key = match[4]
		}
		return match[1], "[" + key + "]", true
	}
	if match := forwardedParameterPropertyRe3.FindStringSubmatch(arg); len(match) == 2 && params[match[1]] {
		return match[1], "[]", true
	}
	return "", "", false
}

var parameterPropertyAliasForwardingFlowsAssignmentRe = regexp.MustCompile(`(?m)\b(?:const|let|var)?\s*\$?([A-Za-z_$][\w$]*)\s*(?:\:\s*[^=\n]+)?\s*(?::=|=)\s*(\$?[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*|\[\s*(?:"[^"]*"|'[^']*'|[0-9]*)\s*\]))`)

func parameterPropertyAliasForwardingFlows(body symbolBody, params map[string]bool) []returnFlowCall {
	if len(params) == 0 {
		return nil
	}
	aliasToProperty := map[string]string{}
	for _, match := range body.relationMatches(parameterPropertyAliasForwardingFlowsAssignmentRe) {
		if len(match) != 3 {
			continue
		}
		alias := strings.TrimPrefix(match[1], "$")
		paramName, access, ok := forwardedParameterProperty(match[2], params)
		if alias == "" || alias == paramName || !ok {
			continue
		}
		aliasToProperty[alias] = paramName + access
	}
	if len(aliasToProperty) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, call := range body.forwardingCallFacts() {
		name := call.name
		if dataFlowCallNameIgnored(name) {
			continue
		}
		for _, arg := range call.args {
			alias := strings.TrimPrefix(strings.TrimSpace(arg), "$")
			property := aliasToProperty[alias]
			if property == "" {
				continue
			}
			key := name + "\x00" + alias + "\x00" + property
			if seen[key] {
				continue
			}
			seen[key] = true
			flows = append(flows, returnFlowCall{
				Name:         name,
				Reason:       "caller parameter property alias forwarded into callee argument",
				EvidenceKind: "parameter_property_alias_forward_flow",
				Detail:       property + " -> " + alias + " -> " + name + "()",
				Direction:    "caller_to_callee",
			})
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func aliasForwardingFlows(body symbolBody, params map[string]bool, aliases map[string]string) []returnFlowCall {
	if len(params) == 0 {
		return nil
	}
	if len(aliases) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, call := range body.forwardingCallFacts() {
		name := call.name
		if dataFlowCallNameIgnored(name) {
			continue
		}
		for _, arg := range call.args {
			alias := strings.TrimPrefix(strings.TrimSpace(arg), "$")
			param := aliases[alias]
			if param == "" {
				continue
			}
			key := name + "\x00" + alias + "\x00" + param
			if seen[key] {
				continue
			}
			seen[key] = true
			flows = append(flows, returnFlowCall{
				Name:         name,
				Reason:       "caller parameter alias forwarded into callee argument",
				EvidenceKind: "alias_forward_flow",
				Detail:       param + " -> " + alias + " -> " + name + "()",
				Direction:    "caller_to_callee",
			})
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func destructuredAliasForwardingFlows(body symbolBody, params map[string]bool) []returnFlowCall {
	if len(params) == 0 {
		return nil
	}
	aliases := map[string]string{}
	for _, match := range body.relationMatches(destructuredParamAliasRe) {
		if len(match) != 3 {
			continue
		}
		param := strings.TrimPrefix(match[2], "$")
		if !params[param] {
			continue
		}
		for _, alias := range destructuredObjectAliases(match[1]) {
			if alias == "" || alias == param {
				continue
			}
			aliases[alias] = param
		}
	}
	if len(aliases) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, call := range body.forwardingCallFacts() {
		name := call.name
		if dataFlowCallNameIgnored(name) {
			continue
		}
		for _, arg := range call.args {
			alias := strings.TrimPrefix(strings.TrimSpace(arg), "$")
			param := aliases[alias]
			if param == "" {
				continue
			}
			key := name + "\x00" + alias + "\x00" + param
			if seen[key] {
				continue
			}
			seen[key] = true
			flows = append(flows, returnFlowCall{
				Name:         name,
				Reason:       "caller parameter destructured alias forwarded into callee argument",
				EvidenceKind: "destructured_alias_forward_flow",
				Detail:       param + " -> " + alias + " -> " + name + "()",
				Direction:    "caller_to_callee",
			})
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func destructuredObjectAliases(fields string) []string {
	seen := map[string]struct{}{}
	for _, field := range splitSimpleArguments(fields) {
		field = strings.TrimSpace(strings.TrimPrefix(field, "..."))
		if field == "" {
			continue
		}
		if colon := strings.LastIndex(field, ":"); colon >= 0 {
			field = strings.TrimSpace(field[colon+1:])
		}
		field = strings.TrimSpace(strings.TrimPrefix(field, "..."))
		if !destructuredAssignmentVariablesRe2.MatchString(field) {
			continue
		}
		seen[strings.TrimPrefix(field, "$")] = struct{}{}
	}
	return sortedStringSet(seen)
}

func objectFieldForwardingFlows(body symbolBody, params map[string]bool, aliases map[string]string) []returnFlowCall {
	if len(params) == 0 {
		return nil
	}
	objectVars := localObjectVars(body)
	fieldParamByObject := map[string]map[string]bool{}
	for _, match := range body.relationMatches(objectFieldAssignRe) {
		if len(match) != 4 {
			continue
		}
		objectName := strings.TrimPrefix(match[1], "$")
		paramName := resolveParameterOrAlias(match[3], params, aliases)
		if !objectVars[objectName] || paramName == "" {
			continue
		}
		if fieldParamByObject[objectName] == nil {
			fieldParamByObject[objectName] = map[string]bool{}
		}
		fieldParamByObject[objectName][paramName] = true
	}
	for objectName, paramNames := range objectLiteralFieldParams(body, params, aliases) {
		if fieldParamByObject[objectName] == nil {
			fieldParamByObject[objectName] = map[string]bool{}
		}
		for paramName := range paramNames {
			fieldParamByObject[objectName][paramName] = true
		}
	}
	if len(fieldParamByObject) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, call := range body.forwardingCallFacts() {
		name := call.name
		if dataFlowCallNameIgnored(name) {
			continue
		}
		for _, arg := range call.args {
			objectName := strings.TrimPrefix(strings.TrimSpace(arg), "$")
			for paramName := range fieldParamByObject[objectName] {
				key := name + "\x00" + objectName + "\x00" + paramName
				if seen[key] {
					continue
				}
				seen[key] = true
				flows = append(flows, returnFlowCall{
					Name:         name,
					Reason:       "caller parameter assigned into object field forwarded to callee argument",
					EvidenceKind: "object_field_forward_flow",
					Detail:       paramName + " -> " + objectName + " -> " + name + "()",
					Direction:    "caller_to_callee",
				})
			}
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func objectLiteralFieldParams(body symbolBody, params map[string]bool, aliases map[string]string) map[string]map[string]bool {
	out := map[string]map[string]bool{}
	for _, match := range body.relationMatches(objectLiteralVarRe) {
		if len(match) != 3 {
			continue
		}
		objectName := strings.TrimPrefix(match[1], "$")
		if objectName == "" {
			continue
		}
		for _, paramName := range objectLiteralParamNames(match[2], params, aliases) {
			if out[objectName] == nil {
				out[objectName] = map[string]bool{}
			}
			out[objectName][paramName] = true
		}
	}
	return out
}

func objectLiteralParamNames(fields string, params map[string]bool, aliases map[string]string) []string {
	seen := map[string]bool{}
	var out []string
	for _, field := range splitSimpleArguments(fields) {
		field = strings.TrimSpace(strings.TrimPrefix(field, "..."))
		if field == "" {
			continue
		}
		value := field
		if colon := strings.LastIndex(field, ":"); colon >= 0 {
			value = strings.TrimSpace(field[colon+1:])
		}
		value = strings.TrimSpace(value)
		paramName := resolveParameterOrAlias(value, params, aliases)
		if paramName == "" || seen[paramName] {
			continue
		}
		seen[paramName] = true
		out = append(out, paramName)
	}
	sort.Strings(out)
	return out
}

func collectionElementForwardingFlows(body symbolBody, params map[string]bool, aliases map[string]string) []returnFlowCall {
	if len(params) == 0 {
		return nil
	}
	collectionVars := localCollectionVars(body)
	paramByCollection := map[string]map[string]bool{}
	for _, match := range body.relationMatches(collectionAddRe) {
		if len(match) != 3 {
			continue
		}
		collectionName := strings.TrimPrefix(match[1], "$")
		paramName := resolveParameterOrAlias(match[2], params, aliases)
		if !collectionVars[collectionName] || paramName == "" {
			continue
		}
		if paramByCollection[collectionName] == nil {
			paramByCollection[collectionName] = map[string]bool{}
		}
		paramByCollection[collectionName][paramName] = true
	}
	for _, match := range body.relationMatches(collectionSetRe) {
		if len(match) != 3 {
			continue
		}
		collectionName := strings.TrimPrefix(match[1], "$")
		paramName := resolveParameterOrAlias(match[2], params, aliases)
		if !collectionVars[collectionName] || paramName == "" {
			continue
		}
		if paramByCollection[collectionName] == nil {
			paramByCollection[collectionName] = map[string]bool{}
		}
		paramByCollection[collectionName][paramName] = true
	}
	for collectionName, paramNames := range collectionLiteralElementParams(body, params, aliases) {
		if paramByCollection[collectionName] == nil {
			paramByCollection[collectionName] = map[string]bool{}
		}
		for paramName := range paramNames {
			paramByCollection[collectionName][paramName] = true
		}
	}
	if len(paramByCollection) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, call := range body.forwardingCallFacts() {
		name := call.name
		if dataFlowCallNameIgnored(name) {
			continue
		}
		for _, arg := range call.args {
			collectionName := strings.TrimPrefix(strings.TrimSpace(arg), "$")
			for paramName := range paramByCollection[collectionName] {
				key := name + "\x00" + collectionName + "\x00" + paramName
				if seen[key] {
					continue
				}
				seen[key] = true
				flows = append(flows, returnFlowCall{
					Name:         name,
					Reason:       "caller parameter inserted into collection forwarded to callee argument",
					EvidenceKind: "collection_element_forward_flow",
					Detail:       paramName + " -> " + collectionName + "[] -> " + name + "()",
					Direction:    "caller_to_callee",
				})
			}
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func collectionLiteralElementParams(body symbolBody, params map[string]bool, aliases map[string]string) map[string]map[string]bool {
	out := map[string]map[string]bool{}
	for _, match := range body.relationMatches(collectionLiteralVarRe) {
		if len(match) != 3 {
			continue
		}
		collectionName := strings.TrimPrefix(match[1], "$")
		if collectionName == "" {
			continue
		}
		for _, item := range splitSimpleArguments(match[2]) {
			paramName := resolveParameterOrAlias(item, params, aliases)
			if paramName == "" {
				continue
			}
			if out[collectionName] == nil {
				out[collectionName] = map[string]bool{}
			}
			out[collectionName][paramName] = true
		}
	}
	return out
}

func callbackElementForwardingFlows(body symbolBody, params map[string]bool, aliases map[string]string) []returnFlowCall {
	block := body.stripped
	if len(params) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, match := range body.relationMatchIndices(collectionCallbackRe) {
		if len(match) != 4 {
			continue
		}
		receiver := strings.TrimPrefix(block[match[2]:match[3]], "$")
		paramName := resolveParameterOrAlias(receiver, params, aliases)
		if paramName == "" {
			continue
		}
		open := strings.LastIndex(block[match[0]:match[1]], "(")
		if open < 0 {
			continue
		}
		open += match[0]
		close := matchingParen(block, open)
		if close < 0 {
			continue
		}
		callback := block[open+1 : close]
		elementParam := callbackElementParam(callback)
		if elementParam == "" {
			continue
		}
		for _, callee := range callsWithArgument(callback, elementParam) {
			if dataFlowCallNameIgnored(callee) {
				continue
			}
			key := callee + "\x00" + paramName + "\x00" + elementParam
			if seen[key] {
				continue
			}
			seen[key] = true
			flows = append(flows, returnFlowCall{
				Name:         callee,
				Reason:       "caller collection element forwarded into callee argument",
				EvidenceKind: "callback_element_forward_flow",
				Detail:       paramName + "[] -> " + elementParam + " -> " + callee + "()",
				Direction:    "caller_to_callee",
			})
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func callbackElementParam(callback string) string {
	if match := arrowCallbackParamRe.FindStringSubmatch(callback); len(match) == 2 {
		return strings.TrimPrefix(strings.TrimSpace(match[1]), "$")
	}
	if match := functionCallbackParamRe.FindStringSubmatch(callback); len(match) == 2 {
		return strings.TrimPrefix(strings.TrimSpace(match[1]), "$")
	}
	return ""
}

func callsWithArgument(block, argName string) []string {
	argName = strings.TrimPrefix(strings.TrimSpace(argName), "$")
	if argName == "" {
		return nil
	}
	seen := map[string]struct{}{}
	for _, match := range flowCallSiteRe.FindAllStringSubmatch(block, -1) {
		if len(match) != 3 {
			continue
		}
		for _, arg := range splitSimpleArguments(match[2]) {
			if strings.TrimPrefix(strings.TrimSpace(arg), "$") != argName {
				continue
			}
			seen[strings.TrimPrefix(match[1], "$")] = struct{}{}
		}
	}
	return sortedKeys(seen)
}

func directLiteralForwardingFlows(body symbolBody, params map[string]bool, aliases map[string]string) []returnFlowCall {
	if len(params) == 0 {
		return nil
	}
	var flows []returnFlowCall
	seen := map[string]bool{}
	for _, call := range body.forwardingCallFacts() {
		name := call.name
		if dataFlowCallNameIgnored(name) {
			continue
		}
		for _, arg := range call.args {
			for _, paramName := range directLiteralParamNames(arg, params, aliases) {
				key := name + "\x00" + paramName
				if seen[key] {
					continue
				}
				seen[key] = true
				flows = append(flows, returnFlowCall{
					Name:         name,
					Reason:       "caller parameter forwarded through literal callee argument",
					EvidenceKind: "literal_argument_forward_flow",
					Detail:       paramName + " -> literal -> " + name + "()",
					Direction:    "caller_to_callee",
				})
			}
		}
	}
	sort.Slice(flows, func(i, j int) bool {
		if flows[i].Name != flows[j].Name {
			return flows[i].Name < flows[j].Name
		}
		return flows[i].Detail < flows[j].Detail
	})
	return flows
}

func parameterAliasMap(body symbolBody, params map[string]bool) map[string]string {
	aliases := map[string]string{}
	for _, match := range body.relationMatches(aliasAssignRe) {
		if len(match) != 3 {
			continue
		}
		alias := strings.TrimPrefix(match[1], "$")
		source := strings.TrimPrefix(match[2], "$")
		param := source
		if !params[param] {
			param = aliases[source]
		}
		if alias == "" || alias == param || param == "" {
			continue
		}
		aliases[alias] = param
	}
	return aliases
}

func resolveParameterOrAlias(value string, params map[string]bool, aliases map[string]string) string {
	name := strings.TrimPrefix(strings.TrimSpace(value), "$")
	if !simpleIdentifierRe.MatchString(name) {
		return ""
	}
	if params[name] {
		return name
	}
	if param := aliases[name]; param != "" {
		return param
	}
	return ""
}

func directLiteralParamNames(arg string, params map[string]bool, aliases map[string]string) []string {
	arg = strings.TrimSpace(arg)
	if len(arg) < 2 {
		return nil
	}
	switch {
	case strings.HasPrefix(arg, "{") && strings.HasSuffix(arg, "}"):
		return objectLiteralParamNames(strings.TrimSpace(arg[1:len(arg)-1]), params, aliases)
	case strings.HasPrefix(arg, "[") && strings.HasSuffix(arg, "]"):
		return collectionLiteralParamNames(strings.TrimSpace(arg[1:len(arg)-1]), params, aliases)
	default:
		return nil
	}
}

func collectionLiteralParamNames(items string, params map[string]bool, aliases map[string]string) []string {
	seen := map[string]bool{}
	var out []string
	for _, item := range splitSimpleArguments(items) {
		paramName := resolveParameterOrAlias(item, params, aliases)
		if paramName == "" || seen[paramName] {
			continue
		}
		seen[paramName] = true
		out = append(out, paramName)
	}
	sort.Strings(out)
	return out
}

func localObjectVars(body symbolBody) map[string]bool {
	vars := map[string]bool{}
	for _, match := range body.relationMatches(localObjectVarRe) {
		if len(match) == 2 && match[1] != "" {
			vars[strings.TrimPrefix(match[1], "$")] = true
		}
	}
	return vars
}

func localCollectionVars(body symbolBody) map[string]bool {
	vars := map[string]bool{}
	for _, match := range body.relationMatches(localCollectionVarRe) {
		if len(match) == 2 && match[1] != "" {
			vars[strings.TrimPrefix(match[1], "$")] = true
		}
	}
	return vars
}

// symbolFlowParameterNames returns the caller's formal parameter name set for
// data-flow scanning. It prefers the AST-derived parameter identifiers the
// parser recorded — for JS/TS via jsEntityParameterNames, and for every other
// grammar exposing a parameter list via astParameterNames. Those are immune to
// what the signature-string parse below misreads: a generic clause containing a
// parenthesized function type (`run<T extends (x: number) => void>(input:
// string)`), a type-first parameter whose TYPE it would report as the name
// (`check(String token)` → `String`), and nested punctuation it would invent
// parameters out of (a Zig anonymous struct's fields, a stray `}`).
// An AST-confirmed empty parameter list is authoritative; only symbols without
// AST parameter metadata (grammars exposing no parameter list, synthesized
// entities) keep the signature-string fallback.
func symbolFlowParameterNames(symbol SymbolRecord) map[string]bool {
	if !symbol.parameterNamesKnown {
		return parameterNames(symbol.Signature)
	}
	out := make(map[string]bool, len(symbol.parameterNames))
	for _, name := range symbol.parameterNames {
		name = strings.TrimPrefix(strings.TrimSpace(name), "$")
		if name == "" || name == "self" || name == "this" {
			continue
		}
		out[name] = true
	}
	return out
}

func parameterNames(signature string) map[string]bool {
	out := map[string]bool{}
	start := strings.Index(signature, "(")
	end := strings.LastIndex(signature, ")")
	if start < 0 || end <= start {
		return out
	}
	for _, part := range splitSimpleArguments(signature[start+1 : end]) {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		if eq := strings.Index(part, "="); eq >= 0 {
			part = strings.TrimSpace(part[:eq])
		}
		part = strings.TrimPrefix(part, "...")
		fields := strings.Fields(part)
		if len(fields) == 0 {
			continue
		}
		name := fields[0]
		if colon := strings.Index(name, ":"); colon >= 0 {
			name = name[:colon]
		}
		name = strings.TrimPrefix(strings.TrimSpace(name), "$")
		if name == "" || name == "self" || name == "this" {
			continue
		}
		out[name] = true
	}
	return out
}

func splitSimpleArguments(args string) []string {
	if strings.TrimSpace(args) == "" {
		return nil
	}
	parts := strings.Split(args, ",")
	out := make([]string, 0, len(parts))
	for _, part := range parts {
		part = strings.TrimSpace(part)
		if part != "" {
			out = append(out, part)
		}
	}
	return out
}

func dataFlowCallNameIgnored(name string) bool {
	switch name {
	case "", "if", "for", "while", "switch", "return", "new", "function":
		return true
	default:
		return false
	}
}

func followsReturnedVariable(stripped string, end int) bool {
	for end < len(stripped) {
		switch stripped[end] {
		case ' ', '\t':
			end++
			continue
		case '.', '(', '-', '[':
			return true
		default:
			return false
		}
	}
	return false
}

func sortedStringSet(seen map[string]struct{}) []string {
	out := make([]string, 0, len(seen))
	for value := range seen {
		out = append(out, value)
	}
	sort.Strings(out)
	return out
}

// symbolTypeReferences reports the types a callable's signature names, using
// the parse tree's own delimitation of the parameter list and return type when
// the parser recorded it, and the signature-string split otherwise. See
// astSignatureTypeTexts for what the string split gets wrong.
func symbolTypeReferences(symbol SymbolRecord) map[string][]string {
	if !symbol.signatureTypesKnown {
		return signatureTypeReferences(scriptAnalysisLanguage(symbol.Language), symbol.Signature)
	}
	return map[string][]string{
		"PARAM_TYPE":   typeNamesFromText(symbol.paramTypeText),
		"RETURNS_TYPE": typeNamesFromText(symbol.returnTypeText),
	}
}

func signatureTypeReferences(language, signature string) map[string][]string {
	out := map[string][]string{"PARAM_TYPE": {}, "RETURNS_TYPE": {}}
	paramText, returnText := splitSignatureTypes(language, signature)
	out["PARAM_TYPE"] = typeNamesFromText(paramText)
	out["RETURNS_TYPE"] = typeNamesFromText(returnText)
	return out
}

func splitSignatureTypes(language, signature string) (string, string) {
	open := strings.Index(signature, "(")
	close := matchingParen(signature, open)
	if open < 0 || close < 0 {
		return "", ""
	}
	params := signature[open+1 : close]
	after := strings.TrimSpace(signature[close+1:])
	before := strings.TrimSpace(signature[:open])
	switch language {
	case "Go", "Rust":
		return params, after
	case "TypeScript", "JavaScript", "Kotlin", "PHP":
		// PHP return types share the `): Type` suffix syntax; the default
		// prefix-scan below would misread `function name(` signatures.
		if strings.HasPrefix(after, ":") {
			after = strings.TrimSpace(strings.TrimPrefix(after, ":"))
			// PHP nullable return hint (`: ?Foo`).
			after = strings.TrimPrefix(after, "?")
		} else {
			after = ""
		}
		return params, after
	default:
		fields := strings.Fields(before)
		if len(fields) >= 2 {
			return params, fields[len(fields)-2]
		}
		return params, ""
	}
}

func matchingParen(s string, open int) int {
	if open < 0 || open >= len(s) {
		return -1
	}
	depth := 0
	for i := open; i < len(s); i++ {
		switch s[i] {
		case '(':
			depth++
		case ')':
			depth--
			if depth == 0 {
				return i
			}
		}
	}
	return -1
}

func typeNamesFromText(text string) []string {
	seen := map[string]struct{}{}
	for name := range identifiersIn(text) {
		if !likelyUserTypeName(name) {
			continue
		}
		seen[name] = struct{}{}
	}
	return sortedStringSet(seen)
}

func likelyUserTypeName(name string) bool {
	if !isTypeName(name) {
		return false
	}
	switch strings.ToLower(name) {
	case "any", "bool", "boolean", "byte", "char", "context", "double", "error", "float", "float32", "float64", "int", "int32", "int64", "integer", "long", "map", "number", "object", "promise", "record", "result", "self", "short", "string", "str", "void":
		return false
	default:
		return true
	}
}

type configTarget struct {
	Name         string
	Confidence   float64
	Reason       string
	EvidenceKind string
	WarningCodes []string
}

func configTargets(symbol SymbolRecord, content string) []configTarget {
	switch symbol.Language {
	case "HCL":
		if symbol.Kind == "block" {
			return []configTarget{{
				Name:         hclReferenceableName(symbol.QualifiedName),
				Confidence:   0.9,
				Reason:       "HCL block declares configurable infrastructure",
				EvidenceKind: "hcl_block",
			}}
		}
	case "YAML":
		if targets := composeServiceConfigTargets(symbol, content); len(targets) > 0 {
			return targets
		}
		if symbol.Kind == "resource" && (isKubernetesPath(symbol.FilePath) || looksLikeKubernetesManifest(content)) {
			targets := []configTarget{{
				Name:         "kubernetes/" + strings.ToLower(symbol.QualifiedName),
				Confidence:   0.9,
				Reason:       "YAML manifest declares a Kubernetes resource",
				EvidenceKind: "kubernetes_resource",
			}}
			targets = append(targets, kubernetesResourceConfigTargets(content)...)
			return targets
		}
		if isKubernetesPath(symbol.FilePath) || looksLikeKubernetesManifest(content) {
			return []configTarget{{
				Name:         "kubernetes/" + symbol.Name,
				Confidence:   0.75,
				Reason:       "YAML manifest configures a Kubernetes resource",
				EvidenceKind: "kubernetes_yaml",
			}}
		}
		if yamlWorkflowPath(symbol.FilePath) {
			return []configTarget{{
				Name:         "github-actions/" + symbol.Name,
				Confidence:   0.85,
				Reason:       "GitHub Actions workflow/job configures automation",
				EvidenceKind: "workflow_yaml",
			}}
		}
	case "Kustomize":
		return []configTarget{{
			Name:         "kustomize/" + symbol.Name,
			Confidence:   0.85,
			Reason:       "Kustomize manifest configures Kubernetes overlays and resources",
			EvidenceKind: "kustomize_yaml",
		}}
	case "Dockerfile":
		if symbol.Kind == "stage" {
			return []configTarget{{
				Name:         "docker/" + symbol.Name,
				Confidence:   0.85,
				Reason:       "Dockerfile stage configures a container image",
				EvidenceKind: "dockerfile_stage",
			}}
		}
	case "JSON", "JSON5":
		if symbol.Kind == "section" {
			return []configTarget{{
				Name:         strings.ToLower(symbol.Language) + "/" + symbol.Name,
				Confidence:   0.65,
				Reason:       "JSON project/config key detected",
				EvidenceKind: "json_config",
			}}
		}
	case "TOML":
		if symbol.Kind == "section" || symbol.Kind == "setting" {
			return []configTarget{{
				Name:         "toml/" + symbol.Name,
				Confidence:   0.7,
				Reason:       "TOML project/config entry detected",
				EvidenceKind: "toml_config",
			}}
		}
	case "XML":
		if symbol.Kind == "element" {
			return []configTarget{{
				Name:         "xml/" + symbol.Name,
				Confidence:   0.65,
				Reason:       "XML project/config element detected",
				EvidenceKind: "xml_config",
			}}
		}
	case "Make":
		if symbol.Kind == "target" {
			return []configTarget{{
				Name:         "make/" + symbol.Name,
				Confidence:   0.75,
				Reason:       "Make target configures build automation",
				EvidenceKind: "make_target",
			}}
		}
	}
	return nil
}

func kubernetesResourceConfigTargets(content string) []configTarget {
	var targets []configTarget
	for _, image := range kubernetesImageRefs(content) {
		targets = append(targets, configTarget{
			Name:         "kubernetes/image/" + image,
			Confidence:   0.82,
			Reason:       "Kubernetes resource references a container image",
			EvidenceKind: "kubernetes_image",
		})
	}
	for _, env := range kubernetesEnvVarRefs(content) {
		targets = append(targets, configTarget{
			Name:         "kubernetes/env/" + env,
			Confidence:   0.78,
			Reason:       "Kubernetes resource declares an environment variable",
			EvidenceKind: "kubernetes_env",
		})
	}
	for _, port := range kubernetesPortRefs(content) {
		targets = append(targets, configTarget{
			Name:         "kubernetes/port/" + port,
			Confidence:   0.78,
			Reason:       "Kubernetes resource declares a port",
			EvidenceKind: "kubernetes_port",
		})
	}
	return targets
}

var kubernetesImageRefsRe = regexp.MustCompile(`(?im)^\s*image:\s*["']?([^"'\s#]+)`)

func kubernetesImageRefs(content string) []string {
	var refs []string
	for _, match := range kubernetesImageRefsRe.FindAllStringSubmatch(content, -1) {
		if len(match) == 2 {
			refs = append(refs, strings.TrimSpace(match[1]))
		}
	}
	return dedupeConfigValues(refs)
}

var kubernetesEnvVarRefsNameRe = regexp.MustCompile(`^\s*-\s*name:\s*["']?([A-Za-z_][A-Za-z0-9_]*)`)

func kubernetesEnvVarRefs(content string) []string {
	var refs []string
	inEnv := false
	envIndent := -1
	for _, line := range strings.Split(content, "\n") {
		if yamlIgnoreLine(line) {
			continue
		}
		indent := yamlIndent(line)
		if inEnv && indent <= envIndent {
			inEnv = false
			envIndent = -1
		}
		if key, ok := yamlLineKey(line); ok && key == "env" {
			inEnv = true
			envIndent = indent
			continue
		}
		if !inEnv {
			continue
		}
		if match := kubernetesEnvVarRefsNameRe.FindStringSubmatch(line); len(match) == 2 {
			refs = append(refs, match[1])
		}
	}
	return dedupeConfigValues(refs)
}

var kubernetesPortRefsRe = regexp.MustCompile(`(?im)^\s*(?:-\s*)?(?:containerPort|targetPort|nodePort|port):\s*["']?([0-9]+)`)

func kubernetesPortRefs(content string) []string {
	var refs []string
	for _, match := range kubernetesPortRefsRe.FindAllStringSubmatch(content, -1) {
		if len(match) == 2 {
			refs = append(refs, strings.TrimSpace(match[1]))
		}
	}
	return dedupeConfigValues(refs)
}

func dedupeConfigValues(values []string) []string {
	seen := map[string]bool{}
	var out []string
	for _, value := range values {
		value = strings.TrimSpace(value)
		if value == "" || seen[value] {
			continue
		}
		seen[value] = true
		out = append(out, value)
	}
	sort.Strings(out)
	return out
}

func isKubernetesPath(path string) bool {
	slash := filepath.ToSlash(strings.ToLower(path))
	return strings.Contains(slash, "k8s/") || strings.Contains(slash, "kubernetes/") || strings.Contains(slash, "manifests/")
}

var (
	looksLikeKubernetesManifestRe  = regexp.MustCompile(`(?m)^apiVersion:\s*`)
	looksLikeKubernetesManifestRe2 = regexp.MustCompile(`(?m)^kind:\s*`)
)

func looksLikeKubernetesManifest(content string) bool {
	return looksLikeKubernetesManifestRe.MatchString(content) &&
		looksLikeKubernetesManifestRe2.MatchString(content)
}

// httpCall is an outbound HTTP client call to a (method, path).
type httpCall struct {
	Method   string
	Path     string
	Absolute bool // path came from an absolute URL (cross-service)
}

var (
	// httpClientRe marks a line as a client-side HTTP call. The library/function
	// name (fetch/axios/requests/httpx/http client) is what distinguishes a
	// client call from a server route registration (app.get/router.post), which
	// share the .get(/.post( shape.
	httpClientRe           = regexp.MustCompile(`(?i)(\bfetch\s*\(|\baxios\b|\brequests\s*\.|\bhttpx\b|\bhttp::\s*(get|post|put|patch|delete|head)\s*\(|\bhttp\.(get|post|put|patch|delete|head)\b|\.(get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\(|\bhttpclient\b|\bresttemplate\b|\bwebclient\b|\bgot\s*\(|\bky\s*\()`)
	httpVerbRe             = regexp.MustCompile(`(?i)\b(?:http\.|http::\s*|requests\.|httpx\.|axios\.)?(get|post|put|patch|delete|head)(?:fromjson|asjson)?(?:async)?(?:<[^>]+>)?\s*\(`)
	urlLiteralRe           = regexp.MustCompile(`["'](https?://[^"'\s]+|/[A-Za-z0-9_\-/{}\[\]:.]*)["']`)
	httpCallArgRe          = regexp.MustCompile(`(?i)(?:\b(?:fetch|got|ky)\s*\(|\b(?:axios|requests|httpx|http)\s*\.\s*(?:get|post|put|patch|delete|head)\s*\(|\bhttp::\s*(?:get|post|put|patch|delete|head)\s*\(|\.\s*(?:get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\()\s*([^,\n)]+)`)
	httpCallArrayJoinArgRe = regexp.MustCompile(`(?i)(?:\b(?:fetch|got|ky)\s*\(|\b(?:axios|requests|httpx|http)\s*\.\s*(?:get|post|put|patch|delete|head)\s*\(|\bhttp::\s*(?:get|post|put|patch|delete|head)\s*\(|\.\s*(?:get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\()\s*(\[[^\]\n]*\]\s*\.\s*join\s*\([^\)\n]*\))`)
	httpCallPathJoinArgRe  = regexp.MustCompile(`(?i)(?:\b(?:fetch|got|ky)\s*\(|\b(?:axios|requests|httpx|http)\s*\.\s*(?:get|post|put|patch|delete|head)\s*\(|\bhttp::\s*(?:get|post|put|patch|delete|head)\s*\(|\.\s*(?:get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\()\s*(path(?:\.posix)?\.join\s*\([^\)\n]*\))`)
)

// httpCalls extracts outbound HTTP client calls from a code block: lines that
// carry a client-library signal and a URL/path literal. Absolute URLs are
// reduced to their path so a client call and a local route registration to the
// same path share an endpoint node.
func httpCalls(content string) []httpCall {
	return httpCallsWithConstants(content, nil)
}

// Most source lines have no HTTP client. Each alternative of httpClientRe
// needs one of these literals. Use bounded scratch for ordinary ASCII lines.
// Leave longer lines, Unicode folding (including ſ and K), and malformed
// input entirely to the regexp.
func httpClientLine(line string) bool {
	var buf [256]byte
	if len(line) > len(buf) {
		return httpClientRe.MatchString(line)
	}
	lower := buf[:len(line)]
	for i := range len(line) {
		c := line[i]
		if c >= 128 {
			return httpClientRe.MatchString(line)
		}
		if 'A' <= c && c <= 'Z' {
			c += 'a' - 'A'
		}
		lower[i] = c
	}
	for _, hint := range [...]string{"fetch", "axios", "requests", "http", "async", "resttemplate", "webclient", "got", "ky"} {
		if bytes.Contains(lower, []byte(hint)) {
			return httpClientRe.MatchString(line)
		}
	}
	return false
}

func httpCallsWithConstants(content string, constants map[string]string) []httpCall {
	var out []httpCall
	seen := map[string]bool{}
	add := func(method, path string, absolute bool) {
		if path == "" {
			return
		}
		path = normalizeRouteParamSyntax(path)
		key := method + " " + path
		if seen[key] {
			return
		}
		seen[key] = true
		out = append(out, httpCall{Method: method, Path: path, Absolute: absolute})
	}
	for line := range strings.SplitSeq(content, "\n") {
		// The three argument patterns require '(' and urlLiteralRe
		// requires a single or double quote.
		if !strings.ContainsAny(line, "(\"'") || !httpClientLine(line) {
			continue
		}
		method := "GET"
		if m := httpVerbRe.FindStringSubmatch(line); m != nil {
			method = strings.ToUpper(m[1])
		}
		for _, match := range httpCallArrayJoinArgRe.FindAllStringSubmatch(line, -1) {
			if len(match) != 2 {
				continue
			}
			if path, absolute, ok := staticHTTPCallExpressionValue(match[1], constants); ok {
				add(method, path, absolute)
			}
		}
		for _, match := range httpCallPathJoinArgRe.FindAllStringSubmatch(line, -1) {
			if len(match) != 2 {
				continue
			}
			if path, absolute, ok := staticHTTPCallExpressionValue(match[1], constants); ok {
				add(method, path, absolute)
			}
		}
		for _, match := range httpCallArgRe.FindAllStringSubmatch(line, -1) {
			if len(match) != 2 {
				continue
			}
			if path, absolute, ok := staticHTTPCallExpressionValue(match[1], constants); ok {
				add(method, path, absolute)
			}
		}
		for _, lm := range urlLiteralRe.FindAllStringSubmatch(line, -1) {
			path, absolute := httpPath(lm[1])
			add(method, path, absolute)
		}
	}
	return out
}

func staticHTTPCallExpressionValue(expr string, constants map[string]string) (string, bool, bool) {
	expr = strings.TrimSpace(expr)
	if (strings.HasPrefix(expr, `"`) && strings.HasSuffix(expr, `"`)) || (strings.HasPrefix(expr, `'`) && strings.HasSuffix(expr, `'`)) {
		literal := strings.Trim(expr, `"'`)
		path, absolute := httpPath(literal)
		return path, absolute, path != ""
	}
	route, ok := staticRouteExpressionValue(expr, constants)
	return route, false, ok
}

var (
	normalizeRouteParamSyntaxRe  = regexp.MustCompile(`\[\.{0,3}([A-Za-z_][A-Za-z0-9_]*)\]`)
	normalizeRouteParamSyntaxRe2 = regexp.MustCompile(`\$([A-Za-z_][A-Za-z0-9_]*)`)
	normalizeRouteParamSyntaxRe3 = regexp.MustCompile(`<(?:(?:[A-Za-z_][A-Za-z0-9_]*):)?([A-Za-z_][A-Za-z0-9_]*)>`)
)

func normalizeRouteParamSyntax(path string) string {
	path = normalizeRouteParamSyntaxRe.ReplaceAllString(path, `{$1}`)
	path = normalizeRouteParamSyntaxRe2.ReplaceAllString(path, `{$1}`)
	return normalizeRouteParamSyntaxRe3.ReplaceAllString(path, `{$1}`)
}

// httpPath reduces a URL literal to its path component. Absolute URLs return
// (path, true); relative paths return (literal, false).
func httpPath(literal string) (string, bool) {
	if i := strings.Index(literal, "://"); i >= 0 {
		rest := literal[i+3:]
		if slash := strings.IndexByte(rest, '/'); slash >= 0 {
			return rest[slash:], true
		}
		return "/", true
	}
	return literal, false
}

// fieldAccess is a `receiver.field` / `receiver->field` access (not a call),
// classified as a read, a write (assignment target), or an address-of.
type fieldAccess struct {
	Receiver  string
	Field     string
	Write     bool
	AddressOf bool
}

var fieldAccessRe = regexp.MustCompile(`(&?)\s*([A-Za-z_$][\w$]*)\s*(?:->|\.)\s*([A-Za-z_]\w*)`)
var goReceiverRe = regexp.MustCompile(`^func\s*\(\s*([A-Za-z_]\w*)\s+\*?[A-Za-z_]`)

// fieldAccesses extracts distinct receiver.field accesses from a block,
// classifying each as a write (followed by an assignment operator), an
// address-of, or a read. Method calls (field followed by "(") are excluded.
func fieldAccesses(body symbolBody) []fieldAccess {
	stripped := body.stripped
	var out []fieldAccess
	seen := map[string]bool{}
	for _, m := range body.relationMatchIndices(fieldAccessRe) {
		amp := stripped[m[2]:m[3]]
		receiver := strings.TrimPrefix(stripped[m[4]:m[5]], "$")
		field := stripped[m[6]:m[7]]
		after := strings.TrimLeft(stripped[m[7]:], " \t")
		if strings.HasPrefix(after, "(") {
			continue // method call, handled by receiver-call resolution
		}
		access := fieldAccess{Receiver: receiver, Field: field, AddressOf: amp == "&", Write: isAssignTarget(after)}
		key := receiver + "." + field
		switch {
		case access.AddressOf:
			key += "&"
		case access.Write:
			key += "w"
		default:
			key += "r"
		}
		if seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, access)
	}
	return out
}

// isAssignTarget reports whether the text immediately after a field reference
// makes it the target of a write.
func isAssignTarget(after string) bool {
	if strings.HasPrefix(after, "==") {
		return false
	}
	if strings.HasPrefix(after, "=") {
		return true
	}
	for _, op := range []string{"+=", "-=", "*=", "/=", "%=", "|=", "&=", "^=", "<<=", ">>=", "++", "--"} {
		if strings.HasPrefix(after, op) {
			return true
		}
	}
	return false
}

// goReceiverVar returns the receiver variable name from a Go method signature
// (`func (a *T) M(...)` -> "a"), so a.field accesses resolve to the enclosing
// type. Empty for non-Go or non-method signatures.
func goReceiverVar(signature string) string {
	if m := goReceiverRe.FindStringSubmatch(signature); m != nil {
		return m[1]
	}
	return ""
}

// receiverCall is a `receiver.method(` / `receiver->method(` call site, used by
// receiver-type call resolution.
type receiverCall struct {
	Receiver string
	Method   string
	Args     string
	// Hops is the number of `->`/`.` method segments in the flattened receiver
	// chain that produced this call. It is set only by perlReceiverCalls, which
	// flattens a whole chain (`$url->path->to_string`) to {head-receiver,
	// terminal-method}: a value of 2 or more means Method is NOT invoked directly
	// on Receiver but on an intermediate object, so type-inferred receiver
	// resolution must not attribute Method to Receiver's package. Every other
	// extractor leaves Hops at its zero value 0, which denotes a structurally
	// single-hop `receiver.method` call — receiverCallRe and the language
	// scanners capture adjacent receiver/method tokens — and is treated as
	// single-hop-eligible.
	Hops int
	// SetterAssign marks a call synthesized from a property-assignment
	// (`obj.prop = x`), set only by dartSetterAssignmentCalls. Such a call
	// invokes the SETTER accessor; for a read-write property (same-named getter
	// and setter) the shared short-name method index collapses to one accessor,
	// so the resolver consults this flag to prefer the setter deterministically.
	SetterAssign bool
}

var receiverCallRe = regexp.MustCompile(`([A-Za-z_$][\w$]*)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*(?:<[^>\n;{}()]*>)?\(`)

// receiverCalls extracts distinct receiver.method() call sites from a code
// block (literals and comments stripped). Leading `$` is dropped so PHP
// receivers line up with variable names.
func receiverCalls(body symbolBody) []receiverCall {
	return receiverCallsForLanguage(body, "")
}

// Check only the tokens immediately left of the receiver. Searching the
// whole prefix at each call would rescan long function bodies repeatedly.
func pythonSelfPrefix(prefix string) bool {
	const spaces = " \t\r\n\f"
	left, ok := strings.CutSuffix(strings.TrimRight(prefix, spaces), ".")
	if !ok {
		return false
	}
	before, ok := strings.CutSuffix(strings.TrimRight(left, spaces), "self")
	return ok && (before == "" || !isIdentifierByte(before[len(before)-1]))
}

func receiverCallsForLanguage(body symbolBody, language string) []receiverCall {
	stripped := body.stripped
	var out []receiverCall
	seen := map[string]bool{}
	for _, m := range body.relationMatchIndices(receiverCallRe) {
		if len(m) < 6 {
			continue
		}
		// Resolve self.field.method() through the Python scope walker.
		// Filter before deduplication so a separate local call still counts.
		if language == "Python" && pythonSelfPrefix(stripped[:m[2]]) {
			continue
		}
		receiver := strings.TrimPrefix(stripped[m[2]:m[3]], "$")
		method := stripped[m[4]:m[5]]
		key := receiver + "." + method
		if receiver == "" || seen[key] {
			continue
		}
		open := m[1] - 1
		close := matchingParen(stripped, open)
		args := ""
		if close > open {
			args = stripped[open+1 : close]
		}
		seen[key] = true
		out = append(out, receiverCall{Receiver: receiver, Method: method, Args: args})
	}
	return out
}

// typedMethodCall is a `new Type().method(` / `Type().method(` call site. It is
// intentionally limited to direct constructor chains so relation extraction can
// resolve the receiver without tracking arbitrary returned values.
type typedMethodCall struct {
	TypeName string
	Method   string
	Detail   string
}

type returnedMethodCall struct {
	Factory string
	Method  string
	Detail  string
}

type returnedMethodChainCall struct {
	Factory     string
	FirstMethod string
	Method      string
	Detail      string
}

type returnedMethodDeepChainCall struct {
	Factory string
	Methods []string
	Detail  string
}

type typedMethodChainCall struct {
	TypeName    string
	FirstMethod string
	Method      string
	Detail      string
}

type typedMethodDeepChainCall struct {
	TypeName string
	Methods  []string
	Detail   string
}

var (
	newCtorMethodDeepChainCallRe = regexp.MustCompile(`\bnew\s+([A-Z][A-Za-z0-9_]*)\s*\([^)]*\)\s*\.\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*\.\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*\.\s*([A-Za-z_]\w*)\s*\(`)
	ctorMethodDeepChainCallRe    = regexp.MustCompile(`\b([A-Z][A-Za-z0-9_]*)\s*\([^)]*\)\s*\.\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*\.\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*\.\s*([A-Za-z_]\w*)\s*\(`)
	returnedMethodDeepChainRe    = regexp.MustCompile(`\b([A-Za-z_$][\w$]*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\(`)
	newCtorMethodChainCallRe     = regexp.MustCompile(`\bnew\s+([A-Z][A-Za-z0-9_]*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\(`)
	ctorMethodChainCallRe        = regexp.MustCompile(`\b([A-Z][A-Za-z0-9_]*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\(`)
	returnedMethodChainCallRe    = regexp.MustCompile(`\b([A-Za-z_$][\w$]*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\(`)
	newCtorMethodCallRe          = regexp.MustCompile(`\bnew\s+([A-Z][A-Za-z0-9_]*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\(`)
	ctorMethodCallRe             = regexp.MustCompile(`\b([A-Z][A-Za-z0-9_]*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\(`)
	returnedMethodCallRe         = regexp.MustCompile(`\b([A-Za-z_$][\w$]*)\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*\(`)
)

func chainedConstructorCalls(body symbolBody) []typedMethodCall {
	var out []typedMethodCall
	seen := map[string]bool{}
	add := func(typeName, method, detail string) {
		key := typeName + "." + method
		if typeName == "" || method == "" || seen[key] {
			return
		}
		seen[key] = true
		out = append(out, typedMethodCall{TypeName: typeName, Method: method, Detail: detail})
	}
	for _, m := range body.relationMatches(newCtorMethodCallRe) {
		add(m[1], m[2], "new "+m[1]+"()."+m[2])
	}
	for _, m := range body.relationMatches(ctorMethodCallRe) {
		add(m[1], m[2], m[1]+"()."+m[2])
	}
	return out
}

func returnedReceiverCalls(body symbolBody) []returnedMethodCall {
	var out []returnedMethodCall
	seen := map[string]bool{}
	for _, m := range body.relationMatches(returnedMethodCallRe) {
		if len(m) != 3 {
			continue
		}
		factory := strings.TrimPrefix(m[1], "$")
		if factory == "" || factory == "new" || isCapitalized(factory) {
			continue
		}
		key := factory + "." + m[2]
		if seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, returnedMethodCall{Factory: factory, Method: m[2], Detail: factory + "()." + m[2]})
	}
	return out
}

func chainedConstructorReturnCalls(body symbolBody) []typedMethodChainCall {
	var out []typedMethodChainCall
	seen := map[string]bool{}
	add := func(typeName, firstMethod, method, detail string) {
		key := typeName + "." + firstMethod + "." + method
		if typeName == "" || firstMethod == "" || method == "" || seen[key] {
			return
		}
		seen[key] = true
		out = append(out, typedMethodChainCall{TypeName: typeName, FirstMethod: firstMethod, Method: method, Detail: detail})
	}
	for _, m := range body.relationMatches(newCtorMethodChainCallRe) {
		if len(m) == 4 {
			add(m[1], m[2], m[3], "new "+m[1]+"()."+m[2]+"()."+m[3])
		}
	}
	for _, m := range body.relationMatches(ctorMethodChainCallRe) {
		if len(m) == 4 {
			add(m[1], m[2], m[3], m[1]+"()."+m[2]+"()."+m[3])
		}
	}
	return out
}

func chainedConstructorDeepReturnCalls(body symbolBody) []typedMethodDeepChainCall {
	var out []typedMethodDeepChainCall
	seen := map[string]bool{}
	add := func(typeName string, methods []string, detail string) {
		key := typeName + "." + strings.Join(methods, ".")
		if typeName == "" || len(methods) < 3 || seen[key] {
			return
		}
		for _, method := range methods {
			if method == "" {
				return
			}
		}
		seen[key] = true
		out = append(out, typedMethodDeepChainCall{TypeName: typeName, Methods: methods, Detail: detail})
	}
	for _, m := range body.relationMatches(newCtorMethodDeepChainCallRe) {
		if len(m) == 5 {
			add(m[1], []string{m[2], m[3], m[4]}, "new "+m[1]+"()."+m[2]+"()."+m[3]+"()."+m[4])
		}
	}
	for _, m := range body.relationMatches(ctorMethodDeepChainCallRe) {
		if len(m) == 5 {
			add(m[1], []string{m[2], m[3], m[4]}, m[1]+"()."+m[2]+"()."+m[3]+"()."+m[4])
		}
	}
	return out
}

func returnedReceiverChainCalls(body symbolBody) []returnedMethodChainCall {
	var out []returnedMethodChainCall
	seen := map[string]bool{}
	for _, m := range body.relationMatches(returnedMethodChainCallRe) {
		if len(m) != 4 {
			continue
		}
		factory := strings.TrimPrefix(m[1], "$")
		if factory == "" || factory == "new" || isCapitalized(factory) {
			continue
		}
		key := factory + "." + m[2] + "." + m[3]
		if seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, returnedMethodChainCall{Factory: factory, FirstMethod: m[2], Method: m[3], Detail: factory + "()." + m[2] + "()." + m[3]})
	}
	return out
}

func returnedReceiverDeepChainCalls(body symbolBody) []returnedMethodDeepChainCall {
	var out []returnedMethodDeepChainCall
	seen := map[string]bool{}
	for _, m := range body.relationMatches(returnedMethodDeepChainRe) {
		if len(m) != 5 {
			continue
		}
		factory := strings.TrimPrefix(m[1], "$")
		if factory == "" || factory == "new" || isCapitalized(factory) {
			continue
		}
		methods := []string{m[2], m[3], m[4]}
		key := factory + "." + strings.Join(methods, ".")
		if seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, returnedMethodDeepChainCall{Factory: factory, Methods: methods, Detail: factory + "()." + strings.Join(methods, "().")})
	}
	return out
}

// interfaceBodyRe locates an interface body inside a type-like symbol's
// signature. A Go interface's method set lives inside the type declaration
// (there is no body-like child node to cut at), so the collapsed one-line
// signature carries every declared method as `Name(...)`.
var interfaceBodyRe = regexp.MustCompile(`\binterface\s*\{`)

// interfaceSignatureDeclaresMethod reports whether a type-like symbol's
// signature contains an interface body that declares the given method name.
// Languages whose interface members are real symbols never need this check
// (their methodsByContainer lookup succeeds and their signatures carry no
// body); it exists so interface-typed values can still resolve calls.
func interfaceSignatureDeclaresMethod(signature, method string) bool {
	if method == "" {
		return false
	}
	loc := interfaceBodyRe.FindStringIndex(signature)
	if loc == nil {
		return false
	}
	// The `interface {` must be the type's OWN body, not an anonymous interface
	// field embedded in a struct (`struct { hooks interface{ Reload() } }`) — that
	// would falsely report the struct as declaring the field's method. A struct
	// keyword before the interface means it is embedded, so it does not count.
	if strings.Contains(signature[:loc[0]], "struct") {
		return false
	}
	body := signature[loc[1]:]
	for start := 0; ; {
		i := strings.Index(body[start:], method)
		if i < 0 {
			return false
		}
		i += start
		end := i + len(method)
		boundaryBefore := i == 0 || !identifierByte(body[i-1])
		if boundaryBefore && end < len(body) && body[end] == '(' {
			return true
		}
		start = i + 1
	}
}

// identifierByte reports whether a byte can be part of an identifier (or a
// qualifier dot), used for word-boundary checks in collapsed signatures.
func identifierByte(b byte) bool {
	return b == '_' || b == '.' || ('0' <= b && b <= '9') || ('a' <= b && b <= 'z') || ('A' <= b && b <= 'Z')
}

func isCapitalized(value string) bool {
	if value == "" {
		return false
	}
	r := rune(value[0])
	return r >= 'A' && r <= 'Z'
}

var (
	newAssignRe           = regexp.MustCompile(`([A-Za-z_$][\w$]*)\s*:?=\s*new\s+([A-Za-z_]\w*)`)
	ctorAssignRe          = regexp.MustCompile(`([A-Za-z_$][\w$]*)\s*:?=\s*&?([A-Z][A-Za-z0-9_]*)\s*[({]`)
	factoryReturnAssignRe = regexp.MustCompile(`([A-Za-z_$][\w$]*)\s*(?::[^=\n]+)?\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(`)
	// C#-style declarations that carry the variable's type at a use site:
	// `out HttpConnectionPool? pool` (argument-position out-declaration) and
	// `HttpConnectionPool? pool;` / `= ...` (nullable-annotated local).
	// Both require a capitalized type followed by the variable name, so
	// name-first languages (Go `out Type`) cannot match.
	outParamDeclRe      = regexp.MustCompile(`\bout\s+([A-Z][A-Za-z0-9_]*)(?:<[^;()<>]*>)?\s*\??\s+([A-Za-z_]\w*)\b`)
	nullableLocalDeclRe = regexp.MustCompile(`\b([A-Z][A-Za-z0-9_]*)(?:<[^;()<>]*>)?\?\s+([A-Za-z_]\w*)\s*[;=]`)
)

// localVarTypes infers a best-effort variable -> type-name map from constructor
// assignments inside a block: `x = new Type(...)`, `x = Type(...)` (capitalized,
// e.g. Python), and `x := Type{...}` / `&Type{...}` (Go). Capitalization keeps
// the heuristic conservative; results feed type-inferred call resolution.
func localVarTypes(body symbolBody) map[string]string {
	out := map[string]string{}
	for _, m := range body.relationMatches(newAssignRe) {
		out[strings.TrimPrefix(m[1], "$")] = m[2]
	}
	for _, m := range body.relationMatches(ctorAssignRe) {
		name := strings.TrimPrefix(m[1], "$")
		if _, exists := out[name]; !exists {
			out[name] = m[2]
		}
	}
	for _, re := range []*regexp.Regexp{outParamDeclRe, nullableLocalDeclRe} {
		for _, m := range body.relationMatches(re) {
			name := m[2]
			if _, exists := out[name]; !exists {
				out[name] = m[1]
			}
		}
	}
	return out
}

func factoryReturnVarTypes(body symbolBody, filePath string, returnTypesBySymbolNameAndFile map[string]map[string][]string) map[string]string {
	out := map[string]string{}
	for _, m := range body.relationMatches(factoryReturnAssignRe) {
		if len(m) != 3 {
			continue
		}
		name := strings.TrimPrefix(m[1], "$")
		factory := strings.TrimPrefix(m[2], "$")
		if name == "" || factory == "" || factory == "new" || isCapitalized(factory) {
			continue
		}
		types := returnTypesBySymbolNameAndFile[factory][filePath]
		if len(types) == 0 {
			continue
		}
		out[name] = types[0]
	}
	return out
}

var (
	parameterVarTypesColonParamRe     = regexp.MustCompile(`^\s*\$?([A-Za-z_][A-Za-z0-9_]*)\??\s*:\s*(?:&\s*)*(?:'[A-Za-z_]\w*\s+)?(?:mut\s+)?\??([A-Z][A-Za-z0-9_]*)\b`)
	parameterVarTypesTypeFirstParamRe = regexp.MustCompile(`^\s*(?:(?:final|out|ref|in|params|this|scoped|readonly)\s+)*(?:[*&]\s*)?([A-Z][A-Za-z0-9_]*)\s*\??\s+\$?([A-Za-z_][A-Za-z0-9_]*)\b`)
	parameterVarTypesNameFirstParamRe = regexp.MustCompile(`^\s*\$?([A-Za-z_][A-Za-z0-9_]*)\s+(?:[*&]\s*)?([A-Z][A-Za-z0-9_]*)\b`)
)

func parameterVarTypes(signature string) map[string]string {
	out := map[string]string{}
	start := strings.Index(signature, "(")
	end := strings.LastIndex(signature, ")")
	if start < 0 || end <= start {
		return out
	}
	params := strings.Split(stripGenerics(signature[start+1:end]), ",")
	// After `name:`, skip Rust reference / lifetime / mut prefixes (`&`, `&mut`,
	// `&'a`) before the type, so `bytes: &mut Bytes` registers bytes -> Bytes.
	// Harmless for the other colon-style languages (they have no such prefix).
	// Leading modifiers cover Java (`final`) and C# parameter modifiers
	// (`out`/`ref`/`in`/`params`/`this`/`scoped`/`readonly`); a trailing
	// `?` on the type is C#'s nullable annotation (`out HttpConnectionPool?
	// pool` must register pool -> HttpConnectionPool, not out -> ...).
	for _, param := range params {
		param = strings.TrimSpace(strings.SplitN(param, "=", 2)[0])
		if param == "" {
			continue
		}
		if m := parameterVarTypesColonParamRe.FindStringSubmatch(param); len(m) == 3 {
			out[m[1]] = m[2]
			continue
		}
		if m := parameterVarTypesTypeFirstParamRe.FindStringSubmatch(param); len(m) == 3 {
			out[m[2]] = m[1]
			continue
		}
		if m := parameterVarTypesNameFirstParamRe.FindStringSubmatch(param); len(m) == 3 {
			out[m[1]] = m[2]
		}
	}
	delete(out, "self")
	delete(out, "this")
	return out
}

// stripGenerics removes balanced <...> sections so type lists can be split on
// commas without splitting inside generic parameters.
func stripGenerics(s string) string {
	var b strings.Builder
	depth := 0
	for _, r := range s {
		switch r {
		case '<':
			depth++
		case '>':
			if depth > 0 {
				depth--
			}
		default:
			if depth == 0 {
				b.WriteRune(r)
			}
		}
	}
	return b.String()
}

// splitTypeList splits a comma-separated type list into bare short type names,
// dropping generic parameters, package/namespace qualifiers, and non-identifier
// noise.
func splitTypeList(s string) []string {
	s = stripGenerics(s)
	var out []string
	for _, part := range strings.Split(s, ",") {
		name := lastTypeSegment(part)
		if isTypeName(name) {
			out = append(out, name)
		}
	}
	return out
}

func lastTypeSegment(part string) string {
	part = strings.TrimSpace(part)
	part = strings.TrimSuffix(part, "{")
	part = strings.TrimSpace(part)
	if i := strings.LastIndexAny(part, ".\\:"); i >= 0 {
		part = part[i+1:]
	}
	return strings.TrimSpace(part)
}

func isTypeName(name string) bool {
	if name == "" {
		return false
	}
	for i, r := range name {
		switch {
		case r >= 'a' && r <= 'z', r >= 'A' && r <= 'Z', r == '_':
		case r >= '0' && r <= '9' && i > 0:
		default:
			return false
		}
	}
	return true
}

var (
	// `buf *bytes.Buffer`, `r []pkg.Type` — a name bound to a package-qualified type.
	qualifiedTypedDeclRe = regexp.MustCompile(`\b([A-Za-z_]\w*)\s+[*&\[\]]*([a-z]\w*)\.[A-Z]\w*`)
	// Same shape, keeping the TYPE as well: `comm communicator.Communicator`,
	// `var c *ssh.Communicator`. Used to type a receiver whose declared type is
	// package-qualified — parameterVarTypes only understands bare type names, so
	// before this a parameter of an imported type had no receiver type at all.
	qualifiedTypedDeclWithTypeRe = regexp.MustCompile(`\b([A-Za-z_]\w*)\s+[*&\[\]]*([a-z]\w*)\.([A-Z]\w*)`)
	// `c := svc.New(...)`, `c = &pkg.Thing{...}` — a name bound to a package value.
	qualifiedAssignRe = regexp.MustCompile(`\b([A-Za-z_]\w*)\s*:?=\s*&?([a-z]\w*)\.`)
)

// importedReceiverVarTypes maps each local variable or parameter whose declared
// type (or assigned value) is package-qualified — e.g. `buf *bytes.Buffer` or
// `c := svc.New()` — to that package qualifier, keeping only qualifiers that are
// imports of the file. Package-qualified types are never captured as local
// symbols, so this is how receiver-call resolution recognises a value of an
// external type even when its bare type name was never resolved.
func importedReceiverVarTypes(signature string, body symbolBody, importsByName map[string][]string, goModules goModuleIndex) map[string]string {
	out := map[string]string{}
	add := func(matches [][]string) {
		for _, m := range matches {
			if len(m) != 3 {
				continue
			}
			name, pkg := m[1], m[2]
			if _, exists := out[name]; exists {
				continue
			}
			paths := importsByName[pkg]
			if len(paths) == 0 {
				continue
			}
			// A receiver qualified by an in-repository package (any module the
			// repo declares — a sibling package imported from examples/, or a
			// package in a nested tools/ module) is NOT external: its methods
			// are local symbols, so the unique-method fallback should still
			// resolve them. Only genuinely external receivers (stdlib/third-
			// party) are recorded for suppression.
			if importPathsInModule(paths, goModules) {
				continue
			}
			out[name] = pkg
		}
	}
	stripped := body.stripped
	add(qualifiedTypedDeclRe.FindAllStringSubmatch(signature, -1))
	add(qualifiedTypedDeclRe.FindAllStringSubmatch(stripped, -1))
	add(qualifiedAssignRe.FindAllStringSubmatch(stripped, -1))
	delete(out, "this")
	delete(out, "self")
	return out
}

// goInModuleQualifiedReceiverTypes maps each Go parameter or local whose declared
// type is package-qualified by an IN-MODULE import (`comm
// communicator.Communicator`) to that {package alias, type} pair.
//
// parameterVarTypes requires a bare, capitalised type name, so a parameter of an
// imported type was never typed at all: terraform's
// `runScripts(..., comm communicator.Communicator, ...)` left `comm` untyped, and
// every `comm.Connect/Disconnect/Upload` call fell through to the
// globally-unique-name tier, which cannot fire because the interface and each of
// its implementations share the method name. External (stdlib/third-party)
// qualifiers are excluded — their methods are not local symbols, and
// importedReceiverVarTypes already records them for suppression.
func goInModuleQualifiedReceiverTypes(signature string, body symbolBody, importsByName map[string][]string, goModules goModuleIndex) map[string]pkgQualType {
	out := map[string]pkgQualType{}
	if goModules.empty() {
		return out
	}
	add := func(text string) {
		for _, m := range qualifiedTypedDeclWithTypeRe.FindAllStringSubmatch(text, -1) {
			if len(m) != 4 {
				continue
			}
			name, pkg, typeName := m[1], m[2], m[3]
			if name == "this" || name == "self" || name == "func" {
				continue
			}
			if _, exists := out[name]; exists {
				continue
			}
			if !importPathsInModule(importsByName[pkg], goModules) {
				continue
			}
			out[name] = pkgQualType{alias: pkg, typeName: typeName}
		}
	}
	add(signature)
	add(body.stripped)
	return out
}

// importPathsInModule reports whether any resolved import path belongs to a Go
// module THIS REPOSITORY declares — the root module or any nested one. Such a
// qualifier names in-repository source, not an external dependency.
//
// Asking only about the root module misclassified every package of a nested
// module (tools/go.mod declaring example.com/tool) as third-party, which
// suppressed its receivers as external and dropped their call edges.
func importPathsInModule(paths []string, goModules goModuleIndex) bool {
	for _, p := range paths {
		if goModules.ownsImport(p) {
			return true
		}
	}
	return false
}

// goSignatureResultList returns the result-list text of a collapsed Go
// function/method signature and whether it was parenthesized. The receiver
// group, function name (with any type-parameter list), and parameter group
// are skipped positionally, so the extraction is exact where
// splitSignatureTypes — which keys off the signature's first "(" and
// therefore treats a method receiver as the parameter list — is not.
func goSignatureResultList(signature string) (string, bool) {
	rest, ok := strings.CutPrefix(strings.TrimSpace(signature), "func")
	if !ok {
		return "", false
	}
	rest = strings.TrimSpace(rest)
	if strings.HasPrefix(rest, "(") { // method receiver
		close := matchingParen(rest, 0)
		if close < 0 {
			return "", false
		}
		rest = strings.TrimSpace(rest[close+1:])
	}
	i := 0 // function name
	for i < len(rest) && identifierByte(rest[i]) && rest[i] != '.' {
		i++
	}
	if i == 0 {
		return "", false
	}
	rest = rest[i:]
	if strings.HasPrefix(rest, "[") { // type-parameter list
		depth, j := 0, 0
		for ; j < len(rest); j++ {
			switch rest[j] {
			case '[':
				depth++
			case ']':
				depth--
			}
			if depth == 0 {
				break
			}
		}
		if j >= len(rest) {
			return "", false
		}
		rest = rest[j+1:]
	}
	rest = strings.TrimSpace(rest)
	if !strings.HasPrefix(rest, "(") { // parameter list
		return "", false
	}
	close := matchingParen(rest, 0)
	if close < 0 {
		return "", false
	}
	results := strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(rest[close+1:]), "{"))
	if strings.HasPrefix(results, "(") {
		end := matchingParen(results, 0)
		if end < 0 {
			return "", false
		}
		return strings.TrimSpace(results[1:end]), true
	}
	return results, false
}

// goBareTypeName reduces a Go type expression to its bare short type name
// (`*Command` -> Command, `[]*pkg.Item` -> Item), returning "" for builtin
// results and shapes that cannot type a receiver (func types, maps, chans).
func goBareTypeName(typeText string) string {
	typeText = strings.TrimSpace(typeText)
	for {
		switch {
		case strings.HasPrefix(typeText, "*"), strings.HasPrefix(typeText, "&"):
			typeText = typeText[1:]
		case strings.HasPrefix(typeText, "[]"):
			typeText = typeText[2:]
		case strings.HasPrefix(typeText, "..."):
			typeText = typeText[3:]
		default:
			if i := strings.LastIndex(typeText, "."); i >= 0 {
				typeText = typeText[i+1:]
			}
			if !isTypeName(typeText) || !likelyUserTypeName(typeText) {
				return ""
			}
			return typeText
		}
	}
}

// goResultListNamed reports whether a parenthesized Go result list declares
// named results. Go results are either all named or all unnamed, so one
// explicit name+type entry marks the whole list.
func goResultListNamed(entries []string) bool {
	for _, entry := range entries {
		if len(strings.Fields(entry)) >= 2 {
			return true
		}
	}
	return false
}

// goNamedResultVarTypes maps a Go signature's named result parameters to
// their bare type names (`func (c *Command) ExecuteC() (cmd *Command, err
// error)` types cmd as Command). Named results declare typed locals exactly
// like parameters; bare entries share the next explicit type, mirroring
// grouped parameters (`a, b int`).
func goNamedResultVarTypes(signature string) map[string]string {
	out := map[string]string{}
	results, parenthesized := goSignatureResultList(signature)
	if !parenthesized || results == "" {
		return out
	}
	entries := splitTopLevelCommas(results)
	if !goResultListNamed(entries) {
		return out
	}
	carried := ""
	for i := len(entries) - 1; i >= 0; i-- {
		fields := strings.Fields(entries[i])
		if len(fields) == 0 {
			continue
		}
		if len(fields) >= 2 {
			carried = goBareTypeName(strings.Join(fields[1:], " "))
		}
		name := fields[0]
		if carried == "" || name == "_" || !isTypeName(name) {
			continue
		}
		out[name] = carried
	}
	return out
}

// goFirstResultType returns the bare type name of a Go signature's first
// result (`func (c *Command) Find(args []string) (*Command, []string,
// error)` -> Command), or "" when there is none or it is not a plain named
// type.
func goFirstResultType(signature string) string {
	results, parenthesized := goSignatureResultList(signature)
	if results == "" {
		return ""
	}
	if !parenthesized {
		return goBareTypeName(results)
	}
	entries := splitTopLevelCommas(results)
	if len(entries) == 0 {
		return ""
	}
	if !goResultListNamed(entries) {
		return goBareTypeName(entries[0])
	}
	// Named list: the first result's type is its own explicit type or the
	// next explicit one (`a, b Type`).
	for _, entry := range entries {
		if fields := strings.Fields(entry); len(fields) >= 2 {
			return goBareTypeName(strings.Join(fields[1:], " "))
		}
	}
	return ""
}

// goMultiAssignRe matches a statement-position Go multi-value assignment
// whose right-hand side is a single (possibly receiver-qualified) call:
// `cmd, flags, err := c.Find(args)` / `cmd, flags, err = c.Traverse(args)`,
// including the `if v, ok := f(); ...` header form. The first assigned
// variable and the called name are captured.
var goMultiAssignRe = regexp.MustCompile(`(?m)(?:^|;)[^\S\n]*(?:(?:if|for)\s+)?([A-Za-z_]\w*)(?:\s*,\s*[A-Za-z_]\w*)+\s*:?=\s*((?:[A-Za-z_]\w*\s*\.\s*)*)([A-Za-z_]\w*)\s*\(`)

// goMultiAssignReturnVarTypes types the first variable of Go multi-value
// assignments from the called function's declared first result — the generic
// factory-assignment scan (factoryReturnVarTypes) matches only
// single-variable, unqualified factories, so receivers like the `cmd` of
// `cmd, flags, err := c.Find(args)` stayed untyped.
func goMultiAssignReturnVarTypes(body symbolBody, from SymbolRecord, symbolsByShortName map[string][]SymbolRecord) map[string]string {
	stripped := body.stripped
	out := map[string]string{}
	for _, m := range goMultiAssignRe.FindAllStringSubmatch(stripped, -1) {
		if len(m) != 4 {
			continue
		}
		name, qualifier, callee := m[1], m[2], m[3]
		if name == "" || name == "_" {
			continue
		}
		if _, exists := out[name]; exists {
			continue
		}
		// A receiver-qualified callee (`c.Find(...)`) is definitionally a method,
		// so resolving it against package-level functions of the same short name
		// mis-types the receiver. Restrict qualified calls to method candidates.
		methodOnly := strings.TrimSpace(qualifier) != ""
		if typeName := goFirstResultTypeForCallable(callee, from, symbolsByShortName, methodOnly); typeName != "" {
			out[name] = typeName
		}
	}
	return out
}

// goFirstResultTypeForCallable resolves a called short name to its declared
// first result type. Candidates are tiered the same way receiver-call
// resolution tiers targets — same file, then the caller's directory (a Go
// package spans a directory), then the workspace — and a tier only answers
// when every candidate in it agrees.
func goFirstResultTypeForCallable(name string, from SymbolRecord, symbolsByShortName map[string][]SymbolRecord, methodOnly bool) string {
	var sameFile, sameDir, workspace []string
	dir := filepath.ToSlash(filepath.Dir(from.FilePath))
	for _, candidate := range symbolsByShortName[name] {
		if candidate.Language != "Go" || (candidate.Kind != "function" && candidate.Kind != "method") {
			continue
		}
		// Qualified calls resolve only against methods (see caller); a package
		// function of the same short name is not a valid target for `x.name()`.
		if methodOnly && candidate.Kind != "method" {
			continue
		}
		typeName := goFirstResultType(candidate.Signature)
		if typeName == "" {
			continue
		}
		workspace = append(workspace, typeName)
		if candidate.FilePath == from.FilePath {
			sameFile = append(sameFile, typeName)
		} else if filepath.ToSlash(filepath.Dir(candidate.FilePath)) == dir {
			sameDir = append(sameDir, typeName)
		}
	}
	for _, tier := range [][]string{sameFile, sameDir, workspace} {
		if len(tier) == 0 {
			continue
		}
		agreed := tier[0]
		for _, typeName := range tier[1:] {
			if typeName != agreed {
				return ""
			}
		}
		return agreed
	}
	return ""
}

// phpDocblockFuncRe pairs a docblock with the PHP function/method declared
// immediately after it; phpDocReturnTagRe pulls the '@return' type out of
// the docblock body.
var (
	phpDocblockFuncRe  = regexp.MustCompile(`(?s)/\*\*(.*?)\*/\s*(?:(?:abstract|final|public|protected|private|static)\s+)*function\s+&?([A-Za-z_]\w*)\s*\(`)
	phpDocReturnTagRe  = regexp.MustCompile(`@return\s+([\\\w|]+)`)
	phpDocPrimitiveSet = map[string]bool{
		"array": true, "bool": true, "boolean": true, "callable": true,
		"false": true, "float": true, "int": true, "integer": true,
		"iterable": true, "mixed": true, "never": true, "null": true,
		"object": true, "resource": true, "self": true, "static": true,
		"string": true, "true": true, "void": true, "this": true,
	}
)

// phpDocblockReturnTypes maps each PHP function/method name in a file to the
// class-like '@return' type of its docblock. WordPress-era PHP declares
// return types in docblocks rather than native hints, so this is the only
// source for factory-return receiver inference there ('@return
// WP_REST_Server' lets rest_get_server()->dispatch() resolve). Union types
// take their first class-like member; FQCNs reduce to the short class name.
func phpDocblockReturnTypes(content string) map[string]string {
	out := map[string]string{}
	for _, m := range phpDocblockFuncRe.FindAllStringSubmatch(content, -1) {
		doc, name := m[1], m[2]
		tag := phpDocReturnTagRe.FindStringSubmatch(doc)
		if tag == nil {
			continue
		}
		for _, alt := range strings.Split(tag[1], "|") {
			alt = strings.TrimPrefix(alt, "\\")
			if i := strings.LastIndex(alt, "\\"); i >= 0 {
				alt = alt[i+1:]
			}
			if alt == "" || phpDocPrimitiveSet[strings.ToLower(alt)] || !isCapitalized(alt) {
				continue
			}
			if _, exists := out[name]; !exists {
				out[name] = alt
			}
			break
		}
	}
	return out
}
