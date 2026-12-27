package sem

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func TestVerilogEngineRouting(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "main.v", "module main\nfn main() { println('module chip; endmodule') }\n")
	writeFile(t, repo, "chip.v", "module chip; endmodule\n")
	for _, engine := range []string{"", "rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			rust := engine != "go"
			for _, ext := range []string{".sv", ".SVH", ".vh"} {
				if Supported("chip"+ext) != rust {
					t.Fatalf("unexpected support for %s", ext)
				}
			}
			caps := Capabilities()
			if enabled, present := caps.OptionalLocalOnlyFeatures["rust_verilog"]; enabled != rust || present != rust {
				t.Fatalf("rust_verilog enabled=%v present=%v for %s", enabled, present, engine)
			}
			for _, lang := range []string{"Verilog", "SystemVerilog"} {
				var want []string
				if rust {
					want = []string{"CALLS", "CONSTRUCTS", "CONTAINS", "DEFINES", "EXTENDS", "IMPORTS"}
					if lang == "SystemVerilog" {
						want = append(want, "USES_TYPE")
					}
				}
				if got := caps.RelationSupportByLanguage[lang]; !slices.Equal(got, want) {
					t.Errorf("%s relations = %v, want %v", lang, got, want)
				}
				if slices.Contains(caps.SemanticLanguages, lang) != rust {
					t.Fatalf("incorrect tier for %s", lang)
				}
			}
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
			if err != nil {
				t.Fatal(err)
			}
			if len(snapshot.Symbols) != 2 {
				t.Fatalf("symbols: %#v", snapshot.Symbols)
			}
			for _, s := range snapshot.Symbols {
				if rust && s.FilePath == "chip.v" {
					if s.Language != "Verilog" || s.Kind != "module" || s.Name != "chip" {
						t.Fatalf("incorrect Verilog symbol: %+v", s)
					}
				} else if s.Language != "V" || s.Kind != "document" {
					t.Fatalf("incorrect V inventory: %+v", s)
				}
			}
		})
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(repo, "missing"))
	if !Supported("chip.sv") || !Capabilities().OptionalLocalOnlyFeatures["rust_verilog"] || !slices.Contains(Capabilities().SemanticLanguages, "Verilog") {
		t.Fatal("binary availability changed the selected engine’s HDL capabilities")
	}
}

func TestVerilogUsesSnapshotEngine(t *testing.T) {
	// A worker must not re-read the selector after a scan chose its engine.
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	sc := sourceContext{key: "repo", read: func(string) (string, bool) { return "module chip; endmodule", true }}
	file := readProviderFile(t.Context(), sc, resolveProfile(ProfileFull), defaultMaxParseBytes, 0, "chip.sv", true)
	if file.file == nil || file.language != "SystemVerilog" {
		t.Fatalf("lost scan selection: %+v", file)
	}
}

func TestRustVerilogSnapshot(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("requires Rust companion")
	}
	repo := t.TempDir()
	for _, dir := range []string{"verilog", "systemverilog"} {
		data := filepath.Join("testdata", "langmatrix", dir)
		files, err := os.ReadDir(data)
		if err != nil {
			t.Fatal(err)
		}
		for _, f := range files {
			contents, err := os.ReadFile(filepath.Join(data, f.Name()))
			if err != nil {
				t.Fatal(err)
			}
			writeFile(t, repo, dir+"/"+f.Name(), string(contents))
		}
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		if h := snap.Header.Completeness.Health; h.Status != "ok" || h.SourceFiles != 4 || len(snap.Header.PartialFailures) > 0 {
			t.Fatalf("%s health: %+v failures: %+v", profile, h, snap.Header.PartialFailures)
		}
		names := map[string]string{}
		for _, f := range snap.Files {
			names[f.ID] = f.Path
		}
		for _, s := range snap.Symbols {
			names[s.ID] = s.QualifiedName
		}
		var got []string
		for _, r := range snap.Relations {
			switch r.Type {
			case "IMPORTS", "CONSTRUCTS", "EXTENDS", "CALLS":
				got = append(got, names[r.FromID]+" "+r.Type+" "+names[r.ToID])
			}
		}
		var want []string
		if profile != ProfileSyntaxOnly {
			want = []string{
				"top CONSTRUCTS core", "core IMPORTS verilog/ops.vh", "core CALLS increment",
				"systemverilog/client.sv IMPORTS systemverilog/protocol.svh",
				"bus IMPORTS protocol", "bus.drive CALLS protocol.encode", "bus.drive CALLS protocol.send",
				"Client.value CALLS protocol.encode", "demo CONSTRUCTS bus", "demo CALLS bus.drive",
			}
			if profile == ProfileFull {
				want = append(want, "Client EXTENDS protocol.Base")
			}
		}
		slices.Sort(got)
		slices.Sort(want)
		if !slices.Equal(got, want) {
			t.Errorf("%s relations: got %q want %q", profile, got, want)
		}
	}
}

func TestRustVerilogBodyOverlay(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("requires Rust companion")
	}
	repo, cache := cacheTestRepo(t), t.TempDir()
	write(t, repo, "chip.v", "module chip; function integer size; size = 1; endfunction endmodule\n")
	write(t, repo, "board.sv", `interface bus; endinterface
package types; typedef logic [7:0] bus; endpackage
module packet import types::bus; (input bus value); endmodule
module board((* keep = "true" *) bus link); chip u_chip(); endmodule
module aliases(.External(link)); bus link; endmodule
module hidden(.Data(word)); import types::bus; bus word; endmodule
module wildcard import types::*; (bus value); endmodule
package classes; class bus; endclass endpackage
module class_port import classes::*; (bus value); endmodule
module parameter_port #(parameter type T = int, bus = bit)(bus value); endmodule
module delayed(.External(link)); task setup; endtask : setup (* keep *) bus link; endmodule
module resumed(.External(link), direct);
  initial begin : setup
    typedef logic bus;
    bus link;
  end : setup
  bus direct;
  module Child; endmodule : Child
  bus link;
endmodule
module checked;
  function bit valid(); return 1; endfunction
  property p; not valid(); endproperty
endmodule
`)
	ancestorTestCommit(t, repo, "board")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	// Edit a function body. The cached board must still instantiate its module.
	write(t, repo, "chip.v", "module chip; function integer size; size = 2; endfunction endmodule\n")
	snap, _ := overlayCompare(t, repo, cache, opts, 1)
	if !hasRelationByLastSegment(snap.Relations, "CONSTRUCTS", "board", "chip") {
		t.Fatal("missing instantiation from cached board")
	}
	if !hasRelationByLastSegment(snap.Relations, "CALLS", "checked", "checked.valid") {
		t.Fatal("cached assertion lost its call to valid")
	}
	if !hasRelationByLastSegment(snap.Relations, "USES_TYPE", "board.link", "bus") {
		t.Fatal("missing interface binding from cached port")
	}
	if hasRelationByLastSegment(snap.Relations, "USES_TYPE", "packet.value", "bus") {
		t.Fatal("cached port bound an imported data type to an unrelated interface")
	}
	if !hasRelationByLastSegment(snap.Relations, "USES_TYPE", "aliases.External", "bus") {
		t.Fatal("cached alias lost its interface binding")
	}
	if !hasRelationByLastSegment(snap.Relations, "USES_TYPE", "delayed.External", "bus") {
		t.Fatal("cached alias after a labeled task lost its interface binding")
	}
	for _, port := range []string{"resumed.direct", "resumed.External"} {
		if !hasRelationByLastSegment(snap.Relations, "USES_TYPE", port, "bus") {
			t.Fatalf("cached port %s lost its binding after a block or nested module", port)
		}
	}
	for _, port := range []string{"hidden.Data", "wildcard.value", "class_port.value", "parameter_port.value"} {
		if hasRelationByLastSegment(snap.Relations, "USES_TYPE", port, "bus") {
			t.Fatalf("cached port %s ignored a visible data type", port)
		}
	}
}
