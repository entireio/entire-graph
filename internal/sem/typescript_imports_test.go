package sem

import (
	"fmt"
	"os"
	"slices"
	"strings"
	"testing"
)

func TestTypeScriptImportTargets(t *testing.T) {
	type binding struct{ spec, name, target string }
	for _, tc := range []struct {
		name    string
		configs map[string]string
		imports []binding
		decoys  map[string]string
	}{
		{
			"jsconfig-local-parent",
			map[string]string{
				"jsconfig.json":      `{"extends":"./config/shared"}`,
				"config/shared.json": `{"compilerOptions":{"baseUrl":"../src","paths":{"@/*":["*"]}}}`,
			},
			[]binding{{"@/math", "sum", "src/math.ts"}, {"util", "helper", "src/util.ts"}},
			map[string]string{"app/math.ts": "sum"},
		},
		{
			"tsconfig-precedes-jsconfig",
			map[string]string{
				"tsconfig.json": `{"compilerOptions":{"paths":{"@/*":["src/*"]}}}`,
				"jsconfig.json": `{"compilerOptions":{"paths":{"@/*":["other/*"]}}}`,
			},
			[]binding{{"@/math", "sum", "src/math.ts"}},
			map[string]string{"other/math.ts": "sum"},
		},
		{
			"extends-array",
			map[string]string{
				"tsconfig.json":     `{"extends":["./config/first", "./missing", "./config/last.json"], "compilerOptions":{"paths":{"@child":["app/child"]}}}`,
				"config/first.json": `{"extends":"../tsconfig.json","compilerOptions":{"paths":{"@first":["../app/first"],"@conflict":["../old/conflict"]}}}`,
				"config/last.json":  `{"compilerOptions":{"paths":{"@conflict":["../app/conflict"],"@child":["../old/child"]}}}`,
			},
			[]binding{
				{"@first", "first", "app/first.ts"},
				{"@conflict", "conflict", "app/conflict.ts"},
				{"@child", "child", "app/child.ts"},
			},
			map[string]string{"old/conflict.ts": "conflict", "old/child.ts": "child"},
		},
		{
			"extends-dotted-stem",
			map[string]string{
				"tsconfig.json":      `{"extends":["./tsconfig.base"]}`,
				"tsconfig.base.json": `{"compilerOptions":{"baseUrl":"./src","paths":{"@/*":["*"]}}}`,
			},
			[]binding{{"@/util", "get", "src/util.ts"}},
			nil,
		},
		{
			"extends-literal-before-json",
			map[string]string{
				"tsconfig.json":      `{"extends":["./tsconfig.base"]}`,
				"tsconfig.base":      `{"compilerOptions":{"paths":{"@util":["src/util"]}}}`,
				"tsconfig.base.json": `{"compilerOptions":{"paths":{"@util":["other/util"]}}}`,
			},
			[]binding{{"@util", "get", "src/util.ts"}},
			map[string]string{"other/util.ts": "get"},
		},
		{
			"explicit-ts-extension",
			map[string]string{
				"tsconfig.json": `{"compilerOptions":{"baseUrl":"src","paths":{"@util":["a/util.ts"],"@missing":["b/missing.ts"]}}}`,
			},
			[]binding{{"@util", "get", "src/a/util.ts"}, {"@missing", "absent", ""}},
			map[string]string{"src/a/util.js": "get", "src/b/missing.js": "absent"},
		},
		{
			"trimmed-keys",
			map[string]string{
				"tsconfig.json": `{"extends":"./base","compilerOptions":{"paths":{" @util ":["app/util"]," @lib/* ":["app/*"],"@lib/*":["old/*"]}}}`,
				"base.json":     `{"compilerOptions":{"paths":{"@util":["old/util"]}}}`,
			},
			[]binding{{"@util", "util", "app/util.ts"}, {"@lib/widget", "widget", "app/widget.ts"}},
			map[string]string{"old/util.ts": "util", "old/widget.ts": "widget"},
		},
		{
			"mixed-path-targets",
			map[string]string{
				"tsconfig.json": `{"compilerOptions":{"baseUrl":"src","paths":{"@mixed":[null,17,{},"shared/mixed"],"@invalid":false,"@valid":["shared/valid"]}}}`,
			},
			[]binding{
				{"@mixed", "mixed", "src/shared/mixed.ts"},
				{"@valid", "valid", "src/shared/valid.ts"},
			},
			map[string]string{"shared/mixed.ts": "mixed", "shared/valid.ts": "valid"},
		},
		{
			"baseUrl",
			map[string]string{
				"tsconfig.json": `{"compilerOptions":{"baseUrl":"./src","paths":{"~util":["shared/util.ts"],"@/*":["*"],"@/missing":["not/here"],"@/util":["no/file","special/util"]}}}`,
			},
			[]binding{
				{"~util", "util", "src/shared/util.ts"},
				{"@/shared/widget", "widget", "src/shared/widget.ts"},
				{"@/missing", "missing", ""},
				{"@/util", "special", "src/special/util.ts"},
			},
			map[string]string{"shared/util.ts": "util", "shared/widget.ts": "widget", "missing.ts": "missing", "src/util.ts": "special"},
		},
		{
			"overlapping-wildcards",
			map[string]string{
				"tsconfig.json": `{"compilerOptions":{"paths":{"@/*":["wide/*"],"@/shared/*":["exact/*"],"@/shared/*.view":["other/*"]}}}`,
			},
			[]binding{
				{"@/shared/util", "util", "exact/util.ts"},
				// Equal prefixes use the first pattern in sorted order.
				{"@/shared/page.view", "page", "exact/page.view.ts"},
			},
			map[string]string{"wide/shared/util.ts": "util", "other/page.ts": "page"},
		},
		{
			"inherited-empty-baseUrl",
			map[string]string{
				"tsconfig.json":    `{"extends":"./config/base.json"}`,
				"config/base.json": `{"compilerOptions":{"baseUrl":"","paths":{"@util":["util.ts"]}}}`,
			},
			[]binding{
				{"@util", "get", "config/util.ts"},
				{"helper", "help", "config/helper.ts"},
			},
			map[string]string{"util.ts": "get", "helper.ts": "help"},
		},
		{
			"string-extends",
			map[string]string{
				"tsconfig.json":    `{"extends":"./config/base.json","compilerOptions":{"paths":{"@local":["lib/local"]}}}`,
				"config/base.json": `{"compilerOptions":{"baseUrl":"../src","paths":{"@base":["lib/base"]}}}`,
			},
			[]binding{
				{"@local", "local", "src/lib/local.ts"},
				{"@base", "base", "src/lib/base.ts"},
			},
			nil,
		},
		{
			"multi-dot",
			nil,
			[]binding{
				{"./foo.shared", "shared", "app/foo.shared.ts"},
				{"./x.svelte", "component", "app/x.svelte.ts"},
				{"./ambient.d", "ambient", "app/ambient.d.ts"},
				{"./absent.part", "absent", ""},
			},
			nil,
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			for path, content := range tc.configs {
				writeFile(t, repo, path, content)
			}
			const main = "app/main.ts"
			selected := []string{main}
			export := func(path, name string) {
				writeFile(t, repo, path, "export function "+name+"() { return 1 }\n")
				selected = append(selected, path)
			}
			for path, name := range tc.decoys {
				export(path, name)
			}
			var code strings.Builder
			for _, b := range tc.imports {
				fmt.Fprintf(&code, "import { %s } from %q\n", b.name, b.spec)
				if b.target != "" {
					export(b.target, b.name)
				}
			}
			code.WriteString("export function run() {\n")
			for _, b := range tc.imports {
				fmt.Fprintf(&code, "  %s()\n", b.name)
			}
			writeFile(t, repo, main, code.String()+"}\n")
			// Leave the configs out of the selection. Both engines must still
			// read all parents without adding them to the graph.
			opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, OnlyFiles: selected}
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
			if err != nil {
				t.Fatal(err)
			}
			byID := map[string]SymbolRecord{}
			for _, sym := range snapshot.Symbols {
				byID[sym.ID] = sym
			}
			imports := map[string]RelationRecord{}
			calls := map[string]string{}
			for _, r := range snapshot.Relations {
				switch r.Type {
				case "IMPORTS":
					if len(r.Evidence) != 1 {
						t.Fatalf("import evidence: %+v", r)
					}
					imports[r.Evidence[0].Detail] = r
				case "CALLS":
					if target, ok := byID[r.ToID]; ok {
						if r.Resolution != "import_resolved" {
							t.Errorf("expected resolved call: %+v", r)
						}
						if prev, dup := calls[target.Name]; dup {
							t.Errorf("duplicate call to %s in %s and %s", target.Name, prev, target.FilePath)
						}
						calls[target.Name] = target.FilePath
					}
				}
			}
			for _, b := range tc.imports {
				r := imports[b.spec]
				if b.target == "" {
					if r.TargetKind != "external" {
						t.Errorf("%q should stay unresolved: %+v", b.spec, r)
					}
				} else if r.Resolution != "import_resolved" || r.ToID != fileID(snapshot.Header.RepoKey, b.target) {
					t.Errorf("%q should import %s: %+v", b.spec, b.target, r)
				}
				if got := calls[b.name]; got != b.target {
					t.Errorf("%s() resolves to %q, want %q", b.name, got, b.target)
				}
			}
			if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
				for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
					t.Run(string(profile), func(t *testing.T) {
						opts.Profile = profile
						assertRustSnapshotParity(t, repo, opts)
					})
				}
			}
		})
	}
}

// The barrel owns the import but the implementation owns the call. An
// unresolved package still has the ordinary suffix heuristic when only "*"
// matches. An explicit missing alias must not take that fallback.
func TestTypeScriptAliasBarrelAndPackageFallback(t *testing.T) {
	repo := t.TempDir()
	for path, source := range map[string]string{
		"tsconfig.json": `{"compilerOptions":{"baseUrl":"src","paths":{"*":["types/*"],"@/*":["*"]}}}`,
		"app.TS": `import { get } from "@/barrel"
import { widget } from "widget-api"
import { absent } from "@/missing"
export function run() { get(); widget(); absent() }
`,
		"src/barrel.ts":         "export { default as get } from './implementation'\n",
		"src/implementation.ts": "export default function get() {}\n",
		"barrel.ts":             "export function get() {}\n",
		"other/widget-api.ts":   "export function widget() {}\n",
		"other/missing.ts":      "export function absent() {}\n",
	} {
		writeFile(t, repo, path, source)
	}
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	if !hasImportRelationWithEvidence(snapshot.Relations, "app.TS", fileID(snapshot.Header.RepoKey, "src/barrel.ts"), "@/barrel", "tsconfig_paths_import") {
		t.Fatal("missing import of mapped barrel")
	}
	targets := map[string]string{}
	for _, symbol := range snapshot.Symbols {
		targets[symbol.ID] = symbol.FilePath
	}
	var got []string
	for _, edge := range snapshot.Relations {
		if edge.Type == "CALLS" {
			if path := targets[edge.ToID]; path != "" {
				got = append(got, path)
			} else {
				got = append(got, edge.ToID)
			}
		}
	}
	slices.Sort(got)
	if want := []string{"external:symbol:@/missing.absent", "other/widget-api.ts", "src/implementation.ts"}; !slices.Equal(got, want) {
		t.Errorf("call targets %q, want %q", got, want)
	}
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
		for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
			t.Run(string(profile), func(t *testing.T) {
				opts.Profile = profile
				assertRustSnapshotParity(t, repo, opts)
			})
		}
	}
}

func TestTypeScriptParenthesizedDefaultBindings(t *testing.T) {
	repo := t.TempDir()
	for path, source := range map[string]string{
		"app.ts": `import load from './loader'
import read from './reader'
import legacy from './legacy'
export function run() { load(); read(); legacy() }
`,
		"loader.js": "function load() {}; export default (load)\n",
		"reader.ts": "function readValue() {}\nexport default(\n (/* binding */ readValue)\n);\n",
		"legacy.js": "function openFile() {}\nmodule.exports = ((openFile));\n",
	} {
		writeFile(t, repo, path, source)
	}
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	for _, target := range []string{"load", "readValue", "openFile"} {
		if !hasRelationByLastSegmentWithResolution(snapshot.Relations, "CALLS", "run", target, "import_resolved") {
			t.Errorf("missing default import call from run to %s", target)
		}
	}
	for _, expr := range []string{"(load()", "(load())", "(load).member", "(load", "(load))", "(load || other)"} {
		if got := jsLocalExportAliases("loader.js", "export default "+expr+";")["default"]; got != "" {
			t.Errorf("export default %s resolved to %q", expr, got)
		}
	}
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
		for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
			t.Run(string(profile), func(t *testing.T) {
				opts.Profile = profile
				assertRustSnapshotParity(t, repo, opts)
			})
		}
	}
}
