package sem

import (
	"context"
	"errors"
	"fmt"
	"testing"
)

func tf142r12SymbolIndexFixture(n int) ([]FileRecord, map[string][]SymbolRecord) {
	files := make([]FileRecord, 0, n)
	recordsByFile := map[string][]SymbolRecord{}
	for i := 0; i < n; i++ {
		path := fmt.Sprintf("pkg%d.go", i)
		files = append(files, FileRecord{RecordType: "file", ID: "file:" + path, Path: path})
		recordsByFile[path] = []SymbolRecord{{RecordType: "symbol", ID: "sym:" + path, FilePath: path}}
	}
	return files, recordsByFile
}

// TestTF142R12RecordIndexesStopsBuildingOnAnExpiredBudget reproduces the
// finding that recordIndexes builds its whole-corpus symbol and file id
// lookups with no stop check at all, so a deadline expiring during this
// whole-symbol pass (which runs BEFORE relation generation starts) was not
// observed until relationsShouldStop was next polled inside forEachRelation --
// charging the entire indexing pass to the overshoot on a large full-profile
// snapshot.
func TestTF142R12RecordIndexesStopsBuildingOnAnExpiredBudget(t *testing.T) {
	t.Parallel()
	files, recordsByFile := tf142r12SymbolIndexFixture(4096)

	symbolsByID, _ := recordIndexes(files, recordsByFile, func() bool { return true })
	if len(symbolsByID) == len(recordsByFile) {
		t.Fatalf("recordIndexes built the full %d-entry symbol index on an already-expired budget", len(recordsByFile))
	}
}

// TestTF142R12RecordIndexesUnbudgetedAreUnchanged is the widening direction: a
// nil stop predicate must still index every symbol and file.
func TestTF142R12RecordIndexesUnbudgetedAreUnchanged(t *testing.T) {
	t.Parallel()
	files, recordsByFile := tf142r12SymbolIndexFixture(8)
	symbolsByID, filesByID := recordIndexes(files, recordsByFile, nil)
	if len(symbolsByID) != 8 || len(filesByID) != 8 {
		t.Fatalf("a nil stop predicate changed recordIndexes output: got %d symbols / %d files, want 8/8", len(symbolsByID), len(filesByID))
	}
}

// Cancellation at a tool boundary must stop the public stream before it
// publishes any further records, including a successful summary.
func TestTF142R12ToolBoundaryCancellation(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "pkg.go", "package sample\nfunc searchToolHandler(schema string) { execute(schema) }\n")
	checkStreamCancellation(t, repo, func(record any) bool {
		sym, ok := record.(SymbolRecord)
		return ok && sym.Kind == "tool"
	})
}

func checkStreamCancellation(t *testing.T, repo string, match func(any) bool) {
	t.Helper()
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	stopped := false
	err := StreamSnapshot(ctx, repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}, func(record any) error {
		if stopped {
			t.Fatal("stream emitted a record after cancellation")
		}
		if match(record) {
			stopped = true
			cancel()
			return ctx.Err()
		}
		return nil
	})
	if !stopped || !errors.Is(err, context.Canceled) {
		t.Fatalf("stopped=%t err=%v", stopped, err)
	}
}
