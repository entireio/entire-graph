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

type TreeSitterParser struct{}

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

func (TreeSitterParser) Parse(path, content string) ([]Entity, string) {
	entities, language, _ := TreeSitterParser{}.ParseWithStatus(path, content)
	return entities, language
}

// ParseWithStatus parses without a cancellation deadline of its own. It is the
// entry point for callers that have no context to stop it.
func (TreeSitterParser) ParseWithStatus(path, content string) ([]Entity, string, ParseStatus) {
	return TreeSitterParser{}.ParseWithStatusCtx(context.Background(), path, content)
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
// Both change-analysis engines use it, including on an absent side of a diff.
func rawParserLanguage(path, content string) (languageSpec, bool) {
	return rawParserLanguageWithEngine(path, content, RustEngineEnabled)
}

func rawParserLanguageWithEngine(path, content string, rustEnabled func() bool) (languageSpec, bool) {
	spec, ok := languageForSource(path, content, rustEnabled)
	if !ok {
		spec, ok = languageForShebangWithEngine(content, rustEnabled())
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

// ParseWithStatusCtx is ParseWithStatus under a caller deadline. Both halves of
// the per-file cost observe ctx: the tree-sitter parse (whose 5s internal cap is
// now derived from ctx rather than from context.Background, so an expiring budget
// sets the C parser's cancellation flag) and the entity walk, which is the far
// larger term — it is superlinear in nesting depth and, before ctx reached it,
// could run for minutes on one pathological file with nothing able to stop it.
func (TreeSitterParser) ParseWithStatusCtx(ctx context.Context, path, content string) ([]Entity, string, ParseStatus) {
	spec, ok := rawParserLanguage(path, content)
	if !ok {
		return nil, "", ParseStatus{}
	}
	if spec.language == "Vue" {
		// A single-file component parses through its script blocks under their
		// JavaScript or TypeScript grammar (see vue.go). A component with no
		// script, or a script language the provider does not parse, keeps the
		// grammar-less component/element extraction below.
		if view, ok := vueScriptViewOf(content); ok {
			return parseVueComponent(ctx, path, content, view)
		} else if view.unsupported {
			entities, language, status := parseWithSpec(ctx, path, content, spec, false, false)
			if !status.ParseError {
				status = ParseStatus{ParseError: true, Partial: true, Code: "E_UNSUPPORTED_LANGUAGE", Detail: "Vue script language is not supported"}
			}
			return entities, language, status
		}
	}
	flowJS := false
	if spec.language == "JavaScript" && looksLikeFlowJavaScript(content) {
		// Flow-typed JavaScript parses with the vendored TSX grammar (a
		// near-superset of Flow's annotation syntax) plus a small
		// position-preserving mask; tree-sitter-javascript chokes on every
		// type annotation. The language label stays "JavaScript", mirroring
		// the .jsx routing. See flowjs.go for the probe evidence.
		spec.grammar = treesittertsx.GetLanguage()
		flowJS = true
	}
	if spec.language == "SQL" {
		spec.grammar = sqlgrammar.GetLanguage()
	}
	return parseWithSpec(ctx, path, content, spec, strings.EqualFold(filepath.Ext(path), ".tsx"), flowJS)
}

// parseWithSpec parses content under an already selected language spec. tsx
// selects the TSX mask for TypeScript, and flowJS the Flow mask for JavaScript
// parsed with the TSX grammar. It is ParseWithStatusCtx minus spec selection, so
// a .vue file can parse its script view under the script's own grammar.
func parseWithSpec(ctx context.Context, path, content string, spec languageSpec, tsx, flowJS bool) ([]Entity, string, ParseStatus) {
	// The stop predicate is built HERE, above the three return paths that never
	// reach tree-sitter, not below them: the dedicated Groovy parser, every
	// grammar-less fallback parser and YAML's entity extraction each returned
	// straight out of this function with nothing able to stop them, so a budget
	// that expired inside one of them waited for the whole file -- and
	// processProviderFile discards that file anyway once ctx has expired, so all
	// of it was overshoot spent on a result nobody keeps. stop is nil whenever
	// the caller set no deadline, so the unbudgeted path carries no check at all.
	stop := ctxStop(ctx)
	if spec.language == "Groovy" {
		// Groovy uses a dedicated structural parser (see groovy.go): the best
		// available tree-sitter-groovy grammar fails on fundamental syntax —
		// quoted method names, casts, slashy strings — leaving 1,400+ parse
		// errors on real repos, so it is not consulted at all.
		//
		// It is also superlinear: every entity's body hash joins the lines it
		// spans, and nested classes each span the rest of the file, so one
		// 12k-class file cost 21.0s against a 500ms budget. The scanner takes
		// the predicate; this checks the outcome, so a scan cut short is a
		// dropped file rather than a silently short symbol list.
		if stopped(stop) {
			return nil, spec.language, parseStoppedStatus(ctx, "groovy parse")
		}
		entities, status := groovyEntities(content, stop)
		if stopped(stop) {
			return nil, spec.language, parseStoppedStatus(ctx, "groovy parse")
		}
		return entities, spec.language, status
	}
	if spec.grammar == nil {
		// Every grammar-less fallback (Dockerfile, JSON, TOML, XML, Make,
		// Markdown, HTML, CSS, GraphQL, Vue/Svelte and the inventory default)
		// is a single linear pass, so the residual here is bounded by the
		// file-size cap rather than superlinear -- but it observed nothing at
		// all, and the file is discarded on expiry regardless.
		if stopped(stop) {
			return nil, spec.language, parseStoppedStatus(ctx, "fallback parse")
		}
		entities := fallbackEntities(path, content, spec.language, stop)
		if stopped(stop) {
			return nil, spec.language, parseStoppedStatus(ctx, "fallback parse")
		}
		return entities, spec.language, ParseStatus{}
	}
	// Source masking is language-specific work in its own right, and it sat
	// between the predicate above and the budgeted parse context below, so
	// nothing observed the budget across it. Rust's mask is the extreme case:
	// it runs up to eight tree-sitter unwrap passes of its own. Guard the
	// stage on entry and hand the mask the context, so no later stage can be
	// reached unbudgeted.
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "source masking")
	}
	src := []byte(content)
	parseSrc := src
	entitySrc := src
	entityLineOffset := 0
	if spec.language == "Protocol Buffers" {
		prepared, original, lineOffset := prepareProtocolBuffersParseSource(content)
		parseSrc = []byte(prepared)
		entitySrc = []byte(original)
		entityLineOffset = lineOffset
	}
	badIndexHint := -1
	if spec.language == "SQL" {
		var sql string
		sql, badIndexHint = preparePostgresSource(ctx, content)
		parseSrc = []byte(sql)
	}
	if spec.language == "C" {
		parseSrc = []byte(maskCUnsupportedSyntax(content))
	}
	if spec.language == "Objective-C" {
		parseSrc = []byte(maskObjectiveCUnsupportedSyntax(content))
	}
	if spec.language == "Bash" {
		parseSrc = []byte(maskBashUnsupportedSyntax(content))
	}
	if spec.language == "Zsh" {
		parseSrc = []byte(maskZshUnsupportedSyntax(content))
	}
	if spec.language == "Java" {
		parseSrc = []byte(maskJavaUnsupportedSyntax(content))
	}
	if spec.language == "C#" {
		parseSrc = []byte(maskCSharpUnsupportedSyntax(content))
	}
	if spec.language == "C++" {
		parseSrc = []byte(maskCPlusPlusUnsupportedSyntax(content))
	}
	if spec.language == "Kotlin" {
		parseSrc = []byte(maskKotlinUnsupportedSyntax(path, content))
	}
	if spec.language == "Swift" {
		parseSrc = []byte(maskSwiftUnsupportedSyntax(content))
	}
	if spec.language == "Dart" {
		parseSrc = []byte(maskDartUnsupportedSyntax(content))
	}
	if spec.language == "OCaml" && strings.EqualFold(filepath.Ext(path), ".mli") {
		parseSrc = []byte(maskOCamlInterfaceSyntax(content))
	}
	if spec.language == "F#" {
		parseSrc = []byte(maskFSharpUnsupportedSyntax(content))
	}
	if spec.language == "YAML" {
		parseSrc = []byte(maskYAMLUnsupportedSyntax(content))
	}
	if spec.language == "TypeScript" {
		if tsx {
			parseSrc = []byte(maskTSXUnsupportedSyntax(content))
		} else {
			parseSrc = []byte(maskTypeScriptUnsupportedSyntax(content))
		}
	}
	if spec.language == "Rust" {
		parseSrc = []byte(maskRustUnsupportedSyntax(ctx, content))
	}
	if flowJS {
		parseSrc = []byte(maskFlowJavaScriptUnsupportedSyntax(content))
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "source masking")
	}
	parseCtx, cancel := context.WithTimeout(ctx, treeSitterParseTimeout)
	defer cancel()
	// Own the parser and tree explicitly and free their native (cgo) memory on
	// return. sitter.ParseCtx leaves the C parser and tree to be reclaimed by Go
	// finalizers, but the Go heap stays small while parsing, so GC — and thus those
	// finalizers — runs only every couple of minutes. Re-parse-heavy passes on large
	// repos then pile up thousands of tree-sitter trees off-heap (12+ GB RSS on
	// microsoft/TypeScript) even though the live Go heap is well under 1 GB.
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(spec.grammar)
	tree, err := parser.ParseCtx(parseCtx, nil, parseSrc)
	if err == nil && tree != nil && (spec.language == "JavaScript" || spec.language == "TypeScript") {
		// Share the first parse's deadline. Defer Close only after recovery,
		// which closes any tree it replaces.
		tree, _, err = reparseJSXBareAmpersands(parseCtx, parser, tree, parseSrc)
	}
	if err == nil && tree != nil && spec.language == "Python" {
		tree, err = reparsePythonTemplateStrings(parseCtx, parser, tree, parseSrc)
	}
	if err == nil && tree != nil && spec.language == "SQL" {
		tree, err = reparseSQLQualifyAliases(parseCtx, parser, tree, parseSrc)
	}
	if tree != nil {
		defer tree.Close()
	}
	var root *sitter.Node
	if tree != nil {
		root = tree.RootNode()
	}
	if err != nil || root == nil || root.IsNull() {
		detail := "tree-sitter parse failed"
		code := "E_PARSE_ERROR"
		if err != nil {
			detail = err.Error()
			if parseCtx.Err() != nil {
				code = "E_PARSE_TIMEOUT"
				detail = fmt.Sprintf("tree-sitter parse exceeded %s", treeSitterParseTimeout)
				if ctx.Err() != nil {
					// The caller's budget stopped the parse, not the 5s cap.
					detail = fmt.Sprintf("tree-sitter parse stopped by caller: %v", ctx.Err())
				}
			}
		}
		return nil, spec.language, ParseStatus{ParseError: true, Code: code, Detail: detail}
	}
	if spec.language == "YAML" {
		// YAML's entities come from its own line scanner, not from the walk, so
		// the walk's predicate never covered it either.
		if stopped(stop) {
			return nil, spec.language, parseStoppedStatus(ctx, "yaml entity extraction")
		}
		status := ParseStatus{}
		if root.HasError() {
			status = ParseStatus{ParseError: true, Code: "E_PARSE_ERROR", Detail: parseErrorDetail(root, src)}
		}
		return yamlEntities(path, content, stop), spec.language, status
	}

	var entities []Entity
	depthExceeded := walkEntities(ctx, root, entitySrc, spec.language, "", stop, &entities)
	// walkEntities returns early when the budget expires, but everything below
	// it -- the language-specific supplemental extractors, the binding collapse,
	// the offset fixup and the final sort -- used to run regardless, and one of
	// those passes is superlinear in match count. processProviderFile then drops
	// the whole file because ctx expired, so every bit of it was overshoot spent
	// on a result nobody keeps. Bail out at each pass boundary instead. stop is
	// nil whenever the caller has no deadline, so an unbudgeted parse does
	// exactly the work, and emits exactly the bytes, it did before.
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "entity walk")
	}
	if spec.language == "C++" {
		entities = appendMissingEntities(entities, cPlusPlusTypeAliasEntities(content)...)
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "supplemental entity recovery")
	}
	if spec.language == "C" || spec.language == "C++" {
		// The C mask blanks `#define` lines before tree-sitter, so macro names (opcodes,
		// X-macros like MP_BC_*) never become symbols and a graph lookup for them returns
		// nothing. Recover them from the UNMASKED content so `symbols`/`def <MACRO>` resolve.
		entities = appendMissingEntities(entities, cMacroEntities(content)...)
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "supplemental entity recovery")
	}
	if spec.language == "Kotlin" {
		entities = append(entities, kotlinPrimaryConstructorFieldEntities(content)...)
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "supplemental entity recovery")
	}
	if spec.language == "JavaScript" || spec.language == "TypeScript" {
		entities = appendMissingEntities(entities, javascriptExportedVariableEntities(content, stop)...)
		entities = appendMissingEntities(entities, javascriptAssignmentMethodEntities(content)...)
		entities = appendMissingEntities(entities, javascriptDefaultExportEntities(path, content)...)
		entities = append(entities, graphqlResolverEntities(path, content)...)
		if mayHaveVueDeclarations(path, content) {
			entities = vueScriptDeclarations(root, entitySrc, isVuePath(path), entities)
		}
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "supplemental entity recovery")
	}
	if spec.language == "SQL" {
		// Run the regex fallback extractors on comment-stripped source so that
		// commented-out (or otherwise non-DDL) text is not picked up as a phantom
		// entity. The tree-sitter walk above already used masked source.
		regexSrc := []byte(stripSQLComments(string(src)))
		entities = append(entities, postgresFunctionEntities(regexSrc)...)
		entities = append(entities, postgresPolicyEntities(regexSrc)...)
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "supplemental entity recovery")
	}
	if spec.language == "Lua" {
		// tree-sitter-lua can recover from large annotated files with incomplete
		// top-level function coverage. Supplement it with the canonical Lua
		// declaration forms so exported table functions stay discoverable.
		entities = appendMissingEntities(entities, luaFunctionEntities(content)...)
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "supplemental entity recovery")
	}
	if spec.language == "Objective-C" {
		// Large Objective-C implementation files with blocks/macros can leave
		// recoverable method definitions out of the tree-sitter walk. Supplement
		// only brace-backed implementation methods; header prototypes end in ';'.
		entities = appendMissingEntities(entities, objectiveCMethodEntities(content)...)
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "entity reconciliation")
	}
	// A name binding and the function expression that initialises it are ONE entity. The
	// tree-sitter walk classifies such a declarator by its VALUE while the regex recovery
	// passes above classify it by its DECLARATOR, so both can emit a record with the same
	// qualified name for the same source location. Collapse them onto the function record
	// (real span, real signature) LAST, after every pass has contributed.
	entities = collapseFunctionValueBindings(entities)
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "entity reconciliation")
	}
	if entityLineOffset > 0 {
		for index := range entities {
			entities[index].StartLine -= entityLineOffset
			entities[index].EndLine -= entityLineOffset
			if entities[index].nameLine > 0 {
				entities[index].nameLine -= entityLineOffset
			}
			if entities[index].declarationLine > 0 {
				entities[index].declarationLine -= entityLineOffset
			}
			// prepareProtocolBuffersParseSource prepends one synthetic syntax
			// declaration to both parser and entity views. Byte metadata must point
			// back into the authored content just like the adjusted line metadata.
			entities[index].sourceStartByte -= len(protobufSyntheticSyntax)
			entities[index].sourceEndByte -= len(protobufSyntheticSyntax)
			if entities[index].sourceStartByte < 0 || entities[index].sourceEndByte <= entities[index].sourceStartByte {
				entities[index].sourceStartByte = 0
				entities[index].sourceEndByte = 0
			}
		}
	}
	if stopped(stop) {
		return nil, spec.language, parseStoppedStatus(ctx, "entity sort")
	}
	// Ordered by each declaration's own first line, below any decorator or template head its span
	// starts at, so a wrapper changes no order-dependent result: signature-suffix ordinals,
	// lexical parents, the symbol stream.
	sort.Slice(entities, func(i, j int) bool {
		left, right := entityRelationStartLine(entities[i]), entityRelationStartLine(entities[j])
		if left == right {
			return entities[i].Name < entities[j].Name
		}
		return left < right
	})
	status := ParseStatus{}
	switch {
	case badIndexHint >= 0 && !root.HasError() && !depthExceeded:
		status = ParseStatus{ParseError: true, Code: "E_PARSE_ERROR", Detail: fmt.Sprintf("invalid index hint at byte %d", badIndexHint)}
	case depthExceeded && root.HasError():
		// BOTH too deep and malformed. Truncation alone is a partial result,
		// but a malformed tree is not: the entities recovered from it may be
		// wrong, not merely fewer, so the caller must be free to suppress the
		// file rather than diff against them. Error therefore dominates depth —
		// Partial stays false, and a zero-entity side goes back down
		// analyze.go's total-failure path instead of emitting every symbol on
		// the other side as a phantom removal. Both conditions are named in the
		// detail so the operator is not left guessing which one to fix; the
		// error-detail walk is safe to run here because it is itself bounded.
		status = ParseStatus{
			ParseError:    true,
			DepthExceeded: true,
			Code:          "E_PARSE_ERROR",
			Detail: fmt.Sprintf("%s; AST nesting also exceeded the %d-level walk limit, so declarations nested deeper than that were not extracted",
				parseErrorDetailWithLineOffset(root, entitySrc, entityLineOffset), maxParseWalkDepth),
		}
	case depthExceeded:
		// A truncated walk on a tree that PARSED CLEANLY (the case above takes
		// the malformed one): truncation is why declarations are missing, and it
		// is the actionable one, so it wins the single status slot. The
		// error-detail walk is skipped with it: there is no error to report.
		//
		// Partial, not total: the entities above the limit were extracted from a
		// tree that parsed, so they are real. Consumers must degrade rather than
		// discard — the diff keeps this file's delta (analyze.go) — while still
		// counting the file as an incompletely understood one (provider.go).
		status = ParseStatus{
			ParseError:    true,
			Partial:       true,
			DepthExceeded: true,
			Code:          "E_PARSE_DEPTH_EXCEEDED",
			Detail:        fmt.Sprintf("AST nesting exceeded the %d-level walk limit; declarations nested deeper than that were not extracted", maxParseWalkDepth),
		}
	case root.HasError() && spec.language == "Kotlin" && kotlinMissingMemberSeparators(parseCtx, parser, root, parseSrc):
		// The complete original tree is safe to use.
	case root.HasError():
		status = ParseStatus{ParseError: true, Code: "E_PARSE_ERROR", Detail: parseErrorDetailWithLineOffset(root, entitySrc, entityLineOffset)}
		// Every consumer turns this status into its diagnostic, so deciding the
		// grammar gap here is what lets all of them inherit it. A Go file that
		// go/parser accepts is valid Go: the error nodes are the grammar's, not
		// the file's.
		if spec.language == "Go" {
			if stopped(stop) {
				return nil, spec.language, parseStoppedStatus(ctx, "go syntax check")
			}
			if file, valid := goReferenceParse(src); valid {
				if lost := goDeclarationsLost(file, entities); len(lost) > 0 {
					// Valid Go, but the recovery dropped declarations: symbols
					// are known to be missing, so this stays a counted
					// E_PARSE_ERROR rather than a grammar-gap warning.
					status.Detail += goDeclarationsLostDetail(lost)
				} else {
					status = ParseStatus{
						ParseError: true,
						GrammarGap: true,
						Code:       GoGrammarGapCode,
						Detail:     status.Detail + "; go/parser accepts the file",
					}
				}
			}
		}
	}
	return entities, spec.language, status
}

func parseErrorDetail(root *sitter.Node, src []byte) string {
	return parseErrorDetailWithLineOffset(root, src, 0)
}

func parseErrorDetailWithLineOffset(root *sitter.Node, src []byte, lineOffset int) string {
	details := collectParseErrorDetails(root, src, 5, lineOffset)
	if len(details) == 0 {
		return "tree-sitter syntax error nodes present"
	}
	return "tree-sitter syntax error nodes present: " + strings.Join(details, "; ")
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

func maskKotlinUnsupportedSyntax(path, content string) string {
	// tree-sitter-kotlin does not support `fun interface` (SAM interface)
	// declarations: the whole declaration becomes an ERROR node and the
	// interface symbol is lost (evidence: okhttp3.Interceptor was absent from
	// the square/okhttp snapshot). Blank the `fun` modifier — same length, so
	// node positions still line up with the original source — and the
	// declaration parses as a plain interface; signatures and refineKind read
	// the original text, which keeps the `fun` spelling visible there.
	content = kotlinFunInterfacePattern.ReplaceAllStringFunc(content, func(match string) string {
		return "   " + match[3:]
	})
	content = kotlinSuspendLambdaPattern.ReplaceAllStringFunc(content, func(match string) string {
		return strings.Repeat(" ", len(match)-1) + "{"
	})
	content = kotlinMultiDollarString.ReplaceAllStringFunc(content, func(match string) string {
		return strings.Repeat(" ", len(match)-1) + "\""
	})
	content = maskKotlinCallTypeArguments(content)
	content = kotlinEmptyArrayDefault.ReplaceAllStringFunc(content, func(match string) string {
		return sameLengthReplacement("= 0", len(match))
	})
	content = kotlinOverrideCallPattern.ReplaceAllString(content, "masked__()")
	content = maskKotlinUnsupportedLines(content)
	content = maskKotlinTrailingCommas(content)
	if strings.EqualFold(filepath.Ext(path), ".kts") {
		content = maskKotlinGradleOptionValueAssignments(content)
		content = maskKotlinGradleWhenGetOrElse(content)
		content = maskKotlinGradleNamedBlock(content, "allOpen", "run {}")
	}
	return content
}

func maskKotlinUnsupportedLines(content string) string {
	lines := strings.SplitAfter(content, "\n")
	for i := 0; i < len(lines); i++ {
		text, newline := splitLineEnding(lines[i])
		trimmed := strings.TrimSpace(text)
		if strings.HasPrefix(trimmed, "*") || strings.HasPrefix(trimmed, "//") {
			continue
		}
		switch {
		case strings.HasPrefix(trimmed, "findViewById(") && strings.Contains(trimmed, ").") && strings.Contains(trimmed, "="):
			lines[i] = paddedReplacement(leadingWhitespace(text), "findViewById(R.id.masked)", len(text)) + newline
		case strings.Contains(text, " withOptions {"):
			suffix := strings.Index(text, " withOptions {")
			replacement := strings.TrimRight(text[:suffix], " \t")
			lines[i] = paddedReplacement(leadingWhitespace(text), strings.TrimSpace(replacement), len(text)) + newline
			indent := leadingWhitespace(text)
			for j := i + 1; j < len(lines); j++ {
				lineText, lineNewline := splitLineEnding(lines[j])
				lines[j] = maskLineText(lineText) + lineNewline
				if leadingWhitespace(lineText) == indent && strings.TrimSpace(lineText) == "}" {
					i = j
					break
				}
			}
		}
	}
	return strings.Join(lines, "")
}

func maskKotlinCallTypeArguments(content string) string {
	content = kotlinCallTypeArgumentsWithParen.ReplaceAllStringFunc(content, func(match string) string {
		open := strings.Index(match, "<")
		if open < 0 {
			return match
		}
		replacement := match[:open] + "("
		return replacement + strings.Repeat(" ", len(match)-len(replacement))
	})
	return kotlinCallTypeArgumentsWithLambda.ReplaceAllStringFunc(content, func(match string) string {
		parts := kotlinCallTypeArgumentsWithLambda.FindStringSubmatch(match)
		if len(parts) != 3 {
			return match
		}
		replacement := parts[1] + parts[2]
		return replacement + strings.Repeat(" ", len(match)-len(replacement))
	})
}

func maskKotlinTrailingCommas(content string) string {
	lines := strings.SplitAfter(content, "\n")
	for i := 0; i < len(lines); i++ {
		text, newline := splitLineEnding(lines[i])
		trimmed := strings.TrimSpace(text)
		if !strings.HasSuffix(trimmed, ",") {
			continue
		}
		next := kotlinNextNonEmptyTrimmedLine(lines, i+1)
		if !strings.HasPrefix(next, ")") && !strings.HasPrefix(next, "]") {
			continue
		}
		comma := strings.LastIndex(text, ",")
		if comma >= 0 {
			text = text[:comma] + " " + text[comma+1:]
			lines[i] = text + newline
		}
	}
	return strings.Join(lines, "")
}

func kotlinNextNonEmptyTrimmedLine(lines []string, start int) string {
	for i := start; i < len(lines); i++ {
		text, _ := splitLineEnding(lines[i])
		trimmed := strings.TrimSpace(text)
		if trimmed != "" {
			return trimmed
		}
	}
	return ""
}

func maskYAMLUnsupportedSyntax(content string) string {
	// Antora playbooks commonly use @PLACEHOLDER@ values before templating.
	// Bare YAML scalars cannot start with "@", but replacing it in parse-only
	// input preserves line and column positions while leaving entity extraction
	// on the original source.
	content = strings.Map(func(r rune) rune {
		if r == '@' {
			return 'x'
		}
		return r
	}, content)
	lines := strings.SplitAfter(content, "\n")
	for i, line := range lines {
		text, newline := splitLineEnding(line)
		lines[i] = maskYAMLQuotedMappingKey(text) + newline
	}
	return strings.Join(lines, "")
}

func maskYAMLQuotedMappingKey(line string) string {
	colon := yamlKeyColonIndex(line)
	if colon < 0 {
		return line
	}
	prefix := line[:colon]
	trimmed := strings.TrimSpace(prefix)
	if strings.HasPrefix(trimmed, "- ") {
		trimmed = strings.TrimSpace(strings.TrimPrefix(trimmed, "- "))
	}
	if len(trimmed) < 2 {
		return line
	}
	quote := trimmed[0]
	if (quote != '\'' && quote != '"') || trimmed[len(trimmed)-1] != quote {
		return line
	}
	start := strings.IndexByte(line[:colon], quote)
	end := strings.LastIndexByte(line[:colon], quote)
	if start < 0 || end <= start {
		return line
	}
	return line[:start] + string(quote) + "key" + string(quote) + line[end+1:]
}

func maskCSharpUnsupportedSyntax(content string) string {
	// Neutralize byte-order marks with a byte-length-preserving replacement.
	// The UTF-8 BOM is 3 bytes; replacing it with a single space would shrink
	// the masked source by 2 bytes and drift every downstream symbol offset by
	// -2 relative to the unmasked content the names are sliced from (corrupting
	// every name in a BOM-prefixed file, e.g. "SqlMapper" -> "s SqlMapp").
	content = strings.ReplaceAll(content, "\ufeff", "   ")
	lines := strings.SplitAfter(content, "\n")
	for i, line := range lines {
		text, newline := splitLineEnding(line)
		trimmed := strings.TrimPrefix(strings.TrimSpace(text), "\ufeff")
		switch {
		case strings.HasPrefix(trimmed, "#"):
			lines[i] = maskLineText(text) + newline
		default:
			// The vendored C# 13 grammar parses collection expressions,
			// primary constructors, and params collections natively. Two
			// constructs still degrade to ERROR nodes: prefix dereference
			// of a pointer cast (`*(T*)&x`, unsafe hot paths) and
			// dictionary index initializers with non-literal keys
			// (`{ [key] = value }`).
			text = maskPointerDerefCasts(text)
			text = maskBareAsyncArguments(text)
			lines[i] = replacePatternSameLength(text, cSharpDictionaryIndexInitializerPattern, "{}") + newline
		}
	}
	return strings.Join(lines, "")
}

// maskPointerDerefCasts rewrites `*(T*)expr` into ` (T )expr` (same byte
// length) because tree-sitter-c-sharp cannot disambiguate a prefix pointer
// dereference applied directly to a pointer-cast expression.
func maskPointerDerefCasts(text string) string {
	return cSharpPointerDerefCastPattern.ReplaceAllStringFunc(text, func(m string) string {
		return strings.ReplaceAll(m, "*", " ")
	})
}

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

// ocamlContinuesValSignature reports whether a line continues the multi-line
// type of the preceding `val` (i.e. it is non-blank, not a comment, and does
// not begin a new top-level signature item).
// maskBareAsyncArguments rewrites a bare `async` identifier in argument
// position (`F(request, async, this)`) into `true ` (same byte length).
// tree-sitter-c-sharp reads argument-position `async` as the start of an
// async lambda and the resulting ERROR can swallow the enclosing class
// declaration (dotnet/runtime HttpConnectionPool.cs lost its class symbol
// and every member's qualification). Lambda forms (`async x => ...`,
// `async () => ...`) never match: the token must be followed directly by
// `,` or `)`. Applied twice because adjacent matches share delimiters.
func maskBareAsyncArguments(text string) string {
	for i := 0; i < 2; i++ {
		text = cSharpBareAsyncArgumentPattern.ReplaceAllString(text, "${1}true $2")
	}
	return text
}

func ocamlContinuesValSignature(line string) bool {
	t := strings.TrimSpace(line)
	if t == "" || strings.HasPrefix(t, "(*") {
		return false
	}
	word := t
	if idx := strings.IndexFunc(t, func(r rune) bool {
		return r == ' ' || r == '\t' || r == ':' || r == '(' || r == '='
	}); idx >= 0 {
		word = t[:idx]
	}
	_, isKeyword := ocamlValStartKeywords[word]
	return !isKeyword
}

func maskOCamlInterfaceSyntax(content string) string {
	lines := strings.SplitAfter(content, "\n")
	depth := 0
	for i := 0; i < len(lines); i++ {
		text, newline := splitLineEnding(lines[i])
		if depth == 0 {
			if m := ocamlValSignaturePattern.FindStringSubmatch(text); m != nil {
				lines[i] = paddedReplacement(m[1], "let "+m[2]+" = ()", len(text)) + newline
				// The type signature may wrap over several lines whose
				// continuations start with anything (`(`, identifiers, `'a`,
				// `->`). Mask until a blank line or a new top-level construct.
				for i+1 < len(lines) {
					nextText, nextNewline := splitLineEnding(lines[i+1])
					if !ocamlContinuesValSignature(nextText) {
						break
					}
					lines[i+1] = maskLineText(nextText) + nextNewline
					i++
				}
				continue
			}
		}
		trimmed := strings.TrimSpace(text)
		depth += len(ocamlSigOpenWord.FindAllString(trimmed, -1)) - len(ocamlSigCloseWord.FindAllString(trimmed, -1))
		if depth < 0 {
			depth = 0
		}
	}
	return strings.Join(lines, "")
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

// maskDartUnsupportedSyntax blanks Dart 3 class modifiers the grammar cannot
// parse, preserving byte length so node offsets keep pointing into the
// original source. `abstract` is left alone (the grammar knows `abstract
// class`); stacked modifiers (`base mixin class`) resolve over the fixpoint
// iterations.
func maskDartUnsupportedSyntax(content string) string {
	for {
		masked := dartClassModifierPattern.ReplaceAllStringFunc(content, func(match string) string {
			m := dartClassModifierPattern.FindStringSubmatch(match)
			return strings.Repeat(" ", len(m[1])) + m[2] + m[3]
		})
		if masked == content {
			return masked
		}
		content = masked
	}
}

func maskSwiftUnsupportedSyntax(content string) string {
	lines := strings.SplitAfter(content, "\n")
	for i := 0; i < len(lines); i++ {
		line := lines[i]
		text, newline := splitLineEnding(line)
		if end, ok := maskSwiftComputedStringPropertyBlock(lines, i, text, newline); ok {
			i = end
			continue
		}
		text = maskSwiftPropertyWrapperPrefix(text)
		text = replacePatternSameLength(text, swiftTypedThrowsPattern, "throws")
		if replacement, ok := maskSwiftAsyncForLine(text); ok {
			text = replacement
		}
		if strings.Contains(text, `"""`) {
			text, i = maskSwiftMultilineStringLiteral(lines, i, text, newline)
			if i < len(lines) {
				continue
			}
			break
		}
		lines[i] = text + newline
	}
	return strings.Join(lines, "")
}

func maskSwiftComputedStringPropertyBlock(lines []string, i int, text, newline string) (int, bool) {
	trimmed := strings.TrimSpace(text)
	matches := swiftComputedStringPropertyStartPattern.FindStringSubmatch(trimmed)
	if len(matches) != 4 {
		return i, false
	}
	indent := leadingWhitespace(text)
	end := -1
	hasMultilineString := strings.Contains(text, `"""`)
	for j := i + 1; j < len(lines); j++ {
		lineText, _ := splitLineEnding(lines[j])
		if strings.Contains(lineText, `"""`) {
			hasMultilineString = true
		}
		if leadingWhitespace(lineText) == indent && strings.TrimSpace(lineText) == "}" {
			end = j
			break
		}
	}
	if end < 0 || !hasMultilineString || i+1 >= end {
		if end < 0 || !swiftComputedStringPropertyHasRecoverableBody(lines[i+1:end]) {
			return i, false
		}
	}
	value := `"s"`
	if matches[3] == "[String]" {
		value = `[]`
	}
	replacement := strings.TrimSpace(matches[1] + "var " + matches[2] + ": " + matches[3] + " = " + value)
	if len(replacement) > len(trimmed) && matches[1] != "" {
		replacement = "var " + matches[2] + ": " + matches[3] + " = " + value
	}
	if len(replacement) > len(trimmed) {
		return i, false
	}
	lines[i] = paddedReplacement(leadingWhitespace(text), replacement, len(text)) + newline
	for j := i + 1; j <= end; j++ {
		lineText, lineNewline := splitLineEnding(lines[j])
		lines[j] = maskLineText(lineText) + lineNewline
	}
	return end, true
}

func maskSwiftMultilineStringLiteral(lines []string, i int, text, newline string) (string, int) {
	start := strings.Index(text, `"""`)
	if start < 0 {
		return text, i
	}
	replacement := text[:start] + sameLengthReplacement(`"s"`, len(text)-start)
	lines[i] = replacement + newline
	for j := i + 1; j < len(lines); j++ {
		lineText, lineNewline := splitLineEnding(lines[j])
		if strings.Contains(lineText, `"""`) {
			closeIndex := strings.Index(lineText, `"""`)
			suffix := strings.TrimSpace(lineText[closeIndex+len(`"""`):])
			if suffix != "" {
				lines[j] = paddedReplacement(leadingWhitespace(lineText), suffix, len(lineText)) + lineNewline
				return replacement, j
			}
			next := swiftNextNonEmptyTrimmedLine(lines, j+1)
			lines[j] = maskLineText(lineText) + lineNewline
			if strings.HasPrefix(next, ".") {
				return replacement, maskSwiftChainedDotLines(lines, j+1)
			}
			return replacement, j
		}
		lines[j] = maskLineText(lineText) + lineNewline
	}
	return replacement, len(lines)
}

func maskSwiftChainedDotLines(lines []string, start int) int {
	last := start - 1
	for i := start; i < len(lines); i++ {
		text, newline := splitLineEnding(lines[i])
		if !strings.HasPrefix(strings.TrimSpace(text), ".") {
			return last
		}
		lines[i] = maskLineText(text) + newline
		last = i
	}
	return last
}

func swiftNextNonEmptyTrimmedLine(lines []string, start int) string {
	for i := start; i < len(lines); i++ {
		text, _ := splitLineEnding(lines[i])
		trimmed := strings.TrimSpace(text)
		if trimmed != "" {
			return trimmed
		}
	}
	return ""
}

func swiftComputedStringPropertyHasRecoverableBody(lines []string) bool {
	hasExpression := false
	for _, line := range lines {
		text, _ := splitLineEnding(line)
		trimmed := strings.TrimSpace(text)
		if trimmed == "" || strings.HasPrefix(trimmed, "//") {
			continue
		}
		if strings.HasPrefix(trimmed, `"`) || strings.HasPrefix(trimmed, "[") {
			hasExpression = true
			continue
		}
		return false
	}
	return hasExpression
}

func maskSwiftAsyncForLine(text string) (string, bool) {
	trimmed := strings.TrimSpace(text)
	if !strings.HasPrefix(trimmed, "for try await ") || !strings.Contains(trimmed, " in try ") {
		return text, false
	}
	afterAwait := strings.TrimPrefix(trimmed, "for try await ")
	parts := strings.SplitN(afterAwait, " in try ", 2)
	if len(parts) != 2 {
		return text, false
	}
	variable := strings.Fields(parts[0])
	if len(variable) == 0 {
		return text, false
	}
	collection := strings.TrimSpace(strings.TrimSuffix(parts[1], "{"))
	replacement := "for " + variable[0] + " in " + collection + " {"
	return paddedReplacement(leadingWhitespace(text), replacement, len(text)), true
}

func maskSwiftPropertyWrapperPrefix(text string) string {
	matches := swiftPropertyWrapperPrefixPattern.FindStringIndex(text)
	if len(matches) != 2 {
		return text
	}
	wrapperEnd := strings.LastIndex(text[:matches[1]], " var ")
	if wrapperEnd < 0 {
		wrapperEnd = strings.LastIndex(text[:matches[1]], " let ")
	}
	if wrapperEnd < 0 {
		return text
	}
	declStart := wrapperEnd + 1
	return text[:matches[0]] + strings.Repeat(" ", declStart-matches[0]) + text[declStart:]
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

func maskBashUnsupportedSyntax(content string) string {
	masked := bashCommandParameterPattern.ReplaceAllStringFunc(content, func(match string) string {
		return sameLengthReplacement(`""`, len(match))
	})
	masked = maskBashSubstringVariableOffsets(masked)
	masked = maskBashSplicedTestArgs(masked)
	masked = bashFdDuplexRedirectPattern.ReplaceAllString(masked, "   ")
	{
		rewritten := []byte(masked)
		for _, m := range bashArithmeticBaseLiteralPattern.FindAllStringSubmatchIndex(masked, -1) {
			maskBytesPreservingNewlines(rewritten, m[2], m[3])
		}
		masked = string(rewritten)
	}
	masked = zshGlobParameterPattern.ReplaceAllStringFunc(masked, func(match string) string {
		return sameLengthReplacement(`"x"`, len(match))
	})
	masked = zshNestedParameterPattern.ReplaceAllStringFunc(masked, func(match string) string {
		return sameLengthReplacement(`"1"`, len(match))
	})
	lines := strings.SplitAfter(masked, "\n")
	skipHereDocUntil := ""
	for i, line := range lines {
		text, newline := splitLineEnding(line)
		if skipHereDocUntil != "" {
			if strings.TrimSpace(text) == skipHereDocUntil {
				skipHereDocUntil = ""
			}
			lines[i] = maskLineText(text) + newline
			continue
		}
		if bashHereDocPipePattern.MatchString(text) {
			if match := bashHereDocPipeNamePattern.FindStringSubmatch(text); len(match) == 2 {
				skipHereDocUntil = match[1]
			}
			replacement := "true"
			if strings.HasPrefix(strings.TrimSpace(text), "(") {
				replacement = "(true) || true"
			}
			text = paddedReplacement(leadingWhitespace(text), replacement, len(text))
		}
		if strings.Contains(text, `${(@f)"$(`) {
			text = paddedReplacement(leadingWhitespace(text), `completions=("x")`, len(text))
		}
		lines[i] = text + newline
	}
	return strings.Join(lines, "")
}

func maskZshUnsupportedSyntax(content string) string {
	content = maskZshParameterExpansions(content)
	content = strings.ReplaceAll(content, ">|", "> ")
	content = maskZshAnonymousFunctions(content)
	return maskBashUnsupportedSyntax(content)
}

func maskZshParameterExpansions(content string) string {
	var out strings.Builder
	out.Grow(len(content))
	for i := 0; i < len(content); {
		if i+1 >= len(content) || content[i] != '$' || content[i+1] != '{' {
			out.WriteByte(content[i])
			i++
			continue
		}
		end := findShellExpansionEnd(content, i+2)
		if end < 0 {
			out.WriteByte(content[i])
			i++
			continue
		}
		expansion := content[i : end+1]
		inner := content[i+2 : end]
		if zshSpecificParameterExpansion(inner) {
			out.WriteString(sameLengthReplacement("0", len(expansion)))
		} else {
			out.WriteString(expansion)
		}
		i = end + 1
	}
	return out.String()
}

func findShellExpansionEnd(content string, start int) int {
	depth := 1
	for i := start; i < len(content); i++ {
		switch content[i] {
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

func zshSpecificParameterExpansion(inner string) bool {
	return strings.HasPrefix(inner, "(") ||
		strings.HasPrefix(inner, "+") ||
		strings.Contains(inner, "${") ||
		strings.Contains(inner, ":#") ||
		strings.Contains(inner, ":|") ||
		strings.Contains(inner, ":gs") ||
		strings.Contains(inner, ":h") ||
		strings.Contains(inner, "[(I") ||
		strings.Contains(inner, "[(r") ||
		strings.Contains(inner, "[(R")
}

func maskZshAnonymousFunctions(content string) string {
	lines := strings.SplitAfter(content, "\n")
	for i, line := range lines {
		text, newline := splitLineEnding(line)
		trimmed := strings.TrimSpace(text)
		switch trimmed {
		case "() {":
			lines[i] = paddedReplacement(leadingWhitespace(text), "f(){", len(text)) + newline
		case "function {":
			lines[i] = paddedReplacement(leadingWhitespace(text), "anon() {", len(text)) + newline
		}
	}
	return strings.Join(lines, "")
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

func maskKotlinGradleOptionValueAssignments(content string) string {
	return maskKotlinGradleBlocks(content, ".value =", "maskedGradleOptionValue()")
}

func maskKotlinGradleWhenGetOrElse(content string) string {
	return maskKotlinGradleBlocks(content, ".getOrElse(when (", ".getOrElse(\"masked\")")
}

func maskKotlinGradleNamedBlock(content, name, replacement string) string {
	lines := strings.SplitAfter(content, "\n")
	for i := 0; i < len(lines); i++ {
		text, newline := splitLineEnding(lines[i])
		if strings.TrimSpace(text) != name+" {" {
			continue
		}
		indent := leadingWhitespace(text)
		blankUntil := i
		balance := 0
		for j := i; j < len(lines); j++ {
			lineText, _ := splitLineEnding(lines[j])
			balance += strings.Count(lineText, "{") - strings.Count(lineText, "}")
			blankUntil = j
			if j > i && balance <= 0 {
				break
			}
		}
		lines[i] = paddedReplacement(indent, replacement, len(text)) + newline
		for j := i + 1; j <= blankUntil; j++ {
			lineText, lineNewline := splitLineEnding(lines[j])
			lines[j] = maskLineText(lineText) + lineNewline
		}
		i = blankUntil
	}
	return strings.Join(lines, "")
}

func maskKotlinGradleBlocks(content, marker, replacement string) string {
	lines := strings.SplitAfter(content, "\n")
	for i := 0; i < len(lines); i++ {
		text, newline := splitLineEnding(lines[i])
		markerIndex := strings.Index(text, marker)
		if markerIndex < 0 {
			continue
		}
		indent := leadingWhitespace(text)
		blankUntil := i
		balance := 0
		for j := i; j < len(lines); j++ {
			lineText, _ := splitLineEnding(lines[j])
			balance += strings.Count(lineText, "(") - strings.Count(lineText, ")")
			balance += strings.Count(lineText, "{") - strings.Count(lineText, "}")
			blankUntil = j
			if j > i && balance <= 0 {
				break
			}
		}
		lines[i] = paddedReplacement(indent, replacement, len(text)) + newline
		for j := i + 1; j <= blankUntil; j++ {
			lineText, lineNewline := splitLineEnding(lines[j])
			lines[j] = maskLineText(lineText) + lineNewline
		}
		i = blankUntil
	}
	return strings.Join(lines, "")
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
	return languageRouter(RustEngineEnabled).supports(path)
}

var (
	looksLikeFluxKustomizationManifestRe  = regexp.MustCompile(`(?m)^apiVersion:\s*kustomize\.toolkit\.fluxcd\.io/`)
	looksLikeFluxKustomizationManifestRe2 = regexp.MustCompile(`(?m)^kind:\s*Kustomization\s*$`)
)

func looksLikeFluxKustomizationManifest(content string) bool {
	return looksLikeFluxKustomizationManifestRe.MatchString(content) &&
		looksLikeFluxKustomizationManifestRe2.MatchString(content)
}

// objcSelectorName returns the first selector segment of an Objective-C
// method_definition. The grammar emits each selector segment as a bare
// identifier child (parameters live in method_parameter nodes), so the first
// direct identifier child is the method name — `startMonitoring` for a unary
// selector, `initWithBaseURL` for `initWithBaseURL:sessionConfiguration:`.
func objcSelectorName(node *sitter.Node, src []byte) string {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if validNode(child) && child.Type() == "identifier" {
			return strings.TrimSpace(child.Content(src))
		}
	}
	return ""
}

// objcBareAuditMacroPattern matches file-scope nullability/sendability audit
// macros that expand to nothing statement-like (`NS_ASSUME_NONNULL_BEGIN`,
// `NS_HEADER_AUDIT_BEGIN(nullability, sendability)`); tree-sitter-objc has no
// production for a bare identifier at file scope, so an unmasked occurrence
// derails the parse of everything that follows (AFHTTPSessionManager.h lost
// its whole @interface to this).
var objcBareAuditMacroPattern = regexp.MustCompile(`^NS_(?:ASSUME_NONNULL_(?:BEGIN|END)|HEADER_AUDIT_(?:BEGIN|END)\s*\([^)]*\))$`)

// maskObjectiveCUnsupportedSyntax blanks file-scope audit macros (see
// objcBareAuditMacroPattern) with same-length whitespace so byte offsets and
// line numbers of the surviving code are unchanged.
func maskObjectiveCUnsupportedSyntax(content string) string {
	lines := strings.SplitAfter(content, "\n")
	for i, line := range lines {
		text, newline := splitLineEnding(line)
		if objcBareAuditMacroPattern.MatchString(strings.TrimSpace(text)) {
			lines[i] = maskLineText(text) + newline
		}
	}
	return strings.Join(lines, "")
}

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
// for Rust dialects without changing the Go engine's extension tables.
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
	return languageRouter(RustEngineEnabled).forPath(path)
}

// A shared extension is sufficient to request content, but cannot supply a
// language for diagnostics or health when there is no source to inspect.
func (r languageRouter) forPath(path string) (languageSpec, bool) {
	spec, ok := languageForPathWithEngine(path, r)
	if pascalInclude(path, spec.language) || sharedScriptExtension(path, spec.language) || nextOracleSource(path, r) {
		return languageSpec{}, false
	}
	return spec, ok
}

// Providers reuse the engine selected for this snapshot.
func languageForPathWithEngine(path string, rustEnabled func() bool) (languageSpec, bool) {
	spec, ok := languageForStablePath(path, rustEnabled)
	if (!ok || spec.language == "PLSQL") && nextOracleSource(path, rustEnabled) {
		return treeSitterLanguages[".sql"], true
	}
	return spec, ok
}

// languageForStablePath leaves out the suffixes that only a family of the new
// core reads.
func languageForStablePath(path string, rustEnabled func() bool) (languageSpec, bool) {
	if spec, ok := builtinLanguageForPath(path, rustEnabled); ok {
		return spec, true
	}
	aliases := configuredAliases(rustEnabled)
	if target, ok := aliases.targets[strings.ToLower(filepath.Ext(path))]; ok {
		return target.spec, true
	}
	return languageSpec{}, false
}

func builtinLanguageForPath(path string, rustEnabled func() bool) (languageSpec, bool) {
	base := filepath.Base(path)
	if base == "go.mod" && rustEnabled() {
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
	if (base == "jenkinsfile" || strings.HasSuffix(base, ".jenkinsfile")) && rustEnabled() {
		return treeSitterLanguages[".groovy"], true
	}
	// Rake files are Ruby on the Rust engine, which reads their task blocks.
	if (base == "rakefile" || strings.HasSuffix(base, ".rake")) && rustEnabled() {
		return treeSitterLanguages[".rb"], true
	}
	if spec, ok := inventoryLanguageForSuffix(base); ok {
		if rustTemplateLanguage(spec.language) && rustEnabled() {
			spec.inventoryOnly = false
		}
		return spec, true
	}
	ext := filepath.Ext(base)
	if spec, ok := rustLanguageExtensions[ext]; ok && rustEnabled() {
		return spec, true
	}
	if ext == ".mdx" && rustEnabled() {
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

// cFamilyTypedefLanguage reports whether a language's grammar spells a typedef
// as C does, so that a `type_definition` node's name must be read from its
// declarator rather than by descending to the first identifier. Objective-C is
// a strict C superset and shares the node, so it shares the naming rule.
func cFamilyTypedefLanguage(language string) bool {
	switch language {
	case "C", "C++", "Objective-C":
		return true
	default:
		return false
	}
}

func cFamilyTypedefAliasName(node *sitter.Node, src []byte) string {
	text := strings.TrimSpace(stripCodeLiteralsAndComments(node.Content(src)))
	if !strings.HasPrefix(text, "typedef ") {
		return ""
	}
	text = strings.TrimSuffix(strings.TrimSpace(text), ";")
	match := cFamilyTypedefNameRe.FindStringSubmatch(text)
	if match == nil {
		return ""
	}
	name := match[1]
	if cFamilyNonFunctionNames[name] {
		return ""
	}
	return name
}

// cFamilyTypedefDeclaratorNames returns every name a C/C++ typedef binds, in
// source order. One typedef can declare several — `typedef struct {…} A, B;`
// is ordinary C, and so are `typedef int I1, I2;` and mixed forms like
// `typedef struct {…} *H1, H2[4];`. Each declarator is an independent type
// name that code refers to on its own, so each needs its own symbol.
//
// The grammar puts every one of them on a `declarator` field of the
// type_definition, so this reads the AST rather than extending
// cFamilyTypedefNameRe, whose `$` anchor can only ever see the last one. The
// declarator is not always a bare identifier (`*H1`, `H2[4]`, `(*F1)(int)`),
// so the name comes from firstNameDescendant, which unwraps pointer, array and
// function declarators alike.
func cFamilyTypedefDeclaratorNames(node *sitter.Node, src []byte) []string {
	if !validNode(node) || node.Type() != "type_definition" {
		return nil
	}
	var names []string
	seen := map[string]bool{}
	for i := 0; i < int(node.ChildCount()); i++ {
		if node.FieldNameForChild(i) != "declarator" {
			continue
		}
		name := firstNameDescendant(node.Child(i), src)
		if name == "" || cFamilyNonFunctionNames[name] || seen[name] {
			continue
		}
		seen[name] = true
		names = append(names, name)
	}
	return names
}

// cFamilyTypedefAliasEntities returns the typedef names entityFromNode did not
// emit. entityFromNode returns a single Entity, so a multi-declarator typedef
// kept exactly one name and silently dropped the rest: `typedef struct {int v;}
// A, B;` produced only `type:B`, so a search for `A` found nothing and a
// parameter typed `A` had no definition to resolve against.
//
// The name entityFromNode chose stays the primary entity — it is what scopes
// the struct's fields — and these are emitted as its peers, so no existing
// symbol moves and only the missing names are added.
func cFamilyTypedefAliasEntities(node *sitter.Node, src []byte, language string, primary Entity) []Entity {
	if language != "C" && language != "C++" {
		return nil
	}
	if primary.Kind != "type" || !validNode(node) || node.Type() != "type_definition" {
		return nil
	}
	names := cFamilyTypedefDeclaratorNames(node, src)
	if len(names) < 2 {
		return nil
	}
	block := node.Content(src)
	var aliases []Entity
	for _, name := range names {
		if name == primary.Name {
			continue
		}
		alias := primary
		alias.Name = name
		// Its own declarator's line, never the primary's: `typedef int\n A,\n B;` names A on
		// line 2 and B on line 3. Unknown (0) when no declarator binds it.
		alias.nameLine, _ = nameLineFromDeclarators(node, src, name)
		// Recompute rather than copy: for a single-line declaration the
		// fingerprint is the signature with the entity's own name blanked out,
		// so sharing the primary's would make every alias look like the same
		// entity to change detection.
		alias.Fingerprint = hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: primary.Signature}, block)))
		aliases = append(aliases, alias)
	}
	return aliases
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

// walkEntities extracts every entity in a parse tree. It reports whether the
// walk was truncated at maxParseWalkDepth, which the caller turns into an
// E_PARSE_DEPTH_EXCEEDED status so a truncated file is never silently reported
// as fully understood.
func walkEntities(ctx context.Context, node *sitter.Node, src []byte, language, scope string, stop func() bool, entities *[]Entity) (depthExceeded bool) {
	exceeded := false
	walkEntitiesScoped(ctx, node, src, language, scope, false, false, stop, 0, entities, &exceeded)
	return exceeded
}

// walkEntitiesScoped tracks whether the current node is inside a function body
// (inFunc), so a callable defined there is marked Entity.Local — a nested/closure
// def that call resolution must not name-match across scopes.
//
// scopeIsCallable says what `scope` NAMES: a type (false, the usual case) or the
// enclosing CALLABLE (true, set only by the JS/TS re-anchoring below).
// entityFromNode cannot tell the two apart — it treats any non-empty scope as a
// type and promotes the callables under it to kind "method" — so this is what
// tells a member of a type from a lexical binding of a function.
//
// depth is the current AST nesting level and is capped at maxParseWalkDepth: a
// tree deeper than that truncates (setting *depthExceeded) instead of recursing
// on until the goroutine stack is exhausted, which is a fatal process abort.
// initializerTypeBodies below shares this counter rather than starting a fresh
// one, because walkEntitiesScoped calls it and then descends into what it
// returns; two independent budgets over the same root-to-leaf path would let the
// two walkers amplify each other.
func walkEntitiesScoped(ctx context.Context, node *sitter.Node, src []byte, language, scope string, scopeIsCallable, inFunc bool, stop func() bool, depth int, entities *[]Entity, depthExceeded *bool) {
	// Check the caller's context before descending into each node.
	if stop != nil && stop() {
		return
	}
	if !validNode(node) {
		return
	}
	if depth >= maxParseWalkDepth {
		*depthExceeded = true
		return
	}
	// In-class C++ method declarations must be emitted before the field early
	// return below. One declaration can legally mix callable and data
	// declarators (`int Start(), state;`): fieldEntities handles state and then
	// stops the walk, so extracting methods afterwards silently loses Start.
	// This remains separate from entityFromNode because one declaration can also
	// declare several methods (`void Start(), Stop();`).
	for _, member := range cPlusPlusMemberDeclarationEntities(node, src, language, scope) {
		setEntitySourceRange(&member, cPlusPlusDeclarationSpan(node), language, src)
		*entities = append(*entities, member)
	}
	// Field/property declarations emit one entity per declared name and are not
	// descended into (their name nodes would otherwise look like field accesses).
	if fields, ok := fieldEntities(node, src, language, scope, inFunc); ok {
		for index := range fields {
			setEntitySourceRange(&fields[index], node, language, src)
		}
		*entities = append(*entities, fields...)
		// JS/TS callable fields already emit their method entity above. Walk
		// their initializer as that method's lexical scope so nested helpers
		// are retained without becoming members of the surrounding class.
		if functionLocalScopeResets(language) && len(fields) == 1 && fields[0].Kind == "method" {
			if value := node.ChildByFieldName("value"); functionLikeValue(value) {
				walkEntitiesScoped(ctx, value, src, language, fields[0].Name, true, true, stop, depth+1, entities, depthExceeded)
				return
			}
		}
		// A field whose initializer is an anonymous/nested type still declares
		// callables: `static final Comparator<T> C = new Comparator<T>() {
		// public int compare(...) {...} };`. The declaration as a whole is not
		// descended into (its name nodes would look like field accesses), so
		// descend into the initializer's TYPE BODIES only. Java's constant
		// tables are built entirely this way (gson's `TypeAdapters.BYTE`,
		// lucene's `IntervalBuilder.NO_INTERVALS`) and they are common fix
		// sites; without this their methods have no symbol at all, so the graph
		// cannot locate them and a bare call to one of their names mis-resolves
		// to a same-named method elsewhere in the file. Members are marked
		// function-local (inFunc=true) exactly like the same idiom written
		// inside a method body, so localReachable keeps them scoped to the
		// declaration instead of name-colliding with real members.
		for _, body := range initializerTypeBodies(node, depth, depthExceeded) {
			walkEntitiesScoped(ctx, body, src, language, scope, scopeIsCallable, true, stop, depth+1, entities, depthExceeded)
		}
		// A C/C++ member can also DEFINE its type inline:
		// `struct Inner { int value; } inner;`. Before members were extracted
		// the walk fell through the declaration and reached that definition, so
		// `Inner` had a symbol; now that the declaration stops here, the type
		// would vanish along with it. Descend into the definition itself, at the
		// same scope and the same inFunc — the path the walk already took — so
		// the type keeps its symbol and gains its own members.
		for _, definition := range cFamilyInlineTypeDefinitions(node, language) {
			walkEntitiesScoped(ctx, definition, src, language, scope, scopeIsCallable, inFunc, stop, depth+1, entities, depthExceeded)
		}
		// An ANONYMOUS aggregate with a named instance --
		// `union { int i; float f; } value;` -- declares no type symbol, so the
		// loop above skips it and its members had no symbol at all: `i` and `f`
		// simply vanished. Filing them under the enclosing type would be wrong,
		// which is why that loop refuses them -- but the INSTANCE is where they
		// are reached from (`packet.value.i`), so its scope is where they belong.
		for _, body := range cFamilyAnonymousAggregateBodies(node, language) {
			for _, instance := range fieldDeclNames(node, src) {
				// The instance-qualified scope names a CONTAINER path (`Packet.value`),
				// never the enclosing callable, so it is not callable-scoped whatever
				// the parent was.
				walkEntitiesScoped(ctx, body, src, language, qualify(scope, instance), false, inFunc, stop, depth+1, entities, depthExceeded)
			}
		}
		return
	}
	entity, ok := entityFromNode(ctx, node, src, language, scope)
	childScope := scope
	childScopeIsCallable := scopeIsCallable
	childInFunc := inFunc
	if ok {
		// entityFromNode reads a non-empty scope as a TYPE and promotes a
		// `function name(){}` under it to kind "method". When the scope names
		// the enclosing callable instead (the re-anchoring below), that
		// promotion is wrong: the declaration is a lexical binding of that
		// callable, not member syntax, so it stays kind "function". A
		// method_definition reached the same way — an object literal's method
		// declared in a method body — IS member syntax and keeps "method".
		if scopeIsCallable && entity.Kind == "method" && lexicalCallableForm(node, language) {
			entity.Kind = "function"
		}
		setEntitySourceRange(&entity, node, language, src)
		extendEntityToDeclarationWrapper(&entity, node, language, src)
		entity.cLinkage = declaredWithCLinkage(ctx, language, node, src)
		if language == "C++" && node.Type() == "function_definition" {
			entity.cPlusPlusDefinitionName = cPlusPlusDefinitionName(node, src)
		}
		if entity.Kind == "function" || entity.Kind == "method" {
			if language == "JavaScript" || language == "TypeScript" {
				if node.Type() == "method_definition" {
					if body := node.Parent(); validNode(body) && body.Type() == "object" {
						if decl := body.Parent(); validNode(decl) && decl.Type() == "variable_declarator" {
							entity.jsObjectOwner = decl.StartByte()
						}
					}
				}
				entity.parameterNames = jsEntityParameterNames(node, src)
				entity.parameterNamesKnown = true
			} else if names, known := astParameterNames(node, src); known {
				// Grammars that expose no parameter list we recognize (Elixir
				// models `def f(a, b)` as a macro call) stay on the signature
				// regex rather than reporting an empty list as authoritative.
				entity.parameterNames = names
				entity.parameterNamesKnown = true
			}
			if paramText, returnText, known := astSignatureTypeTexts(node, src); known {
				entity.paramTypeText = paramText
				entity.returnTypeText = returnText
				entity.signatureTypesKnown = true
			}
		}
		if inFunc && (entity.Kind == "function" || entity.Kind == "method") {
			entity.Local = true // nested inside another function
			if entity.Kind == "function" && (language == "JavaScript" || language == "TypeScript") {
				entity.jsBlock = enclosingJSBlock(node)
			}
		}
		*entities = append(*entities, entity)
		// A C/C++ typedef can bind several names at once; entityFromNode
		// returns one entity, so the remaining declarators are emitted here.
		*entities = append(*entities, cFamilyTypedefAliasEntities(node, src, language, entity)...)
		if scopesChildren(language, entity.Kind) {
			childScope = entity.Name
			childScopeIsCallable = false
		}
		if entity.Kind == "function" || entity.Kind == "method" {
			// In R a callable is named by assignment (a binary_operator), and a
			// chained assignment `a <- b <- function() ...` binds every target
			// name at THIS scope — a and b are peers, not nested. The terminal
			// function_definition is the only real body; the intermediate
			// binary_operator/identifier nodes are sibling bindings. Flagging the
			// whole binary_operator subtree function-local would mis-mark those
			// inner targets Local and hide them from cross-scope resolution, so
			// for R defer the flag to the function_definition node (below).
			if language != "R" || node.Type() != "binary_operator" {
				childInFunc = true // descendants of this callable are function-local
			}
			// A declaration inside another callable's BODY is a function-local
			// binding, not a member of the enclosing class, so it must not
			// inherit the TYPE scope. `function handler(){}` inside
			// `Widget.render()` was qualified as the method `Widget.handler` —
			// a symbol naming a member the class does not have, whose bare
			// compound-v1 ID then collided with the real `Widget.handler` and
			// pushed BOTH onto `#sig:`-suffixed IDs, so adding a callback in one
			// method body silently re-identified an unrelated method.
			//
			// The type scope is REPLACED, not cleared. Clearing it drops the
			// only component that told two nested declarations apart, so
			// `helper` inside `A.m` and `helper` inside `B.m` would share one
			// base ID and adding the second would move the first from a bare ID
			// onto a `#sig:` one — the same instability under a different
			// spelling, now fired by an edit to an unrelated class. Re-anchoring
			// to the enclosing callable's own qualified name keeps them
			// distinct (`A.m.helper` vs `B.m.helper`) and makes the container a
			// symbol that actually declares them, while `Widget.handler` is left
			// to the one real method. lexicalCallableForm then undoes
			// entityFromNode's promotion to "method", which reads a non-empty
			// scope as a type.
			//
			// Only a scope that EXISTS is replaced: at `scope == ""` (a callable
			// nested in a top-level function) nothing qualified the declaration
			// before this change and nothing does after, so no ID that predates
			// it moves. The `const handler = (a) => a` spelling is likewise
			// untouched — variable_declarator never consults the scope — so its
			// bare, function-local shape is what it has always been.
			//
			// Scoped by functionLocalScopeResets: the grammars left out of it
			// rely on the type scope to stay container-qualified (Java's
			// anonymous-class members reached through initializerTypeBodies) or
			// genuinely declare a member that way (a Ruby nested `def` really
			// does add an instance method to the enclosing class).
			//
			// Only a callable whose own name is QUALIFIED by the scope can
			// become the new scope. The `const cb = () => {}` spelling is a
			// variable_declarator, which never consults the scope, so its
			// entity.Name is the bare `cb`: taking it would drop the `A.m`
			// this walk had already established and re-anchor the body to a
			// name that says nothing about which class it is in. `helper`
			// inside `A.m`'s `cb` and inside `B.m`'s `cb` would then BOTH be
			// `cb.helper` — the very collision this re-anchoring exists to
			// prevent, one nesting level down, and adding the second class
			// would move the first from `function:cb.helper` onto
			// `function:cb.helper#sig:80cfac553042146c`. When the scope
			// already names a callable it is kept instead, so the body is
			// anchored to the nearest ENCLOSING callable that has a qualified
			// name (`A.m.helper` vs `B.m.helper`) and its container is a
			// symbol that exists. The same guard retains the class scope for an
			// unqualified callback in a static block: otherwise A and B would
			// both emit cb.helper. Marking the body scope callable still makes
			// its helpers local functions rather than phantom class methods.
			if functionLocalScopeResets(language) && scope != "" {
				if strings.HasPrefix(entity.Name, scope+".") {
					childScope = entity.Name
				}
				childScopeIsCallable = true
			}
		}
	}
	// Anonymous JS/TS callables have no entity, but their bodies still establish
	// lexical scope. This includes class-field arrows and static-block IIFEs.
	// Retain the nearest named scope without inventing a callable symbol; nested
	// declarations must be local functions, not members of that enclosing type.
	if !ok && functionLocalScopeResets(language) {
		switch node.Type() {
		case "arrow_function", "function_expression", "generator_function":
			childInFunc = true
			childScopeIsCallable = true
		}
	}
	// In R the function body lives under the anonymous function_definition node
	// (the name is on the enclosing assignment, handled above). Entering it marks
	// descendants function-local — matching the generic named-callable-body rule
	// while leaving chained-assignment sibling targets at the outer scope.
	if language == "R" && node.Type() == "function_definition" {
		childInFunc = true
	}
	// A Rust `impl Foo {}` / `impl Trait for Foo {}` block is not a symbol itself,
	// but it scopes its functions to the implementing type: without this they'd be
	// bare top-level functions with no container, so self./typed-receiver call
	// resolution can't find them. Scope descendants to the concrete type.
	if node.Type() == "impl_item" {
		if t := rustImplTypeName(node, src); t != "" {
			childScope = t
			childScopeIsCallable = false
		}
	}
	// A Swift `extension Foo { ... }` block is likewise not a symbol itself
	// (entityFromNode skips it), but it scopes its members to the extended type
	// so they emit as Foo.method and resolve against the primary declaration.
	if language == "Swift" && node.Type() == "class_declaration" && swiftExtensionDeclaration(node) {
		if t := swiftExtensionTypeName(node, src); t != "" {
			childScope = t
			childScopeIsCallable = false
		}
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		walkEntitiesScoped(ctx, node.NamedChild(i), src, language, childScope, childScopeIsCallable, childInFunc, stop, depth+1, entities, depthExceeded)
	}
}

// setEntitySourceRange records the exact source extent supplied by the parser
// in one place, including declaration shapes returned through specialized
// entity extractors. Dart declaration heads are the exception: their body is a
// following sibling rather than part of the signature node.
func setEntitySourceRange(entity *Entity, node *sitter.Node, language string, src []byte) {
	if entity == nil || !validNode(node) {
		return
	}
	start, end := int(node.StartByte()), int(node.EndByte())
	if language == "Dart" {
		if body := dartSignatureBody(node); validNode(body) {
			end = int(body.EndByte())
		}
	}
	if start < 0 || end <= start || end > len(src) {
		return
	}
	entity.sourceStartByte = start
	entity.sourceEndByte = end
	// The same node the range comes from names the declaration; see declaration_name_line.go.
	entity.nameLine = declarationNameLine(node, src, entity.Name)
}

// swiftExtensionDeclaration reports whether a tree-sitter-swift
// class_declaration node is an `extension` block (the grammar reuses one node
// type for class/struct/enum/actor/extension; the introducing keyword is the
// first child).
func swiftExtensionDeclaration(node *sitter.Node) bool {
	if node.Type() != "class_declaration" {
		return false
	}
	for i := 0; i < int(node.ChildCount()); i++ {
		switch node.Child(i).Type() {
		case "modifiers", "attribute":
			continue // `public extension Foo`, `@retroactive extension ...`
		case "extension":
			return true
		default:
			return false
		}
	}
	return false
}

// swiftExtensionTypeName returns the extended type of a Swift extension block
// (the user_type after the `extension` keyword; `extension Foo.Bar` keeps its
// dotted path). Generic arguments are cut so `extension Array<Element>` scopes
// to Array.
func swiftExtensionTypeName(node *sitter.Node, src []byte) string {
	t := firstNamedChildOfType(node, "user_type")
	if !validNode(t) {
		return ""
	}
	name := strings.TrimSpace(t.Content(src))
	if idx := strings.IndexByte(name, '<'); idx >= 0 {
		name = strings.TrimSpace(name[:idx])
	}
	return name
}

// zigContainerKind classifies a Zig variable_declaration whose value is a
// container literal (`const Name = struct/union/enum {...}`) into the symbol
// vocabulary: struct -> "struct", enum -> "enum", union -> "type" (unions have
// no dedicated kind). It returns "" for plain value bindings, which are not
// declarations of a named type.
func zigContainerKind(node *sitter.Node) string {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		switch node.NamedChild(i).Type() {
		case "struct_declaration":
			return "struct"
		case "enum_declaration":
			return "enum"
		case "union_declaration":
			return "type"
		}
	}
	return ""
}

// rustImplTypeName returns the implementing type of a Rust impl block (the `type`
// field; for `impl Trait for Foo` that is Foo), so methods inside scope under it.
func rustImplTypeName(node *sitter.Node, src []byte) string {
	t := node.ChildByFieldName("type")
	if !validNode(t) {
		return ""
	}
	if t.Type() == "type_identifier" {
		return strings.TrimSpace(t.Content(src))
	}
	if id := firstDescendantOfType(t, "type_identifier"); validNode(id) {
		return strings.TrimSpace(id.Content(src))
	}
	return ""
}

// haskellBindingName returns the LHS name of a Haskell `function`, `bind`, or
// `signature` node (the `name` field: `f` in `f x = …` / `f :: …`). It returns
// "" for shapes without a single LHS name — pattern binds, infix operator
// definitions, multi-name signatures (`f, g :: …`), and the `function` nodes
// that are type arrows (`Int -> Int`) nested inside signatures.
func haskellBindingName(node *sitter.Node, src []byte) string {
	nameNode := node.ChildByFieldName("name")
	if !validNode(nameNode) {
		return ""
	}
	return strings.TrimSpace(nameNode.Content(src))
}

// haskellPrevDeclSibling / haskellNextDeclSibling step over trivia (comments,
// haddock, pragmas, CPP lines like `#ifdef`) so that equation deduplication and
// signature/binding pairing still see adjacent declarations when trivia sits
// between them.
func haskellPrevDeclSibling(node *sitter.Node) *sitter.Node {
	prev := node.PrevNamedSibling()
	for validNode(prev) && haskellTriviaNode(prev.Type()) {
		prev = prev.PrevNamedSibling()
	}
	return prev
}

func haskellNextDeclSibling(node *sitter.Node) *sitter.Node {
	next := node.NextNamedSibling()
	for validNode(next) && haskellTriviaNode(next.Type()) {
		next = next.NextNamedSibling()
	}
	return next
}

func haskellTriviaNode(nodeType string) bool {
	switch nodeType {
	case "comment", "haddock", "pragma", "cpp":
		return true
	default:
		return false
	}
}

// fsharpModuleName returns the (possibly dotted) name of an F# module
// declaration. A file-heading `named_module` carries the full long_identifier
// in its name field (`module Paket.UpdateProcess`); a nested `module_defn`
// names itself with a plain identifier child after optional attributes.
func fsharpModuleName(node *sitter.Node, src []byte) string {
	if name := node.ChildByFieldName("name"); validNode(name) {
		return strings.TrimSpace(name.Content(src))
	}
	if id := firstNamedChildOfType(node, "identifier"); validNode(id) {
		return strings.TrimSpace(id.Content(src))
	}
	return ""
}

// fsharpTypeName returns the declared name of an F# type_definition, which
// lives on the type_name node of the concrete *_type_defn child (record,
// union, anon/class, ...).
func fsharpTypeName(node *sitter.Node, src []byte) string {
	if tn := firstDescendantOfType(node, "type_name"); validNode(tn) {
		return firstNameDescendant(tn, src)
	}
	return ""
}

// fsharpLetBinding classifies an F# `let` binding (function_or_value_defn).
// A binding with a parameter list (function_declaration_left) is a function,
// as is a bare binding whose body is a `fun`/`function` expression. Any other
// value binding is a variable, emitted only outside function and member
// bodies so the pervasive function-local `let x = ...` bindings do not
// surface as module-level variable symbols (function-local functions still
// surface and are marked Local by the walker).
func fsharpLetBinding(node *sitter.Node, src []byte) (string, string) {
	if left := firstNamedChildOfType(node, "function_declaration_left"); validNode(left) {
		if id := firstNamedChildOfType(left, "identifier"); validNode(id) {
			return "function", strings.TrimSpace(id.Content(src))
		}
		return "", ""
	}
	left := firstNamedChildOfType(node, "value_declaration_left")
	if !validNode(left) {
		return "", ""
	}
	// The declared name lives in the identifier_pattern; descending blindly
	// would latch onto a leading attribute (`let [<Literal>] Name = ...`
	// parses as attribute_pattern with the attributes first).
	var name string
	if pattern := firstDescendantOfType(left, "identifier_pattern"); validNode(pattern) {
		name = firstNameDescendant(pattern, src)
	}
	if body := node.ChildByFieldName("body"); validNode(body) {
		switch body.Type() {
		case "fun_expression", "function_expression":
			return "function", name
		}
	}
	if fsharpInsideCallable(node) {
		return "", ""
	}
	return "variable", name
}

// fsharpInsideCallable reports whether node is nested inside another F# let
// binding or member body, i.e. it is a local binding rather than a module- or
// type-level declaration.
func fsharpInsideCallable(node *sitter.Node) bool {
	for parent := node.Parent(); validNode(parent); parent = parent.Parent() {
		switch parent.Type() {
		case "function_or_value_defn", "member_defn":
			return true
		}
	}
	return false
}

// fsharpMemberName returns the declared name of an F# member_defn. Instance
// members parse as method_or_prop_defn whose property_or_ident name node
// holds the member name in its `method` field (the `instance` field is the
// self identifier, e.g. `this`); static members and `member val` properties
// carry a bare identifier; abstract members parse as member_signature.
func fsharpMemberName(node *sitter.Node, src []byte) string {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if !validNode(child) {
			continue
		}
		switch child.Type() {
		case "method_or_prop_defn":
			if name := child.ChildByFieldName("name"); validNode(name) {
				return fsharpPropertyOrIdentName(name, src)
			}
		case "property_or_ident":
			return fsharpPropertyOrIdentName(child, src)
		case "member_signature":
			return firstNameDescendant(child, src)
		}
	}
	return ""
}

func fsharpPropertyOrIdentName(node *sitter.Node, src []byte) string {
	if m := node.ChildByFieldName("method"); validNode(m) {
		return strings.TrimSpace(m.Content(src))
	}
	return firstNameDescendant(node, src)
}

// fsharpSignature returns a bounded declaration header for F# node types whose
// tree keeps the body as unlabeled sibling children (modules, members), where
// the generic body-field cut cannot apply.
func fsharpSignature(node *sitter.Node, src []byte) string {
	start := node.StartByte()
	var end uint32
	switch node.Type() {
	case "named_module":
		if name := node.ChildByFieldName("name"); validNode(name) {
			end = name.EndByte()
		}
	case "module_defn":
		if id := firstNamedChildOfType(node, "identifier"); validNode(id) {
			end = id.EndByte()
		}
	case "member_defn":
		// Cut before the trailing body expression (the last named child of the
		// method_or_prop_defn), keeping `member this.Name args`.
		if defn := firstNamedChildOfType(node, "method_or_prop_defn"); validNode(defn) {
			if n := int(defn.NamedChildCount()); n >= 2 {
				if body := defn.NamedChild(n - 1); validNode(body) {
					end = body.StartByte()
				}
			}
		}
	case "type_definition":
		// Cut before the type body (the concrete *_type_defn child's first
		// `block` field: record fields, union cases, or member elements),
		// keeping attributes, name, and primary constructor arguments.
		for i := 0; i < int(node.NamedChildCount()); i++ {
			child := node.NamedChild(i)
			if !validNode(child) || !strings.HasSuffix(child.Type(), "_type_defn") {
				continue
			}
			if block := child.ChildByFieldName("block"); validNode(block) {
				end = block.StartByte()
			}
			break
		}
	}
	if end <= start || int(end) > len(src) {
		return ""
	}
	signature := strings.Join(strings.Fields(string(src[start:end])), " ")
	return strings.TrimSpace(strings.TrimRight(signature, "=: \t\r\n"))
}

// juliaSignature returns the declaration header of a Julia definition.
// tree-sitter-julia keeps body statements as direct, unlabeled children (its
// _block rule is hidden), so the generic body-boundary cut never applies. It
// returns "" when the expected header child is missing, and the caller then
// keeps the generic signature.
func juliaSignature(node *sitter.Node, src []byte) string {
	start := node.StartByte()
	var end uint32
	switch node.Type() {
	case "function_definition", "macro_definition":
		// The signature child spans the call plus any `::ReturnType` and
		// `where {...}` clause.
		if signature := firstNamedChildOfType(node, "signature"); validNode(signature) {
			end = signature.EndByte()
		}
	case "struct_definition":
		// type_head spans the name, type parameters and the `<:` supertype.
		if head := firstNamedChildOfType(node, "type_head"); validNode(head) {
			end = head.EndByte()
		}
	case "abstract_definition", "primitive_definition":
		// Header-only declarations (`abstract type A <: B end`): keep them whole.
		end = node.EndByte()
	case "module_definition":
		// `module Name` and `baremodule Name`, without the members.
		if name := node.ChildByFieldName("name"); validNode(name) {
			end = name.EndByte()
		}
	case "assignment":
		// Short-form `f(x) = expr`: the left-hand side, which also holds any
		// `::T` or `where` clause.
		if lhs := node.NamedChild(0); validNode(lhs) {
			end = lhs.EndByte()
		}
	}
	if end <= start || int(end) > len(src) {
		return ""
	}
	return strings.Join(strings.Fields(string(src[start:end])), " ")
}

// fieldEntities extracts struct/class field declarations as field symbols, one
// per declared name, qualified under the containing type's scope. It returns
// false for non-field nodes and for declarations outside a container (so local
// variables and parameters are never treated as fields). This pass handles Go
// struct fields (field_declaration -> field_identifier); TypeScript/Java/C#
// fields are added later.
func fieldEntities(node *sitter.Node, src []byte, language, scope string, inFunc bool) ([]Entity, bool) {
	if scope == "" {
		return nil, false
	}
	switch node.Type() {
	case "field_declaration", // Go/Rust/Java/C#/C/C++ struct & class fields
		"public_field_definition", "field_definition", // TS/JS class fields
		"property_signature",   // TS interface/type-literal fields
		"property_declaration": // C# properties and Kotlin class-body properties (mapped to the canonical field kind)
	default:
		return nil, false
	}
	// tree-sitter-kotlin also emits property_declaration for locals inside
	// function bodies (and for members of object literals declared there); only
	// declarations directly inside a class/interface body, outside any function,
	// are members (evidence: ktor's `public val application: Application` on the
	// ApplicationCall interface, which typed-property receiver resolution needs).
	if language == "Kotlin" {
		parent := node.Parent()
		if inFunc || !validNode(parent) || parent.Type() != "class_body" {
			return nil, false
		}
	}
	// A TS/JS class field initialised with a function value
	// (`method = (x) => …` / `static create = function () {…}`) is a callable
	// member, not data: it is called like a method and must be a call target and
	// part of the method inventory. Classify it as a method, named like one.
	switch node.Type() {
	case "public_field_definition", "field_definition":
		if value := node.ChildByFieldName("value"); functionLikeValue(value) {
			if names := fieldDeclNames(node, src); len(names) == 1 {
				return []Entity{{
					Kind:                "method",
					Name:                qualify(scope, names[0]),
					Signature:           signatureFromNode(node, src),
					StartLine:           int(node.StartPoint().Row) + 1,
					EndLine:             int(node.EndPoint().Row) + 1,
					BodyHash:            hash(normalize(node.Content(src))),
					Fingerprint:         hash(normalize(signatureFromNode(node, src))),
					parameterNames:      jsEntityParameterNames(value, src),
					parameterNamesKnown: true,
				}}, true
			}
		}
	}
	typeText := fieldTypeText(node, src)
	names := fieldDeclNames(node, src)
	if len(names) == 0 {
		// Embedded field (e.g. Go `io.Reader`) or an unsupported shape; the
		// declaration extractor does not synthesize a name for these.
		return nil, false
	}
	start := int(node.StartPoint().Row) + 1
	end := int(node.EndPoint().Row) + 1
	out := make([]Entity, 0, len(names))
	for _, name := range names {
		// The declarator carries the pointer, reference and array part, and the
		// type field carries only the base type, so a signature built from the
		// NAME and the type alone rendered `char *data` and `char data`
		// identically as "data char". Two different fields then had the same
		// signature and the same hash, and entity diff/impact reported a change
		// between them as a generic module edit -- a silent miss, since nothing
		// about the output looked wrong.
		spelling := name
		if shape := fieldDeclaratorShape(node, src, name); shape != "" {
			spelling = shape
		}
		// A bit-field's WIDTH is part of what the member is: `unsigned ready : 1`
		// and `unsigned ready : 2` are different fields, and the width hangs off a
		// bitfield_clause beside the name rather than on the declarator, so without
		// it both rendered "ready unsigned" and hashed the same -- the same silent
		// diff miss the declarator shape above exists to close.
		width := fieldBitfieldWidth(node, src, name)
		spelling += width
		signature := spelling
		if typeText != "" {
			signature = spelling + " " + typeText
		}
		// The declared type is the base type plus whatever the declarator adds,
		// so `char *data` is a `char *` and `char data` is a `char`. Hashing the
		// base type alone gave both the same body hash, which is the other half
		// of the same miss: the signature said they differed while the hash said
		// they did not.
		declaredType := typeText
		if spelling != name {
			declaredType = strings.TrimSpace(typeText + " " + strings.Replace(spelling, name, "", 1))
		}
		out = append(out, Entity{
			Kind:        "field",
			Name:        qualify(scope, name),
			Signature:   signature,
			StartLine:   start,
			EndLine:     end,
			BodyHash:    hash(declaredType),
			Fingerprint: hash(normalize(signature)),
		})
	}
	return out, true
}

// fieldDeclNames extracts the declared member names from a field/property node
// across languages: field_identifier (Go/Rust/C++), variable_declarator (Java)
// or variable_declaration>variable_declarator (C#), and property_identifier /
// name field (TypeScript, C# properties).
// fieldBitfieldWidth returns a member's bit-field clause -- ": 1" for
// `unsigned ready : 1` -- or "" when the member is not a bit-field.
//
// The clause is a SIBLING of the name rather than part of the declarator, so the
// declarator shape never carries it, and a width is part of what the member is:
// two fields differing only in width are two different fields.
func fieldBitfieldWidth(node *sitter.Node, src []byte, name string) string {
	named := false
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		switch child.Type() {
		case "field_identifier":
			named = strings.TrimSpace(child.Content(src)) == name
		case "pointer_declarator", "array_declarator", "reference_declarator",
			"parenthesized_declarator", "function_declarator":
			// A bit-field's name may be wrapped: `unsigned (ready) : 1` puts it
			// under a parenthesized_declarator, so matching only a direct
			// field_identifier never saw the name and dropped the width -- the
			// same silent diff miss the width was added to close.
			named = cFamilyMemberDeclaratorName(child, src) == name
		case "bitfield_clause":
			if named {
				return " " + strings.TrimSpace(child.Content(src))
			}
		}
	}
	return ""
}

// fieldDeclaratorShape returns the declarator text for one named C/C++ member --
// "*data" for `char *data`, "name[32]" for `char name[32]`, "(*handler)(int)"
// for a function-pointer member -- or "" when the member is declared without a
// declarator of its own.
//
// It exists so a field's signature records the part of its type that the
// grammar hangs off the declarator rather than the type field. Without it a
// pointer, reference, array or function-pointer change leaves the signature
// byte-identical.
func fieldDeclaratorShape(node *sitter.Node, src []byte, name string) string {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		switch child.Type() {
		case "pointer_declarator", "array_declarator", "reference_declarator",
			"parenthesized_declarator", "function_declarator":
			if cFamilyMemberDeclaratorName(child, src) != name {
				continue
			}
			shape := strings.TrimSpace(child.Content(src))
			if shape == name {
				return ""
			}
			return shape
		}
	}
	return ""
}

func fieldDeclNames(node *sitter.Node, src []byte) []string {
	switch node.Type() {
	case "public_field_definition", "field_definition", "property_signature", "property_declaration":
		if name := node.ChildByFieldName("name"); validNode(name) {
			return []string{name.Content(src)}
		}
		if name := firstChildOfType(node, src, "property_identifier", "field_identifier"); name != "" {
			return []string{name}
		}
		// Kotlin property_declaration: the name is the simple_identifier of the
		// variable_declaration child (`val listener: Listener` / `var x = ...`).
		if decl := firstNamedChildOfType(node, "variable_declaration"); validNode(decl) {
			if name := firstChildOfType(decl, src, "simple_identifier"); name != "" {
				return []string{name}
			}
		}
		return nil
	}
	// field_declaration: collect every declared name.
	var names []string
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		switch child.Type() {
		case "field_identifier":
			names = append(names, child.Content(src))
		case "pointer_declarator", "array_declarator", "reference_declarator",
			"parenthesized_declarator", "function_declarator":
			// C/C++ members whose declarator carries the pointer, reference,
			// array or parenthesis part (`char *name;`, `int &ref;`,
			// `Widget &&item;`, `char name[32];`, `int (value);`,
			// `int (*handler)(int);`). The name sits under the declarator chain
			// rather than beside the type. Redundant parentheses are legal
			// around any declarator, so `parenthesized_declarator` is a shape
			// the declaration itself can carry, not only one reached through a
			// pointer or a function declarator. A plain function declarator
			// names nothing here: `int Add(int);` in a class body is a method
			// declaration, not data, and is left to the entity walk. Neither
			// does `int (*Factory())(double);`, a METHOD returning a function
			// pointer, which the member-declaration pass extracts.
			if name := cFamilyMemberDeclaratorName(child, src); name != "" {
				names = append(names, name)
			}
		case "variable_declarator":
			if name := variableDeclaratorName(child, src); name != "" {
				names = append(names, name)
			}
		case "variable_declaration": // C# wraps declarators in variable_declaration
			for j := 0; j < int(child.NamedChildCount()); j++ {
				if decl := child.NamedChild(j); decl.Type() == "variable_declarator" {
					if name := variableDeclaratorName(decl, src); name != "" {
						names = append(names, name)
					}
				}
			}
		}
	}
	return names
}

// cPlusPlusInitialisedMemberName returns the member name when a
// function_definition node is really an in-class data member with an
// initialiser. tree-sitter-cpp reads the `= 0` of `int total_ = 0;` as a
// pure_virtual_clause and the whole declaration as a function definition.
//
// What separates the two is the DECLARATOR, not the presence of a
// function_declarator anywhere below: `int (*cb)(int) = 0;` is a
// function-pointer member and `virtual int *Get() = 0;` is a pure virtual, and
// both contain one. So the declarator is walked with the same unwrapper the
// member pass uses, which names a function-pointer declarator and refuses a
// plain function declarator. A bare field_identifier — `int total_ = 0;` —
// needs no unwrapping and is taken directly.
func cPlusPlusInitialisedMemberName(node *sitter.Node, src []byte) string {
	if !validNode(firstNamedChildOfType(node, "pure_virtual_clause")) {
		return ""
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		switch child := node.NamedChild(i); child.Type() {
		case "field_identifier":
			return strings.TrimSpace(child.Content(src))
		case "pointer_declarator", "array_declarator", "reference_declarator",
			"parenthesized_declarator", "function_declarator":
			return cFamilyMemberDeclaratorName(child, src)
		}
	}
	return ""
}

// cPlusPlusMemberDeclaration is one method declared by an in-class declaration,
// paired with the declarator that declares it: one declaration can declare
// several methods, and each carries its own signature text.
type cPlusPlusMemberDeclaration struct {
	name       string
	declarator *sitter.Node
}

// cPlusPlusMemberDeclarations returns the methods declared when node is an
// in-class C++ method DECLARATION — members declared in the class body and
// defined elsewhere. tree-sitter-cpp gives that no node type of its own:
// `int Add(int) const;` is a field_declaration, the same node type as
// `int total_;`, and a constructor or destructor declaration is a bare
// `declaration`, the same node type as a local variable.
//
// Two things separate a member method declaration from everything that shares
// those node types. It sits in a field_declaration_list, which is the class
// body — that excludes locals, namespace-scope prototypes, and the declaration
// nested inside a friend_declaration, none of which are members of the class. A
// member function TEMPLATE is one step further out, because the
// template_declaration is what the class body holds, so that wrapper is stepped
// through rather than treated as a different scope. And each declarator must
// resolve to a function_declarator whose own declarator is a NAME: a
// function-POINTER data member (`int (*handler_)(int);`) reaches a
// parenthesized_declarator instead, and stays the field that the member pass
// classifies it as.
func cPlusPlusMemberDeclarations(node *sitter.Node, src []byte) []cPlusPlusMemberDeclaration {
	switch node.Type() {
	case "field_declaration", "declaration":
	default:
		return nil
	}
	parent := node.Parent()
	// `template<class T> T Get();` in a class body is a declaration wrapped in a
	// template_declaration; the class body holds the wrapper, not the
	// declaration. Requiring the class body to be the DIRECT parent dropped
	// every member function template.
	if validNode(parent) && parent.Type() == "template_declaration" {
		parent = parent.Parent()
	}
	if !validNode(parent) || parent.Type() != "field_declaration_list" {
		return nil
	}
	// C++ allows several declarators in one declaration (`void Start(), Stop();`),
	// so read every declarator child, not just the first. The field pass ignores
	// plain function declarators, so anything missed here is missed everywhere.
	var out []cPlusPlusMemberDeclaration
	for i := 0; i < int(node.ChildCount()); i++ {
		if node.FieldNameForChild(i) != "declarator" {
			continue
		}
		child := node.Child(i)
		if name := cPlusPlusMemberDeclaratorName(child, src); name != "" {
			out = append(out, cPlusPlusMemberDeclaration{name: name, declarator: child})
		}
	}
	return out
}

// cPlusPlusMemberDeclaratorName resolves one declarator of an in-class
// declaration to the method name it declares, or "" when it declares something
// that is not a method.
func cPlusPlusMemberDeclaratorName(declarator *sitter.Node, src []byte) string {
	// A reference or pointer return type wraps the declarator
	// (`Ledger& operator=(...)`, `Ledger* Clone();`). The parse tree bounds the
	// walk: every step moves to a strictly smaller span.
	for validNode(declarator) {
		if declarator.Type() != "reference_declarator" && declarator.Type() != "pointer_declarator" {
			break
		}
		inner := declarator.ChildByFieldName("declarator")
		if !validNode(inner) {
			inner = firstNamedChildOfType(declarator, "function_declarator")
		}
		if !descendsStrictly(declarator, inner) {
			return ""
		}
		declarator = inner
	}
	if !validNode(declarator) || declarator.Type() != "function_declarator" {
		return ""
	}
	// `int (*Factory())(double);` declares a METHOD returning a function
	// pointer. The outer function_declarator's own declarator is the
	// parenthesized_declarator `(*Factory())`, and the name sits on the
	// function_declarator nested inside it, so stopping at the outer declarator
	// rejects a valid member declaration. A function-POINTER data member
	// (`int (*handler_)(int);`) has the same outer shape but its parens hold a
	// bare identifier with no nested function_declarator, so it reaches nothing
	// here and stays the field the member pass classifies it as. The parse tree
	// bounds the walk: every step moves to a strictly smaller span.
	for {
		outer := declarator.ChildByFieldName("declarator")
		if !validNode(outer) || outer.Type() != "parenthesized_declarator" {
			break
		}
		inner := firstDescendantOfType(outer, "function_declarator")
		if !descendsStrictly(declarator, inner) {
			return ""
		}
		declarator = inner
	}
	name := declarator.ChildByFieldName("declarator")
	if !validNode(name) {
		return ""
	}
	switch name.Type() {
	case "identifier", // a constructor
		"field_identifier",     // an ordinary member
		"destructor_name",      // ~Ledger
		"qualified_identifier": // a member of a nested or templated scope
		if !cFamilyNameEndsAtTokenBoundary(name, src) {
			return ""
		}
		text := strings.TrimSpace(name.Content(src))
		if strings.HasPrefix(text, "operator") &&
			(len(text) == len("operator") || !isIdentifierByte(text[len("operator")])) {
			return normalizeCPlusPlusOperatorName(text)
		}
		return text
	case "operator_name":
		// An operator spelled with PUNCTUATION never arrives here.
		// maskCPlusPlusOperatorCall rewrites `operator=(` to a same-width `op(`
		// before tree-sitter sees the file, so the parser reports an ordinary
		// identifier and the branch above reads the real spelling back out of
		// the unmasked source at that (unmoved) byte range.
		//
		// What is left is the operators spelled with a WORD --
		// `void* operator new(size_t)`, `void operator delete(void*)` and their
		// array forms -- which that regex cannot match, because it requires
		// punctuation between `operator` and the `(`. Nothing rewrites them, so
		// the node's own range still holds the real name. Discarding it dropped
		// every in-class allocation and deallocation member: no symbol to search
		// for, no CONTAINS edge, and no target for a call.
		if !cFamilyNameEndsAtTokenBoundary(name, src) {
			return ""
		}
		text := normalizeCPlusPlusOperatorName(name.Content(src))
		// A rewritten range would no longer read as an operator name. Report
		// nothing rather than a stand-in: a wrong name is worse than a missing
		// one, because it collides with every other symbol that shares it.
		if !strings.HasPrefix(text, "operator") ||
			(len(text) > len("operator") && isIdentifierByte(text[len("operator")])) {
			return ""
		}
		return text
	}
	return ""
}

func normalizeCPlusPlusOperatorName(text string) string {
	text = normalize(text)
	suffix := strings.TrimSpace(strings.TrimPrefix(text, "operator"))
	if suffix == "" {
		return "operator"
	}
	if isIdentifierByte(suffix[0]) {
		if strings.HasPrefix(suffix, "new") || strings.HasPrefix(suffix, "delete") {
			suffix = strings.NewReplacer(" ", "", "\t", "", "\r", "", "\n", "").Replace(suffix)
		}
		return "operator " + suffix
	}
	suffix = strings.NewReplacer(" ", "", "\t", "", "\r", "", "\n", "").Replace(suffix)
	return "operator" + suffix
}

// cPlusPlusMemberDeclarationEntities returns the method symbols an in-class C++
// declaration declares. It is where a header's interface lives: a class that
// declares its members and defines them out of line contributed no method
// symbols at all — nothing to search for, no CONTAINS edge, and nothing for a
// typed receiver to resolve a call to. The members are bodyless in exactly the
// sense the field means: the declaration is real (it is where the parameter
// types are written) but the out-of-line `Type::method` is the definition.
//
// This sits beside the walk rather than in entityFromNode because entityFromNode
// yields at most one entity per node, and `void Start(), Stop();` is one node
// declaring two methods.
func cPlusPlusMemberDeclarationEntities(node *sitter.Node, src []byte, language, scope string) []Entity {
	if language != "C++" || scope == "" {
		return nil
	}
	members := cPlusPlusMemberDeclarations(node, src)
	if len(members) == 0 {
		return nil
	}
	// A member function TEMPLATE is written `template<class T> T Get();`, and
	// the declaration node is only the part after the head. Everything the
	// symbol reports must come from the whole construct: reading the inner node
	// alone drops `template<...>` and its constraints from the signature, the
	// body hash and the source range, so an edit confined to the head produces
	// no entity change and two overloads separated only by their constraints
	// collapse onto one fingerprint.
	span := cPlusPlusDeclarationSpan(node)
	templateHead := ""
	if span != node && node.StartByte() > span.StartByte() && int(node.StartByte()) <= len(src) {
		templateHead = strings.TrimSpace(string(src[span.StartByte():node.StartByte()])) + " "
	}
	declarationSignature := signatureFromNode(span, src)
	// Everything before the first declarator is shared, including virtual,
	// static, constexpr, attributes and cv-qualified return types.
	sharedPrefix := ""
	declaratorCount := 0
	for i := 0; i < int(node.ChildCount()); i++ {
		if node.FieldNameForChild(i) == "declarator" {
			if declaratorCount == 0 {
				sharedPrefix = string(src[node.StartByte():node.Child(i).StartByte()])
			}
			declaratorCount++
		}
	}
	out := make([]Entity, 0, len(members))
	for _, member := range members {
		signature := declarationSignature
		if declaratorCount > 1 {
			// Several declarators share one declaration, so each method takes
			// its own declarator text. That keeps both method-method declarations
			// distinct and a mixed method-field sibling out of the method's
			// signature and body hash.
			signature = strings.Join(strings.Fields(templateHead+sharedPrefix+member.declarator.Content(src)), " ")
		}
		out = append(out, Entity{
			Kind:      "method",
			Name:      qualify(scope, member.name),
			Signature: signature,
			StartLine: int(span.StartPoint().Row) + 1,
			EndLine:   int(span.EndPoint().Row) + 1,
			// A bodyless declaration has no implementation body to hash. Use
			// this member's own signature so a sibling declarator in the same
			// field_declaration cannot make the unchanged method look edited.
			BodyHash:        hash(normalize(signature)),
			Fingerprint:     hash(normalize(signature)),
			bodyless:        true,
			cPlusPlusOwners: cPlusPlusDeclarationOwners(node, src, scope),
		})
		entity := &out[len(out)-1]
		// Read this member's own parameters, not the template constraint or
		// a sibling declarator's parameter list. The return type is shared.
		declarator := member.declarator
		for validNode(declarator) && declarator.Type() != "function_declarator" {
			next := declarator.ChildByFieldName("declarator")
			if !descendsStrictly(declarator, next) {
				break
			}
			declarator = next
		}
		if paramText, returnText, known := astSignatureTypeTexts(declarator, src); known {
			entity.paramTypeText = paramText
			entity.returnTypeText = returnText
			if typ := node.ChildByFieldName("type"); validNode(typ) {
				entity.returnTypeText = typ.Content(src)
			}
			entity.signatureTypesKnown = true
		}
		entity.parameterNames, entity.parameterNamesKnown = astParameterNames(declarator, src)
	}
	return out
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

// cPlusPlusDeclarationOwners returns lexical namespace/class owner patterns
// without changing graph-qualified names or IDs. Inline segments are optional.
func cPlusPlusDeclarationOwners(node *sitter.Node, src []byte, scope string) []string {
	type segment struct {
		name       string
		inlineable bool
	}
	immediate := shortEntityName(scope)
	parts := []segment{{name: immediate}}
	skippedImmediate := false
	for current := node.Parent(); validNode(current); current = current.Parent() {
		switch current.Type() {
		case "namespace_definition", "class_specifier", "struct_specifier":
		default:
			continue
		}
		name := current.ChildByFieldName("name")
		if !validNode(name) {
			continue
		}
		text := strings.TrimSpace(name.Content(src))
		if text == "" {
			continue
		}
		if !skippedImmediate && text == immediate {
			skippedImmediate = true
			continue
		}
		inlineable := false
		if current.Type() == "namespace_definition" {
			for i := 0; i < int(current.ChildCount()); i++ {
				if current.Child(i).Type() == "inline" {
					inlineable = true
					break
				}
			}
		}
		parts = append([]segment{{name: text, inlineable: inlineable}}, parts...)
	}
	encoded := make([]string, 0, len(parts))
	for _, part := range parts {
		name := part.name
		if part.inlineable {
			// Private marker consumed by signatureNamesQualifiedMethodPattern;
			// C++ identifiers cannot contain NUL, so it cannot collide with source.
			name = "\x00" + name
		}
		encoded = append(encoded, name)
	}
	return []string{strings.Join(encoded, "::")}
}

// cPlusPlusDeclarationSpan returns the node that spans a whole in-class
// declaration. For a member function template the class body holds a
// template_declaration and the declaration inside it is only the part after
// `template<...>`, so the template head, its parameters and any constraints sit
// OUTSIDE the declaration node. Every derived value — signature, body hash,
// start and end line — must be read from the wrapper, or the head is invisible
// to change detection and to signature-based disambiguation.
func cPlusPlusDeclarationSpan(node *sitter.Node) *sitter.Node {
	if parent := node.Parent(); validNode(parent) && parent.Type() == "template_declaration" {
		return parent
	}
	return node
}

// declarationWrapper returns the node that holds a declaration together with
// the syntax written in front of it, or the declaration itself. Two grammars
// put that syntax OUTSIDE the declaration node. tree-sitter-python nests a
// decorated function or class under a decorated_definition whose decorator
// children precede it. tree-sitter-cpp nests a template under one
// template_declaration per `template<...>` head, so a member template defined
// outside its class template (`template<class T> template<class U> ...`) has
// two, and the outermost is where the construct starts. A head counts only
// when cPlusPlusOwnTemplateHead finds nothing but that head between it and
// what it holds. Java, C# and Kotlin keep annotations and attributes inside
// the declaration node, so their range already starts at them.
func declarationWrapper(node *sitter.Node, language string, src []byte) *sitter.Node {
	switch language {
	case "Python":
		if parent := node.Parent(); validNode(parent) && parent.Type() == "decorated_definition" {
			return parent
		}
	case "C++":
		for parent := node.Parent(); validNode(parent) && parent.Type() == "template_declaration"; parent = parent.Parent() {
			if !cPlusPlusOwnTemplateHead(parent, node, src) {
				break
			}
			node = parent
		}
	}
	return node
}

// cPlusPlusOwnTemplateHead reports whether outer, a template_declaration
// holding inner (the declaration, or the template_declaration of its next
// head), is a head written for inner. tree-sitter parses the MASKED source, and
// the C++ masking blanks a line such as `const _Tp* addressof(const _Tp&&) =
// delete;` but leaves the `template<typename _Tp>` above it, which then parses
// as a head of whatever follows. The blanked declaration is still in the
// unmasked source between that head and what follows, and a declaration ends
// in `;` or holds a body, so a head counts unless that text has `;`, `{` or
// `}` outside the head's own parameter list, requires clause and comments.
// Other masked text there, such as `__attribute__((__always_inline__))`,
// `#if` lines or `_GLIBCXX_NODISCARD`, belongs to the declaration and keeps the
// head.
func cPlusPlusOwnTemplateHead(outer, inner *sitter.Node, src []byte) bool {
	pos := int(outer.StartByte())
	for i := 0; i < int(outer.NamedChildCount()); i++ {
		child := outer.NamedChild(i)
		if int(child.StartByte()) >= int(inner.StartByte()) {
			break
		}
		switch child.Type() {
		case "template_parameter_list", "requires_clause", "comment":
			if !cPlusPlusHeadGap(src, pos, int(child.StartByte())) {
				return false
			}
			pos = int(child.EndByte())
		}
		// Any other child, such as an ERROR around an unexpanded macro, stays
		// in the text the next gap check reads.
	}
	return cPlusPlusHeadGap(src, pos, int(inner.StartByte()))
}

// cPlusPlusHeadGap reports whether src[start:end] holds no end or body of a
// declaration.
func cPlusPlusHeadGap(src []byte, start, end int) bool {
	if start < 0 || end > len(src) || start > end {
		return false
	}
	return !strings.ContainsAny(string(src[start:end]), ";{}")
}

// extendEntityToDeclarationWrapper starts an entity at its declarationWrapper,
// so the decorators or template heads in front of it are part of its source:
// the lines search prints and marks [complete], and the body hash change
// detection compares. Search tells an agent a [complete] body needs no
// re-read, and without this a decorated function's body arrived without the
// decorators that change what it does. The signature, the name line and the
// end stay as the declaration node gave them, so a symbol keeps its compound
// key and its signature suffix.
//
// The relations stay as the declaration node gave them too. declarationLine
// and sourceStartByte keep the declaration's own start, and the relation scans
// read from there (relationStartLine), so a decorator's calls still belong to
// the module, resolved through the module's imports, and a decorator argument
// spelled like a parameter is not read as the function forwarding it.
//
// The fingerprint combines the wrapper text with the fingerprint the
// declaration already had, rather than being recomputed over the whole block.
// Rename detection relies on a fingerprint without the symbol's name, and
// entityFingerprintSource leaves the name out by dropping the block's first
// line: over the whole block that line is a decorator or a template head, so
// the name would stay in and a renamed decorated function would read as one
// removed and one added.
func extendEntityToDeclarationWrapper(entity *Entity, node *sitter.Node, language string, src []byte) {
	wrapper := declarationWrapper(node, language, src)
	if wrapper == node {
		return
	}
	start, end := int(wrapper.StartByte()), entity.sourceEndByte
	if start < 0 || start >= entity.sourceStartByte || end <= start || end > len(src) {
		return
	}
	prefix := string(src[start:entity.sourceStartByte])
	entity.declarationLine = entity.StartLine
	entity.StartLine = int(wrapper.StartPoint().Row) + 1
	entity.BodyHash = hash(normalize(string(src[start:end])))
	entity.Fingerprint = hash(normalize(prefix) + "\x00" + entity.Fingerprint)
}

// cFamilyNameEndsAtTokenBoundary reports whether a name node's range still ends
// at a token boundary in the ENTITY source. The C++ masks rewrite constructs
// tree-sitter cannot parse into same-length stand-ins before parsing
// (`operator=(` becomes `op(`), while entity text is read back from the
// unmasked file. Where a mask shortened an identifier the two disagree: the
// node covers `op` and the file has `operator=`, so the name read back is a
// prefix of a longer token. Rejecting that is what keeps a masked construct
// from being named after an arbitrary slice of itself — and, because every
// masked operator shortens to the same stand-in, from putting two members of
// one class under one name.
func cFamilyNameEndsAtTokenBoundary(name *sitter.Node, src []byte) bool {
	isIdent := func(b byte) bool {
		return b == '_' || ('0' <= b && b <= '9') || ('a' <= b && b <= 'z') || ('A' <= b && b <= 'Z')
	}
	end := int(name.EndByte())
	if end > 0 && end < len(src) && isIdent(src[end]) && isIdent(src[end-1]) {
		return false
	}
	start := int(name.StartByte())
	if start > 0 && start < len(src) && isIdent(src[start]) && isIdent(src[start-1]) {
		return false
	}
	return true
}

// cFamilyMemberDeclaratorName unwraps the pointer/reference/array declarator
// chain of a C-family data member down to the declared name, stopping at a
// function declarator: `int (*handler)(int)` is a function-pointer member and
// names `handler`, but `int Add(int)` is a method declaration and names nothing
// here.
//
// The walk is bounded by the parse tree, not by a step budget. Every step moves
// to a node whose byte range is strictly inside the current one, and a parse
// tree is finite, so the loop terminates on any input; a fixed budget would
// instead drop a member whose declarator merely nests deeper than the number
// picked (`int ********deep;` is eight nested pointer_declarators). The
// containment check is what makes that guarantee explicit: a step that fails to
// narrow the range is not progress, and gives up rather than spinning.
func cFamilyMemberDeclaratorName(node *sitter.Node, src []byte) string {
	for validNode(node) {
		var next *sitter.Node
		switch node.Type() {
		case "field_identifier", "identifier":
			return strings.TrimSpace(node.Content(src))
		case "pointer_declarator", "array_declarator", "parenthesized_declarator", "reference_declarator":
			// Parens holding a nested function_declarator are the return type of
			// a METHOD (`int (*Factory())(double);`), not the name of a
			// function-POINTER member (`int (*handler_)(int);`). The
			// field_identifier fallback below reaches the same name in both
			// shapes, so without this the one construct would enter the graph
			// twice, as a field here and as a method from the declaration pass.
			if node.Type() == "parenthesized_declarator" && validNode(firstDescendantOfType(node, "function_declarator")) {
				return ""
			}
			next = node.ChildByFieldName("declarator")
			if !validNode(next) {
				next = firstChildDeclarator(node)
			}
		case "function_declarator":
			// A function-pointer member: the name is inside the parens. A plain
			// function declarator is a method declaration and names nothing.
			//
			// Parentheses alone do not make it data. C++ lets a method name be
			// parenthesized -- `virtual int (Run)() = 0;` -- and that shape
			// reaches an identifier inside parens exactly like a function
			// pointer does, so accepting every parenthesized inner declarator
			// reclassified those methods as fields and removed the callable
			// from method and call-resolution output entirely. What makes it a
			// pointer-to-function is the POINTER: `(*callback)(int)` wraps a
			// pointer_declarator, `(Run)()` wraps the bare name.
			inner := node.ChildByFieldName("declarator")
			if !validNode(inner) || inner.Type() != "parenthesized_declarator" {
				return ""
			}
			if !parenthesizedDeclaratorIsIndirect(inner) {
				return ""
			}
			next = inner
		default:
			return ""
		}
		if !descendsStrictly(node, next) {
			return ""
		}
		node = next
	}
	return ""
}

// parenthesizedDeclaratorIsIndirect reports whether a parenthesized declarator
// wraps a pointer or reference, which is what separates a function-pointer
// member (`void (*callback)(int)`) from a method whose name merely carries
// parentheses (`virtual int (Run)() = 0`). Both reach an identifier inside
// parens; only the first declares data.
func parenthesizedDeclaratorIsIndirect(node *sitter.Node) bool {
	if !validNode(node) {
		return false
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		switch node.NamedChild(i).Type() {
		case "pointer_declarator", "reference_declarator":
			return true
		}
	}
	return false
}

// firstChildDeclarator returns the declarator a wrapping declarator encloses,
// for the shapes tree-sitter-c/cpp leave unlabelled: `parenthesized_declarator`
// and `reference_declarator` hold their inner declarator as a plain child, with
// no `declarator` field to ask for.
//
// Only a DIRECT child counts. Reaching for the first field_identifier anywhere
// below instead steps over a nested function_declarator, and with it the rule
// that a plain function declarator names no data: `virtual int &Get() = 0;`
// would name `Get` and file a pure virtual method as a data member.
func firstChildDeclarator(node *sitter.Node) *sitter.Node {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		switch child := node.NamedChild(i); child.Type() {
		case "field_identifier", "identifier",
			"pointer_declarator", "array_declarator", "reference_declarator",
			"parenthesized_declarator", "function_declarator":
			return child
		}
	}
	return nil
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

func variableDeclaratorName(node *sitter.Node, src []byte) string {
	if name := node.ChildByFieldName("name"); validNode(name) {
		return name.Content(src)
	}
	return firstChildOfType(node, src, "identifier", "field_identifier")
}

func firstChildOfType(node *sitter.Node, src []byte, types ...string) string {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		for _, t := range types {
			if child.Type() == t {
				return child.Content(src)
			}
		}
	}
	return ""
}

// fieldTypeText returns the field's type text when the grammar exposes it,
// best-effort (signature/type text is optional metadata).
func fieldTypeText(node *sitter.Node, src []byte) string {
	if typeNode := node.ChildByFieldName("type"); validNode(typeNode) {
		return strings.TrimSpace(typeNode.Content(src))
	}
	// C# field_declaration nests the type under variable_declaration; Kotlin
	// property_declaration nests the declared type there too, as the sibling of
	// the name (`val listener: Listener` -> variable_declaration
	// [simple_identifier, user_type]).
	for i := 0; i < int(node.NamedChildCount()); i++ {
		if child := node.NamedChild(i); child.Type() == "variable_declaration" {
			if typeNode := child.ChildByFieldName("type"); validNode(typeNode) {
				return strings.TrimSpace(typeNode.Content(src))
			}
			for j := 0; j < int(child.NamedChildCount()); j++ {
				switch typeNode := child.NamedChild(j); typeNode.Type() {
				case "user_type", "nullable_type":
					return strings.TrimSpace(typeNode.Content(src))
				}
			}
		}
	}
	// tree-sitter-swift property_declaration carries the declared type in a
	// type_annotation child (`var fileio: FileIO { ... }`); its named child is
	// the type node. Without this, Swift field symbols carry no type text, so
	// property-chain receiver typing has no cross-file source. No other
	// routed grammar puts a type_annotation directly under a field node, so
	// the fallback stays inert elsewhere.
	if ann := firstNamedChildOfType(node, "type_annotation"); validNode(ann) && ann.NamedChildCount() > 0 {
		return strings.TrimSpace(ann.NamedChild(0).Content(src))
	}
	return ""
}

var kotlinClassDeclarationRe = regexp.MustCompile(`(?m)\b(?:data\s+)?class\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(`)
var kotlinPrimaryConstructorPropertyRe = regexp.MustCompile(`\b(?:val|var)\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^=]+)`)

func kotlinPrimaryConstructorFieldEntities(content string) []Entity {
	var entities []Entity
	seen := map[string]bool{}
	for _, loc := range kotlinClassDeclarationRe.FindAllStringSubmatchIndex(content, -1) {
		if len(loc) < 4 {
			continue
		}
		className := content[loc[2]:loc[3]]
		open := strings.LastIndex(content[loc[0]:loc[1]], "(")
		if open < 0 {
			continue
		}
		open += loc[0]
		close := matchingDelimiterOffset(content, open, '(', ')')
		if close < 0 {
			continue
		}
		params := content[open+1 : close]
		for _, param := range splitTopLevelCommaSpans(params) {
			text := strings.TrimSpace(param.Text)
			match := kotlinPrimaryConstructorPropertyRe.FindStringSubmatch(text)
			if match == nil {
				continue
			}
			name := match[1]
			typeText := strings.TrimSpace(match[2])
			if idx := strings.Index(typeText, "="); idx >= 0 {
				typeText = strings.TrimSpace(typeText[:idx])
			}
			typeText = strings.TrimSpace(strings.TrimRight(typeText, ","))
			qualifiedName := qualify(className, name)
			if seen[qualifiedName] {
				continue
			}
			seen[qualifiedName] = true
			start := open + 1 + param.Start
			end := open + 1 + param.End
			signature := name
			if typeText != "" {
				signature = name + " " + typeText
			}
			block := content[start:end]
			entities = append(entities, Entity{
				Kind:        "field",
				Name:        qualifiedName,
				Signature:   signature,
				StartLine:   countLinesBefore(content, start) + 1,
				EndLine:     countLinesBefore(content, end) + 1,
				BodyHash:    hash(normalize(block)),
				Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: qualifiedName, Signature: signature}, block))),
			})
		}
	}
	return entities
}

type commaSpan struct {
	Text       string
	Start, End int
}

func splitTopLevelCommaSpans(value string) []commaSpan {
	var spans []commaSpan
	start := 0
	depth := 0
	inString := byte(0)
	escaped := false
	for i := 0; i < len(value); i++ {
		ch := value[i]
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
		case '(', '[', '{', '<':
			depth++
		case ')', ']', '}', '>':
			if depth > 0 {
				depth--
			}
		case ',':
			if depth == 0 {
				spans = append(spans, commaSpan{Text: value[start:i], Start: start, End: i})
				start = i + 1
			}
		}
	}
	if start <= len(value) {
		spans = append(spans, commaSpan{Text: value[start:], Start: start, End: len(value)})
	}
	return spans
}

// pythonOverloadStub reports whether a Python function_definition is decorated
// with @typing.overload (in any alias: `@overload`, `@t.overload`,
// `@typing.overload`). tree-sitter-python nests a decorated function under a
// `decorated_definition` whose `decorator` children precede the definition.
func pythonOverloadStub(node *sitter.Node, src []byte) bool {
	parent := node.Parent()
	if !validNode(parent) || parent.Type() != "decorated_definition" {
		return false
	}
	for i := 0; i < int(parent.NamedChildCount()); i++ {
		c := parent.NamedChild(i)
		if !validNode(c) || c.Type() != "decorator" {
			continue
		}
		name := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(c.Content(src)), "@"))
		if idx := strings.IndexAny(name, "(\t "); idx >= 0 {
			name = name[:idx] // drop any call args, e.g. @overload(...)
		}
		if dot := strings.LastIndex(name, "."); dot >= 0 {
			name = name[dot+1:] // last dotted component: t.overload -> overload
		}
		if name == "overload" {
			return true
		}
	}
	return false
}

func entityFromNode(ctx context.Context, node *sitter.Node, src []byte, language, scope string) (Entity, bool) {
	var kind string
	var name string
	// bodyless: this declaration declares a callable without defining it (see
	// Entity.bodyless). Set only where the grammar guarantees no body — a
	// TypeScript overload signature or ambient declaration — never for a Dart
	// declaration head, whose body is a sibling node the walk re-attaches below.
	var bodyless bool
	switch node.Type() {
	case "class", "class_definition", "class_declaration", "class_specifier", "mixin_declaration",
		"abstract_class_declaration":
		// tree-sitter-typescript emits a distinct node type for `abstract class X`.
		// Without this case the class symbol is dropped and — because scope flows
		// from the class kind — its methods are never qualified under it (empty
		// container_id), so this/self call resolution can't fire for them.
		//
		// tree-sitter-objc reuses `class_declaration` for `@class Foo;` forward
		// declarations (headers are full of them); the class symbol comes from
		// class_interface / class_implementation, so forward decls are skipped.
		if language == "Objective-C" && node.Type() == "class_declaration" {
			return Entity{}, false
		}
		// tree-sitter-swift reuses `class_declaration` for `extension Foo { ... }`
		// blocks. An extension declares no new type — emitting it produced a
		// duplicate class symbol per extension (same name as the primary
		// struct/class), which forced #sig-suffixed IDs, pointed members'
		// container_id at the extension instead of the real type, and broke the
		// "globally unique name" gate in call resolution for every extended type.
		// The extension is a pure scope: walkEntitiesScoped qualifies its members
		// under the extended type name (see the swiftExtensionTypeName hook).
		if language == "Swift" && swiftExtensionDeclaration(node) {
			return Entity{}, false
		}
		kind = "class"
		name = nodeName(node, src)
	case "abstract_method_signature":
		// TypeScript abstract classes declare callable members without bodies.
		// They remain real compiler-resolved call targets (`this.method()` binds
		// to the abstract declaration), so preserve them as method symbols. Plain
		// interface method_signature nodes stay inventory-only below.
		if language != "TypeScript" {
			return Entity{}, false
		}
		kind = "method"
		name = nodeName(node, src)
		if scope != "" {
			name = qualify(scope, name)
		}
	case "method_signature", "getter_signature", "setter_signature":
		// tree-sitter-typescript emits `method_signature` both for an OVERLOAD
		// declaration inside a class body (`over(a: string): void` immediately
		// preceding the implementing `method_definition`) and for interface /
		// type-literal members. A class-body signature is a real declaration of
		// real code — it is where the parameter types and generics of an
		// overloaded method live — so it gets its own symbol, exactly like the
		// `abstract_method_signature` case above. Interface and type-literal
		// members stay inventory-only: they declare a contract, not a definition,
		// so emitting them makes every `x.m()` call name-resolvable to a bodyless
		// interface member. That is not hypothetical — extending this case to
		// interface_body/object_type members fabricates a CALLS edge in
		// TestTypeScriptNamespaceCallSkipsParameterReceiverRoots, where a
		// parameter named `B` shadows a namespace and `B.parse()` then binds to
		// `Client.parse` instead of resolving to nothing.
		if language == "TypeScript" {
			if node.Type() != "method_signature" || !typeScriptClassBodySignature(node) {
				return Entity{}, false
			}
			kind = "method"
			bodyless = true
			name = nodeName(node, src)
			if scope != "" {
				name = qualify(scope, name)
			}
			break
		}
		// Dart class members (declaration head; body is a sibling node). Gated to
		// Dart because `method_signature` also denotes TypeScript interface
		// members, where extracting them as methods would change TS behavior.
		if language != "Dart" {
			return Entity{}, false
		}
		// A method_signature wrapping a function/getter/setter signature is just
		// packaging: the walk extracts the inner signature (whose name node is the
		// member name), while nodeName on the wrapper picks the first identifier —
		// the return type (`Future<Response> head(...)` -> a bogus "Future" method).
		if node.Type() == "method_signature" && validNode(dartInnerSignature(node)) {
			return Entity{}, false
		}
		kind = "method"
		name = nodeName(node, src)
		if scope != "" {
			name = qualify(scope, name)
		}
	case "function_signature":
		// tree-sitter-typescript emits `function_signature` for every BODYLESS
		// function declaration: a TypeScript OVERLOAD signature and an ambient
		// `declare function`. Both are top-level declarations of the module's
		// public surface, and an overload set is where the parameter types and
		// generics live — the implementation's own signature is usually the
		// erased `(source: any, ...)` catch-all. Dropping them made a file like
		// vue's renderList.ts (five overloads + one implementation) expose a
		// single symbol covering only the implementation's lines, so the typed
		// half of the file was invisible to search and no query phrased in terms
		// of the declared types could retrieve it.
		if language == "TypeScript" {
			kind = "function"
			bodyless = true
			name = nodeName(node, src)
			if scope != "" {
				kind = "method"
				name = qualify(scope, name)
			}
			break
		}
		// Dart top-level / local function declaration head. Gated to Dart because
		// `function_signature` also denotes TypeScript ambient declarations.
		if language != "Dart" {
			return Entity{}, false
		}
		kind = "function"
		name = nodeName(node, src)
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	case "subroutine_declaration_statement":
		// Perl `sub name { ... }` (name field is a bareword). Gated to Perl so
		// the generic extraction of other languages is unchanged. Perl subs are
		// plain functions regardless of the enclosing package (packages are
		// namespaces, not classes), so the kind stays "function"; a sub inside a
		// `package Name { ... }` block is qualified under that package's scope.
		if language != "Perl" {
			return Entity{}, false
		}
		kind = "function"
		name = nodeName(node, src)
		if scope != "" {
			name = qualify(scope, name)
		}
	case "package_statement":
		// Perl `package Name;` / `package Name { ... }` namespace declaration
		// (name field is a package node such as Mojo::Util).
		if language != "Perl" {
			return Entity{}, false
		}
		kind = "module"
		name = nodeName(node, src)
	case "function", "bind":
		// Haskell function equations (`f x = …`) and simple variable bindings
		// (`f = …`). Gated to Haskell because the node types are generic words
		// other grammars could reuse. A multi-equation definition parses as one
		// `function` node per equation; only the first consecutive equation of a
		// name emits, so each top-level name yields a single symbol.
		if language != "Haskell" {
			return Entity{}, false
		}
		name = haskellBindingName(node, src)
		if name == "" {
			// Pattern bindings (`(a, b) = …`) have no single LHS name.
			return Entity{}, false
		}
		if prev := haskellPrevDeclSibling(node); validNode(prev) &&
			(prev.Type() == "function" || prev.Type() == "bind") &&
			haskellBindingName(prev, src) == name {
			return Entity{}, false // later equation of the same binding
		}
		kind = "function"
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	case "signature":
		// Haskell type signature (`f :: …`). It only carries the symbol when no
		// binding follows (e.g. a class method without a default implementation);
		// otherwise the binding right after it emits, avoiding duplicates. Gated
		// to Haskell: `function` type arrows nest inside signatures too, but they
		// have no name field so haskellBindingName rejects them above.
		if language != "Haskell" {
			return Entity{}, false
		}
		name = haskellBindingName(node, src)
		if name == "" {
			return Entity{}, false
		}
		if next := haskellNextDeclSibling(node); validNode(next) &&
			(next.Type() == "function" || next.Type() == "bind") &&
			haskellBindingName(next, src) == name {
			return Entity{}, false // the binding itself emits the symbol
		}
		kind = "function"
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	case "data_type", "newtype", "type_synomym":
		// Haskell `data`/`newtype`/`type` declarations ("type_synomym" is the
		// grammar's spelling). Gated to Haskell so the generic node names cannot
		// leak into other grammars.
		if language != "Haskell" {
			return Entity{}, false
		}
		kind = "type"
		name = nodeName(node, src)
	case "fun_decl":
		// Erlang function definition form (`name(Args) -> Body.`). Gated to
		// Erlang and handled by a dedicated builder because tree-sitter-erlang
		// parses each clause of a multi-clause function as its own fun_decl form,
		// so consecutive same-name/arity clauses fold into one function symbol.
		if language != "Erlang" {
			return Entity{}, false
		}
		return erlangFunDeclEntity(node, src)
	case "module_attribute":
		// Erlang `-module(name).` attribute names the compilation unit.
		if language != "Erlang" {
			return Entity{}, false
		}
		kind = "module"
		name = nodeName(node, src)
	case "record_decl":
		// Erlang `-record(name, {...}).` — the language's struct-like form.
		if language != "Erlang" {
			return Entity{}, false
		}
		kind = "struct"
		name = nodeName(node, src)
	case "named_module", "module_defn":
		// F# module declarations: `module A.B.C` heading a file (named_module) or
		// a nested `module Name =` block (module_defn). Gated to F# per the
		// language-promotion pattern so no other grammar's node types shift.
		if language != "F#" {
			return Entity{}, false
		}
		kind = "module"
		name = fsharpModuleName(node, src)
	case "function_or_value_defn":
		// F# `let` binding: a binding with a parameter list is a function; a bare
		// value binding is a variable (only surfaced outside function bodies, so
		// the pervasive function-local `let x = ...` stays out of the symbol set).
		if language != "F#" {
			return Entity{}, false
		}
		kind, name = fsharpLetBinding(node, src)
		if kind == "" {
			return Entity{}, false
		}
	case "member_defn":
		// F# type member (`member this.Name ...`, `static member`, `member val`,
		// `abstract member`), qualified under the enclosing type via scope.
		if language != "F#" {
			return Entity{}, false
		}
		kind = "method"
		name = fsharpMemberName(node, src)
		if scope != "" {
			name = qualify(scope, name)
		}
	case "module_definition":
		kind = "module"
		name = nodeName(node, src)
	case "module":
		// Ruby `module Name ... end` (tree-sitter-ruby's node type; the name
		// field is a constant). Modules are namespaces/mixins on par with
		// classes, and "module" scopes children, so nested methods qualify under
		// the module name. Gated to Ruby because the bare node type is a word
		// other grammars could reuse.
		if language != "Ruby" {
			return Entity{}, false
		}
		kind = "module"
		name = nodeName(node, src)
	case "binary_operator":
		// R defines functions by assignment: `name <- function(args) ...` is a
		// binary_operator whose value side is a function_definition. Gated to R
		// so languages whose grammars also emit binary_operator nodes are
		// unchanged.
		if language != "R" {
			return Entity{}, false
		}
		var ok bool
		kind, name, ok = rAssignmentEntity(node, src, scope)
		if !ok {
			return Entity{}, false
		}
	case "function_definition":
		// In R, function_definition is anonymous — the name lives on the
		// enclosing assignment (the binary_operator case above); extracting
		// here would invent a name from the first parameter.
		if language == "R" {
			return Entity{}, false
		}
		// Julia long-form `function name(args) ... end`. The name needs the
		// signature walk instead of generic nodeName: a qualified extension
		// method (`function Base.show(io, x)`) must keep its dotted path (the
		// generic descent would stop at "Base"), and a callable-object
		// definition (`function (obj::T)(x)`) binds no name at all.
		if language == "Julia" {
			kind = "function"
			name = juliaDefinitionName(firstNamedChildOfType(node, "signature"), src)
			if name == "" {
				return Entity{}, false
			}
			if scope != "" && !strings.Contains(name, ".") {
				kind = "method"
				name = qualify(scope, name)
			}
			break
		}
		// A @typing.overload-decorated def is a type-only stub, not a real
		// definition (replaced at runtime by the implementation of the same
		// name), so it must not be emitted as its own symbol — the impl carries
		// the symbol.
		if pythonOverloadStub(node, src) {
			return Entity{}, false
		}
		// tree-sitter-cpp parses an in-class data member with an initialiser
		// (`int total_ = 0;`) as a function_definition whose "body" is a
		// pure_virtual_clause — `= 0` is the pure-virtual marker, and the
		// grammar cannot tell the two apart. Extracted as-is it produced a
		// METHOD named after a data member, with the member's declaration as
		// its signature, which then joined the class's method inventory and
		// competed for receiver call resolution.
		if language == "C++" && scope != "" {
			if member := cPlusPlusInitialisedMemberName(node, src); member != "" {
				return Entity{
					Kind:        "field",
					Name:        qualify(scope, member),
					Signature:   signatureFromNode(node, src),
					StartLine:   int(node.StartPoint().Row) + 1,
					EndLine:     int(node.EndPoint().Row) + 1,
					BodyHash:    hash(normalize(node.Content(src))),
					Fingerprint: hash(normalize(signatureFromNode(node, src))),
				}, true
			}
		}
		kind = "function"
		name = nodeName(node, src)
		if language == "Objective-C" || language == "C" || language == "C++" {
			// A C-family function routinely returns a named type
			// (`CURLcode curl_easy_perform(...)`, `static NSString * Escape(...)`
			// in a .m file, `std::string Config::name() const`), whose
			// type_identifier is the first name node in pre-order, so nodeName
			// would misname the function after its return type — collapsing
			// every `std::string`-returning function in a repo onto the single
			// name `string`. Take the declared name from the declarator field
			// instead.
			if declared := cFamilyDeclaratorName(node, src); declared != "" {
				name = declared
			}
		}
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	case "macro_definition":
		// Julia `macro name(args) ... end`. The kind vocabulary has no macro
		// kind, so macros join the callable inventory as functions. Gated to
		// Julia because tree-sitter-rust also emits `macro_definition` (for
		// `macro_rules!`), which stays unextracted.
		if language != "Julia" {
			return Entity{}, false
		}
		kind = "function"
		name = juliaDefinitionName(firstNamedChildOfType(node, "signature"), src)
		if name == "" {
			return Entity{}, false
		}
		if scope != "" && !strings.Contains(name, ".") {
			kind = "method"
			name = qualify(scope, name)
		}
	case "struct_definition":
		// Julia `struct Name ... end` / `mutable struct Name ... end`. The name
		// is the first identifier of the type head, past type parameters and the
		// `<:` supertype clause. Gated to Julia so the node type cannot leak
		// into other grammars.
		if language != "Julia" {
			return Entity{}, false
		}
		kind = "struct"
		name = nodeName(node, src)
	case "abstract_definition", "primitive_definition":
		// Julia `abstract type Name end` / `primitive type Name N end`.
		if language != "Julia" {
			return Entity{}, false
		}
		kind = "type"
		name = nodeName(node, src)
	case "assignment":
		// Julia short-form function definition `name(args) = expr` — an
		// assignment whose left-hand side is a call. Plain assignments
		// (variable bindings, tuple destructuring, indexed stores) bind no
		// callable and stay unextracted, as do assignment nodes in every other
		// language.
		if language != "Julia" {
			return Entity{}, false
		}
		name = juliaDefinitionName(node.NamedChild(0), src)
		if name == "" {
			return Entity{}, false
		}
		kind = "function"
		if scope != "" && !strings.Contains(name, ".") {
			kind = "method"
			name = qualify(scope, name)
		}
	case "function_declaration", "function_item":
		kind = "function"
		name = nodeName(node, src)
		if language == "Kotlin" {
			// tree-sitter-kotlin has no name field on function_declaration, and on
			// an extension function (`fun Call<T>.awaitResponse()`) the receiver
			// type precedes the name, so nodeName's pre-order descent latches onto
			// the receiver's type_identifier ("Call") instead of the function
			// name. The function's own name is always the direct simple_identifier
			// child (the receiver's identifiers sit inside a user_type subtree).
			if id := firstNamedChildOfType(node, "simple_identifier"); validNode(id) {
				name = strings.TrimSpace(id.Content(src))
			}
		}
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	case "function_signature_item":
		kind = "function"
		name = nodeName(node, src)
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	case "method_elem", "method_spec":
		// A Go interface method requirement (`Disconnect() error` inside
		// `type Communicator interface { ... }`; `method_elem` in current
		// tree-sitter-go, `method_spec` in older grammars). Without a symbol for
		// it, a call through an interface-typed receiver has nothing to bind to,
		// so the interface is a dead end in the call graph: terraform's
		// communicator.Communicator had ZERO incoming CALLS even though every
		// provisioner drives its remote work through it.
		//
		// The declaration is only a member when it is scoped under its interface;
		// an unscoped method_elem (a generic constraint written inline) declares
		// nothing addressable and stays unextracted.
		if language != "Go" || scope == "" {
			return Entity{}, false
		}
		name = firstChildOfType(node, src, "field_identifier")
		if name == "" {
			return Entity{}, false
		}
		kind = "method"
		name = qualify(scope, name)
	case "method_declaration":
		// An Objective-C method_declaration is a prototype in an @interface /
		// category head; the @implementation's method_definition carries the
		// symbol. It also has no name field, so nodeName's descent would latch
		// onto the return type instead of the selector.
		if language == "Objective-C" {
			return Entity{}, false
		}
		kind = "method"
		name = nodeName(node, src)
		if receiver := goReceiverName(node, src); receiver != "" {
			name = qualify(receiver, name)
		} else if scope != "" {
			name = qualify(scope, name)
		}
	case "method_definition":
		kind = "method"
		if language == "Objective-C" {
			// tree-sitter-objc has no name field on method_definition; the
			// selector's segments are bare identifier children following the
			// return method_type, so nodeName's pre-order descent would return
			// the return type. Use the first selector segment (colon-free),
			// e.g. `initWithBaseURL:sessionConfiguration:` -> initWithBaseURL.
			name = objcSelectorName(node, src)
		} else {
			name = nodeName(node, src)
		}
		if scope != "" {
			name = qualify(scope, name)
		}
	case "class_interface", "class_implementation":
		// Objective-C @interface / @implementation (node types unique to
		// tree-sitter-objc). Both declare the class; the first identifier child
		// is the class name (a category `@interface Foo (Bar)` still names Foo).
		kind = "class"
		name = nodeName(node, src)
	case "protocol_declaration":
		// Objective-C `@protocol Foo <NSObject> ... @end` (the first identifier
		// child is the protocol name) and Swift `protocol Foo { ... }` — both
		// grammars emit this node type. ObjC protocols are its interface
		// analogue; Swift protocols keep their own kind (regression: an
		// ObjC-only gate here silently dropped every Swift protocol). Forward
		// declarations (`@protocol Foo;`) are a distinct
		// protocol_forward_declaration node and stay unextracted.
		switch language {
		case "Objective-C":
			kind = "interface"
		case "Swift":
			kind = "protocol"
		default:
			return Entity{}, false
		}
		name = nodeName(node, src)
	// `singleton_method` is Ruby's `def self.name` — the language's associated
	// function (constructors and factories live there: `Edit.deletion(a, b)`).
	// It had no case, so the whole static surface of every Ruby class was
	// missing from the graph, and "what can I call on Edit?" could not be
	// answered even though the instance methods were joined correctly.
	case "method", "singleton_method":
		kind = "function"
		name = nodeName(node, src)
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	case "type_definition", "type_spec", "type_alias_declaration":
		kind = "type"
		if language == "F#" {
			// The declared name lives on the type_name node of the concrete
			// *_type_defn child; the generic name descent would instead latch onto
			// a leading attribute ([<CustomEquality>] type SemVerInfo -> "CustomEquality").
			name = fsharpTypeName(node, src)
		} else if cFamilyTypedefLanguage(language) && node.Type() == "type_definition" {
			// Objective-C belongs here with C and C++: its grammar is a C
			// superset and emits the same type_definition node. Left out of
			// this branch it fell through to nodeName, which finds no `name`
			// field on a typedef and descends to the first identifier in
			// pre-order — the SOURCE of the alias, never the alias. So every
			// Objective-C typedef was published under the wrong name:
			// `typedef struct {int v;} A, B;` became `type:v` (a field),
			// `typedef struct Node {int q;} NodeAlias;` became `type:Node`
			// (the tag), `typedef enum {RED, GREEN} Color;` became `type:RED`
			// (an enum constant), and `typedef NSInteger MyInt;` became
			// `type:NSInteger` — a phantom definition of a framework type this
			// file does not define, while `MyInt` was not a symbol at all.
			if alias := cFamilyTypedefAliasName(node, src); alias != "" {
				name = alias
			} else {
				name = nodeName(node, src)
			}
		} else {
			name = nodeName(node, src)
		}
	case "interface_declaration", "interface_definition":
		kind = "interface"
		name = nodeName(node, src)
	case "record_declaration":
		// C# `record` / `record struct` and Java `record` types. Without this
		// case a record is invisible: no type symbol, and its
		// properties/methods get no container (dropping e.g. every EF Core
		// `*Dependencies` parameter object), so property-typed receiver calls
		// through a record can never resolve. For Java the same hole orphaned
		// every record accessor as a bare, container-less method name.
		if language != "C#" && language != "Java" {
			return Entity{}, false
		}
		kind = "class"
		name = nodeName(node, src)
	// Java `annotation_type_declaration` (`@interface Foo`) is NOT extracted by
	// this frozen Go engine. It is a declaration with no executable body whose
	// name is the noun the issue prose repeats ("@NonNull on a primitive array
	// field isn't working"); on a 43-instance Java locate measurement, ranking
	// it took rank 1 from the fix site on 6 instances (lombok's marker files)
	// and improved none. The maintained Rust engine does emit it, as kind
	// "annotation", so `@NonNull` relates to it for def, neighbors and impact.
	// Search guarantees the measured ranking cannot move: searchRankedView
	// (search_excluded.go) removes the kind and every relation touching it
	// before candidates, preselection, expansion or counts see the graph, and
	// TestQueryRanksAsIfAnnotationTypesWereAbsent pins query output against
	// the build that emitted no annotation type.
	case "constructor_declaration", "compact_constructor_declaration":
		// Java constructors had no case at all, so a constructor was not a
		// symbol: it could not be located by search, it had no container, and
		// the graph reported the enclosing class as the tightest symbol around
		// a constructor fix site. A constructor is a callable member, so it
		// emits the canonical `method` kind (overloaded constructors are
		// separated by the signature-hash id like any other overload set).
		// Gated to Java so other grammars sharing the node type keep their
		// existing behavior.
		if language != "Java" {
			return Entity{}, false
		}
		kind = "method"
		name = nodeName(node, src)
		if scope != "" {
			name = qualify(scope, name)
		}
	case "enum_constant":
		// A Java enum constant with a class body (`IDENTITY { @Override String
		// translateName(Field f) {...} }`) is a singleton subclass, and its
		// body is a frequent fix site. Emitting it as a container gives those
		// members a real parent (`FieldNamingPolicy.IDENTITY.translateName`)
		// instead of attributing them to the enclosing type. Constants without
		// a body carry no code of their own and are left to the enum's symbol,
		// so large constant tables do not flood the snapshot.
		if language != "Java" || !validNode(node.ChildByFieldName("body")) {
			return Entity{}, false
		}
		kind = "class"
		name = nodeName(node, src)
		if scope != "" {
			name = qualify(scope, name)
		}
	case "struct_item", "struct_specifier", "struct_declaration":
		// Zig struct literals are anonymous (`const Point = struct {...}`); the
		// symbol is extracted at the enclosing variable_declaration, which carries
		// the name. Extracting here would latch onto the first container field.
		if language == "Zig" {
			return Entity{}, false
		}
		// tree-sitter-objc reuses `struct_declaration` for @property and ivar
		// declarations (`AFHTTPSessionManager *sessionManager;`), whose first
		// name node is the property's *type* — emitting those would flood the
		// snapshot with type names masquerading as structs. Skip them for
		// Objective-C; real `struct x` usages still surface as struct_specifier.
		if language == "Objective-C" && node.Type() == "struct_declaration" {
			return Entity{}, false
		}
		if cFamilyTagReference(node, language) || cFamilyAnonymousSpecifier(node, language) {
			return Entity{}, false
		}
		kind = "struct"
		name = nodeName(node, src)
	case "enum_item", "enum_declaration", "enum_specifier":
		// Same as struct_declaration: Zig enums are anonymous literals named by
		// the enclosing variable_declaration.
		if language == "Zig" {
			return Entity{}, false
		}
		if cFamilyTagReference(node, language) || cFamilyAnonymousSpecifier(node, language) {
			return Entity{}, false
		}
		kind = "enum"
		name = nodeName(node, src)
	case "variable_declaration":
		// Zig type declarations are `const Name = struct/union/enum {...}`. Gated
		// to Zig so other grammars' variable declarations stay unextracted. Plain
		// value bindings (locals, imports) are not symbols and are skipped.
		if language != "Zig" {
			return Entity{}, false
		}
		kind = zigContainerKind(node)
		if kind == "" {
			return Entity{}, false
		}
		if id := firstNamedChildOfType(node, "identifier"); validNode(id) {
			name = strings.TrimSpace(id.Content(src))
		}
	case "object_definition":
		// Scala `object Name` singleton — with or without an extends clause
		// (`object SQLExecution extends Logging`); both parse as
		// object_definition with the identifier in the name field, but the node
		// type had no case, so objects never emitted (companion objects only
		// appeared to extract because the same-named class carried the symbol).
		// An object is a singleton class, so it emits kind "class", which also
		// scopes nested defs under the object name. Gated to Scala so grammars
		// reusing the node type are unchanged.
		if language != "Scala" {
			return Entity{}, false
		}
		kind = "class"
		name = nodeName(node, src)
	// trait_definition = Scala, trait_item = Rust, trait_declaration = PHP.
	// PHP had no case, so a trait was not a symbol at all: its methods were
	// emitted with an empty container_id and a bare qualified name, which is
	// exactly the "the type's members are not joined to the type" hole — a PHP
	// trait IS the declaration of a reusable member set, and classes acquire
	// those members with `use`.
	case "trait_definition", "trait_item", "trait_declaration":
		kind = "trait"
		name = nodeName(node, src)
	case "value_definition":
		kind = "function"
		name = nodeName(node, src)
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	case "function_statement":
		kind = "function"
		name = luaFunctionName(node, src)
		if scope != "" && name != "" && !strings.Contains(name, ".") {
			kind = "method"
			name = qualify(scope, name)
		}
	case "block":
		// Rust, Scala and Elixir have `block` nodes too. One that holds a bare
		// identifier (`{ n }`, `(x)`) gave hclBlockName a label to collect, so
		// the local became a symbol. Its range began on the enclosing
		// signature, and the call scan read that signature's name as a call.
		if language != "HCL" {
			return Entity{}, false
		}
		kind = "block"
		name = hclBlockName(node, src)
	case "attribute":
		// HCL top-level attribute (`region = "us-west-2"`). A Terraform
		// variables file (`.tfvars`, `*.auto.tfvars`) contains nothing else —
		// the format rejects blocks — so extracting only `block` nodes left
		// every such file with zero symbols and zero relations while HCL was
		// advertised as a semantic language. Hand-written Consul/Nomad/Vault
		// `.hcl` configs carry the same top-level settings. Attributes nested
		// inside a block are that block's body and stay folded into the block
		// symbol, which keeps a Terraform module from fanning out one symbol
		// per argument. The node type is HCL-only in this grammar set, but the
		// gate is explicit so another language's `attribute` node cannot leak
		// into this case.
		if language != "HCL" || !hclTopLevelAttribute(node) {
			return Entity{}, false
		}
		name = hclAttributeName(node, src)
		if name == "" {
			return Entity{}, false
		}
		kind = "setting"
	case "field":
		kind = "field"
		name = cueFieldName(node, src)
	case "message":
		kind = "message"
		name = nodeName(node, src)
		if language == "Protocol Buffers" && scope != "" {
			name = qualify(scope, name)
		}
	case "enum":
		if language != "Protocol Buffers" {
			return Entity{}, false
		}
		kind = "enum"
		name = nodeName(node, src)
		if scope != "" {
			name = qualify(scope, name)
		}
	case "service":
		kind = "service"
		name = nodeName(node, src)
	case "rpc":
		kind = "rpc"
		name = nodeName(node, src)
		if scope != "" {
			name = qualify(scope, name)
		}
	case "create_table":
		kind = "table"
		name = sqlObjectName(node, src)
	case "create_function":
		kind = "function"
		name = sqlObjectName(node, src)
	case "create_view":
		kind = "view"
		name = sqlObjectName(node, src)
	case "create_materialized_view":
		kind = "view"
		name = sqlObjectName(node, src)
	case "create_index":
		kind = "index"
		name = sqlIndexName(node, src)
	case "create_trigger":
		kind = "trigger"
		name = sqlObjectName(node, src)
	case "statement":
		var ok bool
		kind, name, ok = sqlStatementEntity(node, src)
		if !ok {
			return Entity{}, false
		}
	case "call":
		var ok bool
		kind, name, ok = elixirCallEntity(node, src, scope)
		if !ok {
			return Entity{}, false
		}
	case "list_lit":
		// Clojure def-forms. tree-sitter-clojure has no semantic node types
		// (defn is just a list), so extract by list-head inspection. Gated to
		// Clojure/ClojureScript so no other grammar's node types are affected.
		if language != "Clojure" && language != "ClojureScript" {
			return Entity{}, false
		}
		return clojureListEntity(node, src)
	case "variable_declarator":
		value := node.ChildByFieldName("value")
		if functionLikeValue(value) {
			kind = "function"
		} else if isExportedTopLevelJSVariable(node, language) {
			kind = "variable"
		} else {
			return Entity{}, false
		}
		name = nodeName(node, src)
	case "function_expression", "generator_function":
		// A NAMED function expression that is not the value of a
		// variable_declarator (that case already captures it) carries a
		// meaningful, body-spanning symbol — module main functions written as
		// `export default cond && function name(cfg){…}` or named IIFEs. Plain
		// anonymous callbacks have no name and are skipped, so this does not
		// flood the graph. Without it these functions (often the module's whole
		// logic) get no symbol and search cannot anchor inside their bodies.
		if language != "JavaScript" && language != "TypeScript" {
			return Entity{}, false
		}
		nameNode := node.ChildByFieldName("name")
		if !validNode(nameNode) {
			return Entity{}, false
		}
		if p := node.Parent(); validNode(p) && p.Type() == "variable_declarator" {
			return Entity{}, false
		}
		name = strings.TrimSpace(nameNode.Content(src))
		kind = "function"
		if scope != "" {
			kind = "method"
			name = qualify(scope, name)
		}
	default:
		return Entity{}, false
	}
	if name == "" {
		return Entity{}, false
	}
	kind = refineKind(kind, node, src)

	block := node.Content(src)
	entity := Entity{
		Kind:        kind,
		Name:        name,
		Signature:   signatureFromNode(node, src),
		StartLine:   int(node.StartPoint().Row) + 1,
		EndLine:     int(node.EndPoint().Row) + 1,
		BodyHash:    hash(normalize(block)),
		Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signatureFromNode(node, src)}, block))),
		bodyless:    bodyless,
	}
	// F# modules and members carry their declarations/body as direct siblings of
	// the name (no `body` field or body-like wrapper node), so signatureFromNode
	// would collapse the whole remaining file (module) or member body into the
	// signature. Cap it to the declaration header.
	if language == "F#" {
		if sig := fsharpSignature(node, src); sig != "" {
			entity.Signature = sig
			entity.Fingerprint = hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: sig}, block)))
		}
	}
	// Julia definitions have the same shape: body statements follow the header
	// as direct children, so signatureFromNode would keep the whole definition
	// (for a module, every member) and any body edit would read as a signature
	// change. Cap it to the declaration header.
	if language == "Julia" {
		if sig := juliaSignature(node, src); sig != "" {
			entity.Signature = sig
			// Header-only Jaccard similarity can exceed the rename threshold
			// for unrelated functions with long, identical parameter types.
			entity.similaritySource = block
			// The single-line fingerprint fallback reads Signature. Give it the
			// full definition so unrelated bodies with the same parameters do
			// not become perfect rename matches after the header-only cut.
			entity.Fingerprint = hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: block}, block)))
		}
	}
	// Dart declaration heads (function/method/getter/setter signatures) keep the
	// body as a *sibling* function_body node, so the node range covers only the
	// head. Extend the entity to the body: without this, the symbol block that
	// call scanning reads contains no call sites, so Dart emitted zero CALLS.
	if language == "Dart" {
		if body := dartSignatureBody(node); validNode(body) && int(body.EndByte()) <= len(src) {
			entity.EndLine = int(body.EndPoint().Row) + 1
			full := string(src[node.StartByte():body.EndByte()])
			entity.BodyHash = hash(normalize(full))
			entity.Fingerprint = hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: entity.Signature}, full)))
		}
	}
	return entity, true
}

// typeScriptClassBodySignature reports whether a tree-sitter-typescript
// `method_signature` node is a CLASS member (an overload declaration or an
// ambient class method) rather than an interface / type-literal member. The
// grammar reuses one node type for all three; only the class form declares
// real code, so only it becomes a symbol.
func typeScriptClassBodySignature(node *sitter.Node) bool {
	parent := node.Parent()
	return validNode(parent) && parent.Type() == "class_body"
}

// dartInnerSignature returns the function/getter/setter signature wrapped by a
// Dart method_signature node, if any.
func dartInnerSignature(node *sitter.Node) *sitter.Node {
	for _, inner := range []string{"function_signature", "getter_signature", "setter_signature"} {
		if child := firstNamedChildOfType(node, inner); validNode(child) {
			return child
		}
	}
	return nil
}

// dartSignatureBody returns the function_body sibling that carries a Dart
// declaration head's body. For a class member the head is wrapped in a
// method_signature and the body is the *wrapper's* next sibling; for a
// top-level function it directly follows the function_signature. Abstract
// members have no body sibling and return nil.
func dartSignatureBody(node *sitter.Node) *sitter.Node {
	switch node.Type() {
	case "function_signature", "getter_signature", "setter_signature", "method_signature":
	default:
		return nil
	}
	holder := node
	if parent := node.Parent(); validNode(parent) && parent.Type() == "method_signature" {
		holder = parent
	}
	if sibling := holder.NextNamedSibling(); validNode(sibling) && sibling.Type() == "function_body" {
		return sibling
	}
	return nil
}

func refineKind(kind string, node *sitter.Node, src []byte) string {
	if kind != "class" {
		return kind
	}
	// Grammars that fold several declaration forms into one class-like node
	// (tree-sitter-kotlin parses `interface X` as class_declaration) are told
	// apart by the declaration keyword. That keyword may sit behind
	// annotations and modifiers (`@OptIn(...) public sealed interface X`,
	// `fun interface X`), so skip those before matching (evidence: ktor's
	// `public interface HttpClientEngine : CoroutineScope, Closeable` was
	// emitted as a class).
	switch declarationKeyword(strings.TrimSpace(node.Content(src))) {
	case "struct":
		return "struct"
	case "enum":
		return "enum"
	case "interface":
		return "interface"
	case "protocol":
		return "interface"
	default:
		return kind
	}
}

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

// declarationKeyword returns the first word of a declaration after skipping
// leading annotations (`@Name` / `@Name(...)`) and declaration modifiers, "" if
// the text runs out before a non-modifier word.
func declarationKeyword(content string) string {
	for content != "" {
		content = strings.TrimLeft(content, " \t\r\n")
		if strings.HasPrefix(content, "@") {
			end := 1
			for end < len(content) && (isWordByte(content[end]) || content[end] == '.') {
				end++
			}
			rest := strings.TrimLeft(content[end:], " \t\r\n")
			if strings.HasPrefix(rest, "(") {
				if close := matchingParen(rest, 0); close > 0 {
					rest = rest[close+1:]
				} else {
					return ""
				}
			}
			content = rest
			continue
		}
		end := 0
		for end < len(content) && isWordByte(content[end]) {
			end++
		}
		if end == 0 {
			return ""
		}
		word := content[:end]
		if word == "interface" {
			// Dart spells class modifiers with the same words (`abstract
			// interface class Client` declares a class); only a bare
			// `interface X` declaration keyword counts.
			if rest := strings.TrimLeft(content[end:], " \t\r\n"); strings.HasPrefix(rest, "class ") {
				content = content[end:]
				continue
			}
		}
		if !declKeywordModifiers[word] {
			return word
		}
		content = content[end:]
	}
	return ""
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

func postgresFunctionEntities(src []byte) []Entity {
	content := string(src)
	var entities []Entity
	for _, pattern := range []*regexp.Regexp{postgresCreateFunctionPattern, postgresCreateExternalFunctionPattern} {
		for _, loc := range pattern.FindAllStringIndex(content, -1) {
			block := content[loc[0]:loc[1]]
			if name := matchSQLCreateFunctionName(block); name != "" {
				signature := strings.TrimSpace(block)
				if index := strings.IndexByte(signature, '\n'); index >= 0 {
					signature = signature[:index]
				}
				entity := Entity{
					Kind:        "function",
					Name:        name,
					Signature:   strings.TrimSpace(strings.TrimRight(signature, "{:; \t\r\n")),
					StartLine:   countLinesBefore(content, loc[0]) + 1,
					EndLine:     countLinesBefore(content, loc[1]) + 1,
					BodyHash:    hash(normalize(block)),
					Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
				}
				entities = append(entities, entity)
			}
		}
	}
	return entities
}

func postgresPolicyEntities(src []byte) []Entity {
	content := string(src)
	lower := asciiLowerString(content)
	var entities []Entity
	offset := 0
	for {
		rel := strings.Index(lower[offset:], "create policy")
		if rel < 0 {
			break
		}
		start := offset + rel
		end := sqlStatementEnd(content, start)
		block := content[start:end]
		if name := matchSQLCreatePolicyName(block); name != "" {
			signature := strings.TrimSpace(block)
			if index := strings.IndexByte(signature, '\n'); index >= 0 {
				signature = signature[:index]
			}
			entity := Entity{
				Kind:        "policy",
				Name:        name,
				Signature:   strings.TrimSpace(strings.TrimRight(signature, "{:; \t\r\n")),
				StartLine:   countLinesBefore(content, start) + 1,
				EndLine:     countLinesBefore(content, end) + 1,
				BodyHash:    hash(normalize(block)),
				Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
			}
			entities = append(entities, entity)
		}
		offset = end
	}
	return entities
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

func graphqlResolverEntities(path, content string) []Entity {
	var entities []Entity
	seen := map[string]bool{}
	for _, loc := range graphqlResolverRootPattern.FindAllStringSubmatchIndex(content, -1) {
		typeName := content[loc[2]:loc[3]]
		entities = appendGraphQLResolverRootEntities(entities, seen, path, content, typeName, loc[0], loc[1])
	}
	for _, loc := range graphqlResolverExportRootPattern.FindAllStringSubmatchIndex(content, -1) {
		typeName := content[loc[2]:loc[3]]
		entities = appendGraphQLResolverRootEntities(entities, seen, path, content, typeName, loc[0], loc[1])
	}
	return entities
}

func appendGraphQLResolverRootEntities(entities []Entity, seen map[string]bool, path, content, typeName string, locStart, locEnd int) []Entity {
	open := strings.LastIndex(content[locStart:locEnd], "{")
	if open < 0 {
		return entities
	}
	open += locStart
	close := matchingBraceOffset(content, open)
	if close < 0 {
		return entities
	}
	if !graphqlResolverContext(path, content, locStart, close) {
		return entities
	}
	body := content[open+1 : close]
	for _, field := range graphqlResolverFields(body) {
		name := typeName + "." + field.Name
		if seen[name] {
			continue
		}
		seen[name] = true
		start := open + 1 + field.Start
		end := open + 1 + field.End
		block := content[start:end]
		signature := "GraphQL resolver " + strings.ToLower(typeName) + " " + field.Name
		entities = append(entities, Entity{
			Kind:            "graphql_resolver",
			Name:            name,
			Signature:       signature,
			StartLine:       countLinesBefore(content, start) + 1,
			EndLine:         countLinesBefore(content, end) + 1,
			BodyHash:        hash(normalize(block)),
			Fingerprint:     hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
			sourceStartByte: start,
			sourceEndByte:   end,
		})
	}
	return entities
}

func graphqlResolverContext(path, content string, start, end int) bool {
	base := strings.ToLower(filepath.Base(path))
	if strings.Contains(base, "resolver") || strings.Contains(base, "graphql") || strings.Contains(base, "schema") {
		return true
	}
	from := maxInt(0, start-300)
	to := minInt(len(content), end+80)
	return graphqlResolverContextPattern.MatchString(content[from:to])
}

type graphqlResolverField struct {
	Name  string
	Start int
	End   int
}

func graphqlResolverFields(body string) []graphqlResolverField {
	var fields []graphqlResolverField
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
		case '\'', '"', '`':
			inString = ch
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
		nameStart := i
		i++
		for i < len(body) && isJSIdentifierPart(body[i]) {
			i++
		}
		name := body[nameStart:i]
		if !graphqlResolverFieldPattern.MatchString(name) {
			continue
		}
		cursor := skipSpace(body, i)
		if cursor >= len(body) {
			continue
		}
		if body[cursor] == '(' {
			end := graphqlResolverFieldEnd(body, cursor)
			fields = append(fields, graphqlResolverField{Name: name, Start: nameStart, End: end})
			i = maxInt(i, end-1)
			continue
		}
		if body[cursor] != ':' {
			continue
		}
		valueStart := skipSpace(body, cursor+1)
		if !looksLikeGraphQLResolverValue(body[valueStart:]) {
			continue
		}
		end := graphqlResolverFieldEnd(body, valueStart)
		fields = append(fields, graphqlResolverField{Name: name, Start: nameStart, End: end})
		i = maxInt(i, end-1)
	}
	return fields
}

func looksLikeGraphQLResolverValue(value string) bool {
	trimmed := strings.TrimSpace(value)
	switch {
	case strings.HasPrefix(trimmed, "async function"), strings.HasPrefix(trimmed, "function"):
		return true
	case strings.HasPrefix(trimmed, "async ("), strings.HasPrefix(trimmed, "("):
		return strings.Contains(trimmed, "=>")
	case strings.HasPrefix(trimmed, "{"):
		end := matchingBraceOffset(trimmed, 0)
		if end < 0 {
			return false
		}
		return graphqlResolverObjectPattern.MatchString(trimmed[:end])
	default:
		arrow := strings.Index(trimmed, "=>")
		return (arrow > 0 && arrow < 80) || looksLikeGraphQLResolverReference(trimmed)
	}
}

func looksLikeGraphQLResolverReference(value string) bool {
	match := graphqlResolverReferencePattern.FindStringSubmatch(value)
	if len(match) < 2 {
		return false
	}
	switch match[1] {
	case "false", "null", "true", "undefined":
		return false
	default:
		return true
	}
}

func graphqlResolverFieldEnd(body string, start int) int {
	depth := 0
	inString := byte(0)
	escaped := false
	for i := start; i < len(body); i++ {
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
		case '\'', '"', '`':
			inString = ch
		case '{', '(', '[':
			depth++
		case '}', ')', ']':
			if depth > 0 {
				depth--
			}
		case ',':
			if depth == 0 {
				return i
			}
		}
	}
	return len(body)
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

func sqlObjectName(node *sitter.Node, src []byte) string {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if validNode(child) && child.Type() == "object_reference" {
			if name := sqlReferenceName(child, src); name != "" {
				return name
			}
		}
	}
	return nodeName(node, src)
}

func sqlIndexName(node *sitter.Node, src []byte) string {
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if !validNode(child) {
			continue
		}
		switch child.Type() {
		case "object_reference":
			// In CREATE INDEX, the first object_reference after ON is the table.
			continue
		case "identifier", "literal":
			if name := sqlIdentifierContent(child, src); name != "" {
				return name
			}
		}
	}
	return sqlObjectName(node, src)
}

func sqlReferenceName(node *sitter.Node, src []byte) string {
	var parts []string
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if !validNode(child) {
			continue
		}
		switch child.Type() {
		case "identifier", "literal":
			if part := sqlIdentifierContent(child, src); part != "" {
				parts = append(parts, part)
			}
		}
	}
	return strings.Join(parts, ".")
}

func sqlIdentifierContent(node *sitter.Node, src []byte) string {
	content := strings.TrimSpace(node.Content(src))
	content = strings.Trim(content, "`\"")
	return content
}

func sqlStatementEntity(node *sitter.Node, src []byte) (string, string, bool) {
	content := strings.TrimSpace(node.Content(src))
	lower := asciiLowerString(content)
	if !strings.HasPrefix(lower, "create ") {
		return "", "", false
	}
	if name := matchSQLCreatePolicyName(content); name != "" {
		return "policy", name, true
	}
	return "", "", false
}

// sqlCreateFunctionHeadPattern anchors on the whole CREATE FUNCTION/PROCEDURE
// header. Matching the keyword as part of the header (rather than searching for
// the substring "function") supports CREATE PROCEDURE and avoids keying off
// "function" embedded in a schema name (e.g. `CREATE PROCEDURE
// _timescaledb_functions.rebuild_columnstore(...)` used to yield the garbage
// name "s.rebuild_columnstore").
var sqlCreateFunctionHeadPattern = regexp.MustCompile(`(?is)\bcreate\s+(?:or\s+replace\s+)?(?:function|procedure)\s+(?:if\s+not\s+exists\s+)?`)

func matchSQLCreateFunctionName(content string) string {
	loc := sqlCreateFunctionHeadPattern.FindStringIndex(content)
	if loc == nil {
		return ""
	}
	rest := strings.TrimSpace(content[loc[1]:])
	if rest == "" {
		return ""
	}
	open := strings.IndexByte(rest, '(')
	if open < 0 {
		return ""
	}
	return normalizeSQLDottedName(rest[:open])
}

func matchSQLCreatePolicyName(content string) string {
	lower := asciiLowerString(content)
	idx := strings.Index(lower, "create policy")
	if idx < 0 {
		return ""
	}
	rest := strings.TrimSpace(content[idx+len("create policy"):])
	if rest == "" {
		return ""
	}
	if rest[0] == '"' {
		if end := strings.IndexByte(rest[1:], '"'); end >= 0 {
			return rest[1 : end+1]
		}
		return ""
	}
	tokens := sqlStatementTokens(rest)
	if len(tokens) > 0 {
		return tokens[0]
	}
	return ""
}

func normalizeSQLDottedName(content string) string {
	var parts []string
	for _, part := range strings.Split(content, ".") {
		part = strings.TrimSpace(part)
		part = strings.Trim(part, "`\"")
		if part != "" {
			parts = append(parts, part)
		}
	}
	return strings.Join(parts, ".")
}

func sqlStatementTokens(content string) []string {
	var tokens []string
	for _, field := range strings.Fields(content) {
		token := strings.Trim(field, "`\"(),;")
		if token != "" {
			tokens = append(tokens, token)
		}
	}
	return tokens
}

func nodeName(node *sitter.Node, src []byte) string {
	for _, field := range []string{"name", "property"} {
		child := node.ChildByFieldName(field)
		if validNode(child) {
			if name := nameFromNode(child, src); name != "" {
				return name
			}
		}
	}
	return firstNameDescendant(node, src)
}

// firstNameDescendant returns the first name-like token in a pre-order descent
// of node's subtree.
//
// It carries its OWN depth budget rather than borrowing walkEntitiesScoped's,
// because it is not part of that walk: entityFromNode calls it on a whole
// declaration subtree while the walk is still only a level or two down, so it
// runs BEFORE the walk's guard can fire and over a subtree the walk has not yet
// entered. Unbounded, hostile input therefore killed the process without ever
// reaching that guard. Against the parent commit, `graph diff` over a repo
// holding one 12,024,026-byte C file of 6,000,000 nested declarator parentheses
// dies with `fatal error: stack overflow`, frames in firstNameDescendant, exit
// 2 — Analyze (analyze.go) hands git blob content to the parser with no size
// cap at all, so nothing upstream keeps a file that large away from this
// descent. Pinned by TestNameDescentIsBoundedNotFatal.
//
// Truncation is not reported from here. Any subtree deep enough to exhaust this
// budget is also descended by walkEntitiesScoped or initializerTypeBodies, whose
// guards set the file's E_PARSE_DEPTH_EXCEEDED status; pinned by
// TestDeepNameDescentStillReportsTruncation.
func firstNameDescendant(node *sitter.Node, src []byte) string {
	return firstNameDescendantAt(node, src, 0)
}

func firstNameDescendantAt(node *sitter.Node, src []byte, depth int) string {
	if !validNode(node) || depth >= maxParseWalkDepth {
		return ""
	}
	if isNameNode(node.Type()) {
		return strings.TrimSpace(node.Content(src))
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		// A declaration's own name is never inside its leading modifiers,
		// annotations, or generic type parameters. Skipping those subtrees
		// stops the pre-order search from latching onto an annotation name
		// (e.g. Kotlin `@OptIn class Koin` -> "OptIn") or a type parameter
		// (e.g. `fun <T> get()` -> "T") before reaching the real name.
		if skipForNameDescent(child.Type()) {
			continue
		}
		if name := firstNameDescendantAt(child, src, depth+1); name != "" {
			return name
		}
	}
	return ""
}

func skipForNameDescent(nodeType string) bool {
	switch nodeType {
	case "modifiers", "annotation", "type_parameters":
		return true
	default:
		return false
	}
}

func nameFromNode(node *sitter.Node, src []byte) string {
	if !validNode(node) {
		return ""
	}
	content := strings.TrimSpace(node.Content(src))
	if isNameNode(node.Type()) && content != "" {
		return content
	}
	if name := firstNameDescendant(node, src); name != "" {
		return name
	}
	return content
}

func isNameNode(nodeType string) bool {
	switch nodeType {
	case "alias", "bare_key", "class_name", "constant", "field_identifier", "field_name", "identifier", "id_name", "message_name", "module_name", "name", "package_identifier", "property_identifier", "rpc_name", "service_name", "simple_identifier", "template_literal", "type_constructor", "type_identifier", "value_name", "word":
		return true
	default:
		return false
	}
}

func signatureFromNode(node *sitter.Node, src []byte) string {
	start := node.StartByte()
	end := node.EndByte()
	if body := signatureBodyBoundary(node); validNode(body) {
		end = body.StartByte()
	}
	if end <= start || int(end) > len(src) {
		end = node.EndByte()
	}
	signature := strings.TrimSpace(string(src[start:end]))
	// Collapse a multi-line declaration header into one line rather than cutting
	// at the first newline: a class whose generic parameter list spans several
	// lines carries its `extends`/`implements` clause only after the break, and
	// dropping it loses the supertype (so inheritance-aware call resolution and
	// EXTENDS/INHERITS edges silently disappear for that type).
	signature = strings.Join(strings.Fields(signature), " ")
	return strings.TrimSpace(strings.TrimRight(signature, "{:; \t\r\n"))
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

func javascriptAssignmentMethodEntities(content string) []Entity {
	matches := jsAssignmentMethodPattern.FindAllStringSubmatchIndex(content, -1)
	entities := make([]Entity, 0, len(matches))
	for _, match := range matches {
		if len(match) < 4 {
			continue
		}
		name := strings.Join(javascriptAssignmentMethodEntitiesRe.Split(strings.TrimSpace(content[match[2]:match[3]]), -1), ".")
		if name == "" || strings.HasPrefix(name, "module.exports.") || strings.HasPrefix(name, "exports.") {
			// Export alias properties are useful exports, but not object/prototype
			// method declarations with a stable receiver.
			continue
		}
		lineStart := strings.LastIndexByte(content[:match[0]], '\n') + 1
		lineEndRel := strings.IndexByte(content[match[0]:], '\n')
		lineEnd := len(content)
		if lineEndRel >= 0 {
			lineEnd = match[0] + lineEndRel
		}
		startLine := countLinesBefore(content, match[0]) + 1
		endLine := startLine
		openBrace := strings.IndexByte(content[match[0]:], '{')
		if openBrace >= 0 {
			openBrace += match[0]
			if closeBrace := matchingDelimiterOffset(content, openBrace, '{', '}'); closeBrace >= 0 {
				endLine = countLinesBefore(content, closeBrace) + 1
			}
		}
		signature := strings.TrimSpace(content[lineStart:lineEnd])
		blockEnd := lineEnd
		if endLine > startLine && openBrace >= 0 {
			if closeBrace := matchingDelimiterOffset(content, openBrace, '{', '}'); closeBrace >= 0 {
				blockEnd = closeBrace + 1
			}
		}
		block := content[match[0]:minInt(blockEnd, len(content))]
		entities = append(entities, Entity{
			Kind:            "method",
			Name:            name,
			Signature:       signature,
			StartLine:       startLine,
			EndLine:         endLine,
			BodyHash:        hash(normalize(block)),
			Fingerprint:     hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
			sourceStartByte: match[0],
			sourceEndByte:   minInt(blockEnd, len(content)),
		})
	}
	return entities
}

func luaFunctionEntities(content string) []Entity {
	matches := luaFunctionLinePattern.FindAllStringSubmatchIndex(content, -1)
	if len(matches) == 0 {
		return nil
	}
	lines := strings.Split(content, "\n")
	entities := make([]Entity, 0, len(matches))
	for _, match := range matches {
		if len(match) < 4 {
			continue
		}
		name := strings.ReplaceAll(strings.TrimSpace(content[match[2]:match[3]]), ":", ".")
		if name == "" {
			continue
		}
		lineStart := strings.LastIndexByte(content[:match[0]], '\n') + 1
		lineEndRel := strings.IndexByte(content[match[0]:], '\n')
		lineEnd := len(content)
		if lineEndRel >= 0 {
			lineEnd = match[0] + lineEndRel
		}
		signature := strings.TrimSpace(content[lineStart:lineEnd])
		startLine := countLinesBefore(content, match[0]) + 1
		endLine := luaFunctionEndLine(lines, startLine)
		block := luaBlock(lines, startLine, endLine)
		entities = append(entities, Entity{
			Kind:        "function",
			Name:        name,
			Signature:   signature,
			StartLine:   startLine,
			EndLine:     endLine,
			BodyHash:    hash(normalize(block)),
			Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
		})
	}
	return entities
}

func luaBlock(lines []string, startLine, endLine int) string {
	if startLine < 1 {
		startLine = 1
	}
	if endLine < startLine {
		endLine = startLine
	}
	if endLine > len(lines) {
		endLine = len(lines)
	}
	if startLine > len(lines) || endLine < startLine {
		return ""
	}
	return strings.Join(lines[startLine-1:endLine], "\n")
}

func luaFunctionEndLine(lines []string, startLine int) int {
	depth := 0
	for i := startLine - 1; i < len(lines); i++ {
		code := stripLuaLineForBlockScan(lines[i])
		previous := ""
		for _, match := range luaBlockTokenPattern.FindAllStringSubmatch(code, -1) {
			if len(match) < 2 {
				continue
			}
			token := match[1]
			switch token {
			case "function", "if", "for", "while", "repeat":
				depth++
			case "do":
				if previous != "for" && previous != "while" {
					depth++
				}
			case "end", "until":
				depth--
				if depth <= 0 {
					return i + 1
				}
			}
			previous = token
		}
	}
	return len(lines)
}

func stripLuaLineForBlockScan(line string) string {
	bytes := []byte(line)
	quote := byte(0)
	for i := 0; i < len(bytes); i++ {
		if quote != 0 {
			if bytes[i] == '\\' {
				i++
				continue
			}
			if bytes[i] == quote {
				quote = 0
			}
			bytes[i] = ' '
			continue
		}
		switch bytes[i] {
		case '"', '\'':
			quote = bytes[i]
			bytes[i] = ' '
		case '-':
			if i+1 < len(bytes) && bytes[i+1] == '-' {
				for j := i; j < len(bytes); j++ {
					bytes[j] = ' '
				}
				return string(bytes)
			}
		}
	}
	return string(bytes)
}

func objectiveCMethodEntities(content string) []Entity {
	lines := strings.SplitAfter(content, "\n")
	offsets := make([]int, len(lines))
	offset := 0
	for i, line := range lines {
		offsets[i] = offset
		offset += len(line)
	}

	var entities []Entity
	scope := ""
	for i := 0; i < len(lines); i++ {
		trimmed := strings.TrimSpace(lines[i])
		// Track the enclosing @interface/@implementation/@protocol so a
		// recovered method carries the same qualified name the tree-sitter walk
		// gives it. Without the scope every method the walk DID find gained an
		// unqualified twin here: appendMissingEntities keys on kind+name, so
		// `Ledger.add` and `add` were two different symbols at one source
		// location, duplicating the method in the symbol table, duplicating
		// every call edge into it, and pairing it with itself as SIMILAR_TO.
		if declared, ok := objectiveCContainerName(trimmed); ok {
			scope = declared
			continue
		}
		if trimmed == "@end" {
			scope = ""
			continue
		}
		if !strings.HasPrefix(trimmed, "- (") && !strings.HasPrefix(trimmed, "+ (") {
			continue
		}
		startLine := i + 1
		startByte := offsets[i] + strings.Index(lines[i], strings.TrimLeft(lines[i], " \t"))
		headerParts := []string{strings.TrimSpace(strings.TrimRight(lines[i], "\r\n"))}
		openByte := -1
		prototype := false
		for j := i; j < len(lines) && j < i+40; j++ {
			if j > i {
				headerParts = append(headerParts, strings.TrimSpace(strings.TrimRight(lines[j], "\r\n")))
			}
			line := lines[j]
			brace := strings.IndexByte(line, '{')
			semi := strings.IndexByte(line, ';')
			if semi >= 0 && (brace < 0 || semi < brace) {
				prototype = true
				break
			}
			if brace >= 0 {
				openByte = offsets[j] + brace
				break
			}
		}
		if prototype || openByte < 0 {
			continue
		}
		header := strings.Join(headerParts, " ")
		name := qualify(scope, objectiveCMethodHeaderName(header))
		if name == "" {
			continue
		}
		endLine := startLine
		closeByte := matchingDelimiterOffset(content, openByte, '{', '}')
		if closeByte >= 0 {
			endLine = countLinesBefore(content, closeByte) + 1
		}
		signature := strings.TrimSpace(strings.TrimSuffix(header[:strings.Index(header, "{")+1], "{"))
		blockEnd := minInt(len(content), openByte+1)
		if closeByte >= 0 {
			blockEnd = closeByte + 1
		}
		block := content[startByte:blockEnd]
		entities = append(entities, Entity{
			Kind:        "method",
			Name:        name,
			Signature:   signature,
			StartLine:   startLine,
			EndLine:     endLine,
			BodyHash:    hash(normalize(block)),
			Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
		})
	}
	return entities
}

// objectiveCContainerName returns the type an @interface, @implementation or
// @protocol line declares, matching how the tree-sitter walk names the same
// node: a category (`@implementation Foo (Bar)`) still names Foo, and a
// superclass or protocol conformance list is not part of the name.
func objectiveCContainerName(trimmed string) (string, bool) {
	for _, keyword := range []string{"@interface", "@implementation", "@protocol"} {
		if !strings.HasPrefix(trimmed, keyword) {
			continue
		}
		rest := strings.TrimSpace(trimmed[len(keyword):])
		if rest == "" {
			// `@interface` with the name on the next line is not a shape the
			// recovery scanner can attribute; leave the scope untouched rather
			// than guessing at it.
			return "", false
		}
		name := objectiveCContainerNamePattern.FindString(rest)
		if name == "" {
			return "", false
		}
		return name, true
	}
	return "", false
}

var objectiveCContainerNamePattern = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*`)

func objectiveCMethodHeaderName(header string) string {
	closeReturnType := strings.IndexByte(header, ')')
	if closeReturnType < 0 || closeReturnType+1 >= len(header) {
		return ""
	}
	rest := header[closeReturnType+1:]
	match := objectiveCMethodNamePattern.FindStringSubmatch(rest)
	if len(match) < 2 {
		return ""
	}
	return match[1]
}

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

func appendMissingEntities(entities []Entity, candidates ...Entity) []Entity {
	seen := make(map[string]bool, len(entities))
	for _, entity := range entities {
		seen[entity.Kind+"\x00"+entity.Name] = true
	}
	for _, candidate := range candidates {
		key := candidate.Kind + "\x00" + candidate.Name
		if seen[key] {
			continue
		}
		seen[key] = true
		entities = append(entities, candidate)
	}
	return entities
}

var cPlusPlusUsingAliasLineRe = regexp.MustCompile(`^\s*(?:template\s*<[^>\n]+>\s*)?using\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([^;]+);`)

func cPlusPlusTypeAliasEntities(content string) []Entity {
	lines := strings.SplitAfter(content, "\n")
	var entities []Entity
	braceDepth := 0
	for i, line := range lines {
		trimmed := strings.TrimSpace(line)
		if match := cPlusPlusUsingAliasLineRe.FindStringSubmatch(line); match != nil && braceDepth <= 1 {
			signature := strings.TrimSpace(strings.TrimSuffix(line, "\n"))
			name := match[1]
			block := strings.TrimSpace(line)
			entities = append(entities, Entity{
				Kind:        "type",
				Name:        name,
				Signature:   signature,
				StartLine:   i + 1,
				EndLine:     i + 1,
				BodyHash:    hash(normalize(block)),
				Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
			})
		}
		if trimmed != "" && !strings.HasPrefix(trimmed, "#") {
			braceDepth += strings.Count(line, "{")
			braceDepth -= strings.Count(line, "}")
			if braceDepth < 0 {
				braceDepth = 0
			}
		}
	}
	return entities
}

// cDefineLineRe matches a C/C++ `#define NAME` (object- or function-like) at line start,
// tolerating leading whitespace and spaces after `#`.
var cDefineLineRe = regexp.MustCompile(`^\s*#\s*define\s+([A-Za-z_]\w*)`)

// cMacroEntities scans the ORIGINAL (unmasked) C/C++ source for `#define` directives and emits
// one macro Entity per name at its real line. This restores macros as queryable symbols that the
// C preprocessor-mask would otherwise blank out. Additive + line-preserving: start==end line is
// the real definition line, so identity stays (file,line)-consistent. First definition of a name
// wins (appendMissingEntities dedups by (Kind,Name)).
func cMacroEntities(content string) []Entity {
	lines := strings.SplitAfter(content, "\n")
	var entities []Entity
	for i, line := range lines {
		match := cDefineLineRe.FindStringSubmatch(line)
		if match == nil {
			continue
		}
		name := match[1]
		signature := strings.TrimSpace(strings.TrimSuffix(line, "\n"))
		entities = append(entities, Entity{
			Kind:        "macro",
			Name:        name,
			Signature:   signature,
			StartLine:   i + 1,
			EndLine:     i + 1,
			BodyHash:    hash(normalize(signature)),
			Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, signature))),
		})
	}
	return entities
}

func isExportedTopLevelJSVariable(node *sitter.Node, language string) bool {
	if language != "JavaScript" && language != "TypeScript" {
		return false
	}
	parent := node.Parent()
	if !validNode(parent) {
		return false
	}
	if parent.Type() != "lexical_declaration" && parent.Type() != "variable_declaration" {
		return false
	}
	grandparent := parent.Parent()
	if !validNode(grandparent) || grandparent.Type() != "export_statement" {
		return false
	}
	root := grandparent.Parent()
	return validNode(root) && root.Type() == "program"
}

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

// lexicalCallableForm reports whether a node is the spelling that BINDS A NAME
// IN THE ENCLOSING SCOPE — `function name(){}` in JS/TS, `def name():` in
// Python — rather than member syntax such as `method_definition`.
//
// It decides one thing: whether a callable qualified under an enclosing
// CALLABLE keeps kind "function" (a lexical binding of it) or the "method"
// entityFromNode gave it (an object literal's method, which is declared with
// member syntax and stays a method of that literal). entityFromNode reads any
// non-empty scope as a type and promotes to "method"; this undoes that
// promotion where the scope names a callable instead.
//
// Node types are read PER LANGUAGE rather than as one shared set: several
// grammars spell different constructs with the same node name (`function_definition`
// is Python's `def`, but also C/C++'s function definition and R's anonymous
// function), so a shared set would demote a real member in another grammar.
// Callers gate this on scopeIsCallable, which only the re-anchoring in
// walkEntitiesScoped sets, and that re-anchoring is gated on
// functionLocalScopeResets — so only the languages listed there reach here.
func lexicalCallableForm(node *sitter.Node, language string) bool {
	if !validNode(node) {
		return false
	}
	switch language {
	case "JavaScript", "TypeScript":
		switch node.Type() {
		case "function_declaration", "function_expression", "generator_function":
			return true
		}
	case "Python":
		// Python has exactly one callable-binding spelling. `lambda` is
		// anonymous (no entity, so it never reaches here) and a decorated
		// `def` arrives as decorated_definition wrapping this node, which the
		// walk descends into.
		if node.Type() == "function_definition" {
			return true
		}
	case "Swift", "Kotlin":
		// Both grammars spell a `func`/`fun` declaration the same way at any
		// nesting depth, so the node type alone does not say member-or-local —
		// the scope does, and scopeIsCallable is what the caller gates on. A
		// type declared inside a method body scopes its own members again
		// (scopesChildren clears scopeIsCallable), so a real member never
		// reaches here. Closures are `lambda_literal`, which is anonymous and
		// yields no entity.
		if node.Type() == "function_declaration" {
			return true
		}
	case "Rust":
		// A nested `fn` and an `impl` method are both function_item; as above,
		// only the callable scope tells them apart, and an `impl` block inside
		// a function body re-establishes its own type scope.
		if node.Type() == "function_item" {
			return true
		}
	case "PHP":
		// PHP is the one of these grammars that spells the two forms
		// DIFFERENTLY: a class member is `method_declaration` and only a plain
		// `function` statement is `function_definition`. Listing just the
		// latter means an object-syntax member reached through a callable scope
		// would keep kind "method" the way JS/TS's method_definition does.
		if node.Type() == "function_definition" {
			return true
		}
	}
	return false
}

func scopesChildren(language, kind string) bool {
	switch kind {
	// "type" scopes children so Go struct fields qualify under the struct
	// (Go structs parse as type_spec -> kind "type"). Interface/alias bodies
	// have no field declarations, so this only affects struct fields.
	case "class", "interface", "message", "module", "service", "struct", "trait", "type":
		return true
	case "enum":
		// A Java enum IS a class: it declares methods, fields and constants
		// with bodies, and those are members of the enum type. Not scoping
		// them emitted bare, container-less names (`translateName` rather than
		// `FieldNamingPolicy.translateName`), which collide across files and
		// are unreachable by container-based resolution because
		// containerName("translateName") is empty. Gated to Java so grammars
		// whose enums carry no member declarations are unchanged.
		return language == "Java"
	default:
		return false
	}
}

// initializerTypeBodies returns the type-body nodes nested inside a
// field/property declaration's initializer — the anonymous-class idiom. The
// search stops at the outermost body found on each branch; walkEntitiesScoped
// handles anything nested inside it.
//
// depth is the caller's AST nesting level, continued rather than restarted: this
// walk descends the same tree walkEntitiesScoped is already descending. That
// caller returns at a field declaration without descending into it itself, so
// this is the ONLY recursion into a field's initializer, and budgeting
// walkEntitiesScoped alone leaves `class C { x = ((( ... ))) }` walking
// unbounded here (verified: the initializer test still fails with this check
// removed). Sharing one counter keeps the two from amplifying each other along a
// root-to-leaf path; a truncated descent sets *depthExceeded so the file is
// reported, not silently shortened.
func initializerTypeBodies(node *sitter.Node, depth int, depthExceeded *bool) []*sitter.Node {
	var out []*sitter.Node
	var walk func(n *sitter.Node, depth int)
	walk = func(n *sitter.Node, depth int) {
		if !validNode(n) {
			return
		}
		if depth >= maxParseWalkDepth {
			*depthExceeded = true
			return
		}
		switch n.Type() {
		case "class_body", "interface_body", "enum_body":
			out = append(out, n)
			return
		}
		for i := 0; i < int(n.NamedChildCount()); i++ {
			walk(n.NamedChild(i), depth+1)
		}
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		walk(node.NamedChild(i), depth+1)
	}
	return out
}

// cFamilyAnonymousAggregateBodies returns the bodies of the ANONYMOUS aggregates a
// C/C++ member declaration defines inline: the `{ int i; float f; }` of
// `union { int i; float f; } value;`.
//
// cFamilyInlineTypeDefinitions deliberately refuses these, because an anonymous
// aggregate declares no type symbol and its members are not members of the
// enclosing type. They are members of the INSTANCE, which is what the caller
// scopes them to; without that they had no symbol anywhere.
func cFamilyAnonymousAggregateBodies(node *sitter.Node, language string) []*sitter.Node {
	if language != "C" && language != "C++" {
		return nil
	}
	if node.Type() != "field_declaration" {
		return nil
	}
	var out []*sitter.Node
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		switch child.Type() {
		case "struct_specifier", "union_specifier", "enum_specifier", "class_specifier":
		default:
			continue
		}
		body := child.ChildByFieldName("body")
		if validNode(body) && !validNode(child.ChildByFieldName("name")) {
			out = append(out, body)
		}
	}
	return out
}

// cFamilyInlineTypeDefinitions returns the type definitions written inline in a
// C/C++ member declaration (`struct Inner { int value; } inner;`), which the
// member pass would otherwise swallow along with the member.
//
// Only a definition — it must have a body, so `struct Node *next;` names no new
// type — and only a NAMED one. An anonymous aggregate (`union { int i; float
// f; } u;`) declares no type symbol at all, and walking its body would file `i`
// and `f` as members of the enclosing type, which is not where they are reached
// from.
func cFamilyInlineTypeDefinitions(node *sitter.Node, language string) []*sitter.Node {
	if language != "C" && language != "C++" {
		return nil
	}
	if node.Type() != "field_declaration" {
		return nil
	}
	var out []*sitter.Node
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		switch child.Type() {
		case "struct_specifier", "union_specifier", "enum_specifier", "class_specifier":
		default:
			continue
		}
		if validNode(child.ChildByFieldName("body")) && validNode(child.ChildByFieldName("name")) {
			out = append(out, child)
		}
	}
	return out
}

// rAssignmentEntity extracts an R definition from an assignment. The r-lib
// grammar represents `name <- function(args) ...` as a binary_operator with
// lhs/operator/rhs fields; `=`, `<<-`, and the right-assign forms
// (`function(...) ... -> name`) are the same node with a different operator.
// A function_definition value (including the `\(x)` lambda shorthand) yields a
// function; an R6Class/setRefClass call value yields a class (the trivial
// S4/R6 idiom). The name side may be an identifier or a string, as in
// syntactic names like `"myop<-" <- function(x, value) ...`.
//
// The value classification (rAssignedValueKind) recurses through a chained
// assignment: when the value side is itself a binary_operator over the same
// `<-`/`<<-`/`=`/`->`/`->>` operator set (`a <- b <- function() ...`, or the
// right-assign `function() ... -> b -> a`), it unwraps the inner assignment's
// value — rhs, or lhs for the right-assign forms — until it reaches the
// terminal function/class definition, so the outer name inherits that kind.
func rAssignmentEntity(node *sitter.Node, src []byte, scope string) (string, string, bool) {
	operator := node.ChildByFieldName("operator")
	if !validNode(operator) {
		return "", "", false
	}
	target := node.ChildByFieldName("lhs")
	value := node.ChildByFieldName("rhs")
	switch operator.Type() {
	case "<-", "<<-", "=":
	case "->", "->>":
		target, value = value, target
	default:
		return "", "", false
	}
	if !validNode(value) {
		return "", "", false
	}
	name := rAssignmentTargetName(target, src)
	if name == "" {
		return "", "", false
	}
	kind, ok := rAssignedValueKind(value, src)
	if !ok {
		return "", "", false
	}
	if kind == "function" && scope != "" {
		return "method", qualify(scope, name), true
	}
	return kind, name, true
}

// rAssignedValueKind classifies what an R assignment binds, following chained
// assignments (`a <- b <- function() 1`) to the terminal value.
//
// The chain is written by the source, so its length is attacker-controlled and
// the recursion is independent of walkEntitiesScoped's: entityFromNode calls
// this on the whole binary_operator subtree before the walk descends into it.
// Against the parent commit a long enough chain of `a <- ` assignments aborts
// the process with `fatal error: stack overflow`, frames in rAssignedValueKind;
// pinned by TestRAssignmentChainIsBoundedNotFatal.
func rAssignedValueKind(value *sitter.Node, src []byte) (string, bool) {
	return rAssignedValueKindAt(value, src, 0)
}

func rAssignedValueKindAt(value *sitter.Node, src []byte, depth int) (string, bool) {
	if !validNode(value) || depth >= maxParseWalkDepth {
		return "", false
	}
	switch value.Type() {
	case "function_definition":
		return "function", true
	case "call":
		if fn := value.ChildByFieldName("function"); validNode(fn) {
			callee := strings.TrimSpace(fn.Content(src))
			if callee == "R6Class" || callee == "R6::R6Class" || callee == "setRefClass" || callee == "methods::setRefClass" {
				return "class", true
			}
		}
	case "binary_operator":
		operator := value.ChildByFieldName("operator")
		if !validNode(operator) {
			return "", false
		}
		assigned := value.ChildByFieldName("rhs")
		switch operator.Type() {
		case "<-", "<<-", "=":
		case "->", "->>":
			assigned = value.ChildByFieldName("lhs")
		default:
			return "", false
		}
		return rAssignedValueKindAt(assigned, src, depth+1)
	}
	return "", false
}

// rAssignmentTargetName returns the defined name from the target side of an R
// assignment: a plain identifier or a quoted string (syntactic names).
func rAssignmentTargetName(node *sitter.Node, src []byte) string {
	if !validNode(node) {
		return ""
	}
	switch node.Type() {
	case "identifier":
		return strings.TrimSpace(node.Content(src))
	case "string":
		if content := firstNamedChildOfType(node, "string_content"); validNode(content) {
			return strings.TrimSpace(content.Content(src))
		}
	}
	return ""
}

// erlangFunDeclEntity builds the function symbol for an Erlang fun_decl form.
// tree-sitter-erlang parses each clause of a multi-clause function
// (`f(1) -> a;\nf(2) -> b.`) as its own fun_decl form, so a run of consecutive
// fun_decl siblings with the same name/arity is folded into a single symbol:
// the first clause emits an entity spanning the whole run and the later
// clauses emit nothing.
func erlangFunDeclEntity(node *sitter.Node, src []byte) (Entity, bool) {
	name, arity := erlangFunClauseNameArity(node, src)
	if name == "" {
		return Entity{}, false
	}
	if prev := node.PrevNamedSibling(); validNode(prev) && prev.Type() == "fun_decl" {
		if prevName, prevArity := erlangFunClauseNameArity(prev, src); prevName == name && prevArity == arity {
			return Entity{}, false // continuation clause; the run's first clause carries the symbol
		}
	}
	last := node
	for next := last.NextNamedSibling(); validNode(next) && next.Type() == "fun_decl"; next = next.NextNamedSibling() {
		if nextName, nextArity := erlangFunClauseNameArity(next, src); nextName != name || nextArity != arity {
			break
		}
		last = next
	}
	start, end := node.StartByte(), last.EndByte()
	if end <= start || int(end) > len(src) {
		end = node.EndByte()
	}
	block := string(src[start:end])
	signature := name
	if clause := firstNamedChildOfType(node, "function_clause"); validNode(clause) {
		signature = strings.TrimSpace(strings.TrimSuffix(signatureFromNode(clause, src), "->"))
	}
	return Entity{
		Kind:        "function",
		Name:        name,
		Signature:   signature,
		StartLine:   int(node.StartPoint().Row) + 1,
		EndLine:     int(last.EndPoint().Row) + 1,
		BodyHash:    hash(normalize(block)),
		Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
	}, true
}

// erlangFunClauseNameArity returns the function name and arity of a fun_decl's
// first clause. Erlang identifies functions by name/arity, so both are needed
// to decide whether adjacent fun_decl forms are clauses of the same function.
func erlangFunClauseNameArity(node *sitter.Node, src []byte) (string, int) {
	clause := firstNamedChildOfType(node, "function_clause")
	if !validNode(clause) {
		return "", 0
	}
	name := nameFromNode(clause.ChildByFieldName("name"), src)
	arity := 0
	if args := clause.ChildByFieldName("args"); validNode(args) {
		arity = int(args.NamedChildCount())
	}
	return name, arity
}

func elixirCallEntity(node *sitter.Node, src []byte, scope string) (string, string, bool) {
	head := firstNamedChildOfType(node, "identifier")
	if !validNode(head) {
		return "", "", false
	}
	switch strings.TrimSpace(head.Content(src)) {
	case "defmodule":
		if alias := firstDescendantOfType(node, "alias"); validNode(alias) {
			return "module", strings.TrimSpace(alias.Content(src)), true
		}
	case "def", "defp":
		args := firstNamedChildOfType(node, "arguments")
		if !validNode(args) {
			return "", "", false
		}
		for i := 0; i < int(args.NamedChildCount()); i++ {
			child := args.NamedChild(i)
			if !validNode(child) || child.Type() != "call" {
				continue
			}
			if nameNode := firstNamedChildOfType(child, "identifier"); validNode(nameNode) {
				name := strings.TrimSpace(nameNode.Content(src))
				if scope != "" {
					return "method", qualify(scope, name), true
				}
				return "function", name, true
			}
		}
	}
	return "", "", false
}

// juliaDefinitionName returns the name a Julia callable definition binds, given
// its head node: the `signature` child of a long-form `function`/`macro`
// definition, or the left-hand side of a short-form `name(args) = expr`
// assignment. Return-type (`f(x)::T`) and type-parameter (`f(x) where T`)
// wrappers are looked through; a qualified extension method (`Base.show`,
// `Base.:(==)`) keeps its dotted path; a parametric constructor
// (`Foo{T}(x) where T`) binds the type name. Callable-object definitions
// (`function (obj::T)(x)`) and non-definition assignments bind no callable
// name and yield "".
func juliaDefinitionName(head *sitter.Node, src []byte) string {
	inSignature := false
	for validNode(head) {
		switch head.Type() {
		case "signature":
			inSignature = true
			head = head.NamedChild(0)
		case "where_expression", "typed_expression":
			head = head.NamedChild(0)
		case "identifier":
			// A bare identifier signature is a `function name end` zero-method
			// declaration; a bare-identifier assignment LHS is a variable
			// binding, not a callable definition.
			if inSignature {
				return strings.TrimSpace(head.Content(src))
			}
			return ""
		case "call_expression":
			callee := head.NamedChild(0)
			if !validNode(callee) {
				return ""
			}
			switch callee.Type() {
			case "identifier", "operator", "field_expression":
				return strings.TrimSpace(callee.Content(src))
			case "curly_expression", "parametrized_type_expression":
				// Parametric constructor definition, e.g. `Foo{T}(x) where T`.
				if id := firstNamedChildOfType(callee, "identifier"); validNode(id) {
					return strings.TrimSpace(id.Content(src))
				}
				return ""
			default:
				return ""
			}
		default:
			return ""
		}
	}
	return ""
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

// clojureListEntity extracts a symbol from a Clojure `(defX name ...)` list.
// tree-sitter-clojure parses every form as a generic list_lit, so the def-form
// is recognized by inspecting the list head: the head symbol's final segment
// (after any namespace qualifier) must be a known def macro, and the symbol
// name is the next symbol value in the list (metadata attaches to the sym_lit
// node itself in this grammar, and docstrings follow the name, so neither
// interferes).
func clojureListEntity(node *sitter.Node, src []byte) (Entity, bool) {
	values := clojureListValues(node)
	if len(values) < 2 {
		return Entity{}, false
	}
	head := values[0]
	if head.Type() != "sym_lit" {
		return Entity{}, false
	}
	kind, ok := clojureDefKinds[clojureSymName(head, src)]
	if !ok {
		return Entity{}, false
	}
	nameNode := values[1]
	if nameNode.Type() != "sym_lit" {
		return Entity{}, false
	}
	name := clojureSymName(nameNode, src)
	if name == "" {
		return Entity{}, false
	}
	// The header — through the params vector when one directly follows the
	// name — is the signature; the whole form would collapse a large function
	// body into one line.
	sigEnd := nameNode.EndByte()
	if len(values) > 2 && values[2].Type() == "vec_lit" {
		sigEnd = values[2].EndByte()
	}
	signature := node.Content(src)
	if int(sigEnd) > int(node.StartByte()) && int(sigEnd) <= len(src) {
		signature = string(src[node.StartByte():sigEnd])
	}
	signature = strings.Join(strings.Fields(signature), " ")

	block := node.Content(src)
	return Entity{
		Kind:        kind,
		Name:        name,
		Signature:   signature,
		StartLine:   int(node.StartPoint().Row) + 1,
		EndLine:     int(node.EndPoint().Row) + 1,
		BodyHash:    hash(normalize(block)),
		Fingerprint: hash(normalize(entityFingerprintSource(Entity{Name: name, Signature: signature}, block))),
	}, true
}

// clojureListValues returns the value children of a list_lit, skipping
// comments, discard expressions (#_), and metadata attached to the list.
func clojureListValues(node *sitter.Node) []*sitter.Node {
	var values []*sitter.Node
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if !validNode(child) {
			continue
		}
		switch child.Type() {
		case "comment", "dis_expr", "meta_lit", "old_meta_lit":
			continue
		}
		values = append(values, child)
	}
	return values
}

// clojureSymName returns a symbol's name without its namespace qualifier
// (`mu/defn` -> `defn`, `clojure.core/def` -> `def`).
func clojureSymName(node *sitter.Node, src []byte) string {
	if name := node.ChildByFieldName("name"); validNode(name) {
		return strings.TrimSpace(name.Content(src))
	}
	text := strings.TrimSpace(node.Content(src))
	if idx := strings.LastIndex(text, "/"); idx >= 0 && idx+1 < len(text) {
		return text[idx+1:]
	}
	return text
}

func hclBlockName(node *sitter.Node, src []byte) string {
	var parts []string
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if !validNode(child) {
			continue
		}
		switch child.Type() {
		case "identifier", "string_lit":
			if value := hclBlockPart(child, src); value != "" {
				parts = append(parts, value)
			}
		}
	}
	return strings.Join(parts, ".")
}

// hclTopLevelAttribute reports whether an `attribute` node sits directly in the
// file body rather than inside a block. tree-sitter-hcl nests every attribute
// under a `body`, so the distinguishing parent is the body's own parent:
// `config_file` for a top-level setting, `block` for a block argument.
func hclTopLevelAttribute(node *sitter.Node) bool {
	body := node.Parent()
	if !validNode(body) || body.Type() != "body" {
		return false
	}
	root := body.Parent()
	return validNode(root) && root.Type() == "config_file"
}

// hclAttributeName returns the name an HCL attribute binds — the identifier on
// the left of the `=`.
func hclAttributeName(node *sitter.Node, src []byte) string {
	identifier := firstNamedChildOfType(node, "identifier")
	if !validNode(identifier) {
		return ""
	}
	return strings.TrimSpace(identifier.Content(src))
}

func hclBlockPart(node *sitter.Node, src []byte) string {
	if node.Type() == "identifier" {
		return strings.TrimSpace(node.Content(src))
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if validNode(child) && child.Type() == "template_literal" {
			return strings.TrimSpace(child.Content(src))
		}
	}
	return strings.Trim(strings.TrimSpace(node.Content(src)), `"`)
}

func cueFieldName(node *sitter.Node, src []byte) string {
	label := firstNamedChildOfType(node, "label")
	if !validNode(label) {
		return ""
	}
	return strings.TrimSpace(label.Content(src))
}

func luaFunctionName(node *sitter.Node, src []byte) string {
	nameNode := firstNamedChildOfType(node, "function_name")
	if !validNode(nameNode) {
		return nodeName(node, src)
	}
	var parts []string
	for i := 0; i < int(nameNode.NamedChildCount()); i++ {
		child := nameNode.NamedChild(i)
		if validNode(child) && child.Type() == "identifier" {
			parts = append(parts, strings.TrimSpace(child.Content(src)))
		}
	}
	if len(parts) == 0 {
		return strings.TrimSpace(nameNode.Content(src))
	}
	return strings.Join(parts, ".")
}

func firstNamedChildOfType(node *sitter.Node, nodeType string) *sitter.Node {
	if !validNode(node) {
		return nil
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		if validNode(child) && child.Type() == nodeType {
			return child
		}
	}
	return nil
}

// cFamilyDeclaratorName returns the name a C/C++/Objective-C function
// definition declares, read from its `declarator` field rather than from the
// first name node in pre-order. Pre-order finds the RETURN TYPE whenever the
// return type is a named type, so `std::string Config::name() const` was
// extracted as a symbol called `string` — and every other std::string-returning
// function in the repository collapsed onto that same name.
//
// Pointer, array and function declarators nest their target under the same
// `declarator` field, so the name is found by walking that chain; a reference
// declarator nests its target as a plain child instead, so the walk drops to
// firstDeclaratorChild there. C++ adds name shapes C does not have: a member
// definition names its method with `field_identifier`, an out-of-line
// definition names it with `qualified_identifier` (`Config::name`) or
// `destructor_name` (`~Config`), and an overload names it with `operator_name`
// (`operator new`) or `operator_cast` (`operator const char*`). The bare name
// is what is kept, matching the pre-existing extraction of primitive-returning
// members. Anything this walk does not model falls back to the historical
// pre-order identifier search so no declarator shape loses a name it had.
func cFamilyDeclaratorName(node *sitter.Node, src []byte) string {
	declarator := node.ChildByFieldName("declarator")
	if !validNode(declarator) {
		return ""
	}
	for cur := declarator; validNode(cur); {
		switch cur.Type() {
		case "identifier", "field_identifier":
			return strings.TrimSpace(cur.Content(src))
		case "operator_name":
			// An overloaded operator declares its name with `operator_name`
			// (`void *operator new(size_t n)`, `operator delete[]`), whose
			// operator token is anonymous, so the node holds no identifier at
			// all. Without this case the walk drops out to the pre-order
			// identifier search below, which steps straight past the
			// identifier-free operator_name into the parameter list and names
			// the function after its FIRST PARAMETER — `operator new` became
			// `n`, `operator delete` became `p`. The whole spelling is the
			// name, exactly as C++ writes it, with the optional whitespace C++
			// allows between its tokens folded out.
			return canonicalOperatorName(cur.Content(src))
		case "operator_cast":
			// A conversion operator (`operator const char*() const`) is named
			// for the type it converts to, and carries no identifier either;
			// previously it produced no name at all. Its text runs up to the
			// (always present) parameter list, so cutting at the first `(`
			// keeps `operator const char*` and drops `() const`.
			// Cut at the parameter list STRUCTURALLY. The target type can
			// contain parentheses of its own -- `operator decltype(value)()
			// const` and `operator void(*)()` are both valid -- so the first
			// '(' is not reliably the parameter list. Cutting there produced
			// `operator decltype` and `operator void`, collapsing unrelated
			// conversions onto one name and one symbol ID.
			//
			// The operator's parameter list is the LAST parameter list under its
			// declarator child, so the type is everything before that node starts.
			// A function-pointer target contributes an earlier parameter list of
			// its own (`operator void(*)(int)()`), which must remain in the name.
			endByte := cur.EndByte()
			cutAtParams := false
			for i := 0; i < int(cur.ChildCount()); i++ {
				child := cur.Child(i)
				if !validNode(child) || !strings.HasSuffix(child.Type(), "declarator") {
					continue
				}
				params := lastDescendantOfType(child, "parameter_list")
				if validNode(params) && params.StartByte() > cur.StartByte() {
					endByte = params.StartByte()
					cutAtParams = true
					break
				}
			}
			text := nodeTextWithoutComments(cur, endByte, src)
			if !cutAtParams {
				if paren := strings.IndexByte(text, '('); paren >= 0 {
					text = text[:paren]
				}
			}
			if name := canonicalOperatorName(text); name != "" {
				return name
			}
		case "qualified_identifier", "template_function":
			if named := cur.ChildByFieldName("name"); validNode(named) {
				cur = named
				continue
			}
		case "destructor_name":
			if id := firstDescendantOfType(cur, "identifier"); validNode(id) {
				return strings.TrimSpace(id.Content(src))
			}
		}
		next := cur.ChildByFieldName("declarator")
		if !validNode(next) {
			// A `reference_declarator` (`Cell &at(int i)`) hangs the declarator
			// it wraps off an UNNAMED child instead of a `declarator` field, so
			// a field-only walk stops at the `&`. The fallback below then reads
			// the first identifier under it, which for a member function is the
			// first parameter (the method's own name is a `field_identifier`,
			// which that search skips): `Cell &at(int i)` was named `i`.
			next = firstDeclaratorChild(cur)
		}
		if !validNode(next) {
			break
		}
		cur = next
	}
	if id := firstDescendantOfType(declarator, "identifier"); validNode(id) {
		return strings.TrimSpace(id.Content(src))
	}
	return ""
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

// firstDescendantOfType returns the first node of nodeType in a pre-order
// descent of node's subtree.
//
// Depth-budgeted for the same reason as firstNameDescendant above: entityFromNode
// reaches it over a whole declaration subtree before walkEntitiesScoped has
// descended into that subtree, so its recursion is independent of the walk's and
// hits the goroutine stack first. It is the second name-resolution descent on
// that path (C/Objective-C take the function name from the declarator here), so
// bounding only firstNameDescendant would move the abort rather than remove it.
func firstDescendantOfType(node *sitter.Node, nodeType string) *sitter.Node {
	return firstDescendantOfTypeAt(node, nodeType, 0)
}

func firstDescendantOfTypeAt(node *sitter.Node, nodeType string, depth int) *sitter.Node {
	if !validNode(node) || depth >= maxParseWalkDepth {
		return nil
	}
	if node.Type() == nodeType {
		return node
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		if found := firstDescendantOfTypeAt(node.NamedChild(i), nodeType, depth+1); validNode(found) {
			return found
		}
	}
	return nil
}

// lastDescendantOfType returns the last node of nodeType in source order.
// Conversion operators use it to distinguish parameter lists embedded in a
// function-pointer target type from the operator's own final parameter list.
func lastDescendantOfType(node *sitter.Node, nodeType string) *sitter.Node {
	return lastDescendantOfTypeAt(node, nodeType, 0)
}

func lastDescendantOfTypeAt(node *sitter.Node, nodeType string, depth int) *sitter.Node {
	if !validNode(node) || depth >= maxParseWalkDepth {
		return nil
	}
	var found *sitter.Node
	if node.Type() == nodeType {
		found = node
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		if candidate := lastDescendantOfTypeAt(node.NamedChild(i), nodeType, depth+1); validNode(candidate) {
			found = candidate
		}
	}
	return found
}

// nodeTextWithoutComments returns node's source through endByte with comment
// nodes blanked to whitespace. The tree identifies comments structurally, so
// comment-looking text inside a literal remains part of the type expression.
func nodeTextWithoutComments(node *sitter.Node, endByte uint32, src []byte) string {
	if !validNode(node) || node.StartByte() >= endByte || int(endByte) > len(src) {
		return ""
	}
	startByte := node.StartByte()
	text := append([]byte(nil), src[startByte:endByte]...)
	maskCommentDescendants(node, startByte, endByte, text, 0)
	return string(text)
}

func maskCommentDescendants(node *sitter.Node, startByte, endByte uint32, text []byte, depth int) {
	if !validNode(node) || depth >= maxParseWalkDepth || node.StartByte() >= endByte || node.EndByte() <= startByte {
		return
	}
	if node.Type() == "comment" {
		start := maxInt(0, int(node.StartByte()-startByte))
		end := minInt(len(text), int(node.EndByte()-startByte))
		maskBytes(text, start, end)
		return
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		maskCommentDescendants(node.NamedChild(i), startByte, endByte, text, depth+1)
	}
}

func goReceiverName(node *sitter.Node, src []byte) string {
	signature := signatureFromNode(node, src)
	receiverStart := strings.Index(signature, "func (")
	if receiverStart < 0 {
		return ""
	}
	receiver := signature[receiverStart+len("func ("):]
	receiverEnd := strings.Index(receiver, ")")
	if receiverEnd < 0 {
		return ""
	}
	receiver = strings.TrimSpace(receiver[:receiverEnd])
	fields := strings.Fields(receiver)
	if len(fields) == 0 {
		return ""
	}
	name := strings.Trim(fields[len(fields)-1], "*[]")
	if index := strings.LastIndex(name, "."); index >= 0 {
		name = name[index+1:]
	}
	return strings.TrimSpace(name)
}

// cFamilyTagReference reports whether a C-family struct/enum specifier NAMES a
// tag rather than defining one. In C the tag name is part of the type syntax, so
// `struct Ledger *l` and `enum Mode m` parse to the same struct_specifier /
// enum_specifier node type as the definition does — the definition is the one
// carrying a body. Without this check every mention of a type produced another
// "definition" of it: a three-line C file that declares `struct Ledger` once and
// uses it twice emitted three struct symbols at three different lines, and a
// header whose only content is prototypes emitted a phantom definition for each
// parameter type.
//
// A body-less specifier at file scope is a forward declaration
// (`struct Ledger;`) — an incomplete type, not a definition either — so it is
// skipped on the same rule.
func cFamilyTagReference(node *sitter.Node, language string) bool {
	switch language {
	case "C", "C++", "Objective-C":
	default:
		return false
	}
	return !validNode(node.ChildByFieldName("body"))
}

// cFamilyAnonymousSpecifier reports whether a C-family struct/enum specifier
// defines a body under NO tag of its own: `typedef struct {int x;} Point;`, or
// an anonymous struct nested in another type. That is the ordinary way a C type
// is declared — the type's only name is the typedef's, which the enclosing
// type_definition already emits.
//
// The specifier itself must not be emitted, because it has no name to be
// emitted under. nodeName finds no name node and falls through to the first
// identifier in pre-order, which is the first FIELD, so the anonymous struct of
// `typedef struct {int x; int y;} Point;` was emitted as a struct definition
// called `x`. That symbol names nothing that exists: a search for the type finds
// a field name, and a search for the field finds a struct. Skipping it also
// leaves the fields correctly scoped, since "type" scopes its children and the
// typedef is their nearest named container.
func cFamilyAnonymousSpecifier(node *sitter.Node, language string) bool {
	switch language {
	case "C", "C++", "Objective-C":
	default:
		return false
	}
	return !validNode(node.ChildByFieldName("name"))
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

// declaredWithCLinkage reports whether a C-compatible declaration sits inside
// an `extern "C" { ... }` linkage specification.
//
// That block is the ONE construct a C++ header uses to say which of its
// declarations a C translation unit may name, and it is why the dual-use header
// -- the one written precisely so a `.c` can include it -- exists at all. The
// language label follows the FILE, so such a header is labelled C++ (see
// looksLikeCPlusPlusHeader, which fires on the `extern "C"` marker itself), and
// nothing else in a symbol record distinguishes the C-linkage half from the
// templates, overloads, namespaces and classes around it. This flag is that
// distinction; candidateSharesDeclarations is its only consumer.
//
// `extern "C++"` is deliberately not matched: it says the opposite.
func declaredWithCLinkage(ctx context.Context, language string, node *sitter.Node, src []byte) bool {
	switch language {
	case "C", "C++", "Objective-C", "Objective-C++":
	default:
		return false
	}
	linkage := innermostLinkageSpecification(node)
	if !validNode(linkage) || linkageSpecificationName(linkage, src) != "C" {
		return false
	}
	if !cLinkageCompatibleDeclaration(ctx, node, src) {
		return false
	}
	for parent := node.Parent(); validNode(parent) && parent != linkage; parent = parent.Parent() {
		// A C-linkage spelling does not make declarations nested in a C++ class
		// or namespace visible to a C translation unit.
		if cxxLinkageForbiddenAncestor(ctx, parent, src) {
			return false
		}
	}
	return true
}

// innermostLinkageSpecification deliberately stops at the first enclosing
// linkage specification. In particular, an `extern "C++"` nested inside an
// outer `extern "C"` restores C++ linkage for its declarations.
func innermostLinkageSpecification(node *sitter.Node) *sitter.Node {
	for parent := node.Parent(); validNode(parent); parent = parent.Parent() {
		if parent.Type() == "linkage_specification" {
			return parent
		}
	}
	return nil
}

func linkageSpecificationName(node *sitter.Node, src []byte) string {
	value := node.ChildByFieldName("value")
	if !validNode(value) {
		return ""
	}
	return strings.Trim(value.Content(src), `"`)
}

func cxxLinkageForbiddenAncestor(ctx context.Context, node *sitter.Node, src []byte) bool {
	switch node.Type() {
	case "namespace_definition", "class_specifier", "class_declaration":
		return true
	case "struct_specifier", "union_specifier":
		return cxxAggregateMembers(ctx, node, src)
	default:
		return false
	}
}

// cLinkageCompatibleDeclaration filters the C++ declarations that tree-sitter
// still places syntactically inside a linkage_specification but that a C source
// cannot declare or name. Plain C aggregates, unscoped enums, typedefs and
// ordinary functions intentionally remain eligible.
func cLinkageCompatibleDeclaration(ctx context.Context, node *sitter.Node, src []byte) bool {
	switch node.Type() {
	case "class_specifier", "class_declaration", "alias_declaration", "using_declaration":
		return false
	case "enum_specifier", "enum_declaration":
		return !cxxScopedEnum(node, src)
	case "struct_specifier", "union_specifier":
		return !cxxAggregateMembers(ctx, node, src)
	}
	return true
}

func cxxScopedEnum(node *sitter.Node, src []byte) bool {
	fields := strings.Fields(stripCodeLiteralsAndComments(node.Content(src)))
	return len(fields) >= 2 && fields[0] == "enum" && (fields[1] == "class" || fields[1] == "struct")
}

func cxxAggregateMembers(ctx context.Context, node *sitter.Node, src []byte) bool {
	// Tree-sitter C is a compact, more complete compatibility oracle for an
	// aggregate than maintaining a growing list of C++-only member forms. This
	// is reached only after finding `extern "C"` ancestry, so its parser cost is
	// bounded to the exceptional declarations whose linkage we refine.
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(c.GetLanguage())
	ctx, cancel := context.WithTimeout(ctx, treeSitterParseTimeout)
	defer cancel()
	tree, err := parser.ParseCtx(ctx, nil, append([]byte(node.Content(src)), ';', '\n'))
	if tree == nil {
		return true
	}
	defer tree.Close()
	if err != nil || ctx.Err() != nil || tree.RootNode().HasError() {
		return true
	}
	return cxxAggregateHasExplicitMembers(node)
}

func cxxAggregateHasExplicitMembers(node *sitter.Node) bool {
	var visit func(*sitter.Node) bool
	visit = func(current *sitter.Node) bool {
		if !validNode(current) {
			return false
		}
		switch current.Type() {
		case "access_specifier", "template_declaration", "alias_declaration", "using_declaration", "function_definition":
			return true
		case "field_declaration":
			if cxxIncompatibleAggregateField(current) {
				return true
			}
		}
		for i := 0; i < int(current.NamedChildCount()); i++ {
			if visit(current.NamedChild(i)) {
				return true
			}
		}
		return false
	}
	return visit(node)
}

func cxxIncompatibleAggregateField(node *sitter.Node) bool {
	return cxxAggregateFieldHasStorageClass(node) ||
		cxxNestedAggregateWithoutField(node) ||
		cxxMemberFunctionDeclaration(node)
}

// C's grammar accepts a few C++ member shapes that are not C declarations.
// Keep these checks structural and local to the aggregate: the surrounding C
// parse remains the broad compatibility screen, while this catches static
// members and nested tag declarations without a member declarator.
func cxxAggregateFieldHasStorageClass(node *sitter.Node) bool {
	var visit func(*sitter.Node) bool
	visit = func(current *sitter.Node) bool {
		if !validNode(current) {
			return false
		}
		if current.Type() == "storage_class_specifier" {
			return true
		}
		for i := 0; i < int(current.NamedChildCount()); i++ {
			if visit(current.NamedChild(i)) {
				return true
			}
		}
		return false
	}
	return visit(node)
}

func cxxNestedAggregateWithoutField(node *sitter.Node) bool {
	hasTaggedNestedAggregate := false
	for i := 0; i < int(node.NamedChildCount()); i++ {
		child := node.NamedChild(i)
		switch child.Type() {
		case "struct_specifier", "union_specifier", "class_specifier":
			// C11 anonymous struct/union members intentionally have neither a
			// tag nor a declarator. Only a tagged nested declaration without a
			// field declarator is C++-only.
			hasTaggedNestedAggregate = hasTaggedNestedAggregate || validNode(child.ChildByFieldName("name"))
		}
	}
	return hasTaggedNestedAggregate && !validNode(node.ChildByFieldName("declarator"))
}

func cxxMemberFunctionDeclaration(node *sitter.Node) bool {
	var visit func(*sitter.Node) bool
	visit = func(current *sitter.Node) bool {
		if !validNode(current) {
			return false
		}
		if current.Type() == "function_declarator" {
			return !cDeclaratorContainsPointer(current)
		}
		for i := 0; i < int(current.NamedChildCount()); i++ {
			if visit(current.NamedChild(i)) {
				return true
			}
		}
		return false
	}
	return visit(node)
}

func cDeclaratorContainsPointer(node *sitter.Node) bool {
	if !validNode(node) {
		return false
	}
	switch node.Type() {
	case "pointer_declarator", "abstract_pointer_declarator":
		return true
	}
	for i := 0; i < int(node.NamedChildCount()); i++ {
		if cDeclaratorContainsPointer(node.NamedChild(i)) {
			return true
		}
	}
	return false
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

// The Kotlin grammar expects a hidden automatic semicolon even between a
// complete member and the closing class brace. Validate that boundary with
// one retry, keeping all entities and byte offsets from the original tree.
func kotlinMissingMemberSeparators(ctx context.Context, parser *sitter.Parser, root *sitter.Node, src []byte) bool {
	var patched []byte
	last := 0
	var visit func(*sitter.Node, int)
	visit = func(node *sitter.Node, depth int) {
		if depth >= maxParseWalkDepth || !node.HasError() || ctx.Err() != nil {
			return
		}
		for i := 0; i < int(node.NamedChildCount()); i++ {
			visit(node.NamedChild(i), depth+1)
		}
		if node.Type() != "class_body" || node.ChildCount() < 3 {
			return
		}
		close := node.Child(int(node.ChildCount()) - 1)
		i := int(node.ChildCount()) - 2
		for i > 0 && node.Child(i).Type() == "multiline_comment" {
			i--
		}
		member := node.Child(i)
		if close.Type() != "}" || close.IsMissing() || member.Type() != "function_declaration" || member.HasError() || member.EndPoint().Row != close.StartPoint().Row {
			return
		}
		at := int(member.EndByte())
		patched = append(patched, src[last:at]...)
		patched = append(patched, ';')
		last = at
	}
	visit(root, 0)
	if last == 0 || ctx.Err() != nil {
		return false
	}
	next, err := parser.ParseCtx(ctx, nil, append(patched, src[last:]...))
	if next != nil {
		defer next.Close()
	}
	return err == nil && next != nil && validNode(next.RootNode()) && !next.RootNode().HasError()
}
