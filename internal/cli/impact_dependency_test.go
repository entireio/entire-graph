package cli

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// A manifest's dependency record is imported by files, which impact lists as
// importers. Nothing else changes: an answer without IMPORTS edges into the
// focus has no importers section at all.
func TestImpactListsTheImportersOfADependencyRecord(t *testing.T) {
	t.Parallel()
	snapshot := sem.ProviderSnapshot{
		Files: []sem.FileRecord{
			{ID: "repo:file:package.json", Path: "package.json", Language: "JSON"},
			{ID: "repo:file:src/app.js", Path: "src/app.js", Language: "JavaScript"},
			{ID: "repo:file:src/other.js", Path: "src/other.js", Language: "JavaScript"},
		},
		Symbols: []sem.SymbolRecord{
			{ID: "react", Name: "react", QualifiedName: "react", Kind: "dependency", FilePath: "package.json", StartLine: 3, Language: "JSON"},
		},
		Relations: []sem.RelationRecord{
			{FromID: "repo:file:src/other.js", ToID: "react", Type: "IMPORTS", Resolution: "import_resolved", Confidence: 0.85},
			{FromID: "repo:file:src/app.js", ToID: "react", Type: "IMPORTS", Resolution: "import_resolved", Confidence: 0.85},
			// Another relation type into the record is not an import.
			{FromID: "repo:file:src/app.js", ToID: "react", Type: "CONFIGURES"},
		},
	}
	response := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "react", Depth: 2, Limit: defaultImpactSectionLimit})
	if response.Importers == nil || response.Importers.Total != 2 || response.Importers.In != 2 {
		t.Fatalf("importers = %#v", response.Importers)
	}
	if got := []string{response.Importers.Entries[0].Endpoint.FilePath, response.Importers.Entries[1].Endpoint.FilePath}; got[0] != "src/app.js" || got[1] != "src/other.js" {
		t.Fatalf("importer order = %v", got)
	}
	if reason := impactDegenerateReason(response); reason != "" {
		t.Fatalf("an imported dependency is not degenerate: %s", reason)
	}
	var text bytes.Buffer
	writeImpactText(&text, response)
	for _, want := range []string{"- 2 importers\n", "Importers (2) — files that import it:\n- app.js (src/app.js)\n- other.js (src/other.js)\n"} {
		if !strings.Contains(text.String(), want) {
			t.Fatalf("impact text missing %q:\n%s", want, text.String())
		}
	}

	control := buildImpactResponseOnDisk(impactFixtureSnapshot(), impactFlags{Symbol: "Orders", Depth: 2, Limit: defaultImpactSectionLimit})
	if control.Importers != nil {
		t.Fatalf("control has importers: %#v", control.Importers)
	}
	encoded, err := json.Marshal(control)
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Contains(encoded, []byte(`"importers"`)) {
		t.Fatalf("control JSON names importers: %s", encoded)
	}
	text.Reset()
	writeImpactText(&text, control)
	if strings.Contains(text.String(), "mporter") {
		t.Fatalf("control text names importers:\n%s", text.String())
	}
}

// With --depth above two the symbol walk finds no dependents of a
// dependency record, whose importers are files. They are still listed, under
// the text cap, and the answer is not degenerate.
func TestImpactDeepWalkStillListsImporters(t *testing.T) {
	t.Parallel()
	snapshot := sem.ProviderSnapshot{
		Files: []sem.FileRecord{
			{ID: "repo:file:go.mod", Path: "go.mod", Language: "Go Module"},
			{ID: "repo:file:a.go", Path: "a.go", Language: "Go"},
			{ID: "repo:file:b.go", Path: "b.go", Language: "Go"},
		},
		Symbols: []sem.SymbolRecord{
			{ID: "errors", Name: "github.com/pkg/errors", QualifiedName: "github.com/pkg/errors", Kind: "dependency", FilePath: "go.mod", StartLine: 3, Language: "Go Module"},
		},
		Relations: []sem.RelationRecord{
			{FromID: "repo:file:a.go", ToID: "errors", Type: "IMPORTS", Resolution: "import_resolved", Confidence: 0.85},
			{FromID: "repo:file:b.go", ToID: "errors", Type: "IMPORTS", Resolution: "import_resolved", Confidence: 0.85},
		},
	}
	response := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "github.com/pkg/errors", Depth: 0, Limit: defaultImpactSectionLimit})
	if response.Traversal == nil || len(response.Traversal.Results) != 0 {
		t.Fatalf("traversal = %#v", response.Traversal)
	}
	if response.Importers == nil || response.Importers.Total != 2 {
		t.Fatalf("importers = %#v", response.Importers)
	}
	if reason := impactDegenerateReason(response); reason != "" {
		t.Fatalf("degenerate: %s", reason)
	}
	response.textLimit = 1
	var text bytes.Buffer
	writeImpactText(&text, response)
	want := "Importers (2):\n- a.go (a.go)\n- ... +1 more (use --format json for the full list)\n"
	if !strings.Contains(text.String(), want) {
		t.Fatalf("impact text missing %q:\n%s", want, text.String())
	}
	if strings.Contains(text.String(), impactDegenerateMarker) {
		t.Fatalf("impact text is degenerate:\n%s", text.String())
	}

	// Control: without importers the same walk is degenerate.
	snapshot.Relations = nil
	control := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "github.com/pkg/errors", Depth: 0, Limit: defaultImpactSectionLimit})
	if control.Importers != nil || impactDegenerateReason(control) == "" {
		t.Fatalf("control importers %#v, reason %q", control.Importers, impactDegenerateReason(control))
	}
}

// End to end on manifests of five ecosystems: impact on each dependency
// record lists the files that import the package, and a dependency whose
// importers cannot be determined lists none.
func TestImpactOnDependencyRecordsInFiveEcosystems(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Tests")
	git(t, repo, "config", "user.email", "tests@entire.local")
	for path, content := range map[string]string{
		"web/package.json":    "{\n  \"name\": \"web\",\n  \"dependencies\": {\n    \"react\": \"^18.2.0\"\n  }\n}\n",
		"web/src/app.js":      "import React from \"react\";\nexport const App = () => React.createElement(\"div\");\n",
		"web/src/other.js":    "import { useState } from \"react\";\nexport const use = useState;\n",
		"Cargo.toml":          "[workspace]\nmembers = [\"app\"]\n\n[workspace.dependencies]\nserde = \"1.0\"\n",
		"app/Cargo.toml":      "[package]\nname = \"app\"\n\n[dependencies]\nserde = { workspace = true }\njson = { package = \"serde_json\", version = \"1\" }\ncore = { path = \"../core\" }\ngone = { path = \"../gone\" }\n",
		"app/src/main.rs":     "use serde::Serialize;\nuse json::Value;\nuse core::helper;\nuse gone::thing;\nfn main() { helper(); }\n",
		"core/Cargo.toml":     "[package]\nname = \"core\"\n",
		"core/src/lib.rs":     "pub fn helper() {}\n",
		"py/pyproject.toml":   "[project]\nname = \"pkg\"\ndependencies = [\"requests>=2.31\"]\n",
		"py/pkg/main.py":      "import requests\n",
		"jv/pom.xml":          "<project>\n  <dependencies>\n    <dependency>\n      <groupId>org.apache.commons</groupId>\n      <artifactId>commons-lang3</artifactId>\n      <version>3.12.0</version>\n    </dependency>\n    <dependency>\n      <groupId>com.fasterxml.jackson.core</groupId>\n      <artifactId>jackson-databind</artifactId>\n    </dependency>\n  </dependencies>\n</project>\n",
		"jv/src/App.java":     "import org.apache.commons.lang3.StringUtils;\nimport com.fasterxml.jackson.databind.ObjectMapper;\npublic class App {}\n",
		"gosvc/go.mod":        "module example.org/svc\n\ngo 1.22\n\nrequire github.com/pkg/errors v0.9.1\n\nrequire (\n\texample.org/lib v0.0.0\n\texample.org/none v0.0.0\n)\n\nreplace example.org/lib => ../golib\n\nreplace example.org/none => ../gonone\n",
		"gosvc/cmd/third.go":  "package main\n\nimport (\n\t\"example.org/lib\"\n\t\"example.org/none\"\n)\n\nvar _, _ = lib.Run, none.Run\n",
		"golib/go.mod":        "module example.org/lib\n",
		"golib/lib.go":        "package lib\n\nfunc Run() {}\n",
		"gonone/none.go":      "package none\n\nfunc Run() {}\n",
		"gosvc/cmd/main.go":   "package main\n\nimport \"github.com/pkg/errors\"\n\nfunc main() { _ = errors.New(\"x\") }\n",
		"gosvc/cmd/second.go": "package main\n\nimport \"github.com/pkg/errors/internal\"\n\nvar _ = internal.X\n",
	} {
		write(t, repo, path, content)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "fixture")

	cacheDir := t.TempDir()
	impact := func(args ...string) impactResponse {
		t.Helper()
		var out bytes.Buffer
		args = append([]string{"impact", "--repo", repo, "--head", "--cache-dir", cacheDir, "--format", "json", "--kind", "dependency"}, args...)
		if err := Run(t.Context(), Options{Version: "0.1.0", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, args); err != nil {
			t.Fatalf("%v: %v", args, err)
		}
		var response impactResponse
		if err := json.Unmarshal(out.Bytes(), &response); err != nil {
			t.Fatalf("%v: %v\n%s", args, err, out.String())
		}
		return response
	}
	for _, tc := range []struct {
		args      []string
		manifest  string
		importers []string
	}{
		{[]string{"--symbol", "react"}, "web/package.json", []string{"web/src/app.js", "web/src/other.js"}},
		{[]string{"--symbol", "serde", "--file", "app/Cargo.toml"}, "app/Cargo.toml", []string{"app/src/main.rs"}},
		{[]string{"--symbol", "json"}, "app/Cargo.toml", []string{"app/src/main.rs"}},
		{[]string{"--symbol", "requests"}, "py/pyproject.toml", []string{"py/pkg/main.py"}},
		{[]string{"--symbol", "commons-lang3"}, "jv/pom.xml", []string{"jv/src/App.java"}},
		{[]string{"--symbol", "github.com/pkg/errors"}, "gosvc/go.mod", []string{"gosvc/cmd/main.go", "gosvc/cmd/second.go"}},
		// Local path dependencies resolve to the package at their path; a path
		// without the ecosystem's manifest links nothing.
		{[]string{"--symbol", "core", "--file", "app/Cargo.toml"}, "app/Cargo.toml", []string{"app/src/main.rs"}},
		{[]string{"--symbol", "gone"}, "app/Cargo.toml", nil},
		{[]string{"--symbol", "example.org/lib"}, "gosvc/go.mod", []string{"gosvc/cmd/third.go"}},
		{[]string{"--symbol", "example.org/none"}, "gosvc/go.mod", nil},
		// The workspace template is inherited, not imported.
		{[]string{"--symbol", "serde", "--file", "Cargo.toml"}, "Cargo.toml", nil},
		// No groupId prefixes com.fasterxml.jackson.databind.
		{[]string{"--symbol", "jackson-databind"}, "jv/pom.xml", nil},
	} {
		response := impact(tc.args...)
		if response.Focus == nil || response.Focus.Kind != "dependency" || response.Focus.FilePath != tc.manifest {
			t.Fatalf("%v: focus = %#v (definitions %#v)", tc.args, response.Focus, response.Definitions)
		}
		var got []string
		if response.Importers != nil {
			for _, entry := range response.Importers.Entries {
				got = append(got, entry.Endpoint.FilePath)
			}
		}
		if strings.Join(got, ",") != strings.Join(tc.importers, ",") {
			t.Fatalf("%v: importers = %v, want %v", tc.args, got, tc.importers)
		}
	}
}
