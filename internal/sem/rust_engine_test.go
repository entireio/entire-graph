package sem

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestRustSourceExtensions(t *testing.T) {
	oldDigest, oldCompanion := releaseDigest, releaseCompanion
	t.Cleanup(func() { releaseDigest, releaseCompanion = oldDigest, oldCompanion })
	releaseDigest = []byte("release")
	releaseCompanion = func() (string, error) {
		t.Fatal("extension discovery tried to install the release companion")
		return "", nil
	}
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, binary := range []string{"", exe, filepath.Join(t.TempDir(), "missing"), "./standalone-graph"} {
		t.Setenv("ENTIRE_GRAPH_RUST_BINARY", binary)
		reported := Capabilities().SupportedFileExtensions
		for ext, want := range map[string]string{".mjs": "JavaScript", ".cjs": "JavaScript", ".mts": "TypeScript", ".cts": "TypeScript", ".pyi": "Python"} {
			spec, ok := languageForPath("example" + ext)
			if !ok || spec.language != want || ok != slices.Contains(reported, ext) {
				t.Errorf("companion %q routing %s: language=%q supported=%t", binary, ext, spec.language, ok)
			}
		}
	}
}

func TestEngineDialectRouting(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", "unavailable")
	caps := Capabilities()
	for _, tc := range []struct {
		ext, language string
	}{
		{".luau", "Lua"},
		{".ets", "TypeScript"},
		{".cu", "C++"},
		{".cuh", "C++"},
		{".ino", "C++"},
		{".metal", "C++"},
		{".vh", "Verilog"},
		{".v", "V"}, // Rust checks the contents before assigning Verilog.
	} {
		want := tc.language
		spec, ok := languageForPath("example" + tc.ext)
		if spec.language != want || !ok || slices.Contains(caps.SupportedFileExtensions, tc.ext) != ok {
			t.Errorf("%s: routed to %q, expected %q and matching capabilities", tc.ext, spec.language, want)
		}
	}
	for _, lang := range []string{"Arduino", "Metal"} {
		if slices.Contains(caps.InventoryOnlyLanguages, lang) {
			t.Errorf("unexpected inventory tier for %s", lang)
		}
	}
}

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
		{"go", "ignored", "", true},
		{"other", exe, exe, false},
		{"rust", "./standalone-graph", "", true},
		{"rust", t.TempDir(), "", true},
		{"rust", filepath.Join(t.TempDir(), "missing"), "", true},
		{"rust", exe, exe, false},
	} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", test.engine)
		t.Setenv("ENTIRE_GRAPH_RUST_BINARY", test.binary)
		// Routing and reporting require no subprocess. Exercise retired settings
		// and invalid companions on every host, even without a Rust build.
		caps := Capabilities()
		if caps.Engine != "rust" ||
			!Supported("go.mod") ||
			!slices.Contains(caps.InventoryOnlyLanguages, "Go Module") ||
			!Supported("guide.MDX") ||
			!Supported("guide.md") ||
			!slices.Contains(caps.SupportedFileExtensions, ".mdx") ||
			!slices.Contains(caps.SemanticLanguages, "Markdown") ||
			slices.Contains(caps.InventoryOnlyLanguages, "Markdown") ||
			!slices.Contains(caps.RelationSupportByLanguage["Kotlin"], "INHERITS") ||
			!slices.Contains(caps.RelationSupportByLanguage["Markdown"], "X-ENTIRE:REFERENCES") ||
			!caps.OptionalLocalOnlyFeatures["rust_markdown_section_identities"] {
			t.Errorf("engine %q companion %q: expected Rust routing support", test.engine, test.binary)
		}
		for _, ext := range []string{".ps1", ".psm1", ".psd1"} {
			if !Supported("deploy"+strings.ToUpper(ext)) || !slices.Contains(caps.SupportedFileExtensions, ext) {
				t.Errorf("engine %q companion %q: expected %s support", test.engine, test.binary, ext)
			}
		}
		if !slices.Contains(caps.SemanticLanguages, "PowerShell") ||
			slices.Contains(caps.InventoryOnlyLanguages, "PowerShell") ||
			!slices.Contains(caps.RelationSupportByLanguage["PowerShell"], "CALLS") ||
			!slices.Contains(caps.RelationSupportByLanguage["PowerShell"], "IMPORTS") {
			t.Errorf("engine %q companion %q: expected PowerShell support", test.engine, test.binary)
		}
		if !Supported("Main.DFM") ||
			!slices.Contains(caps.SemanticLanguages, "Pascal") ||
			slices.Contains(caps.InventoryOnlyLanguages, "Pascal") ||
			InventoryOnlyLanguage("Pascal") ||
			!slices.Contains(caps.RelationSupportByLanguage["Pascal"], "CALLS") {
			t.Errorf("engine %q companion %q: expected Pascal support", test.engine, test.binary)
		}
		for ext, lang := range map[string]string{
			".cbl": "COBOL", ".cob": "COBOL", ".cobol": "COBOL", ".cpy": "COBOL",
			".f": "Fortran", ".f90": "Fortran", ".f95": "Fortran", ".f03": "Fortran", ".f08": "Fortran",
		} {
			if !Supported("source"+strings.ToUpper(ext)) ||
				!slices.Contains(caps.SupportedFileExtensions, ext) ||
				!slices.Contains(caps.SemanticLanguages, lang) ||
				slices.Contains(caps.InventoryOnlyLanguages, lang) ||
				!slices.Contains(caps.RelationSupportByLanguage[lang], "CALLS") ||
				!slices.Contains(caps.RelationSupportByLanguage[lang], "IMPORTS") {
				t.Errorf("engine %q companion %q: unexpected capabilities for %s", test.engine, test.binary, ext)
			}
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
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", binary)
	t.Setenv("GIT_CONFIG_COUNT", "9")
	t.Setenv("SAMPLE_SECRET", "private")
	for _, want := range []string{rustProviderMode, rustParseMode, rustMVerdictMode} {
		cmd := rustCommand(t.Context(), binary, want)
		if cmd.Raw.Path != binary || len(cmd.Raw.Args) != 2 || cmd.Raw.Args[1] != want {
			t.Fatalf("unexpected worker command %v", cmd.Raw.Args)
		}
		if got := strings.Join(cmd.Raw.Env, "\n"); got != "GIT_NO_LAZY_FETCH=1\nGIT_ALLOW_PROTOCOL=\nGIT_TERMINAL_PROMPT=0" {
			t.Fatal("unexpected worker environment")
		}
	}
}
