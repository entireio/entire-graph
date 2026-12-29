package sem

import (
	"encoding/json"
	"strings"
	"testing"
)

// Every package config resolves its own alias, whatever form the config
// takes, and no call fans out by name to the other package's copy.
func TestRustTSConfigAliasesResolvePerPackage(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	const (
		format = "export function formatMoney(v: number): string { return v.toFixed(2); }\n"
		page   = "import { formatMoney } from \"@/lib/format\";\nexport function render(): string { return formatMoney(1); }\n"
		alias  = `{ "compilerOptions": { "paths": { "@/*": ["./src/*"] } } }`
	)
	cases := []struct {
		name     string
		configs  map[string]string
		packages []string
	}{
		{"control", map[string]string{"tsconfig.json": alias}, []string{""}},
		{"block comment", map[string]string{"tsconfig.json": "{\n  /* aliases */\n  \"compilerOptions\": { \"baseUrl\": \".\", \"paths\": { \"@/*\": [\"src/*\"] } }\n}"}, []string{""}},
		{"trailing comma", map[string]string{"tsconfig.json": "{\n  // c\n  \"compilerOptions\": { \"baseUrl\": \".\", \"paths\": { \"@/*\": [\"src/*\"], }, },\n}"}, []string{""}},
		{"package config", map[string]string{"packages/web/tsconfig.json": alias}, []string{"packages/web/"}},
		{"two packages", map[string]string{"packages/web/tsconfig.json": alias, "packages/admin/tsconfig.json": alias}, []string{"packages/web/", "packages/admin/"}},
		{"configDir base", map[string]string{
			"tsconfig.base.json":           `{ "compilerOptions": { "paths": { "@/*": ["${configDir}/src/*"] } } }`,
			"packages/web/tsconfig.json":   `{ "extends": "../../tsconfig.base.json" }`,
			"packages/admin/tsconfig.json": `{ "extends": "../../tsconfig.base.json" }`,
		}, []string{"packages/web/", "packages/admin/"}},
		{"references", map[string]string{
			"tsconfig.json":                    `{ "files": [], "references": [ { "path": "./packages/web" }, { "path": "./packages/admin/tsconfig.app.json" } ] }`,
			"packages/web/tsconfig.json":       alias,
			"packages/admin/tsconfig.app.json": `{ "compilerOptions": { "composite": true, "paths": { "@/*": ["./src/*"] } }, "include": ["src"] }`,
		}, []string{"packages/web/", "packages/admin/"}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			for path, content := range tc.configs {
				writeFile(t, repo, path, content)
			}
			for _, pkg := range tc.packages {
				writeFile(t, repo, pkg+"src/lib/format.ts", format)
				writeFile(t, repo, pkg+"src/app/page.ts", page)
			}
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull})
			if err != nil {
				t.Fatal(err)
			}
			if len(snapshot.Header.PartialFailures) != 0 {
				t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
			}
			key := snapshot.Header.RepoKey
			for _, pkg := range tc.packages {
				importer := fileID(key, pkg+"src/app/page.ts")
				caller := key + ":TypeScript:" + pkg + "src/app/page.ts:function:render"
				var imports, calls []RelationRecord
				for _, r := range snapshot.Relations {
					switch {
					case r.Type == "IMPORTS" && r.FromID == importer:
						imports = append(imports, r)
					case r.Type == "CALLS" && r.FromID == caller:
						calls = append(calls, r)
					}
				}
				if len(imports) != 1 || imports[0].ToID != fileID(key, pkg+"src/lib/format.ts") || imports[0].Resolution != "import_resolved" {
					t.Errorf("%s imports = %+v", pkg, imports)
				}
				callee := key + ":TypeScript:" + pkg + "src/lib/format.ts:function:formatMoney"
				if len(calls) != 1 || calls[0].ToID != callee || calls[0].Resolution != "import_resolved" {
					t.Errorf("%s calls = %+v", pkg, calls)
				}
			}
		})
	}
}

// A config that cannot be parsed is named, and its aliases are not guessed.
func TestRustTSConfigUnreadableConfigIsAPartialFailure(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	writeFile(t, repo, "packages/web/tsconfig.json", `{ "compilerOptions": { "paths": { "@/*": ["./src/*"] }`)
	writeFile(t, repo, "packages/web/src/lib/format.ts", "export function formatMoney() {}\n")
	writeFile(t, repo, "packages/web/src/app/page.ts", "import { formatMoney } from \"@/lib/format\";\nexport function render() { formatMoney(); }\n")
	// A broken config that governs no source is not reported.
	writeFile(t, repo, "fixtures/broken/tsconfig.json", "{")
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	failures := snapshot.Header.PartialFailures
	if len(failures) != 1 || failures[0].Code != TSConfigParseCode || failures[0].FilePath != "packages/web/tsconfig.json" ||
		failures[0].EffectScope != EffectScopeSnapshot || !strings.Contains(failures[0].Detail, "line") {
		t.Fatalf("partial failures = %+v", failures)
	}
	for _, r := range snapshot.Relations {
		if r.Type == "IMPORTS" && r.Resolution == "import_resolved" {
			t.Errorf("alias resolved through an unreadable config: %+v", r)
		}
	}
}

// A solution config that references a broken project cannot tell which
// sources the project lists, so the broken project is named and its aliases
// are not guessed. This is the create-vite react-ts layout.
func TestRustTSConfigUnreadableReferencedProjectIsAPartialFailure(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	for _, tc := range []struct {
		name, app string
		broken    bool
	}{
		{"broken", `{ "include": ["src"], "compilerOptions": { "paths": { "@/*": ["./src/*"] }`, true},
		{"control", `{ "include": ["src"], "compilerOptions": { "paths": { "@/*": ["./src/*"] } } }`, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			writeFile(t, repo, "tsconfig.json", `{ "files": [], "references": [ { "path": "./tsconfig.app.json" }, { "path": "./tsconfig.node.json" } ] }`)
			writeFile(t, repo, "tsconfig.app.json", tc.app)
			writeFile(t, repo, "tsconfig.node.json", `{ "files": ["vite.config.ts"] }`)
			writeFile(t, repo, "src/lib/format.ts", "export function formatMoney() {}\n")
			writeFile(t, repo, "src/app/page.ts", "import { formatMoney } from \"@/lib/format\";\nexport function render() { formatMoney(); }\n")
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull})
			if err != nil {
				t.Fatal(err)
			}
			failures := snapshot.Header.PartialFailures
			key := snapshot.Header.RepoKey
			var imports []RelationRecord
			for _, r := range snapshot.Relations {
				if r.Type == "IMPORTS" && r.FromID == fileID(key, "src/app/page.ts") {
					imports = append(imports, r)
				}
			}
			if len(imports) != 1 {
				t.Fatalf("imports = %+v", imports)
			}
			resolved := imports[0].ToID == fileID(key, "src/lib/format.ts") && imports[0].Resolution == "import_resolved"
			if tc.broken {
				if len(failures) != 1 || failures[0].Code != TSConfigParseCode || failures[0].FilePath != "tsconfig.app.json" ||
					failures[0].EffectScope != EffectScopeSnapshot {
					t.Fatalf("partial failures = %+v", failures)
				}
				if resolved {
					t.Errorf("alias resolved through an unreadable project: %+v", imports[0])
				}
			} else {
				if len(failures) != 0 {
					t.Fatalf("partial failures = %+v", failures)
				}
				if !resolved {
					t.Errorf("imports = %+v", imports[0])
				}
			}
		})
	}
}

// A selective build keeps the configs out of the inventory. The host still
// hands Rust every config the sources depend on, including JSONC parents
// without an extension and referenced projects.
func TestRustTSConfigSelectiveBuildReceivesConfigs(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	writeFile(t, repo, "tsconfig.json", `{ "files": [], /* solution */ "references": [ { "path": "./packages/admin/tsconfig.app.json" }, ], }`)
	writeFile(t, repo, "config/base.json", `{ "compilerOptions": { "paths": { "@/*": ["${configDir}/src/*"] } } }`)
	writeFile(t, repo, "packages/web/tsconfig.json", "{\n  /* web */ \"extends\": \"../../config/base\",\n}")
	writeFile(t, repo, "packages/admin/tsconfig.app.json", `{ "extends": "../../config/base.json", "include": ["src"] }`)
	var only []string
	for _, pkg := range []string{"packages/web/", "packages/admin/"} {
		writeFile(t, repo, pkg+"src/lib/format.ts", "export function formatMoney() {}\n")
		writeFile(t, repo, pkg+"src/app/page.ts", "import { formatMoney } from \"@/lib/format\";\nexport function render() { formatMoney(); }\n")
		only = append(only, pkg+"src/lib/format.ts", pkg+"src/app/page.ts")
	}
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull, OnlyFiles: only})
	if err != nil {
		t.Fatal(err)
	}
	key := snapshot.Header.RepoKey
	for _, pkg := range []string{"packages/web/", "packages/admin/"} {
		importer, target := fileID(key, pkg+"src/app/page.ts"), fileID(key, pkg+"src/lib/format.ts")
		found := false
		for _, r := range snapshot.Relations {
			if r.Type == "IMPORTS" && r.FromID == importer {
				found = r.ToID == target && r.Resolution == "import_resolved"
			}
		}
		if !found {
			t.Errorf("%s: alias not resolved in a selective build: %+v", pkg, snapshot.Relations)
		}
	}
}

// A package config left out of the inventory still decides the alias. Editing
// it, or adding it where none was, must decline worktree reuse; the walk
// also reads the absent configs for that reason.
func TestRustTSConfigChangesInvalidateWorktreeReuse(t *testing.T) {
	checkTSConfigWorktreeReuse(t, ".ts")
}

func TestExtensionAliasTSConfigWorktreeReuse(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_EXTENSION_ALIASES", ".localts=TypeScript")
	checkTSConfigWorktreeReuse(t, ".localts")
}

func checkTSConfigWorktreeReuse(t *testing.T, ext string) {
	t.Helper()
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	const config = "packages/web/tsconfig.json"
	for _, tracked := range []bool{true, false} {
		repo, cache := cacheTestRepo(t), t.TempDir()
		write(t, repo, "packages/web/src/a"+ext, "import { b } from \"@/b\";\nexport function a() { return b(); }\n")
		write(t, repo, "packages/web/src/b"+ext, "export function b() { return 1; }\n")
		write(t, repo, "packages/web/lib/b"+ext, "export function b() { return 2; }\n")
		if tracked {
			write(t, repo, ".graphignore", config+"\n")
			write(t, repo, config, `{ "compilerOptions": { "paths": { "@/*": ["src/*"] } } }`)
		} else {
			write(t, repo, ".gitignore", config+"\n")
		}
		ancestorTestCommit(t, repo, "TypeScript sources")
		opts := ProviderSnapshotOptions{Profile: ProfileFull}
		if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
			t.Fatal(err)
		}
		opts.Worktree = true
		if compareWorktree(t.Context(), repo, opts) == nil {
			t.Fatalf("unchanged config prevented reuse (tracked=%t)", tracked)
		}
		write(t, repo, config, `{ "compilerOptions": { "paths": { "@/*": ["lib/*"] } } }`)
		got, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
		if err != nil || hit {
			t.Fatalf("changed config (tracked=%t): hit=%t err=%v", tracked, hit, err)
		}
		called := false
		for _, r := range got.Relations {
			if r.Type == "CALLS" && strings.Contains(r.FromID, ":packages/web/src/a"+ext+":") && r.Resolution == "import_resolved" {
				called = strings.Contains(r.ToID, ":packages/web/lib/b"+ext+":")
			}
		}
		if !called {
			t.Fatalf("changed config did not move the alias (tracked=%t): %+v", tracked, got.Relations)
		}
	}
}

func TestStripJSONC(t *testing.T) {
	t.Parallel()
	for input, want := range map[string]string{
		"\ufeff{\"a\": 1, // c\n}":            `{"a":1}`,
		"{/* x\n y */\"a\": [1, 2,],}":        `{"a":[1,2]}`,
		`{"u": "http://x/*y*/,}", "e": "\""}`: `{"e":"\"","u":"http://x/*y*/,}"}`,
	} {
		var value any
		if err := json.Unmarshal([]byte(stripJSONC(input)), &value); err != nil {
			t.Fatalf("%q: %v", input, err)
		}
		if got, _ := json.Marshal(value); string(got) != want {
			t.Errorf("%q = %s, want %s", input, got, want)
		}
	}
	if json.Valid([]byte(stripJSONC(`{"a": 1} /* open`))) {
		t.Error("an unterminated block comment decoded")
	}
}
