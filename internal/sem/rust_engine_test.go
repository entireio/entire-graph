package sem

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestEngineSelection(t *testing.T) {
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, test := range []struct {
		engine, binary, want string
		invalid              bool
	}{
		{"", exe, exe, false},
		{"", "relative", "", true},
		{"go", "ignored", "", false},
		{"other", exe, "", true},
		{"rust", "./standalone-graph", "", true},
		{"rust", t.TempDir(), "", true},
		{"rust", filepath.Join(t.TempDir(), "missing"), "", true},
		{"rust", exe, exe, false},
	} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", test.engine)
		t.Setenv("ENTIRE_GRAPH_RUST_BINARY", test.binary)
		// Routing and reporting require no subprocess. Exercise both engines
		// and invalid companions on every host, even without a Rust build.
		wantRust := test.engine == "" || test.engine == "rust"
		caps := Capabilities()
		if RustEngineEnabled() != wantRust ||
			Supported("go.mod") != wantRust ||
			slices.Contains(caps.InventoryOnlyLanguages, "Go Module") != wantRust ||
			Supported("guide.MDX") != wantRust ||
			!Supported("guide.md") ||
			slices.Contains(caps.SupportedFileExtensions, ".mdx") != wantRust ||
			slices.Contains(caps.SemanticLanguages, "Markdown") != wantRust ||
			slices.Contains(caps.InventoryOnlyLanguages, "Markdown") == wantRust ||
			slices.Contains(caps.RelationSupportByLanguage["Markdown"], "X-ENTIRE:REFERENCES") != wantRust ||
			caps.OptionalLocalOnlyFeatures["rust_markdown_section_identities"] != wantRust {
			t.Errorf("engine %q companion %q: expected Rust routing enabled=%t", test.engine, test.binary, wantRust)
		}
		got, err := rustEnginePath()
		if got != test.want || (err != nil) != test.invalid {
			t.Errorf("engine %q companion %q resolved to %q, err=%v", test.engine, test.binary, got, err)
		}
	}
}

// A corrupt or mismatched companion cannot turn a partial graph into a
// successful summary, including when the file count happens to be zero.
func TestRustProviderInvalidResponses(t *testing.T) {
	for _, input := range []string{
		"", "[1,0]", "[2,1]", "[2,0]", "[2,0] null",
		`[2,0] {"record_type":"relation"}`,
		`[2,0] {"record_type":"flow_end","flow_file":1}`,
		`[2,0] {"record_type":"flow","type":"DATA_FLOWS"}`,
		`[2,0] {"record_type":"done"}`,
		`[2,0] {"record_type":"done","warnings":[],"failures":[]} true`,
	} {
		p := &rustProvider{decoder: json.NewDecoder(strings.NewReader(input))}
		if err := p.files(t.Context(), func(providerFileResult) error { t.Fatal("unexpected file"); return nil }); err == nil {
			if _, err := p.relations(t.Context(), func(RelationRecord) error { t.Fatal("unexpected relation"); return nil }); err == nil {
				t.Errorf("accepted corrupt stream %q", input)
			}
		}
	}
}

func TestRustCommandIsStdioOnly(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", binary)
	t.Setenv("GIT_CONFIG_COUNT", "9")
	t.Setenv("SAMPLE_SECRET", "private")
	for changes, want := range map[bool]string{false: "--provider-v2", true: "--parse-v2"} {
		cmd := rustCommand(t.Context(), binary, changes)
		if cmd.Path != binary || len(cmd.Args) != 2 || cmd.Args[1] != want {
			t.Fatalf("unexpected worker command %v", cmd.Args)
		}
		if got := strings.Join(cmd.Env, "\n"); got != "GIT_NO_LAZY_FETCH=1\nGIT_ALLOW_PROTOCOL=\nGIT_TERMINAL_PROMPT=0" {
			t.Fatal("unexpected worker environment")
		}
	}
}
