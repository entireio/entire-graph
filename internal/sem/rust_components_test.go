package sem

import (
	"slices"
	"testing"
)

// The Go engine keeps the original Svelte component and Astro document.
// The companion adds script declarations without replacing either identity.
func TestComponentScriptEngines(t *testing.T) {
	for _, tc := range []struct{ language, ext, open, close, inventory string }{
		{"Vue", "vue", "<script setup lang='ts'>", "</script>", "component"},
		{"Svelte", "svelte", "<script lang='ts'>", "</script>", "component"},
		{"Astro", "astro", "---", "---", "document"},
	} {
		t.Run(tc.language, func(t *testing.T) {
			repo := t.TempDir()
			path, child := "Panel."+tc.ext, "Child."+tc.ext
			writeFile(t, repo, path, tc.open+"\nimport Alias from './"+child+"'\nimport { fetchRows } from './api'\nfunction load(n: number) { return fetchRows(n) }\n"+tc.close+"\n<template><Alias /></template>\n")
			writeFile(t, repo, child, "<template><span /></template>\n")
			writeFile(t, repo, "api.ts", "export function fetchRows(n: number) {return n}\n")
			writeFile(t, repo, "other.ts", "export function fetchRows(n: number) {return n}\n")
			for _, importer := range []string{"index.ts", "index.js"} {
				writeFile(t, repo, importer, "import Panel from './"+path+"'\n")
			}
			var inventoryID string
			for _, engine := range []string{"go", "", "rust"} {
				t.Run(engine, func(t *testing.T) {
					t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
					semantic := engine != "go" || tc.language == "Vue"
					caps := Capabilities()
					for _, relation := range []string{"IMPORTS", "CALLS"} {
						if slices.Contains(caps.RelationSupportByLanguage[tc.language], relation) != semantic {
							t.Fatalf("%s capabilities: %v", tc.language, caps.RelationSupportByLanguage[tc.language])
						}
					}
					for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
						s, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
						if err != nil {
							t.Fatal(err)
						}
						if s.Header.Completeness.Health.Status != "ok" || len(s.Header.PartialFailures) > 0 || (s.Header.LanguageTiers[tc.language] == "semantic") != semantic {
							t.Fatalf("health=%+v failures=%+v tiers=%v", s.Header.Completeness.Health, s.Header.PartialFailures, s.Header.LanguageTiers)
						}
						ids := map[string]string{}
						for _, f := range s.Files {
							ids[f.Path] = f.ID
						}
						for _, sym := range s.Symbols {
							ids[sym.FilePath+":"+sym.Kind+":"+sym.Name] = sym.ID
							if sym.FilePath == path && sym.Name == "load" && (sym.StartLine != 4 || sym.EndLine != 4 || sym.Language != tc.language) {
								t.Fatalf("wrong script source: %+v", sym)
							}
						}
						inventory := ids[path+":"+tc.inventory+":Panel"]
						if inventory == "" || inventoryID != "" && inventory != inventoryID {
							t.Fatalf("inventory identity changed: %q -> %q", inventoryID, inventory)
						}
						inventoryID = inventory
						if (ids[path+":function:load"] != "") != semantic {
							t.Fatalf("%s: symbols %v", profile, ids)
						}
						if profile == ProfileSyntaxOnly || !semantic {
							continue
						}
						wantEdge := func(kind, from, to string) RelationRecord {
							t.Helper()
							for _, r := range s.Relations {
								if r.Type == kind && r.FromID == ids[from] && r.ToID == ids[to] {
									return r
								}
							}
							t.Fatalf("%s missing %s %s -> %s, got %+v", profile, kind, from, to, s.Relations)
							return RelationRecord{}
						}
						for _, importer := range []string{"index.ts", "index.js"} {
							wantEdge("IMPORTS", importer, path)
						}
						imported := wantEdge("IMPORTS", path, child)
						if profile == ProfileFull && tc.language != "Vue" && (len(imported.Evidence) != 1 || imported.Evidence[0].FilePath != path || imported.Evidence[0].StartLine != 2) {
							t.Fatalf("wrong import site: %+v", imported)
						}
						wantEdge("IMPORTS", path, "api.ts")
						call := wantEdge("CALLS", path+":function:load", "api.ts:function:fetchRows")
						if call.Resolution != "import_resolved" {
							t.Fatalf("wrong call resolution: %+v", call)
						}
						render := wantEdge("CALLS", path+":component:Panel", child+":component:Child")
						if profile == ProfileFull && (len(render.Evidence) != 1 || render.Evidence[0].Kind != "render_site" || render.Evidence[0].StartLine != 6 || render.Evidence[0].FilePath != path) {
							t.Fatalf("wrong render site: %+v", render)
						}
					}
				})
			}
		})
	}
}

func TestComponentCapabilitiesFollowSelectedEngine(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", t.TempDir())
	caps := Capabilities()
	for _, lang := range []string{"Vue", "Verilog", "Solidity"} {
		if RustComponentLanguage(lang) {
			t.Fatalf("%s must not use Rust component mention filtering", lang)
		}
	}
	for _, lang := range []string{"Svelte", "Astro"} {
		if !RustComponentLanguage(lang) {
			t.Fatalf("%s missing from Rust component mention filtering", lang)
		}
		if slices.Contains(caps.InventoryOnlyLanguages, lang) || !slices.Contains(caps.SemanticLanguages, lang) {
			t.Fatal(lang)
		}
	}
	if _, err := rustEnginePath(); err == nil {
		t.Fatal("invalid worker path must still fail execution")
	}
}

// Extending component import resolution must not change ordinary scripts or Vue.
func TestRustLegacyScriptImportWorkerOrder(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "api.ts", "export default function Program() {}\nexport function execute() {}\n")
	writeFile(t, repo, "more.ts", "export function additional() {}\n")
	const script = "import Program, { execute as run } from './api'\n" +
		"import './api'; import { additional as start } from './more'\n" +
		"import * as tools from './api'\n" +
		"import { execute as normal } from './api'\n" +
		"function launch() { run(); start(); normal(); tools.execute() }\n"
	writeFile(t, repo, "Plain.js", script)
	writeFile(t, repo, "Typed.ts", script)
	writeFile(t, repo, "View.vue", "<script setup lang='ts'>\n"+script+"</script>")
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
		})
	}
}
