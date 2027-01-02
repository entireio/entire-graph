package sem

import (
	"context"
	"testing"
)

// TestTF142R8CancellableReaderBoundsEveryContentScan is the structural close
// for the class both round-eight findings sit in: a stage that RECEIVES the
// caller's context but never polls it. Round six proved no stage roots a fresh
// context; it did not prove every stage polls the one it was given.
//
// The expensive members of that class are expensive because they scan file
// CONTENT per file or per symbol, and every one of them reads through the
// single contentReader it is handed. Gating that reader bounds all of them --
// including producers nobody has audited -- to one in-flight read past a
// cancellation, with no producer signature changed.
func TestTF142R8CancellableReaderBoundsEveryContentScan(t *testing.T) {
	t.Parallel()

	reads := 0
	raw := func(path string) (string, bool) {
		reads++
		return "content of " + path, true
	}

	canceled, cancel := context.WithCancel(context.Background())
	cancel()
	if content, ok := cancellableReader(canceled, raw)("a.go"); ok || content != "" {
		t.Fatalf("a cancelled context must refuse the read, got %q ok=%v", content, ok)
	}
	if reads != 0 {
		t.Fatalf("a cancelled context must not reach the underlying reader, got %d read(s)", reads)
	}

	live := context.Background()
	content, ok := cancellableReader(live, raw)("a.go")
	if !ok || content != "content of a.go" {
		t.Fatalf("a live context must pass the read through unchanged, got %q ok=%v", content, ok)
	}
	if reads != 1 {
		t.Fatalf("a live context must reach the underlying reader exactly once, got %d", reads)
	}
	if cancellableReader(live, nil) != nil {
		t.Fatal("wrapping a nil reader must stay nil")
	}
}
