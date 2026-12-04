package sem

import (
	"context"
	"reflect"
	"strings"
	"testing"
)

// goNewExpressionSource exercises Go 1.26 new(expression) through all consumers.
const goNewExpressionSource = `package demo

func onlyInsideNew() *int { return new(g()) }

func control() int { return h() }

func afterExpression() int {
	p := new(0)
	_ = p
	return h()
}
`

const goGrammarGapLib = `package demo

func g() int { return 1 }

func h() int { return 2 }
`

// goInvalidSource is not Go: go/parser rejects the unclosed parameter list.
const goInvalidSource = `package demo

func broken( {
	return h()
}
`

func TestGoGrammarParsesNewExpression(t *testing.T) {
	t.Parallel()

	entities, language, status := TreeSitterParser{}.ParseWithStatus("demo.go", goNewExpressionSource)
	if language != "Go" {
		t.Fatalf("language = %q", language)
	}
	if status.ParseError || status.GrammarGap || status.Code != "" {
		t.Fatalf("valid new(expression) did not parse cleanly: %+v", status)
	}
	names := map[string]bool{}
	for _, entity := range entities {
		names[entity.Name] = true
	}
	for _, want := range []string{"onlyInsideNew", "control", "afterExpression"} {
		if !names[want] {
			t.Fatalf("entity %s missing from the recovered tree: %v", want, names)
		}
	}

	_, _, invalid := TreeSitterParser{}.ParseWithStatus("broken.go", goInvalidSource)
	if !invalid.ParseError || invalid.GrammarGap || invalid.Code != "E_PARSE_ERROR" {
		t.Fatalf("invalid Go reported as %+v, want E_PARSE_ERROR", invalid)
	}
}

func goNewExpressionRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, "demo.go", goNewExpressionSource)
	writeFile(t, repo, "lib.go", goGrammarGapLib)
	writeFile(t, repo, "broken/broken.go", goInvalidSource)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "new expression fixture")
	return repo
}

func TestSnapshotGoGrammarNewExpression(t *testing.T) {
	t.Parallel()

	repo := goNewExpressionRepo(t)
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	snapshot, err := BuildProviderSnapshotWithOptions(context.Background(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	for _, failure := range snapshot.Header.PartialFailures {
		if failure.FilePath == "demo.go" {
			t.Fatalf("valid Go still reported as a partial failure: %+v", failure)
		}
	}
	for _, warning := range snapshot.Header.Warnings {
		if warning.Code == GoGrammarGapCode {
			t.Fatalf("valid new(expression) reported a grammar gap: %+v", warning)
		}
	}
	// Truly invalid Go keeps its partial failure.
	brokenFailures := 0
	for _, failure := range snapshot.Header.PartialFailures {
		if failure.FilePath == "broken/broken.go" && failure.Code == "E_PARSE_ERROR" {
			brokenFailures++
		}
	}
	if brokenFailures != 1 {
		t.Fatalf("invalid Go lost its E_PARSE_ERROR: %+v", snapshot.Header.PartialFailures)
	}
	// Go health counts the invalid file only.
	if goHealth := snapshot.Header.Completeness.Health.Languages["Go"]; goHealth.FlaggedFiles != 1 {
		t.Fatalf("Go health = %+v, want exactly the invalid file flagged", goHealth)
	}
	// Calls inside and following new(expression) survive.
	ids := map[string]string{}
	for _, symbol := range snapshot.Symbols {
		ids[symbol.ID] = symbol.Name
	}
	calls := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.Type == "CALLS" {
			calls[ids[relation.FromID]+"->"+ids[relation.ToID]] = true
		}
	}
	for _, want := range []string{"onlyInsideNew->g", "control->h", "afterExpression->h"} {
		if !calls[want] {
			t.Fatalf("CALLS %s missing: %v", want, calls)
		}
	}

	// Cached selective views and cold builds agree on symbols, relations and diagnostics.
	indexed, _, err := PreindexProviderSnapshot(context.Background(), repo, "test", opts, t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	for _, only := range [][]string{{"demo.go", "lib.go"}, {"lib.go"}} {
		viewOpts := opts
		viewOpts.OnlyFiles = only
		derived, err := selectiveSearchSnapshotFromFull(context.Background(), repo, "test", viewOpts, indexed)
		if err != nil {
			t.Fatal(err)
		}
		cold, err := BuildProviderSnapshotWithOptions(context.Background(), repo, "test", viewOpts)
		if err != nil {
			t.Fatal(err)
		}
		if !reflect.DeepEqual(cold.Symbols, derived.Symbols) || !reflect.DeepEqual(cold.Relations, derived.Relations) || !reflect.DeepEqual(cold.Header.PartialFailures, derived.Header.PartialFailures) {
			t.Fatalf("view %v: cold and cached extraction differ", only)
		}
		if !reflect.DeepEqual(cold.Header.Warnings, derived.Header.Warnings) {
			t.Fatalf("view %v: cold warnings %+v, derived %+v", only, cold.Header.Warnings, derived.Header.Warnings)
		}
		hasGap := false
		for _, warning := range derived.Header.Warnings {
			hasGap = hasGap || warning.Code == GoGrammarGapCode
		}
		if hasGap {
			t.Fatalf("view %v: grammar-gap warning present = %v; %+v", only, hasGap, derived.Header.Warnings)
		}
	}
}

func diffWarning(result Result, code, path string) *ProviderWarning {
	for index := range result.Warnings {
		if result.Warnings[index].Code == code && result.Warnings[index].FilePath == path {
			return &result.Warnings[index]
		}
	}
	return nil
}

func TestDiffGoGrammarNewExpression(t *testing.T) {
	t.Parallel()

	// demo.go changes, so the diff parses it on both sides; lib.go changes h,
	// which demo.go calls, so the dependents scan parses demo.go too.
	repo := buildLinearRepo(t, func(r string) {
		write(t, r, "demo.go", goNewExpressionSource)
		write(t, r, "lib.go", goGrammarGapLib)
	}, func(r string) {
		write(t, r, "demo.go", strings.Replace(goNewExpressionSource, "func control() int { return h() }", "func control() int { return h() + 1 }", 1))
		write(t, r, "lib.go", strings.Replace(goGrammarGapLib, "return 2", "return 3", 1))
	})
	result, err := AnalyzeGitRange(context.Background(), repo.repo, repo.base, repo.head, nil)
	if err != nil {
		t.Fatal(err)
	}
	if warning := diffWarning(result, "E_PARSE_ERROR", "demo.go"); warning != nil {
		t.Fatalf("valid Go still reported as E_PARSE_ERROR in the diff: %+v", warning)
	}
	for _, warning := range result.Warnings {
		if warning.Code == GoGrammarGapCode {
			t.Fatalf("new(expression) grammar gap in diff/dependents scan: %+v", warning)
		}
	}
	changed := false
	for _, file := range result.Files {
		for _, change := range file.Changes {
			changed = changed || (file.Path == "demo.go" && change.Name == "control")
		}
	}
	if !changed {
		t.Fatalf("control's change was not reported: %+v", result.Files)
	}

	// Invalid Go keeps E_PARSE_ERROR on the diff path.
	invalid := buildLinearRepo(t, func(r string) {
		write(t, r, "lib.go", goGrammarGapLib)
	}, func(r string) {
		write(t, r, "broken.go", goInvalidSource)
	})
	result, err = AnalyzeGitRange(context.Background(), invalid.repo, invalid.base, invalid.head, nil)
	if err != nil {
		t.Fatal(err)
	}
	if diffWarning(result, "E_PARSE_ERROR", "broken.go") == nil || diffWarning(result, GoGrammarGapCode, "broken.go") != nil {
		t.Fatalf("invalid Go: want E_PARSE_ERROR, got %+v", result.Warnings)
	}
}

// goNewFunctionLiteralSource places declarations around a new(function-call) operand.
const goNewFunctionLiteralSource = `package demo

func keptBeforeNew() {}

var f = new(func() int { return 1 }())

func afterNew() {}
`

func TestGoGrammarNewExpressionPreservesFollowingDeclaration(t *testing.T) {
	t.Parallel()
	entities, _, status := TreeSitterParser{}.ParseWithStatus("lost.go", goNewFunctionLiteralSource)
	if status.ParseError || status.GrammarGap {
		t.Fatalf("new(function literal call): %+v", status)
	}
	for _, want := range []struct {
		name     string
		line     int
		text     string
		bodyHash string
	}{
		{"keptBeforeNew", 3, "func keptBeforeNew() {}", "b534ce615d277a82"},
		{"afterNew", 7, "func afterNew() {}", "9f7948cdef138ebf"},
	} {
		found := false
		for _, entity := range entities {
			if entity.Name != want.name {
				continue
			}
			found = true
			if entity.StartLine != want.line || entity.EndLine != want.line || entity.nameLine != want.line ||
				entity.sourceStartByte != strings.Index(goNewFunctionLiteralSource, want.text) ||
				entity.sourceEndByte != strings.Index(goNewFunctionLiteralSource, want.text)+len(want.text) ||
				entity.BodyHash != want.bodyHash || entity.Fingerprint == "" {
				t.Fatalf("original source range/hash lost: %+v", entity)
			}
		}
		if !found {
			t.Fatalf("missing declaration %s: %+v", want.name, entities)
		}
		foundID := false
		for _, symbol := range entitySymbols("local/demo", "lost.go", "Go", entities) {
			foundID = foundID || symbol.ID == "local/demo:Go:lost.go:function:"+want.name
		}
		if !foundID {
			t.Fatalf("compound-v1 identity missing for %s", want.name)
		}

	}
}

func TestGoDeclarationsLost(t *testing.T) {
	t.Parallel()

	const src = `package demo

type T struct{}

type G[K comparable] struct{}

type Alias = int

func (t *T) Method() {}

func (G[K]) Generic() {}

func init() {}

func init() {}

func Free() {}
`
	file, ok := goReferenceParse([]byte(src))
	if !ok {
		t.Fatal("fixture is not valid Go")
	}
	// The entities a clean parse of this exact file produces lose nothing, so
	// the comparison agrees with the entity walk's own naming.
	clean, _, status := TreeSitterParser{}.ParseWithStatus("demo.go", src)
	if status.ParseError {
		t.Fatalf("fixture does not parse cleanly: %+v", status)
	}
	if lost := goDeclarationsLost(file, clean); len(lost) != 0 {
		t.Fatalf("clean parse reported lost declarations: %v", lost)
	}
	if lost := goDeclarationsLost(file, nil); !reflect.DeepEqual(lost, []string{"T", "G", "T.Method", "G.Generic", "init", "init", "Free"}) {
		t.Fatalf("empty recovery lost = %v", lost)
	}
	// One init entity does not stand in for two declarations, and a function
	// does not stand in for a method of the same name.
	partial := []Entity{
		{Kind: "type", Name: "T"},
		{Kind: "type", Name: "G"},
		{Kind: "function", Name: "T.Method"},
		{Kind: "method", Name: "G.Generic"},
		{Kind: "function", Name: "init"},
		{Kind: "function", Name: "Free"},
	}
	if lost := goDeclarationsLost(file, partial); !reflect.DeepEqual(lost, []string{"T.Method", "init"}) {
		t.Fatalf("partial recovery lost = %v", lost)
	}
	if detail := goDeclarationsLostDetail([]string{"a", "b", "c", "d", "e", "f", "g"}); !strings.HasSuffix(detail, "recovered no symbol for a, b, c, d, e and 2 more") {
		t.Fatalf("detail = %q", detail)
	}
}

func TestSnapshotGoGrammarNewExpressionPreservesDeclarations(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, "demo.go", goNewExpressionSource)
	writeFile(t, repo, "lib.go", goGrammarGapLib)
	writeFile(t, repo, "lost.go", goNewFunctionLiteralSource)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "new expression fixture")
	snapshot, err := BuildProviderSnapshotWithOptions(context.Background(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	for _, warning := range snapshot.Header.Warnings {
		if warning.Code == GoGrammarGapCode {
			t.Fatalf("grammar gap: %+v", warning)
		}
	}
	if health := snapshot.Header.Completeness.Health.Languages["Go"]; health.FlaggedFiles != 0 {
		t.Fatalf("Go health: %+v", health)
	}
	for _, symbol := range snapshot.Symbols {
		if symbol.Name == "afterNew" {
			return
		}
	}
	t.Fatal("snapshot lost afterNew")
}

// Rejecting expressions again or resolving the type/expression ambiguity the
// wrong way must fail these real parser cases, not merely change diagnostics.
func TestGoGrammarNewExpressionAndNewType(t *testing.T) {
	t.Parallel()
	for _, expression := range []string{
		"new(g())", "new(int32(4))", "new(0)", "new(1.5)", `new("value")`, "new(true)",
		"new(g() + h()*2)", "new(*new(g()))", "new(func() int { return g() }())",
		"new([]int{g(), h()})", "new(struct{ X int }{X: g()})",
		"new(int)", "new(*int)", "new([]int)", "new([2]int)", "new(map[string]int)",
		"new(chan int)", "new(struct{ X int })", "new(interface{ M() })",
		"new(func(int) int)", "new(pkg.Type)", "new(Box[int])", "new(pkg.Box[int])",
	} {
		t.Run(expression, func(t *testing.T) {
			src := "package demo\nfunc before() {}\nfunc target() { _ = " + expression + " }\nfunc after() {}\n"
			if _, ok := goReferenceParse([]byte(src)); !ok {
				t.Fatal("invalid fixture")
			}
			entities, language, status := TreeSitterParser{}.ParseWithStatus("demo.go", src)
			if language != "Go" || status.ParseError || status.GrammarGap || status.Code != "" {
				t.Fatalf("%s: %+v", expression, status)
			}
			for _, name := range []string{"before", "target", "after"} {
				found := false
				for _, entity := range entities {
					found = found || entity.Name == name
				}
				if !found {
					t.Fatalf("lost %s: %+v", name, entities)
				}
			}
		})
	}
}

func TestGoGrammarNewControlsAndMalformedInput(t *testing.T) {
	t.Parallel()
	for _, src := range []string{
		`package demo; func f() { new := func(v int) int { return v }; _ = new(1) }`,
		`package demo; func f() { _ = pkg.new(1); _ = "new(func() int { return 1 }())" /* new(0) */ }`,
	} {
		_, _, status := TreeSitterParser{}.ParseWithStatus("demo.go", src)
		if status.ParseError || status.GrammarGap {
			t.Fatalf("control: %+v", status)
		}
	}
	for _, src := range []string{
		goInvalidSource,
		`package demo; func f() { _ = new(func() int { return 1 }( }`,
		`package demo; func f() { _ = new(1 +) }`,
	} {
		_, _, status := TreeSitterParser{}.ParseWithStatus("demo.go", src)
		if !status.ParseError || status.GrammarGap || status.Code != "E_PARSE_ERROR" {
			t.Fatalf("malformed Go: %+v", status)
		}
	}
}
