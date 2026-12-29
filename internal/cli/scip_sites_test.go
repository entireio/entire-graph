package cli

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"slices"
	"strings"
	"testing"
	"unicode/utf16"

	"github.com/entireio/entire-graph/internal/sem"
	scippb "github.com/scip-code/scip/bindings/go/scip"
	"google.golang.org/protobuf/proto"
)

func exportSCIPSites(t *testing.T, repo string, args ...string) (*scippb.Index, sem.SCIPOmissionNote) {
	t.Helper()
	var out, stderr bytes.Buffer
	opts := Options{Version: "scip-test", Env: EntireEnv{RepoRoot: repo}, Stdout: &out, Stderr: &stderr}
	if err := Run(t.Context(), opts, append([]string{"snapshot", "--repo", repo, "--format", "scip"}, args...)); err != nil {
		t.Fatalf("SCIP export: %v (%s)", err, stderr.String())
	}
	index := new(scippb.Index)
	if err := proto.Unmarshal(out.Bytes(), index); err != nil {
		t.Fatal(err)
	}
	var note sem.SCIPOmissionNote
	if err := json.Unmarshal(stderr.Bytes(), &note); err != nil {
		t.Fatalf("invalid SCIP note: %v (%s)", err, stderr.String())
	}
	return index, note
}

// @ marks actual references. The identical spelling in a declaration,
// comment or string must not produce an occurrence. Columns count bytes.
func scipMarkedSource(source, target string) (string, []scippb.Range) {
	source = strings.ReplaceAll(source, "TARGET", target)
	lines := strings.Split(source, "\n")
	var want []scippb.Range
	for i, s := range lines {
		for {
			col := strings.Index(s, "@"+target)
			if col < 0 {
				break
			}
			s = s[:col] + s[col+1:]
			want = append(want, scippb.Range{
				Start: scippb.Position{Line: int32(i), Character: int32(col)},
				End:   scippb.Position{Line: int32(i), Character: int32(col + len(target))},
			})
		}
		lines[i] = s
	}
	return strings.Join(lines, "\n"), want
}

func checkSCIPSites(t *testing.T, index *scippb.Index, path, target string, want []scippb.Range) {
	t.Helper()
	var symbol string
	for _, doc := range index.Documents {
		for _, info := range doc.Symbols {
			if info.DisplayName == target || slices.Contains(info.Documentation, target) {
				if symbol != "" {
					t.Fatalf("ambiguous fixture target %s", target)
				}
				symbol = info.Symbol
			}
		}
	}
	if symbol == "" {
		t.Fatalf("missing definition of %s", target)
	}
	checkSCIPSymbolSites(t, index, path, symbol, want)
}

func checkSCIPSymbolSites(t *testing.T, index *scippb.Index, path, symbol string, want []scippb.Range) {
	t.Helper()
	for _, doc := range index.Documents {
		if doc.RelativePath != path {
			continue
		}
		if doc.PositionEncoding != scippb.PositionEncoding_UTF8CodeUnitOffsetFromLineStart {
			t.Fatalf("encoding = %v", doc.PositionEncoding)
		}
		var got []scippb.Range
		for _, occ := range doc.Occurrences {
			if occ.Symbol != symbol || occ.SymbolRoles&int32(scippb.SymbolRole_Definition) != 0 {
				continue
			}
			span, ok := occ.SourceRange()
			if !ok {
				t.Fatal("unlocated reference")
			}
			got = append(got, span)
		}
		pending := make(map[scippb.Range]bool, len(want))
		for _, r := range want {
			pending[r] = true
		}
		var missing, misplaced []scippb.Range
		for _, r := range got {
			if !pending[r] {
				misplaced = append(misplaced, r)
			}
			delete(pending, r)
		}
		for _, r := range want {
			if pending[r] {
				missing = append(missing, r)
			}
		}
		t.Logf("%s %s: %d correct, %d missing, %d misplaced", path, symbol, len(got)-len(misplaced), len(missing), len(misplaced))
		if !slices.Equal(got, want) {
			t.Errorf("%s: %s references = %d, want %d in source order. Missing %d %v, misplaced %d %v",
				path, symbol, len(got), len(want), len(missing), missing[:min(5, len(missing))], len(misplaced), misplaced[:min(5, len(misplaced))])
		}
		return
	}
	t.Fatalf("missing document %s", path)
}

// TestSCIPDirectCallLanguages runs as one full snapshot so mixed-language
// resolution and file ownership are tested along with the private transport.
func TestSCIPDirectCallLanguages(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	type fixture struct {
		target string
		want   []scippb.Range
	}
	cases := map[string]fixture{}
	for _, group := range []struct{ extensions, source string }{
		{"go", "package sample\nfunc TARGET() {}\nfunc CALLER() {\n @TARGET()\n // TARGET()\n @TARGET()\n}"},
		{"rs", "fn TARGET() {}\nfn CALLER() {\n @TARGET();\n // TARGET()\n @TARGET();\n}"},
		{"c cpp m", "void TARGET(void) {}\nvoid CALLER(void) {\n @TARGET();\n // TARGET()\n @TARGET();\n}"},
		{"cs java", "class Sample {\n void TARGET() {}\n void CALLER() {\n  @TARGET();\n  // TARGET()\n  @TARGET();\n }\n}"},
		{"dart groovy", "void TARGET() {}\nvoid CALLER() {\n @TARGET();\n // TARGET()\n @TARGET();\n}"},
		{"scala", "object Sample {\n def TARGET(): Unit = {}\n def CALLER(): Unit = {\n  @TARGET()\n  // TARGET()\n  @TARGET()\n }\n}"},
		{"swift", "func TARGET() {}\nfunc CALLER() {\n @TARGET()\n // TARGET()\n @TARGET()\n}"},
		{"kt", "fun TARGET() {}\nfun CALLER() {\n @TARGET()\n // TARGET()\n @TARGET()\n}"},
		{"js ts", "function TARGET() {}\nfunction CALLER() {\n @TARGET();\n // TARGET()\n @TARGET();\n}"},
		{"vue svelte", "<script>\nfunction TARGET() {}\nfunction CALLER() {\n @TARGET();\n // TARGET()\n @TARGET();\n}\n</script>"},
		{"astro", "---\nfunction TARGET() {}\nfunction CALLER() {\n @TARGET();\n // TARGET()\n @TARGET();\n}\n---\n<div/>"},
		{"php", "<?php\nfunction TARGET() {}\nfunction CALLER() {\n @TARGET();\n // TARGET()\n @TARGET();\n}"},
		{"py", "def TARGET(): pass\ndef CALLER():\n @TARGET()\n # TARGET()\n @TARGET()"},
		{"fs", "module Sample\nlet TARGET() = 1\nlet CALLER() =\n    @TARGET()\n    // TARGET()\n    @TARGET()"},
		{"lua", "function TARGET() end\nfunction CALLER()\n @TARGET()\n -- TARGET()\n @TARGET()\nend"},
		{"zig", "fn TARGET() void {}\nfn CALLER() void {\n @TARGET();\n // TARGET()\n @TARGET();\n}"},
		{"pl", "sub TARGET {}\nsub CALLER {\n @TARGET();\n # TARGET()\n @TARGET();\n}"},
		{"rb", "def TARGET()\nend\ndef CALLER()\n @TARGET()\n # TARGET()\n @TARGET()\nend"},
		{"r", "TARGET <- function() {}\nCALLER <- function() {\n @TARGET()\n # TARGET()\n @TARGET()\n}"},
		{"ex", "defmodule Sample do\n def TARGET(), do: 1\n def CALLER() do\n  @TARGET()\n  # TARGET()\n  @TARGET()\n end\nend"},
		{"clj cljs", "(ns sample)\n(defn TARGET [] 1)\n(defn CALLER []\n (@TARGET)\n ; (TARGET)\n (@TARGET))"},
		{"sh zsh", "TARGET() { :; }\nCALLER() {\n @TARGET\n # TARGET\n @TARGET\n}"},
		{"sql", "CREATE FUNCTION TARGET() RETURNS INTEGER AS $$ SELECT 1; $$ LANGUAGE SQL;\nCREATE FUNCTION CALLER() RETURNS INTEGER AS $$\n SELECT @TARGET() + @TARGET(); -- TARGET()\n$$ LANGUAGE SQL;"},
	} {
		for _, ext := range strings.Fields(group.extensions) {
			path, target := "Sample."+ext, "target"+ext
			input := strings.ReplaceAll(group.source, "CALLER", "caller"+ext)
			source, want := scipMarkedSource(input+"\n", target)
			if len(want) != 2 {
				t.Fatal("bad fixture", path, want)
			}
			write(t, repo, path, source)
			cases[path] = fixture{target, want}
		}
	}
	if len(cases) != 31 {
		t.Fatalf("covered %d languages", len(cases))
	}
	index, note := exportSCIPSites(t, repo, "--profile", "full", "--worktree")
	if note.ReferenceSites == nil || note.PartialFailureCount != 0 {
		t.Fatalf("site report missing or partial: %+v", note)
	}

	// Native consumers must still see one edge per caller and target.
	counts := map[string]int{}
	err := sem.StreamSnapshot(t.Context(), repo, "test", sem.ProviderSnapshotOptions{Profile: sem.ProfileFull, Worktree: true}, func(record any) error {
		if rel, ok := record.(sem.RelationRecord); ok && rel.Type == "CALLS" && len(rel.Evidence) > 0 {
			counts[rel.Evidence[0].FilePath]++
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	for path, c := range cases {
		t.Run(path, func(t *testing.T) {
			if counts[path] != 1 {
				t.Errorf("native CALLS edges = %d, want 1", counts[path])
			}
			checkSCIPSites(t, index, path, c.target, c.want)
		})
	}
}

func TestSCIPCallSiteRevisionAndByteColumns(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	git(t, repo, "config", "core.autocrlf", "false")
	const prefix = "package p\r\nfunc TARGET() int { return 1 }\r\n"
	head, headSites := scipMarkedSource(prefix+"var _ = @TARGET()\r\nfunc caller() {\r\n _ = \"🐈 TARGET()\"; @TARGET(); @TARGET(); /* TARGET() */ go @TARGET()\r\n}\r\n", "work")
	write(t, repo, "main.go", head)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "committed")
	// The nested binding has the same spelling as the package function.
	edit, editSites := scipMarkedSource(prefix+"func caller() { @TARGET(); if true { TARGET := func() {}; TARGET() }; @TARGET() }\r\n", "work")
	write(t, repo, "main.go", edit)
	index, note := exportSCIPSites(t, repo)
	checkSCIPSites(t, index, "main.go", "work", headSites)
	if note.ReferenceSites == nil || note.ReferenceSites.DuplicateSites != 1 || note.EmittedReferences != 4 || note.WorktreeSnapshot {
		t.Errorf("unexpected committed accounting: %+v, %+v", note, note.ReferenceSites)
	}
	index, note = exportSCIPSites(t, repo, "--worktree")
	checkSCIPSites(t, index, "main.go", "work", editSites)
	if !note.WorktreeSnapshot || note.Commit != "" || note.ReferenceSites == nil || note.ReferenceSites.DuplicateSites != 0 || note.EmittedReferences != 2 {
		t.Errorf("unexpected worktree accounting: %+v, %+v", note, note.ReferenceSites)
	}
}

func TestSCIPCallSiteRepetitionLimit(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	const limit = 4096
	src, want := scipMarkedSource("package p\nfunc TARGET() {}\nfunc caller() {\n"+strings.Repeat(" @TARGET()\n", limit+11)+"}\n", "work")
	write(t, repo, "many.go", src)
	index, note := exportSCIPSites(t, repo, "--worktree")
	if note.ReferenceSites == nil || note.ReferenceSites.TruncatedSites != 11 || note.EmittedReferences != limit {
		t.Fatalf("repeated calls: references=%d sites=%+v", note.EmittedReferences, note.ReferenceSites)
	}
	checkSCIPSites(t, index, "many.go", "work", want[:limit])
}

func TestSCIPScriptCallAndRender(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	src, want := scipMarkedSource("function TARGET() { return null; }\nfunction View() {\n @TARGET();\n return <div><@TARGET/><@TARGET/></div>;\n}\n", "Icon")
	write(t, repo, "View.jsx", src)
	index, _ := exportSCIPSites(t, repo, "--worktree")
	// Script calls and repeated opening tags share a single graph edge.
	checkSCIPSites(t, index, "View.jsx", "Icon", want)
}

func TestSCIPImportedAliasAndReceiver(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	write(t, repo, "lib.ts", "export function compute() {}\n")
	source, want := scipMarkedSource("import { compute as TARGET } from './lib';\nfunction run() {\n @TARGET();\n if (true) { @TARGET(); }\n}\n", "exec")
	write(t, repo, "main.ts", source)
	write(t, repo, "main.go", "package p\ntype S struct{}\nfunc (s S) Method() {}\nfunc call(s S) { s.Method() }\n")
	index, note := exportSCIPSites(t, repo, "--worktree")
	checkSCIPSites(t, index, "main.ts", "compute", want)
	checkSCIPSites(t, index, "main.go", "Method", []scippb.Range{{
		Start: scippb.Position{Line: 3, Character: 19},
		End:   scippb.Position{Line: 3, Character: 25},
	}})
	if note.ReferenceSites == nil || !note.WorktreeSnapshot {
		t.Fatal("expected measured worktree export")
	}
	if calls := note.ReferenceSites.ByLanguage["Go"]["CALLS"]; calls == nil || calls.MissingEvidence != 0 || calls.Emitted != 1 {
		t.Errorf("receiver call: %+v", calls)
	}
}

func TestSCIPShadowedAndQualifiedCalls(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	rust, run := scipMarkedSource(`fn run() {}
fn another() { @run(); let run = || {}; run(); }
fn other(run: fn()) { run(); }
fn target() {}
fn receiver() { @target(); z::target(); /* target() */ }
`, "run")
	rust, target := scipMarkedSource(rust, "target")
	write(t, repo, "a.rs", rust)
	// The native graph resolves wrap to both the inner and the outer doIt.
	// Do not attach the outer calls to the inner binding.
	ts, calls := scipMarkedSource(`function doIt() {}
function wrap() { @doIt(); { const doIt = () => {}; @doIt() }; @doIt() }
function pass(doIt: ()=> void){ doIt(); }
function next(){ const z=/doIt()/; @doIt() }
`, "doIt")
	write(t, repo, "c.ts", ts)
	index, note := exportSCIPSites(t, repo, "--worktree")
	checkSCIPSites(t, index, "a.rs", "run", run)
	checkSCIPSites(t, index, "a.rs", "target", target)
	byLine := map[int32]string{}
	for _, doc := range index.Documents {
		if doc.RelativePath != "c.ts" {
			continue
		}
		for _, occ := range doc.Occurrences {
			if occ.SymbolRoles&int32(scippb.SymbolRole_Definition) != 0 {
				for _, info := range doc.Symbols {
					if info.Symbol == occ.Symbol && info.DisplayName == "doIt" {
						span, _ := occ.SourceRange()
						byLine[span.Start.Line] = occ.Symbol
					}
				}
			}
		}
	}
	if byLine[0] == "" || byLine[1] == "" || byLine[0] == byLine[1] {
		t.Fatalf("expected distinct doIt definitions: %v", byLine)
	}
	checkSCIPSymbolSites(t, index, "c.ts", byLine[1], calls[1:2])
	checkSCIPSymbolSites(t, index, "c.ts", byLine[0], []scippb.Range{calls[0], calls[2], calls[3]})
	// Count the two Rust and three TypeScript binding mismatches. The
	// regex, comment and qualified call aren't candidates for direct calls.
	if note.EmittedReferences != 6 || note.ReferenceSites == nil || note.ReferenceSites.OmittedSites != 5 {
		t.Errorf("got %d references and sites %+v, want 6 emitted and 5 omitted", note.EmittedReferences, note.ReferenceSites)
	}
}

func TestSCIPNamespaceCallSites(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	write(t, repo, "first.hpp", "namespace first { int value() { return 1; } }\n")
	write(t, repo, "second.hpp", "namespace second { int value() { return 2; } }\n")
	source, want := scipMarkedSource(`#include "first.hpp"
#include "second.hpp"
int total() {
    first::@value();
    { using second::value; return @value(); }
}
`, "value")
	write(t, repo, "main.cpp", source)
	index, _ := exportSCIPSites(t, repo, "--worktree")
	for i, path := range []string{"first.hpp", "second.hpp"} {
		var symbol string
		for _, doc := range index.Documents {
			if doc.RelativePath == path {
				for _, info := range doc.Symbols {
					if info.DisplayName == "value" {
						symbol = info.Symbol
					}
				}
			}
		}
		if symbol == "" {
			t.Fatalf("missing value in %s", path)
		}
		checkSCIPSymbolSites(t, index, "main.cpp", symbol, want[i:i+1])
	}
}

func TestSCIPPositionProfiles(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "main.go", "package p\nfunc caller() { callee() }\nfunc callee() {}\n")
	t.Run("measured", func(t *testing.T) {
		t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
		_, note := exportSCIPSites(t, repo, "--profile", "full", "--worktree")
		if note.Version != "entire-graph-scip-omissions/v2" || note.ReferenceSites == nil || note.EmittedReferences != 1 {
			t.Fatalf("unexpected measured export: %+v", note)
		}
	})
	for _, profile := range []string{"fast", "syntax-only"} {
		t.Run(profile, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
			_, note := exportSCIPSites(t, repo, "--profile", profile, "--worktree")
			if note.Version != "entire-graph-scip-omissions/v1" || note.ReferenceSites != nil || note.EmittedReferences != 0 || note.EmittedDefinitions != 2 {
				t.Fatalf("unexpected %s export: %+v", profile, note)
			}
		})
	}
	t.Run("rollback", func(t *testing.T) {
		t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
		_, note := exportSCIPSites(t, repo, "--profile", "full", "--worktree")
		if note.Version != "entire-graph-scip-omissions/v1" || note.ReferenceSites != nil || note.EmittedReferences != 1 {
			t.Fatalf("unexpected rollback export: %+v", note)
		}
	})
}

func TestSCIPDecodedSourcePositions(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	for _, encoding := range []string{"Windows-1252", "UTF-16LE", "UTF-32BE"} {
		t.Run(encoding, func(t *testing.T) {
			repo := t.TempDir()
			// Make the decoded call column exceed the entire Windows-1252
			// file size. In wide encodings, U+010A adds a spurious raw LF.
			text := strings.Repeat("€", 24)
			if encoding != "Windows-1252" {
				text = "Ċ🐈"
			}
			path := "encoded.go"
			code := "package p\nfunc target() {}\nfunc use() { _ = \"" + text + "\"; @target() }"
			if encoding == "UTF-32BE" {
				// Exercise a shared-scanner language as well as Go.
				path = "encoded.rs"
				code = "fn target() {}\n\nfn caller() { let _ = \"" + text + "\"; @target(); }"
			}
			source, want := scipMarkedSource(code, "target")
			var raw []byte
			switch encoding {
			case "Windows-1252":
				raw = []byte(strings.ReplaceAll(source, "€", "\x80"))
			case "UTF-16LE":
				for _, u := range utf16.Encode([]rune("\ufeff" + source)) {
					raw = binary.LittleEndian.AppendUint16(raw, u)
				}
			case "UTF-32BE":
				for _, r := range "\ufeff" + source {
					raw = binary.BigEndian.AppendUint32(raw, uint32(r))
				}
			}
			write(t, repo, path, string(raw))
			index, note := exportSCIPSites(t, repo, "--profile", "full", "--worktree")
			if note.PartialFailureCount != 0 {
				t.Fatalf("unexpected partial export: %+v", note)
			}
			if got := index.GetMetadata().GetTextDocumentEncoding(); got != scippb.TextEncoding_UnspecifiedTextEncoding {
				t.Errorf("disk encoding = %v, want unspecified", got)
			}
			checkSCIPSites(t, index, path, "target", want)
			eof := scippb.Position{Line: 2, Character: int32(len(source) - 1 - strings.LastIndexByte(source, '\n'))}
			for _, occ := range index.Documents[0].Occurrences {
				if r, ok := occ.SourceRange(); ok && r.Start.Line == 2 && scippb.SymbolRole_Definition.Matches(occ) {
					if r.End != eof {
						t.Errorf("definition ends at %v, want decoded EOF %v", r.End, eof)
					}
					return
				}
			}
			t.Error("missing caller definition")
		})
	}
}

func TestSCIPWholeLineRangesStopAtSnapshotEOF(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	git(t, repo, "config", "core.autocrlf", "false")
	const prefix = "package p\r\nfunc target() {}\r\n"
	const last = "func use() { target(); _ = \"🐈\" }"
	write(t, repo, "bytes.go", prefix+last)
	write(t, repo, "body.go", "package p\nfunc other() {\n _ = 1\n}")
	write(t, repo, ".gitignore", "foo\nbar\n")
	write(t, repo, "empty.html", "")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "unterminated final line")
	write(t, repo, "bytes.go", prefix+last+"\r\n")

	for _, tc := range []struct{ engine, profile string }{
		{"rust", "full"}, {"rust", "fast"}, {"rust", "syntax-only"}, {"go", "full"},
	} {
		t.Run(tc.engine+"/"+tc.profile, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", tc.engine)
			index, _ := exportSCIPSites(t, repo, "--profile", tc.profile)
			eof := scippb.Position{Line: 2, Character: int32(len(last))}
			check := func(path string, line int32, def, enclosing bool, end scippb.Position) {
				t.Helper()
				for _, doc := range index.Documents {
					if doc.RelativePath != path {
						continue
					}
					for _, occ := range doc.Occurrences {
						r, ok := occ.SourceRange()
						if !ok || r.Start.Line != line || scippb.SymbolRole_Definition.Matches(occ) != def {
							continue
						}
						if enclosing {
							r, ok = occ.EnclosingSourceRange()
						}
						if !ok || r.Start != (scippb.Position{Line: line}) || r.End != end {
							t.Errorf("%s: got %v (present=%v), want %d:0 to %v", path, r, ok, line, end)
						}
						return
					}
				}
				t.Errorf("missing occurrence in %s on line %d", path, line)
			}
			check("bytes.go", 2, true, false, eof)
			check("body.go", 1, true, true, scippb.Position{Line: 3, Character: 1})
			check(".gitignore", 0, true, true, scippb.Position{Line: 2})
			check("empty.html", 0, true, false, scippb.Position{})
			if tc.engine == "go" {
				check("bytes.go", 2, false, false, eof)
			}
			index, _ = exportSCIPSites(t, repo, "--profile", tc.profile, "--worktree")
			check("bytes.go", 2, true, false, scippb.Position{Line: 3})
		})
	}
}
