package sem

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

// These formats deliberately differ across engines. Exercise the same inputs
// in all three profiles and check the evidence callers see in each snapshot.
func TestCOBOLFortranEngines(t *testing.T) {
	repo := t.TempDir()
	for _, dir := range []string{"cobol", "fortran"} {
		files, err := filepath.Glob(filepath.Join("testdata", "langmatrix", dir, "*"))
		if err != nil || len(files) != 3 {
			t.Fatalf("missing %s fixture: %v %v", dir, files, err)
		}
		for _, name := range files {
			data, err := os.ReadFile(name)
			if err != nil {
				t.Fatal(err)
			}
			writeFile(t, repo, filepath.Base(name), string(data))
		}
	}
	for _, engine := range []string{"", "rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
				snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
				if err != nil {
					t.Fatal(err)
				}
				head := snap.Header
				if head.InventoryOnlyLanguage("COBOL") != (engine == "go") {
					t.Fatalf("%s: incorrect COBOL inventory status for engine %q", profile, engine)
				}
				if engine == "go" {
					if len(snap.Files) != 1 || len(snap.Symbols) != 1 || snap.Symbols[0].Kind != "document" || snap.Symbols[0].Name != "check" ||
						head.LanguageTiers["COBOL"] != "inventory-only" || len(head.PartialFailures) != 1 || head.PartialFailures[0].Code != "E_UNSUPPORTED_LANGUAGE" ||
						head.PartialFailures[0].FilePath != "ledger.F90" {
						t.Fatalf("%s: unexpected Go inventory %v %v failures %v", profile, snap.Files, snap.Symbols, head.PartialFailures)
					}
					continue
				}
				if len(snap.Files) != 6 || head.LanguageTiers["COBOL"] != "semantic" || head.LanguageTiers["Fortran"] != "semantic" ||
					head.Completeness.Health.Status != "ok" || len(head.PartialFailures) > 0 {
					t.Fatalf("%s: tiers %v health %+v failures %v", profile, head.LanguageTiers, head.Completeness.Health, head.PartialFailures)
				}
				names := map[string]string{}
				for _, f := range snap.Files {
					names[f.ID] = f.Path
				}
				for _, s := range snap.Symbols {
					names[s.ID] = s.QualifiedName
				}
				var got []string
				for _, r := range snap.Relations {
					if r.Type == "CALLS" || r.Type == "IMPORTS" {
						got = append(got, names[r.FromID]+" "+r.Type+" "+names[r.ToID])
					}
				}
				want := []string{
					"ledger.cbl IMPORTS ENTRY.cpy", "LEDGER CALLS LEDGER.MAIN",
					"LEDGER.MAIN CALLS LEDGER.MAIN.POST-ENTRY", "LEDGER.MAIN.POST-ENTRY CALLS CHECKER",
					"main.f08 IMPORTS ledger", "main CALLS ledger.post", "main CALLS ledger.amount",
					"main CALLS audit", "ledger.post CALLS ledger.amount",
				}
				if profile == ProfileSyntaxOnly {
					want = nil
				}
				slices.Sort(got)
				slices.Sort(want)
				if !slices.Equal(got, want) {
					t.Errorf("%s: got %v want %v", profile, got, want)
				}
			}
		})
	}
}

func TestCOBOLFortranBodyOverlay(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY for overlay comparisons")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo, cache := cacheTestRepo(t), t.TempDir()
	write(t, repo, "unrelated.go", "package app\nfunc Label() string { return \"old\" }\n")
	write(t, repo, "check.cob", "PROGRAM-ID. CHECKER.\nPROCEDURE DIVISION.\nGOBACK.\n")
	write(t, repo, "app.cbl", "PROGRAM-ID. STARTER.\nPROCEDURE DIVISION.\nCALL 'CHECKER'.\n")
	write(t, repo, "module.f90", "module arithmetic\ncontains\nsubroutine add()\nend\ninteger function handle_tool()\nhandle_tool = 1\nend\nend module\n")
	write(t, repo, "app.f95", "program calc\nuse arithmetic\ncall add()\nend\n")
	ancestorTestCommit(t, repo, "mixed source")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "unrelated.go", "package app\nfunc Label() string { return \"new\" }\n")
	overlayCompare(t, repo, cache, opts, 1)
}
