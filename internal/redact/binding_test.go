// Keep the integration with the semantic decoder outside package redact.
// The committed text index uses redact to mask sensitive values.
package redact_test

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"unicode/utf16"

	"github.com/entireio/entire-graph/internal/redact"
	"github.com/entireio/entire-graph/internal/sem"
)

// TestSharedBindingCases runs the bindings and line tables the Rust engine
// also runs on symbol signatures (secrets::tests::shared_binding_cases): the
// shared rule replaces any literal, or run of adjacent or '+'-joined
// literals, that is the value at any depth of a credential-named binding,
// keyword, key, pair or default, or whose joined text has a credential's
// shape. Each case must drop the composed secret and keep its keep strings.
func TestSharedBindingCases(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("testdata", "secret-cases.json"))
	if err != nil {
		t.Fatal(err)
	}
	var cases struct {
		SecretParts []string `json:"secret_parts"`
		PlainParts  []string `json:"plain_secret_parts"`
		Bindings    []struct {
			Name     string   `json:"name"`
			File     string   `json:"file"`
			Encoding string   `json:"encoding"`
			Source   string   `json:"source"`
			Keep     []string `json:"keep"`
		} `json:"bindings"`
		SecretLines []string `json:"secret_lines"`
		PlainLines  []string `json:"plain_lines"`
	}
	if err := json.Unmarshal(raw, &cases); err != nil {
		t.Fatal(err)
	}
	secret := strings.Join(cases.SecretParts, "")
	// {P} is a credential value with no credential shape: only the rule
	// masks it, never its look.
	plain := strings.Join(cases.PlainParts, "")
	if len(cases.Bindings) == 0 || len(cases.SecretLines) == 0 || plain == "" || redact.SecretText(plain) {
		t.Fatal("empty binding or line table, or a plain secret with a credential's shape")
	}
	for _, testCase := range cases.Bindings {
		text := strings.ReplaceAll(strings.ReplaceAll(testCase.Source, "{S}", secret), "{P}", plain)
		if testCase.Encoding != "" {
			decoded, err := sem.DecodeSource(encodeCase(text, testCase.Encoding))
			if err != nil {
				t.Fatalf("%s: decode: %v", testCase.Name, err)
			}
			text = string(decoded)
		}
		got, _ := redact.SourceIn(testCase.File, text)
		if strings.Contains(got, secret) || strings.Contains(got, plain) {
			t.Errorf("%s: the secret survives in quoted source", testCase.Name)
		}
		indexed, spans := redact.SearchSourceIn(testCase.File, text)
		if strings.Contains(indexed, secret) || strings.Contains(indexed, plain) {
			t.Errorf("%s: the secret survives in indexed text", testCase.Name)
		}
		if !slices.Equal(spans, redact.SourceSpansIn(testCase.File, text)) || strings.Count(indexed, "\n") != strings.Count(text, "\n") {
			t.Errorf("%s: indexed text changed the mask boundaries or line count", testCase.Name)
		}
		for _, keep := range testCase.Keep {
			if !strings.Contains(got, keep) || !strings.Contains(indexed, keep) {
				t.Errorf("%s: lost %q from displayed or indexed text", testCase.Name, keep)
			}
		}
	}
	for index, line := range cases.SecretLines {
		if !redact.SecretLine(strings.ReplaceAll(line, "{S}", secret)) {
			t.Errorf("secret line case %d is not recognised", index)
		}
	}
	for _, line := range cases.PlainLines {
		if redact.SecretLine(line) {
			t.Errorf("SecretLine(%q) = true", line)
		}
	}
}

// encodeCase encodes a table case's text as a repository file in that
// encoding would hold it: UTF-16LE with a byte-order mark, or Windows-1252
// (the table's non-ASCII letters are all in Latin-1).
func encodeCase(text, encoding string) []byte {
	switch encoding {
	case "utf-16le":
		out := []byte{0xFF, 0xFE}
		for _, unit := range utf16.Encode([]rune(text)) {
			out = append(out, byte(unit), byte(unit>>8))
		}
		return out
	case "windows-1252":
		var out []byte
		for _, r := range text {
			out = append(out, byte(r))
		}
		return out
	}
	panic("unknown encoding " + encoding)
}
