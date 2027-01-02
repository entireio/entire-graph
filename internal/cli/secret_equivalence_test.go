package cli

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"unicode/utf16"

	"github.com/entireio/entire-graph/internal/redact"
	"github.com/entireio/entire-graph/internal/sem"
)

// TestRedactionEnginesAgree runs every case-table row the Rust engine parses,
// plus generated rows whose credential URL is split across comment and blank
// gaps of every width around the old look-ahead bound, through both output paths,
// the Rust engine's symbol records and the Go quoted-source rule that def and
// query show. Every signature must appear in the Go output of its file
// exactly, whitespace normalized as signatures are; the only difference
// allowed is how a mask is written. A record shows <redacted> for a whole
// value, quoted source keeps the quotes and the + or comments between the
// pieces of a run and masks each piece (or, for a credential line inside a
// longer literal, that line). A literal one path masks and the other shows
// fails the match.
func TestRedactionEnginesAgree(t *testing.T) {
	data, err := os.ReadFile(filepath.Join("..", "redact", "testdata", "secret-cases.json"))
	if err != nil {
		t.Fatal(err)
	}
	var cases struct {
		SecretParts []string `json:"secret_parts"`
		PlainParts  []string `json:"plain_secret_parts"`
		Bindings    []struct {
			Name     string `json:"name"`
			Lang     string `json:"lang"`
			File     string `json:"file"`
			Source   string `json:"source"`
			Encoding string `json:"encoding"`
		} `json:"bindings"`
	}
	if err := json.Unmarshal(data, &cases); err != nil {
		t.Fatal(err)
	}
	secret := strings.Join(cases.SecretParts, "")
	plain := strings.Join(cases.PlainParts, "")

	type row struct{ name, path, source, encoding string }
	var rows []row
	for i, binding := range cases.Bindings {
		// YAML records carry no values, and a row with no language is a
		// file the engine does not parse: the quoted-source half only.
		if binding.Lang == "" || binding.Lang == "YAML" {
			continue
		}
		path := fmt.Sprintf("rows/%03d%s", i, filepath.Ext(binding.File))
		rows = append(rows, row{binding.Name, path, strings.ReplaceAll(strings.ReplaceAll(binding.Source, "{S}", secret), "{P}", plain), binding.Encoding})
	}
	url := func(gap string) string {
		return `"postgres` + `://app:"` + gap + `"` + secret + `@db.example.invalid/x"`
	}
	// A gap of exactly width bytes in lines of at most 80, each line led by
	// lead (a line comment's marker, or nothing): a 100,000-byte line would
	// read as minified and carry no records.
	lines := func(width int, lead string) string {
		var gap strings.Builder
		for gap.Len() < width {
			line := lead + strings.Repeat(" ", max(0, min(79, width-gap.Len()-1)-len(lead)))
			if gap.Len()+len(line)+1 > width {
				line = strings.Repeat(" ", width-gap.Len()-1)
			}
			gap.WriteString(line + "\n")
		}
		return gap.String()
	}
	for _, width := range []int{0, 511, 512, 513, 4096, 100_000} {
		rows = append(rows,
			row{fmt.Sprintf("js block comment %d", width), fmt.Sprintf("gaps/block%d.js", width),
				"function block(url = " + url(" + /*"+lines(width, "")+"*/ ") + `, mode = "fast") {}` + "\n", ""},
			row{fmt.Sprintf("js line comments %d", width), fmt.Sprintf("gaps/line%d.js", width),
				"function line(url = " + url(" + //\n"+lines(width, "//")) + `, mode = "fast") {}` + "\n", ""},
			row{fmt.Sprintf("js blank gap %d", width), fmt.Sprintf("gaps/blank%d.js", width),
				"function blank(url = " + url(" +"+lines(width, "")) + `, mode = "fast") {}` + "\n", ""},
			row{fmt.Sprintf("python hash comments %d", width), fmt.Sprintf("gaps/hash%d.py", width),
				"def hashed(url=(" + url("  #\n"+lines(width, "#")) + `), mode="fast"): pass` + "\n", ""},
			row{fmt.Sprintf("python blank gap %d", width), fmt.Sprintf("gaps/blank%d.py", width),
				"def blank(url=(" + url(lines(width, "")) + `), mode="fast"): pass` + "\n", ""},
		)
	}

	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Redaction Test")
	git(t, repo, "config", "user.email", "redaction@example.invalid")
	for _, r := range rows {
		write(t, repo, r.path, string(encodeRow(r.source, r.encoding)))
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "rows")

	var out, diagnostics bytes.Buffer
	if err := Run(t.Context(), Options{
		Version: "redaction-test",
		Env:     EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
		Stdout:  &out,
		Stderr:  &diagnostics,
	}, []string{"symbols", "--format", "ndjson", "--repo", repo}); err != nil {
		t.Fatalf("symbols: %v\n%s", err, diagnostics.String())
	}
	signatures := map[string][]string{}
	scanner := bufio.NewScanner(&out)
	scanner.Buffer(nil, 1<<24)
	for scanner.Scan() {
		var record struct {
			RecordType string `json:"record_type"`
			FilePath   string `json:"file_path"`
			Signature  string `json:"signature"`
		}
		if err := json.Unmarshal(scanner.Bytes(), &record); err != nil {
			t.Fatal(err)
		}
		if record.RecordType == "symbol" && record.Signature != "" {
			signatures[record.FilePath] = append(signatures[record.FilePath], record.Signature)
		}
	}
	if err := scanner.Err(); err != nil {
		t.Fatal(err)
	}

	compared := 0
	for _, r := range rows {
		decoded, err := sem.DecodeSource(encodeRow(r.source, r.encoding))
		if err != nil {
			t.Fatalf("%s: %v", r.name, err)
		}
		shown, _ := redact.SourceIn(r.path, string(decoded))
		shown = strings.Join(strings.Fields(shown), " ")
		if strings.HasPrefix(r.path, "gaps/") {
			if strings.Contains(shown, secret) {
				t.Errorf("%s: quoted source shows the secret", r.name)
			}
			if len(signatures[r.path]) == 0 {
				t.Errorf("%s: the engine emitted no signature to compare", r.name)
			}
		}
		for _, signature := range signatures[r.path] {
			if strings.Contains(signature, secret) || plain != "" && strings.Contains(signature, plain) {
				t.Errorf("%s: the record shows the secret: %s", r.name, signature)
			}
			// A signature the engine composes (password : string) quotes no
			// value and masks none: there is no redaction to compare.
			if !strings.ContainsAny(signature, "\"'`") && !strings.Contains(signature, redact.Marker) {
				continue
			}
			compared++
			if !sameRedaction(shown, signature) {
				t.Errorf("%s: the engines disagree\nrecord: %s\nsource: %s", r.name, clip(signature), clip(shown))
			}
		}
	}
	if compared == 0 {
		t.Fatal("no signature was compared")
	}
	t.Logf("%d rows, %d signatures compared", len(rows), compared)
}

// encodeRow encodes a row's source as the case table says.
func encodeRow(source, encoding string) []byte {
	switch encoding {
	case "utf-16le":
		out := []byte{0xFF, 0xFE}
		for _, unit := range utf16.Encode([]rune(source)) {
			out = append(out, byte(unit), byte(unit>>8))
		}
		return out
	case "windows-1252":
		out := make([]byte, 0, len(source))
		for _, r := range source {
			out = append(out, byte(r))
		}
		return out
	case "":
		return []byte(source)
	}
	panic("unknown encoding " + encoding)
}

// maskedRun matches what quoted source shows where a record shows
// <redacted>: masked literals (a string prefix allowed), with the blanks, +,
// parentheses, empty literals and comments of a run between them.
var maskedRun = func() string {
	quoted := func(q string) string {
		return q + `[^` + q + `]*(?:<redacted>|\*)[^` + q + `]*` + q
	}
	// A heredoc is masked line by line in source, whole in a record.
	heredoc := `<<[-~]?[A-Za-z_]+ .*?(?:<redacted>|\*).*? [A-Za-z_]+`
	masked := `(?:[rRbBfFuU]{0,2}(?:` + quoted(`"`) + `|` + quoted(`'`) + `|` + quoted("`") + `)|` + heredoc + `)`
	filler := `(?:\s|\+|\(|\)|""|''|/\*.*?\*/|//[^"'` + "`" + `]*?|#[^"'` + "`" + `]*?)`
	return `(?:` + filler + `)*` + masked + `(?:` + filler + `|` + masked + `)*`
}()

// sameRedaction reports whether signature appears in shown with every
// <redacted> of the record matched by a masked run of the source.
func sameRedaction(shown, signature string) bool {
	parts := strings.Split(signature, redact.Marker)
	if len(parts) == 1 {
		return strings.Contains(shown, signature)
	}
	var pattern strings.Builder
	pattern.WriteString(regexp.QuoteMeta(parts[0]))
	for _, part := range parts[1:] {
		pattern.WriteString(maskedRun)
		pattern.WriteString(regexp.QuoteMeta(part))
	}
	return regexp.MustCompile(pattern.String()).MatchString(shown)
}

func clip(text string) string {
	if len(text) > 400 {
		return text[:200] + " … " + text[len(text)-200:]
	}
	return text
}
