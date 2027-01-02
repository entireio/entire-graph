package sem

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	goast "go/ast"
	goparser "go/parser"
	gotoken "go/token"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"time"

	clojure "github.com/entireio/entire-graph/internal/sem/grammars/clojure"
	csharp "github.com/entireio/entire-graph/internal/sem/grammars/csharp"
	dart "github.com/entireio/entire-graph/internal/sem/grammars/dart"
	erlang "github.com/entireio/entire-graph/internal/sem/grammars/erlang"
	fsharp "github.com/entireio/entire-graph/internal/sem/grammars/fsharp"
	haskell "github.com/entireio/entire-graph/internal/sem/grammars/haskell"
	julia "github.com/entireio/entire-graph/internal/sem/grammars/julia"
	objc "github.com/entireio/entire-graph/internal/sem/grammars/objc"
	perl "github.com/entireio/entire-graph/internal/sem/grammars/perl"
	rlang "github.com/entireio/entire-graph/internal/sem/grammars/r"
	rust "github.com/entireio/entire-graph/internal/sem/grammars/rust"
	sqlgrammar "github.com/entireio/entire-graph/internal/sem/grammars/sql"
	swift "github.com/entireio/entire-graph/internal/sem/grammars/swift"
	zig "github.com/entireio/entire-graph/internal/sem/grammars/zig"
	"github.com/entireio/entire-graph/internal/sem/zsh"
	sitter "github.com/smacker/go-tree-sitter"
	"github.com/smacker/go-tree-sitter/bash"
	"github.com/smacker/go-tree-sitter/c"
	"github.com/smacker/go-tree-sitter/cpp"
	"github.com/smacker/go-tree-sitter/cue"
	"github.com/smacker/go-tree-sitter/elixir"
	"github.com/smacker/go-tree-sitter/golang"
	"github.com/smacker/go-tree-sitter/hcl"
	"github.com/smacker/go-tree-sitter/java"
	"github.com/smacker/go-tree-sitter/javascript"
	"github.com/smacker/go-tree-sitter/kotlin"
	"github.com/smacker/go-tree-sitter/lua"
	"github.com/smacker/go-tree-sitter/ocaml"
	"github.com/smacker/go-tree-sitter/php"
	"github.com/smacker/go-tree-sitter/protobuf"
	"github.com/smacker/go-tree-sitter/python"
	"github.com/smacker/go-tree-sitter/ruby"
	"github.com/smacker/go-tree-sitter/scala"
	treesittertsx "github.com/smacker/go-tree-sitter/typescript/tsx"
	treesitterts "github.com/smacker/go-tree-sitter/typescript/typescript"
	treesitteryaml "github.com/smacker/go-tree-sitter/yaml"
)

type languageSpec struct {
	language      string
	grammar       *sitter.Language
	inventoryOnly bool
}

var treeSitterLanguages = map[string]languageSpec{
	".bash":     {language: "Bash", grammar: bash.GetLanguage()},
	".c":        {language: "C", grammar: c.GetLanguage()},
	".cc":       {language: "C++", grammar: cpp.GetLanguage()},
	".cpp":      {language: "C++", grammar: cpp.GetLanguage()},
	".clj":      {language: "Clojure", grammar: clojure.GetLanguage()},
	".cljc":     {language: "Clojure", grammar: clojure.GetLanguage()},
	".cljs":     {language: "ClojureScript", grammar: clojure.GetLanguage()},
	".cs":       {language: "C#", grammar: csharp.GetLanguage()},
	".cue":      {language: "CUE", grammar: cue.GetLanguage()},
	".cxx":      {language: "C++", grammar: cpp.GetLanguage()},
	".dart":     {language: "Dart", grammar: dart.GetLanguage()},
	".erl":      {language: "Erlang", grammar: erlang.GetLanguage()},
	".ex":       {language: "Elixir", grammar: elixir.GetLanguage()},
	".exs":      {language: "Elixir", grammar: elixir.GetLanguage()},
	".hrl":      {language: "Erlang", grammar: erlang.GetLanguage()},
	".fs":       {language: "F#", grammar: fsharp.GetLanguage()},
	".fsi":      {language: "F#", grammar: fsharp.GetLanguage()},
	".fsscript": {language: "F#", grammar: fsharp.GetLanguage()},
	".fsx":      {language: "F#", grammar: fsharp.GetLanguage()},
	".go":       {language: "Go", grammar: golang.GetLanguage()},
	// Groovy has no grammar entry: it routes to the dedicated structural
	// parser in groovy.go (the best available tree-sitter-groovy grammar
	// fails on fundamental Groovy syntax).
	".gradle":     {language: "Groovy"},
	".groovy":     {language: "Groovy"},
	".gvy":        {language: "Groovy"},
	".h":          {language: "C", grammar: c.GetLanguage()},
	".hcl":        {language: "HCL", grammar: hcl.GetLanguage()},
	".html":       {language: "HTML"},
	".hh":         {language: "C++", grammar: cpp.GetLanguage()},
	".hs":         {language: "Haskell", grammar: haskell.GetLanguage()},
	".hsc":        {language: "Haskell", grammar: haskell.GetLanguage()},
	".hpp":        {language: "C++", grammar: cpp.GetLanguage()},
	".hxx":        {language: "C++", grammar: cpp.GetLanguage()},
	".java":       {language: "Java", grammar: java.GetLanguage()},
	".jl":         {language: "Julia", grammar: julia.GetLanguage()},
	".js":         {language: "JavaScript", grammar: javascript.GetLanguage()},
	".json":       {language: "JSON"},
	".json5":      {language: "JSON5"},
	".jsx":        {language: "JavaScript", grammar: treesittertsx.GetLanguage()},
	".kt":         {language: "Kotlin", grammar: kotlin.GetLanguage()},
	".kts":        {language: "Kotlin", grammar: kotlin.GetLanguage()},
	".css":        {language: "CSS"},
	".lua":        {language: "Lua", grammar: lua.GetLanguage()},
	".markdown":   {language: "Markdown"},
	".md":         {language: "Markdown"},
	".mk":         {language: "Make"},
	".m":          {language: "Objective-C", grammar: objc.GetLanguage()},
	".ml":         {language: "OCaml", grammar: ocaml.GetLanguage()},
	".mli":        {language: "OCaml", grammar: ocaml.GetLanguage()},
	".php":        {language: "PHP", grammar: php.GetLanguage()},
	".pl":         {language: "Perl", grammar: perl.GetLanguage()},
	".pm":         {language: "Perl", grammar: perl.GetLanguage()},
	".proto":      {language: "Protocol Buffers", grammar: protobuf.GetLanguage()},
	".py":         {language: "Python", grammar: python.GetLanguage()},
	".r":          {language: "R", grammar: rlang.GetLanguage()},
	".rb":         {language: "Ruby", grammar: ruby.GetLanguage()},
	".rs":         {language: "Rust", grammar: rust.GetLanguage()},
	".sbt":        {language: "Scala", grammar: scala.GetLanguage()},
	".scala":      {language: "Scala", grammar: scala.GetLanguage()},
	".sc":         {language: "Scala", grammar: scala.GetLanguage()},
	".sh":         {language: "Bash", grammar: bash.GetLanguage()},
	".sql":        {language: "SQL"},
	".swift":      {language: "Swift", grammar: swift.GetLanguage()},
	".svelte":     {language: "Svelte"},
	".tf":         {language: "HCL", grammar: hcl.GetLanguage()},
	".tfvars":     {language: "HCL", grammar: hcl.GetLanguage()},
	".toml":       {language: "TOML"},
	".ts":         {language: "TypeScript", grammar: treesitterts.GetLanguage()},
	".tsx":        {language: "TypeScript", grammar: treesittertsx.GetLanguage()},
	".vue":        {language: "Vue"},
	".xml":        {language: "XML"},
	".yaml":       {language: "YAML", grammar: treesitteryaml.GetLanguage()},
	".yml":        {language: "YAML", grammar: treesitteryaml.GetLanguage()},
	".zig":        {language: "Zig", grammar: zig.GetLanguage()},
	".zsh":        {language: "Zsh", grammar: zsh.GetLanguage()},
	".dockerfile": {language: "Dockerfile"},
}

const treeSitterParseTimeout = 5 * time.Second

// maxParseWalkDepth bounds every recursive walk this package performs over a
// tree-sitter parse tree while parsing a file: the entity walk and the helpers
// it calls, the pre-parse Rust unwrap pass that runs before it, and the
// error-detail walk that runs after it. The full inventory, and the walkers
// deliberately left out of it, is in the "Walk inventory" comment below.
//
// Tree-sitter builds its tree iteratively on the C heap, so a source file can
// nest as deeply as it has bytes for; the Go walkers over that tree recurse once
// per level. Neither guard in front of the parser catches it: 900k nested
// parentheses is 1.8 MB, well under defaultMaxParseBytes (4 MiB), and one
// character per line so looksMinified's 5000-column test never fires. A Go stack
// overflow is a fatal, unrecoverable process abort that recover() cannot catch,
// so this has to be a LIMIT applied before recursing, not a rescue afterwards.
//
// The number: every walk below was instrumented and re-measured over 56,261 real
// source files, in two corpora measured separately. First-party (entire-graph,
// cli, entire-api, entiredb, entire.io/{frontend,api}/src, entire.io/website;
// 7,515 files): p99=33, p99.9=46, max 463 — generated Go protobuf,
// entiredb gen/proto/publicapi/admin/v1/admin.pb.go. Third-party
// (entire.io/node_modules; 48,746 files): p99=37, p99.9=184, max 418 —
// iconv-lite/types/encodings.d.ts. Not one file was truncated at 5000.
//
// Deepest level any single walk reached, across both corpora:
//
//	walkEntitiesScoped 463   initializerTypeBodies 359   collectParseErrorDetails 310
//	jsFunctionLikeNode  12   jsPatternBindingNames   8   firstNameDescendant       7
//	firstDescendantOfType 2
//
// So 5000 is ~10x the deepest whole-file nesting anyone ships (generated
// protobuf, generated .d.ts) and far more than that for the name-resolution
// descents, which start at a declaration and only ever look downward. It caps
// the walk at ~3.8 MB of stack (walkEntitiesScoped frames measured at 752 bytes
// on darwin/arm64) against Go's 1 GB goroutine limit.
//
// Walk inventory. internal/sem contains exactly nine self-recursive functions
// whose signature takes a *sitter.Node, plus three recursive closures over one
// (enumerated mechanically over the package call graph, not by eye; no MUTUALLY
// recursive node cycle exists). ALL TWELVE are bounded here — none is left out:
//
//	parser.go       walkEntitiesScoped, initializerTypeBodies' walk,
//	                collectParseErrorDetails' walk, firstNameDescendant,
//	                firstDescendantOfType, rAssignedValueKind,
//	                unwrapRustItemWrapperMacros' walk
//	js_scopes.go    jsPatternBindingNames, jsFunctionLikeNode — both reached
//	                from walkEntitiesScoped through jsEntityParameterNames;
//	                jsScopeWalker.walk, jsMemberChainParts — the relation phase,
//	                which reparses the file and walks its own tree after the
//	                entity phase has returned, so the entity budget never
//	                reaches them
//	parameters.go   identifierDescendants — reached from walkEntitiesScoped
//	                through astParameterNames on every callable, BEFORE the walk
//	                descends into it, so the walk's own budget is unspent and
//	                cannot bound it
//
// identifierDescendants was the one walker an earlier revision of this change
// left unbounded, on the evidence that three C declarator shapes (parenthesized,
// pointer, array) nested to 800,000 levels never drove it deep. That evidence
// was real but partial: C takes parameterBindingNames' `name` branch and never
// the `pattern`/`declarator` branch, so it reads 0 levels at any nesting. Rust
// and Python parameter PATTERNS take the other branch and descend one level per
// source level — instrumented at 2,001 levels for a 2,000-level fixture — and
// `fn f(&&&…&a: u8) {}` aborts the process from ParseWithStatus. Two recursive
// closures elsewhere in the package (kotlinReceiverTypeNames' visit, depth > 4;
// uniqueImplementedMethod's walk, depth > 16) walk the SYMBOL graph rather than
// a parse tree and carry their own explicit caps; they are not parse walkers and
// are not governed by this limit.
const maxParseWalkDepth = 5000

type ParseStatus struct {
	// ParseError reports that the parse did not fully succeed, so every
	// consumer surfaces a machine-readable warning for the file.
	ParseError bool
	// Partial reports that what WAS produced is nonetheless valid and usable:
	// the file parsed, the entities returned are real, and the only thing
	// missing is what the parser declined to reach. It separates a PARTIAL
	// RESULT from a TOTAL FAILURE, which are handled differently — a total
	// failure gives the diff no signal and suppresses the file's delta
	// (analyze.go), while a partial result keeps it. A partial result is still
	// a real coverage gap, so it counts toward completeness (provider.go);
	// that is what distinguishes it from an intentional skip, where the graph
	// chose not to look at the file at all.
	Partial bool
	// DepthExceeded reports that the AST walk hit maxParseWalkDepth,
	// independent of Partial: a tree that is both too deep AND malformed sets
	// this true while deliberately leaving Partial false (see the
	// depthExceeded && root.HasError() case below), because the malformed
	// tree's recovered entities may be wrong rather than merely incomplete.
	// Consumers that need to know specifically "was this side truncated by
	// the depth limit" — as opposed to "is what came back trustworthy" —
	// read this field, not Partial.
	DepthExceeded bool
	// GrammarGap reports that the bundled tree-sitter grammar found syntax
	// errors in bytes the language's reference parser accepts: the file is
	// valid, and the grammar is behind the language (Go 1.26's new(expr) is the
	// case that prompted it). ParseError stays true, because the tree really
	// was recovered from errors and facts inside the construct may be missing,
	// so every consumer still reports the file; GrammarGap tells them to report
	// a grammar limitation rather than a file that failed to parse. Only Go sets
	// it, with go/parser as the reference, and only while the recovered tree
	// still yields every top-level function, method and type go/parser found
	// (goDeclarationsLost): a file that lost a declaration keeps E_PARSE_ERROR.
	GrammarGap bool
	Code       string
	Detail     string
	// contentKey is the Rust change worker's hash of the file's tokens with
	// comments and the whitespace between tokens left out. The diff compares
	// it instead of the raw bytes to decide whether a file with no changed
	// entity changed at module scope. Empty when the worker sent no key.
	contentKey string
}

// GoGrammarGapCode is the warning code for a Go file that go/parser accepts but
// the bundled tree-sitter Go grammar reports syntax errors in.
const GoGrammarGapCode = "W_GO_GRAMMAR_GAP"

// goReferenceParse parses src with the Go toolchain's parser and reports
// whether it accepts src as a Go source file. It checks syntax only, which is
// the question a grammar gap asks. The caller runs it only for Go files
// tree-sitter already rejected, and the input is bounded by the parser's byte
// cap.
func goReferenceParse(src []byte) (*goast.File, bool) {
	file, err := goparser.ParseFile(gotoken.NewFileSet(), "", src, goparser.SkipObjectResolution)
	if err != nil {
		return nil, false
	}
	return file, true
}

// goDeclarationsLost names the top-level functions, methods and defined types
// go/parser found in a file that have no entity in the tree-sitter recovery. A
// grammar gap is only a warning while the recovered tree still yields every
// declaration; once one is missing, a symbol the graph should hold is gone and
// the file must stay a counted partial failure.
//
// Declarations are matched as a multiset on the names the Go entity walk
// assigns (a function by name, a method as Receiver.Name, a type by name), so
// two init functions need two entities. Type aliases and top-level var and
// const declarations are skipped: the entity walk does not emit them from a
// clean parse either, so there is no symbol to lose. A naming mismatch can only
// err towards reporting a loss, which keeps the pre-existing E_PARSE_ERROR.
func goDeclarationsLost(file *goast.File, entities []Entity) []string {
	recovered := map[string]int{}
	for _, entity := range entities {
		switch entity.Kind {
		case "function", "type":
			recovered[entity.Kind+" "+entity.Name]++
		case "method":
			// The entity walk keeps a generic receiver's type arguments
			// (G[K].Method); go/parser's receiver is compared by base name.
			name := entity.Name
			if dot := strings.LastIndex(name, "."); dot >= 0 {
				receiver := name[:dot]
				if bracket := strings.Index(receiver, "["); bracket >= 0 {
					receiver = receiver[:bracket]
				}
				name = strings.TrimPrefix(receiver, "*") + name[dot:]
			}
			recovered["method "+name]++
		}
	}
	var lost []string
	claim := func(kind, name string) {
		key := kind + " " + name
		if recovered[key] > 0 {
			recovered[key]--
			return
		}
		lost = append(lost, name)
	}
	for _, decl := range file.Decls {
		switch decl := decl.(type) {
		case *goast.FuncDecl:
			if decl.Recv == nil || len(decl.Recv.List) == 0 {
				claim("function", decl.Name.Name)
				continue
			}
			if receiver := goReceiverTypeName(decl.Recv.List[0].Type); receiver != "" {
				claim("method", receiver+"."+decl.Name.Name)
			}
		case *goast.GenDecl:
			if decl.Tok != gotoken.TYPE {
				continue
			}
			for _, spec := range decl.Specs {
				if typeSpec, ok := spec.(*goast.TypeSpec); ok && !typeSpec.Assign.IsValid() {
					claim("type", typeSpec.Name.Name)
				}
			}
		}
	}
	return lost
}

// goReceiverTypeName returns the base type name of a method receiver: T for T,
// *T, T[K] and *T[K, V].
func goReceiverTypeName(expr goast.Expr) string {
	for {
		switch typed := expr.(type) {
		case *goast.Ident:
			return typed.Name
		case *goast.StarExpr:
			expr = typed.X
		case *goast.ParenExpr:
			expr = typed.X
		case *goast.IndexExpr:
			expr = typed.X
		case *goast.IndexListExpr:
			expr = typed.X
		default:
			return ""
		}
	}
}

// goDeclarationsLostDetail is the suffix a lost-declaration file adds to its
// E_PARSE_ERROR detail, bounded so one large file cannot flood a header.
func goDeclarationsLostDetail(lost []string) string {
	const shown = 5
	names := lost
	suffix := ""
	if len(names) > shown {
		names = names[:shown]
		suffix = fmt.Sprintf(" and %d more", len(lost)-shown)
	}
	return "; go/parser accepts the file, but the bundled tree-sitter Go grammar recovered no symbol for " +
		strings.Join(names, ", ") + suffix
}

// ctxStop returns a cheap "has this context finished?" predicate, or nil when
// the context can never finish. A nil predicate is what the unbudgeted path
// gets: the walk then carries no per-node check at all, so a build with no
// deadline does exactly the work — and produces exactly the bytes — it did
// before deadlines existed.
func ctxStop(ctx context.Context) func() bool {
	done := ctx.Done()
	if done == nil {
		return nil
	}
	return func() bool {
		select {
		case <-done:
			return true
		default:
			return false
		}
	}
}

// stopped reports whether a stop predicate exists and has fired. A nil
// predicate is the unbudgeted path and always answers false, so every guard
// built on this is inert -- not merely cheap -- when the caller set no deadline.
func stopped(stop func() bool) bool {
	return stop != nil && stop()
}

// parseStoppedStatus describes a parse abandoned because the caller's budget
// expired. It reuses the E_PARSE_TIMEOUT code that a tree-sitter parse stopped
// by the same context already reports; the detail says which half stopped.
func parseStoppedStatus(ctx context.Context, where string) ParseStatus {
	return ParseStatus{
		ParseError: true,
		Code:       "E_PARSE_TIMEOUT",
		Detail:     fmt.Sprintf("%s stopped by caller: %v", where, ctx.Err()),
	}
}

// rawParserLanguage resolves the content-sensitive language of a raw parse.
// Change analysis also uses it on an absent side of a diff.
func rawParserLanguage(path, content string) (languageSpec, bool) {
	spec, ok := routeLanguage(path)
	if !ok {
		spec, ok = languageForShebang(content)
	}
	if !ok {
		return languageSpec{}, false
	}
	if spec.language == "Kustomize" && looksLikeFluxKustomizationManifest(content) {
		spec = treeSitterLanguages[".yaml"]
	}
	if strings.EqualFold(filepath.Ext(path), ".h") && looksLikeObjectiveC(content) {
		// Objective-C classes are canonically anchored at their .h header
		// (`@interface Foo : NSObject` lives there; the .m holds the
		// @implementation), so sniffed headers parse with the vendored
		// tree-sitter-objc grammar like .m files instead of falling back to
		// inventory. Headers that don't sniff keep the C/C++ routing below.
		spec = treeSitterLanguages[".m"]
	} else if strings.EqualFold(filepath.Ext(path), ".h") && looksLikeCPlusPlusHeader(content) {
		spec = treeSitterLanguages[".hpp"]
	}
	return spec, true
}

func collectParseErrorDetails(root *sitter.Node, src []byte, limit, lineOffset int) []string {
	if root == nil || root.IsNull() || limit <= 0 {
		return nil
	}
	var details []string
	// depth is capped at maxParseWalkDepth. The existing `limit` bounds RESULTS,
	// not descent: a tree whose only error nodes sit at the bottom is walked all
	// the way down, and this runs on every HasError file — precisely the
	// adversarial input class. Measured: a 4,008,006-byte Python file (under the
	// 4 MiB parser cap) nests 2,000,005 levels and overflows the stack here.
	var walk func(*sitter.Node, int)
	walk = func(node *sitter.Node, depth int) {
		if node == nil || node.IsNull() || len(details) >= limit || depth >= maxParseWalkDepth {
			return
		}
		if node.IsError() || node.IsMissing() {
			point := node.StartPoint()
			kind := "error"
			if node.IsMissing() {
				kind = "missing"
			}
			snippet := strings.TrimSpace(node.Content(src))
			if snippet == "" {
				snippet = strings.TrimSpace(sourceLineAt(src, int(point.Row)+1))
			}
			if len(snippet) > 80 {
				snippet = snippet[:80] + "..."
			}
			line := int(point.Row) + 1 - lineOffset
			if line < 1 {
				line = 1
			}
			details = append(details, fmt.Sprintf("%s %s at line %d column %d near %q", kind, node.Type(), line, point.Column+1, snippet))
		}
		for i := 0; i < int(node.ChildCount()) && len(details) < limit; i++ {
			walk(node.Child(i), depth+1)
		}
	}
	walk(root, 0)
	return details
}

func sourceLineAt(src []byte, line int) string {
	if line <= 0 {
		return ""
	}
	current := 1
	start := 0
	for i, b := range src {
		if current == line && b == '\n' {
			return string(src[start:i])
		}
		if b == '\n' {
			current++
			start = i + 1
		}
	}
	if current == line && start <= len(src) {
		return string(src[start:])
	}
	return ""
}

var (
	tsKeywordTypePropertyPattern = regexp.MustCompile(`^(\s*)in((?:_[A-Za-z0-9_]*)?\??\s*:)`)
	// Type queries use a quoted module specifier. Restricting the match to that
	// shape keeps valid runtime expressions such as
	// `typeof import(resolveSpecifier())` untouched; the old `[^)]*` matcher
	// stopped at the nested call's first `)` and left a stray closing paren.
	tsTypeImportPattern           = regexp.MustCompile(`typeof[ \t\r\n]+import\([ \t\r\n]*(?:"(?:\\[^\r\n]|[^"\\\r\n])*"|'(?:\\[^\r\n]|[^'\\\r\n])*')[ \t\r\n]*\)`)
	tsStaticAccessorMethodPattern = regexp.MustCompile(`(\bstatic\s+accesso)r(\s*\()`)
	// Import-type references without `typeof` — `import("./types").Foo["k"]` in a
	// type position — are rejected by the grammar. Only the parenthesized head is
	// blanked (to a same-width `_` identifier) so the trailing qualified name
	// still parses as member access; the `[.\[]` guard keeps bare dynamic
	// `import("./x")` expressions untouched.
	tsBareTypeImportPattern = regexp.MustCompile(`(import\([ \t]*(?:"[^"\n]*"|'[^'\n]*')[ \t]*\))[ \t]*[.\[]`)
	// `export type * from "./x"` (TS 5.0) is not in the grammar; blank the
	// `type` keyword so it parses as a plain star re-export.
	tsExportTypeStarPattern = regexp.MustCompile(`(?m)^(\s*export\s+)(type)(\s+\*)`)
	// `unique` is the grammar's `unique symbol` type-operator keyword; after `<`
	// it derails GLR recovery when used as a plain identifier (`i <
	// unique.length`). Flip the last char so the masked source reads as an
	// ordinary identifier; the guard suffix keeps `Set<unique symbol>` intact.
	tsLessThanUniquePattern = regexp.MustCompile(`<[ \t]*(unique)[ \t]*[.\[),;]`)
)

// maskTypeScriptCommonSyntax applies the position-preserving rewrites shared by
// the .ts and .tsx paths: import-type references (with and without `typeof`),
// `export type *` re-exports, and identifier uses of the `unique` keyword.
func maskTypeScriptCommonSyntax(content string) string {
	masked := []byte(content)
	changed := false
	for _, m := range tsBareTypeImportPattern.FindAllStringSubmatchIndex(content, -1) {
		for i := m[2]; i < m[3]; i++ {
			masked[i] = '_'
		}
		changed = true
	}
	for _, m := range tsLessThanUniquePattern.FindAllStringSubmatchIndex(content, -1) {
		masked[m[3]-1] = 'E'
		changed = true
	}
	result := content
	if changed {
		result = string(masked)
	}
	if matches := tsTypeImportPattern.FindAllStringIndex(result, -1); len(matches) > 0 {
		rewritten := []byte(result)
		for _, loc := range matches {
			replaceRangePreservingNewlines(rewritten, loc[0], loc[1], "any")
		}
		result = string(rewritten)
	}
	return tsExportTypeStarPattern.ReplaceAllString(result, "${1}    ${3}")
}

// maskTSXUnsupportedSyntax is the .tsx variant of maskTypeScriptUnsupportedSyntax.
// It applies only the shared rewrites plus the keyword-property mask: the
// generic-call-signature line masking below is tuned for .ts and could blank
// JSX lines.
func maskTSXUnsupportedSyntax(content string) string {
	masked := maskTypeScriptCommonSyntax(content)
	lines := strings.SplitAfter(masked, "\n")
	for i, line := range lines {
		text, newline := splitLineEnding(line)
		lines[i] = maskTypeScriptKeywordTypeProperty(text) + newline
	}
	return strings.Join(lines, "")
}

func maskTypeScriptUnsupportedSyntax(content string) string {
	masked := maskTypeScriptCommonSyntax(content)
	lines := strings.SplitAfter(masked, "\n")
	maskingGenericCallSignature := false
	maskingGenericCallSignatureReturn := false
	for i, line := range lines {
		text, newline := splitLineEnding(line)
		trimmed := strings.TrimSpace(text)
		if maskingGenericCallSignature {
			if trimmed == "" {
				maskingGenericCallSignature = false
				maskingGenericCallSignatureReturn = false
				continue
			}
			lines[i] = maskLineText(text) + newline
			if typeScriptGenericCallSignatureEnds(trimmed, maskingGenericCallSignatureReturn) {
				maskingGenericCallSignature = false
				maskingGenericCallSignatureReturn = false
			} else if typeScriptGenericCallSignatureReturnStarts(trimmed) {
				maskingGenericCallSignatureReturn = true
			}
			continue
		}
		text = maskTypeScriptKeywordTypeProperty(text)
		text = maskTypeScriptStaticAccessorMethod(text)
		trimmed = strings.TrimSpace(text)
		if typeScriptGenericCallSignatureStarts(trimmed) {
			lines[i] = maskLineText(text) + newline
			if typeScriptGenericCallSignatureReturnStarts(trimmed) {
				maskingGenericCallSignatureReturn = true
			}
			if !typeScriptGenericCallSignatureEnds(trimmed, maskingGenericCallSignatureReturn) {
				maskingGenericCallSignature = true
			}
			continue
		}
		lines[i] = text + newline
	}
	return strings.Join(lines, "")
}

func sameLengthIdentifierMask(value string) string {
	if len(value) <= 3 {
		return strings.Repeat("_", len(value))
	}
	return "any" + strings.Repeat(" ", len(value)-3)
}

func splitLineEnding(line string) (text, newline string) {
	if strings.HasSuffix(line, "\r\n") {
		return strings.TrimSuffix(line, "\r\n"), "\r\n"
	}
	if strings.HasSuffix(line, "\n") {
		return strings.TrimSuffix(line, "\n"), "\n"
	}
	return line, ""
}

func maskTypeScriptKeywordTypeProperty(line string) string {
	return tsKeywordTypePropertyPattern.ReplaceAllString(line, "${1}ii${2}")
}

func maskTypeScriptStaticAccessorMethod(line string) string {
	// Flip only the trailing `r` of `accessor` to `R`, reconstructing the
	// surrounding whitespace from capture groups, so the replacement is
	// byte-length-preserving: entity offsets are computed against the masked
	// source but sliced from the original, so any length drift corrupts every
	// following entity (same constraint as the Java module-import mask).
	return tsStaticAccessorMethodPattern.ReplaceAllString(line, "${1}R${2}")
}

// rustItemWrapperMacroHint cheaply detects source that may contain a
// brace-delimited cfg_*! macro invocation so unaffected files skip the extra
// unwrap parse below.
var rustItemWrapperMacroHint = regexp.MustCompile(`\bcfg_[A-Za-z0-9_]*\s*!\s*\{`)

// rustItemWrapperMacroName gates which macros maskRustUnsupportedSyntax may
// unwrap: tokio's declarative config family (cfg_net!, cfg_io_util!, ...) plus
// cfg_if!, whose brace bodies wrap real items. Arbitrary macros (quote!,
// macro_rules!, matches!, vec!) must stay opaque token trees.
var rustItemWrapperMacroName = regexp.MustCompile(`^cfg_[A-Za-z0-9_]*$`)

// maskRustUnsupportedSyntax unwraps known item-wrapping macro invocations so
// the items they wrap parse as real items. tree-sitter-rust parses a macro
// invocation's body as an opaque token_tree, so `cfg_net! { pub struct
// TcpListener { ... } }` (pervasive in tokio) otherwise yields no entities at
// all. The macro name, `!`, and wrapping braces are blanked with same-length
// whitespace so the contents parse at identical byte offsets. Wrappers nest
// (`cfg_net! { cfg_io! { ... } }`), so unwrapping iterates to a fixed point.
func maskRustUnsupportedSyntax(ctx context.Context, content string) string {
	content = maskRustSplitInnerAttribute(content)
	if !rustItemWrapperMacroHint.MatchString(content) {
		return content
	}
	src := []byte(content)
	const maxUnwrapDepth = 8
	for i := 0; i < maxUnwrapDepth; i++ {
		if !unwrapRustItemWrapperMacros(ctx, src) {
			break
		}
	}
	return string(src)
}

// tree-sitter-rust 0.24.2 can read a leading #! as a shebang even
// after comments. Move it next to the attribute bracket so that the byte
// offsets from the bracket onward and all declaration lines stay intact.
func maskRustSplitInnerAttribute(content string) string {
	if !strings.Contains(content, "#!") {
		return content
	}
	first := rustAfterLeadingComments(content)
	rest, ok := strings.CutPrefix(first, "#!")
	if !ok {
		return content
	}
	attr := strings.TrimLeft(rest, " \t\r\n\v\f")
	gap := rest[:len(rest)-len(attr)]
	if !strings.HasPrefix(attr, "[") || !strings.Contains(gap, "\n") {
		return content
	}
	return content[:len(content)-len(first)] + gap + "#!" + attr
}

// Stop at the first token so a later #! in a literal or macro stays untouched.
func rustAfterLeadingComments(src string) string {
	src = strings.TrimPrefix(src, "\ufeff")
	for {
		src = strings.TrimLeft(src, " \t\r\n\v\f")
		switch {
		case strings.HasPrefix(src, "//"):
			_, src, _ = strings.Cut(src, "\n")
		case strings.HasPrefix(src, "/*"):
			src = src[2:]
			for depth := 1; depth > 0 && len(src) > 0; {
				switch {
				case strings.HasPrefix(src, "/*"):
					depth++
					src = src[2:]
				case strings.HasPrefix(src, "*/"):
					depth--
					src = src[2:]
				default:
					src = src[1:]
				}
			}
		default:
			return src
		}
	}
}

// unwrapRustItemWrapperMacros blanks one layer of item-position cfg_*! macro
// wrappers in src in place and reports whether anything changed.
func unwrapRustItemWrapperMacros(ctx context.Context, src []byte) bool {
	if ctx.Err() != nil {
		return false
	}
	// The cap is a bound on top of the caller's context, not a fresh budget
	// rooted at context.Background: each unwrap pass is a full parse, and
	// maskRustUnsupportedSyntax runs up to eight of them.
	parseCtx, cancel := context.WithTimeout(ctx, treeSitterParseTimeout)
	defer cancel()
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(rust.GetLanguage())
	tree, err := parser.ParseCtx(parseCtx, nil, src)
	if tree != nil {
		defer tree.Close()
	}
	if err != nil || tree == nil {
		return false
	}
	root := tree.RootNode()
	if root == nil || root.IsNull() {
		return false
	}
	changed := false
	// The walk is the unbudgeted half of an unwrap pass. ParseCtx above stops on
	// ctx, but the recursive traversal of the tree it produced polled nothing,
	// so a deadline that expired after the parse still paid for a COMPLETE
	// traversal before the next iteration of maskRustUnsupportedSyntax could
	// notice -- and there are up to maxUnwrapDepth iterations. Poll every
	// rustUnwrapPollStride nodes: often enough that the residual is a few
	// hundred nodes, rare enough that an unbudgeted parse does not pay a
	// context read per node.
	//
	// Abandoning the walk mid-tree leaves src partially unwrapped, which is
	// harmless: the caller checks the stop predicate immediately after masking
	// and discards the parse, so a partially masked source is never parsed for
	// entities.
	visited := 0
	stop := false
	// It is also depth-bounded: this pass runs before the guarded entity walk
	// and therefore needs its own protection against pathological nesting.
	// depth is capped at maxParseWalkDepth. This pass runs BEFORE the guarded
	// entity walk (it rewrites the source that walk is then given), on its own
	// tree, so nothing downstream can protect it: a Rust file that merely
	// CONTAINS a matching `cfg_*! {` hint — the hint is a regex over the whole
	// file, it does not have to be anywhere near the nesting — drove this walk
	// down an arbitrarily deep tree and aborted the process. Against the parent
	// commit that is `fatal error: stack overflow` with frames in
	// unwrapRustItemWrapperMacros.func1 and exit status 2; pinned by
	// TestRustMacroUnwrapIsBoundedNotFatal.
	//
	// Truncating here means a cfg_*! wrapper nested deeper than the limit is
	// left unexpanded, so the items inside it stay invisible — the same
	// degradation as before this pass existed. The file is still reported: the
	// entity walk over the same source hits its own guard and sets
	// E_PARSE_DEPTH_EXCEEDED.
	var walk func(node *sitter.Node, depth int)
	walk = func(node *sitter.Node, depth int) {
		if depth >= maxParseWalkDepth {
			return
		}
		for i := 0; i < int(node.NamedChildCount()); i++ {
			visited++
			if visited%rustUnwrapPollStride == 0 && ctx.Err() != nil {
				stop = true
			}
			if stop {
				return
			}
			child := node.NamedChild(i)
			if child == nil || child.IsNull() {
				continue
			}
			if child.Type() == "macro_invocation" && unwrapRustItemWrapperMacro(src, child, node) {
				changed = true
				continue
			}
			walk(child, depth+1)
		}
	}
	walk(root, 0)
	return changed
}

// rustUnwrapPollStride is how often the unwrap walk checks the caller's
// context, in visited nodes. It matches the stride the JS scope walk uses.
const rustUnwrapPollStride = 512

// unwrapRustItemWrapperMacro blanks a single cfg_*! wrapper when the
// invocation sits at item position (file, module, impl, or trait scope — not
// inside a function body) with a brace-delimited body. cfg_if!-style bodies
// (`if #[cfg(...)] { items } else { items }`) additionally get the if/else
// scaffolding blanked, keeping only the branch interiors.
func unwrapRustItemWrapperMacro(src []byte, node, parent *sitter.Node) bool {
	switch parent.Type() {
	case "source_file", "declaration_list":
	default:
		return false
	}
	name := node.ChildByFieldName("macro")
	if name == nil || name.IsNull() {
		return false
	}
	macroName := string(src[name.StartByte():name.EndByte()])
	if dot := strings.LastIndex(macroName, "::"); dot >= 0 {
		macroName = macroName[dot+2:]
	}
	if !rustItemWrapperMacroName.MatchString(macroName) {
		return false
	}
	var body *sitter.Node
	for i := int(node.NamedChildCount()) - 1; i >= 0; i-- {
		child := node.NamedChild(i)
		if child != nil && !child.IsNull() && child.Type() == "token_tree" {
			body = child
			break
		}
	}
	if body == nil || src[body.StartByte()] != '{' {
		return false
	}
	// Byte ranges inside the invocation whose contents survive the blanking.
	var keep [][2]int
	if rustTokenTreeStartsWithIf(src, body) {
		// cfg_if! style: keep only the brace-delimited branch bodies.
		for i := 0; i < int(body.NamedChildCount()); i++ {
			branch := body.NamedChild(i)
			if branch == nil || branch.IsNull() || branch.Type() != "token_tree" {
				continue
			}
			if src[branch.StartByte()] != '{' {
				continue
			}
			keep = append(keep, [2]int{int(branch.StartByte()) + 1, int(branch.EndByte()) - 1})
		}
	} else {
		keep = append(keep, [2]int{int(body.StartByte()) + 1, int(body.EndByte()) - 1})
	}
	pos := int(node.StartByte())
	for _, segment := range keep {
		maskBytesPreservingNewlines(src, pos, segment[0])
		pos = segment[1]
	}
	maskBytesPreservingNewlines(src, pos, int(node.EndByte()))
	return true
}

// rustTokenTreeStartsWithIf reports whether the first token inside the brace
// body is the `if` keyword, i.e. a cfg_if!-style conditional wrapper.
func rustTokenTreeStartsWithIf(src []byte, body *sitter.Node) bool {
	i := int(body.StartByte()) + 1
	end := int(body.EndByte()) - 1
	for i < end {
		switch src[i] {
		case ' ', '\t', '\n', '\r':
			i++
			continue
		}
		break
	}
	if i+2 > end || src[i] != 'i' || src[i+1] != 'f' {
		return false
	}
	if i+2 == end {
		return true
	}
	next := src[i+2]
	return !(next == '_' || (next >= 'a' && next <= 'z') || (next >= 'A' && next <= 'Z') || (next >= '0' && next <= '9'))
}

var (
	javaModuleImportPattern      = regexp.MustCompile(`^(\s*import\s+)module(\s+)`)
	javaVarargsAnnotationPattern = regexp.MustCompile(`@[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*\s*\.\.\.`)
)

func maskJavaUnsupportedSyntax(content string) string {
	lines := strings.SplitAfter(content, "\n")
	for i, line := range lines {
		text, newline := splitLineEnding(line)
		// Blank only the `module` contextual keyword (6 chars -> 6 spaces) and
		// preserve the trailing whitespace group (${2}) verbatim, so the mask is
		// length-preserving regardless of how much whitespace follows `module`.
		// A literal replacement (e.g. 7 spaces) shortened multi-space imports and
		// shifted every following entity's offsets, corrupting names/signatures/
		// body-hashes (same bug class as the TS static-accessor mask).
		text = javaModuleImportPattern.ReplaceAllString(text, "${1}      ${2}")
		text = javaVarargsAnnotationPattern.ReplaceAllStringFunc(text, func(match string) string {
			return strings.Repeat(" ", len(match)-3) + "..."
		})
		lines[i] = text + newline
	}
	return strings.Join(lines, "")
}

var (
	kotlinSuspendLambdaPattern        = regexp.MustCompile(`\bsuspend\s+\{`)
	kotlinMultiDollarString           = regexp.MustCompile(`\$+\s*"`)
	kotlinCallTypeArgumentsWithParen  = regexp.MustCompile(`\b([A-Za-z_][A-Za-z0-9_]*)<[^<>\n(){}]+>\(`)
	kotlinCallTypeArgumentsWithLambda = regexp.MustCompile(`\b([A-Za-z_][A-Za-z0-9_]*)<[^<>\n(){}]+>(\s*\{)`)
	kotlinEmptyArrayDefault           = regexp.MustCompile(`=\s*\[\]`)
	kotlinOverrideCallPattern         = regexp.MustCompile(`\boverride\(\)`)
	kotlinFunInterfacePattern         = regexp.MustCompile(`\bfun(\s+interface\s+[A-Za-z_])`)
)

var ocamlValSignaturePattern = regexp.MustCompile(`^(\s*)val\s+(\([^)\n]*\)|[A-Za-z_][\w']*)\b`)
var ocamlSigOpenWord = regexp.MustCompile(`\b(?:sig|object)\b`)
var ocamlSigCloseWord = regexp.MustCompile(`\bend\b`)

// maskOCamlInterfaceSyntax rewrites OCaml .mli interface signatures into forms
// the implementation grammar accepts. The package ships only the .ml grammar,
// so top-level `val NAME : <type>` signatures (which have no implementation)
// raise parse errors. Rewrite each to `let NAME = ()` (preserving NAME for
// symbol extraction) and blank the type, including `:`/`->`/`|` continuation
// lines. Only top-level vals are rewritten: inside `sig`/`object ... end`
// blocks `let` is invalid, so those are left untouched (not made worse).
// ocamlValStartKeywords begin a new top-level signature item, so a line
// starting with one ends the preceding val's type continuation.
var ocamlValStartKeywords = map[string]struct{}{
	"val": {}, "type": {}, "module": {}, "include": {}, "exception": {},
	"external": {}, "open": {}, "let": {}, "class": {}, "end": {}, "and": {},
	"sig": {}, "object": {}, "method": {}, "inherit": {}, "constraint": {},
}

// dartClassModifierPattern matches a Dart 3 class modifier immediately ahead
// of the `class` keyword (`final class`, `sealed class`, `base mixin class`,
// `abstract interface class`, ...). The vendored tree-sitter-dart grammar
// predates class modifiers, so an unmasked `final class ByteStream extends
// StreamView<List<int>>` parses as an ERROR node and the class symbol is lost
// (its factory constructor gets recovered as a bare function instead).
var dartClassModifierPattern = regexp.MustCompile(`\b(final|base|interface|sealed|mixin)(\s+)(class\b)`)

// fsharpStringOpener locates an F# string-literal opener: the run of
// interpolation sigils (`$`), the offset of a verbatim `@` (-1 when absent),
// and the offset and DELIMITER WIDTH of the opening quote -- 1 or 3, which is
// not the same as the run of quotes standing there (see fsharpOpenerQuotes).
type fsharpStringOpener struct {
	sigils int
	at     int
	quote  int
	quotes int
}

// readFSharpStringOpener reads a string-literal opener at i -- `"`, `@"`,
// `"""`, `$"`, `$"""`, `$@"`, `@$"`, `$$"""` -- and reports whether one is
// there. A `$` or `@` not followed by a quote run (the `$|>` custom operator,
// the `@` list-append operator, an `@identifier`) opens nothing.
func readFSharpStringOpener(src []byte, i int) (fsharpStringOpener, bool) {
	open := fsharpStringOpener{at: -1}
	j := i
	for j < len(src) {
		if src[j] == '$' {
			open.sigils++
			j++
			continue
		}
		if src[j] == '@' && open.at < 0 {
			open.at = j
			j++
			continue
		}
		break
	}
	if j >= len(src) || src[j] != '"' {
		return fsharpStringOpener{}, false
	}
	open.quote = j
	open.quotes = fsharpOpenerQuotes(runLength(src, j, '"'), open.at >= 0)
	return open, true
}

// fsharpOpenerQuotes converts the run of quotes standing at a literal opener
// into the width of the delimiter F# actually reads there. The run is NOT the
// width: F# takes `"""` as the triple-quoted opener and every shorter run as a
// one-quote opener, so `""` is an EMPTY string -- an opener and its own
// terminator -- and never a two-quote delimiter. A verbatim `@` is read first
// and wins over the raw form, so the leading `""` of `@"""a"" b"` is an
// ESCAPED quote inside a one-quote literal, exactly as the call-side masker
// already reads it.
//
// Carrying the raw run through as the delimiter sent fsharpStringEnd hunting
// for a closing run that is not there: `""` scanned on to the NEXT quote in the
// file (past newlines -- an ordinary string body is not stopped by one) and
// `@"""a"" b"` ran to EOF. The outer scan then resumed inside, or past, every
// literal in between, so an `$@"..."` after one of them was never masked,
// tree-sitter misparsed the binding that held it, and the definition -- with
// every CALLS edge into it -- was demoted or lost.
func fsharpOpenerQuotes(run int, verbatim bool) int {
	if run >= 3 && !verbatim {
		return 3
	}
	return 1
}

// fsharpStringEnd returns the offset just past the literal opened by open, so
// the scan resumes on real code instead of re-reading the body. A raw string
// ends at the next quote run of at least the opening width; a verbatim string
// escapes only `""` and takes backslash literally; an ordinary or interpolated
// string escapes with a backslash. An unterminated literal ends at EOF.
func fsharpStringEnd(src []byte, open fsharpStringOpener) int {
	body := open.quote + open.quotes
	if open.quotes >= 3 {
		return indexOfQuoteRun(src, body, open.quotes)
	}
	if open.at >= 0 {
		for k := body; k < len(src); k++ {
			if src[k] != '"' {
				continue
			}
			if k+1 < len(src) && src[k+1] == '"' {
				k++
				continue
			}
			return k + 1
		}
		return len(src)
	}
	for k := body; k < len(src); k++ {
		switch src[k] {
		case '\\':
			k++
		case '"':
			return k + 1
		}
	}
	return len(src)
}

// fsharpHoleEscapeInBody reports whether a literal body spells a doubled brace,
// the escape for a literal `{`/`}` inside an interpolated string.
func fsharpHoleEscapeInBody(src []byte, start, end int) bool {
	if end > len(src) {
		end = len(src)
	}
	for k := start; k+1 < end; k++ {
		if (src[k] == '{' && src[k+1] == '{') || (src[k] == '}' && src[k+1] == '}') {
			return true
		}
	}
	return false
}

// fsharpInterpolationNeedsMasking reports whether the vendored
// ionide/tree-sitter-fsharp grammar can parse this interpolated literal. It
// knows exactly two forms: `$"..."` (format_string, holes parsed) and
// `$"""..."""` (format_triple_quoted_string, body opaque). Everything else
// misparses:
//
//   - `$@"..."` / `@$"..."` (interpolated verbatim) has no rule at all, so the
//     stray `$` reads as an infix operator and the whole binding degrades to an
//     infix_expression;
//   - `$$"""..."""` (doubled sigil, F# 8 raw interpolation) leaves one `$` over
//     as that same infix operator;
//   - `$"...{{...}}..."` defeats the format_string scanner outright -- the
//     doubled brace is not a hole and not literal text to it -- and the parse
//     fails all the way up to a root ERROR.
//
// Only single- and triple-quoted openers are considered. fsharpOpenerQuotes
// has already normalised open.quotes to one of those two widths, so the width
// guard turns away only a zero-value opener that was never read.
func fsharpInterpolationNeedsMasking(src []byte, open fsharpStringOpener, end int) bool {
	if open.sigils == 0 || (open.quotes != 1 && open.quotes != 3) {
		return false
	}
	if open.at >= 0 || open.sigils >= 2 {
		return true
	}
	return open.quotes == 1 && fsharpHoleEscapeInBody(src, open.quote+1, end)
}

// maskFSharpUnsupportedSyntax blanks the interpolation sigils on the F# string
// literals the vendored grammar cannot parse, rewriting each to the plain,
// verbatim, or raw literal of the same shape -- which the grammar does parse --
// so the enclosing declaration keeps its tree.
//
// The damage is not confined to the literal. `let f x = $@"...{x}..."` parsed
// its binding as a value_declaration_left, so f was extracted as kind
// `variable` instead of `function`; `let f x = $"...{{x}}..."` failed to the
// root and cost the file every symbol in it, module included. A definition that
// is demoted or missing cannot be a call target either, so every CALLS edge
// into it disappeared with it, and a module whose end line was truncated
// mis-scoped the rest of the file.
//
// Only the sigils are touched: the body stays byte-identical, so any
// declaration a hole contains still parses, and the mask is byte-length- and
// newline-preserving because entity names and signatures are sliced out of the
// unmasked source at these offsets. Comments and char literals are stepped over
// so a `$"` inside them cannot open a phantom literal.
//
// This is the ENTITY side. The call scanners work on the unmasked source and
// model interpolation themselves (see the F# maskers in call_scanners.go), so
// they are unaffected.
func maskFSharpUnsupportedSyntax(content string) string {
	src := []byte(content)
	for i := 0; i < len(src); i++ {
		switch src[i] {
		case '/':
			if i+1 < len(src) && src[i+1] == '/' {
				for i < len(src) && src[i] != '\n' {
					i++
				}
			}
		case '(':
			if i+1 < len(src) && src[i+1] == '*' {
				i = fsharpBlockCommentEnd(src, i) - 1
			}
		case '\'':
			// `'a` type variables and `x'` identifiers are not literals, so
			// only the one char literal that could desynchronize the quote
			// scan is stepped over.
			if i+2 < len(src) && src[i+1] == '"' && src[i+2] == '\'' {
				i += 2
			}
		case '"', '@', '$':
			open, ok := readFSharpStringOpener(src, i)
			if !ok {
				continue
			}
			end := fsharpStringEnd(src, open)
			if fsharpInterpolationNeedsMasking(src, open, end) {
				for p := i; p < open.quote; p++ {
					src[p] = ' '
				}
				// A verbatim body escapes `""` and takes backslash literally,
				// so it stays a verbatim literal: the `@` moves to sit against
				// the quote (`@$"` as well as `$@"`), which is length-
				// preserving. Dropping it would reread `\` as an escape and
				// break on the ordinary `$@"C:\path"`.
				if open.at >= 0 && open.quotes == 1 {
					src[open.quote-1] = '@'
				}
			}
			i = end - 1
		}
	}
	return string(src)
}

// fsharpBlockCommentEnd returns the offset just past the nested `(* ... *)`
// comment opening at i, or EOF if it is unterminated.
func fsharpBlockCommentEnd(src []byte, i int) int {
	depth := 0
	for k := i; k+1 < len(src); {
		if src[k] == '(' && src[k+1] == '*' {
			depth++
			k += 2
			continue
		}
		if src[k] == '*' && src[k+1] == ')' {
			depth--
			k += 2
			if depth <= 0 {
				return k
			}
			continue
		}
		k++
	}
	return len(src)
}

var (
	cSharpPointerDerefCastPattern           = regexp.MustCompile(`\*+\(\s*[A-Za-z_@][\w<>,.\s]*?\*+\s*\)`)
	cSharpBareAsyncArgumentPattern          = regexp.MustCompile(`([(,]\s*)async(\s*[,)])`)
	cSharpDictionaryIndexInitializerPattern = regexp.MustCompile(`\{\s*\[[^\]\n]+\]\s*=\s*[^{}\n]+\}`)
	swiftTypedThrowsPattern                 = regexp.MustCompile(`throws\([A-Za-z_][A-Za-z0-9_.<>]*\)`)
	swiftPropertyWrapperPrefixPattern       = regexp.MustCompile(`^(\s*)@[A-Za-z_][A-Za-z0-9_]*(?:\([^)]*\))?\s+(?:var|let)\s+`)
	swiftComputedStringPropertyStartPattern = regexp.MustCompile(`^((?:(?:private|fileprivate|internal|public)\s+)?)var\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*(String|\[String\])\s*\{$`)
	cControlIteratorMacroPattern            = regexp.MustCompile(`^(?:(?:TAILQ|STAILQ|LIST|SLIST|RB|SPLAY)_(?:FOREACH|FOREACH_SAFE|FOREACH_REVERSE|FOREACH_REVERSE_SAFE)|(?:foreach|foreach_ptr|foreach_node|foreach_oid|foreach_int|foreach_xid|foreach_delete_current|forboth|for_both_cell|forthree|for_fourth_cell|for_each_from|dlist_foreach(?:_modify)?|dclist_foreach(?:_modify)?|slist_foreach(?:_modify)?|hash_seq_search|SGITITERATE))\s*\(`)
	cGenerateMacroPattern                   = regexp.MustCompile(`^(?:TAILQ|STAILQ|LIST|SLIST|RB|SPLAY)_(?:HEAD|ENTRY|PROTOTYPE|PROTOTYPE_STATIC|GENERATE|GENERATE_STATIC)\s*\(`)
	cEnumMacroPattern                       = regexp.MustCompile(`^[A-Z][A-Z0-9_]*_KEYS\s*\(`)
	cFileScopeStatementMacroPattern         = regexp.MustCompile(`^(?:PG_MODULE_MAGIC(?:_EXT)?|PG_FUNCTION_INFO_V1|PGDLLEXPORT|PG_KEYWORD|PG_FUNCTION_ARGS|PG_USED_FOR_ASSERTS_ONLY|DECLARE_[A-Z][A-Z0-9_]*|MAKE_SYSCACHE)\s*\(`)
	// PostgreSQL system-catalog header macros: the `CATALOG(name,oid,...) BKI_...`
	// struct opener (the `{` follows on the next line) and BKI_* field/struct
	// annotations. BEGIN/END_CATALOG_STRUCT markers are handled as bare lines.
	cCatalogStructPattern   = regexp.MustCompile(`^CATALOG\s*\(`)
	cBKIMacroPattern        = regexp.MustCompile(`\bBKI_[A-Z0-9_]*(?:\s*\([^)\n]*\))?`)
	cStringMacroPattern     = regexp.MustCompile(`\b[A-Z][A-Z0-9_]*_FEATURE\s*\([^)\n]*\)`)
	cAnnotationMacroPattern = regexp.MustCompile(`\b(?:printflike|__dead|__packed|__unused|__maybe_unused|__attribute__|pg_attribute_\w+)\s*\([^)\n]*(?:\)[^)\n]*)?\)`)
	// Bare (parenless) C qualifier/attribute macros that prefix or annotate
	// declarations and break the C grammar. `\w*DLL(IMPORT|EXPORT)` generalizes
	// across C runtimes (PostgreSQL PGDLLIMPORT, Julia JL_DLLEXPORT, ...); the
	// remaining names are the high-frequency PostgreSQL declaration qualifiers
	// surfaced by the postgres/postgres failure clustering.
	// `\w+_EXTERN` generalizes export-annotation macros (curl CURL_EXTERN,
	// GLib GLIB_EXTERN, ...); `\w+_NORETURN`/`\w+_STDCALL` follow the same
	// attribute/calling-convention shape. UNITTEST (curl, empty-or-static),
	// WARN_UNUSED_RESULT, APIENTRY/WINBASEAPI/CALLBACK (Windows headers) and
	// z_const (zlib) are cross-project annotation names that never appear in
	// expression position.
	cBareAnnotationPattern = regexp.MustCompile(`\b(?:__dead|__packed|__unused|__maybe_unused|\w*DLL(?:IMPORT|EXPORT)|\w+_EXTERN|\w+_NORETURN|\w+_STDCALL|\w+_INLINE|PG_USED_FOR_ASSERTS_ONLY|NON_EXEC_STATIC|pg_attribute_\w+|WINAPI|APIENTRY|WINBASEAPI|CALLBACK|_CRTIMP|UNITTEST|WARN_UNUSED_RESULT|z_const)\b`)
	// Printf-format attribute macros after a declarator: `... , ...) CURL_PRINTF(2, 3);`
	// (expands to __attribute__((format(printf, ...)))). The digit-only argument
	// list keeps the shape distinct from real function calls.
	cPrintfAttributeMacroPattern = regexp.MustCompile(`\b[A-Z][A-Z0-9_]*_PRINTF\s*\(\s*\d+\s*,\s*\d+\s*\)`)
	// Bare block begin/end statement macros (curl UNITTEST_BEGIN_SIMPLE /
	// UNITTEST_END(stop()) pairs, BEGIN_C_DECLS/END_C_DECLS, ...). Each BEGIN
	// expands to an opener whose `}` lives in the matching END macro, so
	// blanking both keeps braces balanced.
	cBlockBeginEndMacroPattern = regexp.MustCompile(`^[A-Z][A-Z0-9_]*_(?:BEGIN|END)(?:_[A-Z0-9_]+)?\s*(?:\(.*\))?$`)
	// Statement macros wrapping a declaration (curl `VERBOSE(const char *p);`,
	// `VERBOSE(size_t calls = 0);`): an all-caps macro call whose first tokens
	// look like a declaration (two identifiers, optionally pointer/const/struct
	// qualified) cannot be parsed as a call argument.
	cDeclarationStatementMacroPattern = regexp.MustCompile(`^[A-Z][A-Z0-9_]*\(\s*(?:const\s+|struct\s+|unsigned\s+|signed\s+)*[A-Za-z_]\w*\s+\**\s*[A-Za-z_]\w*\s*[=;,\[\)]`)
	// Macro invocations with empty arguments (`CS_ENTRY(0x1301, TLS,AES,128,GCM,SHA256,,,),`
	// or a trailing `...,SHA256,),`) are unparseable as calls; such lines are
	// pure macro data, so blank them.
	cEmptyArgMacroLinePattern = regexp.MustCompile(`^[A-Z][A-Z0-9_]*\([^()\n]*,\s*[,)][^()\n]*\)?\s*[,;]?$`)
	// Clang availability builtin takes version specs, not expressions:
	// `if(__builtin_available(macOS 10.9, iOS 7, *))`.
	cBuiltinAvailablePattern = regexp.MustCompile(`\b__builtin_available\s*\([^()\n]*\)`)
	// `va_arg(ap, TYPE)` calls: the second argument is a type name, which the C
	// grammar cannot parse as a call argument (va_arg is compiler magic).
	cVaArgCallPattern = regexp.MustCompile(`\bva_arg\s*\(`)
	// A line of only all-caps macro words (optionally with argument lists)
	// annotating the following declaration (curl `ALLOC_FUNC` above
	// `void *curl_dbg_malloc(...)`, `CURL_EXTERN ALLOC_FUNC ALLOC_SIZE(1)`);
	// only blanked when the next code line looks like a declaration so bare
	// enumerators and expression continuations are untouched.
	cLoneAnnotationMacroLinePattern = regexp.MustCompile(`^[A-Z][A-Z0-9_]{2,}(?:\s*\([^()\n]*\))?(?:\s+[A-Z][A-Z0-9_]{2,}(?:\s*\([^()\n]*\))?)*$`)
	cDeclarationStartLinePattern    = regexp.MustCompile(`^[A-Za-z_][^={}]*\(`)
	// A bare `MACRO(` line opening a statement-wrapping macro
	// (curl `CURL_IGNORE_DEPRECATION(` ... `)`); handled in the line loop by
	// blanking only the opener and its bare `)`/`);` closer line, keeping the
	// wrapped statements. Guarded on the interior containing a `;`, which call
	// arguments cannot.
	cBareMacroOpenLinePattern = regexp.MustCompile(`^[A-Z][A-Z0-9_]*\($`)
	// va_arg-wrapper macro calls whose (last) argument is a type name
	// (`avalue = form_ptr_arg(char *);`, `APR_ARRAY_IDX(args, i, char *)`).
	// Anchored on a preceding `=`/`(`/`,` so real prototypes with unnamed
	// parameters (`void foo(char *);`) are never rewritten; a genuine call can
	// never take a type argument.
	cTypeArgMacroCallPattern = regexp.MustCompile(`[=(,]\s*[A-Za-z_]\w*\s*\((?:[^()\n;]*,)?(\s*(?:const\s+)?(?:unsigned\s+|signed\s+)?(?:void|char|short|int|long|float|double|struct\s+\w+|\w+_t)\s*\*+\s*)\)`)
	// Parameter-list prefix macros in the libev style: `(EV_P_ struct ev_timer *w`
	// — a trailing-underscore all-caps macro directly before a type keyword can
	// only be a macro (two type tokens cannot open a parameter otherwise).
	cParamPrefixMacroPattern = regexp.MustCompile(`\(\s*([A-Z][A-Z0-9_]*_)\s+(?:struct|const|unsigned|signed|void|char|short|int|long|float|double)\b`)
	// All-caps annotation macro before the return type of a declarator
	// (`ALLOC_FUNC FILE *curl_dbg_fopen(...)`): three word tokens ahead of a
	// parameter list are one too many for a declaration, so the leading
	// all-caps word is blanked. Even when the first token is the real return
	// type and the middle a calling-convention macro (`HRESULT STDMETHODCALLTYPE
	// f(...)`), blanking the first still leaves a parseable `type name(`.
	cAnnotationBeforeTypePattern = regexp.MustCompile(`\b([A-Z][A-Z0-9_]{2,})[ \t]+[A-Za-z_]\w*[ \t]+\**[A-Za-z_]\w*\s*\(`)
	// Attribute macro between a type and its declarator
	// (`static const char CURL_USED min_stack[] = "..."`): TYPE MACRO name.
	// Guarded in maskCInterDeclarationAnnotations so struct/union/enum tags
	// (`struct FOO bar;`) are never blanked.
	cTypeAnnotationNamePattern = regexp.MustCompile(`\b([A-Za-z_]\w*)[ \t]+([A-Z][A-Z0-9_]{2,})[ \t]+([A-Za-z_]*[a-z]\w*)\s*(\[[^\]\n]*\])?\s*[=;,]`)
	// Attribute macro between the declarator and its initializer
	// (`gss_OID_desc Curl_spnego_mech_oid CURL_ALIGN8 = {`): TYPE name MACRO =.
	// The declarator must contain a lowercase letter so an all-caps declarator
	// (`MyType FLAGS = {0}`) is never mistaken for the macro.
	cNameAnnotationInitPattern = regexp.MustCompile(`\b([A-Za-z_]\w*)[ \t]+([A-Za-z_]*[a-z]\w*)[ \t]+([A-Z][A-Z0-9_]{2,})\s*=`)
	// Qualifier macro between a pointer star and the declarator
	// (`struct Curl_addrinfo *vqualifier canext;`, a volatile-style qualifier):
	// `TYPE *word name;` is only valid C when `word` is a qualifier, so any
	// non-keyword word in that slot is a macro to blank.
	cPointerQualifierMacroPattern = regexp.MustCompile(`\*[ \t]*([a-z_]\w*)[ \t]+([A-Za-z_]\w*)\s*[;=,\[)]`)
	// The vendored tree-sitter-c grammar only accepts `\x` escapes with two or
	// more hex digits; blank the backslash of a single-digit `"\xb"` escape so
	// the (still valid) string literal parses.
	cShortHexEscapePattern = regexp.MustCompile(`\\x[0-9a-fA-F][^0-9a-fA-F]`)
	// Pointer-slot words that are real C qualifiers, not macros.
	cPointerQualifierKeywords = map[string]bool{
		"const": true, "volatile": true, "restrict": true,
		"__restrict": true, "__restrict__": true, "register": true,
	}
	// C++ library namespace-opening/closing macros (asmjit ASMJIT_BEGIN_NAMESPACE
	// / ASMJIT_BEGIN_SUB_NAMESPACE(x), and the *_NAMESPACE_BEGIN order) expand to
	// `namespace x {` / `}`. The fmt/nlohmann variants are handled by exact cases
	// above; this generalizes to other libraries. Each begin/end pair maps to one
	// brace, which keeps braces balanced regardless of real nesting depth.
	cxxBeginNamespaceMacroPattern = regexp.MustCompile(`^[A-Z][A-Z0-9_]*_(?:BEGIN(?:_SUB)?_NAMESPACE|NAMESPACE_BEGIN)\b`)
	cxxEndNamespaceMacroPattern   = regexp.MustCompile(`^[A-Z][A-Z0-9_]*_(?:END(?:_SUB)?_NAMESPACE|NAMESPACE_END)\b`)
	// Julia annotation macros (JL_NOTSAFEPOINT, JL_GLOBALLY_ROOTED, ...) annotate
	// declarations and break the C/C++ grammar; mask them (with any args).
	jlAnnotationMacroPattern = regexp.MustCompile(`\bJL_[A-Z][A-Z0-9_]*\b(?:\s*\([^)\n]*\))?`)
	cTypeMacroPattern        = regexp.MustCompile(`\b(?:TAILQ|STAILQ|LIST|SLIST|RB|SPLAY)_(?:HEAD|ENTRY)\s*\([^)\n]*\)`)
	cHeadInitializerPattern  = regexp.MustCompile(`\b(?:(?:TAILQ|STAILQ|LIST|SLIST)_(?:HEAD_)?INITIALIZER|RB_INITIALIZER|SPLAY_INITIALIZER)\s*\([^)\n]*\)`)
)

func maskCUnsupportedSyntax(content string) string {
	lines := strings.SplitAfter(content, "\n")
	var preprocessorSkipStack []bool
	for i := 0; i < len(lines); i++ {
		text, newline := splitLineEnding(lines[i])
		trimmed := strings.TrimSpace(text)
		if strings.HasPrefix(trimmed, "#") {
			preprocessorSkipStack = updateCPreprocessorSkipStack(preprocessorSkipStack, trimmed)
			for {
				lines[i] = maskLineText(text) + newline
				if !strings.HasSuffix(strings.TrimRight(text, " \t"), "\\") || i+1 >= len(lines) {
					break
				}
				i++
				text, newline = splitLineEnding(lines[i])
			}
			// A block comment opened on the (now blanked) directive line may
			// span lines (`#endif /* FOO ||\n  BAR */`); blank through its
			// closing `*/` so the tail tokens do not leak into the parse.
			if cLineOpensBlockComment(text) {
				for i+1 < len(lines) {
					i++
					text, newline = splitLineEnding(lines[i])
					lines[i] = maskLineText(text) + newline
					if strings.Contains(text, "*/") {
						break
					}
				}
			}
			continue
		}
		if cPreprocessorSkipping(preprocessorSkipStack) {
			lines[i] = maskLineText(text) + newline
			continue
		}
		if trimmed == "BEGIN_CATALOG_STRUCT" || trimmed == "END_CATALOG_STRUCT" {
			lines[i] = maskLineText(text) + newline
			continue
		}
		if cCatalogStructPattern.MatchString(trimmed) {
			// `CATALOG(name,oid,...) BKI_... ` opens a system-catalog struct whose
			// `{` is on the next line; replace the whole macro line with a plain
			// struct opener so the (valid C) field body parses.
			lines[i] = paddedReplacement(leadingWhitespace(text), "struct c_catalog", len(text)) + newline
			continue
		}
		if cFileScopeStatementMacroPattern.MatchString(trimmed) {
			balance := strings.Count(text, "(") - strings.Count(text, ")")
			lines[i] = maskLineText(text) + newline
			for balance > 0 && i+1 < len(lines) {
				i++
				nextText, nextNewline := splitLineEnding(lines[i])
				balance += strings.Count(nextText, "(") - strings.Count(nextText, ")")
				lines[i] = maskLineText(nextText) + nextNewline
			}
			continue
		}
		if cControlIteratorMacroPattern.MatchString(trimmed) {
			combined := trimmed
			end := i
			for !strings.Contains(combined, ")") && end+1 < len(lines) {
				end++
				nextText, _ := splitLineEnding(lines[end])
				combined += " " + strings.TrimSpace(nextText)
			}
			replacement := "for (;;)"
			if strings.Contains(combined, "{") {
				replacement = "for (;;) {"
			}
			lines[i] = paddedReplacement(leadingWhitespace(text), replacement, len(text)) + newline
			for j := i + 1; j <= end; j++ {
				nextText, nextNewline := splitLineEnding(lines[j])
				lines[j] = maskLineText(nextText) + nextNewline
			}
			i = end
			continue
		}
		if strings.HasPrefix(trimmed, "__attribute__") {
			if strings.Contains(trimmed, " extern ") {
				lines[i] = maskCAnnotationMacros(text) + newline
			} else {
				replacement := ""
				if strings.HasSuffix(trimmed, ";") {
					replacement = ";"
				}
				lines[i] = paddedReplacement(leadingWhitespace(text), replacement, len(text)) + newline
			}
			continue
		}
		if cEnumMacroPattern.MatchString(trimmed) {
			lines[i] = maskLineText(text) + newline
			continue
		}
		if cBlockBeginEndMacroPattern.MatchString(trimmed) || cEmptyArgMacroLinePattern.MatchString(trimmed) {
			lines[i] = maskLineText(text) + newline
			continue
		}
		if cLoneAnnotationMacroLinePattern.MatchString(trimmed) && cNextCodeLineStartsDeclaration(lines, i+1) {
			lines[i] = maskLineText(text) + newline
			continue
		}
		if cBareMacroOpenLinePattern.MatchString(trimmed) {
			// Statement-wrapping macro (`CURL_IGNORE_DEPRECATION(` ... `)`).
			// Blank only the opener and the bare closer line, keeping the
			// wrapped statements. The interior must contain a `;` — real call
			// arguments cannot — and the closer must sit alone on its line.
			balance := 1
			end := i
			sawStatement := false
			for balance > 0 && end+1 < len(lines) {
				end++
				nextText, _ := splitLineEnding(lines[end])
				balance += strings.Count(nextText, "(") - strings.Count(nextText, ")")
				if balance > 0 && strings.Contains(nextText, ";") {
					sawStatement = true
				}
			}
			lastText, lastNewline := splitLineEnding(lines[end])
			lastTrimmed := strings.TrimSpace(lastText)
			if balance == 0 && sawStatement && (lastTrimmed == ")" || lastTrimmed == ");") {
				lines[i] = maskLineText(text) + newline
				lines[end] = maskLineText(lastText) + lastNewline
				continue
			}
		}
		if cDeclarationStatementMacroPattern.MatchString(trimmed) {
			// Statement macro wrapping a declaration; blank the whole (possibly
			// multi-line) invocation, tracking paren balance like the file-scope
			// statement macros above. Look ahead first: the construct must close
			// with `;` to be a statement — a macro-typed parameter inside a real
			// signature (`CURL_THREAD_RETURN_T(X *func)(void *), void *arg)`)
			// must not be blanked.
			balance := strings.Count(text, "(") - strings.Count(text, ")")
			end := i
			for balance > 0 && end+1 < len(lines) {
				end++
				nextText, _ := splitLineEnding(lines[end])
				balance += strings.Count(nextText, "(") - strings.Count(nextText, ")")
			}
			lastText, _ := splitLineEnding(lines[end])
			if balance == 0 && strings.HasSuffix(strings.TrimSpace(lastText), ";") {
				for j := i; j <= end; j++ {
					jText, jNewline := splitLineEnding(lines[j])
					lines[j] = maskLineText(jText) + jNewline
				}
				i = end
				continue
			}
		}
		if cGenerateMacroPattern.MatchString(trimmed) {
			for {
				lines[i] = maskLineText(text) + newline
				if strings.Contains(text, ";") || i+1 >= len(lines) {
					break
				}
				i++
				text, newline = splitLineEnding(lines[i])
			}
			continue
		}
		text = maskCStringMacros(text)
		text = maskCAnnotationMacros(text)
		text = maskCTypeMacros(text)
		text = maskCVaArgTypeArguments(text)
		text = maskCTypeArgumentMacroCalls(text)
		text = maskCInterDeclarationAnnotations(text)
		text = maskCShortHexEscapes(text)
		text = replacePatternSameLength(text, cBuiltinAvailablePattern, "1")
		text = cBKIMacroPattern.ReplaceAllStringFunc(text, func(m string) string { return strings.Repeat(" ", len(m)) })
		text = replaceAllSameLength(text, ", >)", ", 0)")
		text = replaceAllSameLength(text, ", <)", ", 0)")
		lines[i] = text + newline
	}
	return strings.Join(lines, "")
}

func updateCPreprocessorSkipStack(stack []bool, trimmed string) []bool {
	directive := strings.TrimSpace(strings.TrimPrefix(trimmed, "#"))
	fields := strings.Fields(directive)
	if len(fields) == 0 {
		return stack
	}
	switch fields[0] {
	case "if":
		stack = append(stack, len(fields) > 1 && fields[1] == "0")
	case "ifdef", "ifndef":
		stack = append(stack, false)
	case "elif", "else":
		if len(stack) > 0 {
			stack[len(stack)-1] = true
		}
	case "endif":
		if len(stack) > 0 {
			stack = stack[:len(stack)-1]
		}
	}
	return stack
}

func cPreprocessorSkipping(stack []bool) bool {
	for _, skipping := range stack {
		if skipping {
			return true
		}
	}
	return false
}

var (
	bashHereDocPipePattern      = regexp.MustCompile(`<<-?['"]?[A-Za-z_][A-Za-z0-9_]*['"]?\|`)
	bashHereDocPipeNamePattern  = regexp.MustCompile(`<<-?['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?\|`)
	bashCommandParameterPattern = regexp.MustCompile(`\$\{[A-Za-z_][A-Za-z0-9_]*:\+[^}\n;]+;[^}\n]*\}`)
	zshGlobParameterPattern     = regexp.MustCompile(`\$\{(?:\([^}\n]*\))?[@A-Za-z_][^}\n]*:#\([^}\n]*\)\}`)
	zshNestedParameterPattern   = regexp.MustCompile(`\$\{#[^}\n]*\$\{[^}\n]+\}[^}\n]*\}`)
	// bashSubstringExpansionPattern matches substring expansions
	// (`${arg:$index:1}`) while excluding the `:-` `:=` `:+` `:?` operator
	// forms; bashBareVariableRefPattern then finds bare `$var` offsets/lengths
	// inside them, which the vendored tree-sitter-bash grammar cannot parse
	// (it accepts `${arg:0:1}` and `${arg:${i}:1}` but emits a missing-`}`
	// error for `${arg:$i:1}` that derails everything after it — pyenv's
	// python-build lost can_use_homebrew and neighbors to one such expansion).
	bashSubstringExpansionPattern = regexp.MustCompile(`\$\{[A-Za-z_][A-Za-z0-9_]*:[ \t]*[^-=+?}\n][^}\n]*\}`)
	bashBareVariableRefPattern    = regexp.MustCompile(`\$[A-Za-z_][A-Za-z0-9_]*`)
	// bashSplicedTestArgsPattern matches `[ operand "$@" ]` test commands,
	// where "$@" splices the operator and right operand in at runtime (pyenv's
	// is_mac does `[ "$(osx_version)" "$@" ]`). The grammar has no production
	// for a two-operand test without an operator, and the resulting ERROR node
	// swallows adjacent function definitions.
	bashSplicedTestArgsPattern = regexp.MustCompile(`\[ [^]\[\n]+ ("\$@") \]`)

	// bashFdDuplexRedirectPattern matches `N<>word` read-write fd redirections
	// (`exec 3<>/dev/tcp/host/port`), which the grammar has no production for.
	// The `N<>` is blanked so the target survives as an ordinary word.
	bashFdDuplexRedirectPattern = regexp.MustCompile(`[0-9]<>`)

	// bashArithmeticBaseLiteralPattern matches base-N literals in arithmetic
	// contexts (`(( 10#$version <= 10#$max ))`); the grammar rejects the `N#`
	// prefix. The prefix is blanked, leaving the bare operand.
	bashArithmeticBaseLiteralPattern = regexp.MustCompile(`\b([0-9]+#)[0-9a-zA-Z_$]`)
)

// maskBashSplicedTestArgs rewrites the trailing `"$@"` of a two-operand test
// command to the same-length `= xx` operator-and-operand pair so the grammar
// sees a well-formed binary test. Line and column positions are unchanged.
func maskBashSplicedTestArgs(content string) string {
	return bashSplicedTestArgsPattern.ReplaceAllStringFunc(content, func(match string) string {
		fields := strings.Fields(strings.TrimSuffix(match, ` "$@" ]`))
		// When the token before "$@" is a test operator (`[ -n "$@" ]`,
		// `[ "$a" -ot "$@" ]`), the test is already well-formed.
		if len(fields) == 0 || strings.HasPrefix(fields[len(fields)-1], "-") {
			return match
		}
		return strings.Replace(match, `"$@" ]`, `= xx ]`, 1)
	})
}

// maskBashSubstringVariableOffsets rewrites bare `$var` offsets/lengths in
// substring expansions to same-length digit runs (`${arg:$index:1}` →
// `${arg:000000:1}`), which the grammar parses as numbers. Line and column
// positions are unchanged.
func maskBashSubstringVariableOffsets(content string) string {
	return bashSubstringExpansionPattern.ReplaceAllStringFunc(content, func(match string) string {
		colon := strings.Index(match, ":")
		head, body := match[:colon+1], match[colon+1:]
		if !bashBareVariableRefPattern.MatchString(body) {
			return match
		}
		return head + bashBareVariableRefPattern.ReplaceAllStringFunc(body, func(ref string) string {
			return strings.Repeat("0", len(ref))
		})
	})
}

func maskCAnnotationMacros(text string) string {
	text = cAnnotationMacroPattern.ReplaceAllStringFunc(text, func(match string) string {
		return strings.Repeat(" ", len(match))
	})
	return cPrintfAttributeMacroPattern.ReplaceAllStringFunc(text, func(match string) string {
		return strings.Repeat(" ", len(match))
	})
}

// cNextCodeLineStartsDeclaration reports whether the next non-blank line looks
// like the start of a declaration (identifier leading to a parameter list).
func cNextCodeLineStartsDeclaration(lines []string, from int) bool {
	for i := from; i < len(lines); i++ {
		text, _ := splitLineEnding(lines[i])
		trimmed := strings.TrimSpace(text)
		if trimmed == "" {
			continue
		}
		return cDeclarationStartLinePattern.MatchString(trimmed)
	}
	return false
}

// maskCTypeArgumentMacroCalls blanks the type argument of va_arg-wrapper macro
// calls (`avalue = form_ptr_arg(char *);`, `APR_ARRAY_IDX(args, i, char *)`)
// to a same-length integer literal.
func maskCTypeArgumentMacroCalls(text string) string {
	matches := cTypeArgMacroCallPattern.FindAllStringSubmatchIndex(text, -1)
	if matches == nil {
		return text
	}
	b := []byte(text)
	for _, m := range matches {
		copy(b[m[2]:m[3]], sameLengthReplacement("0", m[3]-m[2]))
	}
	return string(b)
}

// cInterDeclarationKeywords are leading tokens that make a TYPE-MACRO-name or
// TYPE-name-MACRO match part of regular C (struct tags, storage classes,
// multi-keyword types) rather than an annotation macro to blank.
var cInterDeclarationKeywords = map[string]bool{
	"struct": true, "union": true, "enum": true, "const": true, "static": true,
	"unsigned": true, "signed": true, "long": true, "short": true,
	"volatile": true, "register": true, "case": true, "return": true,
	"goto": true, "typedef": true, "else": true, "extern": true,
}

// maskCInterDeclarationAnnotations blanks all-caps attribute macros wedged
// inside a declaration, either between the type and the declarator
// (`static const char CURL_USED min_stack[] = ...`) or between the declarator
// and its initializer (`gss_OID_desc Curl_spnego_mech_oid CURL_ALIGN8 = {`).
func maskCInterDeclarationAnnotations(text string) string {
	text = blankGuardedSubmatch(text, cTypeAnnotationNamePattern, 2, cInterDeclarationKeywords)
	text = blankGuardedSubmatch(text, cNameAnnotationInitPattern, 3, cInterDeclarationKeywords)
	text = blankGuardedSubmatch(text, cPointerQualifierMacroPattern, 1, cPointerQualifierKeywords)
	text = blankGuardedSubmatch(text, cParamPrefixMacroPattern, 1, nil)
	return blankGuardedSubmatch(text, cAnnotationBeforeTypePattern, 1, nil)
}

// blankGuardedSubmatch blanks capture group `group` of every pattern match
// whose guard token (group 1) is not one of the given C keywords.
func blankGuardedSubmatch(text string, pattern *regexp.Regexp, group int, keywords map[string]bool) string {
	matches := pattern.FindAllStringSubmatchIndex(text, -1)
	if matches == nil {
		return text
	}
	b := []byte(text)
	for _, m := range matches {
		guard := text[m[2]:m[3]]
		if keywords[guard] {
			continue
		}
		for i := m[2*group]; i < m[2*group+1]; i++ {
			b[i] = ' '
		}
	}
	return string(b)
}

// maskCShortHexEscapes blanks the backslash of single-hex-digit `\x` string
// escapes (`"\xb"`), which the vendored tree-sitter-c grammar rejects; the
// literal stays a valid string of the same length. Applied twice because a
// match consumes the character that follows the escape, which may itself be
// the backslash of an adjacent short escape (`"\xb\xc"`).
func maskCShortHexEscapes(text string) string {
	blank := func(m string) string { return " " + m[1:] }
	text = cShortHexEscapePattern.ReplaceAllStringFunc(text, blank)
	return cShortHexEscapePattern.ReplaceAllStringFunc(text, blank)
}

// cLineOpensBlockComment reports whether text opens a `/*` block comment that
// is not closed on the same line.
func cLineOpensBlockComment(text string) bool {
	open := strings.LastIndex(text, "/*")
	if open < 0 {
		return false
	}
	return !strings.Contains(text[open+2:], "*/")
}

// maskCVaArgTypeArguments blanks the type argument of `va_arg(ap, TYPE)`
// invocations to a same-length integer literal so the call parses; va_arg is
// compiler magic and its second argument is a type name, not an expression.
func maskCVaArgTypeArguments(text string) string {
	locs := cVaArgCallPattern.FindAllStringIndex(text, -1)
	if locs == nil {
		return text
	}
	b := []byte(text)
	for _, loc := range locs {
		open := loc[1] - 1
		end := balancedCallEnd(text, open)
		if end < 0 {
			continue
		}
		depth, comma := 0, -1
		for i := open; i < end && comma < 0; i++ {
			switch text[i] {
			case '(':
				depth++
			case ')':
				depth--
			case ',':
				if depth == 1 {
					comma = i
				}
			}
		}
		if comma < 0 {
			continue
		}
		start := comma + 1
		for start < end-1 && (b[start] == ' ' || b[start] == '\t') {
			start++
		}
		if start >= end-1 {
			continue
		}
		b[start] = '0'
		for i := start + 1; i < end-1; i++ {
			b[i] = ' '
		}
	}
	return string(b)
}

func maskCStringMacros(text string) string {
	return cStringMacroPattern.ReplaceAllStringFunc(text, func(match string) string {
		return sameLengthReplacement(`""`, len(match))
	})
}

func maskCTypeMacros(text string) string {
	text = cTypeMacroPattern.ReplaceAllStringFunc(text, func(match string) string {
		return sameLengthReplacement("struct c_macro", len(match))
	})
	text = cHeadInitializerPattern.ReplaceAllStringFunc(text, func(match string) string {
		return sameLengthReplacement("0", len(match))
	})
	return cBareAnnotationPattern.ReplaceAllStringFunc(text, func(match string) string {
		return strings.Repeat(" ", len(match))
	})
}

func maskCPlusPlusUnsupportedSyntax(content string) string {
	libcxx := strings.Contains(content, "_LIBCPP_")
	if libcxx && strings.Contains(content, "_LIBCPP_REQUIRE_CPP17_OUTPUT_ITERATOR(") {
		content = maskLibcxxOutputChecks(content)
	}
	content = maskCPlusPlusTemplateDecltypeExpressions(content)
	content = jlAnnotationMacroPattern.ReplaceAllStringFunc(content, func(m string) string { return strings.Repeat(" ", len(m)) })
	lines := strings.SplitAfter(content, "\n")
	var preprocessorSkipStack []bool
	for i := 0; i < len(lines); i++ {
		text, newline := splitLineEnding(lines[i])
		trimmed := strings.TrimSpace(text)
		if strings.HasPrefix(trimmed, "#") {
			preprocessorSkipStack = updateCPlusPlusPreprocessorSkipStack(preprocessorSkipStack, trimmed)
			for {
				lines[i] = maskLineText(text) + newline
				if !strings.HasSuffix(strings.TrimRight(text, " \t"), "\\") || i+1 >= len(lines) {
					break
				}
				i++
				text, newline = splitLineEnding(lines[i])
			}
			continue
		}
		if cPreprocessorSkipping(preprocessorSkipStack) {
			lines[i] = maskLineText(text) + newline
			continue
		}
		if libcxx {
			text = maskLibcxxLine(text)
			trimmed = strings.TrimSpace(text)
		}
		switch trimmed {
		case "FMT_BEGIN_NAMESPACE":
			lines[i] = paddedReplacement(leadingWhitespace(text), "namespace fmt {", len(text)) + newline
		case "FMT_END_NAMESPACE":
			lines[i] = paddedReplacement(leadingWhitespace(text), "}", len(text)) + newline
		case "NLOHMANN_JSON_NAMESPACE_BEGIN":
			lines[i] = paddedReplacement(leadingWhitespace(text), "namespace nlohmann {", len(text)) + newline
		case "NLOHMANN_JSON_NAMESPACE_END":
			lines[i] = paddedReplacement(leadingWhitespace(text), "}", len(text)) + newline
		case "NLOHMANN_BASIC_JSON_TPL_DECLARATION":
			lines[i] = paddedReplacement(leadingWhitespace(text), "template<typename BasicJsonType>", len(text)) + newline
		case "FMT_BEGIN_EXPORT", "FMT_END_EXPORT":
			lines[i] = maskLineText(text) + newline
		case "FMT_TRY {":
			lines[i] = paddedReplacement(leadingWhitespace(text), "try {", len(text)) + newline
		case "FMT_CATCH(...) {}":
			lines[i] = paddedReplacement(leadingWhitespace(text), "catch(...) {}", len(text)) + newline
		case "JSON_TRY":
			lines[i] = paddedReplacement(leadingWhitespace(text), "try", len(text)) + newline
		default:
			if cxxBeginNamespaceMacroPattern.MatchString(trimmed) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "namespace ns {", len(text)) + newline
				continue
			}
			if cxxEndNamespaceMacroPattern.MatchString(trimmed) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "}", len(text)) + newline
				continue
			}
			if strings.HasPrefix(trimmed, "JSON_CATCH(...) {}") {
				lines[i] = paddedReplacement(leadingWhitespace(text), "catch(...) {}", len(text)) + newline
				continue
			}
			if strings.HasPrefix(trimmed, "JSON_CATCH") || strings.HasPrefix(trimmed, "JSON_INTERNAL_CATCH") {
				catchName := "JSON_CATCH"
				if strings.HasPrefix(trimmed, "JSON_INTERNAL_CATCH") {
					catchName = "JSON_INTERNAL_CATCH"
				}
				if masked, ok := maskCPlusPlusCatchMacro(text, catchName); ok {
					lines[i] = masked + newline
					continue
				}
			}
			if strings.HasPrefix(trimmed, "export module ") {
				lines[i] = maskLineText(text) + newline
				continue
			}
			if strings.HasPrefix(trimmed, "import ") && strings.Contains(trimmed, ".") {
				lines[i] = maskLineText(text) + newline
				continue
			}
			text = replaceAllSameLength(text, "FMT_TRY", "try")
			text = replaceAllSameLength(text, "FMT_CATCH", "catch")
			text = replaceAllSameLength(text, "using typename ", "using ")
			if strings.HasPrefix(trimmed, "JSON_PRIVATE_UNLESS_TESTED") {
				lines[i] = maskLineText(text) + newline
			} else if strings.HasPrefix(trimmed, "void_t<decltype(") {
				lines[i] = paddedReplacement(leadingWhitespace(text), "void>", len(text)) + newline
			} else if strings.Contains(text, "-> decltype(") && balancedCallEnd(text, strings.Index(text, "-> decltype(")+len("-> decltype")) < 0 {
				startLine := i
				startText := text
				startNewline := newline
				marker := strings.Index(text, "-> decltype(")
				balance := strings.Count(text[marker:], "(") - strings.Count(text[marker:], ")")
				for balance > 0 && i+1 < len(lines) {
					i++
					text, newline = splitLineEnding(lines[i])
					balance += strings.Count(text, "(") - strings.Count(text, ")")
					lines[i] = maskLineText(text) + newline
				}
				replacement := "-> void"
				if strings.HasSuffix(strings.TrimSpace(text), "{") {
					replacement = "-> void {"
				} else if !cPlusPlusNextNonEmptyLineStarts(lines, i+1, "{") {
					replacement = "-> void;"
				}
				lines[startLine] = startText[:marker] + sameLengthReplacement(replacement, len(startText)-marker) + startNewline
			} else if cPlusPlusMultilineTestMacroStart(trimmed) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "void test_macro()", len(text)) + newline
				balance := strings.Count(text, "(") - strings.Count(text, ")")
				for balance > 0 && i+1 < len(lines) {
					i++
					text, newline = splitLineEnding(lines[i])
					balance += strings.Count(text, "(") - strings.Count(text, ")")
					lines[i] = maskLineText(text) + newline
				}
			} else if cPlusPlusMultilineControlMacroStart(trimmed) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "if (true)", len(text)) + newline
				balance := strings.Count(text, "(") - strings.Count(text, ")")
				for balance > 0 && i+1 < len(lines) {
					i++
					text, newline = splitLineEnding(lines[i])
					balance += strings.Count(text, "(") - strings.Count(text, ")")
					lines[i] = maskLineText(text) + newline
				}
			} else if strings.HasPrefix(trimmed, "GMOCK_KIND_OF_(") || strings.HasPrefix(trimmed, "GMOCK_FLAG(") {
				text = maskCPlusPlusFunctionLikeMacro(text, "GMOCK_KIND_OF_", "kBool")
				text = maskCPlusPlusFunctionLikeMacro(text, "GMOCK_FLAG", "gmock_flag")
				lines[i] = text + newline
			} else if cPlusPlusMultilineBlankMacroStart(trimmed) {
				balance := 0
				firstLine := true
				statementMacro := cPlusPlusStatementReplacementMacroLinePattern.MatchString(trimmed)
				for {
					if !firstLine && !strings.HasPrefix(trimmed, "CHECK_THROWS") && (strings.TrimSpace(text) == "}" || strings.TrimSpace(text) == "};") {
						break
					}
					balance += strings.Count(text, "(") - strings.Count(text, ")")
					if firstLine && statementMacro {
						lines[i] = paddedReplacement(leadingWhitespace(text), "0;", len(text)) + newline
					} else {
						lines[i] = maskLineText(text) + newline
					}
					firstLine = false
					if (balance <= 0 && strings.Contains(text, ")")) || i+1 >= len(lines) {
						break
					}
					i++
					text, newline = splitLineEnding(lines[i])
				}
				if statementMacro {
					i = maskCPlusPlusStreamingMacroContinuations(lines, i)
				}
			} else if cPlusPlusMultilineAnnotationMacroStart(trimmed) {
				balance := 0
				for {
					balance += strings.Count(text, "(") - strings.Count(text, ")")
					lines[i] = maskLineText(text) + newline
					if (balance <= 0 && strings.Contains(text, ")")) || i+1 >= len(lines) {
						break
					}
					i++
					text, newline = splitLineEnding(lines[i])
				}
			} else if masked, ok := maskCPlusPlusTestMacroDefinition(text); ok {
				lines[i] = masked + newline
			} else if masked, ok := maskCPlusPlusDoctestControlMacro(text); ok {
				lines[i] = masked + newline
			} else if strings.Contains(trimmed, "= delete;") {
				lines[i] = maskLineText(text) + newline
			} else if strings.HasPrefix(trimmed, "extern template ") {
				for {
					lines[i] = maskLineText(text) + newline
					if strings.Contains(text, ";") || i+1 >= len(lines) {
						break
					}
					i++
					text, newline = splitLineEnding(lines[i])
				}
			} else if cPlusPlusLeadingAnnotationMacroLine(trimmed) {
				text = maskCPlusPlusAnnotationMacros(text)
				text = maskCPlusPlusFunctionLikeMacro(text, "DOCTEST_REF_WRAP", "T")
				text = normalizeCPlusPlusPrimitiveSpecifiers(text)
				lines[i] = text + newline
			} else if strings.HasPrefix(trimmed, "struct StringMaker : public detail::StringMakerBase<") {
				lines[i] = paddedReplacement(leadingWhitespace(text), "struct StringMaker {};", len(text)) + newline
				for !strings.Contains(text, "{};") && i+1 < len(lines) {
					i++
					text, newline = splitLineEnding(lines[i])
					lines[i] = maskLineText(text) + newline
				}
			} else if strings.HasPrefix(trimmed, "DOCTEST_INTERNAL_ERROR(") {
				lines[i] = paddedReplacement(leadingWhitespace(text), "0;", len(text)) + newline
			} else if cPlusPlusBlankMacroLine(trimmed) {
				if cPlusPlusStatementReplacementMacroLinePattern.MatchString(trimmed) {
					lines[i] = paddedReplacement(leadingWhitespace(text), "0;", len(text)) + newline
					i = maskCPlusPlusStreamingMacroContinuations(lines, i)
				} else {
					lines[i] = maskLineText(text) + newline
				}
			} else if strings.Contains(trimmed, `result["compiler"] = "hp"`) {
				lines[i] = paddedReplacement(leadingWhitespace(text), `result["compiler"]="hp";`, len(text)) + newline
			} else if strings.Contains(text, "std::partial_ordering operator<=>") {
				lines[i] = paddedReplacement(leadingWhitespace(text), "bool compare_spaceship() const noexcept", len(text)) + newline
			} else if strings.Contains(text, "FMT_ENABLE_IF(") && balancedCallEnd(text, strings.Index(text, "FMT_ENABLE_IF(")+len("FMT_ENABLE_IF")) < 0 {
				marker := strings.Index(text, "FMT_ENABLE_IF(")
				lines[i] = text[:marker] + sameLengthReplacement("int = 0>", len(text)-marker) + newline
				for !strings.Contains(text, ")>") && i+1 < len(lines) {
					i++
					text, newline = splitLineEnding(lines[i])
					lines[i] = maskLineText(text) + newline
				}
			} else if strings.Contains(text, "using ") && strings.Contains(text, "= typename std::enable_if<") {
				replacement := "using cxx_enable_if = void;"
				if alias := cPlusPlusUsingAliasName(text); alias != "" {
					replacement = "using " + alias + " = void;"
				}
				lines[i] = paddedReplacement(leadingWhitespace(text), replacement, len(text)) + newline
				for i+1 < len(lines) {
					nextText, nextNewline := splitLineEnding(lines[i+1])
					i++
					lines[i] = maskLineText(nextText) + nextNewline
					if strings.Contains(nextText, "::type") || strings.Contains(nextText, ">;") || strings.Contains(nextText, ";") {
						break
					}
				}
			} else if strings.Contains(text, "std::enable_if<") && !strings.Contains(text, "::type") {
				templateParam := strings.Contains(text, "template <") || strings.Contains(text, "template<") || cPlusPlusPreviousNonBlankLineStartsTemplate(lines, i)
				if templateParam {
					replacement := "typename E=void>"
					if marker := strings.Index(text, "typename std::enable_if<"); marker >= 0 && strings.Contains(text[:marker], "template") {
						replacement = text[:marker] + sameLengthReplacement("typename E=void>", len(text)-marker)
					} else if strings.Contains(text, "template") && strings.Contains(text, "= std::enable_if<") {
						replacement = "template <typename E = void>"
					} else if cPlusPlusEnableIfContinuationEndsWithComma(lines, i) {
						replacement = "typename E=void,"
					}
					if len(replacement) == len(text) {
						lines[i] = replacement + newline
					} else {
						lines[i] = paddedReplacement(leadingWhitespace(text), replacement, len(text)) + newline
					}
				} else {
					lines[i] = paddedReplacement(leadingWhitespace(text), "int* enabler", len(text)) + newline
				}
				for i+1 < len(lines) {
					nextText, nextNewline := splitLineEnding(lines[i+1])
					if !strings.Contains(nextText, "::type") {
						i++
						lines[i] = maskLineText(nextText) + nextNewline
						continue
					}
					i++
					lines[i] = maskLineText(nextText) + nextNewline
					break
				}
			} else if marker := cPlusPlusEnableIfTypenameStart(text); marker >= 0 && cPlusPlusEnableIfTypePointerTemplateDefaultLinePattern.MatchString(text) {
				replacement := text[:marker] + sameLengthReplacement("typename E=void>", len(text)-marker)
				lines[i] = replacement + newline
			} else if cPlusPlusEnableIfTypePointerTemplateDefaultLinePattern.MatchString(text) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "typename = void>", len(text)) + newline
			} else if cPlusPlusEnableIfTypePointerParamLinePattern.MatchString(text) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "int* enabler", len(text)) + newline
			} else if cPlusPlusGTestPointerTemplateDefaultPattern.MatchString(text) {
				lines[i] = maskLineText(text) + newline
				if i+1 < len(lines) {
					nextText, nextNewline := splitLineEnding(lines[i+1])
					if strings.Contains(nextText, "= delete;") {
						i++
						lines[i] = maskLineText(nextText) + nextNewline
					}
				}
			} else if cPlusPlusEnableIfPointerDefaultPattern.MatchString(text) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "int* p = nullptr", len(text)) + newline
				if i+1 < len(lines) {
					nextText, nextNewline := splitLineEnding(lines[i+1])
					if strings.Contains(nextText, "static_cast") && strings.Contains(nextText, "{") {
						i++
						lines[i] = paddedReplacement(leadingWhitespace(nextText), ") {", len(nextText)) + nextNewline
					} else if idx := strings.Index(nextText, "nullptr"); idx >= 0 {
						i++
						lines[i] = nextText[:idx] + strings.Repeat(" ", len("nullptr")) + nextText[idx+len("nullptr"):] + nextNewline
					}
				}
			} else if cPlusPlusDirectInitializerTernaryPattern.MatchString(text) && i+1 < len(lines) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "auto cxx_value = value;", len(text)) + newline
				i++
				nextText, nextNewline := splitLineEnding(lines[i])
				lines[i] = maskLineText(nextText) + nextNewline
			} else if strings.Contains(text, "typename std::is_pointer") && strings.Contains(text, "::type()") {
				lines[i] = paddedReplacement(leadingWhitespace(text), "std::true_type(),", len(text)) + newline
			} else if strings.HasPrefix(trimmed, "template class ") {
				for {
					lines[i] = maskLineText(text) + newline
					if strings.Contains(text, ";") || i+1 >= len(lines) {
						break
					}
					i++
					text, newline = splitLineEnding(lines[i])
				}
			} else if strings.HasPrefix(trimmed, "template struct ") {
				lines[i] = maskLineText(text) + newline
			} else if strings.HasPrefix(trimmed, "FMT_PRAGMA_") {
				lines[i] = maskLineText(text) + newline
			} else if strings.HasPrefix(trimmed, "(void)") && (strings.Contains(trimmed, "{}") || strings.Contains(trimmed, "{};")) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "(void)0;", len(text)) + newline
			} else if strings.HasPrefix(trimmed, ": std::conditional<") {
				lines[i] = paddedReplacement(leadingWhitespace(text), ": std::true_type {};", len(text)) + newline
				for !strings.Contains(text, "{}") && !strings.Contains(text, "{ }") && i+1 < len(lines) {
					i++
					text, newline = splitLineEnding(lines[i])
					lines[i] = maskLineText(text) + newline
				}
			} else if cPlusPlusStdIntegralConstantBoolExpressionLinePattern.MatchString(trimmed) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "struct cxx_bool_constant : std::false_type {};", len(text)) + newline
			} else if cPlusPlusBoolConstantCallLinePattern.MatchString(trimmed) {
				lines[i] = replacePatternSameLength(text, cPlusPlusBoolConstantCallPattern, "bool_constant<true>") + newline
			} else if !strings.HasPrefix(trimmed, "struct ") && !strings.HasPrefix(trimmed, "class ") && strings.Contains(trimmed, ")") && strings.HasSuffix(trimmed, "{};") {
				lines[i] = text[:strings.LastIndex(text, ";")] + strings.Repeat(" ", len(text)-strings.LastIndex(text, ";")) + newline
			} else if strings.HasPrefix(trimmed, "}; // namespace") {
				lines[i] = paddedReplacement(leadingWhitespace(text), "} // namespace", len(text)) + newline
			} else if trimmed == "};" && cPlusPlusLikelyFunctionBodyCloseSemi(lines, i) {
				lines[i] = paddedReplacement(leadingWhitespace(text), "}", len(text)) + newline
			} else if strings.HasPrefix(trimmed, "return {") {
				lines[i] = paddedReplacement(leadingWhitespace(text), "return {};", len(text)) + newline
				for !strings.Contains(text, ";") && i+1 < len(lines) {
					i++
					text, newline = splitLineEnding(lines[i])
					lines[i] = maskLineText(text) + newline
				}
			} else if !strings.HasPrefix(trimmed, "#") {
				text = maskCPlusPlusFunctionLikeMacro(text, "FMT_ENABLE_IF", "typename T = void")
				text = maskCPlusPlusFunctionLikeMacro(text, "FMT_SO_VISIBILITY", "")
				text = maskCPlusPlusFunctionLikeMacro(text, "FMT_VISIBILITY", "")
				text = maskCPlusPlusFunctionLikeMacro(text, "DOCTEST_REF_WRAP", "T")
				text = maskCPlusPlusFunctionLikeMacro(text, "GTEST_BIND_", "TestSel")
				text = maskCPlusPlusFunctionLikeMacro(text, "GTEST_REMOVE_REFERENCE_AND_CONST_", "T")
				text = maskCPlusPlusFunctionLikeMacro(text, "GMOCK_KIND_OF_", "kBool")
				text = maskCPlusPlusFunctionLikeMacro(text, "GMOCK_FLAG", "gmock_flag")
				text = maskCPlusPlusFunctionLikeMacro(text, "DOCTEST_STRINGIFY", `"expr"`)
				text = maskCPlusPlusFunctionLikeMacro(text, "__declspec", "")
				text = maskCPlusPlusLikelyMacro(text, "JSON_HEDLEY_LIKELY")
				text = maskCPlusPlusLikelyMacro(text, "JSON_HEDLEY_UNLIKELY")
				text = maskCPlusPlusFunctionLikeMacro(text, "STRINGIZE", `"s"`)
				text = maskCPlusPlusFunctionLikeMacro(text, "DOCTEST_BRANCH_ON_DISABLED", "{}")
				text = maskCPlusPlusFunctionLikeMacroPattern(text, cPlusPlusHedleyFunctionLikeMacroPattern, "")
				text = maskCPlusPlusFunctionLikeMacroPattern(text, cPlusPlusAnnotationFunctionLikeMacroPattern, "")
				text = maskCPlusPlusTrailingDecltypeReturn(text)
				text = maskCPlusPlusDependentTemplateKeyword(text)
				text = maskCPlusPlusMemberOperatorCall(text)
				text = maskCPlusPlusOperatorCall(text)
				text = replaceAllSameLength(text, "std::strong_ordering", "bool")
				text = normalizeCPlusPlusPrimitiveSpecifiers(text)
				text = replaceAllSameLength(text, "operator<=>", "operator<")
				text = replaceAllSameLength(text, " <=> ", " < ")
				text = replacePatternSameLength(text, cPlusPlusDependentTypenameTemporaryPattern, "= T{}")
				text = replacePatternSameLength(text, cPlusPlusDependentTypenameParenPattern, "= T(")
				text = replacePatternSameLength(text, cPlusPlusDependentTypenameConstructorPattern, "T(")
				text = replacePatternSameLength(text, cPlusPlusArrayReferenceTemplateDefaultPattern, "typename Array = T")
				text = replacePatternSameLength(text, cPlusPlusPointerTemplateDefaultPattern, "typename Ptr = T")
				text = replacePatternSameLength(text, cPlusPlusCommentedPointerParamPattern, "T* unused")
				text = replacePatternSameLength(text, cPlusPlusMemberPointerDeclPattern, "size_t (*Fn)(")
				text = replacePatternSameLength(text, cPlusPlusMemberPointerFieldPattern, "int *field_")
				text = replacePatternSameLength(text, cPlusPlusMemberFunctionPointerTemplateArgPattern, "PropertyType (*)()")
				text = replacePatternSameLength(text, cPlusPlusEmptyBraceDefaultPattern, "= 0")
				text = replacePatternSameLength(text, cPlusPlusTemplatePointerDefaultPattern, "> = 0 >")
				text = replacePatternSameLength(text, cPlusPlusEnableIfPointerDefaultPattern, "typename = void")
				text = replaceAllSameLength(text, "operator*()", "op()")
				text = replaceAllSameLength(text, "NLOHMANN_BASIC_JSON_TPL", "BasicJsonType")
				text = replaceAllSameLength(text, "JSON_INLINE_VARIABLE", "inline")
				text = replaceAllSameLength(text, "JSON_NO_UNIQUE_ADDRESS", "")
				text = replaceAllSameLength(text, "decltype(filters)(9)", "{}")
				text = replaceAllSameLength(text, "GTEST_NAME_", `"gtest"`)
				text = replacePatternSameLength(text, cPlusPlusGTestPointerTemplateDefaultPattern, "typename R, int N = 0")
				text = replacePatternSameLength(text, cPlusPlusMemberPointerDecltypePattern, "int")
				text = maskCPlusPlusUnsignedFunctionalCast(text)
				text = maskCPlusPlusEmptyDefaultInitializers(text)
				text = replaceAllSameLength(text, "template <typename,", "template <class T, ")
				if strings.Contains(text, "->*") {
					text = paddedReplacement(leadingWhitespace(text), "auto call_result = call();", len(text))
				}
				// Leave multiline init-statements intact. Masking just the
				// first line strands the condition and its closing parenthesis.
				if strings.HasPrefix(strings.TrimSpace(text), "if (auto ") && balancedCallEnd(text, strings.IndexByte(text, '(')) >= 0 {
					replacement := "if (true)"
					if strings.Contains(text, "{") {
						replacement = "if (true) {"
					}
					text = paddedReplacement(leadingWhitespace(text), replacement, len(text))
				}
				if strings.Contains(text, ".*(&") {
					text = paddedReplacement(leadingWhitespace(text), "return {};", len(text))
				}
				if strings.Contains(text, "::operator bool()") {
					text = paddedReplacement(leadingWhitespace(text), "bool op() {", len(text))
				}
				text = replacePatternSameLength(text, cPlusPlusAnonymousEnumPattern, "enum cxx_enum")
				text = replacePatternSameLength(text, cPlusPlusExplicitOperatorCallPattern, "call(")
				text = maskCPlusPlusConversionOperatorDecl(text)
				lines[i] = maskCPlusPlusAnnotationMacros(text) + newline
			}
		}
	}
	return strings.Join(lines, "")
}

func cPlusPlusPreviousNonBlankLineStartsTemplate(lines []string, i int) bool {
	for j := i - 1; j >= 0 && i-j <= 8; j-- {
		text, _ := splitLineEnding(lines[j])
		trimmed := strings.TrimSpace(text)
		if trimmed == "" || strings.HasPrefix(trimmed, "//") {
			continue
		}
		if strings.HasPrefix(trimmed, "template") {
			return true
		}
		if !strings.HasPrefix(trimmed, "typename") {
			return false
		}
	}
	return false
}

func cPlusPlusUsingAliasName(text string) string {
	trimmed := strings.TrimSpace(text)
	if !strings.HasPrefix(trimmed, "using ") {
		return ""
	}
	rest := strings.TrimSpace(strings.TrimPrefix(trimmed, "using "))
	end := strings.Index(rest, "=")
	if end < 0 {
		return ""
	}
	name := strings.TrimSpace(rest[:end])
	if name == "" || strings.ContainsAny(name, " \t<>") {
		return ""
	}
	return name
}

func cPlusPlusLeadingAnnotationMacroLine(trimmed string) bool {
	return strings.HasPrefix(trimmed, "DOCTEST_NOINLINE ") ||
		strings.HasPrefix(trimmed, "DOCTEST_NORETURN ") ||
		strings.HasPrefix(trimmed, "DOCTEST_INTERFACE ") ||
		strings.HasPrefix(trimmed, "DOCTEST_INTERFACE_DECL ") ||
		strings.HasPrefix(trimmed, "DOCTEST_CONSTEXPR_FUNC ") ||
		strings.HasPrefix(trimmed, "DOCTEST_THREAD_LOCAL ") ||
		strings.HasPrefix(trimmed, "ATTRIBUTE_TARGET_") ||
		strings.HasPrefix(trimmed, "ATTRIBUTE_NO_SANITIZE_") ||
		strings.HasPrefix(trimmed, "NO_SANITIZE_")
}

func normalizeCPlusPlusPrimitiveSpecifiers(text string) string {
	text = replaceAllSameLength(text, "double long", "long double")
	text = replaceAllSameLength(text, "char signed", "signed char")
	text = replaceAllSameLength(text, "char unsigned", "unsigned char")
	text = replaceAllSameLength(text, "short unsigned", "unsigned short")
	text = replaceAllSameLength(text, "long long unsigned", "unsigned long long")
	text = replaceAllSameLength(text, "long unsigned", "unsigned long")
	return text
}

func cPlusPlusLikelyFunctionBodyCloseSemi(lines []string, i int) bool {
	balance := 1
	for j := i - 1; j >= 0 && i-j <= 200; j-- {
		text, _ := splitLineEnding(lines[j])
		trimmed := strings.TrimSpace(text)
		if trimmed == "" || strings.HasPrefix(trimmed, "//") {
			continue
		}
		balance += strings.Count(text, "}") - strings.Count(text, "{")
		if balance == 0 {
			openBrace := strings.Index(trimmed, "{")
			// A returned lambda is an expression and needs its semicolon.
			if openBrace < 0 || strings.Contains(trimmed[:openBrace], "=") || strings.HasPrefix(trimmed, "return [") {
				return false
			}
			return strings.Contains(trimmed[:openBrace], ")")
		}
		if balance < 0 {
			return false
		}
	}
	return false
}

func cPlusPlusEnableIfTypenameStart(text string) int {
	start := -1
	for _, needle := range []string{
		"typename std::enable_if",
		"typename types::enable_if",
		"typename detail::types::enable_if",
		"typename doctest::detail::types::enable_if",
	} {
		if idx := strings.Index(text, needle); idx >= 0 && (start < 0 || idx < start) {
			start = idx
		}
	}
	return start
}

func cPlusPlusEnableIfContinuationEndsWithComma(lines []string, i int) bool {
	for j := i + 1; j < len(lines) && j-i <= 8; j++ {
		text, _ := splitLineEnding(lines[j])
		if strings.Contains(text, "::type") {
			return strings.Contains(text, ",")
		}
	}
	return false
}

func updateCPlusPlusPreprocessorSkipStack(stack []bool, trimmed string) []bool {
	directive := strings.TrimSpace(strings.TrimPrefix(trimmed, "#"))
	fields := strings.Fields(directive)
	if len(fields) == 0 {
		return stack
	}
	switch fields[0] {
	case "if", "ifdef", "ifndef":
		stack = append(stack, cPlusPlusPreprocessorDirectiveSkipsBlock(trimmed))
	case "elif", "else":
		if len(stack) > 0 {
			stack[len(stack)-1] = !stack[len(stack)-1]
		}
	case "endif":
		if len(stack) > 0 {
			stack = stack[:len(stack)-1]
		}
	}
	return stack
}

func cPlusPlusPreprocessorDirectiveSkipsBlock(trimmed string) bool {
	directive := strings.TrimSpace(strings.TrimPrefix(trimmed, "#"))
	fields := strings.Fields(directive)
	return (len(fields) >= 2 && fields[0] == "if" && fields[1] == "0") ||
		strings.Contains(trimmed, "__cpp_lib_ranges")
}

var (
	cPlusPlusAnnotationMacroPattern                        = regexp.MustCompile(`\b(?:FMT_(?:API|FUNC|EXPORT|INLINE(?:_VARIABLE)?|CONSTEXPR(?:20|_STRING)?|CONSTEVAL|ALWAYS_INLINE|NODISCARD|NORETURN|DEPRECATED|MAYBE_UNUSED|NO_UNIQUE_ADDRESS|LIFETIMEBOUND|BUILTIN)|JSON_(?:HEDLEY_[A-Z0-9_]+|EXPLICIT|INLINE_VARIABLE)|DOCTEST_(?:INTERFACE(?:_DECL|_DEF)?|CONSTEXPR(?:_FUNC)?|NOEXCEPT|INLINE|NOINLINE|NORETURN|THREAD_LOCAL|ATTRIBUTE_[A-Z0-9_]+)|GTEST_API_|GMOCK_API_|GTEST_NO_INLINE_|GTEST_MUST_USE_RESULT_|GTEST_INTERNAL_EMPTY_BASE_CLASS|GTEST_ATTRIBUTE_NO_SANITIZE_[A-Z_]+|ATTRIBUTE_TARGET_[A-Z0-9_]+|ATTRIBUTE_NO_SANITIZE_[A-Z0-9_]+|NO_SANITIZE_[A-Z0-9_]+|__stdcall|CALLBACK|WINAPI)\b`)
	cPlusPlusAnnotationFunctionLikeMacroPattern            = regexp.MustCompile(`\b(?:GTEST_API_|GMOCK_API_|GTEST_DISABLE_MSC_WARNINGS_PUSH_|GTEST_DISABLE_MSC_WARNINGS_POP_|GTEST_ATTRIBUTE_[A-Za-z0-9_]+|GTEST_INTERNAL_DEPRECATED|GTEST_LOCK_EXCLUDED_|GTEST_EXCLUSIVE_LOCK_REQUIRED_|DOCTEST_MSVC_SUPPRESS_WARNING|DOCTEST_CLANG_SUPPRESS_WARNING|DOCTEST_GCC_SUPPRESS_WARNING|__attribute__)\s*\(`)
	cPlusPlusTestMacroPattern                              = regexp.MustCompile(`^(\s*)(?:TEST|TEST_F|TEST_P|TYPED_TEST|TYPED_TEST_P|MATCHER|TEST_CASE(?:_[A-Z0-9_]+)*|TEMPLATE_TEST_CASE(?:_[A-Z0-9_]+)*|SCENARIO|GIVEN|WHEN|THEN)\s*\(`)
	cPlusPlusDoctestControlMacroPattern                    = regexp.MustCompile(`^(\s*)(?:SECTION|SUBCASE|AND_WHEN|AND_THEN)\s*\(.*\)\s*`)
	cPlusPlusStatementMacroLinePattern                     = regexp.MustCompile(`^(?:CAPTURE|INFO|WARN|FAIL|SUCCEED|ADD_FAILURE(?:_AT)?|EXPECT(?:_[A-Z0-9_]+)?|ASSERT(?:_[A-Z0-9_]+)?|CHECK(?:_[A-Z0-9_]+)?|REQUIRE(?:_[A-Z0-9_]+)?|STATIC_REQUIRE(?:_[A-Z0-9_]+)?|JSON_(?:ASSERT|THROW|DIAGNOSTIC_IGNORE)|GTEST_(?:DEFINE|DISABLE|ALLOW|SUPPRESS)[A-Za-z0-9_]*|GMOCK_[A-Za-z0-9_]+)\s*\(`)
	cPlusPlusStatementReplacementMacroLinePattern          = regexp.MustCompile(`^(?:CAPTURE|INFO|WARN|FAIL|SUCCEED|ADD_FAILURE(?:_AT)?|EXPECT(?:_[A-Z0-9_]+)?|ASSERT(?:_[A-Z0-9_]+)?|CHECK(?:_[A-Z0-9_]+)?|REQUIRE(?:_[A-Z0-9_]+)?|STATIC_REQUIRE(?:_[A-Z0-9_]+)?|JSON_(?:ASSERT|THROW|DIAGNOSTIC_IGNORE))\s*\(`)
	cPlusPlusHedleyFunctionLikeMacroPattern                = regexp.MustCompile(`\bJSON_HEDLEY_[A-Z0-9_]+\s*\(`)
	cPlusPlusDependentTemplatePattern                      = regexp.MustCompile(`(\.|->)template\s+([A-Za-z_][A-Za-z0-9_]*)`)
	cPlusPlusMemberOperatorPattern                         = regexp.MustCompile(`(\.|->)operator\s*(?:\[\]|\(\)|[+\-*/<>=!&|^%,]+)`)
	cPlusPlusOperatorCallPattern                           = regexp.MustCompile(`(?:::)?operator\s*(?:<<|>>|\[\]|\(\)|[+\-*/<>=!&|^%,]+)\s*\(`)
	cPlusPlusDependentTypenameTemporaryPattern             = regexp.MustCompile(`=\s*typename\s+[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+\s*\{\}`)
	cPlusPlusDependentTypenameParenPattern                 = regexp.MustCompile(`=\s*typename\s+[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+\s*\(`)
	cPlusPlusDependentTypenameConstructorPattern           = regexp.MustCompile(`\btypename\s+[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+\s*\(`)
	cPlusPlusArrayReferenceTemplateDefaultPattern          = regexp.MustCompile(`typename\s+[A-Za-z_][A-Za-z0-9_]*\s*=\s*[A-Za-z_][A-Za-z0-9_]*\s*\(\s*&\s*\)\s*\[[^\]\n]+\]`)
	cPlusPlusPointerTemplateDefaultPattern                 = regexp.MustCompile(`typename\s+[A-Za-z_][A-Za-z0-9_]*\s*=\s*(?:const\s+)?[A-Za-z_][A-Za-z0-9_:]*\s*\*`)
	cPlusPlusCommentedPointerParamPattern                  = regexp.MustCompile(`[A-Za-z_][A-Za-z0-9_:]*\s*\*\s*/\*[^*\n]*\*/`)
	cPlusPlusMemberPointerDeclPattern                      = regexp.MustCompile(`[A-Za-z_][A-Za-z0-9_:]*\s*\(\s*[A-Za-z_][A-Za-z0-9_:]*::\*[A-Za-z_][A-Za-z0-9_]*\s*\)\s*\(`)
	cPlusPlusMemberPointerFieldPattern                     = regexp.MustCompile(`(?:const\s+)?[A-Za-z_][A-Za-z0-9_:<>]*\s+[A-Za-z_][A-Za-z0-9_:<>]*::\*[A-Za-z_][A-Za-z0-9_]*`)
	cPlusPlusMemberFunctionPointerTemplateArgPattern       = regexp.MustCompile(`[A-Za-z_][A-Za-z0-9_:<>]*\s+\([A-Za-z_][A-Za-z0-9_:<>]*::\*\)\(\)\s*const`)
	cPlusPlusEmptyBraceDefaultPattern                      = regexp.MustCompile(`=\s*\{\}`)
	cPlusPlusTemplatePointerDefaultPattern                 = regexp.MustCompile(`>\s*\*\s*=\s*nullptr\s*>`)
	cPlusPlusEnableIfPointerDefaultPattern                 = regexp.MustCompile(`typename[ \t]+(?:[A-Za-z_][A-Za-z0-9_]*::)*[A-Za-z_]*enable_if[^;\n]*::type[ \t]*\*[ \t]*=`)
	cPlusPlusEnableIfTypePointerTemplateDefaultLinePattern = regexp.MustCompile(`::type[ \t]*\*[ \t]*=[ \t]*nullptr>`)
	cPlusPlusEnableIfTypePointerParamLinePattern           = regexp.MustCompile(`::type[ \t]*\*[ \t]*$`)
	cPlusPlusUnsignedCastPattern                           = regexp.MustCompile(`\bunsigned\(([^)\n]+)\)`)
	cPlusPlusAnonymousEnumPattern                          = regexp.MustCompile(`\benum\s*:\s*[A-Za-z_][A-Za-z0-9_:]*\b`)
	cPlusPlusExplicitOperatorCallPattern                   = regexp.MustCompile(`operator\(\)<[^>\n]+>\(`)
	cPlusPlusConversionOperatorDeclPattern                 = regexp.MustCompile(`operator\s+[A-Za-z_][A-Za-z0-9_:<>]*\s*\(\s*\)`)
	cPlusPlusStdIntegralConstantBoolExpressionLinePattern  = regexp.MustCompile(`^template<[^>]+>\s*struct\s+[A-Za-z_][A-Za-z0-9_]*\s*:\s*std::integral_constant\s*<\s*bool\s*,[^>]+>\s*\{\s*\};?$`)
	cPlusPlusBoolConstantCallPattern                       = regexp.MustCompile(`bool_constant<[A-Za-z_][A-Za-z0-9_:<>]*\(\)>`)
	cPlusPlusBoolConstantCallLinePattern                   = regexp.MustCompile(`^template<[^>]+>\s*struct\s+[A-Za-z_][A-Za-z0-9_]*\s*:\s*bool_constant<[A-Za-z_][A-Za-z0-9_:<>]*\(\)>\s*\{\s*\};?$`)
	cPlusPlusGTestPointerTemplateDefaultPattern            = regexp.MustCompile(`typename\s+R\s*,\s*R\s*\*\s*=\s*nullptr`)
	cPlusPlusMemberPointerDecltypePattern                  = regexp.MustCompile(`decltype\s*\(\s*\([^;\n]*->\*[^;\n]*\)\s*\(\s*\)\s*\)`)
	cPlusPlusDirectInitializerTernaryPattern               = regexp.MustCompile(`^\s*(?:const\s+)?[A-Za-z_][A-Za-z0-9_:<>]*\s*&\s+[A-Za-z_][A-Za-z0-9_]*\s*\([^;\n]*\?\s*[^;\n]*:\s*$`)
	cPlusPlusNoArgGTestMacroLinePattern                    = regexp.MustCompile(`^GTEST_[A-Z0-9_]+_\(\)\s*;?\s*(?://.*)?$`)
)

func maskCPlusPlusAnnotationMacros(text string) string {
	return cPlusPlusAnnotationMacroPattern.ReplaceAllStringFunc(text, func(match string) string {
		return strings.Repeat(" ", len(match))
	})
}

func cPlusPlusBlankMacroLine(trimmed string) bool {
	switch {
	case strings.HasPrefix(trimmed, "MOCK_METHOD("):
		return true
	case strings.HasPrefix(trimmed, "GMOCK_DECLARE_KIND_("):
		return true
	case strings.HasPrefix(trimmed, "GTEST_COMPILE_ASSERT_("):
		return true
	case strings.HasPrefix(trimmed, "GTEST_DISALLOW_COPY_AND_ASSIGN_("):
		return true
	case strings.HasPrefix(trimmed, "GTEST_REPEATER_METHOD_("):
		return true
	case strings.HasPrefix(trimmed, "GTEST_REVERSE_REPEATER_METHOD_("):
		return true
	case strings.HasPrefix(trimmed, "GTEST_IMPL_FORMAT_C_STRING_AS_POINTER_("):
		return true
	case strings.HasPrefix(trimmed, "GTEST_IMPL_FORMAT_C_STRING_AS_STRING_("):
		return true
	case strings.HasPrefix(trimmed, "GTEST_IMPL_CMP_HELPER_("):
		return true
	case strings.HasPrefix(trimmed, "VISIT_TYPE("):
		return true
	case strings.HasPrefix(trimmed, "SPECIALIZE_MAKE_SIGNED("):
		return true
	case strings.HasPrefix(trimmed, "FMT_TYPE_CONSTANT("):
		return true
	case strings.HasPrefix(trimmed, "FMT_FORMAT_AS("):
		return true
	case strings.HasPrefix(trimmed, "NLOHMANN_DEFINE_"):
		return true
	case strings.HasPrefix(trimmed, "JSON_IMPLEMENT_OPERATOR("):
		return true
	case strings.HasPrefix(trimmed, "DOCTEST_"):
		return true
	case strings.HasPrefix(trimmed, "BENCHMARK_CAPTURE("):
		return true
	case strings.HasPrefix(trimmed, "SETUP_TESTCASES("):
		return true
	case cPlusPlusStatementMacroLinePattern.MatchString(trimmed):
		return true
	case cPlusPlusNoArgGTestMacroLinePattern.MatchString(trimmed):
		return true
	default:
		return false
	}
}

func cPlusPlusMultilineBlankMacroStart(trimmed string) bool {
	return strings.HasPrefix(trimmed, "NLOHMANN_JSON_SERIALIZE_ENUM") ||
		strings.HasPrefix(trimmed, "TEST_CASE_TEMPLATE_INVOKE") ||
		strings.HasPrefix(trimmed, "JSON_IMPLEMENT_OPERATOR") ||
		strings.HasPrefix(trimmed, "GTEST_DEFINE_") ||
		strings.HasPrefix(trimmed, "GMOCK_DEFINE_") ||
		strings.HasPrefix(trimmed, "GTEST_COMPILE_ASSERT_") ||
		cPlusPlusStatementMacroLinePattern.MatchString(trimmed)
}

func cPlusPlusMultilineAnnotationMacroStart(trimmed string) bool {
	return strings.HasPrefix(trimmed, "GTEST_INTERNAL_DEPRECATED(") ||
		(strings.HasPrefix(trimmed, "GTEST_ATTRIBUTE_") && strings.Contains(trimmed, "("))
}

func cPlusPlusNextNonEmptyLineStarts(lines []string, start int, prefix string) bool {
	for i := start; i < len(lines); i++ {
		text, _ := splitLineEnding(lines[i])
		trimmed := strings.TrimSpace(text)
		if trimmed == "" {
			continue
		}
		return strings.HasPrefix(trimmed, prefix)
	}
	return false
}

func cPlusPlusMultilineTestMacroStart(trimmed string) bool {
	return (strings.HasPrefix(trimmed, "TEST_CASE_TEMPLATE") && !strings.HasPrefix(trimmed, "TEST_CASE_TEMPLATE_INVOKE")) ||
		strings.HasPrefix(trimmed, "TEMPLATE_TEST_CASE")
}

func cPlusPlusMultilineControlMacroStart(trimmed string) bool {
	return strings.HasPrefix(trimmed, "SECTION(") ||
		strings.HasPrefix(trimmed, "SUBCASE(")
}

func maskCPlusPlusStreamingMacroContinuations(lines []string, i int) int {
	for i+1 < len(lines) {
		text, newline := splitLineEnding(lines[i+1])
		trimmed := strings.TrimSpace(text)
		if !strings.HasPrefix(trimmed, "<<") && !strings.HasPrefix(trimmed, ".") {
			return i
		}
		i++
		lines[i] = maskLineText(text) + newline
		if strings.Contains(text, ";") {
			return i
		}
	}
	return i
}

func maskCPlusPlusTestMacroDefinition(text string) (string, bool) {
	match := cPlusPlusTestMacroPattern.FindString(text)
	if match == "" {
		return "", false
	}
	open := strings.LastIndex(match, "(")
	if open < 0 {
		return "", false
	}
	end := balancedCallEnd(text, open)
	if end < 0 {
		return "", false
	}
	brace := strings.Index(text[end:], "{")
	if brace < 0 {
		return paddedReplacement(leadingWhitespace(text), "void test_macro();", len(text)), true
	}
	brace += end
	replacement := paddedReplacement(leadingWhitespace(text), "void test_macro() ", brace)
	return replacement + text[brace:], true
}

func maskCPlusPlusDoctestControlMacro(text string) (string, bool) {
	match := cPlusPlusDoctestControlMacroPattern.FindString(text)
	if match == "" {
		return "", false
	}
	brace := strings.Index(text[len(match):], "{")
	if brace < 0 {
		return paddedReplacement(leadingWhitespace(text), "if (true)", len(text)), true
	}
	brace += len(match)
	replacement := paddedReplacement(leadingWhitespace(text), "if (true) ", brace)
	return replacement + text[brace:], true
}

func maskCPlusPlusFunctionLikeMacro(text, name, replacement string) string {
	for {
		start := strings.Index(text, name+"(")
		if start < 0 {
			return text
		}
		end := balancedCallEnd(text, start+len(name))
		if end < 0 {
			return text
		}
		text = text[:start] + sameLengthReplacement(replacement, end-start) + text[end:]
	}
}

func maskCPlusPlusLikelyMacro(text, name string) string {
	for {
		start := strings.Index(text, name+"(")
		if start < 0 {
			return text
		}
		open := start + len(name)
		end := balancedCallEnd(text, open)
		if end < 0 {
			return text
		}
		inner := text[open+1 : end-1]
		text = text[:start] + sameLengthReplacement(inner, end-start) + text[end:]
	}
}

func maskCPlusPlusTrailingDecltypeReturn(text string) string {
	for {
		start := strings.Index(text, "-> decltype(")
		if start < 0 {
			return text
		}
		open := start + len("-> decltype")
		end := balancedCallEnd(text, open)
		if end < 0 {
			return text
		}
		text = text[:start] + sameLengthReplacement("-> void", end-start) + text[end:]
	}
}

func maskCPlusPlusTemplateDecltypeExpressions(text string) string {
	searchFrom := 0
	for {
		relativeStart := strings.Index(text[searchFrom:], "decltype(")
		if relativeStart < 0 {
			return text
		}
		start := searchFrom + relativeStart
		lineStart := strings.LastIndexByte(text[:start], '\n') + 1
		prefix := text[lineStart:start]
		if !cPlusPlusTemplateDecltypeContext(prefix) {
			searchFrom = start + len("decltype(")
			continue
		}
		open := start + len("decltype")
		end := balancedCallEnd(text, open)
		if end < 0 {
			return text
		}
		text = text[:start] + sameLengthReplacementPreserveNewlines("void", text[start:end]) + text[end:]
		searchFrom = start + len("void")
	}
}

func cPlusPlusTemplateDecltypeContext(prefix string) bool {
	return strings.Contains(prefix, "<") &&
		(strings.Contains(prefix, "void_t<") ||
			strings.Contains(prefix, ",") ||
			strings.Contains(prefix, "std::is_") ||
			strings.Contains(prefix, "struct ") ||
			strings.Contains(prefix, "using "))
}

func maskCPlusPlusCatchMacro(text, name string) (string, bool) {
	start := strings.Index(text, name)
	if start < 0 {
		return "", false
	}
	open := strings.Index(text[start+len(name):], "(")
	if open < 0 {
		return "", false
	}
	open += start + len(name)
	end := balancedCallEnd(text, open)
	if end < 0 {
		return "", false
	}
	return text[:start] + sameLengthReplacement("catch(...)", end-start) + text[end:], true
}

func maskCPlusPlusFunctionLikeMacroPattern(text string, pattern *regexp.Regexp, replacement string) string {
	for {
		location := pattern.FindStringIndex(text)
		if location == nil {
			return text
		}
		open := strings.LastIndex(text[location[0]:location[1]], "(")
		if open < 0 {
			return text
		}
		start := location[0]
		end := balancedCallEnd(text, location[0]+open)
		if end < 0 {
			return text
		}
		text = text[:start] + sameLengthReplacement(replacement, end-start) + text[end:]
	}
}

func maskCPlusPlusDependentTemplateKeyword(text string) string {
	return cPlusPlusDependentTemplatePattern.ReplaceAllStringFunc(text, func(match string) string {
		parts := cPlusPlusDependentTemplatePattern.FindStringSubmatch(match)
		if len(parts) != 3 {
			return match
		}
		return sameLengthReplacement(parts[1]+parts[2], len(match))
	})
}

func maskCPlusPlusMemberOperatorCall(text string) string {
	return cPlusPlusMemberOperatorPattern.ReplaceAllStringFunc(text, func(match string) string {
		if strings.HasPrefix(match, "->") {
			return sameLengthReplacement("->op", len(match))
		}
		return sameLengthReplacement(".op", len(match))
	})
}

// maskCPlusPlusConversionOperatorDecl rewrites `operator T()` to a plain identifier
// followed by `()`, keeping the IDENTIFIER the same width as the operator's own name.
//
// Width parity matters twice here. The whole match keeps its width, as every mask in
// this file does, so offsets around it are unchanged. But the identifier has to keep
// its width too: a symbol's name is sliced from the UNMASKED content at the node's
// byte range, so a shorter stand-in read the wrong bytes back. `convert` is seven
// characters and `operator int` is twelve, which is exactly why that member came out
// named `operato` -- the first seven bytes of the real name -- and why every plain-target
// conversion operator in a repository collapsed onto that one symbol.
//
// The padding is '_' rather than a space so the stand-in stays a single identifier
// token; a space would end it and change what tree-sitter parses.
func maskCPlusPlusConversionOperatorDecl(text string) string {
	return cPlusPlusConversionOperatorDeclPattern.ReplaceAllStringFunc(text, func(match string) string {
		paren := strings.IndexByte(match, '(')
		if paren < 0 {
			return match
		}
		name := strings.TrimRight(match[:paren], " \t")
		if len(name) == 0 {
			return match
		}
		stand := "convert"
		if len(stand) > len(name) {
			stand = stand[:len(name)]
		}
		return stand + strings.Repeat("_", len(name)-len(stand)) + match[len(name):]
	})
}

func maskCPlusPlusOperatorCall(text string) string {
	return cPlusPlusOperatorCallPattern.ReplaceAllStringFunc(text, func(match string) string {
		// The stand-in identifier keeps the width of the OPERATOR NAME, not just
		// of the whole match. A symbol's name is sliced from the UNMASKED content
		// at the node's byte range, so a narrower stand-in reads the wrong bytes
		// back: `op` is two characters where `operator=` is nine. Padding with
		// '_' keeps it one identifier token, and the slice then returns the
		// operator's real spelling.
		paren := strings.LastIndexByte(match, '(')
		if paren < 0 {
			return match
		}
		name := strings.TrimRight(match[:paren], " \t")
		if name == "" {
			return match
		}
		stand := "op"
		if strings.HasPrefix(name, "::") {
			stand = "::op"
		}
		if len(stand) > len(name) {
			stand = stand[:len(name)]
		}
		return stand + strings.Repeat("_", len(name)-len(stand)) + match[len(name):]
	})
}

func maskCPlusPlusUnsignedFunctionalCast(text string) string {
	return cPlusPlusUnsignedCastPattern.ReplaceAllString(text, "uint32_t($1)")
}

func maskCPlusPlusEmptyDefaultInitializers(text string) string {
	text = replaceAllSameLength(text, "locale_ref loc = {}", "locale_ref loc = loc")
	text = replaceAllSameLength(text, "locale_ref = {}", "locale_ref = loc")
	text = replaceAllSameLength(text, "format_specs = {}", "format_specs = s")
	text = replaceAllSameLength(text, "const format_specs& specs = {}", "const format_specs& specs = s")
	text = replaceAllSameLength(text, "const format_specs& = {}", "const format_specs& = s")
	return text
}

func replaceAllSameLength(text, old, replacement string) string {
	return strings.ReplaceAll(text, old, sameLengthReplacement(replacement, len(old)))
}

func replacePatternSameLength(text string, pattern *regexp.Regexp, replacement string) string {
	return pattern.ReplaceAllStringFunc(text, func(match string) string {
		return sameLengthReplacement(replacement, len(match))
	})
}

func sameLengthReplacement(replacement string, length int) string {
	if len(replacement) >= length {
		return replacement[:length]
	}
	return replacement + strings.Repeat(" ", length-len(replacement))
}

func sameLengthReplacementPreserveNewlines(replacement, original string) string {
	var b strings.Builder
	b.Grow(len(original))
	replacementOffset := 0
	for i := 0; i < len(original); i++ {
		if original[i] == '\n' {
			b.WriteByte('\n')
			continue
		}
		if replacementOffset < len(replacement) {
			b.WriteByte(replacement[replacementOffset])
			replacementOffset++
		} else {
			b.WriteByte(' ')
		}
	}
	return b.String()
}

func balancedCallEnd(text string, open int) int {
	if open >= len(text) || text[open] != '(' {
		return -1
	}
	depth := 0
	for i := open; i < len(text); i++ {
		switch text[i] {
		case '(':
			depth++
		case ')':
			depth--
			if depth == 0 {
				return i + 1
			}
		}
	}
	return -1
}

func leadingWhitespace(text string) string {
	return text[:len(text)-len(strings.TrimLeft(text, " \t"))]
}

func paddedReplacement(indent, replacement string, width int) string {
	out := indent + replacement
	if len(out) >= width {
		return out[:width]
	}
	return out + strings.Repeat(" ", width-len(out))
}

func typeScriptGenericCallSignatureStarts(trimmed string) bool {
	return trimmed == "<" || (strings.HasPrefix(trimmed, "<") && strings.HasSuffix(trimmed, "("))
}

func typeScriptGenericCallSignatureReturnStarts(trimmed string) bool {
	return strings.HasPrefix(trimmed, "):") || strings.HasPrefix(trimmed, ") =>")
}

func typeScriptGenericCallSignatureEnds(trimmed string, inReturn bool) bool {
	if trimmed == "" {
		return true
	}
	if inReturn && trimmed == ">" {
		return true
	}
	if strings.HasSuffix(trimmed, "<") || strings.HasSuffix(trimmed, ",") {
		return false
	}
	if strings.HasPrefix(trimmed, "):") {
		return !strings.HasSuffix(trimmed, "(") && !strings.HasSuffix(trimmed, "<")
	}
	return strings.HasPrefix(trimmed, ") =>") && !strings.HasSuffix(trimmed, "<")
}

func maskLineText(text string) string {
	return strings.Repeat(" ", len(text))
}

func Supported(path string) bool {
	return newLanguageRouter().supports(path)
}

var (
	looksLikeFluxKustomizationManifestRe  = regexp.MustCompile(`(?m)^apiVersion:\s*kustomize\.toolkit\.fluxcd\.io/`)
	looksLikeFluxKustomizationManifestRe2 = regexp.MustCompile(`(?m)^kind:\s*Kustomization\s*$`)
)

func looksLikeFluxKustomizationManifest(content string) bool {
	return looksLikeFluxKustomizationManifestRe.MatchString(content) &&
		looksLikeFluxKustomizationManifestRe2.MatchString(content)
}

// objcBareAuditMacroPattern matches file-scope nullability/sendability audit
// macros that expand to nothing statement-like (`NS_ASSUME_NONNULL_BEGIN`,
// `NS_HEADER_AUDIT_BEGIN(nullability, sendability)`); tree-sitter-objc has no
// production for a bare identifier at file scope, so an unmasked occurrence
// derails the parse of everything that follows (AFHTTPSessionManager.h lost
// its whole @interface to this).
var objcBareAuditMacroPattern = regexp.MustCompile(`^NS_(?:ASSUME_NONNULL_(?:BEGIN|END)|HEADER_AUDIT_(?:BEGIN|END)\s*\([^)]*\))$`)

var (
	looksLikeObjectiveCRe  = regexp.MustCompile(`(?m)^\s*@(?:interface|implementation|protocol|class|end)\b`)
	looksLikeObjectiveCRe2 = regexp.MustCompile(`(?m)^\s*#import\s+[<"]`)
)

func looksLikeObjectiveC(content string) bool {
	return looksLikeObjectiveCRe.MatchString(content) ||
		looksLikeObjectiveCRe2.MatchString(content)
}

var looksLikeCPlusPlusHeaderRe = regexp.MustCompile(`(?m)^\s*(namespace|template\s*<|class\s+\w|struct\s+\w+\s*:|using\s+\w+\s*=|(?:inline\s+)?auto\s+\w+\s*\()`)

func looksLikeCPlusPlusHeader(content string) bool {
	return looksLikeCPlusPlusHeaderRe.MatchString(content) ||
		strings.Contains(content, "std::") ||
		strings.Contains(content, "extern \"C\"") ||
		strings.Contains(content, "::")
}

// The host filters paths before dispatch. Reuse the host language's tier
// for dialects that use the same grammar.
var rustLanguageExtensions = map[string]languageSpec{
	".ejs":      {language: "EJS"},
	".feature":  {language: "Gherkin"},
	".qml":      {language: "QML"},
	".rt":       {language: "Rattle"},
	".cbl":      {language: "COBOL"},
	".cob":      {language: "COBOL"},
	".cobol":    {language: "COBOL"},
	".cpy":      {language: "COBOL"},
	".f":        {language: "Fortran"},
	".f90":      {language: "Fortran"},
	".f95":      {language: "Fortran"},
	".f03":      {language: "Fortran"},
	".f08":      {language: "Fortran"},
	".vb":       {language: "Visual Basic .NET"},
	".xaml":     {language: "XAML"},
	".csproj":   {language: "MSBuild Project"},
	".vbproj":   {language: "MSBuild Project"},
	".fsproj":   {language: "MSBuild Project"},
	".sln":      {language: "MSBuild Project"},
	".slnx":     {language: "MSBuild Project"},
	".lisp":     {language: "Common Lisp"},
	".cl":       {language: "Common Lisp"},
	".lsp":      {language: "Common Lisp"},
	".asd":      {language: "Common Lisp"},
	".dm":       {language: "DreamMaker"},
	".dme":      {language: "DreamMaker"},
	".robot":    {language: "Robot Framework"},
	".resource": {language: "Robot Framework"},
	".gd":       {language: "GDScript"},
	// Google Apps Script. The companion may refine a GLSL, Gosu or Genie source.
	".gs":  treeSitterLanguages[".js"],
	".vhd": {language: "VHDL", inventoryOnly: true},
	".lhs": {language: "Literate Haskell", inventoryOnly: true},
	".pks": {language: "PLSQL", inventoryOnly: true},
	".pkb": {language: "PLSQL", inventoryOnly: true},
	// The companion may refine a Babashka script to Clojure.
	".bb":    {language: "BitBake", inventoryOnly: true},
	".qmd":   treeSitterLanguages[".md"],
	".phtml": treeSitterLanguages[".php"],
	".mjs":   treeSitterLanguages[".js"],
	".cjs":   treeSitterLanguages[".js"],
	".mts":   treeSitterLanguages[".ts"],
	".cts":   treeSitterLanguages[".ts"],
	".pyi":   treeSitterLanguages[".py"],
	// The companion checks .inc content and may refine a Puppet .pp file to Pascal.
	".pas": {language: "Pascal"},
	".dpr": {language: "Pascal"},
	".dpk": {language: "Pascal"},
	".lpr": {language: "Pascal"},
	".inc": {language: "Pascal"},
	".dfm": {language: "Pascal"},
	".lfm": {language: "Pascal"},
	// Rust inspects .cls content before emitting a file or parsing a change.
	".cls":       {language: "Apex"},
	".trigger":   {language: "Apex"},
	".ps1":       {language: "PowerShell"},
	".psm1":      {language: "PowerShell"},
	".psd1":      {language: "PowerShell"},
	".razor":     {language: "Razor"},
	".cshtml":    {language: "Razor"},
	".blade.php": {language: "Blade"},
	".liquid":    {language: "Liquid"},
	".luau":      treeSitterLanguages[".lua"],
	".ets":       treeSitterLanguages[".ts"],
	".cu":        treeSitterLanguages[".cpp"],
	".cuh":       treeSitterLanguages[".cpp"],
	".ino":       treeSitterLanguages[".cpp"],
	".metal":     treeSitterLanguages[".cpp"],
	// .v starts as V. The Rust companion checks the source for HDL.
	".vh":  {language: "Verilog"},
	".sv":  {language: "SystemVerilog"},
	".svh": {language: "SystemVerilog"},
}

// rustContentLanguages are inventory languages the companion selects from a
// shared extension's content alone; no table entry names them.
var rustContentLanguages = []string{"Genie", "Gosu"}

func rustTemplateLanguage(language string) bool {
	return language == "Razor" || language == "Blade" || language == "Liquid"
}

func languageForPath(path string) (languageSpec, bool) {
	return newLanguageRouter().forPath(path)
}

// A shared extension is sufficient to request content, but cannot supply a
// language for diagnostics or health when there is no source to inspect.
func (r languageRouter) forPath(path string) (languageSpec, bool) {
	spec, ok := routeLanguage(path)
	if pascalInclude(path, spec.language) || sharedScriptExtension(path, spec.language) {
		return languageSpec{}, false
	}
	return spec, ok
}

// Use built-in mappings before configured aliases.
func routeLanguage(path string) (languageSpec, bool) {
	if spec, ok := builtinLanguageForPath(path); ok {
		return spec, true
	}
	aliases := configuredAliases()
	if len(aliases.targets) == 0 {
		return languageSpec{}, false
	}
	target, ok := aliases.targets[strings.ToLower(filepath.Ext(path))]
	return target.spec, ok
}

func builtinLanguageForPath(path string) (languageSpec, bool) {
	base := filepath.Base(path)
	if base == "go.mod" {
		return languageSpec{language: "Go Module"}, true
	}
	base = strings.ToLower(base)
	if base == "dockerfile" || strings.HasPrefix(base, "dockerfile.") {
		return languageSpec{language: "Dockerfile"}, true
	}
	if base == "makefile" || strings.HasPrefix(base, "makefile.") || base == "gnumakefile" {
		return languageSpec{language: "Make"}, true
	}
	if base == "kustomization.yaml" || base == "kustomization.yml" || base == "kustomization" {
		return languageSpec{language: "Kustomize"}, true
	}
	if base == "jenkinsfile" || strings.HasSuffix(base, ".jenkinsfile") {
		return treeSitterLanguages[".groovy"], true
	}
	// Rake files are Ruby on the Rust engine, which reads their task blocks.
	if base == "rakefile" || strings.HasSuffix(base, ".rake") {
		return treeSitterLanguages[".rb"], true
	}
	if spec, ok := inventoryLanguageForSuffix(base); ok {
		if rustTemplateLanguage(spec.language) {
			spec.inventoryOnly = false
		}
		return spec, true
	}
	ext := filepath.Ext(base)
	if spec, ok := rustLanguageExtensions[ext]; ok {
		return spec, true
	}
	if ext == ".mdx" {
		return treeSitterLanguages[".md"], true
	}
	if spec, ok := treeSitterLanguages[ext]; ok {
		return spec, true
	}
	if spec, ok := inventoryLanguageExtensions[ext]; ok {
		return spec, true
	}
	if spec, ok := inventoryLanguageFilenames[base]; ok {
		return spec, true
	}
	return languageSpec{}, false
}

func inventoryLanguageForSuffix(base string) (languageSpec, bool) {
	var suffixes []string
	for suffix := range inventoryLanguageExtensions {
		if strings.Count(suffix, ".") > 1 {
			suffixes = append(suffixes, suffix)
		}
	}
	sort.Slice(suffixes, func(i, j int) bool {
		if len(suffixes[i]) == len(suffixes[j]) {
			return suffixes[i] < suffixes[j]
		}
		return len(suffixes[i]) > len(suffixes[j])
	})
	for _, suffix := range suffixes {
		if strings.HasSuffix(base, suffix) {
			return inventoryLanguageExtensions[suffix], true
		}
	}
	return languageSpec{}, false
}

// fallbackEntities dispatches to a per-format extractor for files with no
// tree-sitter grammar. Every extractor below that scans line-by-line polls
// stop every stopPollStride lines, mirroring the cadence search_cache.go
// uses for its own per-record loops: a maximum-sized Markdown, HTML, XML or
// JSON file is exactly the case a cancellation landing mid-file needs to
// interrupt, since the caller discards the whole result once ctx expires
// regardless of how much of the file this pass already walked.
func fallbackEntities(path, content, language string, stop func() bool) []Entity {
	switch language {
	case "Dockerfile":
		return dockerfileEntities(content, stop)
	case "Kustomize":
		return kustomizeEntities(content, stop)
	case "JSON", "JSON5":
		return jsonLikeEntities(content, stop)
	case "TOML":
		return tomlEntities(content, stop)
	case "XML":
		return xmlEntities(content, stop)
	case "Make":
		return makeEntities(content, stop)
	case "Markdown":
		return markdownEntities(content, stop)
	case "HTML":
		return htmlEntities(path, content, stop)
	case "CSS":
		return cssEntities(content, stop)
	case "GraphQL":
		entities := inventoryEntities(path, content, language)
		if stopped(stop) {
			return entities
		}
		entities = append(entities, graphqlSchemaEntities(content)...)
		return entities
	case "Vue", "Svelte":
		return componentEntities(path, content, language, stop)
	default:
		return inventoryEntities(path, content, language)
	}
}

func inventoryEntities(path, content, language string) []Entity {
	lines := strings.Split(content, "\n")
	base := strings.TrimSuffix(filepath.Base(path), filepath.Ext(path))
	if base == "" {
		base = filepath.Base(path)
	}
	if base == "" {
		base = strings.ToLower(language)
	}
	kind := "document"
	signature := strings.ToLower(language) + " document " + base
	return []Entity{simpleFallbackEntity(kind, base, signature, 1, maxInt(1, len(lines)), content)}
}

func dockerfileEntities(content string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	var entities []Entity
	stageIndex := 0
	for index, line := range lines {
		if index%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		trimmed := strings.TrimSpace(line)
		if trimmed == "" || strings.HasPrefix(trimmed, "#") {
			continue
		}
		fields := strings.Fields(trimmed)
		if len(fields) == 0 || !strings.EqualFold(fields[0], "FROM") {
			continue
		}
		stageIndex++
		name := fmt.Sprintf("stage%d", stageIndex)
		for i := 2; i+1 < len(fields); i++ {
			if strings.EqualFold(fields[i], "AS") {
				name = fields[i+1]
				break
			}
		}
		startLine := index + 1
		endLine := len(lines)
		for j := index + 1; j < len(lines); j++ {
			next := strings.TrimSpace(lines[j])
			if len(strings.Fields(next)) > 0 && strings.EqualFold(strings.Fields(next)[0], "FROM") {
				endLine = j
				break
			}
		}
		block := strings.Join(lines[startLine-1:endLine], "\n")
		entities = append(entities, Entity{
			Kind:        "stage",
			Name:        name,
			Signature:   normalize(trimmed),
			StartLine:   startLine,
			EndLine:     endLine,
			BodyHash:    hash(normalize(block)),
			Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: trimmed}, block))),
		})
	}
	return entities
}

func kustomizeEntities(content string, stop func() bool) []Entity {
	return yamlKeyEntities(content, "kustomize", stop)
}

var yamlKeyEntitiesKeyRe = regexp.MustCompile(`^([A-Za-z_][A-Za-z0-9_-]*):`)

func yamlKeyEntities(content, prefix string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	var entities []Entity
	for i, line := range lines {
		if i%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		trimmed := strings.TrimSpace(line)
		if trimmed == "" || strings.HasPrefix(trimmed, "#") {
			continue
		}
		match := yamlKeyEntitiesKeyRe.FindStringSubmatch(trimmed)
		if match == nil {
			continue
		}
		name := match[1]
		entities = append(entities, simpleFallbackEntity("section", prefix+"/"+name, "section "+name, i+1, i+1, trimmed))
	}
	return entities
}

var jsonLikeEntitiesKeyRe = regexp.MustCompile(`^\s*["']?([A-Za-z_][A-Za-z0-9_.-]*)["']?\s*:`)

func jsonLikeEntities(content string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	var entities []Entity
	seen := map[string]bool{}
	for i, line := range lines {
		if i%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		match := jsonLikeEntitiesKeyRe.FindStringSubmatch(line)
		if match == nil || seen[match[1]] {
			continue
		}
		seen[match[1]] = true
		entities = append(entities, simpleFallbackEntity("section", match[1], "json key "+match[1], i+1, i+1, strings.TrimSpace(line)))
	}
	return entities
}

var (
	tomlEntitiesSectionRe = regexp.MustCompile(`^\s*\[+\s*([A-Za-z0-9_.-]+)\s*\]+`)
	tomlEntitiesKeyRe     = regexp.MustCompile(`^\s*([A-Za-z_][A-Za-z0-9_.-]*)\s*=`)
)

func tomlEntities(content string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	var entities []Entity
	seen := map[string]bool{}
	for i, line := range lines {
		if i%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		name := ""
		kind := "section"
		if match := tomlEntitiesSectionRe.FindStringSubmatch(line); match != nil {
			name = match[1]
		} else if match := tomlEntitiesKeyRe.FindStringSubmatch(line); match != nil {
			name = match[1]
			kind = "setting"
		}
		if name == "" || seen[kind+"\x00"+name] {
			continue
		}
		seen[kind+"\x00"+name] = true
		entities = append(entities, simpleFallbackEntity(kind, name, kind+" "+name, i+1, i+1, strings.TrimSpace(line)))
	}
	return entities
}

var xmlEntitiesTagRe = regexp.MustCompile(`<\s*([A-Za-z_][A-Za-z0-9_.:-]*)\b`)

func xmlEntities(content string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	var entities []Entity
	seen := map[string]bool{}
	for i, line := range lines {
		if i%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		match := xmlEntitiesTagRe.FindStringSubmatch(line)
		if match == nil || strings.HasPrefix(match[1], "?") || seen[match[1]] {
			continue
		}
		seen[match[1]] = true
		entities = append(entities, simpleFallbackEntity("element", match[1], "xml element "+match[1], i+1, i+1, strings.TrimSpace(line)))
	}
	return entities
}

var makeEntitiesTargetRe = regexp.MustCompile(`^([A-Za-z0-9_.%/-]+)\s*:`)

func makeEntities(content string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	var entities []Entity
	for i, line := range lines {
		if i%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		if strings.HasPrefix(line, "\t") || strings.TrimSpace(line) == "" || strings.HasPrefix(strings.TrimSpace(line), "#") {
			continue
		}
		match := makeEntitiesTargetRe.FindStringSubmatch(line)
		if match == nil || strings.Contains(match[1], "=") {
			continue
		}
		entities = append(entities, simpleFallbackEntity("target", match[1], "make target "+match[1], i+1, i+1, strings.TrimSpace(line)))
	}
	return entities
}

var (
	markdownEntitiesHeadingRe = regexp.MustCompile(`^(#{1,6})\s+(.+)$`)
	markdownEntitiesFenceRe   = regexp.MustCompile("^(```+|~~~+)\\s*([A-Za-z0-9_+-]*)")
	// Count the padding separately: it depends on the marker's column.
	markdownListMarkerRe    = regexp.MustCompile(`^(?:[-*+]|[0-9]{1,9}[.)])`)
	markdownThematicBreakRe = regexp.MustCompile(`^(?:-(?:[ \t]*-){2,}|\*(?:[ \t]*\*){2,})[ \t]*$`)
)

// markdownEntities emits a section per heading and a code_fence per fence. Lines
// inside a fence are code, not Markdown: a `# comment` in a shell fence is not a
// heading, and the closing fence is not a second fence.
//
// A fence inside a list item, whether on the item's first line ("- ```sh") or
// on a line indented under it, ends at its closer or with the item, whichever
// comes first, as CommonMark specifies. Any other fence counts only once a later
// line closes it: CommonMark runs an unclosed fence to the end of its container,
// but this scan tracks list items only, not block quotes or HTML blocks, so a
// delimiter it misjudged would otherwise hide every heading after it. Such an
// opener is an ordinary line instead.
func markdownEntities(content string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	closers, ok := newMarkdownFenceClosers(lines, stop)
	if !ok {
		return nil
	}
	var entities []Entity
	fenceIndex := 0
	var fence markdownFence
	var items markdownListItems
	for i, line := range lines {
		if i%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		if fence.holds(line) {
			continue
		}
		item, body := items.enter(lines[i:])
		if match := markdownEntitiesHeadingRe.FindStringSubmatch(line); match != nil {
			name := strings.TrimSpace(strings.Trim(match[2], "#"))
			entities = append(entities, simpleFallbackEntity("section", slugName(name), "markdown heading "+name, i+1, i+1, strings.TrimSpace(line)))
			continue
		}
		if marker, lang, ok := markdownFenceOpens(body); ok && (item > 0 || closers.closeAfter(i, marker)) {
			fence = markdownFence{marker: marker, item: item}
			fenceIndex++
			entities = append(entities, markdownFenceEntity(fenceIndex, lang, i+1, line))
		}
	}
	return entities
}

// markdownFence is the fence a Markdown scan is inside, if any.
type markdownFence struct {
	marker string // the opening run; empty outside a fence
	item   int    // content column of the list item it is in, 0 outside one
}

// holds reports whether line belongs to the open fence, closing the fence when
// line is its closer. A nonblank line that leaves the fence's list item ends
// the fence without belonging to it, so it is never the fence's closer.
func (fence *markdownFence) holds(line string) bool {
	if fence.marker == "" {
		return false
	}
	if fence.item > 0 {
		indent, body := markdownIndent(line, 0)
		if indent < fence.item && body != "" && body != "\r" {
			fence.marker = "" // the list item ended, and its fence with it
			return false
		}
	}
	if markdownFenceCloses(line, fence.marker, fence.item) {
		fence.marker = ""
	}
	return true
}

func markdownFenceEntity(index int, lang string, lineNumber int, line string) Entity {
	if lang == "" {
		lang = "text"
	}
	name := fmt.Sprintf("code_fence_%d_%s", index, lang)
	return simpleFallbackEntity("code_fence", name, "markdown code fence "+lang, lineNumber, lineNumber, strings.TrimSpace(line))
}

// markdownListItems holds the content columns of the list items the scan is
// inside, innermost last.
type markdownListItems []int

// enter processes lines[0]. It leaves each item that a nonblank line is
// indented less than, and starts the item a list marker opens. It returns the
// content column of the innermost item holding line (0 outside a list) and the
// text where a fence could start: line without that indentation and marker, or
// "" when line is blank or indented code. CommonMark lets a paragraph's lazy
// continuation line stay in an item unindented; here it ends the item, so a
// fence after it reads as one outside the list.
func (items *markdownListItems) enter(lines []string) (item int, body string) {
	column, body := markdownIndent(strings.TrimSuffix(lines[0], "\r"), 0)
	if body == "" {
		return items.innermost(), ""
	}
	for len(*items) > 0 && column < items.innermost() {
		*items = (*items)[:len(*items)-1]
	}
	item = items.innermost()
	if column > item+3 || markdownThematicBreakRe.MatchString(body) {
		return item, ""
	}

	// A nested item can start on its parent's first line.
	for {
		marker := markdownListMarkerRe.FindString(body)
		if marker == "" {
			return item, body
		}
		end := column + len(marker)
		next, rest := markdownIndent(body[len(marker):], end)
		if next == end && rest != "" {
			return item, body // no separator, e.g. "-flag"
		}
		// A marker alone already counts as the item's one permitted
		// initial blank line. A second blank leaves no item to continue.
		if rest == "" && len(lines) > 1 && strings.Trim(lines[1], " \t\r") == "" {
			return item, ""
		}
		// An empty first line has one implicit column of padding, even
		// with trailing whitespace. Five or more columns start indented
		// code, also with just one column of list padding.
		if rest == "" || next-end > 4 {
			*items = append(*items, end+1)
			return end + 1, ""
		}
		*items = append(*items, next)
		item, column, body = next, next, rest
	}
}

func (items markdownListItems) innermost() int {
	if len(items) == 0 {
		return 0
	}
	return items[len(items)-1]
}

// markdownFenceOpens reports whether body, a line without its list indentation,
// opens a code fence, returning its marker run and its info-string language. A
// backtick fence's info string cannot itself hold a backtick, so "```x```" is
// inline code at the start of a line.
func markdownFenceOpens(body string) (marker, lang string, ok bool) {
	match := markdownEntitiesFenceRe.FindStringSubmatch(body)
	if match == nil || match[1][0] == '`' && strings.Contains(body[len(match[1]):], "`") {
		return "", "", false
	}
	return match[1], match[2], true
}

// markdownFenceCloses reports whether line closes a fence opened by marker in a
// list item whose content starts at column item (0 outside one): a run of the
// same character at least as long, with nothing else on the line.
func markdownFenceCloses(line, marker string, item int) bool {
	char, run, ok := markdownFenceDelimiter(line, item)
	return ok && char == marker[0] && run >= len(marker)
}

// markdownFenceDelimiter reports whether line holds only a run of three or more
// backticks or tildes, as a closing fence does, and returns its character and
// length.
func markdownFenceDelimiter(line string, item int) (char byte, run int, ok bool) {
	column, body := markdownIndent(line, 0)
	if column < item || column > item+3 {
		return 0, 0, false
	}
	body = strings.TrimRight(body, " \t\r")
	if len(body) < 3 || body[0] != '`' && body[0] != '~' || strings.Trim(body, body[:1]) != "" {
		return 0, 0, false
	}
	return body[0], len(body), true
}

// markdownIndent consumes horizontal whitespace starting at an absolute
// column. A tab advances to the next multiple of four, including after a
// list marker. Only the columns beyond the item's padding indent a fence.
func markdownIndent(line string, column int) (int, string) {
	for i, char := range line {
		switch char {
		case ' ':
			column++
		case '\t':
			column += 4 - column%4
		default:
			return column, line[i:]
		}
	}
	return column, ""
}

// markdownFenceClosers indexes possible top-level closers. Scanning backwards,
// keep a delimiter only if it is longer than every later one of the same kind.
// A later run of equal or greater width would close the same openers. A file
// full of identical delimiters thus needs only one entry.
type markdownFenceClosers map[byte][]markdownFenceEnd

type markdownFenceEnd struct {
	line, width int
}

func newMarkdownFenceClosers(lines []string, stop func() bool) (markdownFenceClosers, bool) {
	closers := make(markdownFenceClosers)
	for offset := range lines {
		if offset%stopPollStride == 0 && stopped(stop) {
			return nil, false
		}
		i := len(lines) - 1 - offset
		char, width, ok := markdownFenceDelimiter(lines[i], 0)
		if !ok {
			continue
		}
		ends := closers[char]
		if len(ends) == 0 || width > ends[len(ends)-1].width {
			closers[char] = append(ends, markdownFenceEnd{line: i, width: width})
		}
	}
	return closers, true
}

// Openers are visited in order. Discard runs we have passed, leaving the
// longest possible closer for this marker at the end of its slice.
func (closers markdownFenceClosers) closeAfter(i int, marker string) bool {
	ends := closers[marker[0]]
	for len(ends) > 0 && ends[len(ends)-1].line <= i {
		ends = ends[:len(ends)-1]
	}
	closers[marker[0]] = ends
	return len(ends) > 0 && ends[len(ends)-1].width >= len(marker)
}

// htmlEntitiesIdRe matches a literal `id` attribute. The attribute name must start
// the line or follow whitespace: `\b` also matched after `-` and `:`, so
// `data-id=`, `:task-id="selectedId"` and the Vue bindings `:id="inputId"` and
// `v-bind:id="rowDomId"` minted elements named after data attributes or bound
// expressions.
var htmlEntitiesIdRe = regexp.MustCompile(`(?:^|\s)id\s*=\s*["']([^"']+)["']`)

func htmlEntities(path, content string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	var entities []Entity
	seen := map[string]bool{}
	base := strings.TrimSuffix(filepath.Base(path), filepath.Ext(path))
	entities = append(entities, simpleFallbackEntity("document", base, "html document "+base, 1, maxInt(1, len(lines)), base))
	for i, line := range lines {
		if i%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		for _, match := range htmlEntitiesIdRe.FindAllStringSubmatch(line, -1) {
			name := slugName(match[1])
			if name == "" || seen[name] {
				continue
			}
			seen[name] = true
			entities = append(entities, simpleFallbackEntity("element", name, "html id "+match[1], i+1, i+1, strings.TrimSpace(line)))
		}
	}
	return entities
}

var cssEntitiesSelectorRe = regexp.MustCompile(`^\s*([.#]?[A-Za-z_][A-Za-z0-9_-]*)\s*\{`)

func cssEntities(content string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	var entities []Entity
	for i, line := range lines {
		if i%stopPollStride == 0 && stopped(stop) {
			return entities
		}
		match := cssEntitiesSelectorRe.FindStringSubmatch(line)
		if match == nil {
			continue
		}
		name := strings.TrimPrefix(strings.TrimPrefix(match[1], "."), "#")
		entities = append(entities, simpleFallbackEntity("selector", name, "css selector "+match[1], i+1, i+1, strings.TrimSpace(line)))
	}
	return entities
}

func componentEntities(path, content, language string, stop func() bool) []Entity {
	lines := strings.Split(content, "\n")
	base := strings.TrimSuffix(filepath.Base(path), filepath.Ext(path))
	entities := []Entity{simpleFallbackEntity("component", base, language+" component "+base, 1, maxInt(1, len(lines)), base)}
	if language == "Vue" {
		// Only the template contains HTML IDs. Keep the original line numbers
		// and document range even when the template follows a script.
		markup := []byte(vueBlankView(content))
		for _, block := range vueBlocks(content, "template") {
			copy(markup[block.bodyStart:block.bodyEnd], content[block.bodyStart:block.bodyEnd])
		}
		entities = append(entities, htmlEntities(path, string(markup), stop)...)
	}
	return entities
}

var (
	cFamilyTypeLineRe     = regexp.MustCompile(`^\s*(?:typedef\s+)?(struct|union|enum|class)\s+([A-Za-z_][A-Za-z0-9_]*)\b`)
	cFamilyTypedefNameRe  = regexp.MustCompile(`([A-Za-z_][A-Za-z0-9_]*)\s*(?:\[[^\]]*\])?\s*$`)
	cFamilyFunctionNameRe = regexp.MustCompile(`([A-Za-z_][A-Za-z0-9_]*)\s*\([^;{}]*\)\s*(?:[A-Za-z_][A-Za-z0-9_]*\s*)*$`)
)

var cFamilyNonFunctionNames = map[string]bool{
	"alignof": true,
	"catch":   true,
	"do":      true,
	"for":     true,
	"if":      true,
	"return":  true,
	"sizeof":  true,
	"switch":  true,
	"typeof":  true,
	"while":   true,
}

// fastCFamilyEntities is the ProfileFast C/C++ parser. It never reaches
// tree-sitter, so the walk's stop predicate never covered it, yet its two line
// loops each call a forward statement/brace scan that runs to end-of-file on a
// declaration that never terminates -- quadratic in file length, in plain Go,
// with nothing able to stop it. It takes the same predicate the walk takes; nil
// (no caller deadline) leaves both loops exactly as they were.
func fastCFamilyEntities(path, content, language string, stop func() bool) []Entity {
	_ = path
	_ = language
	stripped := stripCodeLiteralsAndComments(content)
	lines := strings.Split(stripped, "\n")
	originalLines := strings.Split(content, "\n")
	var entities []Entity
	entities = append(entities, fastCFamilyTypeEntities(lines, originalLines, stop)...)
	if stopped(stop) {
		return entities
	}
	entities = append(entities, fastCFamilyFunctionEntities(lines, originalLines, stop)...)
	sort.Slice(entities, func(i, j int) bool {
		if entities[i].StartLine == entities[j].StartLine {
			if entities[i].Kind == entities[j].Kind {
				return entities[i].Name < entities[j].Name
			}
			return entities[i].Kind < entities[j].Kind
		}
		return entities[i].StartLine < entities[j].StartLine
	})
	return entities
}

func fastCFamilyTypeEntities(lines, originalLines []string, stop func() bool) []Entity {
	var entities []Entity
	seen := map[string]bool{}
	depth := 0
	for i := 0; i < len(lines); i++ {
		if stopped(stop) {
			return entities
		}
		trimmed := strings.TrimSpace(lines[i])
		if depth != 0 || trimmed == "" || strings.HasPrefix(trimmed, "#") {
			depth += braceDelta(lines[i])
			if depth < 0 {
				depth = 0
			}
			continue
		}
		for _, match := range cFamilyTypeLineRe.FindAllStringSubmatch(trimmed, -1) {
			kind := match[1]
			name := match[2]
			key := kind + "\x00" + name + "\x00" + fmt.Sprint(i+1)
			if seen[key] {
				continue
			}
			seen[key] = true
			end := fastCFamilyStatementEnd(lines, i, stop)
			// This kind is a regexp capture into the stripped file. Other
			// callers pass a literal kind.
			entities = append(entities, fastCFamilyEntity(strings.Clone(kind), name, i+1, end, originalLines))
		}
		if !strings.HasPrefix(trimmed, "typedef ") {
			continue
		}
		end := fastCFamilyStatementEnd(lines, i, stop)
		statement := strings.TrimSpace(strings.Join(lines[i:end], " "))
		statement = strings.TrimSuffix(statement, ";")
		if match := cFamilyTypedefNameRe.FindStringSubmatch(statement); match != nil {
			name := match[1]
			key := "type\x00" + name + "\x00" + fmt.Sprint(i+1)
			if seen[key] {
				continue
			}
			seen[key] = true
			entities = append(entities, fastCFamilyEntity("type", name, i+1, end, originalLines))
		}
		depth += braceDelta(lines[i])
		if depth < 0 {
			depth = 0
		}
	}
	return entities
}

func fastCFamilyFunctionEntities(lines, originalLines []string, stop func() bool) []Entity {
	var entities []Entity
	depth := 0
	pendingStart := -1
	pending := ""
	for i := 0; i < len(lines); i++ {
		if stopped(stop) {
			return entities
		}
		line := lines[i]
		trimmed := strings.TrimSpace(line)
		if depth != 0 {
			depth += braceDelta(line)
			if depth < 0 {
				depth = 0
			}
			continue
		}
		if trimmed == "" || strings.HasPrefix(trimmed, "#") {
			pending = ""
			pendingStart = -1
			continue
		}
		if pendingStart < 0 {
			pendingStart = i
		}
		pending = strings.TrimSpace(pending + " " + trimmed)
		if brace := strings.IndexByte(line, '{'); brace >= 0 {
			signature := strings.TrimSpace(pending)
			if idx := strings.IndexByte(signature, '{'); idx >= 0 {
				signature = strings.TrimSpace(signature[:idx])
			} else if braceText := strings.TrimSpace(line[brace:]); braceText != "" {
				signature = strings.TrimSpace(strings.TrimSuffix(signature, braceText))
			}
			if name := fastCFamilyFunctionName(signature); name != "" {
				end := fastCFamilyBraceEnd(lines, i, stop)
				entities = append(entities, fastCFamilyEntity("function", name, pendingStart+1, end, originalLines))
				i = end - 1
				pending = ""
				pendingStart = -1
				depth = 0
				continue
			}
			depth += braceDelta(line)
			pending = ""
			pendingStart = -1
			continue
		}
		if strings.Contains(line, ";") {
			pending = ""
			pendingStart = -1
		}
	}
	return entities
}

func fastCFamilyFunctionName(signature string) string {
	signature = strings.TrimSpace(signature)
	if signature == "" || strings.Contains(signature, "=") {
		return ""
	}
	match := cFamilyFunctionNameRe.FindStringSubmatch(signature)
	if match == nil {
		return ""
	}
	name := match[1]
	if cFamilyNonFunctionNames[name] {
		return ""
	}
	return name
}

// fastCFamilyStatementEnd scans forward from start for the end of a single
// declaration. An unterminated declaration (never closed by `;` or `}`) makes
// this run to EOF, and every call site invokes it once per candidate line, so
// a single malformed file made the pair quadratic in file length with nothing
// able to stop it; stop is the same walk-level predicate the outer loops
// already poll, threaded down so a deadline expiring mid-scan takes effect
// here too rather than only between whole top-level declarations.
func fastCFamilyStatementEnd(lines []string, start int, stop func() bool) int {
	depth := 0
	for i := start; i < len(lines); i++ {
		if stopped(stop) {
			return i + 1
		}
		depth += braceDelta(lines[i])
		if strings.Contains(lines[i], ";") && depth <= 0 {
			return i + 1
		}
		if depth <= 0 && strings.Contains(lines[i], "}") {
			return i + 1
		}
	}
	return start + 1
}

// fastCFamilyBraceEnd is fastCFamilyStatementEnd's sibling for a function
// body: it scans forward for the matching closing brace and is exposed to the
// same unbounded-scan risk on an unterminated body.
func fastCFamilyBraceEnd(lines []string, start int, stop func() bool) int {
	depth := 0
	for i := start; i < len(lines); i++ {
		if stopped(stop) {
			return i + 1
		}
		depth += braceDelta(lines[i])
		if depth <= 0 && i > start {
			return i + 1
		}
	}
	return len(lines)
}

func braceDelta(line string) int {
	delta := 0
	for _, ch := range line {
		switch ch {
		case '{':
			delta++
		case '}':
			delta--
		}
	}
	return delta
}

func fastCFamilyEntity(kind, name string, startLine, endLine int, lines []string) Entity {
	signature := ""
	if startLine > 0 && startLine <= len(lines) {
		signature = strings.TrimSpace(lines[startLine-1])
	}
	if signature == "" {
		signature = kind + " " + name
	}
	// Regexp captures can pin the entire stripped file or a long pending
	// statement. A one-field signature also aliases the original file:
	// normalize joins fields with spaces and Join returns a lone field as is.
	signature = normalize(signature)
	if !strings.Contains(signature, " ") {
		signature = strings.Clone(signature)
	}
	return Entity{
		Kind:        kind,
		Name:        strings.Clone(name),
		Signature:   signature,
		StartLine:   startLine,
		EndLine:     maxInt(startLine, endLine),
		BodyHash:    "",
		Fingerprint: "",
	}
}

func simpleFallbackEntity(kind, name, signature string, startLine, endLine int, block string) Entity {
	name = slugName(name)
	if name == "" {
		name = kind
	}
	return Entity{
		Kind:        kind,
		Name:        name,
		Signature:   normalize(signature),
		StartLine:   startLine,
		EndLine:     endLine,
		BodyHash:    hash(normalize(block)),
		Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
	}
}

var slugNameRe = regexp.MustCompile(`[^A-Za-z0-9_.:/-]+`)

func slugName(name string) string {
	name = strings.TrimSpace(name)
	name = strings.Trim(name, `"'`)
	name = slugNameRe.ReplaceAllString(name, "-")
	name = strings.Trim(name, "-")
	return name
}

func maxInt(a, b int) int {
	if a > b {
		return a
	}
	return b
}

func minInt(a, b int) int {
	if a < b {
		return a
	}
	return b
}

// cPlusPlusDefinitionName reads only the declared callable's AST name. Types,
// parameters and expressions mentioning another method are never candidates.
// Namespace ancestors supply qualification omitted inside namespace blocks.
func cPlusPlusDefinitionName(node *sitter.Node, src []byte) string {
	declarator := node.ChildByFieldName("declarator")
	for validNode(declarator) {
		if declarator.Type() == "function_declarator" {
			name := declarator.ChildByFieldName("declarator")
			if validNode(name) && name.Type() == "qualified_identifier" {
				text := strings.TrimSpace(name.Content(src))
				if strings.HasPrefix(text, "::") {
					return strings.TrimSpace(strings.TrimPrefix(text, "::"))
				}
				for ancestor := node.Parent(); validNode(ancestor); ancestor = ancestor.Parent() {
					if ancestor.Type() != "namespace_definition" {
						continue
					}
					if ns := ancestor.ChildByFieldName("name"); validNode(ns) {
						text = strings.TrimSpace(ns.Content(src)) + "::" + text
					}
				}
				return text
			}
		}
		next := declarator.ChildByFieldName("declarator")
		if !descendsStrictly(declarator, next) {
			return ""
		}
		declarator = next
	}
	return ""
}

// descendsStrictly reports whether next is a strictly smaller span than node,
// which is what guarantees an unbounded declarator walk terminates.
func descendsStrictly(node, next *sitter.Node) bool {
	if !validNode(next) {
		return false
	}
	return next.StartByte() >= node.StartByte() && next.EndByte() <= node.EndByte() &&
		(next.StartByte() > node.StartByte() || next.EndByte() < node.EndByte())
}

var kotlinClassDeclarationRe = regexp.MustCompile(`(?m)\b(?:data\s+)?class\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(`)
var kotlinPrimaryConstructorPropertyRe = regexp.MustCompile(`\b(?:val|var)\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^=]+)`)

// declKeywordModifiers are declaration modifiers that may precede the
// class/interface/struct/enum keyword across the class-like grammars. `fun` is
// a modifier only in Kotlin's `fun interface`; a plain function never reaches
// refineKind because its node kind is not class-like.
var declKeywordModifiers = map[string]bool{
	"public": true, "private": true, "protected": true, "internal": true,
	"abstract": true, "final": true, "open": true, "sealed": true,
	"static": true, "inner": true, "data": true, "value": true,
	"expect": true, "actual": true, "external": true, "partial": true,
	"fun": true, "export": true, "default": true,
}

func isWordByte(b byte) bool {
	return b == '_' || ('a' <= b && b <= 'z') || ('A' <= b && b <= 'Z') || ('0' <= b && b <= '9')
}

var postgresGeneratedColumnPattern = regexp.MustCompile(`(?is)\bgenerated\s+always\s+as\s*\([^;]*?\)\s+stored`)
var postgresIdentityColumnPattern = regexp.MustCompile(`(?i)\bgenerated\s+(?:always|by\s+default)\s+as\s+identity\b`)

// PostgreSQL's scanner accepts non-ASCII bytes in unquoted identifiers. For
// UTF-8 source, match the corresponding non-ASCII runes, including combining
// marks, so CONSTRAINT and its full name are masked together.
// https://github.com/postgres/postgres/blob/REL_18_STABLE/src/backend/parser/scan.l
var postgresCheckConstraintPattern = regexp.MustCompile(`(?i)\b(?:constraint\s+(?:"(?:[^"]|"")*"|[a-z_\x{80}-\x{10ffff}][a-z0-9_$\x{80}-\x{10ffff}]*)\s+)?check\s*\(`)
var postgresVectorTypePattern = regexp.MustCompile(`(?i)\bvector\s*\([^)]*\)`)
var postgresTimestamptzTypePattern = regexp.MustCompile(`(?i)\btimestamptz\b`)
var postgresBigserialTypePattern = regexp.MustCompile(`(?i)\bbigserial\b`)
var postgresTypeCastPattern = regexp.MustCompile(`(?i)::\s*[a-z_][a-z0-9_]*(?:\[\])?`)
var postgresCurrentDatePattern = regexp.MustCompile(`(?i)\bcurrent_date\b`)
var postgresOnConflictPattern = regexp.MustCompile(`(?is)\bon\s+conflict\b[^;]*`)
var postgresGrantRevokePattern = regexp.MustCompile(`(?is)\b(?:grant|revoke)\b[^;]*;`)
var postgresNotifyPattern = regexp.MustCompile(`(?is)\bnotify\b[^;]*;`)
var postgresDeletePattern = regexp.MustCompile(`(?is)\bdelete\s+from\b[^;]*;`)
var postgresDropFunctionPattern = regexp.MustCompile(`(?is)\bdrop\s+function\b[^;]*;`)
var postgresAlterTablePattern = regexp.MustCompile(`(?is)\balter\s+table\b[^;]*;`)
var postgresAlterFunctionPattern = regexp.MustCompile(`(?is)\balter\s+function\b[^;]*;`)
var postgresPsqlMetaCommandPattern = regexp.MustCompile(`(?im)^\s*(?:\.[^\n\r]*|\\[a-z]+[^\n\r]*)`)
var postgresSubstringFromPattern = regexp.MustCompile(`(?is)\bsubstring\s*\([^()]*\s+from\s+'[^']*'\)`)
var postgresIsDistinctFromPattern = regexp.MustCompile(`(?i)\bis\s+distinct\s+from\b`)
var postgresCrossJoinLateralPattern = regexp.MustCompile(`(?i)\bcross\s+join\s+lateral\b`)
var postgresWithOrdinalityPattern = regexp.MustCompile(`(?i)\s+with\s+ordinality\b`)
var postgresOnDeleteUpdatePattern = regexp.MustCompile(`(?i)\s+on\s+(?:delete|update)\s+(?:cascade|restrict|set\s+null|set\s+default|no\s+action)\b`)
var postgresVectorOperatorClassPattern = regexp.MustCompile(`(?i)\s+vector_[a-z0-9_]+_ops\b`)
var postgresIndexMethodPattern = regexp.MustCompile(`(?i)\s+using\s+[a-z0-9_]+\b`)

// The function/procedure header (between the CREATE keyword and the AS body
// clause) is matched with `[^;]*?` instead of `.*?` so a match cannot run across
// a statement boundary: with `.*?`, a file that opens with LANGUAGE C functions
// (`AS '@MODULE_PATHNAME@', ...`) and later defines a dollar-quoted function let
// the match start at the first CREATE and end at the later body, swallowing every
// definition in between (timescaledb sql/time_bucket.sql). After the closing
// dollar-quote a statement may carry trailing attribute clauses — `LANGUAGE ...`,
// `SET search_path TO ...`, volatility/strictness/parallel markers — before the
// terminating `;` (timescaledb ends most plpgsql bodies with `$BODY$ SET
// search_path TO pg_catalog, pg_temp;`).
const postgresFunctionTrailer = `(?:\s+(?:language|set|immutable|stable|volatile|strict|called|returns|leakproof|not|external|security|parallel|cost|rows|window|support|transform)\b[^;]*)?;`

var postgresCreateFunctionPattern = regexp.MustCompile(`(?is)\bcreate\s+(?:or\s+replace\s+)?(?:function|procedure)\b[^;]*?\bas\s+\$[a-z0-9_]*\$.*?\$[a-z0-9_]*\$` + postgresFunctionTrailer)
var postgresCreateExternalFunctionPattern = regexp.MustCompile(`(?is)\bcreate\s+(?:or\s+replace\s+)?(?:function|procedure)\b[^;]*?\bas\s+'[^']+'(?:\s*,\s*'[^']+')?` + postgresFunctionTrailer)
var postgresCreateDomainCastPattern = regexp.MustCompile(`(?is)\bcreate\s+(?:domain|cast)\b[^;]*;`)

// Declarative partitioning the grammar rejects. `PARTITION BY {RANGE|LIST|HASH}
// (...)` trails a normal column list, so blanking it to the statement end leaves
// a valid `CREATE TABLE t (...)`. `PARTITION OF parent FOR VALUES ...` replaces
// the column list entirely, so a bare `CREATE TABLE t` would be left with no body;
// substitute a dummy body so the statement still parses (the real table symbol is
// still extracted from the original bytes).
var postgresPartitionByPattern = regexp.MustCompile(`(?is)\s+partition\s+by\b[^;]*`)
var postgresPartitionOfPattern = regexp.MustCompile(`(?is)\s+partition\s+of\b[^;]*`)

// COPY is a psql/dump construct the grammar rejects. `COPY t (...) FROM stdin;`
// is followed by tab-delimited data terminated by a `\.` line (pg_dump output).
// The rows are data, not SQL: a lone `'`, `"`, `$$`, `--` or `/*` in a value
// must not open a literal or comment that swallows the terminator and the
// statements after it. stripSQLComments therefore blanks the rows and the
// terminator before any quote-aware pass sees them; the COPY statement itself
// (like COPY TO/FROM file) is masked as one statement.
var postgresCopyStdinHeaderPattern = regexp.MustCompile(`(?is)^copy\b.*\bfrom\s+stdin\b.*;$`)
var postgresCopyDataEndPattern = regexp.MustCompile(`(?m)^\\\.[ \t]*\r?$`)
var postgresCopyStatementPattern = regexp.MustCompile(`(?im)^[ \t]*copy\b[^;]*;`)

// postgresCopyStdinData returns the byte range of the inline rows, through the
// `\.` terminator, of a `COPY ... FROM stdin;` statement whose COPY keyword is
// content[i]. The keyword must be the first token on its line, and the caller
// must be at statement level (outside literals and comments). An unterminated
// block is not recognized, so its rows keep their syntax diagnostics.
func postgresCopyStdinData(content string, i int) (start, end int, ok bool) {
	for j := i - 1; j >= 0 && content[j] != '\n'; j-- {
		if content[j] != ' ' && content[j] != '\t' {
			return 0, 0, false
		}
	}
	if len(content)-i < len("copy") || !strings.EqualFold(content[i:i+len("copy")], "copy") {
		return 0, 0, false
	}
	// A quoted option such as DELIMITER ';' does not end the statement.
	start = sqlStatementEnd(content, i)
	if !postgresCopyStdinHeaderPattern.MatchString(content[i:start]) {
		return 0, 0, false
	}
	terminator := postgresCopyDataEndPattern.FindStringIndex(content[start:])
	if terminator == nil {
		return 0, 0, false
	}
	return start, start + terminator[1], true
}

// Extension-template placeholders like @extschema@ / @extschema:cube@ in .sql.in
// files are not valid SQL scalars; replace each with a same-width identifier so
// the surrounding statement parses (e.g. `AS @extschema:cube@.cube`).
var postgresExtschemaPlaceholderPattern = regexp.MustCompile(`@[A-Za-z_][A-Za-z0-9_:]*@`)

const postgresDoLanguageName = `(?:[a-z_][a-z0-9_$]*|'[^']+'|"[^"]+")`

var postgresDoPrefixPattern = regexp.MustCompile(`(?i)\bdo\s+(?:language\s+(` + postgresDoLanguageName + `)\s+)?`)
var postgresDoSuffixPattern = regexp.MustCompile(`(?i)^\s*(?:language\s+(` + postgresDoLanguageName + `)\s*)?;`)
var postgresDoDDLPattern = regexp.MustCompile(`(?i)\bcreate\s+(?:or\s+replace\s+)?(?:(?:unlogged|temporary|temp|unique)\s+)?(?:table|index|view|materialized\s+view|type|schema|function|procedure|trigger|policy)\b`)
var postgresDropTriggerPattern = regexp.MustCompile(`(?is)\bdrop\s+trigger\b[^;]*;`)
var postgresDropPolicyPattern = regexp.MustCompile(`(?is)\bdrop\s+policy\b[^;]*;`)

// Multi-name DROP statements (`DROP TABLE IF EXISTS a, b, c;`) are rejected at
// the comma; single-name drops parse fine, so only comma lists are masked. This
// covers every PostgreSQL object kind whose DROP syntax is a simple comma-list
// of names; routine-like forms are handled by their dedicated statement masks.
var postgresDropListPattern = regexp.MustCompile(`(?is)\bdrop\s+(?:collation|domain|extension|foreign\s+table|index|materialized\s+view|schema|sequence|statistics|table|type|view)\b[^;,]*,[^;]*;`)
var postgresRowLevelSecurityPattern = regexp.MustCompile(`(?is)\balter\s+table\b[^;]*\brow\s+level\s+security\s*;`)
var postgresFunctionSetPattern = regexp.MustCompile(`(?im)^\s*set\s+search_path\s*(?:=|\bto\b)\s*[^;\n]+;?`)
var postgresAlterDefaultPrivilegesPattern = regexp.MustCompile(`(?is)\balter\s+default\s+privileges\b[^;]*;`)

// `key` is a reserved word in the grammar, so a column literally named `key`
// derails the whole CREATE TABLE. Rewrite the line-anchored column-definition
// form to a same-width ordinary identifier; symbol names are sliced from the
// original bytes, so the entity still surfaces as `key`.
var postgresKeyColumnPattern = regexp.MustCompile(`(?im)^(\s*)(key)\s+[a-z]`)
var postgresLoadPattern = regexp.MustCompile(`(?im)^\s*load\s+'[^']+'\s*;?`)
var postgresInlinePsqlMetaCommandPattern = regexp.MustCompile(`(?im)\\(?:gset|gexec|gdesc|watch|if|elif|else|endif|quit|q)\b[^\n\r]*`)
var postgresExtensionDDLPattern = regexp.MustCompile(`(?is)\bcreate\s+(?:access\s+method|operator(?:\s+class|\s+family)?|type|aggregate|text\s+search\s+(?:configuration|dictionary|parser|template)|collation|statistics|transform)\b[^;]*;`)
var postgresAlterExtensionPattern = regexp.MustCompile(`(?is)\balter\s+extension\b[^;]*;`)

// PostgreSQL-specific statements the SQL grammar does not parse: the EXPLAIN
// options parenthetical (`EXPLAIN (COSTS OFF, ...) <stmt>` — mask only the
// option list so the inner statement still parses), ALTER OPERATOR FAMILY/CLASS,
// and COMMENT ON for non-table objects (access method, operator, type, ...).
var postgresExplainOptionsPattern = regexp.MustCompile(`(?i)\bexplain\s*\([^)]*\)`)
var postgresAlterOperatorPattern = regexp.MustCompile(`(?is)\balter\s+operator\s+(?:family|class)\b[^;]*;`)
var postgresAlterOperatorGenericPattern = regexp.MustCompile(`(?is)\balter\s+operator\s+[^\s(]+\s*\([^)]*\)[^;]*;`)
var postgresForeignAndTriggerDDLPattern = regexp.MustCompile(`(?is)\b(?:create|alter|drop)\s+(?:foreign\s+data\s+wrapper|server|user\s+mapping|event\s+trigger|publication|subscription)\b[^;]*;`)
var postgresAlterTextSearchPattern = regexp.MustCompile(`(?is)\balter\s+text\s+search\s+(?:configuration|dictionary|parser|template)\b[^;]*;`)
var postgresCommentOnObjectPattern = regexp.MustCompile(`(?is)\bcomment\s+on\s+(?:(?:access\s+method|operator(?:\s+(?:family|class))?|aggregate|type|domain|collation|text\s+search\s+\w+|transform|extension|cast|function|procedure|language|server|publication|subscription)\b[^;]*|(?:constraint|conversion|policy|rule|statistics|event\s+trigger|foreign\s+(?:data\s+wrapper|table)|large\s+object|procedural\s+language|routine)\s+[^;\s][^;]*?\s+is\s+(?:null|(?:e|u&)?'\s*'|\$[a-z_0-9]*\$\s*\$[a-z_0-9]*\$)\s*);`)

func maskPostgresUnsupportedSyntax(ctx context.Context, content string) string {
	masked, _ := preparePostgresSource(ctx, content)
	return masked
}
func preparePostgresSource(ctx context.Context, content string) (string, int) {
	// Use the SQL-aware comment stripper instead of raw comment regexes so `--`
	// and `/* ... */` inside string or dollar-quoted literals remain ordinary
	// literal content in the parse source.
	masked := []byte(stripSQLComments(content))
	maskPostgresDoBlocks(ctx, masked)
	// Blank comments first and run every later pattern against the comment-free
	// view: DDL-looking prose inside comments ("unique within a repo", "no
	// partition of relation ...") otherwise matches the statement patterns and
	// their replacements stomp bytes of real statements (apostrophes in comment
	// prose also corrupt the constraint scanner's quote tracking).
	search := string(masked)
	for _, loc := range postgresVectorTypePattern.FindAllStringIndex(search, -1) {
		replaceBytesPreservingWidth(masked, loc[0], loc[1], "text")
	}
	for _, loc := range postgresTimestamptzTypePattern.FindAllStringIndex(search, -1) {
		replaceBytesPreservingWidth(masked, loc[0], loc[1], "timestamp")
	}
	for _, loc := range postgresBigserialTypePattern.FindAllStringIndex(search, -1) {
		replaceBytesPreservingWidth(masked, loc[0], loc[1], "bigint")
	}
	for _, loc := range postgresTypeCastPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresCurrentDatePattern.FindAllStringIndex(search, -1) {
		replaceBytesPreservingWidth(masked, loc[0], loc[1], "now()")
	}
	for _, loc := range postgresSubstringFromPattern.FindAllStringIndex(search, -1) {
		replaceBytesPreservingWidth(masked, loc[0], loc[1], "null")
	}
	for _, loc := range postgresIsDistinctFromPattern.FindAllStringIndex(search, -1) {
		replaceBytesPreservingWidth(masked, loc[0], loc[1], "<>")
	}
	for _, loc := range postgresCrossJoinLateralPattern.FindAllStringIndex(search, -1) {
		replaceBytesPreservingWidth(masked, loc[0], loc[1], "cross join")
	}
	for _, loc := range postgresPsqlMetaCommandPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresInlinePsqlMetaCommandPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresGeneratedColumnPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	// Match clauses against a literal-safe view, keeping all byte offsets. In
	// particular, CHECK text in defaults and parentheses in quoted values must
	// not change the boundary of a real constraint.
	clauseSearch := maskSQLLiteralContentsForSearch(search)
	badIndexHint := maskCockroachSyntax(masked, clauseSearch)
	maskPostgresIdentityColumns(masked, clauseSearch)
	maskPostgresCheckConstraints(masked, clauseSearch)
	for _, loc := range postgresCreateFunctionPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresCreateExternalFunctionPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	// Re-snapshot after the function/DO-body masks and hide the contents of all
	// remaining SQL literals. Dollar-quoted bodies often contain DDL-looking text
	// (`EXECUTE format('... PARTITION OF ...')`), while ordinary strings can hold
	// SQL templates (`'DROP TABLE a, b'`). Later statement patterns must not start
	// inside either kind of literal and overwrite the surrounding real statement.
	search = maskSQLLiteralContentsForSearch(string(masked))
	for _, loc := range postgresExtensionDDLPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresAlterExtensionPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresExplainOptionsPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresAlterOperatorPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresAlterOperatorGenericPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresForeignAndTriggerDDLPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresAlterTextSearchPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresExtschemaPlaceholderPattern.FindAllStringIndex(search, -1) {
		// A placeholder starts a token. Replacing the middle of t@idx@other
		// would silently turn a malformed index reference into a valid name.
		if !postgresClauseKeywordStart(search, loc[0]) || (loc[0] > 0 && search[loc[0]-1] == '"') {
			continue
		}
		replaceBytesPreservingWidth(masked, loc[0], loc[1], strings.Repeat("a", loc[1]-loc[0]))
	}
	for _, loc := range postgresCreateDomainCastPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresCommentOnObjectPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresLoadPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresDropTriggerPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresDropPolicyPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresDropListPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresRowLevelSecurityPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresDropFunctionPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresAlterTablePattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresAlterFunctionPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresAlterDefaultPrivilegesPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, m := range postgresKeyColumnPattern.FindAllStringSubmatchIndex(search, -1) {
		replaceBytesPreservingWidth(masked, m[4], m[5], "kex")
	}
	for _, loc := range postgresGrantRevokePattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresNotifyPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresDeletePattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresFunctionSetPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresWithOrdinalityPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresOnDeleteUpdatePattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresPartitionOfPattern.FindAllStringIndex(search, -1) {
		replaceRangePreservingNewlines(masked, loc[0], loc[1], " (partition_dummy int)")
	}
	for _, loc := range postgresPartitionByPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresCopyStatementPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	maskPostgresTableConstraints(masked, search)
	for _, loc := range postgresIndexMethodPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresOnConflictPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	for _, loc := range postgresVectorOperatorClassPattern.FindAllStringIndex(search, -1) {
		maskBytesPreservingNewlines(masked, loc[0], loc[1])
	}
	lower := asciiLowerString(search)
	offset := 0
	for {
		rel := strings.Index(lower[offset:], "create policy")
		if rel < 0 {
			break
		}
		start := offset + rel
		end := sqlStatementEnd(search, start)
		maskBytesPreservingNewlines(masked, start, end)
		offset = end
	}
	return string(masked), badIndexHint
}

// maskPostgresDoBlocks projects static DDL out of dollar-quoted anonymous
// blocks before the normal SQL compatibility passes. Procedural control flow
// is not modelled, but its declarations must not disappear with the wrapper.
// Match exact dollar tags and a complete LANGUAGE/semicolon suffix; malformed
// wrappers remain in the parse source and retain their syntax diagnostics.
//
// Projection must never cost a file its parse. A body is procedural text, so
// its DDL can use forms the grammar rejects (`ON COMMIT DROP AS`, a default
// reading a loop record) or be cut at a procedural boundary. When the
// projected statements of one block do not parse on their own, that block is
// masked whole, exactly as before projection existed: its declarations are
// not indexed and no diagnostic is raised, while other blocks in the file
// keep theirs.
func maskPostgresDoBlocks(ctx context.Context, masked []byte) {
	content := string(masked)
	search := maskSQLLiteralContentsForSearch(content)
	for _, loc := range postgresDoPrefixPattern.FindAllStringSubmatchIndex(search, -1) {
		if !postgresClauseKeywordStart(search, loc[0]) {
			continue
		}
		tag, ok := dollarQuoteTag(content, loc[1])
		if !ok {
			continue
		}
		bodyStart := loc[1] + len(tag)
		closeRel := strings.Index(content[bodyStart:], tag)
		if closeRel < 0 {
			continue
		}
		bodyEnd := bodyStart + closeRel
		tail := bodyEnd + len(tag)
		suffix := postgresDoSuffixPattern.FindStringSubmatchIndex(search[tail:])
		if suffix == nil || (loc[2] >= 0 && suffix[2] >= 0) {
			continue
		}
		// The search view blanks a quoted language name; read it from content.
		language := "plpgsql"
		if loc[2] >= 0 {
			language = content[loc[2]:loc[3]]
		} else if suffix[2] >= 0 {
			language = content[tail+suffix[2] : tail+suffix[3]]
		}
		maskBytesPreservingNewlines(masked, loc[0], tail+suffix[1])
		// Only PL/pgSQL embeds SQL statements. A Python or Perl body is not SQL:
		// its comments and strings would project declarations that never run.
		if !strings.EqualFold(strings.Trim(language, `'"`), "plpgsql") {
			continue
		}
		body := stripSQLComments(content[bodyStart:bodyEnd])
		bodySearch := maskSQLLiteralContentsForSearch(body)
		end := 0
		for _, ddl := range postgresDoDDLPattern.FindAllStringIndex(bodySearch, -1) {
			if ddl[0] < end || !postgresClauseKeywordStart(bodySearch, ddl[0]) {
				continue
			}
			end = sqlStatementEnd(bodySearch, ddl[0])
			copy(masked[bodyStart+ddl[0]:bodyStart+end], body[ddl[0]:end])
		}
		if end > 0 && !postgresProjectionParses(ctx, string(masked[bodyStart:bodyEnd])) {
			maskBytesPreservingNewlines(masked, bodyStart, bodyEnd)
		}
	}
}

// postgresProjectionParses reports whether the DDL projected out of one DO
// body survives the same masking and grammar as the file it came from. The
// projection holds no DO wrapper, so the nested mask does not recurse, and the
// cost is one parse of that body's statements rather than of the whole file.
func postgresProjectionParses(ctx context.Context, projected string) bool {
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(sqlgrammar.GetLanguage())
	ctx, cancel := context.WithTimeout(ctx, treeSitterParseTimeout)
	defer cancel()
	src := []byte(maskPostgresUnsupportedSyntax(ctx, projected))
	tree, err := parser.ParseCtx(ctx, nil, src)
	if err == nil && tree != nil {
		tree, err = reparseSQLQualifyAliases(ctx, parser, tree, src)
	}
	if tree == nil {
		return false
	}
	defer tree.Close()
	return err == nil && ctx.Err() == nil && !tree.RootNode().HasError()
}

// maskSQLLiteralContentsForSearch blanks the contents (but not delimiters) of
// single-quoted and dollar-quoted PostgreSQL literals and quoted identifiers.
// Length and newlines are preserved so regex match offsets remain valid against
// the parse source. The
// delimiters stay visible because a few statement masks intentionally recognize
// quoted arguments, such as LOAD 'library'.
func maskSQLLiteralContentsForSearch(content string) string {
	masked := []byte(content)
	for i := 0; i < len(content); {
		switch content[i] {
		case '\'', '"':
			quote := content[i]
			backslashEscapes := quote == '\'' && postgresEscapeStringPrefix(content, i)
			i++ // preserve the opening quote
			for i < len(content) {
				if backslashEscapes && content[i] == '\\' && i+1 < len(content) {
					masked[i] = ' '
					if content[i+1] != '\n' && content[i+1] != '\r' {
						masked[i+1] = ' '
					}
					i += 2
					continue
				}
				if content[i] == quote {
					if i+1 < len(content) && content[i+1] == quote {
						masked[i] = ' '
						masked[i+1] = ' '
						i += 2
						continue
					}
					i++ // preserve the closing quote
					break
				}
				if content[i] != '\n' && content[i] != '\r' {
					masked[i] = ' '
				}
				i++
			}
		case '$':
			tag, ok := dollarQuoteTag(content, i)
			if !ok {
				i++
				continue
			}
			bodyStart := i + len(tag)
			closeRel := strings.Index(content[bodyStart:], tag)
			if closeRel < 0 {
				i = bodyStart
				continue
			}
			bodyEnd := bodyStart + closeRel
			maskBytesPreservingNewlines(masked, bodyStart, bodyEnd)
			i = bodyEnd + len(tag)
		default:
			i++
		}
	}
	return string(masked)
}

func postgresEscapeStringPrefix(content string, quote int) bool {
	if quote < 1 || (content[quote-1] != 'E' && content[quote-1] != 'e') {
		return false
	}
	prefix := quote - 1
	if prefix == 0 {
		return true
	}
	previous := content[prefix-1]
	return !isWordByte(previous) && previous != '$'
}

func replaceBytesPreservingWidth(src []byte, start, end int, replacement string) {
	if start < 0 {
		start = 0
	}
	if end > len(src) {
		end = len(src)
	}
	for i := start; i < end; i++ {
		src[i] = ' '
	}
	copy(src[start:end], replacement)
}

func replaceRangePreservingNewlines(src []byte, start, end int, replacement string) {
	if start < 0 {
		start = 0
	}
	if end > len(src) {
		end = len(src)
	}
	for i := start; i < end; i++ {
		switch src[i] {
		case '\n', '\r':
		default:
			src[i] = ' '
		}
	}
	copy(src[start:min(end, start+len(replacement))], replacement)
}

func maskBytesPreservingNewlines(src []byte, start, end int) {
	if start < 0 {
		start = 0
	}
	if end > len(src) {
		end = len(src)
	}
	for i := start; i < end; i++ {
		switch src[i] {
		case '\n', '\r':
		default:
			src[i] = ' '
		}
	}
}

// The search view has comments and literal/identifier contents blanked, so
// parentheses here are structural. Never recover across a statement boundary
// or an unclosed clause: those must still produce parse diagnostics.
func postgresClauseParenEnd(search string, open int) int {
	depth := 0
	for i := open; i < len(search); i++ {
		switch search[i] {
		case '(':
			depth++
		case ')':
			depth--
			if depth == 0 {
				return i + 1
			}
		case ';':
			return -1
		}
	}
	return -1
}

func postgresClauseKeywordStart(search string, start int) bool {
	return start == 0 || (!isWordByte(search[start-1]) && search[start-1] != '$' && search[start-1] < 0x80)
}

func maskPostgresIdentityColumns(masked []byte, search string) {
	for _, loc := range postgresIdentityColumnPattern.FindAllStringIndex(search, -1) {
		if !postgresClauseKeywordStart(search, loc[0]) ||
			(loc[1] < len(search) && (search[loc[1]] == '$' || search[loc[1]] >= 0x80)) {
			continue
		}
		end := loc[1]
		next := end
		for next < len(search) && strings.ContainsRune(" \t\r\n", rune(search[next])) {
			next++
		}
		if next < len(search) && search[next] == '(' {
			end = postgresClauseParenEnd(search, next)
			if end < 0 {
				continue
			}
		}
		maskBytesPreservingNewlines(masked, loc[0], end)
	}
}

func maskPostgresCheckConstraints(masked []byte, search string) {
	end := 0
	for _, loc := range postgresCheckConstraintPattern.FindAllStringIndex(search, -1) {
		start := loc[0]
		if start < end || !postgresClauseKeywordStart(search, start) {
			continue
		}
		close := postgresClauseParenEnd(search, loc[1]-1)
		if close < 0 {
			continue
		}
		end = close
		// Include CONSTRAINT name in the same mask. Leaving it behind makes
		// the later table-constraint pass swallow separators or following DDL.
		if before := previousNonSpace(search, start); before >= 0 && (search[before] == ',' || search[before] == '(') {
			// Five bytes fit even CHECK(x), and cannot overwrite a newline in
			// the leading CHECK / CONSTRAINT keyword.
			replaceRangePreservingNewlines(masked, start, end, "_ int")
		} else {
			maskBytesPreservingNewlines(masked, start, end)
		}
	}
}

// asciiLowerString lowercases only ASCII A-Z, byte for byte, leaving every other
// byte (including multi-byte UTF-8 sequences) untouched. Unlike strings.ToLower,
// the result has exactly the same byte length as the input, so byte offsets from
// a keyword search on the lowered copy stay valid when applied back to the
// original content. SQL keywords are ASCII, so this finds the same matches —
// strings.ToLower can grow the byte length (e.g. 'İ' -> "i̇"), which made these
// offsets run past the end of content and panic on large SQL files.
func asciiLowerString(s string) string {
	var b []byte
	for i := 0; i < len(s); i++ {
		if c := s[i]; c >= 'A' && c <= 'Z' {
			if b == nil {
				b = []byte(s)
			}
			b[i] = c + ('a' - 'A')
		}
	}
	if b == nil {
		return s
	}
	return string(b)
}

func maskPostgresTableConstraints(masked []byte, content string) {
	lower := asciiLowerString(content)
	for _, keyword := range []string{"primary key", "foreign key", "unique", "constraint"} {
		offset := 0
		for {
			rel := strings.Index(lower[offset:], keyword)
			if rel < 0 {
				break
			}
			start := offset + rel
			after := start + len(keyword)
			// Constraint keywords are whole SQL tokens, not prefixes of names
			// such as unique_key, unique_states or constraint_name.
			if !postgresClauseKeywordStart(content, start) ||
				(after < len(content) && (isWordByte(content[after]) || content[after] == '$' || content[after] >= 0x80)) {
				offset = after
				continue
			}
			before := previousNonSpace(content, start)
			if before >= 0 && content[before] != ',' && content[before] != '(' {
				offset = start + len(keyword)
				continue
			}
			end := tableConstraintEnd(content, start)
			replaceRangePreservingNewlines(masked, start, end, "constraint_dummy text")
			offset = end
		}
	}
}

func previousNonSpace(content string, index int) int {
	for i := index - 1; i >= 0; i-- {
		switch content[i] {
		case ' ', '\t', '\n', '\r':
			continue
		default:
			return i
		}
	}
	return -1
}

func tableConstraintEnd(content string, start int) int {
	depth := 0
	inString := false
	seenParen := false
	for i := start; i < len(content); i++ {
		switch content[i] {
		case '\'':
			if inString && i+1 < len(content) && content[i+1] == '\'' {
				i++
				continue
			}
			inString = !inString
		case '(':
			if !inString {
				depth++
				seenParen = true
			}
		case ')':
			if !inString {
				if depth == 0 && seenParen {
					return i
				}
				depth--
				if seenParen && depth == 0 {
					return i + 1
				}
			}
		case ',':
			if !inString && !seenParen {
				return i + 1
			}
		case '\n', '\r':
			if !inString && !seenParen {
				return i
			}
		}
	}
	return len(content)
}

func isSQLIdentifierByte(ch byte) bool {
	return (ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9') || ch == '_'
}

var (
	graphqlResolverRootPattern       = regexp.MustCompile(`(?m)\b([A-Z][A-Za-z0-9_]*)\s*:\s*\{`)
	graphqlResolverExportRootPattern = regexp.MustCompile(`(?m)\b(?:export\s+)?(?:const|let|var)\s+([A-Z][A-Za-z0-9_]*)\s*=\s*\{`)
	graphqlResolverContextPattern    = regexp.MustCompile(`(?i)\b(graphql|resolvers?)\b`)
	graphqlResolverFieldPattern      = regexp.MustCompile(`^[A-Za-z_$][A-Za-z0-9_$]*$`)
	graphqlResolverReferencePattern  = regexp.MustCompile(`^([A-Za-z_$][A-Za-z0-9_$]*)(?:\s*\.\s*[A-Za-z_$][A-Za-z0-9_$]*)*(?:\s*\([^{};]*\))?\s*(?:,|$)`)
	graphqlResolverObjectPattern     = regexp.MustCompile(`(?m)\b(?:subscribe|resolve)\s*:`)
	graphqlSchemaDefinitionPattern   = regexp.MustCompile(`(?m)\bschema\b[^{]*\{`)
	graphqlSchemaOperationPattern    = regexp.MustCompile(`(?m)\b(query|mutation|subscription)\s*:\s*([_A-Za-z][_0-9A-Za-z]*)\b`)
	graphqlSchemaTypePattern         = regexp.MustCompile(`(?m)\b(?:extend\s+)?type\s+([_A-Za-z][_0-9A-Za-z]*)\b[^{]*\{`)
	graphqlSchemaFieldNamePattern    = regexp.MustCompile(`^[_A-Za-z][_0-9A-Za-z]*$`)
)

func graphqlSchemaEntities(content string) []Entity {
	var entities []Entity
	seen := map[string]bool{}
	operationRoots := graphqlSchemaOperationRoots(content)
	for _, loc := range graphqlSchemaTypePattern.FindAllStringSubmatchIndex(content, -1) {
		typeName := content[loc[2]:loc[3]]
		open := strings.LastIndex(content[loc[0]:loc[1]], "{")
		if open < 0 {
			continue
		}
		open += loc[0]
		close := matchingBraceOffset(content, open)
		if close < 0 {
			continue
		}
		body := content[open+1 : close]
		for _, field := range graphqlSchemaFields(body) {
			rootName := operationRoots[typeName]
			if rootName == "" {
				rootName = typeName
			}
			name := typeName + "." + field.Name
			if seen[name] {
				continue
			}
			seen[name] = true
			start := open + 1 + field.Start
			end := open + 1 + field.End
			block := content[start:end]
			signature := "GraphQL schema " + strings.ToLower(rootName) + " " + field.Name
			entities = append(entities, Entity{
				Kind:        "graphql_schema_field",
				Name:        name,
				Signature:   signature,
				StartLine:   countLinesBefore(content, start) + 1,
				EndLine:     countLinesBefore(content, end) + 1,
				BodyHash:    hash(normalize(block)),
				Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
			})
		}
	}
	return entities
}

func graphqlSchemaOperationRoots(content string) map[string]string {
	roots := map[string]string{}
	for _, loc := range graphqlSchemaDefinitionPattern.FindAllStringSubmatchIndex(content, -1) {
		open := strings.LastIndex(content[loc[0]:loc[1]], "{")
		if open < 0 {
			continue
		}
		open += loc[0]
		close := matchingBraceOffset(content, open)
		if close < 0 {
			continue
		}
		body := content[open+1 : close]
		for _, match := range graphqlSchemaOperationPattern.FindAllStringSubmatch(body, -1) {
			if len(match) < 3 {
				continue
			}
			roots[match[2]] = strings.ToLower(match[1])
		}
	}
	return roots
}

func graphqlSchemaFields(body string) []graphqlResolverField {
	var fields []graphqlResolverField
	for i := 0; i < len(body); i++ {
		i = skipGraphQLIgnored(body, i)
		if i >= len(body) {
			break
		}
		if !isGraphQLNameStart(body[i]) {
			continue
		}
		nameStart := i
		i++
		for i < len(body) && isGraphQLNamePart(body[i]) {
			i++
		}
		name := body[nameStart:i]
		if !graphqlSchemaFieldNamePattern.MatchString(name) {
			continue
		}
		cursor := skipGraphQLIgnored(body, i)
		if cursor < len(body) && body[cursor] == '(' {
			close := matchingDelimiterOffset(body, cursor, '(', ')')
			if close < 0 {
				continue
			}
			cursor = skipGraphQLIgnored(body, close+1)
		}
		if cursor >= len(body) || body[cursor] != ':' {
			i = maxInt(i, cursor)
			continue
		}
		end := graphqlSchemaFieldEnd(body, cursor+1)
		fields = append(fields, graphqlResolverField{Name: name, Start: nameStart, End: end})
		i = maxInt(i, end-1)
	}
	return fields
}

func skipGraphQLIgnored(value string, index int) int {
	for index < len(value) {
		switch {
		case value[index] == ' ' || value[index] == '\t' || value[index] == '\n' || value[index] == '\r' || value[index] == ',':
			index++
		case value[index] == '#':
			for index < len(value) && value[index] != '\n' && value[index] != '\r' {
				index++
			}
		case strings.HasPrefix(value[index:], `"""`):
			index += 3
			if end := strings.Index(value[index:], `"""`); end >= 0 {
				index += end + 3
			} else {
				return len(value)
			}
		case value[index] == '"':
			index++
			for index < len(value) {
				if value[index] == '\\' {
					index += 2
					continue
				}
				if value[index] == '"' {
					index++
					break
				}
				index++
			}
		default:
			return index
		}
	}
	return index
}

func graphqlSchemaFieldEnd(body string, start int) int {
	seenType := false
	depth := 0
	for i := start; i < len(body); i++ {
		switch body[i] {
		case '[':
			depth++
			seenType = true
		case ']':
			if depth > 0 {
				depth--
			}
			seenType = true
		case '#':
			if seenType && depth == 0 {
				return i
			}
			for i < len(body) && body[i] != '\n' && body[i] != '\r' {
				i++
			}
		case '\n', '\r':
			if seenType && depth == 0 {
				return i
			}
		case ' ', '\t':
		default:
			seenType = true
		}
	}
	return len(body)
}

func isGraphQLNameStart(ch byte) bool {
	return (ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z') || ch == '_'
}

func isGraphQLNamePart(ch byte) bool {
	return isGraphQLNameStart(ch) || (ch >= '0' && ch <= '9')
}

type graphqlResolverField struct {
	Name  string
	Start int
	End   int
}

func matchingBraceOffset(content string, open int) int {
	if open < 0 || open >= len(content) || content[open] != '{' {
		return -1
	}
	depth := 0
	inString := byte(0)
	escaped := false
	for i := open; i < len(content); i++ {
		ch := content[i]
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
		case '\'', '"', '`':
			inString = ch
		case '{':
			depth++
		case '}':
			depth--
			if depth == 0 {
				return i
			}
		}
	}
	return -1
}

func matchingDelimiterOffset(content string, open int, openCh, closeCh byte) int {
	if open < 0 || open >= len(content) || content[open] != openCh {
		return -1
	}
	depth := 0
	inString := byte(0)
	escaped := false
	for i := open; i < len(content); i++ {
		ch := content[i]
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
		case '\'', '"', '`':
			inString = ch
		case openCh:
			depth++
		case closeCh:
			depth--
			if depth == 0 {
				return i
			}
		}
	}
	return -1
}

func skipSpace(value string, index int) int {
	for index < len(value) && (value[index] == ' ' || value[index] == '\t' || value[index] == '\n' || value[index] == '\r') {
		index++
	}
	return index
}

func isJSIdentifierStart(ch byte) bool {
	return (ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z') || ch == '_' || ch == '$'
}

func isJSIdentifierPart(ch byte) bool {
	return isJSIdentifierStart(ch) || (ch >= '0' && ch <= '9')
}

func countLinesBefore(content string, end int) int {
	if end > len(content) {
		end = len(content)
	}
	return strings.Count(content[:end], "\n")
}

// sqlStatementEnd returns the offset just past the ';' that terminates the SQL
// statement starting at start, ignoring ';' that appear inside single-quoted
// strings (” is an embedded quote) or dollar-quoted strings ($$...$$ /
// $tag$...$tag$, used by function bodies). It returns len(content) when no
// terminating ';' is found. This prevents a semicolon inside a literal (e.g. a
// CREATE POLICY USING clause) from truncating the statement and silently
// dropping every entity that follows it.
func sqlStatementEnd(content string, start int) int {
	n := len(content)
	for i := start; i < n; {
		switch content[i] {
		case '\'':
			i++
			for i < n {
				if content[i] == '\'' {
					if i+1 < n && content[i+1] == '\'' {
						i += 2
						continue
					}
					i++
					break
				}
				i++
			}
		case '$':
			if tag, ok := dollarQuoteTag(content, i); ok {
				rest := content[i+len(tag):]
				closeRel := strings.Index(rest, tag)
				if closeRel < 0 {
					return n
				}
				i = i + len(tag) + closeRel + len(tag)
			} else {
				i++
			}
		case ';':
			return i + 1
		default:
			i++
		}
	}
	return n
}

// dollarQuoteTag reports whether content[i] begins a PostgreSQL dollar-quote and
// returns the full opening tag (e.g. "$$" or "$body$"). A tag is '$', an optional
// identifier (letters/underscore, then alnum/underscore), then '$'.
func dollarQuoteTag(content string, i int) (string, bool) {
	if i >= len(content) || content[i] != '$' {
		return "", false
	}
	for j := i + 1; j < len(content); j++ {
		c := content[j]
		if c == '$' {
			return content[i : j+1], true
		}
		isFirst := j == i+1
		switch {
		case c == '_' || (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z'):
		case !isFirst && c >= '0' && c <= '9':
		default:
			return "", false
		}
	}
	return "", false
}

// stripSQLComments blanks -- line comments and /* */ block comments with spaces
// (preserving length and newlines so reported line numbers stay correct), while
// leaving comment markers that appear inside single-quoted or dollar-quoted
// literals untouched. It is used to feed the regex entity extractors source that
// cannot match commented-out DDL. Inline `COPY ... FROM stdin;` rows are blanked
// the same way: they are data whose quote and comment characters are not SQL.
func stripSQLComments(content string) string {
	b := []byte(content)
	n := len(b)
	for i := 0; i < n; {
		switch b[i] {
		case '\'', '"':
			quote := b[i]
			backslashEscapes := quote == '\'' && postgresEscapeStringPrefix(content, i)
			i++
			for i < n {
				if backslashEscapes && b[i] == '\\' && i+1 < n {
					i += 2
					continue
				}
				if b[i] == quote {
					if i+1 < n && b[i+1] == quote {
						i += 2
						continue
					}
					i++
					break
				}
				i++
			}
		case '$':
			if tag, ok := dollarQuoteTag(content, i); ok {
				closeRel := strings.Index(content[i+len(tag):], tag)
				if closeRel < 0 {
					return string(b)
				}
				i = i + len(tag) + closeRel + len(tag)
			} else {
				i++
			}
		case 'c', 'C':
			if start, end, ok := postgresCopyStdinData(content, i); ok {
				maskBytesPreservingNewlines(b, start, end)
				i = end
			} else {
				i++
			}
		case '-':
			if i+1 < n && b[i+1] == '-' {
				for i < n && b[i] != '\n' {
					b[i] = ' '
					i++
				}
			} else {
				i++
			}
		case '/':
			if i+1 < n && b[i+1] == '*' {
				b[i] = ' '
				b[i+1] = ' '
				i += 2
				for i < n {
					if b[i] == '*' && i+1 < n && b[i+1] == '/' {
						b[i] = ' '
						b[i+1] = ' '
						i += 2
						break
					}
					if b[i] != '\n' && b[i] != '\r' {
						b[i] = ' '
					}
					i++
				}
			} else {
				i++
			}
		default:
			i++
		}
	}
	return string(b)
}

// sqlCreateFunctionHeadPattern anchors on the whole CREATE FUNCTION/PROCEDURE
// header. Matching the keyword as part of the header (rather than searching for
// the substring "function") supports CREATE PROCEDURE and avoids keying off
// "function" embedded in a schema name (e.g. `CREATE PROCEDURE
// _timescaledb_functions.rebuild_columnstore(...)` used to yield the garbage
// name "s.rebuild_columnstore").
var sqlCreateFunctionHeadPattern = regexp.MustCompile(`(?is)\bcreate\s+(?:or\s+replace\s+)?(?:function|procedure)\s+(?:if\s+not\s+exists\s+)?`)

func isNameNode(nodeType string) bool {
	switch nodeType {
	case "alias", "bare_key", "class_name", "constant", "field_identifier", "field_name", "identifier", "id_name", "message_name", "module_name", "name", "package_identifier", "property_identifier", "rpc_name", "service_name", "simple_identifier", "template_literal", "type_constructor", "type_identifier", "value_name", "word":
		return true
	default:
		return false
	}
}

// signatureBodyBoundary returns the node whose start byte marks the end of a
// symbol's signature (i.e. where the body begins), or nil if none applies.
func signatureBodyBoundary(node *sitter.Node) *sitter.Node {
	if body := node.ChildByFieldName("body"); validNode(body) {
		return body
	}
	// A JS/TS variable or class field bound to a function value
	// (`const f = (a, b) => {…}`, `create = function () {…}`) keeps the body
	// inside the value node, so the declarator/field itself exposes no `body`
	// field. Descend into the function-like value and cut at *its* body,
	// otherwise the entire function body leaks into the signature and any body
	// edit reads as a signature change.
	if value := node.ChildByFieldName("value"); functionLikeValue(value) {
		if body := value.ChildByFieldName("body"); validNode(body) {
			return body
		}
		if body := firstBodyLikeChild(value); validNode(body) {
			return body
		}
	}
	if body := firstBodyLikeChild(node); validNode(body) {
		return body
	}
	return nil
}

func firstBodyLikeChild(node *sitter.Node) *sitter.Node {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if !validNode(child) {
			continue
		}
		switch child.Type() {
		case "block", "statement_block", "class_body", "declaration_list", "enum_body", "field_declaration_list", "interface_body", "compound_statement", "closure", "do_block", "function_body", "message_body", "service_body", "template_body":
			return child
		}
	}
	return nil
}

func functionLikeValue(node *sitter.Node) bool {
	if !validNode(node) {
		return false
	}
	switch node.Type() {
	case "arrow_function", "function", "function_definition", "function_expression", "generator_function", "lambda":
		return true
	default:
		return false
	}
}

// Leading indentation is matched with `[ \t]*`, NOT `\s*`: `\s` matches `\n`, so a
// `(?m)^\s*` anchor can start the match at the END of an earlier blank line and every
// line number derived from the match offset then lands one line too high. That is how
// `export const f = () => {}` preceded by a blank line reported its declaration on the
// blank line above it.
var jsExportedVariablePattern = regexp.MustCompile(`(?m)^[ \t]*export\s+(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=`)
var jsAssignmentMethodPattern = regexp.MustCompile(`(?m)^[ \t]*((?:[A-Za-z_$][A-Za-z0-9_$]*\s*\.\s*)+[A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?function(?:\s+[A-Za-z_$][A-Za-z0-9_$]*)?\s*\(`)
var luaFunctionLinePattern = regexp.MustCompile(`(?m)^[ \t]*(?:local[ \t]+)?function[ \t]+([A-Za-z_][A-Za-z0-9_]*(?:(?:[.:])[A-Za-z_][A-Za-z0-9_]*)*)[ \t]*\(`)
var luaBlockTokenPattern = regexp.MustCompile(`\b(function|if|for|while|repeat|do|end|until)\b`)
var objectiveCMethodNamePattern = regexp.MustCompile(`^\s*([A-Za-z_][A-Za-z0-9_]*)`)

// javascriptExportedVariableEntities is superlinear in match count: it counts
// the newlines in content[:match] once per match, so a file of N exports costs
// O(N * len(content)). That is why it takes a stop predicate -- it is the one
// supplemental pass whose own runtime can dwarf the budget (2m32s on a 5.7 MB
// file of 40k exports), so a guard at the pass boundary alone would not bound
// the overshoot. stop is nil for callers with no deadline.
func javascriptExportedVariableEntities(content string, stop func() bool) []Entity {
	matches := jsExportedVariablePattern.FindAllStringSubmatchIndex(content, -1)
	entities := make([]Entity, 0, len(matches))
	for _, match := range matches {
		if stopped(stop) {
			return entities
		}
		if len(match) < 4 {
			continue
		}
		name := content[match[2]:match[3]]
		lineStart := strings.LastIndexByte(content[:match[0]], '\n') + 1
		lineEndRel := strings.IndexByte(content[match[0]:], '\n')
		lineEnd := len(content)
		if lineEndRel >= 0 {
			lineEnd = match[0] + lineEndRel
		}
		signature := strings.TrimSpace(content[lineStart:lineEnd])
		startLine := strings.Count(content[:match[0]], "\n") + 1
		sourceEnd := javascriptVariableDeclaratorEnd(content, match[3])
		if sourceEnd <= match[0] {
			sourceEnd = lineEnd
		}
		entities = append(entities, Entity{
			Kind:            "variable",
			Name:            name,
			Signature:       signature,
			StartLine:       startLine,
			EndLine:         startLine,
			BodyHash:        hash(normalize(signature)),
			Fingerprint:     hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, signature))),
			sourceStartByte: match[0],
			sourceEndByte:   sourceEnd,
		})
	}
	return entities
}

// jsDefaultExportPattern matches an ANONYMOUS default export whose value is a
// function, arrow, or class — `export default function(){…}`, `export default
// () => {…}`, `export default async (x) => {…}`, `export default class {…}`.
// These carry no name, so the tree-sitter walk (which needs a name node) emits
// nothing and modules written this way (axios helper files) get zero symbols,
// leaving search with nothing to anchor. Named default exports are handled by
// the walk / other extractors and are excluded here (the alternation requires
// the value to begin with `(`, `function(`, `function*(`, `async ... =>`, or a
// braceless `class {`), so a named `function foo` / `class Foo` never matches.
// The leading indent is [ \t]* rather than \s*: `\s` matches newlines, so an
// export preceded by blank (or comment-blanked) lines had its match START at
// the first of them, and the symbol reported that line and that line's text as
// its signature.
var jsDefaultExportPattern = regexp.MustCompile(`(?m)^[ \t]*export\s+default\s+(async\s+)?(function\s*\*?\s*\(|\([^)]*\)\s*=>|[A-Za-z_$][\w$]*\s*=>|class\s*\{)`)

// Declaration extraction and import resolution use the same synthetic
// name, including the first-dot rule for files such as loader.worker.ts.
func jsAnonymousDefault(path, stripped string) (string, []int) {
	loc := jsDefaultExportPattern.FindStringSubmatchIndex(stripped)
	if loc == nil {
		return "", nil
	}
	base := filepath.Base(path)
	if dot := strings.IndexByte(base, '.'); dot > 0 {
		base = base[:dot]
	}
	return base, loc
}

func javascriptDefaultExportEntities(path, content string) []Entity {
	// Match on comment- and literal-stripped source, exactly as the SQL regex
	// fallbacks above do and for the same reason: this pattern is line-anchored
	// but has no idea what a comment is, so an `export default () => {}` written
	// out inside a block comment or a template literal (a README snippet, a
	// codegen template) minted a phantom file-named symbol for a module that
	// exports nothing. stripCodeLiteralsAndComments blanks those spans in place
	// and preserves every byte offset and newline, so the offsets below still
	// index the ORIGINAL content and the signature, block and hashes are cut
	// from real source.
	stripped := stripCodeLiteralsAndComments(content)
	base, loc := jsAnonymousDefault(path, stripped)
	if base == "" {
		return nil
	}
	// Read the kind off the alternative that actually matched, not off the whole
	// matched prefix: `export default classifier => classifier()` contains the
	// substring "class" in its PARAMETER, and a containment test on the prefix
	// therefore published a callable export as a container, which misranks it in
	// search and breaks call resolution against it.
	kind := "function"
	if value := stripped[loc[4]:loc[5]]; strings.HasPrefix(value, "class") &&
		strings.TrimSpace(strings.TrimPrefix(value, "class")) == "{" {
		kind = "class"
	}
	startLine := countLinesBefore(content, loc[0]) + 1
	endLine := startLine
	blockEnd := loc[1]
	if openBrace := javascriptDefaultExportBodyBrace(stripped, loc); openBrace >= 0 {
		if closeBrace := matchingDelimiterOffset(content, openBrace, '{', '}'); closeBrace >= 0 {
			endLine = countLinesBefore(content, closeBrace) + 1
			blockEnd = closeBrace + 1
		}
	}
	lineEndRel := strings.IndexByte(content[loc[0]:], '\n')
	lineEnd := len(content)
	if lineEndRel >= 0 {
		lineEnd = loc[0] + lineEndRel
	}
	signature := strings.TrimSpace(content[loc[0]:lineEnd])
	block := content[loc[0]:minInt(blockEnd, len(content))]
	return []Entity{{
		Kind:        kind,
		Name:        base,
		Signature:   signature,
		StartLine:   startLine,
		EndLine:     endLine,
		BodyHash:    hash(normalize(block)),
		Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: base, Signature: signature}, block))),
	}}
}

// javascriptDefaultExportBodyBrace returns the offset of the `{` that opens the
// default export's body, or -1 when the exported value has no braced body at
// all. loc is a jsDefaultExportPattern submatch index over the same content.
//
// It anchors on the end of the match instead of scanning forward for the first
// `{` in the rest of the file. That scan was unbounded, so an expression-bodied
// arrow (`export default value => value + 1`) adopted the brace of whatever
// object or function happened to come next in the module: the synthetic symbol
// took that construct's end line and body hash, and its reported source range
// covered code it does not contain.
func javascriptDefaultExportBodyBrace(content string, loc []int) int {
	if loc[1] <= loc[0] || loc[1] > len(content) {
		return -1
	}
	cursor := loc[1]
	switch content[loc[1]-1] {
	case '{':
		// `class {` — the pattern consumed the brace itself.
		return loc[1] - 1
	case '(':
		// `function (` / `function* (` — the pattern stops at the paren that
		// opens the parameter list; the body follows its match.
		closeParen := matchingDelimiterOffset(content, loc[1]-1, '(', ')')
		if closeParen < 0 {
			return -1
		}
		cursor = closeParen + 1
	}
	cursor = skipSpace(content, cursor)
	if cursor < len(content) && content[cursor] == ':' {
		// A TypeScript return annotation sits between the parameter list and the
		// body: `export default function (): Result { … }`.
		return typeScriptAnnotatedBodyBrace(content, cursor+1)
	}
	// Arrow alternatives end at `=>`; a braced body is the next non-space byte.
	if cursor < len(content) && content[cursor] == '{' {
		return cursor
	}
	return -1
}

// typeScriptTypePositionKeywords are the words that, immediately before a `{`,
// mean the brace opens an object TYPE rather than a function body.
var typeScriptTypePositionKeywords = map[string]bool{
	"readonly": true, "keyof": true, "extends": true, "infer": true,
	"typeof": true, "is": true, "asserts": true, "in": true, "out": true,
}

// typeScriptAnnotatedBodyBrace returns the offset of the `{` that opens the body
// of a callable whose return type is annotated, scanning from just past the
// annotation's `:`. It returns -1 when no body brace follows.
//
// A return annotation can itself contain braces — `(): { ok: boolean } { … }`,
// `(): Promise<{ ok: boolean }> { … }` — so taking the first `{` after the `:`
// ended the entity at the TYPE's closing brace: every later edit to the real
// body fell outside its range and its body hash. A brace opens a type when what
// precedes it continues a type expression (`:`, `|`, `&`, `<`, `,`, `(`, `[`,
// `?`, `=>`, or a type-position keyword); otherwise it opens the body.
func typeScriptAnnotatedBodyBrace(content string, cursor int) int {
	for cursor < len(content) {
		at := strings.IndexByte(content[cursor:], '{')
		if at < 0 {
			return -1
		}
		brace := cursor + at
		if !typeScriptTypeContinues(content, brace) {
			return brace
		}
		closing := matchingDelimiterOffset(content, brace, '{', '}')
		if closing < 0 {
			return -1
		}
		cursor = closing + 1
	}
	return -1
}

// typeScriptTypeContinues reports whether the text before brace leaves a type
// expression unfinished, which is what makes the brace an object type.
func typeScriptTypeContinues(content string, brace int) bool {
	index := brace - 1
	for index >= 0 && (content[index] == ' ' || content[index] == '\t' || content[index] == '\n' || content[index] == '\r') {
		index--
	}
	if index < 0 {
		return false
	}
	switch content[index] {
	case ':', '|', '&', '<', ',', '(', '[', '?':
		// `[` opens a tuple type and `?` the true branch of a conditional type;
		// both leave the type expression unfinished, so the brace after them is
		// still part of it.
		return true
	case '>':
		// `=>` continues a function type; a lone `>` closes a generic argument
		// list and completes the type.
		return index > 0 && content[index-1] == '='
	}
	if !isJSIdentifierPart(content[index]) {
		return false
	}
	end := index + 1
	for index >= 0 && isJSIdentifierPart(content[index]) {
		index--
	}
	return typeScriptTypePositionKeywords[content[index+1:end]]
}

func javascriptVariableDeclaratorEnd(content string, valueStart int) int {
	if valueStart < 0 || valueStart >= len(content) {
		return -1
	}
	stripped := stripCodeLiteralsAndComments(content)
	parenDepth, bracketDepth, braceDepth := 0, 0, 0
	for index := valueStart; index < len(stripped); index++ {
		switch stripped[index] {
		case '(':
			parenDepth++
		case ')':
			if parenDepth > 0 {
				parenDepth--
			}
		case '[':
			bracketDepth++
		case ']':
			if bracketDepth > 0 {
				bracketDepth--
			}
		case '{':
			braceDepth++
		case '}':
			if braceDepth > 0 {
				braceDepth--
			}
		case ',', ';':
			if parenDepth == 0 && bracketDepth == 0 && braceDepth == 0 {
				return index
			}
		case '\n':
			if parenDepth == 0 && bracketDepth == 0 && braceDepth == 0 {
				return index
			}
		}
	}
	return len(content)
}

var javascriptAssignmentMethodEntitiesRe = regexp.MustCompile(`\s*\.\s*`)

var objectiveCContainerNamePattern = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*`)

// functionValueBindingKinds are the entity kinds that describe a NAME BINDING rather
// than a definition of its own: `const f = () => {}`, `$f = function () {}`,
// `f = lambda x: x`. When the value bound is a function expression the binding and the
// function are ONE entity, so a binding record that sits on top of a same-named
// function-like record is a duplicate, not a second symbol.
func functionValueBindingKind(kind string) bool {
	switch kind {
	case "variable", "constant", "const":
		return true
	default:
		return false
	}
}

// functionValueEntityKind reports the kinds a function-expression initialiser is
// extracted as. Keeping this narrow is what makes the collapse safe: a `class`/`type`
// value (`const S = class {}`) is a different entity from its binding in a way that
// matters to container resolution, so it is deliberately absent.
func functionValueEntityKind(kind string) bool {
	switch kind {
	case "function", "method", "lambda", "closure", "generator":
		return true
	default:
		return false
	}
}

// collapseFunctionValueBindings drops a variable/constant binding record when a
// function-like record with the SAME qualified name occupies the same source location.
//
// Two extraction passes can legitimately see the same `export const f = () => {}`: the
// tree-sitter walk classifies it by its VALUE (a function) while a regex recovery pass
// classifies it by its DECLARATOR (a variable). Both records then carry the same name and
// the same qualified name, which made the symbol unaddressable — `impact`/`neighbors`
// reported it as ambiguous and neither `--file` nor a qualified `--symbol` could separate
// byte-identical qualified names in one file.
//
// The function record wins: it carries the real span (the whole body, not the declaration
// line) and the real signature. Overlap is required, so a genuinely different same-named
// variable elsewhere in the file is never collapsed away.
func collapseFunctionValueBindings(entities []Entity) []Entity {
	functions := make(map[string][]Entity)
	bindings := 0
	for _, entity := range entities {
		switch {
		case functionValueEntityKind(entity.Kind):
			functions[entity.Name] = append(functions[entity.Name], entity)
		case functionValueBindingKind(entity.Kind):
			bindings++
		}
	}
	if bindings == 0 || len(functions) == 0 {
		return entities
	}
	out := entities[:0]
	for _, entity := range entities {
		if functionValueBindingKind(entity.Kind) && bindingOverlapsFunctionValue(entity, functions[entity.Name]) {
			continue
		}
		out = append(out, entity)
	}
	return out
}

// bindingOverlapsFunctionValue reports whether a binding record describes the same source
// location as one of the function-like records it shares a name with. A one-line
// declarator record is accepted one line ABOVE the function's start as well, so a binding
// whose line attribution is off by one (a defect this package has shipped) still collapses
// instead of surviving as a phantom symbol.
func bindingOverlapsFunctionValue(binding Entity, functions []Entity) bool {
	for _, function := range functions {
		start := entityRelationStartLine(function)
		if binding.StartLine >= start-1 && binding.StartLine <= maxInt(start, function.EndLine) {
			return true
		}
	}
	return false
}

var cPlusPlusUsingAliasLineRe = regexp.MustCompile(`^\s*(?:template\s*<[^>\n]+>\s*)?using\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([^;]+);`)

// cDefineLineRe matches a C/C++ `#define NAME` (object- or function-like) at line start,
// tolerating leading whitespace and spaces after `#`.
var cDefineLineRe = regexp.MustCompile(`^\s*#\s*define\s+([A-Za-z_]\w*)`)

// functionLocalScopeResets reports whether entering a callable's body replaces
// the enclosing TYPE scope with that callable, so declarations inside it are
// emitted as function-local bindings of it rather than as members of the type.
//
// True where a callable declared inside another callable's body is a lexical
// binding of that callable and is NEVER reachable as `Type.name`:
//
//   - JavaScript/TypeScript: a nested `function name(){}` or named function
//     expression binds in the enclosing function's scope.
//   - Python: a nested `def` binds in the enclosing function's local frame when
//     that function runs, and is gone when it returns. `C.helper` named a member
//     no instance of `C` has ever had (issue #199).
//   - Swift: a nested `func` is a LOCAL FUNCTION, visible only inside the
//     function that declares it. It takes no `self` and there is no expression
//     that reaches it as `Widget.handler` (issue #259).
//   - Kotlin: a nested `fun` is a LOCAL FUNCTION with the same rule — scoped to
//     the enclosing function body, never a member of the class (issue #259).
//   - Rust: a nested `fn` is an ITEM scoped to the enclosing BLOCK. It is not an
//     associated function of the impl's type: it cannot take `self` and
//     `Widget::handler` resolves only to the impl's own `handler` (issue #259).
//   - PHP: a nested `function` is not a member under any reading. PHP has no
//     nested function scope at all — executing the enclosing method declares the
//     name in the CURRENT NAMESPACE, so afterwards it is the global `handler()`
//     and `Widget::handler()` is a fatal undefined-method call. The enclosing
//     callable is where it is written, which is the only true containment
//     statement available; the class is not one (issue #259).
//
// It stays FALSE for the grammars where the type scope is the right answer or
// where the nested form means something else:
//
//   - Ruby: a nested `def` really does define an instance method on the
//     enclosing class the first time the outer method runs, so `C.helper` is
//     what Ruby itself produces. Not a phantom — left alone deliberately.
//   - Java: anonymous-class members are walked with the outer scope on purpose
//     (see initializerTypeBodies), and a named local class is already its own
//     container.
func functionLocalScopeResets(language string) bool {
	switch language {
	case "JavaScript", "TypeScript", "Python", "Swift", "Kotlin", "Rust", "PHP":
		return true
	default:
		return false
	}
}

// clojureDefKinds maps a Clojure def-form head symbol (its final segment, so
// namespaced heads like `mu/defn` or `methodical/defmulti` match too — a
// common idiom for instrumented/extended def macros) to the symbol kind.
var clojureDefKinds = map[string]string{
	"defn":         "function",
	"defn-":        "function",
	"defmacro":     "function",
	"defmulti":     "function",
	"defmethod":    "function",
	"def":          "variable",
	"defonce":      "variable",
	"defrecord":    "class",
	"deftype":      "class",
	"defprotocol":  "interface",
	"definterface": "interface",
}

// firstDeclaratorChild returns the declarator a C-family declarator wraps when
// the grammar attaches it as a plain child rather than under a `declarator`
// field, as tree-sitter-cpp does for `reference_declarator` and
// `abstract_reference_declarator`.
func firstDeclaratorChild(node *sitter.Node) *sitter.Node {
	if !validNode(node) {
		return nil
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if validNode(child) && strings.HasSuffix(child.Type(), "declarator") {
			return child
		}
	}
	return nil
}

// canonicalOperatorName folds an operator's name down to one spelling. C++
// permits whitespace between every token of the name, so `operator const char*`,
// `operator const char *` and `operator  const  char  *` all name the SAME
// conversion, and `operator new[]`, `operator new []` the same allocation
// function. The name feeds compound-v1 symbol identity, so carrying the
// author's spacing into it gives one function a new ID after a whitespace-only
// edit and gives two files that spell one operator differently two entities for
// one function.
//
// Runs of whitespace collapse to a single space first, then every space that
// touches a non-identifier byte is dropped. The surviving spaces are exactly
// those separating two identifier tokens -- `const char`, `unsigned long`,
// `operator new` -- where dropping the space would fuse two distinct tokens
// into one and make genuinely different operators collide. Bytes >= 0x80 count
// as identifier bytes so a UTF-8 identifier is never split or joined.
func canonicalOperatorName(text string) string {
	collapsed := normalize(text)
	var b strings.Builder
	b.Grow(len(collapsed))
	for i := 0; i < len(collapsed); i++ {
		c := collapsed[i]
		if c == ' ' && i > 0 && i+1 < len(collapsed) &&
			(!operatorNameWordByte(collapsed[i-1]) || !operatorNameWordByte(collapsed[i+1])) {
			continue
		}
		b.WriteByte(c)
	}
	return b.String()
}

// operatorNameWordByte reports whether c can be part of an identifier token, so
// that a space beside it is load-bearing rather than decoration.
func operatorNameWordByte(c byte) bool {
	switch {
	case c >= 'a' && c <= 'z', c >= 'A' && c <= 'Z', c >= '0' && c <= '9':
		return true
	case c == '_', c >= 0x80:
		return true
	default:
		return false
	}
}

func qualify(scope, name string) string {
	if scope == "" || name == "" || strings.HasPrefix(name, scope+".") {
		return name
	}
	return scope + "." + name
}

func validNode(node *sitter.Node) bool {
	return node != nil && !node.IsNull()
}

func normalize(value string) string {
	fields := strings.Fields(value)
	return strings.Join(fields, " ")
}

func entityFingerprintSource(entity Entity, block string) string {
	lines := strings.Split(block, "\n")
	if len(lines) <= 1 {
		return strings.ReplaceAll(entity.Signature, entity.Name, "<name>")
	}
	return strings.Join(lines[1:], "\n")
}

func hash(value string) string {
	sum := sha256.Sum256([]byte(value))
	return hex.EncodeToString(sum[:])[:16]
}
