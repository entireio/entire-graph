package sem

import (
	"encoding/binary"
	"fmt"
	"slices"
	"strings"
	"testing"
	"time"
	"unicode/utf16"

	"github.com/entireio/entire-graph/internal/gitutil"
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
	// Undecodable without a mark, parsed as is with a warning: a byte
	// Windows-1252 leaves unassigned, a Shift-JIS comment (、。), and UTF-16
	// without a mark.
	writeFile(t, repo, "unassigned.py", "def plain_unassigned():\n    return '\x81'\n")
	writeFile(t, repo, "shiftjis.py", "# \x81\x41\x81\x42\ndef plain_sjis():\n    return 1\n")
	writeFile(t, repo, "bare16.py", string(utf16WithMark(encodingTwinPython, binary.LittleEndian)[2:]))
	// A byte-order mark the bytes contradict (odd length): not parsed.
	writeFile(t, repo, "malformed.py", string(utf16WithMark("def x(): pass\n", binary.LittleEndian))+"x")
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
			if failure := failed["malformed.py"]; failure.Code != UnsupportedEncodingCode || failure.EffectScope != EffectScopeFile || !strings.Contains(failure.Detail, "odd number") || len(symbols["malformed.py"]) != 0 {
				t.Errorf("malformed.py failure = %+v, symbols = %q", failure, symbols["malformed.py"])
			}
			warned := map[string]ProviderWarning{}
			for _, warning := range s.Header.Warnings {
				warned[warning.FilePath] = warning
			}
			for path, detail := range map[string]string{"unassigned.py": "0x81", "shiftjis.py": "0x81", "bare16.py": "byte-order mark"} {
				warning := warned[path]
				if warning.Code != UndecodedSourceCode || warning.EffectScope != EffectScopeFile || !strings.Contains(warning.Detail, detail) {
					t.Errorf("%s warning = %+v", path, warning)
				}
			}
			// Parsed as is, as before decoding: the ASCII identifiers survive.
			for path, want := range map[string]string{"unassigned.py": "function plain_unassigned 1-2 def plain_unassigned()", "shiftjis.py": "function plain_sjis 2-3 def plain_sjis()"} {
				if got := symbols[path]; !slices.Equal(got, []string{want}) {
					t.Errorf("%s symbols = %q, want %q", path, got, want)
				}
				if failure, ok := failed[path]; ok {
					t.Errorf("%s reported %+v", path, failure)
				}
			}
			for _, path := range []string{"utf8.py", "le.py", "be.py", "cp1252.py", "ascii.py"} {
				if warning, ok := warned[path]; ok {
					t.Errorf("%s warned %+v", path, warning)
				}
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
	// Undecodable without a mark: parsed as it is, so its change compares
	// like any complete parse instead of being suppressed.
	if got := changes["unassigned.py"]; !slices.Equal(got, []string{"body_changed function a"}) {
		t.Errorf("unassigned.py changes = %q, warnings = %+v", got, result.Warnings)
	}
}

// A working tree large enough for Git's index preselection still finds a
// UTF-16 source by its decoded terms: Git cannot match them in its bytes.
func TestSearchLargeWorktreeFindsByteOrderMarkedSource(t *testing.T) {
	repo := t.TempDir()
	initRepo(t, repo)
	for index := 0; index < gitGrepFixtureFiles; index++ {
		writeFile(t, repo, fmt.Sprintf("filler/file_%05d.go", index), "package filler\n")
	}
	source := "class LeBox:\n    def measure_le(self):  # Größe €\n        return 1\n"
	writeFile(t, repo, "le.py", string(utf16WithMark(source, binary.LittleEndian)))
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "large worktree")
	response, err := SearchRepository(t.Context(), repo, "test", "measure_le", SearchOptions{
		Worktree: true, Profile: ProfileSyntaxOnly, TopK: 5, MaxIndexedFiles: 2, DisableCache: true,
		minGitGrepFilesForTest: gitGrepFixtureFiles,
	})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(response.Stats.PreselectionBackend, "git-index-grep") || response.Stats.FilesContentRead >= gitGrepFixtureFiles {
		t.Fatalf("expected the large worktree path: %+v", response.Stats)
	}
	if len(response.Results) == 0 || response.Results[0].FilePath != "le.py" || !strings.Contains(response.Results[0].Snippet, "# Größe €") {
		t.Fatalf("results = %+v", response.Results)
	}
}

// A literal's repository-wide total counts a UTF-16 source: Git cannot see
// the literal in its bytes, so files holding a byte-order mark are
// candidates too, and the decoded read decides.
func TestSearchNeedleGrepCountsByteOrderMarkedSources(t *testing.T) {
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, "a.py", "x = 'NEEDLE_LITERAL'\n")
	writeFile(t, repo, "b.py", "y = 'NEEDLE_LITERAL'\n")
	writeFile(t, repo, "le.py", string(utf16WithMark("z = 'NEEDLE_LITERAL'\n", binary.LittleEndian)))
	writeFile(t, repo, "other.py", string(utf16WithMark("w = 1\n", binary.LittleEndian)))
	// Binary outside the corpus holding the same two bytes: never a candidate.
	writeFile(t, repo, "image.bin", "\x89PNG\xff\xfe\x00\x00")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "needles")
	corpus := []string{"a.py", "b.py", "le.py", "other.py"}
	head := rev(t, repo, "HEAD")
	read, closeRead, err := openSearchContentReader(t.Context(), repo, head, true, nil, nil, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer closeRead()
	// The control: Git alone names only the UTF-8 files.
	if raw, err := gitutil.GrepFixedStringPaths(t.Context(), repo, head, "NEEDLE_LITERAL"); err != nil || len(raw) != 2 {
		t.Fatalf("control grep = %q, %v", raw, err)
	}
	index := &searchNeedleIndex{read: decodedContentReader(read), grep: newSearchNeedleGrep(t.Context(), repo, head, ignoreMatcher{}, corpus)}
	paths, ok := index.grep("NEEDLE_LITERAL")
	if !ok || !slices.Contains(paths, "le.py") || slices.Contains(paths, "image.bin") {
		t.Fatalf("candidates = %q, %v", paths, ok)
	}
	scan := index.locate("NEEDLE_LITERAL", paths, 2, 10)
	if !scan.complete || scan.occurrences != 3 || scan.files != 3 {
		t.Fatalf("occurrences/files = %d/%d (complete %v), want 3/3", scan.occurrences, scan.files, scan.complete)
	}
}

// A working tree large enough for Git's index preselection finds a
// Windows-1252 source by a term with letters outside ASCII, even when a UTF-8
// file also matches the term (so the search does not fall back to reading
// every file), and when the term starts with such a letter.
func TestSearchLargeWorktreeFindsWindows1252SourceByAccentedTerm(t *testing.T) {
	repo := t.TempDir()
	initRepo(t, repo)
	for index := 0; index < gitGrepFixtureFiles; index++ {
		writeFile(t, repo, fmt.Sprintf("filler/file_%05d.go", index), "package filler\n")
	}
	writeFile(t, repo, "cp.py", string(windows1252(t, "def measure():\n    return 1  # Größe Übermaß\n")))
	writeFile(t, repo, "utf8.py", "def other():\n    return 2  # Größe Übermaß\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "large worktree")
	for _, query := range []string{"Größe", "Übermaß"} {
		response, err := SearchRepository(t.Context(), repo, "test", query, SearchOptions{
			Worktree: true, Profile: ProfileSyntaxOnly, TopK: 5, MaxIndexedFiles: 2, DisableCache: true,
			minGitGrepFilesForTest: gitGrepFixtureFiles,
		})
		if err != nil {
			t.Fatal(err)
		}
		if !strings.HasPrefix(response.Stats.PreselectionBackend, "git-index-grep") || response.Stats.FilesContentRead >= gitGrepFixtureFiles {
			t.Fatalf("%s: expected the large worktree path without a full read: %+v", query, response.Stats)
		}
		found := map[string]bool{}
		for _, result := range response.Results {
			found[result.FilePath] = found[result.FilePath] || strings.Contains(result.Snippet, "# Größe Übermaß")
		}
		if !found["cp.py"] || !found["utf8.py"] {
			t.Fatalf("%s: results = %+v", query, response.Results)
		}
	}
}

// A UTF-16 Go file's build constraint is read decoded, as its UTF-8 twin's
// is: an integration-only file stays out of the default build.
func TestRustReadsDecodedGoBuildConstraints(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, "excluded.go", string(utf16WithMark("//go:build integration\n\npackage p\n\nfunc Excluded() {}\n", binary.LittleEndian)))
	writeFile(t, repo, "included.go", string(utf16WithMark("package p\n\nfunc Included() {}\n", binary.LittleEndian)))
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "constraints")
	for _, worktree := range []bool{false, true} {
		s, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: worktree, Profile: ProfileFull})
		if err != nil {
			t.Fatal(err)
		}
		var names []string
		for _, sym := range s.Symbols {
			names = append(names, sym.QualifiedName)
		}
		if !slices.Contains(names, "Included") || slices.Contains(names, "Excluded") {
			t.Fatalf("worktree=%v symbols = %q", worktree, names)
		}
	}
}

// Skip decisions read decoded text too: a UTF-16 file whose lines are long
// only at two bytes a character is not minified, as its UTF-8 twin is not.
func TestRustJudgesDecodedLineLengths(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	initRepo(t, repo)
	long := "x = '" + strings.Repeat("a", maxMinifiedLineLen*3/4) + "'\n"
	source := "def kept():\n    return 1\n" + strings.Repeat(long, 8)
	writeFile(t, repo, "wide.py", string(utf16WithMark(source, binary.LittleEndian)))
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "wide")
	s, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	for _, failure := range s.Header.PartialFailures {
		t.Errorf("reported %+v", failure)
	}
	if len(s.Symbols) == 0 || s.Symbols[0].QualifiedName != "kept" {
		t.Fatalf("symbols = %+v", s.Symbols)
	}
}

// Text no rule decodes is parsed as it is, as before decoding existed, so
// its diff is a complete comparison: removing its last function reports it.
func TestRustDiffKeepsUndecodedSourceChanges(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	initRepo(t, repo)
	header := "# \x81\x41\x81\x42\n"
	writeFile(t, repo, "sjis.py", header+"def gone():\n    return 2\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	base := rev(t, repo, "HEAD")
	// The last function goes: the head side declares nothing, which a parse
	// failure would make indistinguishable from an unreadable file.
	writeFile(t, repo, "sjis.py", header+"x = 1\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "head")
	result, err := AnalyzeGitRange(t.Context(), repo, base, rev(t, repo, "HEAD"), nil)
	if err != nil {
		t.Fatal(err)
	}
	var changes []string
	for _, file := range result.Files {
		for _, change := range file.Changes {
			changes = append(changes, change.Type+" "+change.Name)
		}
	}
	if !slices.Contains(changes, "removed gone") {
		t.Fatalf("changes = %q, warnings = %+v", changes, result.Warnings)
	}
}

// An extensionless UTF-16 script routes by its decoded shebang.
func TestRustRoutesDecodedShebang(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, "bin/tool", string(utf16WithMark("#!/usr/bin/env python3\ndef tool():\n    return 1\n", binary.LittleEndian)))
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "script")
	for _, worktree := range []bool{false, true} {
		s, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: worktree, Profile: ProfileFull})
		if err != nil {
			t.Fatal(err)
		}
		if len(s.Symbols) != 1 || s.Symbols[0].QualifiedName != "tool" || s.Symbols[0].Language != "Python" {
			t.Fatalf("worktree=%v symbols = %+v, failures = %+v", worktree, s.Symbols, s.Header.PartialFailures)
		}
	}
}

// A warm committed-tree query reads the byte-order-marked files from the
// snapshot its tree was indexed into, so it starts no Git scan for the marks,
// through the SQLite store and the cache entry alike. Only corpus paths the
// snapshot holds no record for -- here a UTF-16 Go file a build constraint
// excludes -- are scanned, so cold and warm queries still find the same files.
func TestWarmSearchReadsByteOrderMarksFromItsSnapshot(t *testing.T) {
	for _, store := range []string{"1", "0"} {
		for _, unrecorded := range []bool{false, true} {
			t.Run(fmt.Sprintf("store=%s/unrecorded=%v", store, unrecorded), func(t *testing.T) {
				t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
				t.Setenv(searchStoreEnv, store)
				repo := t.TempDir()
				initRepo(t, repo)
				writeFile(t, repo, "le.py", string(utf16WithMark("def measure_le():\n    return 1\n", binary.LittleEndian)))
				writeFile(t, repo, "plain.py", "def measure_plain():\n    return 2\n")
				query, want, wantScans := "measure_le", "le.py", 0
				if unrecorded {
					writeFile(t, repo, "tagged.go", string(utf16WithMark("//go:build integration\n\npackage p\n\n// excludedneedle\nfunc Tagged() {}\n", binary.LittleEndian)))
					query, want, wantScans = "excludedneedle", "tagged.go", 1
				}
				git(t, repo, "add", ".")
				git(t, repo, "commit", "-m", "marks")
				scans := 0
				byteOrderMarkScanHook = func() { scans++ }
				t.Cleanup(func() { byteOrderMarkScanHook = nil })
				search := func(cacheDir string) SearchResponse {
					t.Helper()
					response, err := SearchRepository(t.Context(), repo, "test-version", query, SearchOptions{
						Profile: ProfileFull, TopK: 5, IndexAllFiles: true, CacheDir: cacheDir,
					})
					if err != nil {
						t.Fatal(err)
					}
					found := false
					for _, result := range response.Results {
						found = found || result.FilePath == want
					}
					if !found {
						t.Fatalf("%s missing: %+v", want, response.Results)
					}
					return response
				}
				// Cold control: no snapshot of the tree yet; the file is found too.
				search(t.TempDir())
				cacheDir := t.TempDir()
				if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test-version", ProviderSnapshotOptions{Profile: ProfileFull}, cacheDir); err != nil {
					t.Fatal(err)
				}
				scans = 0
				indexed := search(cacheDir)
				if scans != 0 || !indexed.Stats.IndexCacheHit || indexed.Stats.PreselectionBackend != "index" || indexed.Stats.QueryFilesRead != 0 {
					t.Fatalf("indexed query scanned sources for marks: %d scans, stats %+v", scans, indexed.Stats)
				}
				removeSearchText(t, cacheDir)
				warm := search(cacheDir)
				if scans != wantScans || !warm.Stats.IndexCacheHit || warm.Stats.PreselectionBackend != "git-tree-grep" || warm.Stats.PreselectionPasses != 1 {
					t.Fatalf("warm query: %d byte-order-mark scans (want %d), stats %+v", scans, wantScans, warm.Stats)
				}
			})
		}
	}
}

// A file too large to parse keeps its byte-order mark on its record when the
// source streamed a raw prefix; either way search never takes the snapshot's
// word for it: the file is marked or left to be scanned.
func TestOversizeRecordKeepsItsByteOrderMark(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, "big.py", string(utf16WithMark("x = 1\n"+strings.Repeat("# filler line\n", 200), binary.LittleEndian)))
	writeFile(t, repo, "small.py", "y = 2\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "big")
	for _, worktree := range []bool{false, true} {
		s, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: worktree, Profile: ProfileFull, MaxParseBytes: 512})
		if err != nil {
			t.Fatal(err)
		}
		marks := map[string]bool{}
		for _, file := range s.Files {
			marks[file.Path] = file.ByteOrderMarked
		}
		if len(marks) != 2 || marks["small.py"] {
			t.Fatalf("worktree=%v marks = %v, failures = %+v", worktree, marks, s.Header.PartialFailures)
		}
		marked, unrecorded := byteOrderMarkCoverage(s, []string{"big.py", "small.py"})
		if !slices.Contains(append(marked, unrecorded...), "big.py") || slices.Contains(append(marked, unrecorded...), "small.py") {
			t.Fatalf("worktree=%v coverage marked=%q unrecorded=%q", worktree, marked, unrecorded)
		}
	}
}

// A generator's notice in a UTF-16 file is read decoded, as in its UTF-8
// twin, so search ranks both as generated.
func TestGeneratedNoticeIsReadDecoded(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	initRepo(t, repo)
	source := "// Code generated by protoc-gen-go. DO NOT EDIT.\n\npackage p\n\nfunc Gen() {}\n"
	writeFile(t, repo, "gen_utf8.go", source)
	writeFile(t, repo, "gen_utf16.go", string(utf16WithMark(source, binary.LittleEndian)))
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "generated")
	s, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	generated := map[string]bool{}
	for _, file := range s.Files {
		generated[file.Path] = file.Generated
	}
	if !generated["gen_utf8.go"] || !generated["gen_utf16.go"] {
		t.Fatalf("generated = %v", generated)
	}
}

// The change worker's byte offsets index the decoded text, so the Julia
// similarity body of a Windows-1252 file is sliced from it: a long accented
// comment before the function shifts the decoded offsets past the raw ones.
func TestRustChangeParserSlicesDecodedJulia(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	p, err := newChangeParser(t.Context(), time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer p.abort()
	body := "function sum_values(x,y)\n x + y\nend"
	for name, source := range map[string]string{
		"utf8":   "# " + strings.Repeat("é", 200) + "\n" + body + "\n",
		"cp1252": string(windows1252(t, "# "+strings.Repeat("é", 200)+"\n"+body+"\n")),
	} {
		entities, _, status, err := p.parse(t.Context(), "math.jl", source)
		if err != nil || status.ParseError || len(entities) != 1 {
			t.Fatalf("%s: entities = %+v, status = %+v, err = %v", name, entities, status, err)
		}
		if got := entities[0].similaritySource; got != body {
			t.Errorf("%s: similarity source = %q, want %q", name, got, body)
		}
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
}
