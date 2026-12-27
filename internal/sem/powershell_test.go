package sem

import (
	"path/filepath"
	"slices"
	"testing"
)

// The Go engine does not route PowerShell. Pin both sides of this intentional
// divergence separately.
func TestPowerShellEngineProfiles(t *testing.T) {
	root := filepath.Join("testdata", "langmatrix", "powershell")
	for _, engine := range []string{"", "go", "rust"} {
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
						"IMPORTS deploy.ps1 Jobs.psd1 import_resolved",
						"IMPORTS deploy.ps1 lib.ps1 import_resolved",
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

func TestPowerShellModuleImports(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, filepath.Join("testdata", "fixtures", "powershell-imports"), repo)
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
		})
	}
}

func TestPowerShellCachedCaller(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	repo, cache := cacheTestRepo(t), t.TempDir()
	write(t, repo, "lib.ps1", "function Get-State { return 1 }\n")
	write(t, repo, "run.ps1", ". ./lib.ps1\nfunction Run { Get-State }\n")
	write(t, repo, "broken.ps1", "function Bad {\n")
	ancestorTestCommit(t, repo, "powershell")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "lib.ps1", "function Get-State { return 2 }\n")
	snap, _ := overlayCompare(t, repo, cache, opts, 1)
	if failures := snap.Header.PartialFailures; len(failures) != 1 || failures[0].FilePath != "broken.ps1" || failures[0].Code != "E_PARSE_ERROR" {
		t.Fatalf("expected a single cached diagnostic, got %v", failures)
	}
}

func TestPowerShellChangedScript(t *testing.T) {
	repo := cacheTestRepo(t)
	write(t, repo, "deploy.ps1", "function Send-Job { return 1 }\n")
	ancestorTestCommit(t, repo, "before")
	base := rev(t, repo, "HEAD")
	write(t, repo, "deploy.ps1", "function Send-Job { return 2 }\n")
	ancestorTestCommit(t, repo, "after")
	head := rev(t, repo, "HEAD")
	for _, engine := range []string{"", "go", "rust"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			result, err := AnalyzeGitRange(t.Context(), repo, base, head, nil)
			if err != nil {
				t.Fatal(err)
			}
			unsupported := slices.ContainsFunc(result.Warnings, func(w ProviderWarning) bool {
				return w.Code == "W_UNSUPPORTED_FILE" && w.FilePath == "deploy.ps1"
			})
			if engine == "go" {
				if !unsupported || len(result.Files) != 0 {
					t.Fatalf("Go must report unsupported script: %+v", result)
				}
				return
			}
			if unsupported || len(result.Files) != 1 || result.Files[0].Language != "PowerShell" ||
				!slices.ContainsFunc(result.Files[0].Changes, func(c EntityChange) bool {
					return c.Type == "body_changed" && c.Kind == "function" && c.Name == "Send-Job"
				}) {
				t.Fatalf("Rust must report the changed function: %+v", result)
			}
		})
	}
}
