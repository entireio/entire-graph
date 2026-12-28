package sem

import (
	"strings"
	"testing"
)

// The Go provider retains the original language behavior. Check the two
// contracts independently, including each Perl sub's compound ID.
func TestModuleCallsByEngine(t *testing.T) {
	repo := t.TempDir()
	for path, source := range map[string]string{
		"main.dart":        "import 'lib/tools.dart';\nvoid run() { ping(); }\n",
		"lib/tools.dart":   "void ping() {}\n",
		"main.ex":          "defmodule App do\n alias Org.Lib.Tools\n def run(), do: Tools.ping()\nend\n",
		"lib/tools.ex":     "defmodule Org.Lib.Tools do\n def ping(), do: :ok\n def guarded(x) when is_integer(x), do: x\nend\n",
		"main.pl":          "use Org::Tools;\nsub run { Org::Tools::ping() }\n",
		"lib/Org/Tools.pm": "package Org::Tools;\nsub ping { 1 }\n",
		"main.lua":         "local tools = require('lib.tools')\nfunction run() tools.ping() end\n",
		"lib/tools.lua":    "function M.ping() end\nreturn M\n",
		"main.sh":          "source ./lib/tools.sh\nrun() {\n ping\n}\n",
		"lib/tools.sh":     "ping() { true; }\n",
	} {
		writeFile(t, repo, path, source)
	}
	for _, engine := range []string{"go", "rust"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFast})
			if err != nil {
				t.Fatal(err)
			}
			names := map[string]SymbolRecord{}
			files := map[string]string{}
			for _, f := range snapshot.Files {
				files[f.ID] = f.Path
			}
			foundPerl, foundGuarded := false, false
			for _, s := range snapshot.Symbols {
				names[s.ID] = s
				if s.Language == "Elixir" && s.Name == "guarded" {
					foundGuarded = true
				}
				if s.Language == "Perl" && s.Name == "ping" {
					foundPerl = true
					want := "ping"
					if engine == "rust" {
						want = "Org::Tools.ping"
					}
					if s.QualifiedName != want || !strings.HasSuffix(s.ID, ":function:"+want) {
						t.Fatalf("Perl sub = %s (%s), want %s", s.QualifiedName, s.ID, want)
					}
				}
			}
			// Only the Rust extractor unwraps a when head before
			// matching the declaration and computing its arity.
			if foundGuarded != (engine == "rust") {
				t.Fatalf("guarded Elixir definition present = %t in %s", foundGuarded, engine)
			}
			if !foundPerl {
				t.Fatal("missing Perl sub ping")
			}
			calls := map[string]string{}
			imports := map[string]string{}
			for _, r := range snapshot.Relations {
				if r.Type == "IMPORTS" && r.Resolution == "import_resolved" {
					imports[files[r.FromID]] = files[r.ToID]
				}
				if r.Type == "CALLS" && r.Resolution == "import_resolved" && names[r.FromID].Name == "run" && names[r.ToID].Name == "ping" {
					calls[names[r.FromID].FilePath] = names[r.ToID].FilePath
				}
			}
			for from, to := range map[string]string{"main.dart": "lib/tools.dart", "main.ex": "lib/tools.ex", "main.lua": "lib/tools.lua", "main.pl": "lib/Org/Tools.pm", "main.sh": "lib/tools.sh"} {
				if engine == "go" {
					to = ""
				}
				if calls[from] != to || imports[from] != to {
					t.Errorf("%s: call %q, import %q, want %q", from, calls[from], imports[from], to)
				}
			}
		})
	}
}

func TestDartPackageManifestOutsideSelection(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, ".graphignore", "pubspec.yaml\n")
	writeFile(t, repo, "pubspec.yaml", "name: parent\n")
	writeFile(t, repo, "app/pubspec.yaml", "name: demo\n")
	writeFile(t, repo, "app/bin/main.dart", "import 'package:demo/tools.dart';\nvoid main() { ping(); }\n")
	writeFile(t, repo, "app/lib/tools.dart", "void ping() {}\n")
	writeFile(t, repo, "lib/tools.dart", "void ping() {}\n")
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	for _, profile := range []Profile{ProfileFast, ProfileFull} {
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		for _, f := range snap.Files {
			if strings.HasSuffix(f.Path, "pubspec.yaml") {
				t.Fatalf("manifest became endpoint: %q", f.Path)
			}
		}
		var imported, called bool
		for _, edge := range snap.Relations {
			if edge.Resolution != "import_resolved" || !strings.Contains(edge.FromID, "app/bin/main.dart") {
				continue
			}
			if edge.Type == "IMPORTS" && strings.HasSuffix(edge.ToID, ":file:app/lib/tools.dart") {
				imported = true
			}
			if edge.Type == "CALLS" && strings.HasSuffix(edge.ToID, ":app/lib/tools.dart:function:ping") {
				called = true
			}
		}
		if !imported || !called {
			t.Fatalf("%s: imported=%v called=%v: %+v", profile, imported, called, snap.Relations)
		}
	}
}

func TestDartManifestChangesInvalidateWorktreeReuse(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	for _, tracked := range []bool{true, false} {
		repo, cache := cacheTestRepo(t), t.TempDir()
		write(t, repo, "lib/main.dart", "import 'package:demo/tools.dart';\nvoid main() { ping(); }\n")
		write(t, repo, "lib/tools.dart", "void ping() {}\n")
		if tracked {
			write(t, repo, ".graphignore", "pubspec.yaml\n")
			write(t, repo, "pubspec.yaml", "name: other\n")
		} else {
			write(t, repo, ".gitignore", "pubspec.yaml\n")
		}
		ancestorTestCommit(t, repo, "Dart sources")
		opts := ProviderSnapshotOptions{Profile: ProfileFull}
		base, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache)
		if err != nil {
			t.Fatal(err)
		}
		opts.Worktree = true
		if compareWorktree(t.Context(), repo, opts) == nil {
			t.Fatalf("unchanged pubspec prevented reuse (tracked=%t)", tracked)
		}
		write(t, repo, "pubspec.yaml", "name: demo\n")
		got, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
		if err != nil || hit {
			t.Fatalf("changed pubspec (tracked=%t): hit=%t err=%v", tracked, hit, err)
		}
		hasCall := func(snapshot ProviderSnapshot) bool {
			for _, r := range snapshot.Relations {
				if r.Type == "CALLS" && strings.Contains(r.FromID, ":lib/main.dart:") && strings.Contains(r.ToID, ":lib/tools.dart:") && r.Resolution == "import_resolved" {
					return true
				}
			}
			return false
		}
		if hasCall(base) || !hasCall(got) {
			t.Fatalf("changed pubspec did not enable self import (tracked=%t)", tracked)
		}
	}
}

// A project file outside the selection still declares the autoloads of the
// scripts below it, so a change to it declines worktree reuse.
func TestGodotProjectChangesInvalidateWorktreeReuse(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	for _, tracked := range []bool{true, false} {
		repo, cache := cacheTestRepo(t), t.TempDir()
		write(t, repo, "game/main.gd", "extends Node\nfunc run():\n\tGameState.save()\n")
		write(t, repo, "game/state.gd", "extends Node\nfunc save():\n\tpass\n")
		if tracked {
			write(t, repo, ".graphignore", "project.godot\n")
			write(t, repo, "game/project.godot", "[autoload]\nGameState=\"res://state.gd\"\n")
		} else {
			write(t, repo, ".gitignore", "project.godot\n")
		}
		ancestorTestCommit(t, repo, "GDScript sources")
		opts := ProviderSnapshotOptions{Profile: ProfileFull}
		base, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache)
		if err != nil {
			t.Fatal(err)
		}
		opts.Worktree = true
		if compareWorktree(t.Context(), repo, opts) == nil {
			t.Fatalf("unchanged project file prevented reuse (tracked=%t)", tracked)
		}
		write(t, repo, "game/project.godot", "[autoload]\nGameState=\"*res://state.gd\"\n")
		got, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
		if err != nil || hit {
			t.Fatalf("changed project file (tracked=%t): hit=%t err=%v", tracked, hit, err)
		}
		hasCall := func(snapshot ProviderSnapshot) bool {
			for _, r := range snapshot.Relations {
				if r.Type == "CALLS" && strings.Contains(r.FromID, ":game/main.gd:") && strings.Contains(r.ToID, ":game/state.gd:") {
					return true
				}
			}
			return false
		}
		for _, f := range got.Files {
			if strings.HasSuffix(f.Path, "project.godot") {
				t.Fatalf("project file became endpoint: %q", f.Path)
			}
		}
		if hasCall(base) || !hasCall(got) {
			t.Fatalf("enabled autoload did not bind the call (tracked=%t)", tracked)
		}
	}
}

// MSBuild imports these build files even though they are not graph endpoints.
// Exercise the host's negative lookup and a warm C# declaration cache.
func TestCSharpStaticUsingChangesInvalidateWorktreeReuse(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	for _, name := range []string{"Directory.Build.props", "Directory.Build.targets"} {
		t.Run(name, func(t *testing.T) {
			for _, tracked := range []bool{false, true} {
				repo, cache := cacheTestRepo(t), t.TempDir()
				write(t, repo, "src/app/Caller.cs", "class Caller { void Go() { Fetch(); } }\n")
				write(t, repo, "src/Util.cs", "namespace N { static class Util { public static void Fetch() {} } }\n")
				marker := "src/" + name
				if tracked {
					write(t, repo, marker, "<Project/>\n")
				} else {
					write(t, repo, ".gitignore", name+"\n")
				}
				ancestorTestCommit(t, repo, "C# sources")
				opts := ProviderSnapshotOptions{Profile: ProfileFull}
				base, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache)
				if err != nil {
					t.Fatal(err)
				}
				opts.Worktree = true
				if compareWorktree(t.Context(), repo, opts) == nil {
					t.Fatalf("unchanged project prevented reuse (tracked=%t)", tracked)
				}
				write(t, repo, marker, `<Project><ItemGroup><Using Include="N.Util" Static="true"/></ItemGroup></Project>`)
				got, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
				if err != nil || hit {
					t.Fatalf("changed %s (tracked=%t): hit=%t err=%v", marker, tracked, hit, err)
				}
				hasCall := func(snapshot ProviderSnapshot) bool {
					for _, f := range snapshot.Files {
						if f.Path == marker {
							t.Fatalf("build file became an endpoint: %q", f.Path)
						}
					}
					for _, r := range snapshot.Relations {
						if r.Type == "CALLS" && strings.HasSuffix(r.FromID, ":Caller.Go") && strings.HasSuffix(r.ToID, ":Util.Fetch") && r.Resolution == "name_only" && r.Confidence == 0.68 {
							return true
						}
					}
					return false
				}
				if hasCall(base) || !hasCall(got) {
					t.Fatalf("static using did not preserve the name-only edge (tracked=%t)", tracked)
				}
			}
		})
	}
}
