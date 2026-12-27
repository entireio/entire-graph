package sem

import (
	"slices"
	"testing"
)

// The listed names map to their language on the Rust engine. The frozen Go
// engine keeps its routing, so each path stays unrecognized there.
func TestListedNamesRouteToTheirLanguageOnTheRustEngine(t *testing.T) {
	rust := func() bool { return true }
	legacy := func() bool { return false }
	for path, want := range map[string]string{
		"Jenkinsfile":            "Groovy",
		"ci/deploy.Jenkinsfile":  "Groovy",
		"scripts/Code.gs":        "JavaScript",
		"rtl/counter.vhd":        "VHDL",
		"src/Main.lhs":           "Literate Haskell",
		"db/billing.pks":         "PLSQL",
		"db/billing.pkb":         "PLSQL",
		"recipes/demo_1.0.bb":    "BitBake",
		"docs/report.qmd":        "Markdown",
		"views/page.phtml":       "PHP",
		"meta-app/conf/local.bb": "BitBake",
	} {
		spec, ok := languageForPathWithEngine(path, rust)
		if !ok || spec.language != want {
			t.Errorf("%s: rust language=%q ok=%t, want %q", path, spec.language, ok, want)
		}
		if spec, ok := languageForPathWithEngine(path, legacy); ok {
			t.Errorf("%s: the Go engine now routes it to %q", path, spec.language)
		}
	}
	// Controls: names main already read keep their language on both engines.
	for path, want := range map[string]string{
		"a.js": "JavaScript", "a.hs": "Haskell", "a.php": "PHP", "a.sql": "SQL",
		"a.vhdl": "VHDL", "a.md": "Markdown", "build.groovy": "Groovy", "Dockerfile": "Dockerfile",
	} {
		for _, engine := range []func() bool{rust, legacy} {
			if spec, ok := languageForPathWithEngine(path, engine); !ok || spec.language != want {
				t.Errorf("%s: language=%q ok=%t, want %q", path, spec.language, ok, want)
			}
		}
	}
	for _, path := range []string{"Jenkinsfile.bak", "notes.jenkins", "a.lhs.orig", "a.bbappend.txt"} {
		if spec, ok := languageForPathWithEngine(path, rust); ok {
			t.Errorf("%s: routed to %q", path, spec.language)
		}
	}
}

// Rake files are Ruby on the Rust engine (trail #3480); the frozen Go engine
// keeps a Rakefile as inventory-only Rake and does not list *.rake.
func TestRakeFilesRouteToRubyOnTheRustEngine(t *testing.T) {
	rust := func() bool { return true }
	legacy := func() bool { return false }
	for _, path := range []string{"Rakefile", "lib/tasks/ops.rake"} {
		if spec, ok := languageForPathWithEngine(path, rust); !ok || spec.language != "Ruby" || spec.inventoryOnly {
			t.Errorf("%s: rust language=%q ok=%t", path, spec.language, ok)
		}
	}
	if spec, ok := languageForPathWithEngine("Rakefile", legacy); !ok || spec.language != "Rake" {
		t.Errorf("Rakefile: legacy language=%q ok=%t", spec.language, ok)
	}
	if spec, ok := languageForPathWithEngine("lib/tasks/ops.rake", legacy); ok {
		t.Errorf("ops.rake: the Go engine now routes it to %q", spec.language)
	}
	// Control: a name that merely contains "rake" is not routed.
	if spec, ok := languageForPathWithEngine("rakefile.txt.bak", rust); ok && spec.language == "Ruby" {
		t.Errorf("rakefile.txt.bak routed to Ruby")
	}
}

func TestRscriptShebangRoutesToROnlyOnTheRustEngine(t *testing.T) {
	for content, want := range map[string]string{
		"#!/usr/bin/env Rscript\nprint(1)\n":         "R",
		"#!/usr/local/bin/Rscript --vanilla\nx <- 1": "R",
		"#!/usr/bin/env python3\nprint(1)\n":         "Python",
		"#!/bin/sh\necho hi\n":                       "Bash",
	} {
		spec, ok := languageForShebangWithEngine(content, true)
		if !ok || spec.language != want {
			t.Errorf("%q: language=%q ok=%t, want %q", content, spec.language, ok, want)
		}
	}
	// The frozen Go engine's table is unchanged.
	if spec, ok := languageForShebangWithEngine("#!/usr/bin/env Rscript\n", false); ok {
		t.Errorf("the Go engine routes Rscript to %q", spec.language)
	}
	if _, ok := shebangInterpreterExtensions["rscript"]; ok {
		t.Error("Rscript is in the shebang table the Go engine uses")
	}
	if spec, ok := languageForShebangWithEngine("#!/usr/bin/env Rscripts\n", true); ok {
		t.Errorf("a different interpreter routed to %q", spec.language)
	}
}

// Under the Go engine an extensionless Rscript file is left out, as main
// leaves it: no file record, no diagnostic.
func TestRscriptFileUnderTheGoEngineMatchesMain(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "bin/analyze", "#!/usr/bin/env Rscript\nsquare <- function(x) x * x\n")
	write(t, repo, "tool.py", "def run():\n    return 1\n")
	ancestorTestCommit(t, repo, "rscript")
	snapshot, _, err := PreindexProviderSnapshot(t.Context(), repo, "dev", ProviderSnapshotOptions{Profile: ProfileFull}, t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	var paths []string
	for _, file := range snapshot.Files {
		paths = append(paths, file.Path+"="+file.Language)
	}
	if !slices.Equal(paths, []string{"tool.py=Python"}) {
		t.Fatalf("files = %v", paths)
	}
	for _, failure := range snapshot.Header.PartialFailures {
		if failure.FilePath == "bin/analyze" {
			t.Errorf("diagnostic for the Rscript file: %+v", failure)
		}
	}
}

// A Virtual Hard Disk image shares .vhd and is declined, with or without the
// whole file; VHDL text is kept.
func TestVHDBinaryImagesAreNotVHDL(t *testing.T) {
	if !sharedScriptExtension("disk.vhd", "VHDL") || sharedScriptExtension("a.vhdl", "VHDL") {
		t.Fatal("only .vhd is the shared VHDL suffix")
	}
	if !scriptContentMatches("rtl/a.vhd", "VHDL", "entity e is\nend e;\n") {
		t.Error("VHDL text declined")
	}
	if scriptContentMatches("disk.vhd", "VHDL", "conectix\x00\x00") {
		t.Error("disk image accepted")
	}
	if scriptPrefixMatches("disk.vhd", "VHDL", "conectix\x00", 1<<30) {
		t.Error("oversized disk image accepted from its prefix")
	}
	if !scriptPrefixMatches("rtl/big.vhd", "VHDL", "-- header\n", 1<<30) {
		t.Error("oversized VHDL text declined from its prefix")
	}
}

func TestRustRefinedLanguageCoversSharedGsAndBb(t *testing.T) {
	for _, tc := range []struct {
		path, requested, replied string
		want                     bool
	}{
		{"Code.gs", "JavaScript", "GLSL", true},
		{"Code.gs", "JavaScript", "Gosu", true},
		{"Code.gs", "JavaScript", "Genie", true},
		{"tasks.bb", "BitBake", "Clojure", true},
		{"app.js", "JavaScript", "GLSL", false},
		{"Code.gs", "JavaScript", "MATLAB", false},
		{"tasks.clj", "BitBake", "Clojure", false},
	} {
		if got := rustRefinedLanguage(tc.path, tc.requested, tc.replied); got != tc.want {
			t.Errorf("rustRefinedLanguage(%q, %q, %q) = %v, want %v", tc.path, tc.requested, tc.replied, got, tc.want)
		}
	}
}

func TestGeneratedFileNamesAreClassifiedGenerated(t *testing.T) {
	for _, path := range []string{
		"lib/models/user.g.dart", "lib/user.freezed.dart", "lib/router.gr.dart", "test/api.mocks.dart",
		"api/v1/user.pb.go", "api/v1/user.pb.gw.go", "proto/user_pb2.py", "proto/user_pb2_grpc.py",
		"src/user.pb.cc", "src/user.pb.h", "Forms/Main.Designer.cs", "obj/App.g.cs", "obj/App.g.i.cs",
		"public/app.bundle.js", "public/bundle.js", "static/main.3f2a.chunk.js", "css/site.min.css",
	} {
		if got := classifySearchFile(path); got != searchFileClassGenerated {
			t.Errorf("%s: class %q, want generated", path, got)
		}
	}
	// Controls: hand-written files whose names only resemble a generator's.
	for _, path := range []string{
		"lib/user.dart", "lib/big.dart", "pkg/pb.go", "src/bundler.js", "src/bundle_test.go",
		"src/designer.cs", "proto/pb2.py", "lib/g.dart",
	} {
		if got := classifySearchFile(path); got == searchFileClassGenerated {
			t.Errorf("%s: classified generated", path)
		}
	}
}

// A generated file is marked and left out of the primary ranking unless the
// query asks for generated code.
func TestGeneratedDartIsMarkedAndLeftOutOfRanking(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "lib/user.dart", "class User {\n  String name = '';\n  static User fromJson(Map<String, dynamic> json) => _$UserFromJson(json);\n}\n")
	write(t, repo, "lib/user.g.dart", "// GENERATED CODE - DO NOT MODIFY BY HAND\npart of 'user.dart';\nUser _$UserFromJson(Map<String, dynamic> json) => User()..name = json['name'] as String;\n")
	response, err := SearchRepository(t.Context(), repo, "test", "User from json", SearchOptions{
		Worktree: true,
		Profile:  ProfileSyntaxOnly,
		TopK:     8,
	})
	if err != nil {
		t.Fatal(err)
	}
	var primary, generated int
	for _, result := range response.Results {
		if result.FilePath != "lib/user.g.dart" {
			if result.Section == "" {
				primary++
			}
			continue
		}
		generated++
		if result.Section != searchSectionDocs || !slices.Contains(result.Signals, "generated-prior") {
			t.Errorf("generated result is not marked: section=%q signals=%v", result.Section, result.Signals)
		}
	}
	if generated == 0 || primary == 0 || response.Results[0].FilePath != "lib/user.dart" {
		t.Fatalf("results = %+v", response.Results)
	}
	asked, err := SearchRepository(t.Context(), repo, "test", "generated User from json", SearchOptions{
		Worktree: true,
		Profile:  ProfileSyntaxOnly,
		TopK:     8,
	})
	if err != nil {
		t.Fatal(err)
	}
	for _, result := range asked.Results {
		if result.FilePath == "lib/user.g.dart" && result.Section != "" {
			t.Errorf("a query for generated code still demoted it: section=%q", result.Section)
		}
	}
}
