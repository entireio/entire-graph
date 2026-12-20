package sem

import (
	"context"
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
	for _, tc := range []struct {
		key                 string
		start, name, end    int
		sourcePrefix, sigOf string
	}{
		{"function:fibonacci_number", 4, 8, 9, "@logged\n@functools.lru_cache(", "def fibonacci_number(n)"},
		{"method:Service.service_status", 13, 14, 15, "@property\n    def service_status", "def service_status(self)"},
		{"method:Service.plain_method", 17, 17, 18, "def plain_method", "def plain_method(self)"},
		{"class:Point", 21, 22, 23, "@dataclass\nclass Point", "class Point"},
	} {
		entity, ok := entities[tc.key]
		if !ok {
			t.Fatalf("missing %s: %v", tc.key, mapKeys(entities))
		}
		if entity.StartLine != tc.start || entity.EndLine != tc.end {
			t.Errorf("%s spans %d-%d, want %d-%d", tc.key, entity.StartLine, entity.EndLine, tc.start, tc.end)
		}
		if got := decoratedPythonSource[entity.sourceStartByte:entity.sourceEndByte]; !strings.HasPrefix(got, tc.sourcePrefix) {
			t.Errorf("%s source starts %q, want prefix %q", tc.key, got, tc.sourcePrefix)
		}
		// The name line stays on `def`/`class`, which is what renderers and the
		// decorator route scans anchor on.
		if entity.nameLine != tc.name {
			t.Errorf("%s name line = %d, want %d", tc.key, entity.nameLine, tc.name)
		}
		// The signature is unchanged, so a symbol keeps its ID and any #sig: suffix.
		if entity.Signature != tc.sigOf {
			t.Errorf("%s signature = %q, want %q", tc.key, entity.Signature, tc.sigOf)
		}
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
	entities, _ := TreeSitterParser{}.Parse("calc.cpp", templatedCPlusPlusSource)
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
		source := templatedCPlusPlusSource[entity.sourceStartByte:entity.sourceEndByte]
		if entity.Name != "untemplated" && !strings.HasPrefix(source, "template") {
			t.Errorf("%s source starts %q, want its template head", key, source)
		}
		if entity.nameLine < entity.StartLine || entity.nameLine > entity.EndLine {
			t.Errorf("%s name line %d outside %d-%d", key, entity.nameLine, entity.StartLine, entity.EndLine)
		}
	}
	if len(found) != 7 {
		t.Fatalf("matched %d of 7 symbols: %v", len(found), found)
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
	entities, _ := TreeSitterParser{}.Parse("app.py", source)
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
