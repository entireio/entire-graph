package sem

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

const vueResolutionRoot = "testdata/vue-resolution"

func TestVueJSResolution(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, vueResolutionRoot, repo)
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	labels := map[string]string{}
	for _, f := range snapshot.Files {
		labels[f.ID] = f.Path
	}
	for _, s := range snapshot.Symbols {
		labels[s.ID] = s.FilePath + "#" + s.Name
	}
	edges := map[string]bool{}
	routes := map[string]bool{}
	for _, r := range snapshot.Relations {
		to := labels[r.ToID]
		if to == "" {
			to = r.ToID
		}
		edge := labels[r.FromID] + " " + r.Type + " " + to
		edges[edge] = true
		if r.Type == "HANDLES_ROUTE" {
			routes[edge] = true
		}
		if r.Type == "IMPORTS" && to == "external:import:name" {
			t.Error("dynamic specifier was guessed")
		}
	}
	for _, edge := range []string{
		"src/store.js IMPORTS src/api/index.js",
		"src/anonymous/use.js#direct CALLS src/anonymous/loader.js#loader",
		"src/anonymous/use.js#alias CALLS src/anonymous/loader.js#loader",
		"src/anonymous/use.js#viaBarrel CALLS src/anonymous/loader.js#loader",
		"src/anonymous/use.js#viaNamedBarrel CALLS src/anonymous/fetch-page.worker.ts#fetch-page",
		"src/server-registration.js#read HANDLES_ROUTE external:route:/service-health",
		"src/server-registration.js#replace HANDLES_ROUTE external:route:/replace",
		"src/server-registration.js#create HANDLES_ROUTE external:route:/create",
		"src/server-registration.js#update HANDLES_ROUTE external:route:/update",
		"src/default-client.js#direct CALLS src/default-list.js#load",
		"src/default-client.js#currentES CALLS src/masked-export.js#load",
		"src/default-client.js#currentCommon CALLS src/common-load.js#load",
		"src/default-client.js#currentProperty CALLS src/common-property.js#pick",
		"src/default-client.js#throughCommonBarrel CALLS src/common-load.js#load",
		"src/default-client.js#viaBarrel CALLS src/default-list.js#load",
		"src/default-client.js#directArrow CALLS src/default-arrow.js#helper",
		"src/default-client.js#viaNamedBarrel CALLS src/default-arrow.js#helper",
		"src/edit.js#edit CALLS src/persist.js#saveDraft",
		"src/edit.js#edit CALLS src/persist.js#sendDraft",
		"src/namespace.ts#run CALLS src/namespace.ts#load",
		"src/closure.ts#run CALLS src/closure.ts#load",
		"src/closure.ts#outside CALLS src/remote.ts#remote",
		"src/scoped.js#inside CALLS src/scoped.js#load",
		"src/scoped.js#outside CALLS src/overlap.js#load",
		"src/scoped.js#request CALLS src/overlap.js#run",
		"src/scoped.js#named CALLS src/overlap.js#helper",
		"src/explicit.ts IMPORTS src/sibling.ts",
		"src/explicit.ts IMPORTS src/Wrapper.vue",
		"src/consumer.js#loadStuff CALLS src/loader.js#fetchConfig",
		"src/consumer.js#install HANDLES_ROUTE external:route:/register",
		"src/consumer.js#registerLocal HANDLES_ROUTE external:route:/shadow-health",
		"src/renamed.js#registerAlias HANDLES_ROUTE external:route:/alias",
		"src/renamed.js#throughBarrel CALLS src/named.js#load",
		"src/store.js#fetchOne CALLS src/api/index.js#fetchOne",
		"src/store.js#fetchAll CALLS src/api/index.js#fetchAll",
		"src/store.js#hydrate CALLS src/store.js#state",
		"src/store.js#handle HANDLES_ROUTE external:route:/health",
		"src/store.js#register HANDLES_ROUTE external:route:/server",
		"src/usePages.ts#next CALLS src/usePages.ts#goTo",
		"src/usePages.ts IMPORTS src/Dialog.vue",
		"src/Pane.vue IMPORTS src/Dialog.vue",
		"src/Pane.vue#open CALLS src/api/index.js#fetchOne",
		"src/Options.vue IMPORTS src/Dialog.vue",
	} {
		if !edges[edge] {
			t.Errorf("missing %s", edge)
		}
		delete(routes, edge)
	}
	for edge := range routes {
		t.Errorf("unexpected route %s", edge)
	}
	for _, edge := range []string{
		"src/store.js#shadowed CALLS src/api/index.js#shadowed",
		"src/default-client.js#currentES CALLS src/masked-export.js#legacy",
		"src/default-client.js#currentES CALLS src/masked-export.js#pretend",
		"src/default-client.js#currentCommon CALLS src/common-load.js#legacy",
		"src/default-client.js#currentProperty CALLS src/common-property.js#legacy",
		"src/default-client.js#throughCommonBarrel CALLS src/default-arrow.js#helper",
		"src/namespace.ts#run CALLS src/remote.ts#remote",
		"src/closure.ts#run CALLS src/remote.ts#remote",
		"src/closure.ts#outside CALLS src/closure.ts#load",
		"src/scoped.js#inside CALLS src/overlap.js#load",
		"src/scoped.js#outside CALLS src/scoped.js#load",
		"src/scoped.js#request CALLS src/overlap.js#helper",
		"src/scoped.js#named CALLS src/overlap.js#run",
		"src/store.js#unused CALLS src/api/index.js#unused",
		"src/store.js#update CALLS src/store.js#state",
		"src/usePages.ts#unrelated CALLS src/usePages.ts#goTo",
	} {
		if edges[edge] {
			t.Errorf("unexpected %s", edge)
		}
	}

	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			opts.Profile = profile
			assertSnapshotWorkerOrder(t, repo, opts)
			assertRustSnapshotParity(t, repo, opts,
				barrel("src/barrel.ts", "src/typed.ts"),
				barrel("src/barrel.ts", "src/named.js"),
				barrel("src/default-barrel.js", "src/default-list.js"),
				barrel("src/default-barrel.js", "src/default-arrow.js"),
				barrel("src/default-barrel.js", "src/common-load.js"),
				barrel("src/anonymous/bridge.js", "src/anonymous/loader.js"),
				barrel("src/anonymous/bridge.js", "src/anonymous/fetch-page.worker.ts"),
			)
		})
	}
}

func TestVueAsyncBindings(t *testing.T) {
	for _, tc := range []struct{ file, local, spec string }{
		{"src/Pane.vue", "LazyDialog", "@/Dialog.vue"},
		{"src/Options.vue", "Popup", "./Dialog.vue"},
	} {
		read := func(path string) (string, bool) {
			body, err := os.ReadFile(filepath.Join(vueResolutionRoot, path))
			return string(body), err == nil
		}
		content, _ := read(tc.file)
		files := []FileRecord{{Path: "src/Dialog.vue"}, {Path: tc.file}}
		resolver := buildManifestImportResolver(files, read, nil)
		resolved := resolvedImportedNameModules(tc.file, importedJavaScriptNames(content), resolver, map[string]bool{"src/Dialog.vue": true}, read)
		got := resolved[tc.local]
		if !slices.Contains(got, tc.spec) || !slices.Contains(got, resolvedImportPathPrefix+"src/Dialog.vue") {
			t.Errorf("%s: %s = %q", tc.file, tc.local, got)
		}
	}
}

// Compare complete streams from the same inputs, including evidence,
// diagnostics, ordering and records outside the corpus manifest.
func TestVueCorpusWorkerOrder(t *testing.T) {
	for _, app := range vueCorpusApps {
		repo := t.TempDir()
		copyFixtureTree(t, filepath.Join(vueCorpusRoot, app), repo)
		for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
			t.Run(app+"/"+string(profile), func(t *testing.T) {
				assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
			})
		}
	}
}

// Explicit re-exports carry the original member spelling past each
// intermediary. A private declaration there belongs only to local callers.
func TestVueJSReexportTargets(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, "testdata/vue-reexports", repo)
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
			assertSnapshotWorkerOrder(t, repo, opts)
			assertRustSnapshotParity(t, repo, opts,
				barrel("bridge.js", "loader.js"),
				barrel("bridge.js", "star.js"),
				barrel("another.js", "bridge.js"),
				barrel("star.js", "loader.js"),
			)
			if profile == ProfileSyntaxOnly {
				return
			}
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
			if err != nil {
				t.Fatal(err)
			}
			labels := map[string]string{}
			for _, f := range snapshot.Files {
				labels[f.ID] = f.Path
			}
			for _, s := range snapshot.Symbols {
				labels[s.ID] = s.FilePath + "#" + s.Name
			}
			want := map[string]string{
				"main.js#direct":   "loader.js#load",
				"main.js#same":     "loader.js#store",
				"main.js#via":      "loader.js#load",
				"main.js#renamed":  "loader.js#store",
				"main.js#wildcard": "loader.js#read",
				"bridge.js#own":    "bridge.js#load",
			}
			imports := map[string]bool{"bridge.js": true, "another.js": true}
			for _, r := range snapshot.Relations {
				from, to := labels[r.FromID], labels[r.ToID]
				switch r.Type {
				case "IMPORTS":
					if from == "main.js" {
						if !imports[to] {
							t.Errorf("unexpected direct import %s", to)
						}
						delete(imports, to)
					}
				case "CALLS":
					if want[from] != to || r.Resolution == "name_only" {
						t.Errorf("unexpected %s CALLS %s (%s)", from, to, r.Resolution)
					}
					delete(want, from)
				case "ASYNC_CALLS":
					if from != "main.js#via" || to != "loader.js#load" {
						t.Errorf("unexpected %s ASYNC_CALLS %s", from, to)
					}
				}
			}
			if len(want) > 0 || len(imports) > 0 {
				t.Errorf("missing calls %v, missing direct imports %v", want, imports)
			}
		})
	}
}

func TestVueJSDefaultCallBindings(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "Widget.js", "export function Widget() {}\nexport default memo(Widget)\n")
	write(t, repo, "consumer.js", "import Widget from './Widget'\nexport function render() { Widget() }\nWidget()\n")
	write(t, repo, "common.js", "module.exports = function load() { return 1 }\n")
	write(t, repo, "use.js", "import start from './common'\nexport function execute() { start() }\n")

	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
			assertSnapshotWorkerOrder(t, repo, opts)
			if profile == ProfileSyntaxOnly {
				return
			}
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
			if err != nil {
				t.Fatal(err)
			}
			paths := map[string]string{}
			for _, f := range snapshot.Files {
				paths[f.ID] = f.Path
			}
			for _, s := range snapshot.Symbols {
				paths[s.ID] = s.FilePath
			}
			found := false
			for _, r := range snapshot.Relations {
				if r.Type != "CALLS" {
					continue
				}
				if paths[r.FromID] == "consumer.js" && paths[r.ToID] == "Widget.js" {
					t.Errorf("unknown default resolved to named export: %s", r.ToID)
				}
				if paths[r.FromID] == "use.js" && paths[r.ToID] == "common.js" {
					found = true
				}
			}
			if !found {
				t.Error("missing call to named CommonJS function")
			}
		})
	}
}
