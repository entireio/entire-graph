package cli

import (
	"encoding/json"
	"fmt"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// mergeBaseRepo builds the two histories the merge-base comparison exists for:
//
//	trunk:   base ── H (main moved on) ── merge(merged) ── K
//	feature: base ── G
//	merged:  base ── M, merged into trunk with --no-ff
//
// so `trunk...feature` must list only G, and `trunk...merged` (already merged) only M.
func mergeBaseRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init", "-b", "mergebase-trunk")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	git(t, repo, "config", "commit.gpgsign", "false")
	commitFile := func(path, content, message string) {
		write(t, repo, path, content)
		git(t, repo, "add", ".")
		git(t, repo, "commit", "-m", message)
	}
	commitFile("a.go", "package p\n\nfunc F() int { return 1 }\n", "base")
	git(t, repo, "checkout", "-q", "-b", "feature")
	commitFile("b.go", "package p\n\nfunc G() int { return F() }\n", "feature")
	git(t, repo, "checkout", "-q", "mergebase-trunk")
	commitFile("c.go", "package p\n\nfunc H() int { return 2 }\n", "trunk moves on")
	git(t, repo, "checkout", "-q", "-b", "merged", "feature~1")
	commitFile("m.go", "package p\n\nfunc M() int { return 3 }\n", "merged work")
	git(t, repo, "checkout", "-q", "mergebase-trunk")
	git(t, repo, "merge", "-q", "--no-ff", "merged", "-m", "merge merged")
	commitFile("k.go", "package p\n\nfunc K() int { return 4 }\n", "trunk after merge")
	return repo
}

func decodeDiff(t *testing.T, out string) sem.Result {
	t.Helper()
	var result sem.Result
	if err := json.Unmarshal([]byte(out), &result); err != nil {
		t.Fatalf("decode diff JSON: %v\n%s", err, out)
	}
	return result
}

// diffChangeSummary renders each entity change as "type name path", sorted.
func diffChangeSummary(result sem.Result) []string {
	var summary []string
	for _, file := range result.Files {
		for _, change := range file.Changes {
			name := change.Name
			if name == "" {
				name = change.NewName
			}
			summary = append(summary, change.Type+" "+name+" "+file.Path)
		}
	}
	slices.Sort(summary)
	return summary
}

func warningByCode(result sem.Result, code string) (sem.ProviderWarning, bool) {
	for _, warning := range result.Warnings {
		if warning.Code == code {
			return warning, true
		}
	}
	return sem.ProviderWarning{}, false
}

// A branch compared with trunk after trunk moved on lists only the branch's own change with
// A...B and with --merge-base, while the default still compares the two tips.
func TestDiffMergeBaseListsOnlyTheBranchChange(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)
	mergeBase := rev(t, repo, "feature~1")

	for _, args := range [][]string{
		{"mergebase-trunk...feature"},
		{"--base", "mergebase-trunk", "--head", "feature", "--merge-base"},
		{"--merge-base", "mergebase-trunk", "feature"},
	} {
		out, err := runDiffCommand(t, repo, append([]string{"--json"}, args...)...)
		if err != nil {
			t.Fatalf("diff %v: %v", args, err)
		}
		result := decodeDiff(t, out)
		if got := diffChangeSummary(result); !slices.Equal(got, []string{"added G b.go"}) {
			t.Errorf("diff %v changes = %q, want only G added", args, got)
		}
		if result.Base != mergeBase || result.Head != "feature" {
			t.Errorf("diff %v base/head = %s/%s, want %s/feature", args, result.Base, result.Head, mergeBase)
		}
		note, ok := warningByCode(result, mergeBaseComparisonCode)
		if !ok || !strings.Contains(note.Detail, mergeBase) || note.EffectScope != sem.EffectScopeSnapshot {
			t.Errorf("diff %v lacks the merge-base note: %#v", args, result.Warnings)
		}
	}

	// Control: the default is unchanged and compares the tips, so trunk's later work shows up.
	out, err := runDiffCommand(t, repo, "--json", "--base", "mergebase-trunk", "--head", "feature")
	if err != nil {
		t.Fatal(err)
	}
	result := decodeDiff(t, out)
	if got := diffChangeSummary(result); slices.Equal(got, []string{"added G b.go"}) {
		t.Errorf("tip-to-tip diff lists only the branch change; the fixture no longer moves trunk on: %q", got)
	}
	if _, ok := warningByCode(result, mergeBaseComparisonCode); ok {
		t.Errorf("tip-to-tip diff carries the merge-base note: %#v", result.Warnings)
	}
}

// A branch already merged into trunk has an empty merge-base range. The comparison then starts
// where the branch stood apart from trunk before the merge that brought it in (here the
// branch's single commit's parent), and says so, instead of listing trunk's later functions as
// removals.
func TestDiffMergedBranchComparesFromItsForkPoint(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)

	out, err := runDiffCommand(t, repo, "--json", "mergebase-trunk...merged")
	if err != nil {
		t.Fatal(err)
	}
	result := decodeDiff(t, out)
	if got := diffChangeSummary(result); !slices.Equal(got, []string{"added M m.go"}) {
		t.Errorf("merged-branch changes = %q, want only M added and no removals", got)
	}
	if result.Base != rev(t, repo, "merged~1") {
		t.Errorf("base = %s, want merged's fork point from trunk (its parent, for this one-commit branch)", result.Base)
	}
	if _, ok := warningByCode(result, mergedBranchFallbackCode); !ok {
		t.Errorf("merged-branch diff does not say it fell back: %#v", result.Warnings)
	}

	text, err := runDiffCommand(t, repo, "mergebase-trunk...merged")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(text, mergedBranchFallbackCode) || strings.Contains(text, "removed") {
		t.Errorf("merged-branch text output:\n%s", text)
	}

	// Control: the tip-to-tip comparison reports trunk's later functions as removed.
	out, err = runDiffCommand(t, repo, "--json", "--base", "mergebase-trunk", "--head", "merged")
	if err != nil {
		t.Fatal(err)
	}
	removed := 0
	for _, change := range diffChangeSummary(decodeDiff(t, out)) {
		if strings.HasPrefix(change, "removed ") {
			removed++
		}
	}
	if removed == 0 {
		t.Error("tip-to-tip diff of the merged branch reports no removals; the fixture lost its point")
	}
}

func TestDiffMergeBaseRejectsUnrelatedHistories(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)
	git(t, repo, "checkout", "-q", "--orphan", "island")
	write(t, repo, "z.go", "package p\n\nfunc Z() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-q", "-m", "island")

	_, err := runDiffCommand(t, repo, "--json", "mergebase-trunk...island")
	if err == nil || !strings.Contains(err.Error(), "no common ancestor") {
		t.Fatalf("diff of unrelated histories = %v, want a no-common-ancestor error", err)
	}
	// Control: the two tips of unrelated histories still compare.
	if _, err := runDiffCommand(t, repo, "--json", "--base", "mergebase-trunk", "--head", "island"); err != nil {
		t.Fatalf("tip-to-tip diff of unrelated histories: %v", err)
	}
}

func TestDiffRangeArgumentNeedsBothSides(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)
	for _, arg := range []string{"...feature", "mergebase-trunk...", "mergebase-trunk...nope"} {
		if _, err := runDiffCommand(t, repo, "--json", arg); err == nil {
			t.Errorf("diff %q accepted", arg)
		}
	}
	// Two-dot is the tip-to-tip range and needs no note.
	out, err := runDiffCommand(t, repo, "--json", "feature~1..feature")
	if err != nil {
		t.Fatal(err)
	}
	result := decodeDiff(t, out)
	if got := diffChangeSummary(result); !slices.Equal(got, []string{"added G b.go"}) || len(result.Warnings) != 0 {
		t.Errorf("two-dot diff = %q, warnings %#v", got, result.Warnings)
	}
}

// A commit that only touches lockfiles used to print "No semantic entity changes detected" and
// nothing else for package-lock.json: the index policy dropped it without a trace.
func TestDiffListsLockfilesAsChangedNotAnalyzed(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)
	write(t, repo, "package-lock.json", "{\"lockfileVersion\": 3}\n")
	write(t, repo, "go.sum", "example.invalid/x v1.0.0 h1:abc=\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "lock add")
	write(t, repo, "package-lock.json", "{\"lockfileVersion\": 3, \"packages\": {}}\n")
	write(t, repo, "go.sum", "example.invalid/x v1.0.1 h1:abd=\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "lock only")

	out, err := runDiffCommand(t, repo, "--json")
	if err != nil {
		t.Fatal(err)
	}
	result := decodeDiff(t, out)
	if len(result.Files) != 0 {
		t.Fatalf("lockfile-only commit produced entity changes: %#v", result.Files)
	}
	var listed []string
	for _, warning := range sem.ChangedNotAnalyzed(result.Warnings) {
		listed = append(listed, warning.FilePath)
	}
	slices.Sort(listed)
	if !slices.Equal(listed, []string{"go.sum", "package-lock.json"}) {
		t.Fatalf("changed, not analysed = %q, want go.sum and package-lock.json: %#v", listed, result.Warnings)
	}
	lock, ok := warningByCode(result, sem.ChangedNotAnalyzedCode)
	if !ok || lock.FilePath != "package-lock.json" || !strings.Contains(lock.Detail, "lockfile") || lock.EffectScope != sem.EffectScopeFile {
		t.Errorf("package-lock.json record = %#v", lock)
	}

	text, err := runDiffCommand(t, repo)
	if err != nil {
		t.Fatal(err)
	}
	section := text[strings.Index(text, "Changed, not analysed"):]
	if !strings.Contains(text, "Changed, not analysed") || !strings.Contains(section, "package-lock.json") || !strings.Contains(section, "go.sum") {
		t.Fatalf("text output does not list the lockfiles as changed, not analysed:\n%s", text)
	}
	if strings.Contains(text, "Warnings") {
		t.Errorf("listed files are repeated under Warnings:\n%s", text)
	}

	// risk names them too, in the same section.
	riskText, err := runCLIInRepo(t, repo, "risk")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(riskText, "CHANGED, NOT ANALYSED") || !strings.Contains(riskText, "package-lock.json") {
		t.Errorf("risk text does not list the lockfile:\n%s", riskText)
	}
}

// A change in a language the graph only inventories is listed as not analysed, while a change
// in a semantic language is not.
func TestDiffListsInventoryOnlyFilesAsChangedNotAnalyzed(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)
	write(t, repo, "site.css", ".a { color: red; }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "css")
	write(t, repo, "site.css", ".a { color: red; }\n.b { color: blue; }\n")
	write(t, repo, "a.go", "package main\n\nfunc validate() bool { return true }\n\nfunc other() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "css and go")

	out, err := runDiffCommand(t, repo, "--json")
	if err != nil {
		t.Fatal(err)
	}
	result := decodeDiff(t, out)
	var listed []string
	for _, warning := range sem.ChangedNotAnalyzed(result.Warnings) {
		listed = append(listed, warning.FilePath)
		if warning.FilePath == "site.css" && !strings.Contains(warning.Detail, "CSS is an inventory-only language") {
			t.Errorf("site.css reason = %q", warning.Detail)
		}
	}
	if !slices.Equal(listed, []string{"site.css"}) {
		t.Errorf("changed, not analysed = %q, want only site.css", listed)
	}
}

func TestParseRiskFlagsMergeBase(t *testing.T) {
	flags, err := parseRiskFlags([]string{"main...topic"})
	if err != nil || flags.Base != "main" || flags.Head != "topic" || !flags.MergeBase {
		t.Fatalf("main...topic: flags = %#v, err = %v", flags, err)
	}
	flags, err = parseRiskFlags([]string{"--base", "main", "--head", "topic", "--merge-base"})
	if err != nil || !flags.MergeBase {
		t.Fatalf("--merge-base: flags = %#v, err = %v", flags, err)
	}
	flags, err = parseRiskFlags([]string{"main..topic"})
	if err != nil || flags.MergeBase {
		t.Fatalf("main..topic must stay tip-to-tip: flags = %#v, err = %v", flags, err)
	}
	for _, args := range [][]string{
		{"...topic"},
		{"main..."},
		{"main...topic", "--base", "x"},
		{"--merge-base", "--checkpoint", "abc"},
	} {
		if _, err := parseRiskFlags(args); err == nil {
			t.Errorf("parseRiskFlags(%q) accepted", args)
		}
	}
}

func TestRiskMergeBaseComparesTheBranchOnly(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)
	report := riskJSON(t, repo, "mergebase-trunk...feature")
	if report.Base != rev(t, repo, "feature~1") || report.Head != "feature" {
		t.Errorf("risk base/head = %s/%s", report.Base, report.Head)
	}
	var names []string
	for _, entry := range report.Entries {
		names = append(names, entry.Name)
	}
	if !slices.Equal(names, []string{"G"}) {
		t.Errorf("risk entries = %q, want only G", names)
	}
	found := false
	for _, warning := range report.Warnings {
		found = found || warning.Code == mergeBaseComparisonCode
	}
	if !found {
		t.Errorf("risk lacks the merge-base note: %#v", report.Warnings)
	}
}

// A head on the base's first-parent history has no commits of its own: a branch just cut from
// trunk, one behind it, or trunk itself. git diff base...head is empty for it, and so is this
// comparison; it must not report the head's tip, which belongs to trunk, as a merged branch.
func TestDiffMergeBaseHeadWithoutOwnCommitsComparesNothing(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)
	git(t, repo, "branch", "fresh", "mergebase-trunk~1")
	for _, arg := range []string{"mergebase-trunk...fresh", "mergebase-trunk...mergebase-trunk"} {
		out, err := runDiffCommand(t, repo, "--json", arg)
		if err != nil {
			t.Fatalf("diff %s: %v", arg, err)
		}
		result := decodeDiff(t, out)
		if len(result.Files) != 0 {
			t.Errorf("diff %s lists changes %q, want none", arg, diffChangeSummary(result))
		}
		if _, ok := warningByCode(result, mergedBranchFallbackCode); ok {
			t.Errorf("diff %s says the head was merged: %#v", arg, result.Warnings)
		}
		if note, ok := warningByCode(result, mergeBaseComparisonCode); !ok || note.EffectOnCompleteness != "nothing is compared" {
			t.Errorf("diff %s does not say nothing is compared: %#v", arg, result.Warnings)
		}
	}
}

// The merge-base selection pins the head commit it used; the result still names the head as
// the caller spelled it.
func TestResolveComparisonPinsTheHeadCommit(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)
	compared, err := resolveComparison(t.Context(), repo, "mergebase-trunk", "feature", true)
	if err != nil {
		t.Fatal(err)
	}
	if compared.head != rev(t, repo, "feature") || compared.displayHead() != "feature" || compared.base != rev(t, repo, "feature~1") {
		t.Errorf("comparison = %#v", compared)
	}
	// Control: tip-to-tip keeps both labels as given.
	compared, err = resolveComparison(t.Context(), repo, "mergebase-trunk", "feature", false)
	if err != nil || compared.base != "mergebase-trunk" || compared.head != "feature" || compared.displayHead() != "feature" {
		t.Errorf("tip-to-tip comparison = %#v, %v", compared, err)
	}
}

// The merge-base selection runs Git before the analysis does, so it applies the same metadata
// guard first: risk --repo takes the path as given and reaches it unguarded.
func TestResolveComparisonRefusesUnsafeMetadataFirst(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)
	write(t, repo, ".git/config", "[core\n")
	_, err := resolveComparison(t.Context(), repo, "mergebase-trunk", "feature", true)
	if err == nil || !strings.Contains(err.Error(), "refuse Git subprocesses") {
		t.Fatalf("resolveComparison on unsafe metadata = %v, want the metadata refusal", err)
	}
}

// A path both tips deleted after the branch point still changed in the merge-base range, so it
// is a valid filter there even though neither tip, the index nor the checkout has it.
func TestDiffMergeBaseChecksPathFiltersAgainstTheComparedRange(t *testing.T) {
	t.Parallel()
	repo := mergeBaseRepo(t)
	git(t, repo, "checkout", "-q", "-b", "old-base", "feature~1")
	write(t, repo, "old.go", "package p\n\nfunc Old() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-q", "-m", "old")
	git(t, repo, "checkout", "-q", "-b", "topic")
	git(t, repo, "rm", "-q", "old.go")
	git(t, repo, "commit", "-q", "-m", "topic drops old")
	git(t, repo, "checkout", "-q", "-b", "trunk2", "old-base")
	git(t, repo, "rm", "-q", "old.go")
	write(t, repo, "n.go", "package p\n\nfunc N() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-q", "-m", "trunk drops old")

	out, err := runDiffCommand(t, repo, "--json", "--base", "trunk2", "--head", "topic", "--merge-base", "old.go")
	if err != nil {
		t.Fatalf("diff --merge-base old.go: %v", err)
	}
	if got := diffChangeSummary(decodeDiff(t, out)); !slices.Equal(got, []string{"removed Old old.go"}) {
		t.Errorf("changes = %q, want Old removed", got)
	}
	// Control: in the tip-to-tip range old.go matches nothing and is rejected.
	if _, err := runDiffCommand(t, repo, "--json", "--base", "trunk2", "--head", "topic", "old.go"); err == nil {
		t.Error("tip-to-tip diff accepted a path neither tip has")
	}
}

// More excluded files than are named one by one are still all counted by risk.
func TestRiskCountsUnnamedSkippedFiles(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)
	const files = 205
	for i := range files {
		write(t, repo, fmt.Sprintf("vendor/v%03d.go", i), "package v\n")
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-q", "-m", "vendor")
	for i := range files {
		write(t, repo, fmt.Sprintf("vendor/v%03d.go", i), "package v\n\nfunc F() {}\n")
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-q", "-m", "vendor update")

	report := riskJSON(t, repo)
	if want := "205 changed files were skipped because Entire Graph does not analyze them (listed as changed, not analysed)"; report.NotAssessedReason != want {
		t.Errorf("reason = %q, want %q", report.NotAssessedReason, want)
	}
}

// mergedShapesRepo merges branches into trunk in every shape the merged-branch fallback meets.
// Each branch adds one Go file per commit, so a listed function names the commit it came from.
func mergedShapesRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init", "-b", "shapes-trunk")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	git(t, repo, "config", "commit.gpgsign", "false")
	add := func(name string) {
		write(t, repo, strings.ToLower(name)+".go", "package p\n\nfunc "+name+"() {}\n")
		git(t, repo, "add", ".")
		git(t, repo, "commit", "-q", "-m", name)
	}
	checkout := func(args ...string) { git(t, repo, append([]string{"checkout", "-q"}, args...)...) }
	add("Base")
	// sync: two commits, then trunk is merged into the branch (its tip is that sync merge),
	// then the branch is merged back.
	checkout("-b", "sync")
	add("SyncOne")
	add("SyncTwo")
	checkout("shapes-trunk")
	add("TrunkBeforeSync")
	checkout("sync")
	git(t, repo, "merge", "-q", "--no-edit", "shapes-trunk")
	checkout("shapes-trunk")
	add("TrunkAfterSync")
	git(t, repo, "merge", "-q", "--no-ff", "--no-edit", "sync")
	// multi: a plain branch of two commits, merged with a merge commit.
	checkout("-b", "multi")
	add("MultiOne")
	add("MultiTwo")
	checkout("shapes-trunk")
	add("TrunkBeforeMulti")
	git(t, repo, "merge", "-q", "--no-ff", "--no-edit", "multi")
	// squash: squash-merged, so trunk never contains the branch's commits.
	checkout("-b", "squash")
	add("SquashOne")
	add("SquashTwo")
	checkout("shapes-trunk")
	git(t, repo, "merge", "-q", "--squash", "squash")
	git(t, repo, "commit", "-q", "-m", "squash")
	// ff: fast-forwarded, so the branch's commits sit on trunk's first-parent history.
	checkout("-b", "ff")
	add("FastForward")
	checkout("shapes-trunk")
	git(t, repo, "merge", "-q", "--ff-only", "ff")
	// octopus: two branches merged by one octopus merge.
	checkout("-b", "octo-a")
	add("OctoA")
	checkout("shapes-trunk")
	checkout("-b", "octo-b")
	add("OctoB")
	checkout("shapes-trunk")
	add("TrunkBeforeOctopus")
	git(t, repo, "merge", "-q", "--no-edit", "octo-a", "octo-b")
	// nested: inner is merged into integ, and integ into trunk, so trunk reaches inner only
	// through two merges.
	checkout("-b", "inner")
	add("InnerOne")
	add("InnerTwo")
	checkout("shapes-trunk")
	checkout("-b", "integ")
	add("IntegOwn")
	git(t, repo, "merge", "-q", "--no-ff", "--no-edit", "inner")
	checkout("shapes-trunk")
	add("TrunkBeforeInteg")
	git(t, repo, "merge", "-q", "--no-ff", "--no-edit", "integ")
	add("TrunkAfterAll")
	return repo
}

func TestDiffMergedBranchShapes(t *testing.T) {
	t.Parallel()
	repo := mergedShapesRepo(t)
	for _, tc := range []struct {
		head, code string
		want       []string
	}{
		// The tip is a merge of trunk: trunk's commits are not the branch's.
		{"sync", mergedBranchFallbackCode, []string{"added SyncOne syncone.go", "added SyncTwo synctwo.go"}},
		{"multi", mergedBranchFallbackCode, []string{"added MultiOne multione.go", "added MultiTwo multitwo.go"}},
		{"squash", mergeBaseComparisonCode, []string{"added SquashOne squashone.go", "added SquashTwo squashtwo.go"}},
		{"octo-a", mergedBranchFallbackCode, []string{"added OctoA octoa.go"}},
		{"octo-b", mergedBranchFallbackCode, []string{"added OctoB octob.go"}},
		{"inner", mergedBranchFallbackCode, []string{"added InnerOne innerone.go", "added InnerTwo innertwo.go"}},
		{"integ", mergedBranchFallbackCode, []string{"added InnerOne innerone.go", "added InnerTwo innertwo.go", "added IntegOwn integown.go"}},
		// A fast-forward leaves no record of where the branch began.
		{"ff", mergeBaseComparisonCode, nil},
	} {
		out, err := runDiffCommand(t, repo, "--json", "shapes-trunk..."+tc.head)
		if err != nil {
			t.Fatalf("diff shapes-trunk...%s: %v", tc.head, err)
		}
		result := decodeDiff(t, out)
		if got := diffChangeSummary(result); !slices.Equal(got, tc.want) {
			t.Errorf("%s: changes = %q, want %q", tc.head, got, tc.want)
		}
		note, ok := warningByCode(result, tc.code)
		if !ok {
			t.Errorf("%s: no %s note: %#v", tc.head, tc.code, result.Warnings)
			continue
		}
		switch tc.code {
		case mergedBranchFallbackCode:
			if !strings.Contains(note.Detail, "was merged into shapes-trunk by ") || !strings.Contains(note.Detail, "first parent") {
				t.Errorf("%s: fallback note does not say what was compared: %q", tc.head, note.Detail)
			}
		case mergeBaseComparisonCode:
			if tc.want == nil && (!strings.Contains(note.Detail, "fast-forwarded") || !strings.Contains(note.Detail, "cannot be recovered")) {
				t.Errorf("%s: note does not say the range cannot be recovered: %q", tc.head, note.Detail)
			}
		}
	}
}

// A shallow clone whose history stops before the branch point has no common ancestor to find.
// Saying the histories are unrelated would send the caller back to the tip-to-tip comparison.
func TestDiffMergeBaseSaysWhenAShallowCloneLacksTheMergeBase(t *testing.T) {
	t.Parallel()
	source := mergeBaseRepo(t)
	clone := filepath.Join(t.TempDir(), "shallow")
	git(t, t.TempDir(), "clone", "-q", "--depth", "1", "--no-single-branch", "file://"+filepath.ToSlash(source), clone)
	git(t, clone, "branch", "-q", "feature", "origin/feature")

	_, err := runDiffCommand(t, clone, "--json", "mergebase-trunk...feature")
	if err == nil || !strings.Contains(err.Error(), "shallow clone") || !strings.Contains(err.Error(), "fetch") || strings.Contains(err.Error(), "no common ancestor") {
		t.Fatalf("shallow merge-base diff = %v, want a shallow-clone error suggesting a fetch", err)
	}
	// Control: the full repository finds the merge base.
	if _, err := runDiffCommand(t, source, "--json", "mergebase-trunk...feature"); err != nil {
		t.Fatalf("full repository: %v", err)
	}
}
