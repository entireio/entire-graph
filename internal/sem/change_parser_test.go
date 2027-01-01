package sem

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type changeParseInput struct{ bytes.Buffer }

func (*changeParseInput) Close() error { return nil }

func TestChangeParseProtocol(t *testing.T) {
	var input changeParseInput
	reply := `{"sequence":1,"language":"Go","entities":[],"warnings":[],"failures":[{"code":"E_PARSE_DEPTH_EXCEEDED","detail":"depth limit"}]}`
	w := &parsePipe{stdin: &input, out: json.NewDecoder(strings.NewReader(reply + "\n" + reply))}
	path, src := "odd\n\xff.go", "package p\n// \xff\x00\n"
	_, _, status, err := w.request(path, "Go", "Go", src)
	if err != nil || !status.ParseError || !status.Partial || !status.DepthExceeded || status.Detail != "depth limit" {
		t.Fatalf("status = %+v, err = %v", status, err)
	}
	for _, want := range []string{path, "Go", src} {
		var n uint32
		if err := binary.Read(&input, binary.LittleEndian, &n); err != nil || int(n) != len(want) || string(input.Next(len(want))) != want {
			t.Fatalf("bad framing for %q", want)
		}
	}
	if _, _, _, err := w.request(path, "Go", "Go", src); err == nil {
		t.Fatal("accepted replayed response")
	}
	if _, _, _, err := w.request(path, "Go", "Go", src); !errors.Is(err, io.EOF) {
		t.Fatalf("expected broken pipe to fail the scan, got %v", err)
	}
}

// A header Go sends as C moves to Objective-C when the companion's C grammar
// rejects it and the Objective-C grammar reads an @ literal in it.
func TestRustChangeParserObjectiveCHeader(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	ctx := context.Background()
	p, err := newChangeParser(ctx, time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer p.abort()
	got, lang, status, err := p.parse(ctx, "sample.h", `static id value(void) { return @"ok"; }`)
	if err != nil || status.ParseError || lang != "Objective-C" || len(got) != 1 || got[0].Name != "value" {
		t.Fatalf("got %v, %s, %+v, %v", got, lang, status, err)
	}
	// Objective-C inside `#if 0` is removed by the preprocessor, so a broken
	// header stays C.
	dead := "#if 0\nstatic id value(void) { return @\"ok\"; }\n#endif\nint broken( ;\n"
	got, lang, status, err = p.parse(ctx, "sample.h", dead)
	if err != nil || !status.ParseError || lang != "C" || len(got) != 0 {
		t.Fatalf("dead block: got %v, %s, %+v, %v", got, lang, status, err)
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
}

func TestRustChangeParserHeaderDialect(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	ctx := context.Background()
	p, err := newChangeParser(ctx, time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer p.abort()
	for _, tc := range []struct{ src, language string }{
		{"struct Service { void fetch() {} };", "C++"},
		{"struct Service { void fetch(); };", "C++"},
		{"// std::string\nint read(void);", "C"},
		{"#ifdef __cplusplus\nextern \"C\" {\n#endif\nint read(void);\n#ifdef __cplusplus\n}\n#endif\n", "C"},
	} {
		got, lang, status, err := p.parse(ctx, "b.h", tc.src)
		if err != nil || status.ParseError || lang != tc.language {
			t.Fatalf("%q: got %v, %s, %+v, %v", tc.src, got, lang, status, err)
		}
		if lang == "C++" && (len(got) != 2 || got[1].Name != "Service.fetch" || got[1].Kind != "method") {
			t.Errorf("%q: missing method in %+v", tc.src, got)
		}
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
}

func TestRustChangeParserGolden(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	ctx := context.Background()
	p, err := newChangeParser(ctx, time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer p.abort()
	var golden bytes.Buffer
	encoder := json.NewEncoder(&golden)
	encoder.SetIndent("", "  ")
	for _, tc := range []struct{ path, src string }{
		{"lib.h", "namespace lib { int read(int x) { return x; } }\n"},
		{"lib.h", "@interface Widget : NSObject\n@end\n"},
		{"lib.c", "int read(int x) { return x; }\n"},
		{"empty.go", ""},
		{"decorated.py", "@wrap(1)\ndef read(x):\n    return x\n"},
		{"generic.cpp", "template<class T>\nT copy(T x) { return x; }\n"},
		{"fences.md", "~~~ts\n# hidden\n~~~\n# Title\n"},
		{"Panel.vue", "<template><div id='root' /></template>\n<script setup lang='ts'>\nfunction open() {}\n</script>\n"},
		{"Unsupported.vue", "<script lang='coffee'>x = 1</script>"},
		{"migration.sql", cockroachMigration},
		{"query.sql", "SELECT * FROM things qualify LIMIT 1;\n"},
		{"bad.go", "package p\nfunc Broken(\n"},
		{"math.jl", "function sum_values(x,y)\n x + y\nend\n"},
		{"sample.ts", "function f(x: number): number;\nfunction f(x: number) { return x; }\n"},
		{"path\n\xff.py", "# \xff\n" + strings.Repeat("# padding\n", 8000) + "def greet():\n    pass\n"},
	} {
		got, lang, status, err := p.parse(ctx, tc.path, tc.src)
		if err != nil {
			t.Fatalf("%q: %v", tc.path, err)
		}
		type metadata struct {
			DeclarationLine, NameLine int
			SimilaritySource          string
			Local, Bodyless           bool
		}
		var private []metadata
		for _, e := range got {
			private = append(private, metadata{e.declarationLine, e.nameLine, e.similaritySource, e.Local, e.bodyless})
		}
		if err := encoder.Encode(struct {
			Path, Language string
			Status         ParseStatus
			Entities       []Entity
			Metadata       []metadata
		}{tc.path, lang, status, got, private}); err != nil {
			t.Fatal(err)
		}
	}
	if len(p.idle) != 1 {
		t.Errorf("started %d workers for sequential calls", len(p.idle))
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
	const path = "testdata/rust-change-parser.golden"
	if *updateGolden {
		if err := os.WriteFile(path, golden.Bytes(), 0644); err != nil {
			t.Fatal(err)
		}
		return
	}
	want, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if golden.String() != strings.ReplaceAll(string(want), "\r\n", "\n") {
		t.Fatalf("Rust change parser differs from %s (inspect before regenerating with -update)\n%s", path, golden.Bytes())
	}
}

func TestRustChangeParserVerilog(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	p, err := newChangeParser(t.Context(), time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer p.abort()
	for _, tc := range []struct{ src, want string }{{"module chip; endmodule", "Verilog"}, {"module main\nfn main() {}", "V"}} {
		_, language, _, err := p.parse(t.Context(), "chip.v", tc.src)
		if err != nil || language != tc.want {
			t.Fatalf("got %q err=%v want %q", language, err, tc.want)
		}
	}
	if _, language, status, err := p.parse(t.Context(), "broken.V", "module chip(input clk);"); err != nil || language != "Verilog" || !status.ParseError || status.Code != "E_PARSE_ERROR" {
		t.Fatalf("incomplete module: language=%s status=%+v err=%v", language, status, err)
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
}

func TestRustChangeParserSharedExtensions(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	p, err := newChangeParser(t.Context(), time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	defer p.abort()
	for _, tc := range []struct{ path, src, want string }{
		{"foo.m", "function y = foo(x)\n  y = x;\nend\n", "MATLAB"},
		{"ctrl.m", "@implementation Foo\n- (int)bar { return 1; }\n@end\n", "Objective-C"},
		{"shader.fs", "#version 330\nvoid main() {}\n", "GLSL"},
		{"forth.fs", ": square ( n -- n ) dup * ;\n", "Forth"},
		{"a.fs", "module M\nlet f x = x + 1\n", "F#"},
	} {
		_, language, status, err := p.parse(t.Context(), tc.path, tc.src)
		if err != nil || language != tc.want || status.ParseError {
			t.Fatalf("%s: language=%q status=%+v err=%v want %q", tc.path, language, status, err, tc.want)
		}
	}
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
}

func TestRustRefinedLanguageIsBoundToExtension(t *testing.T) {
	for _, tc := range []struct {
		path, requested, replied string
		want                     bool
	}{
		{"a.go", "Go", "Go", true},
		{"chip.V", "V", "Verilog", true},
		{"a.pp", "Puppet", "Pascal", true},
		{"foo.M", "Objective-C", "MATLAB", true},
		{"a.fs", "F#", "GLSL", true},
		{"a.fs", "F#", "Forth", true},
		{"a.h", "Objective-C", "MATLAB", false},
		{"a.h", "C", "C++", true},
		{"a.c", "C", "C++", false},
		{"a.fsx", "F#", "GLSL", false},
		{"a.m", "Objective-C", "GLSL", false},
		{"a.fs", "F#", "MATLAB", false},
		{"a.go", "Go", "Rust", false},
	} {
		if got := rustRefinedLanguage(tc.path, tc.requested, tc.replied); got != tc.want {
			t.Errorf("rustRefinedLanguage(%q, %q, %q) = %v, want %v", tc.path, tc.requested, tc.replied, got, tc.want)
		}
	}
}

// TestMLanguageIsOneDecisionForSnapshotsAndDiffs: a diff reads a .m file in
// the language a snapshot of the same tree reads it, each side by the
// verdict of its own tree.
func TestMLanguageIsOneDecisionForSnapshotsAndDiffs(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	matlabLike := "function y = f(x)\ny = x;\nend\n"
	language := func(files []FileRecord, path string) string {
		for _, f := range files {
			if f.Path == path {
				return f.Language
			}
		}
		return ""
	}
	commit := func(repo string, files map[string]string) {
		for p, body := range files {
			if err := os.WriteFile(filepath.Join(repo, p), []byte(body), 0o644); err != nil {
				t.Fatal(err)
			}
		}
		git(t, repo, "add", "-A")
		git(t, repo, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "change")
	}
	// The change parser as the diff drives it, with the tree's verdicts.
	engine, err := rustEnginePath()
	if err != nil {
		t.Fatal(err)
	}
	parsed := func(repo, rev, path, content string) string {
		verdicts, err := treeMVerdicts(t.Context(), engine, repo, rev, nil)
		if err != nil {
			t.Fatal(err)
		}
		parser, err := newChangeParser(t.Context(), time.Time{})
		if err != nil {
			t.Fatal(err)
		}
		defer parser.abort()
		_, got, _, err := parser.parseIn(t.Context(), path, content, verdicts, nil)
		if err != nil {
			t.Fatal(err)
		}
		return got
	}
	// An interface file makes the repository Objective-C, a MATLAB-looking
	// .m too.
	repo := identityTestRepo(t, map[string]string{"App.xib": "<document/>\n", "f.m": "X(red)\n"})
	if _, _, files := snapshotBytesWithWorkers(t, repo, 1); language(files, "f.m") != "Objective-C" {
		t.Fatalf("snapshot reads f.m as %q", language(files, "f.m"))
	}
	if got := parsed(repo, "HEAD", "f.m", "X(red)\n"); got != "Objective-C" {
		t.Fatalf("diff reads f.m as %q", got)
	}
	// MATLAB data make the repository MATLAB, a call-only .m too.
	repo = identityTestRepo(t, map[string]string{"data.mat": "x", "calls.m": "X(red)\n"})
	if _, _, files := snapshotBytesWithWorkers(t, repo, 1); language(files, "calls.m") != "MATLAB" {
		t.Fatalf("snapshot reads calls.m as %q", language(files, "calls.m"))
	}
	if got := parsed(repo, "HEAD", "calls.m", "X(red)\n"); got != "MATLAB" {
		t.Fatalf("diff reads calls.m as %q", got)
	}
	// The first interface file: the base reads f.m as MATLAB, the head as
	// Objective-C, each by its own tree; the head's Objective-C parse fails,
	// so the diff reports that file instead of mixing languages.
	repo = identityTestRepo(t, map[string]string{"f.m": "X(red)\n", "g.m": matlabLike})
	commit(repo, map[string]string{"View.xib": "<document/>\n", "f.m": "X(red)\nX(blue)\n"})
	if got := parsed(repo, "HEAD~1", "f.m", "X(red)\n"); got != "MATLAB" {
		t.Fatalf("the base reads f.m as %q", got)
	}
	if got := parsed(repo, "HEAD", "f.m", "X(red)\n"); got != "Objective-C" {
		t.Fatalf("the head reads f.m as %q", got)
	}
	res, err := AnalyzeGitRange(t.Context(), repo, "HEAD~1", "HEAD", nil)
	if err != nil {
		t.Fatal(err)
	}
	failed := false
	for _, w := range res.Warnings {
		failed = failed || (w.Code == "E_PARSE_ERROR" && w.FilePath == "f.m")
		if w.Code == mLanguageFallbackCode {
			t.Fatalf("the diff fell back: %+v", w)
		}
	}
	if !failed {
		t.Fatalf("the head's f.m was not read as Objective-C: %+v", res)
	}
}

// TestDiffVerdictAppliesTheIndexPolicy: a path the index policy drops gives
// no evidence to the diff, as to a snapshot.
func TestDiffVerdictAppliesTheIndexPolicy(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	engine, err := rustEnginePath()
	if err != nil {
		t.Fatal(err)
	}
	repo := identityTestRepo(t, map[string]string{"ignored/App.xib": "<document/>\n", "f.m": "X(red)\n", "g.m": "function y = g(x)\ny = x;\nend\n"})
	admit := func(p string) bool { return !strings.HasPrefix(p, "ignored/") }
	verdicts, err := treeMVerdicts(t.Context(), engine, repo, "HEAD", admit)
	if err != nil {
		t.Fatal(err)
	}
	if v := verdicts["f.m"]; v.Language != "MATLAB" {
		t.Fatalf("f.m: %+v", v)
	}
	all, err := treeMVerdicts(t.Context(), engine, repo, "HEAD", nil)
	if err != nil {
		t.Fatal(err)
	}
	if v := all["f.m"]; v.Language != "Objective-C" {
		t.Fatalf("without the policy f.m: %+v", v)
	}
}
