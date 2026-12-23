package sem

import (
	"os"
	"path/filepath"
	"testing"
	"time"
)

// This is a deliberate difference between the preview and the Go engine.
// Exercise the same fixture under both, including file-only .dme imports.
func TestScriptLanguageEngines(t *testing.T) {
	for _, engine := range overlayEngines() {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			for _, tc := range []struct {
				dir, inventory string
				edges          [][3]string
			}{
				{"common-lisp", "Common Lisp", [][3]string{
					{"ledger.asd", "IMPORTS", "ledger.lisp"},
					{"ledger.total", "CALLS", "ledger.add"},
					{"double", "CALLS", "ledger.add"},
					{"report", "CALLS", "double"},
				}},
				{"dreammaker", "DM", [][3]string{
					{"game.dme", "IMPORTS", "base.dm"},
					{"game.dme", "IMPORTS", "ledger.dm"},
					{"/datum/ledger", "EXTENDS", "/datum/account"},
					{"/datum/ledger.show", "CALLS", "/datum/ledger.double"},
					{"/datum/ledger.double", "CALLS", "/datum/account.add"},
				}},
				{"robot", "", [][3]string{
					{"ledger.robot", "IMPORTS", "math.resource"},
					{"ledger.robot", "IMPORTS", "external:import:Collections"},
					{"Ledger Balance", "CALLS", "Double Value"},
				}},
				{"gdscript", "GDScript", [][3]string{
					{"ledger.gd", "IMPORTS", "balance.gd"},
					{"ledger.gd", "IMPORTS", "math.gd"},
					{"Ledger", "EXTENDS", "Account"},
					{"Ledger.double", "CALLS", "MathUtils.add"},
				}},
			} {
				t.Run(tc.dir, func(t *testing.T) {
					repo := t.TempDir()
					dir := filepath.Join("testdata", "langmatrix", tc.dir)
					files, err := os.ReadDir(dir)
					if err != nil {
						t.Fatal(err)
					}
					for _, f := range files {
						body, err := os.ReadFile(filepath.Join(dir, f.Name()))
						if err != nil {
							t.Fatal(err)
						}
						writeFile(t, repo, f.Name(), string(body))
					}
					for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
						snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
						if err != nil {
							t.Fatal(err)
						}
						if engine == "go" {
							if tc.inventory == "" {
								if len(snap.Files) != 0 {
									t.Fatalf("unexpected Robot inventory: %v", snap.Files)
								}
							} else if snap.Header.LanguageTiers[tc.inventory] != "inventory-only" || len(snap.Symbols) == 0 {
								t.Fatalf("lost inventory for %s", tc.inventory)
							}
							for _, s := range snap.Symbols {
								if s.Kind != "document" {
									t.Errorf("unexpected Go symbol %v", s)
								}
							}
							continue
						}
						lang := languageMatrixLanguages[tc.dir]
						if snap.Header.LanguageTiers[lang] != "semantic" || snap.Header.Completeness.Health.Status != "ok" || len(snap.Files) != len(files) || len(snap.Header.PartialFailures) != 0 {
							t.Fatalf("%s: %v, %v, %v", profile, snap.Header.LanguageTiers, snap.Header.Completeness.Health, snap.Header.PartialFailures)
						}
						names := map[string]string{"external:import:Collections": "external:import:Collections"}
						for _, f := range snap.Files {
							names[f.ID] = f.Path
						}
						for _, s := range snap.Symbols {
							names[s.ID] = s.QualifiedName
						}
						got := map[[3]string]bool{}
						for _, r := range snap.Relations {
							got[[3]string{names[r.FromID], r.Type, names[r.ToID]}] = true
						}
						for _, edge := range tc.edges {
							// Fast keeps exact, package and import-bound calls. Parent
							// relations and name-only calls are full-profile facts.
							fullOnly := edge[1] == "EXTENDS" || (edge[1] == "CALLS" && edge[2] == "/datum/account.add")
							want := profile == ProfileFull || (profile == ProfileFast && !fullOnly)
							if got[edge] != want {
								t.Errorf("%s: wrong presence of %v in %v", profile, edge, got)
							}
						}
					}
				})
			}
		})
	}
}

func TestScriptLanguagesRequireValidCompanion(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing"))
	if _, err := SelectedCapabilities(); err == nil {
		t.Fatal("missing companion must fail explicit capabilities check")
	}
	if _, ok := languageForPath("suite.robot"); ok {
		t.Fatal("missing companion claimed Robot Framework")
	}
	for _, lang := range Capabilities().SemanticLanguages {
		switch lang {
		case "Common Lisp", "Robot Framework", "GDScript", "DreamMaker":
			t.Errorf("missing companion claimed %s", lang)
		}
	}
}

// Shared extensions are routing candidates, not unconditional claims. Verify
// both transports and keep a valid script after a declined file in the stream.
func TestScriptSharedExtensions(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("requires Rust companion")
	}
	repo := t.TempDir()
	parser, err := newChangeParser(t.Context(), time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer parser.abort()
	for _, tc := range []struct{ path, src, lang string }{
		{"a.cl", "__kernel void add(int n) { for (int i = 0; i < n; i++) { char c = ';'; } }\n", ""},
		{"b.resource", "<resources><item>Title</item></resources>\n", ""},
		{"c.CL", "; package source\r\n(defun read-count () 2)\r\n", "Common Lisp"},
		{"d.resource", "*** Keywords ***\r\nRead Count\r\n    No Operation\r\n", "Robot Framework"},
	} {
		writeFile(t, repo, tc.path, tc.src)
		entities, lang, status, err := parser.parse(t.Context(), tc.path, tc.src)
		if err != nil || status.ParseError || lang != tc.lang || (len(entities) == 0) != (lang == "") {
			t.Errorf("%s: language=%q entities=%v status=%v err=%v", tc.path, lang, entities, status, err)
		}
	}
	if err := parser.finish(); err != nil {
		t.Fatal(err)
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		if len(snap.Files) != 2 || snap.Files[0].Path != "c.CL" || snap.Files[1].Path != "d.resource" || len(snap.Symbols) != 2 || len(snap.Header.PartialFailures) != 0 || snap.Header.Completeness.Health.Status != "ok" {
			t.Fatalf("%s: files=%v symbols=%v failures=%v", profile, snap.Files, snap.Symbols, snap.Header.PartialFailures)
		}
	}
}

func TestScriptNativePaths(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("requires Rust companion")
	}
	repo := t.TempDir()
	writeFile(t, repo, "game.dme", "#include \"code\\helper.dm\"\r\n")
	writeFile(t, repo, "code/helper.dm", "/proc/helper()\r\n    return 1\r\n")
	writeFile(t, repo, "code/view.gd", "extends \"res://base.gd\"\r\nfunc run():\r\n    return helper()\r\n")
	writeFile(t, repo, "base.gd", "func helper():\r\n    return 1\r\n")
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	paths := map[string]string{}
	for _, f := range snap.Files {
		paths[f.ID] = f.Path
	}
	imports := map[string]string{}
	for _, r := range snap.Relations {
		if r.Type == "IMPORTS" {
			imports[paths[r.FromID]] = paths[r.ToID]
		}
	}
	if imports["game.dme"] != "code/helper.dm" || imports["code/view.gd"] != "base.gd" || snap.Header.Completeness.Health.Status != "ok" {
		t.Fatalf("imports %v health %v", imports, snap.Header.Completeness.Health)
	}
}
