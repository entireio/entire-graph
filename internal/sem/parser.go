package sem

import (
	"crypto/sha256"
	"encoding/hex"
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

// Bound recursive descent when the host reads declaration syntax.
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

// stopped reports whether a stop predicate exists and has fired. A nil
// predicate is the unbudgeted path and always answers false, so every guard
// built on this is inert -- not merely cheap -- when the caller set no deadline.
func stopped(stop func() bool) bool {
	return stop != nil && stop()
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

func normalize(value string) string {
	fields := strings.Fields(value)
	return strings.Join(fields, " ")
}

func hash(value string) string {
	sum := sha256.Sum256([]byte(value))
	return hex.EncodeToString(sum[:])[:16]
}
