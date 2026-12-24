package sem

import (
	"bytes"
	"errors"
	"os"
	"strings"
	"testing"
	"time"
)

// analyzeEdit commits base and then edited as path, and returns the diff
// between the two commits as "type kind name" lines.
func analyzeEdit(t *testing.T, path, base, edited string) ([]string, Result) {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, path, base)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	write(t, repo, path, edited)
	git(t, repo, "commit", "-am", "edit")
	result, err := AnalyzeGitRange(t.Context(), repo, "HEAD~1", "HEAD", nil)
	if err != nil {
		t.Fatal(err)
	}
	var changes []string
	for _, file := range result.Files {
		for _, change := range file.Changes {
			changes = append(changes, change.Type+" "+change.Kind+" "+change.Name)
		}
	}
	return changes, result
}

func replaceAll(t *testing.T, source string, edits ...string) string {
	t.Helper()
	for i := 0; i+1 < len(edits); i += 2 {
		if !strings.Contains(source, edits[i]) {
			t.Fatalf("fixture text %q missing", edits[i])
		}
		source = strings.Replace(source, edits[i], edits[i+1], 1)
	}
	return source
}

// The Rust change worker's per-language table lives in
// rust/graph-core/src/raw_change_tests.rs. These cases check that the diff
// itself uses its keys: a comment-only edit and a whitespace-only edit report
// nothing, and an edit inside one method reports that method and not its class.
func TestAnalyzeReportsOnlyRealChanges(t *testing.T) {
	for _, tc := range []struct {
		name, path, base string
		comment, space   []string
		edit             []string
		want             string
	}{
		{
			name: "go", path: "p.go",
			base:    "package p\n\ntype T struct{}\n\nfunc (t T) M() int {\n\treturn 1\n}\n\nfunc F() int {\n\treturn 2\n}\n",
			comment: []string{"\treturn 1", "\t// note\n\treturn 1", "\nfunc F", "\n// between\n\nfunc F"},
			space:   []string{"return 1", "return  1", "F() int {", "F() int{", "\nfunc F", "\n\n\nfunc F"},
			edit:    []string{"return 1", "return 3"},
			want:    "body_changed method T.M",
		},
		{
			name: "rust", path: "lib.rs",
			base:    "struct S;\n\nimpl S {\n    fn m(&self) -> i32 {\n        1\n    }\n}\n\nfn f(){\n    let _ = 2;\n}\n",
			comment: []string{"        1\n", "        // note\n        1\n", "\nfn f", "\n// between\n\nfn f"},
			space:   []string{"fn f(){", "fn f() {"},
			edit:    []string{"        1\n", "        3\n"},
			want:    "body_changed method S.m",
		},
		{
			name: "python", path: "m.py",
			base:    "class C:\n    def m(self):\n        return 1\n\n\ndef f():\n    return 2\n",
			comment: []string{"        return 1", "        # note\n        return 1", "\ndef f", "\n# between\n\ndef f"},
			space:   []string{"return 1", "return  1", "\ndef f", "\n\n\ndef f"},
			edit:    []string{"return 1", "return 3"},
			want:    "body_changed method C.m",
		},
		{
			name: "java", path: "C.java",
			base:    "class C {\n    int m() {\n        return 1;\n    }\n\n    int f() {\n        return 2;\n    }\n}\n",
			comment: []string{"        return 1;", "        // note\n        return 1;", "    int f", "    /* between */\n\n    int f"},
			space:   []string{"return 1;", "return  1 ;", "f() {", "f(){"},
			edit:    []string{"return 1", "return 3"},
			want:    "body_changed method C.m",
		},
		{
			name: "typescript", path: "a.ts",
			base:    "class C {\n  m(): number {\n    return 1;\n  }\n}\n\nfunction f(): number {\n  return 2;\n}\n",
			comment: []string{"    return 1;", "    // note\n    return 1;", "\nfunction f", "\n// between\n\nfunction f"},
			space:   []string{"return 1;", "return  1 ;", "f(): number {", "f():number{"},
			edit:    []string{"return 1", "return 3"},
			want:    "body_changed method C.m",
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			for _, variant := range []struct {
				label string
				edits []string
				want  []string
			}{
				{"comment", tc.comment, nil},
				{"whitespace", tc.space, nil},
				{"edit", tc.edit, []string{tc.want}},
			} {
				got, result := analyzeEdit(t, tc.path, tc.base, replaceAll(t, tc.base, variant.edits...))
				if strings.Join(got, "\n") != strings.Join(variant.want, "\n") {
					t.Errorf("%s: changes = %q, want %q (files %#v)", variant.label, got, variant.want, result.Files)
				}
			}
		})
	}
}

func TestAnalyzeReportsDecorationChanges(t *testing.T) {
	for _, tc := range []struct {
		name, path, base string
		edit             []string
		want             string
	}{
		{"rust attribute", "lib.rs", "struct S;\n\nimpl S {\n    fn m(&self) -> i32 {\n        1\n    }\n}\n", []string{"    fn m", "    #[inline]\n    fn m"}, "decoration_changed method S.m"},
		{"rust doc comment", "lib.rs", "struct S;\n\nimpl S {\n    fn m(&self) -> i32 {\n        1\n    }\n}\n", []string{"    fn m", "    /// Docs.\n    fn m"}, "decoration_changed method S.m"},
		{"python decorator", "m.py", "class C:\n    def m(self):\n        return 1\n", []string{"    def m", "    @staticmethod\n    def m"}, "decoration_changed method C.m"},
		{"go doc comment", "p.go", "package p\n\nfunc F() int {\n\treturn 2\n}\n", []string{"\nfunc F", "\n// F returns two.\nfunc F"}, "decoration_changed function F"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got, result := analyzeEdit(t, tc.path, tc.base, replaceAll(t, tc.base, tc.edit...))
			if len(got) != 1 || got[0] != tc.want {
				t.Fatalf("changes = %q, want %q (files %#v)", got, tc.want, result.Files)
			}
			var out bytes.Buffer
			WriteText(&out, result)
			if !strings.Contains(out.String(), "decoration changed") {
				t.Fatalf("text output does not name the decoration change:\n%s", out.String())
			}
		})
	}
}

// Whitespace inside a string literal is content, not layout.
func TestAnalyzeKeepsStringWhitespaceChanges(t *testing.T) {
	base := "package p\n\nfunc F() string {\n\treturn \"a b\"\n}\n"
	got, _ := analyzeEdit(t, "p.go", base, strings.Replace(base, "\"a b\"", "\"a  b\"", 1))
	if strings.Join(got, "\n") != "body_changed function F" {
		t.Fatalf("changes = %q", got)
	}
}

func TestAnalyzeLabelsGeneratedFiles(t *testing.T) {
	for _, tc := range []struct {
		header    string
		generated bool
	}{
		{"// Code generated by stringer; DO NOT EDIT.\n\n", true},
		{"// @generated by protoc\n\n", true},
		{"// Hand-written; generated tables live elsewhere.\n\n", false},
	} {
		base := tc.header + "package p\n\nfunc F() int {\n\treturn 2\n}\n"
		_, result := analyzeEdit(t, "p.go", base, strings.Replace(base, "return 2", "return 3", 1))
		if len(result.Files) != 1 || GeneratedFiles(result.Warnings)["p.go"] != tc.generated {
			t.Fatalf("%q: files = %#v, warnings = %#v, want generated=%v", tc.header, result.Files, result.Warnings, tc.generated)
		}
		var out bytes.Buffer
		WriteText(&out, result)
		if strings.Contains(out.String(), "(Go, generated)") != tc.generated || strings.Contains(out.String(), GeneratedFileCode) {
			t.Fatalf("%q: text output:\n%s", tc.header, out.String())
		}
	}
}

// A call to a function-like macro a repository header defines may stringify
// its arguments, so its spacing counts; a function a header declares does not.
func TestAnalyzeKeepsSpacingInRepositoryMacroCalls(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "include/render.h", "#define render(x) #x\nint helper(int a);\n")
	base := "#include \"render.h\"\n\nconst char *f(int a, int b) {\n\treturn render(a + b);\n}\n\nint g(int a) {\n\treturn helper(a+1);\n}\n"
	write(t, repo, "a.c", base)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	for _, tc := range []struct{ from, to, want string }{
		{"render(a + b)", "render(a+b)", "body_changed function f"},
		{"helper(a+1)", "helper(a + 1)", ""},
	} {
		write(t, repo, "a.c", strings.Replace(base, tc.from, tc.to, 1))
		git(t, repo, "commit", "-am", tc.to)
		result, err := AnalyzeGitRange(t.Context(), repo, "HEAD~1", "HEAD", nil)
		if err != nil {
			t.Fatal(err)
		}
		var got []string
		for _, file := range result.Files {
			for _, change := range file.Changes {
				got = append(got, change.Type+" "+change.Kind+" "+change.Name)
			}
		}
		if strings.Join(got, "\n") != tc.want {
			t.Errorf("%s -> %s: changes = %q, want %q", tc.from, tc.to, got, tc.want)
		}
		write(t, repo, "a.c", base)
		git(t, repo, "commit", "-am", "restore")
	}
}

func TestRepositoryHeaderMacrosWritesAndRemovesTheList(t *testing.T) {
	p := &changeParser{}
	p.setHeaderMacros([]string{"render", "wrap"})
	data, err := os.ReadFile(p.headerMacros)
	if err != nil || string(data) != "render\nwrap" {
		t.Fatalf("list file = %q, %v", data, err)
	}
	path := p.headerMacros
	if err := p.finish(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("list file not removed: %v", err)
	}
	// A failed lookup selects the spelling rule: no list.
	if _, ok := repositoryHeaderMacros(t.Context(), time.Time{}, t.TempDir(), "HEAD"); ok {
		t.Fatal("lookup outside a repository succeeded")
	}
}

// A UTF-16 file's generated-code marker is read from its decoded text.
func TestAnalyzeLabelsDecodedGeneratedFiles(t *testing.T) {
	utf16 := func(text string) string {
		out := []byte{0xFF, 0xFE}
		for _, r := range text {
			out = append(out, byte(r), byte(r>>8))
		}
		return string(out)
	}
	base := "// <auto-generated>\nclass C {\n    int M() { return 1; }\n}\n"
	_, result := analyzeEdit(t, "a.cs", utf16(base), utf16(strings.Replace(base, "return 1", "return 2", 1)))
	if !GeneratedFiles(result.Warnings)["a.cs"] {
		t.Fatalf("UTF-16 generated file not labelled: warnings = %#v", result.Warnings)
	}
}
