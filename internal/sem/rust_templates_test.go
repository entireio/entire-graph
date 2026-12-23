package sem

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestTemplateSelectionWithoutCompanion(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing"))
	for _, engine := range []string{"", "rust", "go"} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		rust := engine != "go"
		if RustEngineEnabled() != rust || Supported("view.cshtml") != rust || Supported("home.liquid") != rust ||
			InventoryOnlyLanguage("Razor") == rust || InventoryOnlyLanguage("Blade") == rust {
			t.Fatalf("missing companion changed template routing for engine %q", engine)
		}
		caps := Capabilities()
		for _, language := range []string{"Razor", "Blade", "Liquid"} {
			if slices.Contains(caps.SemanticLanguages, language) != rust {
				t.Fatalf("unexpected %s tier for engine %q", language, engine)
			}
		}
		if _, err := rustEnginePath(); (err != nil) != rust {
			t.Fatalf("engine %q: unexpected missing worker result %v", engine, err)
		}
	}
}

func TestTemplateRoutingIsIndependentOfCompanionPath(t *testing.T) {
	binary := filepath.Join(t.TempDir(), "test-companion")
	if err := os.WriteFile(binary, []byte("validation only"), 0o700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", binary)
	if !Supported("file.cshtml") || InventoryOnlyLanguage("Blade") {
		t.Fatal("Rust template routing unavailable with a configured binary")
	}
	if err := os.Remove(binary); err != nil {
		t.Fatal(err)
	}
	if !Supported("file.cshtml") || InventoryOnlyLanguage("Blade") {
		t.Fatal("removing the binary changed template routing")
	}
	if !slices.Contains(Capabilities().SemanticLanguages, "Blade") || !Supported("file.cshtml") || InventoryOnlyLanguage("Blade") {
		t.Fatal("capabilities or routing changed after losing the companion")
	}
	if _, err := rustEnginePath(); err == nil {
		t.Fatal("execution must reject a missing companion")
	}
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", exe)
	if path, err := rustEnginePath(); err != nil || path != exe {
		t.Fatalf("execution did not use the new binary path: path=%q err=%v", path, err)
	}
	if !Supported("file.cshtml") || InventoryOnlyLanguage("Blade") {
		t.Fatal("changing the binary changed template routing")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	if Supported("file.cshtml") || !InventoryOnlyLanguage("Blade") {
		t.Fatal("Go inherited template routing from Rust")
	}
}

// Pin the Go inventory contract separately from the Rust graph. The retained
// document IDs let existing references survive promotion to semantic support.
func TestTemplateEngineContracts(t *testing.T) {
	repo := t.TempDir()
	for path, src := range map[string]string{
		"Home.razor":                "@inject Store Cart\n<Card />\n@code { void Save() { Cart.Update(); } }\n",
		"Card.razor":                "<div>Card</div>",
		"Page.cshtml":               "@using App\n@model App.Customer\n@functions { void Show() {} }\n",
		"Store.cs":                  "namespace App { class Store { public void Update() {} } class Customer {} }\n",
		"views/home.blade.php":      "@include('part')",
		"views/part.blade.php":      "<div>Part</div>",
		"views/card.dark.blade.php": "<div>Dark card</div>",
		"templates/home.liquid":     "{% render 'card' %}",
		"snippets/card.liquid":      "Card",
	} {
		writeFile(t, repo, path, src)
	}
	for _, engine := range []string{"", "rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			rust := engine != "go"
			caps := Capabilities()
			for _, language := range []string{"Razor", "Blade", "Liquid"} {
				if slices.Contains(caps.SemanticLanguages, language) != rust ||
					slices.Contains(caps.InventoryOnlyLanguages, language) != (!rust && language != "Liquid") ||
					slices.Contains(caps.RelationSupportByLanguage[language], "CALLS") != rust {
					t.Fatalf("%s template tier mismatch for %s", engine, language)
				}
			}
			for _, ext := range []string{".liquid", ".cshtml"} {
				if Supported("file"+ext) != rust || slices.Contains(caps.SupportedFileExtensions, ext) != rust {
					t.Fatalf("wrong support for %s", ext)
				}
			}
			snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
			if err != nil {
				t.Fatal(err)
			}
			header := snap.Header
			if len(header.PartialFailures) != 0 || header.Completeness.Health.Status != "ok" {
				t.Fatalf("health %+v failures %+v", header.Completeness.Health, header.PartialFailures)
			}
			var ids []string
			for _, s := range snap.Symbols {
				ids = append(ids, strings.TrimPrefix(s.ID, header.RepoKey+":"))
			}
			for _, id := range []string{"Razor:Home.razor:document:Home", "Blade:views/home.blade.php:document:home.blade"} {
				if !slices.Contains(ids, id) {
					t.Errorf("missing %s in %v", id, ids)
				}
			}
			// The display name may contain dots. Its compound ID remains
			// anchored to the inventory document across engine changes.
			wantName := "blade"
			if rust {
				wantName = "card.dark"
			}
			if !slices.ContainsFunc(snap.Symbols, func(s SymbolRecord) bool {
				return s.Name == wantName && strings.HasSuffix(s.ID, ":Blade:views/card.dark.blade.php:document:card.dark.blade")
			}) {
				t.Errorf("missing dotted Blade document with short name %q", wantName)
			}
			for _, id := range []string{"Razor:Home.razor:method:Home.Save", "Razor:Page.cshtml:method:Page.Show", "Liquid:templates/home.liquid:document:home"} {
				if slices.Contains(ids, id) != rust {
					t.Errorf("unexpected %s support for %s in %v", engine, id, ids)
				}
			}
			for _, edge := range []struct{ kind, from, to string }{
				{"CALLS", ":document:Home", ":document:Card"},
				{"CALLS", ":method:Home.Save", ":method:Store.Update"},
				{"IMPORTS", ":file:Page.cshtml", ":file:Store.cs"},
				{"USES_TYPE", ":document:Page", ":class:Customer"},
				{"USES_TYPE", ":document:Home", ":class:Store"},
				{"CALLS", ":document:home.blade", ":document:part.blade"},
				{"CALLS", ":document:home", ":document:card"},
			} {
				found := slices.ContainsFunc(snap.Relations, func(r RelationRecord) bool {
					return r.Type == edge.kind && strings.HasSuffix(r.FromID, edge.from) && strings.HasSuffix(r.ToID, edge.to)
				})
				if found != rust {
					t.Errorf("edge %+v present=%v in %s: %v", edge, found, engine, snap.Relations)
				}
			}
		})
	}
}
