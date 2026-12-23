package cli

import (
	"bytes"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestInventoryMentionDisclosure(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Header: sem.SnapshotHeader{Commit: "committed", LanguageTiers: map[string]string{
			"Svelte": "inventory-only", "Markdown": "inventory-only", "TypeScript": "semantic",
		}},
		Files: []sem.FileRecord{
			{Path: "src/Card.svelte", Language: "Svelte"},
			{Path: "src/Other.svelte", Language: "Svelte"},
			{Path: "README.md", Language: "Markdown"},
			{Path: "src/format.ts", Language: "TypeScript"},
			{Path: "src/Badge.vue", Language: "Vue"},
			{Path: "src/Plain.vue", Language: "Vue"},
		},
	}
	source := map[string][]string{
		"src/Card.svelte":  {"<script>", "  import { formatDue } from './format'", "</script>"},
		"src/Other.svelte": {"<p>{formatDueDate(task)}</p>"}, // a longer name is not a mention
		"README.md":        {"Call formatDue to render a date."},
		"src/format.ts":    {"export function formatDue() {}"},
		// Calls in a template are not modelled: this one counts.
		"src/Badge.vue": {"<template>", "  <span>{{ formatDue(due) }}</span>", "</template>", "", "<script setup>", "import { formatDue } from './format'", "</script>"},
		// A script mention is modelled already: this one does not.
		"src/Plain.vue": {"<template>", "  <span>{{ due }}</span>", "</template>", "", "<script setup>", "import { formatDue } from './format'", "formatDue(due)", "</script>"},
	}
	for i, file := range snapshot.Files {
		snapshot.Files[i].Bytes = len(strings.Join(source[file.Path], "\n"))
	}
	read := func(path string) ([]string, bool) {
		lines, ok := source[path]
		return lines, ok
	}

	warning, ok := inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: "formatDue", Language: "TypeScript"}, read)
	if !ok {
		t.Fatal("expected a disclosure for a TypeScript function mentioned in a Svelte file")
	}
	if warning.Code != inventoryMentionDisclosureCode || warning.Detail != "files: src/Badge.vue, src/Card.svelte" {
		t.Fatalf("warning = %+v", warning)
	}
	if !strings.Contains(warning.EffectOnCompleteness, "2 files (Svelte, Vue template) mention formatDue,") {
		t.Fatalf("effect = %q", warning.EffectOnCompleteness)
	}
	single, ok := inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: "formatDueDate", Language: "TypeScript"}, read)
	if !ok || !strings.Contains(single.EffectOnCompleteness, "1 file (Svelte) mentions formatDueDate,") {
		t.Fatalf("single-file wording = %q", single.EffectOnCompleteness)
	}
	if _, ok := inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: "formatDue", Language: "Go"}, read); ok {
		t.Fatal("a Go function cannot be called from a Svelte file")
	}
	warnings := withInventoryMentionDisclosure(nil, snapshot, neighborEndpoint{Name: "formatDue", Language: "TypeScript"}, read)
	if len(snapshotWarnings(warnings)) != 0 {
		t.Fatal("the query-scoped disclosure must not count as a snapshot diagnostic")
	}

	// A byte budget that runs out after the first mention stops the scan and
	// says so.
	defer func(limit int) { inventoryMentionMaxBytes = limit }(inventoryMentionMaxBytes)
	inventoryMentionMaxBytes = len(strings.Join(source["src/Badge.vue"], "\n"))
	warning, ok = inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: "formatDue", Language: "TypeScript"}, read)
	if !ok || !strings.HasPrefix(warning.Detail, "files: src/Badge.vue;") || !strings.Contains(warning.Detail, "scan stopped after 1 file") {
		t.Fatalf("truncated warning = %+v (ok=%v)", warning, ok)
	}
}

// A TypeScript helper called only from a Svelte component: impact and neighbors
// report no callers, and must say which unparsed file may hold them.
func TestInventoryMentionDisclosureReachesImpactAndNeighbors(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Inventory Mention Test")
	git(t, repo, "config", "user.email", "inventory-mention@example.invalid")
	write(t, repo, "src/format.ts", "export function formatDue(date: string): string {\n  return date\n}\n")
	write(t, repo, "src/Card.svelte", "<script>\n  import { formatDue } from './format'\n  export let due\n</script>\n\n<p>{formatDue(due)}</p>\n")
	write(t, repo, "src/Badge.vue", "<template><span>{{ formatDue(due) }}</span></template><script setup>\nimport { formatDue } from './format'\ndefineProps(['due'])\n</script>\n")
	git(t, repo, "add", "-A")
	git(t, repo, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "base")

	cacheDir := t.TempDir()
	run := func(args ...string) string {
		t.Helper()
		var stdout, stderr bytes.Buffer
		err := Run(t.Context(), Options{
			Version: "test-version",
			Env:     EntireEnv{RepoRoot: repo, PluginDataDir: cacheDir},
			Stdout:  &stdout,
			Stderr:  &stderr,
		}, args)
		if err != nil {
			t.Fatalf("%v: %v\n%s", args, err, stderr.String())
		}
		return stdout.String()
	}

	for _, testCase := range []struct {
		name string
		args []string
		want string
	}{
		{"impact text", []string{"impact", "--repo", repo, "--symbol", "formatDue"}, "Scan for unmodelled mentions (possible missing callers): files: src/Badge.vue, src/Card.svelte"},
		{"neighbors json", []string{"neighbors", "--repo", repo, "--symbol", "formatDue", "--direction", "in", "--format", "json"}, inventoryMentionDisclosureCode},
		{"neighbors agent", []string{"neighbors", "--repo", repo, "--symbol", "formatDue", "--direction", "in", "--format", "agent"}, "Scan for unmodelled mentions"},
	} {
		t.Run(testCase.name, func(t *testing.T) {
			if out := run(testCase.args...); !strings.Contains(out, testCase.want) {
				t.Fatalf("output lacks %q:\n%s", testCase.want, out)
			}
		})
	}
}

func TestInventoryMentionReadBudgetIncludesScriptOnlyFiles(t *testing.T) {
	source := "<script setup>const x = 1</script>"
	snapshot := sem.ProviderSnapshot{Header: sem.SnapshotHeader{Commit: "committed"}, Files: []sem.FileRecord{
		{Path: "a.vue", Language: "Vue", Bytes: len(source)},
		{Path: "b.vue", Language: "Vue", Bytes: len(source)},
	}}
	saved := inventoryMentionMaxBytes
	inventoryMentionMaxBytes = len(source) + 1
	t.Cleanup(func() { inventoryMentionMaxBytes = saved })
	reads := 0
	_, _ = inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: "x", Language: "Vue"}, func(path string) ([]string, bool) {
		reads++
		return []string{source}, true
	})
	if reads != 1 {
		t.Fatalf("read %d files when only one fits the byte budget", reads)
	}
	// The same snapshot metadata cannot bound a later worktree read.
	snapshot.Header.Commit = ""
	_, _ = inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: "x", Language: "Vue"}, func(string) ([]string, bool) {
		t.Fatal("started a mutable read without room for the per-file ceiling")
		return nil, false
	})

}

func TestInventoryMentionIgnoresScriptSharingTemplateLine(t *testing.T) {
	content := "<template><template v-if='ok'>{{ show }}</template></template><script setup>const hide = 1</script>"
	snapshot := sem.ProviderSnapshot{Files: []sem.FileRecord{{Path: "app.vue", Language: "Vue", Bytes: len(content)}}}
	for _, name := range []string{"show", "hide"} {
		_, found := inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: name, Language: "Vue"}, func(string) ([]string, bool) {
			return []string{content}, true
		})
		if found != (name == "show") {
			t.Errorf("template mention of %s = %v", name, found)
		}
	}
}

func TestInventoryMentionIncompleteScanWithoutHits(t *testing.T) {
	snapshot := sem.ProviderSnapshot{Header: sem.SnapshotHeader{Commit: "committed"}, Files: []sem.FileRecord{
		{Path: "huge.vue", Language: "Vue", Bytes: callSiteMaxFileBytes + 1},
		{Path: "other.vue", Language: "Vue"},
	}}
	warning, ok := inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: "save", Language: "Vue"}, func(path string) ([]string, bool) {
		if path != "other.vue" {
			t.Fatalf("read oversized file %q", path)
		}
		return []string{"<template/>"}, true
	})
	note := inventoryMentionNote([]sem.ProviderWarning{warning})
	if !ok || !strings.Contains(note, "skipped 1 oversized or unreadable file") || strings.Contains(note, "files:") {
		t.Fatalf("incomplete scan note = %q", note)
	}
}

func TestInventoryMentionUnsupportedVueScript(t *testing.T) {
	repo := t.TempDir()
	source := "<template><div/></template><script lang='coffee'>save item</script>"
	write(t, repo, "Card.vue", source)
	snapshot, err := sem.BuildProviderSnapshotWithOptions(t.Context(), repo, "test", sem.ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	warning, ok := inventoryMentionDisclosure(snapshot, neighborEndpoint{Name: "save", Language: "TypeScript"}, func(path string) ([]string, bool) {
		return []string{source}, true
	})
	if !ok || warning.Detail != "files: Card.vue" || !strings.Contains(warning.EffectOnCompleteness, "(Vue) mentions save") {
		t.Fatalf("unsupported script: %+v", warning)
	}
}

func TestInventoryMentionSemanticComponentTemplates(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Header: sem.SnapshotHeader{Commit: "committed", LanguageTiers: map[string]string{
			"Svelte": "semantic", "Astro": "semantic", "HTML": "inventory-only",
		}},
		Files: []sem.FileRecord{
			{Path: "Only.svelte", Language: "Svelte"},
			{Path: "Only.astro", Language: "Astro"},
			{Path: "Both.svelte", Language: "Svelte"},
			{Path: "Both.astro", Language: "Astro"},
			{Path: "Other.html", Language: "HTML"},
		},
	}
	sources := map[string]string{
		"Only.svelte": "<script module>render()</script><script lang='ts' generics='T extends Record<string, unknown>'>render()</script><p/>",
		"Only.astro":  "---\r\nrender()\r\n---\r\n<p/>",
		"Both.svelte": "<script>render()</script><p>{render()}</p>",
		"Both.astro":  "---\nrender()\n---\n<div>{render()}</div>",
		"Other.html":  "<div onclick='render()'/>",
	}
	read := func(path string) ([]string, bool) { return strings.Split(sources[path], "\n"), true }
	focus := neighborEndpoint{Name: "render", Language: "TypeScript"}
	warning, ok := inventoryMentionDisclosure(snapshot, focus, read)
	if !ok || warning.Detail != "files: Both.astro, Both.svelte, Other.html" || !strings.Contains(warning.EffectOnCompleteness, "3 files (Astro template, HTML, Svelte template) mention render, but calls written there are not in the graph") {
		t.Fatalf("mixed mentions: %+v", warning)
	}
	snapshot.Files = snapshot.Files[:2]
	if warning, found := inventoryMentionDisclosure(snapshot, focus, read); found {
		t.Fatalf("script-only mentions: %+v", warning)
	}

	snapshot.Files = snapshot.Files[:1]
	for _, source := range []string{
		"<svelte:head><script>render()</script></svelte:head>",
		"<script>setup()</script><div><script>render()</script></div>",
		"{#if active}<script>render()</script>{/if}",
		`<script type="application/ld+json">{"render":true}</script>`,
		"<script type='text/plain'>render()</script>",
		"<script lang='coffee'>render item</script>",
	} {
		sources["Only.svelte"] = source
		if warning, found := inventoryMentionDisclosure(snapshot, focus, read); !found || warning.Detail != "files: Only.svelte" {
			t.Errorf("skipped script in %q: %+v", source, warning)
		}
	}
	sources["Only.svelte"] = "<script>render()</script><p>{"
	snapshot.Header.PartialFailures = []sem.PartialFailure{{FilePath: "Only.svelte", Code: "E_PARSE_ERROR"}}
	if warning, found := inventoryMentionDisclosure(snapshot, focus, read); !found || warning.Detail != "files: Only.svelte" {
		t.Fatalf("discarded script in malformed component: %+v", warning)
	}
}

func TestInventoryMentionSemanticComponentFocus(t *testing.T) {
	for _, tc := range []struct {
		language, path, script string
	}{
		{"Svelte", "Editor.svelte", "<script>function save() {}</script>"},
		{"Astro", "Editor.astro", "---\nfunction save() {}\n---\n"},
	} {
		t.Run(tc.language, func(t *testing.T) {
			snapshot := sem.ProviderSnapshot{
				Header: sem.SnapshotHeader{Commit: "committed", LanguageTiers: map[string]string{tc.language: "semantic"}},
				Files:  []sem.FileRecord{{Language: tc.language, Path: tc.path}},
			}
			focus := endpointForSymbol(sem.SymbolRecord{Name: "save", Kind: "function", Language: tc.language, FilePath: tc.path})
			source := tc.script
			read := func(string) ([]string, bool) { return strings.Split(source, "\n"), true }
			if warning, found := inventoryMentionDisclosure(snapshot, focus, read); found {
				t.Fatalf("declaration alone triggered warning: %+v", warning)
			}
			source += "<button onclick={save()}>Save</button>"
			if warning, found := inventoryMentionDisclosure(snapshot, focus, read); !found || warning.Detail != "files: "+tc.path {
				t.Errorf("template caller not disclosed: %+v", warning)
			}
			component := focus
			component.Kind = "component"
			if warning, found := inventoryMentionDisclosure(snapshot, component, read); found {
				t.Errorf("component inventory triggered warning: %+v", warning)
			}
			snapshot.Header.LanguageTiers[tc.language] = "inventory-only"
			if warning, found := inventoryMentionDisclosure(snapshot, focus, read); found {
				t.Errorf("inventory-only focus triggered warning: %+v", warning)
			}
		})
	}
}
