package cli

import (
	"bytes"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// A rebuilt or unstored entry explains why this `index` took a build's time, so the terminal
// summary names it rather than leaving it behind a count. A graph warning is still only counted.
func TestIndexTextNamesRunWarnings(t *testing.T) {
	t.Parallel()
	var out bytes.Buffer
	response := indexResponse{RepoRoot: "/r", Profile: "full", Warnings: []sem.ProviderWarning{
		{Code: sem.CacheEntryRebuiltCode, Severity: "warning"},
		{Code: sem.SnapshotNotCachedCode, Severity: "warning"},
		{Code: "W_FILE_LIMIT", Severity: "warning"},
	}}
	if err := writeIndexText(&out, response, ""); err != nil {
		t.Fatal(err)
	}
	text := out.String()
	for _, want := range []string{"3 warning(s)", "      " + sem.CacheEntryRebuiltCode + "\n", "      " + sem.SnapshotNotCachedCode + "\n"} {
		if !strings.Contains(text, want) {
			t.Fatalf("summary does not report %q:\n%s", want, text)
		}
	}
	if strings.Contains(text, "W_FILE_LIMIT") {
		t.Fatalf("a graph warning was named as a run warning:\n%s", text)
	}
}

func TestIndexTextBoundsMisses(t *testing.T) {
	var out bytes.Buffer
	r := indexResponse{}
	for range indexTextPartialFailures + 2 {
		r.FilesNotReused = append(r.FilesNotReused, sem.IndexMiss{Path: "example.go", Reason: "forced rebuild"})
	}
	if err := writeIndexText(&out, r, ""); err != nil {
		t.Fatal(err)
	}
	if strings.Count(out.String(), "example.go (forced rebuild)") != indexTextPartialFailures || !strings.Contains(out.String(), "2 more — run with --format json") {
		t.Fatal(out.String())
	}
}

func TestIndexTextStorePublication(t *testing.T) {
	var out bytes.Buffer
	r := indexResponse{Store: sem.IndexStoreStats{Mode: "incremental", Written: 3, Kept: 127, Deleted: 1}}
	if err := writeIndexText(&out, r, ""); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out.String(), "store incremental · 3 records written · 127 kept · 1 deleted") {
		t.Fatal(out.String())
	}
}
