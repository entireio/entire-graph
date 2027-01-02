package sem

import (
	"context"
	"path/filepath"
	"strings"
	"testing"
)

// Issue #325: a symbol whose grammar wraps it in a node holding the syntax in
// front of it started AFTER that syntax. A decorated Python function began at
// `def`, below its decorators, and a C++ template at the declaration after
// `template<...>`. Search prints a symbol's own lines and marks them [complete]
// so an agent can skip the re-read, so the agent was told it had the whole
// definition while the decorators that change what it does were missing.

const decoratedPythonSource = `import functools


@logged
@functools.lru_cache(
    maxsize=None,
)
def fibonacci_number(n):
    return n


class Service:
    @property
    def service_status(self):
        return "ok"

    def plain_method(self):
        return 1


@dataclass
class Point:
    x: int
`

func TestDecoratedPythonDefinitionsStartAtTheirFirstDecorator(t *testing.T) {
	t.Parallel()
	entities := memberIndex(t, "app.py", decoratedPythonSource)
	lines := strings.Split(decoratedPythonSource, "\n")
	for _, tc := range []struct {
		key                           string
		start, declaration, name, end int
		spanPrefix, sigOf             string
	}{
		{"function:fibonacci_number", 4, 8, 8, 9, "@logged\n@functools.lru_cache(", "def fibonacci_number(n)"},
		{"method:Service.service_status", 13, 14, 14, 15, "@property\n    def service_status", "def service_status(self)"},
		{"method:Service.plain_method", 17, 0, 17, 18, "def plain_method", "def plain_method(self)"},
		{"class:Point", 21, 22, 22, 23, "@dataclass\nclass Point", "class Point"},
	} {
		entity, ok := entities[tc.key]
		if !ok {
			t.Fatalf("missing %s: %v", tc.key, mapKeys(entities))
		}
		if entity.StartLine != tc.start || entity.EndLine != tc.end {
			t.Errorf("%s spans %d-%d, want %d-%d", tc.key, entity.StartLine, entity.EndLine, tc.start, tc.end)
		}
		if got := strings.TrimLeft(strings.Join(lines[entity.StartLine-1:entity.EndLine], "\n"), " "); !strings.HasPrefix(got, tc.spanPrefix) {
			t.Errorf("%s span starts %q, want prefix %q", tc.key, got, tc.spanPrefix)
		}
		checkDeclarationKeptItsStart(t, tc.key, entity, decoratedPythonSource, tc.declaration, tc.sigOf)
		// The name line stays on `def`/`class`, which is what renderers anchor on.
		if entity.nameLine != tc.name {
			t.Errorf("%s name line = %d, want %d", tc.key, entity.nameLine, tc.name)
		}
		// The signature is unchanged, so a symbol keeps its ID and any #sig: suffix.
		if entity.Signature != tc.sigOf {
			t.Errorf("%s signature = %q, want %q", tc.key, entity.Signature, tc.sigOf)
		}
	}
}

// checkDeclarationKeptItsStart checks that the declaration keeps its own start,
// below the decorators, for the relation scans: its line and its byte range.
func checkDeclarationKeptItsStart(t *testing.T, key string, entity Entity, source string, line int, prefix string) {
	t.Helper()
	if entity.declarationLine != line {
		t.Errorf("%s declaration line = %d, want %d", key, entity.declarationLine, line)
	}
	if got := source[entity.sourceStartByte:entity.sourceEndByte]; !strings.HasPrefix(got, prefix) {
		t.Errorf("%s declaration source starts %q, want prefix %q", key, got, prefix)
	}
}

// A decorator edit is an edit to the definition: the body hash covers the same
// source the symbol now reports.
func TestPythonDecoratorEditChangesTheBodyHash(t *testing.T) {
	t.Parallel()
	cached := memberIndex(t, "a.py", "@functools.cache\ndef load(path):\n    return path\n")["function:load"]
	memoized := memberIndex(t, "a.py", "@functools.lru_cache\ndef load(path):\n    return path\n")["function:load"]
	if cached.BodyHash == "" || cached.BodyHash == memoized.BodyHash {
		t.Fatalf("decorator edit kept body hash %q", cached.BodyHash)
	}
	if cached.Signature != memoized.Signature {
		t.Fatalf("decorator edit changed the signature: %q vs %q", cached.Signature, memoized.Signature)
	}
}

const templatedCPlusPlusSource = `#include <vector>

template <typename T>
T accumulate_values(const std::vector<T>& values) {
    T total{};
    return total;
}

template <typename T>
class Box {
public:
    template <typename U>
    U scale_entry(U value) {
        return value;
    }
    template <typename U>
    U convert(U value);
};

template <typename T>
template <typename U>
U Box<T>::convert(U value) {
    return value;
}

template <>
int accumulate_values<int>(const std::vector<int>& values) {
    return 0;
}

int untemplated(int v) {
    return v;
}
`

func TestCPlusPlusTemplateDefinitionsStartAtTheirOutermostHead(t *testing.T) {
	t.Parallel()
	entities, _ := fixtureParser{}.Parse("calc.cpp", templatedCPlusPlusSource)
	lines := strings.Split(templatedCPlusPlusSource, "\n")
	found := map[string]bool{}
	for _, entity := range entities {
		start, end, ok := wantedTemplatedSpan(entity)
		if !ok {
			continue
		}
		key := entity.Kind + ":" + entity.Name + ":" + entity.Signature
		found[key] = true
		if entity.StartLine != start || entity.EndLine != end {
			t.Errorf("%s spans %d-%d, want %d-%d", key, entity.StartLine, entity.EndLine, start, end)
		}
		checkTemplatedHeadLines(t, key, entity, lines)
		if entity.nameLine < entity.StartLine || entity.nameLine > entity.EndLine {
			t.Errorf("%s name line %d outside %d-%d", key, entity.nameLine, entity.StartLine, entity.EndLine)
		}
	}
	if len(found) != 7 {
		t.Fatalf("matched %d of 7 symbols: %v", len(found), found)
	}
}

// checkTemplatedHeadLines checks that a templated symbol's span starts at its
// head while the relation scans start at the declaration itself, below every
// head that the declaration node does not already hold.
func checkTemplatedHeadLines(t *testing.T, key string, entity Entity, lines []string) {
	t.Helper()
	span := strings.TrimLeft(strings.Join(lines[entity.StartLine-1:entity.EndLine], "\n"), " ")
	if entity.Name != "untemplated" && !strings.HasPrefix(span, "template") {
		t.Errorf("%s span starts %q, want its template head", key, span)
	}
	if declaration := strings.TrimSpace(lines[entityRelationStartLine(entity)-1]); strings.HasPrefix(declaration, "template") && entity.declarationLine != 0 {
		t.Errorf("%s relation scans start on head line %q", key, declaration)
	}
}

// wantedTemplatedSpan gives the lines a symbol of templatedCPlusPlusSource
// should span, and false for a symbol the test does not check.
func wantedTemplatedSpan(entity Entity) (start, end int, ok bool) {
	switch {
	case entity.Name == "accumulate_values" && entity.StartLine < 20:
		return 3, 7, true
	case entity.Name == "accumulate_values":
		return 26, 29, true
	case entity.Kind == "class" && entity.Name == "Box":
		return 9, 18, true
	case entity.Name == "Box.scale_entry":
		return 12, 15, true
	case entity.Name == "Box.convert" && entity.bodyless:
		return 16, 17, true
	case strings.HasSuffix(entity.Name, "convert"):
		// Two heads: the class template's and the member template's.
		return 20, 24, true
	case entity.Name == "untemplated":
		return 31, 33, true
	}
	return 0, 0, false
}

// Definitions keep the signature the declaration node gives them: the head
// moves into the source range and body hash, not into a #sig: suffix.
func TestCPlusPlusTemplateHeadEditChangesTheBodyHashNotTheSignature(t *testing.T) {
	t.Parallel()
	one := memberIndex(t, "a.cpp", "template <typename T>\nT first(T v) {\n    return v;\n}\n")["function:first"]
	two := memberIndex(t, "a.cpp", "template <class T>\nT first(T v) {\n    return v;\n}\n")["function:first"]
	if one.BodyHash == "" || one.BodyHash == two.BodyHash {
		t.Fatalf("template head edit kept body hash %q", one.BodyHash)
	}
	if one.Signature != two.Signature || strings.Contains(one.Signature, "template") {
		t.Fatalf("signatures %q and %q, want both unchanged by the head", one.Signature, two.Signature)
	}
}

// The Python decorator route scans walk UP from the `def` line. Starting them
// at the symbol's first line, which is now its first decorator, found only that
// one, so a route written below another decorator lost its HANDLES_ROUTE.
func TestPythonRouteBelowAnotherDecoratorKeepsItsRoute(t *testing.T) {
	t.Parallel()
	source := "@login_required\n@app.route(\"/inner\")\ndef inner_route():\n    return 1\n\n\n@app.get(\"/outer\")\n@login_required\ndef outer_route():\n    return 2\n"
	entities, _ := fixtureParser{}.Parse("app.py", source)
	routes := map[string]string{}
	literals := map[string][]string{}
	for _, symbol := range entitySymbols("local/example", "app.py", "Python", entities) {
		for _, decorator := range pythonRouteDecoratorsNearSymbol(source, symbol) {
			routes[symbol.Name] = decorator.Route
		}
		literals[symbol.Name] = pythonDecoratorRouteLiterals(source, symbol)
	}
	for name, want := range map[string]string{"inner_route": "/inner", "outer_route": "/outer"} {
		if routes[name] != want {
			t.Errorf("%s route = %q, want %q (all: %v)", name, routes[name], want, routes)
		}
		if got := literals[name]; len(got) != 1 || got[0] != want {
			t.Errorf("%s route literals = %v, want [%s]", name, got, want)
		}
	}
}

// End to end: the search result for a decorated function carries its
// decorators, and the complete-symbol signal still certifies it.
func TestSearchCertifiesADecoratedFunctionWithItsDecorators(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "app.py", decoratedPythonSource)
	response, err := SearchRepository(context.Background(), repo, "test", "fibonacci_number", SearchOptions{
		Worktree:     true,
		Profile:      ProfileFull,
		TopK:         1,
		DisableCache: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(response.Results) == 0 {
		t.Fatal("no results")
	}
	top := response.Results[0]
	if top.SymbolName != "fibonacci_number" || top.SnippetStartLine != 4 || top.SnippetEndLine != 9 {
		t.Fatalf("top result %s %d-%d, want fibonacci_number 4-9", top.SymbolName, top.SnippetStartLine, top.SnippetEndLine)
	}
	if !strings.HasPrefix(top.Snippet, "@logged\n@functools.lru_cache(") {
		t.Fatalf("snippet starts %q, want the decorators", top.Snippet)
	}
	if !hasSearchSignal(top, searchCompleteSymbolSignal) {
		t.Fatalf("signals = %v, want %s", top.Signals, searchCompleteSymbolSignal)
	}
}

// A renamed decorated function or function template with an unchanged body is
// still a rename. The fingerprint leaves the name out by dropping the
// declaration's first line, so computing it over the wrapper-inclusive block
// would drop a decorator or template head instead and keep the name in.
func TestRenamedWrappedDefinitionKeepsItsFingerprint(t *testing.T) {
	t.Parallel()
	for _, test := range []struct {
		path, before, after, edited string
	}{
		{
			path:   "a.py",
			before: "@cached\ndef old_name(x):\n    return x\n",
			after:  "@cached\ndef new_name(x):\n    return x\n",
			edited: "@memoized\ndef old_name(x):\n    return x\n",
		},
		{
			path:   "a.cpp",
			before: "template <typename T>\nT old_name(T v) {\n    return v;\n}\n",
			after:  "template <typename T>\nT new_name(T v) {\n    return v;\n}\n",
			edited: "template <class T>\nT old_name(T v) {\n    return v;\n}\n",
		},
	} {
		t.Run(test.path, func(t *testing.T) {
			t.Parallel()
			before := memberIndex(t, test.path, test.before)["function:old_name"]
			after := memberIndex(t, test.path, test.after)["function:new_name"]
			edited := memberIndex(t, test.path, test.edited)["function:old_name"]
			if before.Fingerprint == "" || before.Fingerprint != after.Fingerprint {
				t.Fatalf("rename changed fingerprint %q to %q", before.Fingerprint, after.Fingerprint)
			}
			if before.Fingerprint == edited.Fingerprint {
				t.Fatalf("wrapper edit kept fingerprint %q", before.Fingerprint)
			}
			changes, removed, added := compareEntities([]Entity{before}, []Entity{after}, false)
			if len(removed) != 0 || len(added) != 0 || len(changes) != 1 || changes[0].Type != "renamed" {
				t.Fatalf("changes=%#v removed=%#v added=%#v, want one rename", changes, removed, added)
			}
		})
	}
}

// The relation scans read a symbol from its declaration's own first line, so
// the decorators and template heads its span now starts at change none of its
// relations. A decorator's calls stay with the module, resolved through the
// module's imports (an aliased decorator keeps its edge), and a decorator
// argument spelled like a parameter is not the function forwarding it.
func TestCallsInAWrapperStayWithTheFile(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "plugins.py", "def register_plugin(name):\n    return lambda cls: cls\n\n\n@register_plugin(\"x\")\nclass Plugin:\n    pass\n\n\n@register_plugin(\"y\")\ndef helper():\n    return 1\n")
	writeFile(t, repo, "decorators.py", "def register(name):\n    return lambda fn: fn\n\n\ndef configure(value):\n    return lambda fn: fn\n")
	writeFile(t, repo, "app.py", "from decorators import register as reg\nfrom decorators import configure\n\nvalue = 1\n\n\n@reg(\"x\")\ndef handler():\n    return 1\n\n\n@configure(value)\ndef handle(value):\n    return value\n")
	writeFile(t, repo, "box.cpp", "constexpr bool is_small() { return true; }\n\ntemplate <typename T, bool B = is_small()>\nclass Box {\npublic:\n    T value;\n};\n")
	// A tool handler also gets a synthetic tool record over the same lines, and the file-level
	// scan masks that record's lines as well as the handler's.
	writeFile(t, repo, "tools.py", "from decorators import register\n\n\n@register(\"t\")\ndef execute_tool_handler(request):\n    return request\n")
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	var calls []RelationRecord
	for _, relation := range snapshot.Relations {
		if relation.Type == "CALLS" {
			calls = append(calls, relation)
		}
	}
	for _, want := range [][2]string{
		{":file:plugins.py", ":function:register_plugin"},
		{":file:app.py", "decorators.py:function:register"},
		{":file:app.py", "decorators.py:function:configure"},
		{":file:box.cpp", ":function:is_small"},
		{":file:tools.py", "decorators.py:function:register"},
	} {
		if _, ok := relationWithEndpoints(calls, want[0], want[1]); !ok {
			t.Errorf("no CALLS %s -> %s in %#v", want[0], want[1], calls)
		}
	}
	for _, unwanted := range [][2]string{
		{":function:helper", ":function:register_plugin"},
		{":function:handler", ":function:register"},
		{":function:handle", ":function:configure"},
		{":function:execute_tool_handler", ":function:register"},
		{":tool:execute_tool_handler", ":function:register"},
	} {
		if relation, ok := relationWithEndpoints(snapshot.Relations, unwanted[0], unwanted[1]); ok {
			t.Errorf("decorator relation %s %s -> %s", relation.Type, relation.FromID, relation.ToID)
		}
	}
}

// The type card renders a container from its declaration's own lines and drops one whose text
// opens a parenthesis before the name. Rendered from StartLine, a decorated class would start at
// `@dataclass(frozen=True)` and be dropped, so the card renders from the line below its decorators,
// as it did before StartLine covered them.
func TestTypeCardRendersADecoratedClassFromItsDeclaration(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "shapes.py", "from dataclasses import dataclass\n\n\n@dataclass(frozen=True)\nclass Point:\n    x: int\n    y: int\n")
	writeFile(t, repo, "move.py", "from shapes import Point\n\n\ndef nudge(p: Point) -> Point:\n    return Point(p.x + 1, p.y)\n")
	response, err := SearchRepository(t.Context(), repo, "test-version", "nudge",
		SearchOptions{Profile: ProfileFull, IncludeTypeCard: true, TopK: 1})
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range response.TypeCard {
		if entry.Name == "Point" {
			if entry.Line != 5 || !strings.HasPrefix(entry.Decl, "class Point:") {
				t.Errorf("Point entry at line %d is %q; want line 5 starting with class Point:", entry.Line, entry.Decl)
			}
			return
		}
	}
	t.Errorf("no Point entry in type card %#v", response.TypeCard)
}

func TestTypeCardRendersATemplateFromItsDeclaration(t *testing.T) {
	t.Parallel()
	// sizeof(T) in the head looks like a parameter list to the card validator.
	// The class keyword and its name occupy different lines, so the name line
	// alone cannot recover the start of the declaration.
	const source = "template<typename T, int N = sizeof(T)>\nclass\nPoint {\n    T x[N];\n};\n"
	entities, language := fixtureParser{}.Parse("point.cpp", source)
	cache := newSearchRelatedFileCache(func(string) (string, bool) { return source, true }, 1)
	for _, symbol := range entitySymbols("local/test", "point.cpp", language, entities) {
		if symbol.Name != "Point" || symbol.Kind != "class" {
			continue
		}
		entry, ok := searchTypeCardDeclaration(symbol, cache)
		if !ok || !searchTypeCardEntryDeclares(entry, symbol) || entry.Line != 2 || !strings.HasPrefix(entry.Decl, "class Point") {
			t.Fatalf("invalid type card for Point: %+v", entry)
		}
		if symbol.StartLine != 1 || symbol.NameLine() != 3 {
			t.Fatalf("Point starts at %d, name at %d", symbol.StartLine, symbol.NameLine())
		}
		return
	}
	t.Fatal("missing class Point")
}

// The type card reads the declaration line from whichever copy of the symbols a search loads, so
// a warm complete cache, a selective view derived from it and the SQLite store carry it exactly
// like a cold parse does.
func TestDeclarationLineSurvivesColdWarmAndSelectiveCache(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "shapes.py", "from dataclasses import dataclass\n\n\n@dataclass(frozen=True)\nclass Point:\n    x: int\n")
	write(t, repo, "other.py", "def other():\n    return 1\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	cacheDir := t.TempDir()
	cold, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test-version", ProviderSnapshotOptions{Profile: ProfileFull}, cacheDir)
	if err != nil || hit {
		t.Fatalf("cold preindex: hit=%v err=%v", hit, err)
	}
	checkPointDeclarationLine(t, "cold preindex", cold.Symbols)
	warm, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test-version", ProviderSnapshotOptions{Profile: ProfileFull}, cacheDir)
	if err != nil || !hit {
		t.Fatalf("warm preindex: hit=%v err=%v", hit, err)
	}
	checkPointDeclarationLine(t, "complete-cache hit", warm.Symbols)
	selective, hit, err := loadOrBuildSearchGraphSnapshot(t.Context(), repo, "test-version", ProviderSnapshotOptions{
		Profile: ProfileFull, OnlyFiles: []string{"shapes.py"},
	}, cacheDir, false)
	if err != nil || !hit {
		t.Fatalf("selective derivation: hit=%v err=%v", hit, err)
	}
	checkPointDeclarationLine(t, "selective from complete", selective.Symbols)
	cache := newCachedSearchSnapshot("store-test", "commit-a", "tree-a", ProviderSnapshotOptions{}, cold, t.Context())
	storePath := filepath.Join(t.TempDir(), "store.sqlite")
	if err := buildSearchStore(t.Context(), storePath, "digest-a", nil, &cache); err != nil {
		t.Fatal(err)
	}
	fromStore, err := loadSearchStore(t.Context(), storePath, "digest-a")
	if err != nil {
		t.Fatal(err)
	}
	checkPointDeclarationLine(t, "store", fromStore.Snapshot.Symbols)
}

func checkPointDeclarationLine(t *testing.T, label string, symbols []SymbolRecord) {
	t.Helper()
	for _, symbol := range symbols {
		if symbol.Name == "Point" {
			if symbol.StartLine != 4 || symbol.declarationLine != 5 {
				t.Errorf("%s: start %d declaration line %d; want 4 and 5", label, symbol.StartLine, symbol.declarationLine)
			}
			return
		}
	}
	t.Errorf("%s: no Point symbol", label)
}

// The C++ masking blanks a `= delete` overload but leaves its template head,
// which tree-sitter then parses as a head of whatever follows. A head counts
// only when the unmasked source holds no declaration between it and what it
// heads, so the next declaration starts at its own head, or at itself, whether
// or not its name is qualified. A genuine second head, one with a requires
// clause, and one followed by masked attributes or `#if` lines still count.
func TestCPlusPlusTemplateDoesNotTakeAHeadLeftByADeletedOverload(t *testing.T) {
	t.Parallel()
	for _, test := range []struct {
		name, source string
		start, end   int
	}{
		{
			name:   "exchange_value",
			source: "template <typename T>\nconst T* addressof(const T&&) = delete;\n\ntemplate <typename T>\nT exchange_value(T& obj) {\n    return obj;\n}\n",
			start:  4, end: 7,
		},
		{
			// An unexpanded macro in front of the return type makes the return
			// type and the name parse as one qualified_identifier without `::`.
			name:   "std.reference_wrapper.ref",
			source: "namespace std {\n  template<typename _Tp>\n    void ref(const _Tp&&) = delete;\n\n  template<typename _Tp>\n    void cref(const _Tp&&) = delete;\n\n  /// std::ref overload\n  template<typename _Tp>\n    _GLIBCXX20_CONSTEXPR\n    inline reference_wrapper<_Tp>\n    ref(reference_wrapper<_Tp> __t) noexcept\n    { return __t; }\n}\n",
			start:  9, end: 13,
		},
		{
			name:   "cref",
			source: "template<typename _Tp>\n    void cref(const _Tp&&) = delete;\n\ntemplate<typename _Tp>\n    _GLIBCXX20_CONSTEXPR\n    inline std::reference_wrapper<const _Tp>\n    cref(std::reference_wrapper<_Tp> __t) noexcept\n    { return __t; }\n",
			start:  4, end: 8,
		},
		{
			name:   "convert",
			source: "template <typename T>\nvoid helper(const T&&) = delete;\n\ntemplate <typename T>\ntemplate <typename U>\nU Box<T>::convert(U value) {\n    return value;\n}\n",
			start:  4, end: 8,
		},
		{
			name:   "plain",
			source: "template <typename T>\nvoid helper(const T&&) = delete;\n\nint plain(int v) {\n    return v;\n}\n",
			start:  4, end: 6,
		},
		{
			name:   "widen",
			source: "template <typename T>\n  requires (sizeof(T) > 1)\ntemplate <typename U>\nU Wide<T>::widen(U value) {\n    return value;\n}\n",
			start:  1, end: 6,
		},
		{
			name:   "Pool.rebind",
			source: "template <typename T>\nstruct Pool {\n    template<typename U>\n\t__attribute__((__always_inline__))\n\tconstexpr\n\tvoid rebind(const U&) noexcept { }\n};\n",
			start:  3, end: 6,
		},
		{
			name:   "emplace_front",
			source: "template<typename T, typename A>\n    template<typename... Args>\n#if __cplusplus > 201402L\n      typename deque<T, A>::reference\n#else\n      void\n#endif\n      deque<T, A>::\n      emplace_front(Args&&... args)\n      {\n      }\n",
			start:  1, end: 11,
		},
		{
			name:   "assign",
			source: "template <typename T>\nstruct Holder {\n    template <typename U>\n    Holder& assign(U value);\n};\n\ntemplate <typename T>\ntemplate <typename U>\nHolder<T>& Holder<T>::assign(U value) {\n    return *this;\n}\n",
			start:  7, end: 11,
		},
	} {
		t.Run(test.name, func(t *testing.T) {
			t.Parallel()
			entities, _ := fixtureParser{}.Parse("move.h", test.source)
			var names []string
			for _, entity := range entities {
				names = append(names, entity.Name)
				if entity.Name != test.name || entity.bodyless {
					continue
				}
				if entity.StartLine != test.start || entity.EndLine != test.end {
					t.Fatalf("%s spans %d-%d, want %d-%d", test.name, entity.StartLine, entity.EndLine, test.start, test.end)
				}
				return
			}
			t.Fatalf("no definition of %s in %v", test.name, names)
		})
	}
}
