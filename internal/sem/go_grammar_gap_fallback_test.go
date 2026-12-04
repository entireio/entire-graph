package sem

import (
	"context"
	"go/parser"
	"go/token"
	"reflect"
	"strings"
	"testing"
)

// Generic aliases remain valid Go that the bundled grammar cannot fully parse.
const goGenericAliasSource = `package demo

type Alias[T any] = []T

func control() int { return h() }
`

// These inputs model incomplete recovery; the current parser does not lose
// declarations from this clean fixture. Classification must still count losses.
func TestGoParseErrorStatus(t *testing.T) {
	t.Parallel()
	const source = `package demo

type Box struct{}
func Present() {}
func (Box) Method() {}
`
	if _, err := parser.ParseFile(token.NewFileSet(), "fixture.go", source, parser.AllErrors); err != nil {
		t.Fatal(err)
	}
	entities, language, status := (TreeSitterParser{}).ParseWithStatus("fixture.go", source)
	if language != "Go" || status != (ParseStatus{}) {
		t.Fatalf("clean fixture: language %q, status %+v", language, status)
	}
	var names []string
	for _, entity := range entities {
		names = append(names, entity.Name)
	}
	wantNames := []string{"Box", "Present", "Box.Method"}
	for _, want := range wantNames {
		found := false
		for _, name := range names {
			found = found || name == want
		}
		if !found {
			t.Fatalf("clean fixture missing %s: %v", want, names)
		}
	}
	const detail = "tree-sitter syntax error nodes present"
	const lossPrefix = "; go/parser accepts the file, but the bundled tree-sitter Go grammar recovered no symbol for "
	for _, tc := range []struct {
		name string
		keep []string
		lost string
	}{
		{name: "fully_recovered", keep: wantNames},
		{name: "missing_function", keep: []string{"Box", "Box.Method"}, lost: "Present"},
		{name: "missing_type", keep: []string{"Present", "Box.Method"}, lost: "Box"},
		{name: "missing_method", keep: []string{"Box", "Present"}, lost: "Box.Method"},
		{name: "nil_recovery", lost: "Box, Present, Box.Method"},
		{name: "partial_recovery", keep: []string{"Box"}, lost: "Present, Box.Method"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var recovered []Entity
			for _, entity := range entities {
				for _, name := range tc.keep {
					if entity.Name == name {
						recovered = append(recovered, entity)
					}
				}
			}
			want := ParseStatus{ParseError: true, GrammarGap: true, Code: GoGrammarGapCode, Detail: detail + "; go/parser accepts the file"}
			if tc.lost != "" {
				want = ParseStatus{ParseError: true, Code: "E_PARSE_ERROR", Detail: detail + lossPrefix + tc.lost}
			}
			if got := goParseErrorStatus([]byte(source), recovered, detail); got != want {
				t.Fatalf("classification = %+v, want %+v", got, want)
			}
		})
	}
	t.Run("invalid_go", func(t *testing.T) {
		const invalid = "package demo\nfunc broken("
		if _, err := parser.ParseFile(token.NewFileSet(), "invalid.go", invalid, parser.AllErrors); err == nil {
			t.Fatal("reference parser accepted invalid fixture")
		}
		want := ParseStatus{ParseError: true, Code: "E_PARSE_ERROR", Detail: detail}
		if got := goParseErrorStatus([]byte(invalid), entities, detail); got != want {
			t.Fatalf("classification = %+v, want %+v", got, want)
		}
	})
}

func TestParseStatusDefersGoGrammarGapToGoParser(t *testing.T) {
	t.Parallel()
	entities, language, status := TreeSitterParser{}.ParseWithStatus("alias.go", goGenericAliasSource)
	if language != "Go" || !status.ParseError || !status.GrammarGap || status.Code != GoGrammarGapCode ||
		!strings.Contains(status.Detail, "tree-sitter syntax error nodes present") ||
		!strings.HasSuffix(status.Detail, "go/parser accepts the file") {
		t.Fatalf("fully recovered generic alias: %+v", status)
	}
	for _, entity := range entities {
		if entity.Name == "control" {
			return
		}
	}
	t.Fatal("recovery lost control")
}

func TestGoGrammarGapFallbackWarningAndSelectiveViews(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, "alias.go", goGenericAliasSource)
	writeFile(t, repo, "lib.go", goGrammarGapLib)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "generic alias fixture")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	snapshot, err := BuildProviderSnapshotWithOptions(context.Background(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("fully recovered valid Go counted as partial failure: %+v", snapshot.Header.PartialFailures)
	}
	gaps := 0
	for _, warning := range snapshot.Header.Warnings {
		if warning.Code != GoGrammarGapCode {
			continue
		}
		gaps++
		if warning.FilePath != "alias.go" || warning.Severity != "warning" ||
			!strings.Contains(warning.EffectOnCompleteness, "valid Go") ||
			!strings.Contains(warning.EffectOnCompleteness, "may be missing") ||
			!strings.Contains(warning.Detail, "go/parser accepts the file") {
			t.Fatalf("grammar-gap warning: %+v", warning)
		}
	}
	if gaps != 1 || snapshot.Header.Completeness.Health.Languages["Go"].FlaggedFiles != 0 {
		t.Fatalf("want one uncounted grammar gap: %+v", snapshot.Header)
	}
	indexed, _, err := PreindexProviderSnapshot(context.Background(), repo, "test", opts, t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	for _, only := range [][]string{{"alias.go", "lib.go"}, {"lib.go"}} {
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
		if !reflect.DeepEqual(cold.Header.Warnings, derived.Header.Warnings) {
			t.Fatalf("view %v: cold warnings %+v, cached %+v", only, cold.Header.Warnings, derived.Header.Warnings)
		}
		hasGap := false
		for _, warning := range derived.Header.Warnings {
			hasGap = hasGap || warning.Code == GoGrammarGapCode
		}
		if hasGap != (len(only) == 2) {
			t.Fatalf("view %v: grammar-gap warning present = %v; %+v", only, hasGap, derived.Header.Warnings)
		}
	}
}

func TestDiffGoGrammarGapFallbackWarning(t *testing.T) {
	t.Parallel()
	repo := buildLinearRepo(t, func(r string) {
		write(t, r, "alias.go", goGenericAliasSource)
		write(t, r, "lib.go", goGrammarGapLib)
	}, func(r string) {
		write(t, r, "alias.go", strings.Replace(goGenericAliasSource, "return h()", "return h() + 1", 1))
		write(t, r, "lib.go", strings.Replace(goGrammarGapLib, "return 2", "return 3", 1))
	})
	result, err := AnalyzeGitRange(context.Background(), repo.repo, repo.base, repo.head, nil)
	if err != nil {
		t.Fatal(err)
	}
	if warning := diffWarning(result, "E_PARSE_ERROR", "alias.go"); warning != nil {
		t.Fatalf("fully recovered valid Go counted as parse error: %+v", warning)
	}
	sawKept, sawDependents := false, false
	for _, warning := range result.Warnings {
		if warning.Code != GoGrammarGapCode {
			continue
		}
		if warning.FilePath != "alias.go" || !strings.Contains(warning.EffectOnCompleteness, "valid Go") {
			t.Fatalf("grammar-gap warning: %+v", warning)
		}
		sawKept = sawKept || strings.Contains(warning.EffectOnCompleteness, "diff kept")
		sawDependents = sawDependents || strings.Contains(warning.EffectOnCompleteness, "dependent references")
	}
	if !sawKept || !sawDependents {
		t.Fatalf("missing diff/dependents warnings: %+v", result.Warnings)
	}
	changed := false
	for _, file := range result.Files {
		for _, change := range file.Changes {
			changed = changed || (file.Path == "alias.go" && change.Name == "control")
		}
	}
	if !changed {
		t.Fatalf("recovered control change missing: %+v", result.Files)
	}
}
