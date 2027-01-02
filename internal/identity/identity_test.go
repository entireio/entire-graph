package identity

import (
	"bufio"
	"bytes"
	"fmt"
	"os"
	"sort"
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
	r, want := parseVector(t, data)
	if got := r.Derive(); got != want || want == "" {
		t.Fatalf("Derive() = %q, want %q", got, want)
	}
}

// parseVector reads testdata/derive.txt. It splits lines as parseFile does,
// so a checkout that writes CRLF line endings reads the same vector.
func parseVector(t *testing.T, data []byte) (Revisions, string) {
	t.Helper()
	r := Revisions{Languages: map[string]string{}}
	want := ""
	scanner := bufio.NewScanner(bytes.NewReader(data))
	for scanner.Scan() {
		line := scanner.Text()
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		fields := strings.SplitN(line, " ", 3)
		switch {
		case fields[0] == "core" && len(fields) == 2:
			r.Core = fields[1]
		case fields[0] == "language" && len(fields) == 3:
			r.Languages[fields[2]] = fields[1]
		case fields[0] == "want" && len(fields) == 2:
			want = fields[1]
		default:
			t.Fatalf("unexpected vector line %q", line)
		}
	}
	if err := scanner.Err(); err != nil {
		t.Fatal(err)
	}
	return r, want
}

// TestVectorAndRevisionFilesReadTheSameWithCRLF feeds both readers the bytes
// a checkout with CRLF line endings produces: each must read the values the
// LF bytes give, with no carriage return left in any of them.
func TestVectorAndRevisionFilesReadTheSameWithCRLF(t *testing.T) {
	crlf := func(s string) []byte { return []byte(strings.ReplaceAll(s, "\n", "\r\n")) }
	vector := "# comment\ncore 7\nlanguage 2 C++\nlanguage 1 Visual Basic .NET\nwant 7-x\n"
	lfRevisions, lfWant := parseVector(t, []byte(vector))
	crRevisions, crWant := parseVector(t, crlf(vector))
	if crWant != lfWant || crRevisions.Derive() != lfRevisions.Derive() || crRevisions.Core != "7" {
		t.Fatalf("CRLF vector read as %+v want %q, LF as %+v want %q", crRevisions, crWant, lfRevisions, lfWant)
	}
	files := map[string]string{
		"revisions/core":                       "# core\nrevision: 7\n",
		"revisions/languages/cpp":              "# C++\nlanguage: C++\nrevision: 2\n",
		"revisions/languages/visual-basic-net": "language: Visual Basic .NET\nrevision: 1\n",
	}
	lfFS, crFS := fstest.MapFS{}, fstest.MapFS{}
	for name, content := range files {
		lfFS[name] = &fstest.MapFile{Data: []byte(content)}
		crFS[name] = &fstest.MapFile{Data: crlf(content)}
	}
	lf, err := Parse(lfFS)
	if err != nil {
		t.Fatal(err)
	}
	cr, err := Parse(crFS)
	if err != nil {
		t.Fatalf("Parse rejected CRLF revision files: %v", err)
	}
	if cr.Derive() != lf.Derive() || cr.Core != "7" || cr.Languages["C++"] != "2" {
		t.Fatalf("CRLF revision files read as %+v, LF as %+v", cr, lf)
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

func TestFamilyManifestValidation(t *testing.T) {
	before := Current().Derive()
	if _, err := parseFamilyManifest(FamilyManifest()); err != nil {
		t.Fatal(err)
	}
	manifest := strings.ReplaceAll(FamilyManifest(), "\r\n", "\n")
	if _, err := parseFamilyManifest(strings.ReplaceAll(manifest, "\n", "\r\n")); err != nil {
		t.Fatalf("CRLF manifest: %v", err)
	}
	for _, row := range []string{
		"", "no separator\n", "|Go\n", "off|Go\n", "all|Go\n", "go,other|Go\n",
		"go |Go\n", "go|Unknown\n", "go|Go,Go\n", "go|Go,\n", "rust|Go\n",
		"go|Go\nother|Go\n",
	} {
		bad := strings.Replace(manifest, "go|Go\n", row, 1)
		if _, err := parseFamilyManifest(bad); err == nil {
			t.Errorf("accepted manifest with Go row %q", row)
		}
	}
	if Current().Derive() != before {
		t.Fatal("validating the family registry changed the published identity")
	}
}

func parseFamilyManifest(manifest string) (map[string]bool, error) {
	languages := Current().Languages
	families := make(map[string]bool)
	for line := range strings.Lines(manifest) {
		family, members, ok := strings.Cut(strings.TrimSuffix(strings.TrimSuffix(line, "\n"), "\r"), "|")
		if !ok || family == "" || family == "off" || family == "all" || families[family] {
			return nil, fmt.Errorf("invalid or duplicate graph family %q", family)
		}
		for _, r := range family {
			if r != '_' && (r < 'a' || r > 'z') {
				return nil, fmt.Errorf("invalid graph family %q", family)
			}
		}
		families[family] = true
		for language := range strings.SplitSeq(members, ",") {
			if _, ok := languages[language]; !ok {
				return nil, fmt.Errorf("unknown or duplicate language %q in graph family %q", language, family)
			}
			delete(languages, language)
		}
	}
	if len(languages) != 0 {
		var missing []string
		for language := range languages {
			missing = append(missing, language)
		}
		sort.Strings(missing)
		return nil, fmt.Errorf("languages without a graph family: %s", strings.Join(missing, ", "))
	}
	return families, nil
}
