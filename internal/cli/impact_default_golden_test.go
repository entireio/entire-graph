package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"testing"
)

// Freeze representative bytes from the pre-traversal overview. Synthetic
// snapshots keep machine paths and elapsed times out of both goldens.
func TestImpactDefaultGolden(t *testing.T) {
	for _, format := range []string{"json", "text"} {
		for _, extra := range [][]string{nil, {"--depth", "2"}} {
			flags, err := parseImpactFlags(append([]string{"--symbol", "Orders", "--format", format}, extra...))
			if err != nil {
				t.Fatal(err)
			}
			snapshot := impactFixtureSnapshot()
			response := buildImpactResponseOnDisk(snapshot, flags)
			finalizeImpactEvidence(&response, &snapshot.Header)
			var got bytes.Buffer
			if format == "json" {
				enc := json.NewEncoder(&got)
				enc.SetEscapeHTML(false)
				err = enc.Encode(response)
			} else {
				err = writeImpactBounded(&got, response, flags.MaxContextBytes)
			}
			if err != nil {
				t.Fatal(err)
			}
			path := "testdata/impact_default." + format + ".golden"
			want, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			// The text renderer terminates its footer with a blank line.
			if format == "text" {
				want = append(want, '\n')
			}
			if !bytes.Equal(got.Bytes(), want) {
				t.Errorf("depth two %s changed: %s", format, got.String())
			}
		}
	}
}
