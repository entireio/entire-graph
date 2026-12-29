package sem

import (
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"testing"
	"time"
)

// languageFixture pins what one semantic language must extract from a minimal
// fixture that contains a handful of unmistakable definitions: a function, a
// type, and a member. It exists because a zero-symbol language is invisible in
// aggregate counts — a grammar can keep loading, keep parsing without error,
// and keep being advertised in `capabilities --json` while producing nothing at
// all. Only a per-language assertion catches that.
type languageFixture struct {
	// dir is the fixture directory under testdata/langmatrix.
	dir string
	// symbols are entity records that must appear, written "kind:name".
	symbols []string
	// relations are relation types that must appear at least once.
	relations []string
	// callsGap documents a language whose capability report advertises CALLS
	// while this fixture's idiomatic call form produces none. It is an audited
	// defect list, not a licence: closing one of these fails this test until the
	// entry retires (by removal, or by callsGapHolds below reporting the gap's
	// cause gone), and adding a new one requires justifying it here.
	callsGap string
	// callsGapHolds, when non-nil, is the condition callsGap's stated cause
	// reduces to, evaluated against the extractor on every run: the gap is
	// claimed only while it reports true. It makes an audited gap
	// self-verifying rather than a hand-maintained literal, and it tightens the
	// assertion in both directions. The entry then claims a cause rather than
	// restating its effect, so naming the wrong cause fails here; and the commit
	// that closes the gap retires the entry by flipping the condition, which is
	// what keeps this test order-independent. A literal gap silently disagrees
	// with an extractor fix that lands on a different branch — the two merge
	// cleanly and only the merged tree fails — whereas a condition read from the
	// extractor at run time cannot go stale that way.
	//
	// It receives the fixture's own extraction result, because the two shapes a
	// cause takes need different evidence: a resolution rule is a predicate over
	// the provider, while a missing symbol is only visible in what the fixture
	// produced. Leave it nil for a gap that reduces to neither — an absent
	// scanner or an uninferred type has no witness beyond the missing CALLS
	// itself — and that gap is asserted unconditionally, exactly as before.
	callsGapHolds func(got languageMatrixResult) bool
}

// languageMatrix covers every language in Capabilities().SemanticLanguages.
// TestLanguageMatrixCoversEverySemanticLanguage enforces that, so a language
// added to the registry cannot ship without a fixture, and a language whose
// extraction goes dark fails here instead of going unnoticed.
var languageMatrix = []languageFixture{
	{dir: "bash", symbols: []string{"function:ledger_add", "function:ledger_double"}, relations: []string{"DEFINES", "CALLS"}},
	{dir: "c", symbols: []string{"struct:Ledger", "function:ledger_add", "function:ledger_double"}, relations: []string{"DEFINES", "CALLS", "PARAM_TYPE", "USES_TYPE"}},
	{dir: "clojure", symbols: []string{"class:Ledger", "function:ledger-add", "function:ledger-double"}, relations: []string{"DEFINES", "CALLS"}},
	{dir: "clojurescript", symbols: []string{"class:Ledger", "function:ledger-add", "function:ledger-double"}, relations: []string{"DEFINES", "CALLS"}},
	{
		dir:     "cpp",
		symbols: []string{"class:Ledger", "function:LedgerDouble"},
		// The stack-allocated receiver (`Ledger ledger;`) is now typed, but this
		// fixture is laid out the way C++ is normally written: the method is
		// DECLARED in the class body and DEFINED out of line as
		// `int Ledger::Add(...)`. Neither half yields a container-qualified
		// `Ledger.Add` method — the in-class declaration is not extracted at
		// all, and the out-of-line definition is emitted as a top-level
		// `function:Add` — so the typed receiver has no method to resolve to.
		// A class with an inline method body does resolve
		// (TestCPlusPlusDefaultConstructedReceiverResolvesCalls), which is what
		// isolates the remaining gap to method-symbol qualification rather than
		// to receiver typing.
		relations: []string{"DEFINES", "CONTAINS", "USES_TYPE"},
		callsGap:  "a C++ method declared in the class body and defined out of line as `Type::method` produces no container-qualified method symbol, so a typed receiver has nothing to resolve to",
		// The cause reduces to a MISSING SYMBOL, so it is read from the
		// fixture's own extraction rather than from a predicate over the
		// provider: while the class's declared `Add` yields no method symbol,
		// the typed receiver has nothing to resolve to and the gap holds.
		//
		// This is what keeps the entry order-independent. The commit that
		// extracts in-class method declarations makes `method:Add` appear and
		// retires this entry by doing so, on whatever branch it lands, without
		// having to edit this file. Measured: on this branch the fixture yields
		// class:Ledger, function:Add, function:LedgerDouble, method:total_ and
		// no CALLS; with in-class declarations extracted it yields method:Add
		// and CALLS. Naming the missing symbol rather than the missing CALLS is
		// deliberate — it claims the cause, so a change that produced CALLS by
		// some other route would fail here instead of quietly retiring a gap
		// whose stated reason had not been addressed.
		callsGapHolds: func(got languageMatrixResult) bool { return !got.symbols["method:Add"] },
	},
	{dir: "csharp", symbols: []string{"class:Ledger", "class:LedgerHelper", "field:Total", "method:Add", "method:Double"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "cue", symbols: []string{"field:#Ledger", "field:#Add", "field:ledger"}, relations: []string{"DEFINES", "CONTAINS"}},
	{dir: "dart", symbols: []string{"class:Ledger", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "elixir", symbols: []string{"module:Ledger", "method:add", "method:double"}, relations: []string{"DEFINES", "CONTAINS", "CALLS"}},
	{dir: "erlang", symbols: []string{"module:ledger", "struct:ledger", "function:add", "function:double"}, relations: []string{"DEFINES", "CALLS"}},
	{dir: "fsharp", symbols: []string{"module:Ledger", "type:Ledger", "function:add", "function:double"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "PARAM_TYPE", "USES_TYPE"}},
	{dir: "go", symbols: []string{"type:Ledger", "field:Total", "method:Add", "function:LedgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "USES_TYPE", "READS_FIELD"}},
	{dir: "groovy", symbols: []string{"class:Ledger", "field:total", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "haskell", symbols: []string{"type:Ledger", "function:add", "function:double"}, relations: []string{"DEFINES", "CALLS", "PARAM_TYPE", "USES_TYPE"}},
	{dir: "hcl", symbols: []string{"block:region", "block:ledger", "block:ledger_bucket"}, relations: []string{"DEFINES", "CONFIGURES", "RESOURCE_DEPENDS_ON"}},
	{dir: "java", symbols: []string{"class:Ledger", "field:total", "method:add", "method:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "javascript", symbols: []string{"class:Ledger", "method:constructor", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "julia", symbols: []string{"module:Ledgers", "struct:Ledger", "method:add", "method:double"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS", "PARAM_TYPE", "USES_TYPE"}},
	{dir: "kotlin", symbols: []string{"class:Ledger", "field:total", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "lua", symbols: []string{"function:new", "function:add", "function:ledger_double"}, relations: []string{"DEFINES", "CALLS"}},
	{
		dir:     "objc",
		symbols: []string{"class:Ledger", "method:add", "function:LedgerDouble"},
		// The Rust full profile uses the declared local type to resolve
		// [ledger add:amount]. Go still lacks that receiver inference.
		relations: []string{"DEFINES", "CONTAINS"},
		callsGap:  "the Go engine does not infer the Objective-C local's declared type",
		callsGapHolds: func(languageMatrixResult) bool {
			return os.Getenv("ENTIRE_GRAPH_ENGINE") == "go"
		},
	},
	{dir: "ocaml", symbols: []string{"type:ledger", "module:Ledgers", "function:add", "function:double", "function:identity"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE"}},
	{dir: "perl", symbols: []string{"module:Ledger", "function:new", "function:add", "function:ledger_double"}, relations: []string{"DEFINES", "CALLS"}},
	{dir: "php", symbols: []string{"class:Ledger", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "protobuf", symbols: []string{"message:Ledger", "message:AddRequest", "service:LedgerService", "rpc:Add"}, relations: []string{"DEFINES", "CONTAINS", "HANDLES_GRPC"}},
	{dir: "python", symbols: []string{"class:Ledger", "method:__init__", "method:add", "function:ledger_double"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "r", symbols: []string{"function:make_ledger", "function:ledger_add", "function:ledger_double"}, relations: []string{"DEFINES", "CALLS"}},
	{dir: "ruby", symbols: []string{"class:Ledger", "method:initialize", "method:add", "function:ledger_double"}, relations: []string{"DEFINES", "CONTAINS", "CALLS"}},
	{dir: "rust", symbols: []string{"struct:Ledger", "field:total", "method:add", "function:ledger_double"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "READS_FIELD"}},
	{dir: "scala", symbols: []string{"class:Ledger", "class:LedgerApp", "method:add", "method:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "sql", symbols: []string{"table:ledger", "view:ledger_totals", "function:ledger_add", "function:ledger_double"}, relations: []string{"DEFINES", "CALLS"}},
	{dir: "swift", symbols: []string{"struct:Ledger", "field:total", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS", "IMPORTS"}},
	{dir: "vue", symbols: []string{"component:LedgerPanel", "class:Ledger", "field:total", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS"}},
	{dir: "typescript", symbols: []string{"class:Ledger", "field:total", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS", "READS_FIELD"}},
	{dir: "yaml", symbols: []string{"section:service", "section:routes"}, relations: []string{"DEFINES"}},
	{dir: "zig", symbols: []string{"struct:Ledger", "method:add", "function:ledgerDouble"}, relations: []string{"DEFINES", "CONTAINS", "CALLS", "PARAM_TYPE", "USES_TYPE"}},
	{dir: "zsh", symbols: []string{"function:ledger_add", "function:ledger_double"}, relations: []string{"DEFINES", "CALLS"}},
}

// languageMatrixLanguages maps each fixture directory to the language label the
// provider must report for it. A fixture that silently reroutes to another
// language (or to inventory) would otherwise pass its symbol assertions while
// the language under test is not exercised at all.
var languageMatrixLanguages = map[string]string{
	"apex": "Apex", "astro": "Astro", "svelte": "Svelte",
	"cobol": "COBOL", "fortran": "Fortran",
	"bash": "Bash", "blood": "Blood", "c": "C", "clojure": "Clojure", "clojurescript": "ClojureScript",
	"cpp": "C++", "csharp": "C#", "cue": "CUE", "dart": "Dart", "elixir": "Elixir",
	"erlang": "Erlang", "fsharp": "F#", "go": "Go", "groovy": "Groovy", "haskell": "Haskell",
	"hcl": "HCL", "java": "Java", "javascript": "JavaScript", "julia": "Julia",
	"kotlin": "Kotlin", "lua": "Lua", "markdown": "Markdown", "objc": "Objective-C", "objcpp": "Objective-C++", "ocaml": "OCaml",
	"pascal": "Pascal", "perl": "Perl", "php": "PHP", "powershell": "PowerShell", "protobuf": "Protocol Buffers", "python": "Python",
	"r": "R", "rattle": "Rattle", "ruby": "Ruby", "rust": "Rust", "scala": "Scala", "solidity": "Solidity", "sql": "SQL",
	"swift": "Swift", "typescript": "TypeScript", "vue": "Vue", "yaml": "YAML", "zig": "Zig",
	"zsh": "Zsh", "verilog": "Verilog", "systemverilog": "SystemVerilog",
	"blade": "Blade", "liquid": "Liquid", "razor": "Razor",
	"common-lisp": "Common Lisp", "dreammaker": "DreamMaker", "robot": "Robot Framework", "gdscript": "GDScript",
	"ejs": "EJS", "gherkin": "Gherkin", "qml": "QML",
	"matlab": "MATLAB",
	"vbnet":  "Visual Basic .NET", "xaml": "XAML", "msbuild": "MSBuild Project",
}

func engineLanguageMatrix() []languageFixture {
	if RustEngineEnabled() {
		return append(slices.Clone(languageMatrix), languageFixture{
			dir: "ejs", symbols: []string{"function:formatTotal", "function:showTotal"}, relations: []string{"DEFINES"},
		}, languageFixture{
			dir: "gherkin", symbols: []string{"feature:Ledger balances", "scenario:Post an entry", "scenario:Show a total"}, relations: []string{"DEFINES", "CONTAINS"},
		}, languageFixture{
			dir: "qml", symbols: []string{"component:Ledger", "property:total", "function:post", "component:Badge", "property:label"}, relations: []string{"DEFINES", "CONTAINS"},
		}, languageFixture{
			dir: "objcpp", symbols: []string{"class:Scale", "method:apply", "class:Display", "method:render", "method:refresh", "function:increment"},
			relations: []string{"DEFINES", "CONTAINS", "CALLS"},
		}, languageFixture{
			dir: "vbnet", symbols: []string{"module:Runner", "method:Run", "class:Worker", "interface:IWorker", "struct:Item", "enum:State", "property:Count"},
			relations: []string{"DEFINES", "IMPORTS", "CALLS", "CONSTRUCTS", "EXTENDS", "IMPLEMENTS"},
		}, languageFixture{
			dir: "xaml", symbols: []string{"document:View", "method:OnClick"}, relations: []string{"DEFINES", "USES_TYPE", "CALLS"},
		}, languageFixture{
			dir: "msbuild", symbols: []string{"solution:App", "project:App", "project:Library"}, relations: []string{"DEFINES", "IMPORTS"},
		}, languageFixture{
			dir: "cobol", symbols: []string{"program:LEDGER", "section:MAIN", "paragraph:POST-ENTRY", "program:CHECKER", "copybook:ENTRY"}, relations: []string{"DEFINES", "CONTAINS", "IMPORTS", "CALLS"},
		}, languageFixture{
			dir: "fortran", symbols: []string{"module:ledger", "program:main", "subroutine:post", "function:amount", "type:entry", "interface:check", "subroutine:audit"}, relations: []string{"DEFINES", "CONTAINS", "IMPORTS", "CALLS"},
		}, languageFixture{
			dir: "pascal", symbols: []string{"unit:Main", "program:Desk", "package:Widgets", "class:TMain", "record:TPoint", "interface:IView", "procedure:Refresh", "function:Value", "method:Click", "form:MainForm"},
			relations: []string{"DEFINES", "CONTAINS", "IMPORTS", "CALLS", "EXTENDS", "IMPLEMENTS", "USES_TYPE"},
		}, languageFixture{
			dir: "common-lisp", symbols: []string{"package:ledger", "function:add", "macro:twice", "generic:total", "method:total", "class:account", "struct:entry", "system:ledger", "function:double", "function:report"}, relations: []string{"DEFINES", "CALLS", "IMPORTS"},
		}, languageFixture{
			dir: "dreammaker", symbols: []string{"type:/datum/ledger", "proc:add", "verb:show", "proc:double"}, relations: []string{"DEFINES", "CALLS", "IMPORTS", "EXTENDS", "INHERITS"},
		}, languageFixture{
			dir: "robot", symbols: []string{"test:Ledger Balance", "keyword:Double Value"}, relations: []string{"DEFINES", "CALLS", "IMPORTS"},
		}, languageFixture{
			dir: "gdscript", symbols: []string{"class:Ledger", "class:Balance", "function:double", "signal:changed"}, relations: []string{"DEFINES", "CALLS", "IMPORTS", "EXTENDS", "INHERITS"},
		}, languageFixture{
			dir: "matlab", symbols: []string{"class:Ledger", "property:Total", "method:post", "class:Base", "method:audit", "function:twice", "script:report", "function:open_ledger"},
			relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS", "EXTENDS", "INHERITS"},
		}, languageFixture{
			dir: "svelte", symbols: []string{"component:Panel", "function:calculate", "function:double"}, relations: []string{"DEFINES", "IMPORTS", "CALLS"},
		}, languageFixture{
			dir: "astro", symbols: []string{"component:Panel", "function:calculate", "function:double"}, relations: []string{"DEFINES", "IMPORTS", "CALLS"},
		}, languageFixture{
			dir: "verilog", symbols: []string{"module:core", "module:top", "function:increment"},
			relations: []string{"DEFINES", "CALLS", "CONSTRUCTS", "IMPORTS"},
		}, languageFixture{
			dir: "systemverilog", symbols: []string{"package:protocol", "task:send", "interface:bus", "class:Base", "class:Client", "function:encode", "task:drive"},
			relations: []string{"DEFINES", "CONTAINS", "CALLS", "CONSTRUCTS", "IMPORTS", "EXTENDS"},
		}, languageFixture{
			dir: "blade", symbols: []string{"document:home", "document:card"}, relations: []string{"DEFINES", "CALLS"},
		}, languageFixture{
			dir: "liquid", symbols: []string{"document:home", "document:card"}, relations: []string{"DEFINES", "CALLS"},
		}, languageFixture{
			dir: "razor", symbols: []string{"document:Home", "method:Refresh", "method:Load"}, relations: []string{"DEFINES", "CONTAINS", "IMPORTS", "CALLS"},
		}, languageFixture{
			dir: "apex", symbols: []string{"class:Ledger", "interface:Book", "enum:State", "property:Total", "method:add", "trigger:AccountChange"},
			relations: []string{"DEFINES", "CONTAINS", "EXTENDS", "INHERITS", "IMPLEMENTS", "USES_TYPE", "CALLS", "CONSTRUCTS"},
		}, languageFixture{
			dir: "rattle", symbols: []string{"function:reserve", "ghost:Budget", "ghost:cap", "logic:l"}, relations: []string{"DEFINES", "CALLS", ContractReference, ProofReference, GhostUse},
		}, languageFixture{
			dir: "markdown", symbols: []string{"section:Ledger", "section:Débits"},
			relations: []string{"DEFINES", "X-ENTIRE:REFERENCES"},
		}, languageFixture{
			dir: "powershell", symbols: []string{"function:Invoke-Deploy", "function:Select-Ready", "function:Get-State", "function:Send-Job", "class:Runner", "method:Run", "enum:Stage"},
			relations: []string{"DEFINES", "CONTAINS", "IMPORTS", "CALLS"},
		}, languageFixture{
			dir: "solidity", symbols: []string{
				"contract:Vault", "interface:Sink", "library:Numbers", "struct:Entry", "enum:Status", "event:Saved", "error:Empty", "modifier:active", "field:sink", "method:deposit", "function:check",
			},
			relations: []string{"DEFINES", "CONTAINS", "IMPORTS", "INHERITS", "USES_TYPE", "CALLS", "EMITS"},
		}, languageFixture{
			dir: "blood", symbols: []string{
				"namespace:app", "struct:Ledger", "field:total", "enum:Status", "variant:Ok", "trait:Addable", "impl:app.impl Addable for Ledger", "service:Store", "layer:MemStore", "bundle:Env", "method:add", "function:ledger_double", "test:ledger works",
			},
			relations: []string{"DEFINES", "CONTAINS", "CALLS", "IMPLEMENTS", "OVERRIDES", "PARAM_TYPE", "RETURNS_TYPE", "RESOURCE_DEPENDS_ON", "CONFIGURES", "TESTS", "USES_TYPE", "CONSTRUCTS"},
		})
	}
	return languageMatrix
}

type languageMatrixResult struct {
	language  string
	symbols   map[string]bool
	relations map[string]bool
	symbolLen int
}

func runLanguageFixture(t *testing.T, dir string) languageMatrixResult {
	t.Helper()
	repo := t.TempDir()
	src := filepath.Join("testdata", "langmatrix", dir)
	files, err := os.ReadDir(src)
	if err != nil {
		t.Fatalf("read fixture %s: %v", dir, err)
	}
	if len(files) == 0 {
		t.Fatalf("fixture %s has no files", dir)
	}
	for _, file := range files {
		content, err := os.ReadFile(filepath.Join(src, file.Name()))
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(repo, file.Name()), content, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	out := languageMatrixResult{symbols: map[string]bool{}, relations: map[string]bool{}}
	err = StreamSnapshot(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true}, func(record any) error {
		switch rec := record.(type) {
		case SymbolRecord:
			out.symbols[rec.Kind+":"+rec.Name] = true
			out.symbolLen++
		case RelationRecord:
			out.relations[rec.Type] = true
		case FileRecord:
			if rec.Language != "" {
				out.language = rec.Language
			}
		}
		return nil
	})
	if err != nil {
		t.Fatalf("snapshot %s: %v", dir, err)
	}
	return out
}

// TestLanguageExtractionMatrix asserts that every semantic language extracts
// real symbols and real relations from a minimal fixture. The failure mode it
// guards against is a grammar that loads, parses without error, and yields
// nothing: aggregate symbol counts across a repository never reveal it, and
// `capabilities --json` keeps advertising the language regardless.
func TestLanguageExtractionMatrix(t *testing.T) {
	t.Parallel()
	for _, fixture := range engineLanguageMatrix() {
		t.Run(fixture.dir, func(t *testing.T) {
			t.Parallel()
			got := runLanguageFixture(t, fixture.dir)

			if want := languageMatrixLanguages[fixture.dir]; got.language != want {
				t.Fatalf("fixture %s parsed as language %q, want %q", fixture.dir, got.language, want)
			}
			if got.symbolLen == 0 {
				t.Fatalf("fixture %s produced no symbols at all: the grammar loads but extracts nothing", fixture.dir)
			}
			for _, want := range fixture.symbols {
				if !got.symbols[want] {
					t.Errorf("fixture %s is missing symbol %q; got %v", fixture.dir, want, matrixSortedKeys(got.symbols))
				}
			}
			for _, want := range fixture.relations {
				if !got.relations[want] {
					t.Errorf("fixture %s is missing relation %q; got %v", fixture.dir, want, matrixSortedKeys(got.relations))
				}
			}
		})
	}
}

// TestLanguageMatrixCallsGapsAreExactlyAsAudited pins the languages that
// advertise CALLS in `capabilities --json` yet extract none from an idiomatic
// call site. Both directions are failures worth knowing about: a new entry
// means a language went dark, and a stale entry means a fix landed without the
// audited gap list being retired with it.
//
// The audit is read from the extractor wherever a gap reduces to a checkable
// condition (see callsGapHolds), so a gap closes itself in the same commit that
// closes it in the extractor. That is what makes the assertion safe to state
// exactly: a gap pinned only as a literal disagrees with a fix that lands on a
// different branch, and because the two touch different files they merge
// cleanly and fail only afterwards, on a tree neither author tested.
func TestLanguageMatrixCallsGapsAreExactlyAsAudited(t *testing.T) {
	t.Parallel()
	claimsCalls := map[string]bool{}
	for language, relations := range relationSupportByLanguage() {
		for _, relation := range relations {
			if relation == "CALLS" {
				claimsCalls[language] = true
			}
		}
	}
	for _, fixture := range engineLanguageMatrix() {
		t.Run(fixture.dir, func(t *testing.T) {
			t.Parallel()
			language := languageMatrixLanguages[fixture.dir]
			if !claimsCalls[language] {
				if fixture.callsGap != "" {
					t.Fatalf("%s does not advertise CALLS, so it cannot have an audited CALLS gap", language)
				}
				return
			}
			got := runLanguageFixture(t, fixture.dir)
			auditedGap := fixture.callsGap
			if auditedGap != "" && fixture.callsGapHolds != nil && !fixture.callsGapHolds(got) {
				// The gap's stated cause no longer holds, so the entry has
				// retired itself and the language is now held to the same
				// standard as every other language that advertises CALLS.
				auditedGap = ""
			}
			switch {
			case got.relations["CALLS"] && auditedGap != "":
				t.Fatalf("%s now extracts CALLS; remove its audited gap (%s) from languageMatrix", language, auditedGap)
			case !got.relations["CALLS"] && auditedGap == "":
				if fixture.callsGap != "" {
					t.Fatalf("%s still extracts no CALLS, but its audited gap (%s) reports itself closed; callsGapHolds names the wrong cause", language, fixture.callsGap)
				}
				t.Fatalf("%s advertises CALLS but extracted none from its fixture; relations seen: %v", language, matrixSortedKeys(got.relations))
			}
		})
	}
}

// TestLanguageMatrixCoversEverySemanticLanguage keeps the fixture set and the
// parser registry in lockstep. Without it a language could be registered,
// counted in `capabilities --json`, documented as supported, and never once be
// shown to extract anything.
func TestLanguageMatrixCoversEverySemanticLanguage(t *testing.T) {
	t.Parallel()
	covered := map[string]bool{}
	for _, fixture := range engineLanguageMatrix() {
		language, ok := languageMatrixLanguages[fixture.dir]
		if !ok {
			t.Fatalf("fixture %q has no entry in languageMatrixLanguages", fixture.dir)
		}
		if covered[language] {
			t.Fatalf("language %q has more than one matrix fixture", language)
		}
		covered[language] = true
	}
	for _, language := range Capabilities().SemanticLanguages {
		if !covered[language] {
			t.Errorf("semantic language %q has no fixture in testdata/langmatrix; add one so it cannot go dark unnoticed", language)
		}
		delete(covered, language)
	}
	for language := range covered {
		t.Errorf("matrix fixture covers %q, which is not a semantic language", language)
	}
}

func TestObjectiveCppLanguageTier(t *testing.T) {
	const language = "Objective-C++"
	for _, engine := range []string{"rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			semantic := engine == "rust"
			report := Capabilities()
			if slices.Contains(report.SemanticLanguages, language) != semantic ||
				slices.Contains(report.InventoryOnlyLanguages, language) == semantic ||
				slices.Contains(report.RelationSupportByLanguage[language], "CALLS") != semantic ||
				InventoryOnlyLanguage(language) == semantic {
				t.Fatalf("%s reports inconsistent %s coverage", engine, language)
			}
			tiers := languageTiersForEngine(map[string]struct{}{language: {}}, semantic)
			want := "inventory-only"
			if semantic {
				want = "semantic"
			}
			if tiers[language] != want {
				t.Fatalf("tier = %q, want %q", tiers[language], want)
			}
		})
	}
}

// The public profile filter runs after native resolution. Checking only the
// engine's call candidates would miss a change to what fast actually emits.
func TestObjectiveCppCallProfiles(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	const source = `static int tick() { return 1; }
struct Dial {
    int read() { return tick(); }
    static int count() { return 2; }
};
@implementation Panel
- (int)poll { Dial d; return d.read() + Dial::count(); }
@end
`
	repo := t.TempDir()
	if err := os.WriteFile(filepath.Join(repo, "Panel.mm"), []byte(source), 0o644); err != nil {
		t.Fatal(err)
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
			snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", opts)
			if err != nil || len(snap.Header.PartialFailures) != 0 {
				t.Fatalf("snapshot error %v, failures %v", err, snap.Header.PartialFailures)
			}
			names := make(map[string]string)
			for _, s := range snap.Symbols {
				names[s.ID] = s.QualifiedName
			}
			var got, want []string
			for _, r := range snap.Relations {
				if r.Type == "CALLS" {
					got = append(got, names[r.FromID]+" -> "+names[r.ToID]+" "+r.Resolution)
				}
			}
			if profile != ProfileSyntaxOnly {
				want = append(want, "Dial.read -> tick exact")
			}
			if profile == ProfileFull {
				want = append(want, "Panel.poll -> Dial.count type_inferred", "Panel.poll -> Dial.read type_inferred")
			}
			slices.Sort(got)
			if !slices.Equal(got, want) {
				t.Fatalf("calls = %v, want %v", got, want)
			}
		})
	}
}

func TestObjectiveCppChangeParser(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	p, err := newChangeParser(t.Context(), time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer p.abort()
	source, err := os.ReadFile(filepath.Join("testdata", "langmatrix", "objcpp", "Scale.mm"))
	if err != nil {
		t.Fatal(err)
	}
	for _, suffix := range []string{"", "int broken( {"} {
		entities, language, status, err := p.parse(t.Context(), "Scale.mm", string(source)+suffix)
		if err != nil || language != "Objective-C++" || status.ParseError != (suffix != "") ||
			(status.ParseError && status.Code != "E_PARSE_ERROR") {
			t.Fatalf("language=%q status=%+v err=%v", language, status, err)
		}
		var names []string
		for _, e := range entities {
			names = append(names, e.Kind+":"+e.Name)
		}
		if !slices.Equal(names, []string{"function:increment", "class:Scale", "method:Scale.apply", "class:Display", "method:Display.render:", "method:Display.refresh"}) {
			t.Fatalf("unexpected declarations with suffix %q: %v", suffix, names)
		}
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
}

func TestGoModuleRoutingAndCapabilities(t *testing.T) {
	for _, engine := range []string{"", "go", "rust"} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		if engine == "" {
			engine = "rust"
		}
		want := engine == "rust"
		if spec, ok := languageForPath("sub/go.mod"); ok != want || ok && spec.language != "Go Module" {
			t.Fatalf("%s go.mod routing = %q, %t", engine, spec.language, ok)
		}
		if _, ok := languageForPath("other.mod"); ok {
			t.Fatalf("%s treated unrelated .mod file as a manifest", engine)
		}
		if _, eligible := sourceFileLanguage("sub/go.mod", ""); eligible {
			t.Fatalf("%s counted go.mod as source in graph health", engine)
		}
		report := Capabilities()
		if report.Engine != engine || slices.Contains(report.InventoryOnlyLanguages, "Go Module") != want {
			t.Fatalf("%s Go Module capability disagrees with routing", engine)
		}
	}
}

// TestDocumentedLanguageListsMatchTheRegistry reconciles both lists in
// docs/language-support.md with the parser registry. The two drifted apart in
// peregrine — Kotlin stayed documented as tier-1 support long after its
// extractor stopped producing symbols — and a docs list that is not checked is
// a list that will drift. The inventory-only list is checked too: it is the
// larger of the two, and the tier a language is documented under is what tells
// a reader whether call/type analysis is claimed for it at all.
func TestDocumentedLanguageListsMatchTheRegistry(t *testing.T) {
	t.Parallel()
	capabilities := Capabilities()
	for _, tier := range []struct {
		heading    string
		registered []string
	}{
		{"## Semantic Languages", capabilities.SemanticLanguages},
		{"## Inventory-Only Languages", capabilities.InventoryOnlyLanguages},
	} {
		documented := documentedLanguages(t, tier.heading)
		if capabilities.Engine != "rust" && tier.heading == "## Inventory-Only Languages" {
			documented["Arduino"] = true
			documented["Metal"] = true
			delete(documented, "Go Module") // Rust-only filename support.
		}
		if !RustEngineEnabled() {
			if tier.heading == "## Semantic Languages" {
				delete(documented, "COBOL")
				delete(documented, "Fortran")
				delete(documented, "Visual Basic .NET")
				delete(documented, "MSBuild Project")
				delete(documented, "XAML")
				delete(documented, "Astro")
				delete(documented, "Svelte")
				delete(documented, "Markdown")
				delete(documented, "Objective-C++")
				delete(documented, "Verilog")
				delete(documented, "SystemVerilog")
				delete(documented, "Apex")
				delete(documented, "PowerShell")
				delete(documented, "Razor")
				delete(documented, "Blade")
				delete(documented, "Liquid")
				delete(documented, "Solidity")
				delete(documented, "Rattle")
				delete(documented, "Blood")
				delete(documented, "Pascal")
				delete(documented, "MATLAB")
				for _, language := range []string{"Common Lisp", "GDScript", "DreamMaker", "Robot Framework", "EJS", "Gherkin", "QML"} {
					delete(documented, language)
				}
			} else {
				documented["Visual Basic .NET"], documented["MSBuild Project"] = true, true
				documented["Astro"], documented["Svelte"] = true, true
				documented["COBOL"] = true
				documented["Markdown"] = true
				documented["Objective-C++"] = true
				documented["Solidity"] = true
				documented["Blood"] = true
				documented["Pascal"] = true
				documented["MATLAB"] = true
				documented["Common Lisp"], documented["GDScript"], documented["DM"] = true, true, true
				documented["Blade"], documented["Razor"] = true, true
				// Rust-only names and languages selected from content.
				for _, language := range append([]string{"Literate Haskell", "PLSQL", "BitBake"}, rustContentLanguages...) {
					delete(documented, language)
				}
			}
		}
		if len(documented) == 0 {
			t.Fatalf("docs/language-support.md has no %q list", tier.heading)
		}
		for _, language := range tier.registered {
			if !documented[language] {
				t.Errorf("language %q is registered under %q but undocumented", language, tier.heading)
			}
			delete(documented, language)
		}
		for language := range documented {
			t.Errorf("docs/language-support.md lists %q under %q, but it is not registered there", language, tier.heading)
		}
	}
}

func documentedLanguages(t *testing.T, heading string) map[string]bool {
	t.Helper()
	data, err := os.ReadFile(filepath.Join("..", "..", "docs", "language-support.md"))
	if err != nil {
		t.Fatal(err)
	}
	out := map[string]bool{}
	inSection := false
	for _, line := range strings.Split(string(data), "\n") {
		if strings.HasPrefix(line, "## ") {
			inSection = strings.TrimSpace(line) == heading
			continue
		}
		if inSection && strings.HasPrefix(line, "- ") {
			out[strings.TrimSpace(strings.TrimPrefix(line, "- "))] = true
		}
	}
	return out
}

func matrixSortedKeys(set map[string]bool) []string {
	out := make([]string, 0, len(set))
	for key := range set {
		out = append(out, key)
	}
	sort.Strings(out)
	return out
}
