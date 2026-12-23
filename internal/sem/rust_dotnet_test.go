package sem

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestRustLanguageRouterDotNetPerScan(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	binary := filepath.Join(t.TempDir(), "standalone-graph")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", binary)
	first := newLanguageRouter()
	if first.supports("example.xaml") {
		t.Fatal("missing companion enabled Rust routing")
	}
	if err := os.WriteFile(binary, []byte("test"), 0o755); err != nil {
		t.Fatal(err)
	}
	if first.supports("example.sln") || !newLanguageRouter().supports("example.sln") {
		t.Fatal("install should take effect on the next scan")
	}
	second := newLanguageRouter()
	if !second.supports("example.xaml") {
		t.Fatal("installed companion was ignored")
	}
	if err := os.Remove(binary); err != nil {
		t.Fatal(err)
	}
	if !second.supports("example.sln") || newLanguageRouter().supports("example.sln") || Supported("example.sln") {
		t.Fatal("removal should affect new scans and standalone lookups")
	}
}

func TestDotNetCapabilitiesRequireCompanion(t *testing.T) {
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		engine, path string
		semantic     bool
	}{
		{"", binary, true},
		{"go", binary, false},
		{"rust", filepath.Join(t.TempDir(), "missing"), false},
		{"rust", binary, true},
	} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", tc.engine)
		t.Setenv("ENTIRE_GRAPH_RUST_BINARY", tc.path)
		report := Capabilities()
		for ext, language := range map[string]string{
			".vb": "Visual Basic .NET", ".xaml": "XAML", ".csproj": "MSBuild Project",
			".vbproj": "MSBuild Project", ".fsproj": "MSBuild Project",
			".sln": "MSBuild Project", ".slnx": "MSBuild Project",
		} {
			spec, found := languageForPath("App" + ext)
			inventory := !tc.semantic && (ext == ".vb" || ext == ".csproj")
			if found != (tc.semantic || inventory) || found && spec.language != language ||
				found != slices.Contains(report.SupportedFileExtensions, ext) ||
				slices.Contains(report.SemanticLanguages, language) != tc.semantic ||
				slices.Contains(report.InventoryOnlyLanguages, language) != (!tc.semantic && language != "XAML") {
				t.Errorf("%s %s semantic=%t routed %+v, found=%t", tc.engine, ext, tc.semantic, spec, found)
			}
		}
	}
}

// Check the legacy Go inventory alongside the Rust engine's semantic records.
func TestDotNetEngineContracts(t *testing.T) {
	repo := t.TempDir()
	for _, dir := range []string{"vbnet", "xaml", "msbuild"} {
		root := filepath.Join("testdata", "langmatrix", dir)
		entries, err := os.ReadDir(root)
		if err != nil {
			t.Fatal(err)
		}
		for _, entry := range entries {
			content, err := os.ReadFile(filepath.Join(root, entry.Name()))
			if err != nil {
				t.Fatal(err)
			}
			writeFile(t, repo, entry.Name(), string(content))
		}
	}
	for _, engine := range []string{"", "rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
				snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
				if err != nil {
					t.Fatal(err)
				}
				if h := snapshot.Header.Completeness.Health; h.Status != "ok" || len(snapshot.Header.PartialFailures) != 0 {
					t.Fatalf("%s health %+v, failures %+v", profile, h, snapshot.Header.PartialFailures)
				}
				names := map[string]string{}
				for _, f := range snapshot.Files {
					names[f.ID] = f.Path
				}
				for _, s := range snapshot.Symbols {
					names[s.ID] = s.Kind + ":" + s.QualifiedName
				}
				if engine == "go" {
					if len(snapshot.Files) != 5 || len(snapshot.Symbols) != 8 ||
						snapshot.Header.LanguageTiers["Visual Basic .NET"] != "inventory-only" ||
						snapshot.Header.LanguageTiers["MSBuild Project"] != "inventory-only" {
						t.Fatalf("%s Go inventory changed: %v", profile, names)
					}
					continue
				}
				if len(snapshot.Files) != 10 {
					t.Fatalf("%s got %d files", profile, len(snapshot.Files))
				}
				for _, language := range []string{"Visual Basic .NET", "XAML", "MSBuild Project"} {
					if snapshot.Header.LanguageTiers[language] != "semantic" {
						t.Fatalf("%s tiers %v", profile, snapshot.Header.LanguageTiers)
					}
				}
				for _, name := range []string{"struct:Tasks.Item", "enum:Tasks.State", "property:Tasks.Worker.Count", "method:Tasks.IWorker.Process", "method:Runner.Run", "module:Runner"} {
					found := false
					for _, got := range names {
						if got == name {
							found = true
							break
						}
					}
					if !found {
						t.Errorf("%s missing %s", profile, name)
					}
				}
				if profile == ProfileSyntaxOnly {
					for _, edge := range snapshot.Relations {
						if edge.Type != "DEFINES" && edge.Type != "CONTAINS" {
							t.Errorf("unexpected syntax-only edge %+v", edge)
						}
					}
					continue
				}
				want := map[string]bool{
					"Runner.vb IMPORTS Worker.vb":                           true,
					"Runner.vb IMPORTS Logger.cs":                           true,
					"method:Runner.Run CALLS method:Logger.Write":           true,
					"method:Runner.Run CALLS method:Tasks.Worker.Process":   true,
					"method:Runner.Run CONSTRUCTS class:Tasks.Worker":       true,
					"class:Tasks.Worker EXTENDS class:Tasks.Base":           true,
					"class:Tasks.Worker IMPLEMENTS interface:Tasks.IWorker": true,
					"document:View USES_TYPE class:View":                    true,
					"document:View USES_TYPE class:ActionButton":            true,
					"document:View CALLS method:View.OnClick":               true,
					"project:App IMPORTS project:Library":                   true,
					"project:Library IMPORTS project:Helpers":               true,
					"solution:App IMPORTS project:App":                      true,
					"solution:Modern IMPORTS project:Library":               true,
					"solution:Modern IMPORTS project:Helpers":               true,
				}
				// The shared full-profile signature pass contributes these VB
				// edges in addition to the .NET-specific resolver.
				if profile == ProfileFull {
					for _, relation := range []string{"USES_TYPE", "PARAM_TYPE"} {
						if !slices.Contains(Capabilities().RelationSupportByLanguage["Visual Basic .NET"], relation) {
							t.Errorf("VB.NET does not advertise %s", relation)
						}
						want["method:Tasks.Worker.Update "+relation+" struct:Tasks.Item"] = true
					}
				}
				// Fast intentionally omits type families and evidence.
				if profile == ProfileFast {
					delete(want, "class:Tasks.Worker EXTENDS class:Tasks.Base")
					delete(want, "class:Tasks.Worker IMPLEMENTS interface:Tasks.IWorker")
					delete(want, "document:View USES_TYPE class:View")
					delete(want, "document:View USES_TYPE class:ActionButton")
				}
				for _, edge := range snapshot.Relations {
					if edge.Type == "CONTAINS" && strings.HasPrefix(names[edge.FromID], "solution:") {
						t.Errorf("solution membership cannot be a lexical parent: %+v", edge)
					}
					if profile == ProfileFast && (len(edge.Evidence) != 0 || slices.Contains([]string{"EXTENDS", "IMPLEMENTS", "USES_TYPE", "PARAM_TYPE"}, edge.Type)) {
						t.Errorf("unexpected fast edge %+v", edge)
					}
					key := names[edge.FromID] + " " + edge.Type + " " + names[edge.ToID]
					if profile == ProfileFull && want[key] && (len(edge.Evidence) == 0 || edge.Evidence[0].StartLine == 0) {
						t.Errorf("%s missing source location for %s", profile, key)
					}
					delete(want, key)
				}
				if len(want) > 0 {
					t.Errorf("%s missing edges %v", profile, want)
				}
			}
		})
	}
}
