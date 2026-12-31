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
	for _, tc := range []struct {
		engine, binary string
		enabled        bool
	}{
		{"", "", true},
		{"rust", "", true},
		{"go", "", false},
		{"", exe, true},
		{"go", exe, false},
		{"rust", exe, true},
		{"rust", filepath.Join(t.TempDir(), "missing"), true},
		{"rust", "./standalone-graph", true},
	} {
		engine := tc.engine
		t.Setenv("ENTIRE_GRAPH_RUST_BINARY", tc.binary)
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		reported := Capabilities().SupportedFileExtensions
		for ext, want := range map[string]string{".mjs": "JavaScript", ".cjs": "JavaScript", ".mts": "TypeScript", ".cts": "TypeScript", ".pyi": "Python"} {
			spec, ok := languageForPath("example" + ext)
			if ok != tc.enabled || ok && spec.language != want || ok != slices.Contains(reported, ext) {
				t.Errorf("%s routing %s: language=%q supported=%t", engine, ext, spec.language, ok)
			}
		}
	}
}

func TestEngineDialectRouting(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", "unavailable")
	for _, engine := range []string{"", "go", "rust"} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		caps := Capabilities()
		for _, tc := range []struct {
			ext, goLang, rustLang string
		}{
			{".luau", "", "Lua"},
			{".ets", "", "TypeScript"},
			{".cu", "", "C++"},
			{".cuh", "", "C++"},
			{".ino", "Arduino", "C++"},
			{".metal", "Metal", "C++"},
			{".vh", "", "Verilog"},
			{".v", "V", "V"}, // Rust checks the contents before assigning Verilog.
		} {
			want := tc.goLang
			if engine != "go" {
				want = tc.rustLang
			}
			spec, ok := languageForPath("example" + tc.ext)
			if spec.language != want || ok != (want != "") || slices.Contains(caps.SupportedFileExtensions, tc.ext) != ok {
				t.Errorf("%s %s: routed to %q, expected %q and matching capabilities", engine, tc.ext, spec.language, want)
			}
		}
		for _, lang := range []string{"Arduino", "Metal"} {
			if slices.Contains(caps.InventoryOnlyLanguages, lang) != (engine == "go") {
				t.Errorf("%s: unexpected inventory tier for %s", engine, lang)
			}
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
			slices.Contains(caps.RelationSupportByLanguage["Kotlin"], "INHERITS") != wantRust ||
			slices.Contains(caps.RelationSupportByLanguage["Markdown"], "X-ENTIRE:REFERENCES") != wantRust ||
			caps.OptionalLocalOnlyFeatures["rust_markdown_section_identities"] != wantRust {
			t.Errorf("engine %q companion %q: expected Rust routing enabled=%t", test.engine, test.binary, wantRust)
		}
		for _, ext := range []string{".ps1", ".psm1", ".psd1"} {
			if Supported("deploy"+strings.ToUpper(ext)) != wantRust || slices.Contains(caps.SupportedFileExtensions, ext) != wantRust {
				t.Errorf("engine %q companion %q: expected %s enabled=%t", test.engine, test.binary, ext, wantRust)
			}
		}
		if slices.Contains(caps.SemanticLanguages, "PowerShell") != wantRust ||
			slices.Contains(caps.InventoryOnlyLanguages, "PowerShell") ||
			slices.Contains(caps.RelationSupportByLanguage["PowerShell"], "CALLS") != wantRust ||
			slices.Contains(caps.RelationSupportByLanguage["PowerShell"], "IMPORTS") != wantRust {
			t.Errorf("engine %q companion %q: expected PowerShell enabled=%t", test.engine, test.binary, wantRust)
		}
		if Supported("Main.DFM") != wantRust ||
			slices.Contains(caps.SemanticLanguages, "Pascal") != wantRust ||
			slices.Contains(caps.InventoryOnlyLanguages, "Pascal") == wantRust ||
			InventoryOnlyLanguage("Pascal") == wantRust ||
			slices.Contains(caps.RelationSupportByLanguage["Pascal"], "CALLS") != wantRust {
			t.Errorf("engine %q companion %q: expected Pascal enabled=%t", test.engine, test.binary, wantRust)
		}
		for ext, lang := range map[string]string{
			".cbl": "COBOL", ".cob": "COBOL", ".cobol": "COBOL", ".cpy": "COBOL",
			".f": "Fortran", ".f90": "Fortran", ".f95": "Fortran", ".f03": "Fortran", ".f08": "Fortran",
		} {
			if Supported("source"+strings.ToUpper(ext)) != (wantRust || ext == ".cob") ||
				slices.Contains(caps.SupportedFileExtensions, ext) != (wantRust || ext == ".cob") ||
				slices.Contains(caps.SemanticLanguages, lang) != wantRust ||
				slices.Contains(caps.InventoryOnlyLanguages, lang) != (!wantRust && lang == "COBOL") ||
				slices.Contains(caps.RelationSupportByLanguage[lang], "CALLS") != wantRust ||
				slices.Contains(caps.RelationSupportByLanguage[lang], "IMPORTS") != wantRust {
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

func TestNextFamilySelection(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	const defaults = "zig,apex"
	for raw, want := range map[string]string{
		"": "apex,zig", "  ": "apex,zig", " off ": "",
		"shell": "shell", "zig, shell,zig": "shell,zig", "all": "all",
	} {
		if got, err := selectNextRoute(raw, defaults); err != nil || got != want {
			t.Errorf("selection %q = %q, %v, want %q", raw, got, err, want)
		}
	}
	if _, err := selectNextRoute("shell,unknown", defaults); err == nil {
		t.Fatal("invalid override fell back to defaults")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	if got, err := selectNextRoute("", defaults); err != nil || got != "" {
		t.Fatalf("Go rollback inherited Rust defaults: %q, %v", got, err)
	}
	if _, err := selectNextRoute("shell", defaults); err == nil {
		t.Fatal("explicit Rust family accepted by Go rollback")
	}
}

func TestRustCommandIsStdioOnly(t *testing.T) {
	t.Setenv(nextEnv, "off")
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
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
