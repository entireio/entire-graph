package sem

import (
	"os"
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
			if engine == "rust" && os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" && os.Getenv("ENTIRE_GRAPH_ENGINE") != "rust" {
				t.Skip("set ENTIRE_GRAPH_RUST_BINARY to exercise the companion")
			}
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
