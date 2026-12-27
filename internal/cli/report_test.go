package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestIndexReportEscapesRepositoryText(t *testing.T) {
	// Use the renderer directly so paths with characters forbidden by the
	// host filesystem are still checked on every platform.
	header := sem.SnapshotHeader{
		RepoKey: "local/a`b\n# title", ProviderVersion: "<dev>",
		Warnings: []sem.ProviderWarning{{Code: "a|b"}},
	}
	files := map[string]int{
		"<em>&.go": 1, "[read](dest).go": 2, "__name__.go": 3,
		"a\\|b.go": 4, "normal.go": 5, "![image](url).go": 6,
		"https://example.invalid": 7, "www.example.invalid": 8,
	}
	report := renderGraphReport(header, sem.IndexSymbolCounts{Files: files})
	for _, want := range []string{
		"| &lt;em&gt;&amp;.go | 1 |", `| \[read\]\(dest\).go | 2 |`,
		`| \_\_name\_\_.go | 3 |`, `| a\\\|b.go | 4 |`, "| normal.go | 5 |",
		`| \!\[image\]\(url\).go | 6 |`, `| a\|b | 1 |`, "&lt;dev&gt;", "- Repository: ``local/a`b",
		"| https&#58;//example.invalid | 7 |", "| www&#46;example.invalid | 8 |",
	} {
		if !strings.Contains(report, want) {
			t.Errorf("missing literal %q in report:\n%s", want, report)
		}
	}
	if strings.Contains(report, "\n# title") {
		t.Error("repository name started another heading")
	}
}

func TestReportMarkdownUsesSharedEscapingWithoutTruncation(t *testing.T) {
	text := "<tag>&@name **bold** [link](target) __x__ |"
	if got, want := markdownTableCell(text), mdText(text); got != want {
		t.Errorf("report %q differs from escaped prose %q", got, want)
	}
	long := strings.Repeat("a", riskMarkdownTextRunes+1) + ".go"
	if got := markdownTableCell(long); got != long {
		t.Errorf("report path truncated or changed: %q", got)
	}
}

func TestIndexReportPublication(t *testing.T) {
	repo := outputPathRepo(t)
	report := filepath.Join(repo, "new", "nested", "report.md")
	cache := t.TempDir()
	render := func(extra ...string) error {
		t.Helper()
		args := []string{"index", "--repo", repo, "--cache-dir", cache, "--report", report, "--format", "json"}
		return Run(t.Context(), Options{Version: "test", Stdout: &bytes.Buffer{}}, append(args, extra...))
	}
	if err := render(); err != nil {
		t.Fatalf("create missing parents: %v", err)
	}
	before := markOutputTime(t, report)
	if err := render(); err != nil {
		t.Fatal(err)
	}
	assertOutputUnchanged(t, report, before)

	// The original generated file stays readable under its other name.
	// A truncate-and-rewrite would change both names.
	original := filepath.Join(t.TempDir(), "original.md")
	if err := os.Link(report, original); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "next.go", "package auth\nfunc Next() {}\n")
	git(t, repo, "add", "next.go")
	git(t, repo, "commit", "-m", "next")
	if err := render(); err != nil {
		t.Fatalf("refresh a previous report without --force-report: %v", err)
	}
	old, err := os.ReadFile(original)
	if err != nil {
		t.Fatal(err)
	}
	fresh, err := os.ReadFile(report)
	if err != nil || bytes.Contains(old, []byte("next.go")) || !bytes.Contains(fresh, []byte("next.go")) {
		t.Fatalf("report was not replaced intact: %v\nold:\n%s\nnew:\n%s", err, old, fresh)
	}
	assertOutputUnchanged(t, original, before)
}

func TestIndexReportProtectsOtherFiles(t *testing.T) {
	repo := outputPathRepo(t)
	cache := t.TempDir()
	dir := t.TempDir()
	path := filepath.Join(dir, "notes.md")
	args := []string{"index", "--repo", repo, "--cache-dir", cache, "--report", path, "--format", "json"}
	run := func(extra ...string) error {
		return Run(t.Context(), Options{Version: "test", Stdout: &bytes.Buffer{}}, append(args, extra...))
	}
	const template = "# Graph report\n\n- Repository: `TBD`\n- Commit: `TBD`\n- Tree: `TBD`\n" +
		"- Provider: `entire-graph` TBD\n- Completeness: **TBD**\n- Graph: **TBD**\n\n" +
		"## Languages\n\n| Language | Tier | Files | Symbols |\n| --- | --- | --- | --- |\n\n" +
		"Owner notes that must survive.\n"
	if err := run(); err != nil {
		t.Fatal(err)
	}
	generated, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(path, 0o600); err != nil {
		t.Fatal(err)
	}
	for _, contents := range []string{
		"", "private notes\n", "# Graph report\n\n- Repository: `local/repo`\nHandwritten notes\n",
		template, string(generated) + "\nKeep these handwritten notes.\n",
		string(generated) + "\n| Owner | Notes |\n| --- | --- |\n| Me | Keep this |\n",
	} {
		if err := os.WriteFile(path, []byte(contents), 0o600); err != nil {
			t.Fatal(err)
		}
		before := markOutputTime(t, path)
		if err := run(); err == nil || !strings.Contains(err.Error(), "--force-report") || !strings.Contains(err.Error(), path) {
			t.Fatalf("expected a refusal naming the file and --force-report, got %v", err)
		}
		assertVictimIntact(t, path, contents)
		assertOutputUnchanged(t, path, before)
	}
	if err := run("--force-report"); err != nil {
		t.Fatalf("explicit overwrite: %v", err)
	}
	if data, err := os.ReadFile(path); err != nil || !bytes.HasPrefix(data, []byte("# Graph report\n")) {
		t.Fatalf("forced report: %q, %v", data, err)
	}
	if info, err := os.Stat(path); err != nil || runtime.GOOS != "windows" && info.Mode().Perm() != 0o600 {
		t.Fatalf("forced replacement changed private permissions: %v, %v", info, err)
	}
	if entries, err := os.ReadDir(dir); err != nil || len(entries) != 1 {
		t.Fatalf("unexpected report directory contents: %v, %v", entries, err)
	}
}

func TestIndexReportRefusalDisplaysPath(t *testing.T) {
	repo, dir := outputPathRepo(t), t.TempDir()
	// Windows supplies backslashes in the directory. Exercise the same
	// diagnostic on Unix with a literal backslash in the filename.
	name := "notes.md"
	if runtime.GOOS != "windows" {
		name = `reports\notes.md`
	}
	write(t, dir, name, "private notes")
	path := filepath.Join(dir, name)
	err := runIndexReport(t, repo, path)
	if err == nil || !strings.Contains(err.Error(), path) || !strings.Contains(err.Error(), "--force-report") {
		t.Fatalf("expected a refusal containing the original path %s, got %v", path, err)
	}
	assertVictimIntact(t, path, "private notes")

	if runtime.GOOS != "windows" {
		name = "notes\nsecond.md"
		write(t, dir, name, "private notes")
		path = filepath.Join(dir, name)
		err = runIndexReport(t, repo, path)
		if err == nil || strings.ContainsAny(err.Error(), "\r\n") || !strings.Contains(err.Error(), "second.md") {
			t.Fatalf("expected the full filename on one line, got %v", err)
		}
		assertVictimIntact(t, path, "private notes")
	}
}

func TestIndexReportRejectsNumericAnnotations(t *testing.T) {
	repo := outputPathRepo(t)
	path := filepath.Join(t.TempDir(), "report.md")
	if err := runIndexReport(t, repo, path); err != nil {
		t.Fatal(err)
	}
	generated, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, note := range []string{
		"| Review time | 42 |\n",
		"\n| File | Count |\n| --- | --- |\n| Notes | 1 |\n",
		"\n## Warnings\n\n| Code | Count |\n| Review | 1 |\n",
		"\n## Warnings\n\n| Code | Count |\n| --- | --- |\n| Review | 1 |\n",
	} {
		annotated := string(generated) + note
		if err := os.WriteFile(path, []byte(annotated), 0o600); err != nil {
			t.Fatal(err)
		}
		before := markOutputTime(t, path)
		if err := runIndexReport(t, repo, path); err == nil {
			t.Errorf("overwrote annotated report ending in %q", note)
		}
		assertVictimIntact(t, path, annotated)
		assertOutputUnchanged(t, path, before)
	}
	// The shape and totals still match when a user edits an existing row.
	edited := strings.Replace(string(generated), "auth.go", "mine.go", 1)
	if edited == string(generated) || requireGraphReport(strings.NewReader(edited)) == nil {
		t.Fatal("expected an edited file row to block refresh")
	}
}

func TestIndexForceReportFlagValidation(t *testing.T) {
	// The switch cannot consume a following positional as the report path.
	flags, rest, err := parseIndexFlags([]string{"--force-report", "notes.md"})
	if err != nil || !flags.ForceReport || flags.Report != "" || len(rest) != 1 || rest[0] != "notes.md" {
		t.Fatalf("parse --force-report: flags=%+v rest=%q err=%v", flags, rest, err)
	}

	const missing = "--force-report requires --report"
	if err := checkPreflight("test", "index --force-report"); err == nil || !strings.Contains(err.Error(), missing) {
		t.Fatalf("preflight without a report: %v", err)
	}
	if err := checkPreflight("test", "index --report notes.md --force-report"); err != nil {
		t.Fatalf("preflight with a report: %v", err)
	}

	cache := filepath.Join(t.TempDir(), "cache")
	var stdout bytes.Buffer
	err = Run(t.Context(), Options{Version: "test", Stdout: &stdout},
		[]string{"index", "--repo", outputPathRepo(t), "--cache-dir", cache, "--force-report"})
	if err == nil || !strings.Contains(err.Error(), missing) {
		t.Fatalf("index without a report: %v", err)
	}
	if _, err := os.Stat(cache); !os.IsNotExist(err) || stdout.Len() != 0 {
		t.Fatalf("invalid index command had side effects: cache stat=%v stdout=%q", err, stdout.String())
	}
}

func TestIndexReportOverwriteIndependentOfRebuild(t *testing.T) {
	repo := outputPathRepo(t)
	cache, dir := t.TempDir(), t.TempDir()
	path := filepath.Join(dir, "notes.md")
	write(t, dir, "notes.md", "notes")
	var stdout bytes.Buffer
	run := func(extra ...string) error {
		stdout.Reset()
		args := []string{"index", "--repo", repo, "--cache-dir", cache, "--format", "json"}
		return Run(t.Context(), Options{Version: "test", Stdout: &stdout}, append(args, extra...))
	}
	if err := run("--force", "--report", path); err == nil || !strings.Contains(err.Error(), "--force-report") {
		t.Errorf("cache rebuild should refuse unrelated content and name the override: %v", err)
	}
	assertVictimIntact(t, path, "notes")
	if err := run("--force-report"); err == nil || !strings.Contains(err.Error(), "requires --report") {
		t.Fatalf("missing report path: %v", err)
	}
	if err := run("--force-report", "--report", path); err != nil {
		t.Fatal(err)
	}
	var result indexResponse
	if err := json.Unmarshal(stdout.Bytes(), &result); err != nil || !result.IndexCacheHit {
		t.Fatalf("overwriting report should reuse the warm index: hit=%v, err=%v", result.IndexCacheHit, err)
	}
	if data, err := os.ReadFile(path); err != nil || !bytes.HasPrefix(data, []byte("# Graph report\n")) {
		t.Fatalf("report override failed: %q, %v", data, err)
	}
}

// Earlier output from a four-file repository before report checksums.
const originalGraphReport = "# Graph report\n" +
	"\n" +
	"- Repository: `local/repo`\n" +
	"- Commit: `067498574a277b2a86bc586b899c0f6f44969b15`\n" +
	"- Tree: `e99b58f350ea274b6d354ee54145afc91a4323bd`\n" +
	"- Provider: `entire-graph` dev, schema `1.6`, profile `full`\n" +
	"- Completeness: **ok** (4 of 4 files parsed, 0 partial failures)\n" +
	"- Graph: **4 symbols**, **4 relations**\n" +
	"\n" +
	"## Languages\n" +
	"\n" +
	"| Language | Tier | Files | Symbols |\n" +
	"| --- | --- | --- | --- |\n" +
	"| Go | semantic | 4 | 4 |\n" +
	"\n" +
	"## Symbol kinds\n" +
	"\n" +
	"| Kind | Count |\n" +
	"| --- | --- |\n" +
	"| function | 4 |\n" +
	"\n" +
	"## Relations\n" +
	"\n" +
	"| Relation | Count |\n" +
	"| --- | --- |\n" +
	"| DEFINES | 4 |\n" +
	"\n" +
	"## Top files by symbol count\n" +
	"\n" +
	"| File | Count |\n" +
	"| --- | --- |\n" +
	"| <em>.go | 1 |\n" +
	"| [read](dest).go | 1 |\n" +
	"| __name__.go | 1 |\n" +
	"| normal.go | 1 |\n"

func TestEarlierReportMissingCountTables(t *testing.T) {
	prefix, _, kinds := strings.Cut(originalGraphReport, "## Symbol kinds")
	_, top, files := strings.Cut(originalGraphReport, "## Top files by symbol count")
	if !kinds || !files {
		t.Fatal("expected both tables in earlier report")
	}
	edited := prefix + "## Top files by symbol count" + top
	dir := t.TempDir()
	path := filepath.Join(dir, "previous.md")
	write(t, dir, "previous.md", edited)
	before := markOutputTime(t, path)
	err := runIndexReport(t, outputPathRepo(t), path)
	if err == nil || !strings.Contains(err.Error(), "--force-report") {
		t.Errorf("expected refusal after removing both tables, got %v", err)
	}
	assertVictimIntact(t, path, edited)
	assertOutputUnchanged(t, path, before)
}

func TestIndexReportRefreshesEarlierFormat(t *testing.T) {
	const earlier = originalGraphReport
	for _, note := range []string{"| Review | 1 |\n", "\n| File | Count |\n| --- | --- |\n| Notes | 1 |\n"} {
		if err := requireGraphReport(strings.NewReader(earlier + note)); err == nil {
			t.Errorf("accepted an annotated earlier report ending in %q", note)
		}
	}
	dir := t.TempDir()
	write(t, dir, "previous.md", earlier)
	path := filepath.Join(dir, "previous.md")
	if err := runIndexReport(t, outputPathRepo(t), path); err != nil {
		t.Fatal(err)
	}
	if data, err := os.ReadFile(path); err != nil || !bytes.HasPrefix(data, []byte("# Graph report\n")) || bytes.Contains(data, []byte("<em>.go")) {
		t.Fatalf("earlier report was not refreshed: %s, %v", data, err)
	}
}

// A pre-checksum report with a truncated file ranking and one parse failure.
func earlierRankedReport() string {
	var b strings.Builder
	b.WriteString("# Graph report\n\n- Repository: `local/repo`\n" +
		"- Commit: `067498574a277b2a86bc586b899c0f6f44969b15`\n" +
		"- Tree: `e99b58f350ea274b6d354ee54145afc91a4323bd`\n" +
		"- Provider: `entire-graph` dev, schema `1.6`, profile `full`\n" +
		"- Completeness: **ok** (22 of 22 files parsed, 1 partial failures)\n" +
		"- Graph: **21 symbols**, **21 relations**\n\n## Languages\n\n" +
		"| Language | Tier | Files | Symbols |\n| --- | --- | --- | --- |\n| Go | semantic | 22 | 21 |\n" +
		"\n## Symbol kinds\n\n| Kind | Count |\n| --- | --- |\n| function | 21 |\n" +
		"\n## Relations\n\n| Relation | Count |\n| --- | --- |\n| DEFINES | 21 |\n" +
		"\n## Top files by symbol count\n\n| File | Count |\n| --- | --- |\n")
	for i := 1; i <= 20; i++ {
		fmt.Fprintf(&b, "| file%02d.go | 1 |\n", i)
	}
	b.WriteString("\n1 more not shown.\n\n## Partial failures\n\n| Code | Count |\n| --- | --- |\n| E_PARSE_ERROR | 1 |\n")
	return b.String()
}

func TestIndexReportGuardsEarlierTables(t *testing.T) {
	repo := outputPathRepo(t)
	earlier := earlierRankedReport()
	divider, _, _ := strings.Cut(earlier, "| Go |")
	template := strings.NewReplacer(
		"067498574a277b2a86bc586b899c0f6f44969b15", strings.Repeat("0", 40),
		"e99b58f350ea274b6d354ee54145afc91a4323bd", strings.Repeat("0", 40),
		"21 symbols", "5 symbols", "21 relations", "1 relations",
	).Replace(divider) + "| My notes on the design | keep | 1 | 2 |\n"
	for name, edited := range map[string]string{
		"numeric annotation":   earlier + "| Review notes | 1 |\n",
		"extra failure":        earlier + "| E_UNPARSEABLE | 1 |\n",
		"handwritten template": template,
		"missing rows":         divider,
		"missing file ranking": strings.Split(earlier, "\n## Top files")[0],
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			path := filepath.Join(dir, "notes.md")
			write(t, dir, "notes.md", edited)
			before := markOutputTime(t, path)
			err := runIndexReport(t, repo, path)
			if err == nil || !strings.Contains(err.Error(), "--force-report") {
				t.Errorf("expected refusal with override instructions, got %v", err)
			}
			assertVictimIntact(t, path, edited)
			assertOutputUnchanged(t, path, before)
		})
	}
	dir := t.TempDir()
	path := filepath.Join(dir, "report.md")
	write(t, dir, "report.md", earlier)
	if err := runIndexReport(t, repo, path); err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(path)
	if err != nil || !bytes.Contains(got, []byte("<!-- entire-graph report ")) {
		t.Fatalf("genuine ranked report was not refreshed: %v", err)
	}
}

func TestLegacyReportCounts(t *testing.T) {
	report := earlierRankedReport()
	withWarning := strings.Replace(report, "## Partial failures",
		"## Warnings\n\n| Code | Count |\n| --- | --- |\n| W_REPO_IGNORED_SOURCE | 1 |\n\n## Partial failures", 1)
	for _, valid := range []string{
		withWarning,
		strings.Replace(report, "file01.go", `a\|b.go`, 1),
		strings.Replace(report, "Go | semantic | 22 | 21", "Go | semantic | 21 | 21 |\n| JSON | inventory-only | 1 | 0", 1),
	} {
		if err := requireGraphReport(strings.NewReader(valid)); err != nil {
			t.Errorf("rejected earlier report: %v\n%s", err, valid)
		}
	}
	for _, edit := range []struct{ old, replacement string }{
		{"067498574a277b2a86bc586b899c0f6f44969b15", strings.Repeat("0", 40)},
		{"22 of 22", "23 of 22"},
		{"21 symbols", strings.Repeat("9", 25) + " symbols"},
		{"semantic | 22 | 21", "semantic | 21 | 21"},
		{"semantic | 22 | 21", "semantic | 22 | 20"},
		{"function | 21", "function | 19"},
		{"DEFINES | 21", "DEFINES | 22"},
		{"file02.go", "file01.go"},
		{"file01.go", "review | notes"},
		{"1 more not shown.", "2 more not shown."},
		{"1 more not shown.\n\n", ""},
		{"W_REPO_IGNORED_SOURCE", "My notes"},
		{"E_PARSE_ERROR", "Review notes"},
		{"E_PARSE_ERROR | 1", "E_PARSE_ERROR | 0"},
		{"\n## Partial failures\n\n| Code | Count |\n| --- | --- |\n| E_PARSE_ERROR | 1 |\n", ""},
	} {
		edited := strings.Replace(withWarning, edit.old, edit.replacement, 1)
		if edited == withWarning || requireGraphReport(strings.NewReader(edited)) == nil {
			t.Errorf("expected refusal after replacing %q with %q", edit.old, edit.replacement)
		}
	}
}

func markOutputTime(t *testing.T, path string) os.FileInfo {
	t.Helper()
	stamp := time.Unix(1600000000, 0)
	if err := os.Chtimes(path, stamp, stamp); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	return info
}

func assertOutputUnchanged(t *testing.T, path string, before os.FileInfo) {
	t.Helper()
	after, err := os.Stat(path)
	if err != nil || !os.SameFile(before, after) || !before.ModTime().Equal(after.ModTime()) {
		t.Fatalf("%s was rewritten: before %v, after %v, err %v", path, before, after, err)
	}
}

// TestIndexReportIsDeterministicAndSummarizesTheSnapshot covers the one property a
// generated report has to have to be worth anything: the same tree renders the
// same bytes, so the file can be committed, diffed, and reviewed. It also pins
// that the report is a projection of the snapshot's own summary — the counts it
// prints have to match what the graph found, not a second pass over the source.
func TestIndexReportIsDeterministicAndSummarizesTheSnapshot(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "auth.go", `package auth

func ValidateToken(token string) bool { return Helper(token) }

func Helper(token string) bool { return token != "" }
`)
	write(t, repo, "svc.py", "def handler():\n    return True\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	cacheDir := t.TempDir()
	render := func(name string) string {
		t.Helper()
		path := filepath.Join(t.TempDir(), name)
		if err := Run(t.Context(), Options{
			Version: "test-version",
			Env:     EntireEnv{RepoRoot: repo, PluginDataDir: cacheDir},
			Stdout:  &bytes.Buffer{},
		}, []string{"index", "--repo", repo, "--format", "json", "--report", path}); err != nil {
			t.Fatal(err)
		}
		content, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		return string(content)
	}

	first := render("GRAPH_REPORT.md")
	// The second run is served from the cache written by the first, so this also
	// pins that a cached snapshot renders identically to a freshly built one.
	if second := render("GRAPH_REPORT-again.md"); first != second {
		t.Fatalf("report is not deterministic for one tree:\n--- first ---\n%s\n--- second ---\n%s", first, second)
	}
	for _, want := range []string{
		"# Graph report", "- Completeness: **ok**", "## Languages",
		"| Go | semantic | 1 | 2 |", "| Python | semantic | 1 | 1 |",
		"## Symbol kinds", "| function | 3 |", "## Relations", "| CALLS | 1 |",
		"## Top files by symbol count", "| auth.go | 2 |",
	} {
		if !strings.Contains(first, want) {
			t.Fatalf("report missing %q:\n%s", want, first)
		}
	}
	// Nothing outside the snapshot may reach the file, or two runs of one tree
	// would diff on someone else's machine.
	if strings.Contains(first, repo) {
		t.Fatalf("report leaked an absolute machine path:\n%s", first)
	}
}

// A report generated during publication, from the gzip entry alone, or
// while repairing the SQLite store must include exactly the same symbols.
func TestIndexReportAcrossStoreRepair(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "one.go", "package one\ntype Thing struct{}\nfunc Start() {}\n")
	write(t, repo, "two.go", "package one\nfunc Stop() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "fixture")
	cache := t.TempDir()
	for _, profile := range []string{"syntax-only", "fast", "full"} {
		t.Run(profile, func(t *testing.T) {
			render := func(store string, force, wantHit bool) string {
				t.Helper()
				t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", store)
				path := filepath.Join(t.TempDir(), "report.md")
				args := []string{"index", "--repo", repo, "--profile", profile, "--cache-dir", cache, "--report", path, "--format", "json"}
				if force {
					args = append(args, "--force")
				}
				var output bytes.Buffer
				if err := Run(t.Context(), Options{Version: "test-version", Stdout: &output}, args); err != nil {
					t.Fatal(err)
				}
				var result indexResponse
				if err := json.Unmarshal(output.Bytes(), &result); err != nil {
					t.Fatal(err)
				}
				if result.IndexCacheHit != wantHit {
					t.Fatalf("store=%s force=%t cache hit=%t, want %t", store, force, result.IndexCacheHit, wantHit)
				}
				contents, err := os.ReadFile(path)
				if err != nil {
					t.Fatal(err)
				}
				return string(contents)
			}
			baseline := render("0", false, false)
			if !strings.Contains(baseline, "| one.go | 2 |") || !strings.Contains(baseline, "| two.go | 1 |") || !strings.Contains(baseline, "| function | 2 |") {
				t.Fatalf("unexpected symbol counts:\n%s", baseline)
			}
			for _, tc := range []struct {
				name, store string
				force       bool
			}{
				{"gzip", "0", false}, {"repair", "1", false}, {"warm", "1", false}, {"rebuild", "1", true},
			} {
				if got := render(tc.store, tc.force, !tc.force); got != baseline {
					t.Fatalf("%s changed the report:\n%s\nwant:\n%s", tc.name, got, baseline)
				}
			}
		})
	}
}
