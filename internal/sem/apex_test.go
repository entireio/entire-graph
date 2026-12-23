package sem

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"
)

func TestApexEngineRouting(t *testing.T) {
	for _, engine := range []string{"", "rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			caps := Capabilities()
			want := engine != "go"
			if slices.Contains(caps.SemanticLanguages, "Apex") != want || slices.Contains(caps.SupportedLanguages, "Apex") != want {
				t.Fatalf("%s: unexpected Apex capability", engine)
			}
			for _, relation := range []string{"CALLS", "CONSTRUCTS", "EXTENDS", "INHERITS", "IMPLEMENTS", "USES_TYPE"} {
				if slices.Contains(caps.RelationSupportByLanguage["Apex"], relation) != want {
					t.Errorf("%s: unexpected Apex relation support for %s", engine, relation)
				}
			}
			for _, ext := range []string{".cls", ".trigger"} {
				spec, ok := languageForPath("Example" + ext)
				if ok != want || ok && spec.language != "Apex" || slices.Contains(caps.SupportedFileExtensions, ext) != want {
					t.Errorf("%s: unexpected routing for %s", engine, ext)
				}
			}
		})
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing"))
	if _, ok := languageForPath("Example.cls"); !ok || !slices.Contains(Capabilities().SemanticLanguages, "Apex") {
		t.Fatal("missing override changed Apex routing")
	}
	if _, err := rustEnginePath(); err == nil {
		t.Fatal("missing explicit Rust binary should prevent execution")
	}
}

func TestRustApexFixture(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("Apex requires the Rust companion")
	}
	repo := t.TempDir()
	if err := os.CopyFS(repo, os.DirFS("testdata/langmatrix/apex")); err != nil {
		t.Fatal(err)
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		h := snap.Header.Completeness.Health
		if snap.Header.LanguageTiers["Apex"] != "semantic" || h.Status != "ok" || h.Languages["Apex"].SourceFiles != 5 || len(snap.Header.PartialFailures) != 0 {
			t.Fatalf("%s: health %+v failures %+v", profile, h, snap.Header.PartialFailures)
		}
		names := map[string]string{}
		for _, s := range snap.Symbols {
			names[s.ID] = s.QualifiedName
		}
		names["external:type:Account"] = "Account"
		var got, want []string
		for _, r := range snap.Relations {
			if r.Type == "DEFINES" || r.Type == "CONTAINS" {
				continue
			}
			got = append(got, names[r.FromID]+" "+r.Type+" "+names[r.ToID])
			if (profile == ProfileFull) != (len(r.Evidence) > 0) {
				t.Errorf("%s: incorrect evidence: %+v", profile, r)
			}
		}
		if profile != ProfileSyntaxOnly {
			want = append(want, "AccountChange CALLS Handler.applyChanges", "Handler.applyChanges CALLS Ledger.add", "Handler.applyChanges CONSTRUCTS Ledger")
		}
		if profile == ProfileFull {
			want = append(want, "Ledger EXTENDS LedgerBase", "Ledger INHERITS LedgerBase", "Ledger IMPLEMENTS Book", "AccountChange USES_TYPE Account")
		}
		slices.Sort(got)
		slices.Sort(want)
		if !slices.Equal(got, want) {
			t.Errorf("%s: got %v want %v", profile, got, want)
		}
	}
}

func TestRustApexChangeParser(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("Apex requires the Rust companion")
	}
	parser, err := newChangeParser(t.Context(), time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer parser.abort()
	source := "public class Handler {\n public void run() {}\n}"
	entities, language, status, err := parser.parse(t.Context(), "Handler.CLS", source)
	if err != nil || language != "Apex" || status.ParseError || len(entities) != 2 || entities[1].Name != "Handler.run" || entities[1].nameLine != 2 {
		t.Fatalf("got %s %+v %+v, err=%v", language, entities, status, err)
	}
	_, language, status, err = parser.parse(t.Context(), "Broken.trigger", "trigger Broken on Account (before insert) {")
	if err != nil || language != "Apex" || !status.ParseError || status.Code != "E_PARSE_ERROR" {
		t.Fatalf("missing trigger diagnostic: %s %+v, err=%v", language, status, err)
	}
	if err := parser.finish(); err != nil {
		t.Fatal(err)
	}
}

func TestRustApexSharedClassExtension(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("Apex requires the Rust companion")
	}
	repo := t.TempDir()
	other := map[string]string{
		"article.cls": "% a class heading\n\\NeedsTeXFormat{LaTeX2e}\n\\ProvidesClass{article}\n",
		"Module.CLS":  "VERSION 1.0 CLASS\nBEGIN\nEND\nAttribute VB_Name = \"Module\"\n' example",
		"VBA.cls":     "Attribute VB_Name = \"Foo\"\n' class Foo {}\n",
	}
	parser, err := newChangeParser(t.Context(), time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer parser.abort()
	for name, source := range other {
		writeFile(t, repo, name, source)
		entities, language, status, err := parser.parse(t.Context(), name, source)
		if err != nil || language != "" || len(entities) != 0 || status != (ParseStatus{}) {
			t.Fatalf("misclassified %s: %q %+v %+v %v", name, language, entities, status, err)
		}
	}
	writeFile(t, repo, "Valid.cls", "/* header */\n@isTest(SeeAllData=false)\nprivate class Valid { static void example() {} }")
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		if len(snap.Files) != 1 || snap.Files[0].Path != "Valid.cls" || len(snap.Symbols) != 2 || len(snap.Header.PartialFailures) != 0 || snap.Header.Completeness.Health.Status != "ok" {
			t.Fatalf("%s: got %+v, %+v", profile, snap.Files, snap.Header.Completeness)
		}
	}
	_, language, status, err := parser.parse(t.Context(), "Broken.cls", "public class Broken {")
	if err != nil || language != "Apex" || status.Code != "E_PARSE_ERROR" {
		t.Fatalf("missing malformed Apex failure: %q %+v %v", language, status, err)
	}
	if err := parser.finish(); err != nil {
		t.Fatal(err)
	}
}

func TestRustApexRelationCapabilities(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("Apex requires the Rust companion")
	}
	repo := t.TempDir()
	if err := os.CopyFS(repo, os.DirFS("testdata/langmatrix/apex")); err != nil {
		t.Fatal(err)
	}
	// Full-profile signature and test relations run after the Apex call pass.
	writeFile(t, repo, "Usage.cls", "public class Usage { public Ledger echo(Ledger input) { return input; } public void testLedger() {} }")
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	seen := map[string]bool{}
	for _, r := range snap.Relations {
		// Clone detection is a repository-level heuristic.
		if r.Type != "SIMILAR_TO" {
			seen[r.Type] = true
		}
	}
	if got, want := matrixSortedKeys(seen), Capabilities().RelationSupportByLanguage["Apex"]; !slices.Equal(got, want) {
		t.Fatalf("Apex emitted %v but advertises %v", got, want)
	}
}

func TestRustApexClassChangesFollowContent(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("Apex requires the Rust companion")
	}
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	git(t, repo, "commit", "--allow-empty", "-m", "empty")
	const name = "Shared.CLS"
	const tex = "\\ProvidesClass{article}\n"
	const vb = "VERSION 1.0 CLASS\nBEGIN\nEND\nAttribute VB_Name = \"Foo\"\n"
	const apex = "public class Shared {}"
	for _, step := range []struct {
		label, path, source, status string
		unsupported                 bool
	}{
		{"add TeX", name, tex, "", true},
		{"edit TeX", name, tex + "% comment\n", "", true},
		{"change to VB", name, vb, "", true},
		{"enter Apex", name, apex, "A", true},
		{"leave Apex", name, tex, "D", true},
		{"delete TeX", name, "", "", true},
		{"add Apex", name, apex, "A", false},
		{"delete Apex", name, "", "D", false},
		{"add trigger", "Shared.trigger", "trigger Shared on Account (before insert) {}", "A", false},
		{"delete trigger", "Shared.trigger", "", "D", false},
	} {
		base := rev(t, repo, "HEAD")
		if step.source == "" {
			git(t, repo, "rm", step.path)
		} else {
			writeFile(t, repo, step.path, step.source)
			git(t, repo, "add", step.path)
		}
		git(t, repo, "commit", "-m", step.label)
		head := rev(t, repo, "HEAD")
		t.Run(step.label, func(t *testing.T) {
			result, err := AnalyzeGitRange(t.Context(), repo, base, head, nil)
			if err != nil {
				t.Fatal(err)
			}
			if step.status == "" {
				if len(result.Files) != 0 {
					t.Errorf("unexpected module change: %+v", result.Files)
				}
			} else if len(result.Files) != 1 || result.Files[0].Language != "Apex" || result.Files[0].Status != step.status ||
				result.Files[0].Path != step.path || len(result.Files[0].Changes) != 1 || result.Files[0].Changes[0].Name != "Shared" {
				t.Errorf("want %s for Shared, got %+v", step.status, result.Files)
			}
			found := false
			for _, w := range result.Warnings {
				if w.Code == "W_UNSUPPORTED_FILE" && w.FilePath == step.path {
					found = true
				}
				if w.Code == "E_PARSE_ERROR" {
					t.Errorf("unexpected failure: %+v", w)
				}
			}
			if found != step.unsupported {
				t.Errorf("unexpected warnings: %+v", result.Warnings)
			}
		})
	}
}
