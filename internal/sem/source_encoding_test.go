package sem

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"os"
	"strings"
	"testing"
	"unicode/utf16"
)

// TestDecodeSourceSharedCases runs the cases the Rust core's encoding tests
// run (shared_cases_match_the_host), so displayed source and parsed symbols
// follow one decoding rule.
func TestDecodeSourceSharedCases(t *testing.T) {
	raw, err := os.ReadFile("testdata/source_encodings.json")
	if err != nil {
		t.Fatal(err)
	}
	var fixture struct {
		Cases []struct {
			Name     string  `json:"name"`
			InputHex string  `json:"input_hex"`
			Want     *string `json:"want"`
			Error    *string `json:"error"`
		} `json:"cases"`
	}
	if err := json.Unmarshal(raw, &fixture); err != nil {
		t.Fatal(err)
	}
	if len(fixture.Cases) < 10 {
		t.Fatalf("only %d cases", len(fixture.Cases))
	}
	for _, c := range fixture.Cases {
		input, err := hex.DecodeString(c.InputHex)
		if err != nil {
			t.Fatal(err)
		}
		got, err := DecodeSource(input)
		switch {
		case c.Error != nil:
			if err == nil || !strings.Contains(err.Error(), *c.Error) {
				t.Errorf("%s: err = %v, want %q", c.Name, err, *c.Error)
			}
		case err != nil:
			t.Errorf("%s: %v", c.Name, err)
		case c.Want != nil:
			if string(got) != *c.Want {
				t.Errorf("%s: got %q, want %q", c.Name, got, *c.Want)
			}
		case !bytes.Equal(got, input):
			t.Errorf("%s: changed %q to %q", c.Name, input, got)
		}
	}
}

// The skip report routes a UTF-16 script by its decoded shebang, as the
// provider does, even from a prefix cut inside a code unit.
func TestShebangRoutedDecodesMarkedPrefixes(t *testing.T) {
	script := []byte{0xFF, 0xFE}
	for _, unit := range utf16.Encode([]rune("#!/usr/bin/env python3\nprint(1)\n")) {
		script = append(script, byte(unit), byte(unit>>8))
	}
	sc := sourceContext{readPrefix: func(_ string, limit int) (string, bool) {
		return string(script[:min(len(script), 63)]), true
	}}
	if !shebangRouted(sc, "bin/tool") {
		t.Fatal("UTF-16 shebang not routed")
	}
	if got := decodeSourcePrefix(string(script[:63])); !strings.HasPrefix(got, "#!/usr/bin/env") {
		t.Fatalf("prefix = %q", got)
	}
}
