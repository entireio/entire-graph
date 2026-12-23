package sem

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

// The Go engine does not route PowerShell. Pin both sides of this intentional
// divergence separately from the byte-for-byte parity fixtures.
func TestPowerShellEngineProfiles(t *testing.T) {
	root := filepath.Join("testdata", "langmatrix", "powershell")
	for _, engine := range overlayEngines() {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
				snap, err := BuildProviderSnapshotWithOptions(t.Context(), root, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
				if err != nil {
					t.Fatal(err)
				}
				if engine == "go" {
					if len(snap.Files) != 0 || len(snap.Symbols) != 0 || len(snap.Relations) != 0 {
						t.Fatalf("%s: Go included PowerShell records", profile)
					}
					continue
				}
				health := snap.Header.Completeness.Health
				if snap.Header.LanguageTiers["PowerShell"] != "semantic" || health.Status != "ok" || health.SourceFiles != 4 || len(snap.Header.PartialFailures) != 0 {
					t.Fatalf("%s: health=%+v failures=%v tiers=%v", profile, health, snap.Header.PartialFailures, snap.Header.LanguageTiers)
				}
				names := map[string]string{}
				for _, f := range snap.Files {
					names[f.ID] = f.Path
				}
				for _, s := range snap.Symbols {
					names[s.ID] = s.QualifiedName
				}
				var got, want []string
				for _, r := range snap.Relations {
					if r.Type == "IMPORTS" || r.Type == "CALLS" {
						got = append(got, r.Type+" "+names[r.FromID]+" "+names[r.ToID]+" "+r.Resolution)
					}
				}
				if profile != ProfileSyntaxOnly {
					want = []string{
						"CALLS Invoke-Deploy Select-Ready exact",
						"CALLS Invoke-Deploy Send-Job import_resolved",
						"CALLS Runner.Run Invoke-Deploy exact",
						"CALLS Select-Ready Get-State import_resolved",
						"CALLS deploy.ps1 Invoke-Deploy exact",
						"IMPORTS deploy.ps1 Jobs.psm1 import_resolved",
						"IMPORTS deploy.ps1 lib.ps1 import_resolved",
						"IMPORTS deploy.ps1 settings.psd1 import_resolved",
					}
				}
				slices.Sort(got)
				if !slices.Equal(got, want) {
					t.Fatalf("%s: got %v, want %v", profile, got, want)
				}
			}
		})
	}
}

func TestPowerShellCachedCaller(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to exercise the Rust preview")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo, cache := cacheTestRepo(t), t.TempDir()
	write(t, repo, "lib.ps1", "function Get-State { return 1 }\n")
	write(t, repo, "run.ps1", ". ./lib.ps1\nfunction Run { Get-State }\n")
	ancestorTestCommit(t, repo, "powershell")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "lib.ps1", "function Get-State { return 2 }\n")
	overlayCompare(t, repo, cache, opts, 1)
}
