package identity

import (
	"os"
	"strings"
	"testing"
	"testing/fstest"
	"unicode"
)

// TestDeriveVector checks the derivation against the vector the Rust engine
// checks too, so both sides compute one string from the same files.
func TestDeriveVector(t *testing.T) {
	data, err := os.ReadFile("testdata/derive.txt")
	if err != nil {
		t.Fatal(err)
	}
	r := Revisions{Languages: map[string]string{}}
	want := ""
	for _, line := range strings.Split(string(data), "\n") {
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		fields := strings.SplitN(line, " ", 3)
		switch fields[0] {
		case "core":
			r.Core = fields[1]
		case "language":
			r.Languages[fields[2]] = fields[1]
		case "want":
			want = fields[1]
		}
	}
	if got := r.Derive(); got != want || want == "" {
		t.Fatalf("Derive() = %q, want %q", got, want)
	}
}

// TestRevisionContract holds the external contract of identity_revision: one
// opaque string of at most 128 characters with no control characters, that
// changes whenever any language revision or the core revision changes.
func TestRevisionContract(t *testing.T) {
	got := Revision()
	if got == "" || len(got) > 128 {
		t.Fatalf("Revision() = %q", got)
	}
	for _, c := range got {
		if unicode.IsControl(c) {
			t.Fatalf("Revision() %q has a control character", got)
		}
	}
	base := Current()
	if base.Derive() != got {
		t.Fatalf("Current().Derive() = %q, Revision() = %q", base.Derive(), got)
	}
	seen := map[string]string{got: "base"}
	note := func(label string, r Revisions) {
		t.Helper()
		value := r.Derive()
		if previous, ok := seen[value]; ok {
			t.Fatalf("%s derives %q, as %s does", label, value, previous)
		}
		seen[value] = label
	}
	bumped := base.clone()
	bumped.Core = "999"
	note("core bump", bumped)
	for language, revision := range base.Languages {
		bumped := base.clone()
		bumped.Languages[language] = revision + "0"
		note("bump of "+language, bumped)
	}
	added := base.clone()
	added.Languages["Brand New"] = "1"
	note("added language", added)
}

func TestSetForTestRestores(t *testing.T) {
	before := Revision()
	bumped := Current()
	bumped.Languages["Go"] = "77"
	restore := SetForTest(bumped)
	if revision, _ := Language("Go"); revision != "77" || Revision() == before {
		t.Fatalf("SetForTest did not apply: Go=%q revision=%q", revision, Revision())
	}
	restore()
	if Revision() != before {
		t.Fatalf("restore left %q, want %q", Revision(), before)
	}
}

func TestParseRejectsMalformedFiles(t *testing.T) {
	good := "revision: 3\n"
	for name, files := range map[string]map[string]string{
		"core not a counter":   {"revisions/core": "revision: 03\n"},
		"unknown key":          {"revisions/core": good, "revisions/languages/go": "language: Go\nrevison: 1\n"},
		"file name not slug":   {"revisions/core": good, "revisions/languages/golang": "language: Go\nrevision: 1\n"},
		"missing language":     {"revisions/core": good, "revisions/languages/go": "revision: 1\n"},
		"revision not counter": {"revisions/core": good, "revisions/languages/go": "language: Go\nrevision: one\n"},
		"key twice":            {"revisions/core": good, "revisions/languages/go": "language: Go\nrevision: 1\nrevision: 2\n"},
	} {
		fsys := fstest.MapFS{}
		for path, content := range files {
			fsys[path] = &fstest.MapFile{Data: []byte(content)}
		}
		if _, ok := files["revisions/languages/go"]; !ok {
			fsys["revisions/languages"] = &fstest.MapFile{Mode: 0o755 | 1<<31}
		}
		if _, err := Parse(fsys); err == nil {
			t.Errorf("%s: Parse accepted it", name)
		}
	}
}

func TestSlug(t *testing.T) {
	for language, want := range map[string]string{
		"C++": "cpp", "C#": "csharp", "F#": "fsharp", "Visual Basic .NET": "visual-basic-net",
		"Objective-C": "objective-c", "Common Lisp": "common-lisp", "Go": "go",
	} {
		if got := Slug(language); got != want {
			t.Errorf("Slug(%q) = %q, want %q", language, got, want)
		}
	}
}
