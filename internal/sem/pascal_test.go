package sem

import (
	"os"
	"path/filepath"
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
		{"Main.dfm", "object Form: TMain\nend", "Pascal", "form"},
	} {
		entities, language, status, err := p.parse(t.Context(), tc.path, tc.src)
		if err != nil || status.ParseError || language != tc.lang || len(entities) != 1 || entities[0].Kind != tc.kind {
			t.Errorf("%s: got language %s entities %v, status %+v, err %v", tc.path, language, entities, status, err)
		}
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
}
