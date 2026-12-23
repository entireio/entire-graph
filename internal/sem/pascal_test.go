package sem

import (
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

// The Go provider still sees Pascal and Puppet inventory placeholders. Test
// each engine against its own expected output instead of relaxing parity.
func TestPascalEngineSnapshots(t *testing.T) {
	dir := filepath.Join("testdata", "langmatrix", "pascal")
	for _, engine := range []string{"", "rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			snap, err := BuildProviderSnapshotWithOptions(t.Context(), dir, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
			if err != nil {
				t.Fatal(err)
			}
			if len(snap.Header.PartialFailures) != 0 {
				t.Fatalf("unexpected failures %v", snap.Header.PartialFailures)
			}
			if engine == "go" {
				if len(snap.Files) != 3 || len(snap.Symbols) != 3 || snap.Header.LanguageTiers["Pascal"] != "inventory-only" || snap.Header.LanguageTiers["Puppet"] != "inventory-only" {
					t.Fatalf("unexpected Go files %v, symbols %v, tiers %v", snap.Files, snap.Symbols, snap.Header.LanguageTiers)
				}
				for _, s := range snap.Symbols {
					if s.Kind != "document" {
						t.Errorf("Go symbol %s is not an inventory document", s.ID)
					}
				}
				return
			}
			health := snap.Header.Completeness.Health
			if snap.Header.LanguageTiers["Pascal"] != "semantic" || health.Status != "ok" || health.Languages["Pascal"].SourceFiles != 9 {
				t.Fatalf("Rust tiers %v, health %+v", snap.Header.LanguageTiers, health)
			}
			// Check every advertised relation against real fixture evidence.
			advertised := Capabilities().RelationSupportByLanguage["Pascal"]
			for _, kind := range advertised {
				if snap.Header.Completeness.Relations[kind] == 0 {
					t.Errorf("advertised Pascal relation %q absent from fixture", kind)
				}
			}
			for kind := range snap.Header.Completeness.Relations {
				if !slices.Contains(advertised, kind) {
					t.Errorf("missing Pascal capability %q", kind)
				}
			}
			names := map[string]string{}
			for _, f := range snap.Files {
				names[f.ID] = f.Path
			}
			for _, s := range snap.Symbols {
				names[s.ID] = s.QualifiedName
			}
			edges := map[string]bool{}
			for _, r := range snap.Relations {
				to, ok := names[r.ToID]
				if !ok {
					to = r.ToID
				}
				edges[names[r.FromID]+" "+r.Type+" "+to] = true
			}
			for _, want := range []string{
				"Main.pas IMPORTS Services.pp", "Main.pas IMPORTS Metrics.pas", "Main.pas IMPORTS external:import:Vcl.Forms",
				"Desk.dpr IMPORTS Main.pas", "TMain EXTENDS TBase", "TMain IMPLEMENTS IView",
				"TMain.Click CALLS TService.Run", "TMain.Click CALLS TMain.Show", "TMain.Click CALLS Refresh", "TMain.Show CALLS Refresh",
				"Mobile CALLS TService.Run", "Desk CALLS Refresh", "Refresh CALLS Value",
				"MainForm USES_TYPE TMain", "MainForm CALLS TMain.Click", "OtherForm USES_TYPE TMain", "OtherForm CALLS TMain.Show",
				"Extra.inc DEFINES Extra",
			} {
				if !edges[want] {
					t.Errorf("missing %q from %v", want, edges)
				}
			}
		})
	}
}

func TestPascalChangeParserRouting(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	p, err := newChangeParser(t.Context(), time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer p.abort()
	for _, tc := range []struct{ path, src, lang, kind string }{
		{"Types.PP", "unit Types; interface implementation end.", "Pascal", "unit"},
		{"server.pp", "class server { }", "Puppet", "document"},
		{"alias.pp", "type UserId = String;", "Puppet", "document"},
		{"extra.inc", "procedure Extra; begin end;", "Pascal", "procedure"},
		{"alias.inc", "type TCount = Integer; procedure Extra; begin end;", "Pascal", "procedure"},
		{"Main.dfm", "object Form: TMain\nend", "Pascal", "form"},
	} {
		entities, language, status, err := p.parse(t.Context(), tc.path, tc.src)
		if err != nil || status.ParseError || language != tc.lang || len(entities) != 1 || entities[0].Kind != tc.kind {
			t.Errorf("%s: got language %s entities %v, status %+v, err %v", tc.path, language, entities, status, err)
		}
	}
	entities, language, status, err := p.parse(t.Context(), "helper.INC", "function foo() { return 1; }")
	if err != nil || status.ParseError || language != "" || len(entities) > 0 {
		t.Errorf("unrelated include parsed as %q with entities %v, status %+v, err %v", language, entities, status, err)
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
}

func TestPascalSharedExtensions(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	dir := t.TempDir()
	for path, src := range map[string]string{
		"alias.pp":   "type UserId = String;",
		"helper.inc": "<?php function foo() { return 1; }",
		"config.INC": "#define DEBUG 1",
		"lib.inc":    "SECTION .text",
		"sql.inc":    "SELECT x FROM a;",
		"main.go":    "package main\nfunc main() {}",
	} {
		writeFile(t, dir, path, src)
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), dir, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		if len(snap.Header.PartialFailures) > 0 || len(snap.Files) != 2 || snap.Header.LanguageTiers["Pascal"] != "" ||
			snap.Header.LanguageTiers["Puppet"] != "inventory-only" || len(snap.Symbols) != 2 || snap.Symbols[0].Kind != "document" || snap.Symbols[0].Language != "Puppet" {
			t.Fatalf("%s: unexpected snapshot %+v", profile, snap)
		}
	}
}

func TestPascalSkippedIncludes(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	dir := t.TempDir()
	git(t, dir, "init", "-q")
	for path, prefix := range map[string]string{
		"asm.INC": "SECTION .data",
		"php.inc": "<?php function foo() {}",
		"c.inc":   "#define TABLE",
		"pas.Inc": "type TCount = Integer; procedure Extra;",
	} {
		writeFile(t, dir, path, prefix+"\n"+strings.Repeat("x", 8000))
	}
	git(t, dir, "add", "-A")
	git(t, dir, "-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-qm", "includes")
	for _, worktree := range []bool{false, true} {
		for limit, code := range map[int]string{64: "E_FILE_TOO_LARGE", 0: "E_MINIFIED"} {
			snap, err := BuildProviderSnapshotWithOptions(t.Context(), dir, "test", ProviderSnapshotOptions{
				Worktree: worktree, Profile: ProfileFull, MaxParseBytes: limit,
			})
			if err != nil {
				t.Fatal(err)
			}
			failures := snap.Header.PartialFailures
			if len(snap.Files) != 1 || snap.Files[0].Path != "pas.Inc" || snap.Files[0].Language != "Pascal" ||
				snap.Header.Completeness.Health.Languages["Pascal"].SourceFiles != 1 ||
				len(failures) != 1 || failures[0].Code != code || failures[0].FilePath != "pas.Inc" {
				t.Errorf("worktree=%v limit=%d: files=%v failures=%v health=%v", worktree, limit, snap.Files, failures, snap.Header.Completeness.Health)
			}
		}
	}
}

func TestPascalIncludeNeedsSourceEvidence(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	const path = "unknown.inc"
	if _, ok := languageForPath(path); ok {
		t.Fatal("a filename alone must not identify Pascal")
	}
	sc := sourceContext{
		read:     func(string) (string, bool) { return "", false },
		oversize: func(string) (oversizeFile, bool) { return oversizeFile{Bytes: 2048}, true },
	}
	got := readProviderFile(t.Context(), sc, profileSpec{}, 64, 0, path, true)
	if got.file != nil || len(got.failures) != 1 || got.failures[0].Code != "E_FILE_READ" {
		t.Fatalf("unavailable prefix: file=%v failures=%v", got.file, got.failures)
	}
}

func TestPascalIncludeDiffUsesCompanionClassification(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "php.inc", "<?php echo 1;")
	write(t, repo, "asm.INC", "SECTION .text")
	write(t, repo, "enter.inc", "#define VALUE 1")
	write(t, repo, "leave.inc", "procedure Leave; begin Stop; end;")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	base := rev(t, repo, "HEAD")

	write(t, repo, "php.inc", "<?php echo 2;")
	git(t, repo, "rm", "asm.INC")
	write(t, repo, "c.inc", "#include <stdio.h>")
	write(t, repo, "enter.inc", "function Enter: Integer; begin Result := 1; end;")
	write(t, repo, "leave.inc", "SECTION .data")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "update includes")
	result, err := AnalyzeGitRange(t.Context(), repo, base, rev(t, repo, "HEAD"), nil)
	if err != nil {
		t.Fatal(err)
	}
	var unsupported []string
	for _, w := range result.Warnings {
		if w.Code == "W_UNSUPPORTED_FILE" {
			unsupported = append(unsupported, w.FilePath)
		}
	}
	slices.Sort(unsupported)
	if !slices.Equal(unsupported, []string{"asm.INC", "c.inc", "enter.inc", "leave.inc", "php.inc"}) {
		t.Errorf("unsupported includes %v, warnings %+v", unsupported, result.Warnings)
	}
	if len(result.Files) != 2 {
		t.Fatalf("expected only Pascal additions and removals, got %+v", result.Files)
	}
	for _, f := range result.Files {
		status, change := "A", "added"
		if f.Path == "leave.inc" {
			status, change = "D", "removed"
		} else if f.Path != "enter.inc" {
			t.Fatalf("unexpected include %+v", f)
		}
		if f.Status != status || f.Language != "Pascal" || len(changeNamesByType(f, change)) != 1 {
			t.Errorf("incorrect Pascal change %+v", f)
		}
	}
}

func TestPascalFormDiffSkipsOnlyAbsentSides(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "README", "forms")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	base := rev(t, repo, "HEAD")
	write(t, repo, "Main.dfm", "object MainForm: TMain\nend")
	write(t, repo, "Other.lfm", "object OtherForm: TOther\nend")
	write(t, repo, "Empty.dfm", "")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "forms")
	head := rev(t, repo, "HEAD")
	for _, tc := range []struct{ from, to, status, change string }{
		{base, head, "A", "added"},
		{head, base, "D", "removed"},
	} {
		result, err := AnalyzeGitRange(t.Context(), repo, tc.from, tc.to, nil)
		if err != nil {
			t.Fatal(err)
		}
		if len(result.Warnings) != 1 || result.Warnings[0].Code != "E_PARSE_ERROR" || result.Warnings[0].FilePath != "Empty.dfm" {
			t.Errorf("%s: only the actual empty form should fail, got %+v", tc.status, result.Warnings)
		}
		if len(result.Files) != 2 {
			t.Fatalf("expected two valid forms, got %+v", result.Files)
		}
		for _, f := range result.Files {
			if f.Language != "Pascal" || f.Status != tc.status || len(f.Changes) != 1 ||
				f.Changes[0].Kind != "form" || f.Changes[0].Type != tc.change {
				t.Errorf("expected %s form, got %+v", tc.change, f)
			}
		}
	}
}
