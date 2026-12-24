package cli

import (
	"strings"
	"testing"
	"unicode/utf16"
)

// encodedDisplayRepo commits one UTF-16LE and one Windows-1252 Python file,
// each quoting non-ASCII comments, so a displayed body proves it was decoded.
// The method name is shared to make impact list both candidates' bodies.
func encodedDisplayRepo(t *testing.T) string {
	t.Helper()
	source := func(class, caller string) string {
		return "class " + class + ":\n    def measure(self):  # Größe €\n        return 1\n\ndef " + caller + "():\n    return " + class + "().measure()  # café\n"
	}
	le := []byte{0xFF, 0xFE}
	for _, unit := range utf16.Encode([]rune(source("LeBox", "call_le"))) {
		le = append(le, byte(unit), byte(unit>>8))
	}
	var cp []byte
	for _, r := range source("CpBox", "call_cp") {
		switch {
		case r == '€':
			cp = append(cp, 0x80)
		case r <= 0xFF:
			cp = append(cp, byte(r))
		default:
			t.Fatalf("%q is not in this Windows-1252 fixture", r)
		}
	}
	// Shift-JIS punctuation (、。 is 81 41 81 42) that no rule decodes: the
	// parser reads it as it is, and so do the quotes.
	sjis := "# \x81\x41\x81\x42\ndef plain_sjis():\n    return 'sjis body'\n"
	return newRiskScopeRepo(t, map[string]string{"le.py": string(le), "cp.py": string(cp), "sjis.py": sjis})
}

func TestSourceLinesQuotesUndecodableTextAsIs(t *testing.T) {
	lines, ok := sourceLines([]byte("# \x81\x41\ndef plain():\r\n    return 1\n"))
	if !ok || len(lines) != 4 || lines[0] != "# \x81\x41" || lines[1] != "def plain():" {
		t.Fatalf("lines = %q, %v", lines, ok)
	}
	// UTF-16 without a mark is not decoded and holds NULs: binary.
	if lines, ok := sourceLines([]byte("d\x00e\x00f\x00\n\x00\x81")); ok {
		t.Fatalf("binary quoted: %q", lines)
	}
	lines, ok = sourceLines([]byte("\xff\xfed\x00\n\x00"))
	if !ok || lines[0] != "d" {
		t.Fatalf("UTF-16 lines = %q, %v", lines, ok)
	}
}

// Every command that quotes source shows the decoded text the symbols were
// parsed from, in committed-tree and working-tree mode alike.
func TestCommandsDisplayDecodedSource(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := encodedDisplayRepo(t)
	for _, mode := range [][]string{{"--head"}, nil} {
		name := "worktree"
		if mode != nil {
			name = "head"
		}
		t.Run(name, func(t *testing.T) {
			run := func(t *testing.T, args ...string) string {
				t.Helper()
				out, err := runCLIInRepo(t, repo, append(args, mode...)...)
				if err != nil {
					t.Fatalf("%v: %v\n%s", args, err, out)
				}
				if strings.ContainsAny(out, "�\x00") {
					t.Fatalf("%v printed undecoded bytes:\n%s", args, out)
				}
				return out
			}
			want := func(t *testing.T, out string, lines ...string) {
				t.Helper()
				for _, line := range lines {
					if !strings.Contains(out, line) {
						t.Errorf("missing %q in:\n%s", line, out)
					}
				}
			}
			t.Run("query", func(t *testing.T) {
				out := run(t, "query", "--query", "measure", "--format", "text", "--top-k", "8")
				want(t, out, "le.py:2", "cp.py:2", "    def measure(self):  # Größe €")
				// A term with accented letters finds both decoded files too.
				want(t, run(t, "query", "--query", "Größe", "--format", "text", "--top-k", "8"), "le.py:2", "cp.py:2")
			})
			t.Run("def", func(t *testing.T) {
				for _, class := range []string{"LeBox", "CpBox"} {
					want(t, run(t, "def", class), "class "+class+":", "def measure(self):  # Größe €")
				}
				want(t, run(t, "def", "plain_sjis"), "def plain_sjis():", "return 'sjis body'")
			})
			t.Run("neighbors", func(t *testing.T) {
				for file, line := range map[string]string{"le.py": "LeBox().measure()  # café", "cp.py": "CpBox().measure()  # café"} {
					want(t, run(t, "neighbors", "--symbol", "measure", "--file", file, "--direction", "in", "--format", "text"), file+":6", line)
				}
			})
			t.Run("impact", func(t *testing.T) {
				// An ambiguous name fails, listing each candidate with its body.
				out, err := runCLIInRepo(t, repo, append([]string{"impact", "--symbol", "measure"}, mode...)...)
				if err == nil || strings.ContainsAny(out, "\uFFFD\x00") {
					t.Fatalf("err = %v, out:\n%s", err, out)
				}
				want(t, out, "le.py", "cp.py", "def measure(self):  # Größe €")
				if strings.Count(out, "# Größe €") < 2 {
					t.Errorf("want both candidates' decoded bodies:\n%s", out)
				}
			})
		})
	}
}
