package sem

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

// This is a deliberate difference between the Rust and Go engines.
// Exercise the same fixture under both, including file-only .dme imports.
func TestScriptLanguageEngines(t *testing.T) {
	for _, engine := range []string{"", "go", "rust"} {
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
					{"Ledger.on_changed", "LISTENS_ON", "Ledger.changed"},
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
						// A relation type the language emits is one its
						// capabilities declare, never reported as not computed.
						if tc.dir == "gdscript" {
							declared := relationSupportByLanguage()[lang]
							for _, r := range snap.Relations {
								if !slices.Contains(declared, r.Type) {
									t.Errorf("%s: %s emits %s, which its capabilities %v do not declare", profile, lang, r.Type, declared)
								}
							}
						}
						for _, edge := range tc.edges {
							// Fast keeps exact, package and import-bound calls. Parent
							// relations, signal listeners and name-only calls are
							// full-profile facts.
							fullOnly := edge[1] == "EXTENDS" || edge[1] == "LISTENS_ON" || (edge[1] == "CALLS" && edge[2] == "/datum/account.add")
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

func TestScriptCapabilitiesDoNotRequireCompanion(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing"))
	if _, err := rustEnginePath(); err == nil {
		t.Fatal("missing companion must fail binary resolution")
	}
	if spec, ok := languageForPath("suite.robot"); !ok || spec.language != "Robot Framework" {
		t.Fatal("missing companion changed Robot Framework routing")
	}
	caps := Capabilities()
	for _, lang := range []string{"Common Lisp", "Robot Framework", "GDScript", "DreamMaker"} {
		if !slices.Contains(caps.SemanticLanguages, lang) || slices.Contains(caps.InventoryOnlyLanguages, lang) {
			t.Errorf("missing companion changed the tier for %s", lang)
		}
	}
}

// Run the same full and truncated inputs as the Rust companion, including
// cases rejected by the host before it sends any bytes to the companion.
func TestSharedScriptClassificationMatchesCompanion(t *testing.T) {
	data, err := os.ReadFile("../../rust/graph-core/tests/data/shared-scripts.json")
	if err != nil {
		t.Fatal(err)
	}
	var cases []struct {
		Path, Language, Source string
		Partial, Accept        bool
	}
	if err := json.Unmarshal(data, &cases); err != nil {
		t.Fatal(err)
	}
	for _, tc := range cases {
		size := int64(len(tc.Source))
		if tc.Partial {
			size++
		}
		if got := scriptPrefixMatches(tc.Path, tc.Language, tc.Source, size); got != tc.Accept {
			t.Errorf("%s: accepted=%t, want %t", tc.Path, got, tc.Accept)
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
		{"long.resource", "<resources>" + strings.Repeat("x", 6000) + "</resources>\n", ""},
		{"long.cl", "__kernel void add() { /*" + strings.Repeat("x", 6000) + "*/ }\n", ""},
		{"c.CL", "; package source\r\n(defun read-count () 2)\r\n", "Common Lisp"},
		{"d.resource", "*** Keywords ***\r\nRead Count\r\n    No Operation\r\n", "Robot Framework"},
	} {
		writeFile(t, repo, tc.path, tc.src)
		if !Supported(tc.path) {
			t.Errorf("missing routing candidate %q", tc.path)
		}
		if _, known := languageForPath(tc.path); known {
			t.Errorf("unconditional classification for %q", tc.path)
		}
		if _, eligible := sourceFileLanguage(tc.path, ""); eligible {
			t.Errorf("unclassified path counted by health: %s", tc.path)
		}
		if spec, ok := languageForContent(tc.path, tc.src); ok != (tc.lang != "") || spec.language != tc.lang {
			t.Errorf("%s: host language %q, want %q", tc.path, spec.language, tc.lang)
		}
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

func TestScriptEngineSelectionIsScopedToOneScan(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	route := newLanguageRouter()
	if !route.supports("suite.robot") {
		t.Fatal("Rust did not route the Robot Framework script")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	if !route.supports("other.robot") || newLanguageRouter().supports("other.robot") {
		t.Fatal("the engine must be selected once per scan")
	}
}

func TestScriptOversizeSharedExtensions(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("requires Rust companion")
	}
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	for path, prefix := range map[string]string{
		"a.cl":       "__kernel void add() {}\n",
		"b.resource": "<resources/>\n",
		"c.CL":       "\ufeff; a comment\r\n(defun f () nil)\r\n",
		"d.resource": "| *** Keywords *** |\r\n",
		"e.cl":       strings.Repeat(";;; license\n", 1024) + "(defun f () nil)\n",
		"f.resource": strings.Repeat("# license\n", 1024) + "*** Keywords ***\n",
	} {
		writeFile(t, repo, path, prefix+strings.Repeat(" ", 2048))
	}
	git(t, repo, "add", "-A")
	git(t, repo, "-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-qm", "scripts")
	for _, worktree := range []bool{true, false} {
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: worktree, Profile: ProfileFull, MaxParseBytes: 64})
		if err != nil {
			t.Fatal(err)
		}
		if len(snap.Files) != 4 || snap.Files[0].Path != "c.CL" || snap.Files[1].Path != "d.resource" || snap.Files[2].Path != "e.cl" || snap.Files[3].Path != "f.resource" || len(snap.Header.PartialFailures) != 4 {
			t.Fatalf("worktree=%v files=%v failures=%v", worktree, snap.Files, snap.Header.PartialFailures)
		}
		for _, failure := range snap.Header.PartialFailures {
			if failure.Code != "E_FILE_TOO_LARGE" {
				t.Errorf("worktree=%v unexpected failure %v", worktree, failure)
			}
		}
	}
}

func TestScriptOversizePrefixReadError(t *testing.T) {
	sc := sourceContext{
		read:     func(string) (string, bool) { return "", false },
		oversize: func(string) (oversizeFile, bool) { return oversizeFile{Bytes: 2048}, true },
	}
	for _, reader := range []prefixReader{nil, func(string, int) (string, bool) { return "(defun foo", false }, func(string, int) (string, bool) { return "", true }} {
		sc.readPrefix = reader
		got := readProviderFile(t.Context(), sc, profileSpec{}, 64, 0, "unknown.cl", true)
		if got.file != nil || len(got.failures) != 1 || got.failures[0].Code != "E_FILE_READ" || got.failures[0].FilePath != "unknown.cl" {
			t.Errorf("file=%v failures=%v", got.file, got.failures)
		}
	}
}

func TestScriptOversizeAvailableContent(t *testing.T) {
	// When all bytes are available, use them even beyond the sniff limit.
	for _, tc := range []struct {
		path, source string
		keep         bool
	}{
		{"test.cl", strings.Repeat(";;; license\n", 256) + "(defun f () nil)", true},
		{"kernel.cl", strings.Repeat("; comment\n", 256) + "__kernel void f() {}", false},
		{"test.resource", strings.Repeat("# license\n", 256) + "*** Keywords ***\n", true},
		{"other.resource", strings.Repeat("# license\n", 256) + "<resources/>", false},
	} {
		sc := sourceContext{read: func(string) (string, bool) { return tc.source, true }}
		got := readProviderFile(t.Context(), sc, profileSpec{}, 64, 0, tc.path, true)
		if tc.keep {
			if got.file == nil || len(got.failures) != 1 || got.failures[0].Code != "E_FILE_TOO_LARGE" {
				t.Errorf("%s: file=%v failures=%v", tc.path, got.file, got.failures)
			}
		} else if got.file != nil || len(got.failures) > 0 {
			t.Errorf("%s: unexpectedly classified file=%v failures=%v", tc.path, got.file, got.failures)
		}
	}
}
