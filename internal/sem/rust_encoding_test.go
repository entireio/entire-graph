package sem

import (
	"encoding/binary"
	"fmt"
	"slices"
	"strings"
	"testing"
	"unicode/utf16"
)

const encodingTwinPython = "class Grüße:\n    def größe(self):\n        return 1\n\ndef café():\n    return Grüße().größe()\n"

func utf16WithMark(text string, order binary.AppendByteOrder) []byte {
	out := order.AppendUint16(nil, 0xFEFF)
	for _, unit := range utf16.Encode([]rune(text)) {
		out = order.AppendUint16(out, unit)
	}
	return out
}

func windows1252(t *testing.T, text string) []byte {
	t.Helper()
	var out []byte
	for _, r := range text {
		if r > 0xFF {
			t.Fatalf("%q has no single Windows-1252 byte in this fixture", r)
		}
		out = append(out, byte(r))
	}
	return out
}

// The companion decodes UTF-16 and UTF-32 sources with a byte-order mark and
// Windows-1252 sources before parsing, so each yields the symbols of its
// UTF-8 twin. A source it cannot decode is a named, file-scoped failure.
func TestRustDecodesSourceEncodings(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, "utf8.py", encodingTwinPython)
	writeFile(t, repo, "le.py", string(utf16WithMark(encodingTwinPython, binary.LittleEndian)))
	writeFile(t, repo, "be.py", string(utf16WithMark(encodingTwinPython, binary.BigEndian)))
	writeFile(t, repo, "cp1252.py", string(windows1252(t, encodingTwinPython)))
	writeFile(t, repo, "ascii.py", "class Plain:\n    def size(self):\n        return 1\n")
	// Undecodable: a byte Windows-1252 leaves unassigned, and UTF-16 without a mark.
	writeFile(t, repo, "unassigned.py", "def caf\xe9():\n    return '\x81'\n")
	writeFile(t, repo, "bare16.py", string(utf16WithMark(encodingTwinPython, binary.LittleEndian)[2:]))
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "fixture")

	for _, worktree := range []bool{false, true} {
		t.Run(fmt.Sprintf("worktree=%v", worktree), func(t *testing.T) {
			s, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: worktree, Profile: ProfileFull})
			if err != nil {
				t.Fatal(err)
			}
			symbols := map[string][]string{}
			for _, sym := range s.Symbols {
				symbols[sym.FilePath] = append(symbols[sym.FilePath], fmt.Sprintf("%s %s %d-%d %s", sym.Kind, sym.QualifiedName, sym.StartLine, sym.EndLine, sym.Signature))
			}
			want := symbols["utf8.py"]
			if !slices.Contains(want, "method Grüße.größe 2-3 def größe(self)") || len(want) != 3 {
				t.Fatalf("UTF-8 twin symbols = %q", want)
			}
			for _, path := range []string{"le.py", "be.py", "cp1252.py"} {
				if got := symbols[path]; !slices.Equal(got, want) {
					t.Errorf("%s symbols = %q, want the UTF-8 twin's %q", path, got, want)
				}
			}
			if got := symbols["ascii.py"]; len(got) != 2 {
				t.Errorf("ASCII control symbols = %q", got)
			}
			failed := map[string]PartialFailure{}
			for _, failure := range s.Header.PartialFailures {
				failed[failure.FilePath] = failure
			}
			for path, detail := range map[string]string{"unassigned.py": "0x81", "bare16.py": "byte-order mark"} {
				failure := failed[path]
				if failure.Code != UnsupportedEncodingCode || failure.EffectScope != EffectScopeFile || !strings.Contains(failure.Detail, detail) {
					t.Errorf("%s failure = %+v", path, failure)
				}
				if len(symbols[path]) != 0 {
					t.Errorf("%s symbols = %q", path, symbols[path])
				}
			}
			for _, path := range []string{"utf8.py", "le.py", "be.py", "cp1252.py", "ascii.py"} {
				if failure, ok := failed[path]; ok {
					t.Errorf("%s reported %+v", path, failure)
				}
			}
			// File records keep the size of the bytes on disk.
			for _, f := range s.Files {
				if f.Path == "le.py" && f.Bytes != len(utf16WithMark(encodingTwinPython, binary.LittleEndian)) {
					t.Errorf("le.py bytes = %d", f.Bytes)
				}
			}
		})
	}
}

func TestRustDiffDecodesSourceEncodings(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	initRepo(t, repo)
	encodings := map[string]func(string) string{
		"utf8.py":   func(s string) string { return s },
		"le.py":     func(s string) string { return string(utf16WithMark(s, binary.LittleEndian)) },
		"cp1252.py": func(s string) string { return string(windows1252(t, s)) },
	}
	for path, encode := range encodings {
		writeFile(t, repo, path, encode(encodingTwinPython))
	}
	writeFile(t, repo, "unassigned.py", "def a():\n    return 1\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	base := rev(t, repo, "HEAD")
	changed := strings.Replace(encodingTwinPython, "return 1", "return 2", 1) + "\ndef neu():\n    return 3\n"
	for path, encode := range encodings {
		writeFile(t, repo, path, encode(changed))
	}
	writeFile(t, repo, "unassigned.py", "def a():\n    return '\x81\xe9'\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "head")

	result, err := AnalyzeGitRange(t.Context(), repo, base, rev(t, repo, "HEAD"), nil)
	if err != nil {
		t.Fatal(err)
	}
	changes := map[string][]string{}
	for _, file := range result.Files {
		for _, change := range file.Changes {
			changes[file.Path] = append(changes[file.Path], change.Type+" "+change.Kind+" "+change.Name)
		}
	}
	want := changes["utf8.py"]
	if len(want) == 0 || !slices.ContainsFunc(want, func(c string) bool { return strings.HasSuffix(c, "Grüße.größe") }) {
		t.Fatalf("UTF-8 twin changes = %q", want)
	}
	for _, path := range []string{"le.py", "cp1252.py"} {
		if got := changes[path]; !slices.Equal(got, want) {
			t.Errorf("%s changes = %q, want the UTF-8 twin's %q", path, got, want)
		}
	}
	var named bool
	for _, warning := range result.Warnings {
		named = named || (warning.Code == UnsupportedEncodingCode && warning.FilePath == "unassigned.py")
	}
	if !named {
		t.Errorf("warnings = %+v, want %s for unassigned.py", result.Warnings, UnsupportedEncodingCode)
	}
}

// A working tree large enough for Git's index preselection still finds a
// UTF-16 source by its decoded terms: Git cannot match them in its bytes.
func TestSearchLargeWorktreeFindsByteOrderMarkedSource(t *testing.T) {
	repo := t.TempDir()
	initRepo(t, repo)
	for index := 0; index < minGitGrepPreselectionFiles; index++ {
		writeFile(t, repo, fmt.Sprintf("filler/file_%05d.go", index), "package filler\n")
	}
	source := "class LeBox:\n    def measure_le(self):  # Größe €\n        return 1\n"
	writeFile(t, repo, "le.py", string(utf16WithMark(source, binary.LittleEndian)))
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "large worktree")
	response, err := SearchRepository(t.Context(), repo, "test", "measure_le", SearchOptions{
		Worktree: true, Profile: ProfileSyntaxOnly, TopK: 5, MaxIndexedFiles: 2, DisableCache: true,
	})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(response.Stats.PreselectionBackend, "git-index-grep") {
		t.Fatalf("expected the large worktree path: %+v", response.Stats)
	}
	if len(response.Results) == 0 || response.Results[0].FilePath != "le.py" || !strings.Contains(response.Results[0].Snippet, "# Größe €") {
		t.Fatalf("results = %+v", response.Results)
	}
}
