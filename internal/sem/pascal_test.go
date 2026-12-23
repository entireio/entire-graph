package sem

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"
)

// The Go provider still sees Pascal and Puppet inventory placeholders. Test
// each engine against its own expected output instead of relaxing parity.
func TestPascalEngineSnapshots(t *testing.T) {
	dir := filepath.Join("testdata", "langmatrix", "pascal")
	for _, engine := range []string{"go", "rust"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			if engine == "rust" && os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" && !RustEngineEnabled() {
				t.Skip("set ENTIRE_GRAPH_RUST_BINARY to the built companion")
			}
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
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" && !RustEngineEnabled() {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to the built companion")
	}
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
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" && !RustEngineEnabled() {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to the built companion")
	}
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
