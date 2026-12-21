package sem

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func testFlow(from, detail string) RelationRecord {
	return RelationRecord{
		RecordType: "relation", FromID: from, ToID: "callee", Type: "DATA_FLOWS",
		Confidence: 0.7, Reason: "first producer", WarningCodes: []string{},
		Evidence: []Evidence{{Kind: "argument_forward_flow", FilePath: from + ".go", Detail: detail}},
	}
}

func TestDataFlowSpillPreservesOrderEvidenceAndCap(t *testing.T) {
	run := func(budget int, wantSpill bool) []RelationRecord {
		t.Helper()
		b := dataFlowBuffer{budget: budget}
		defer func() {
			if err := b.close(); err != nil {
				t.Fatal(err)
			}
			if b.dir != "" {
				if _, err := os.Stat(b.dir); !errors.Is(err, os.ErrNotExist) {
					t.Fatalf("spill directory left behind: %v", err)
				}
			}
		}()
		add := func(last int, r RelationRecord) {
			t.Helper()
			if err := b.add(t.Context(), last, r); err != nil {
				t.Fatal(err)
			}
			if b.used > b.budget || b.db != nil && b.groups != nil {
				t.Fatal("buffer retained excess groups")
			}
		}
		var got []RelationRecord
		flush := func(index int) {
			t.Helper()
			if err := b.flush(t.Context(), index, nil, func(edge RelationRecord) { got = append(got, edge) }); err != nil {
				t.Fatal(err)
			}
		}
		add(3, testFlow("z", "first"))
		add(2, testFlow("short", "early"))
		add(3, testFlow("a", "non-UTF-8: \xff"))
		for i := 0; i < 10; i++ {
			add(3, testFlow("z", fmt.Sprint(i)))
		}
		flush(1)
		flush(2)
		add(3, testFlow("b", "later"))
		other := testFlow("z", "overflow")
		other.Reason = "second producer"
		add(3, other)
		other.FromID = "a"
		add(3, other)
		flush(3)
		flush(3)
		if (b.db != nil) != wantSpill || b.used != 0 {
			t.Fatalf("spill=%v used=%d, want spill=%v and empty buffer", b.db != nil, b.used, wantSpill)
		}
		return got
	}
	want := run(dataFlowBufferBudget, false)
	if len(want) != 4 || want[0].FromID != "short" || want[1].FromID != "z" || want[2].FromID != "a" ||
		want[3].FromID != "b" || want[1].EvidenceDropped != 4 || len(want[2].Evidence) != 2 || want[2].Reason != "first producer" {
		t.Fatalf("unexpected in-memory flows: %+v", want)
	}
	// Spill immediately, partway through a file, and after truncation.
	for _, budget := range []int{0, 1200, 5400} {
		if got := run(budget, true); !reflect.DeepEqual(got, want) {
			t.Fatalf("budget %d: spilled flows differ: %+v, want %+v", budget, got, want)
		}
	}
}

func TestDataFlowSpillStopAndReadFailure(t *testing.T) {
	var b dataFlowBuffer
	defer func() {
		if err := b.close(); err != nil {
			t.Fatal(err)
		}
	}()
	for _, from := range []string{"a", "b"} {
		if err := b.add(t.Context(), 2, testFlow(from, "detail")); err != nil {
			t.Fatal(err)
		}
	}
	count := 0
	emit := func(RelationRecord) { count++ }
	if err := b.flush(t.Context(), 2, func() bool { return count != 0 }, emit); !errors.Is(err, errRelationScanStopped) || count != 1 {
		t.Fatalf("stop after one edge: count=%d err=%v", count, err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if err := b.flush(ctx, 2, nil, emit); !errors.Is(err, context.Canceled) {
		t.Fatalf("cancelled flush: %v", err)
	}
	if err := b.db.Close(); err != nil {
		t.Fatal(err)
	}
	if err := b.flush(t.Context(), 2, nil, emit); err == nil || count != 1 {
		t.Fatalf("failed spill read must abort: count=%d err=%v", count, err)
	}
}

func TestDataFlowBufferReclaimsBudgetAndStopsMidFlush(t *testing.T) {
	for _, budget := range []int{0, 2048} {
		func() {
			b := dataFlowBuffer{budget: budget}
			defer func() {
				if err := b.close(); err != nil {
					t.Fatal(err)
				}
			}()
			// Per-file groups fit individually. Without reclaiming the budget
			// after each flush, the in-memory case would spill by file two.
			for index := range 4 {
				for _, from := range []string{"a", "b", "c"} {
					if err := b.add(t.Context(), index, testFlow(from, "detail")); err != nil {
						t.Fatal(err)
					}
				}
				if (b.db != nil) != (budget == 0) {
					t.Fatalf("unexpected spill at file %d with budget %d", index, budget)
				}
				ctx, cancel := context.WithCancel(t.Context())
				count := 0
				err := b.flush(ctx, index, func() bool { return ctx.Err() != nil }, func(RelationRecord) {
					count++
					if index == 3 {
						cancel()
					}
				})
				cancel()
				if index != 3 {
					if err != nil || count != 3 || b.used != 0 {
						t.Fatalf("file %d: count=%d used=%d err=%v", index, count, b.used, err)
					}
				} else if count != 1 || !(errors.Is(err, errRelationScanStopped) || errors.Is(err, context.Canceled)) {
					t.Fatalf("cancelled flush: count=%d err=%v", count, err)
				}
			}
		}()
	}
}

// The target was indexed but its source disappeared before the relation pass.
// Use a long target ID to exceed the real spill budget with a small fixture.
func TestDataFlowRelationScanSpillsAndFlushesMissingSource(t *testing.T) {
	tmp := t.TempDir()
	for _, key := range []string{"TMPDIR", "TEMP", "TMP"} {
		t.Setenv(key, tmp)
	}
	const callers = 256
	target := SymbolRecord{
		ID: strings.Repeat("z", dataFlowBufferBudget/callers), Kind: "function",
		Name: "Sink", QualifiedName: "Sink", FilePath: "z.go", Language: "Go", StartLine: 2, EndLine: 2,
	}
	files := []FileRecord{{Path: "a.go", Language: "Go"}, {Path: "z.go", Language: "Go"}}
	records := map[string][]SymbolRecord{"z.go": {target}}
	var source strings.Builder
	source.WriteString("package p\n")
	for i := range callers {
		name := fmt.Sprintf("Caller%d", i)
		fmt.Fprintf(&source, "func %s() int { return Sink() }\n", name)
		records["a.go"] = append(records["a.go"], SymbolRecord{
			ID: name, Kind: "function", Name: name, QualifiedName: name, FilePath: "a.go",
			Language: "Go", StartLine: i + 2, EndLine: i + 2,
		})
	}
	read := mapReader(map[string]string{"a.go": source.String()})
	count := 0
	err := forEachRelation(t.Context(), "test", files, records, read, nil, resolveProfile(ProfileFull), 2, nil, func(edge RelationRecord) {
		if edge.Type != "DATA_FLOWS" {
			return
		}
		if count == 0 {
			dirs, err := os.ReadDir(tmp)
			if err != nil || len(dirs) != 1 || !strings.HasPrefix(dirs[0].Name(), "entire-graph-flows-") {
				t.Errorf("expected a live spill directory: %v, %v", dirs, err)
			}
		}
		if edge.FromID != target.ID || edge.ToID != fmt.Sprintf("Caller%d", count) || len(edge.Evidence) != 1 {
			t.Errorf("unexpected edge at %d to %s", count, edge.ToID)
		}
		count++
	}, nil)
	if err != nil || count != callers {
		t.Fatalf("missing source: emitted %d flows, want %d, err=%v", count, callers, err)
	}
	if entries, err := os.ReadDir(tmp); err != nil || len(entries) != 0 {
		t.Fatalf("spill cleanup: %v, %v", entries, err)
	}

	// A failed spill must reach the caller, never masquerade as a complete scan.
	for _, key := range []string{"TMPDIR", "TEMP", "TMP"} {
		t.Setenv(key, filepath.Join(tmp, "missing"))
	}
	err = forEachRelation(t.Context(), "test", files, records, read, nil, resolveProfile(ProfileFull), 2, nil, func(RelationRecord) {}, nil)
	if !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("expected spill directory creation failure, got %v", err)
	}
}
