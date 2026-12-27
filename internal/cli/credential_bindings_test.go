package cli

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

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
	raw, err := os.ReadFile(filepath.Join("..", "redact", "testdata", "secret-cases.json"))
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
			decoded, err := sem.DecodeSource(encodeRow(text, testCase.Encoding))
			if err != nil {
				t.Fatalf("%s: decode: %v", testCase.Name, err)
			}
			text = string(decoded)
		}
		got, _ := redact.SourceIn(testCase.File, text)
		quoted, _ := redactQuotedSource(testCase.File, text)
		if strings.Contains(quoted, secret) || strings.Contains(quoted, plain) {
			t.Errorf("%s: credential survives CLI rendering", testCase.Name)
		}
		if strings.Contains(got, secret) || strings.Contains(got, plain) {
			t.Errorf("%s: the secret survives in quoted source", testCase.Name)
		}
		for _, keep := range testCase.Keep {
			if !strings.Contains(got, keep) || !strings.Contains(quoted, keep) {
				t.Errorf("%s: lost a readable control", testCase.Name)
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
			t.Error("ordinary line classified as a credential")
		}
	}
}
