package sem

import (
	"context"
	"reflect"
	"strings"
	"testing"
)

// Generic aliases remain valid Go that the bundled grammar cannot fully parse.
const goGenericAliasSource = `package demo

type Alias[T any] = []T

func control() int { return h() }
`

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
