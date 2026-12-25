package sem

import (
	"context"
	"errors"
	"fmt"
	"reflect"
	"slices"
	"strings"
	"testing"
)

// Use a non-memoized reader so even tiny fixtures exercise the overflow
// behaviour of a query larger than the content cache. A late match can
// change the exact-name bonus of a symbol in an earlier batch.
func TestSearchSingleScanMatchesStatisticsFirst(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		query, name, last string
		exact             bool
	}{
		{"alpha xyzzy omega", "alphaOmega", "alpha omega", true},
		{"alpha xyzzy omega", "alphaOmega", "alpha xyzzy omega", false},
		{"alpha xyzzy omega", "alphaomega", "alpha omega", true},
		{"alpha xyzzy omega", "alphaomega", "alpha xyzzy omega", false},
		{"alpha and omega", "alphaOmega", "alpha omega", true},
		{"alpha alpha omega", "alphaOmega", "alpha omega", true},
		{"alpha omega", "alphaOmega", "alpha omega", true},
		{"alphaOmega", "alphaOmega", "alpha omega", true},
		{"alpha xyzzy omega", "alphaElseOmega", "alpha omega", false},
		// Greek words are query terms like ASCII ones, so the Greek rows
		// behave as the alpha/omega rows above.
		{"βήτα xyzzy γάμμα", "βήταΓάμμα", "βήτα γάμμα", true},
		{"βήτα xyzzy γάμμα", "βήταΓάμμα", "βήτα xyzzy γάμμα", false},
		{"authentication xyzzy omega", "authOmega", "authentication auth omega", false},
	} {
		t.Run(tc.query+"_"+tc.name+"_"+tc.last, func(t *testing.T) {
			q := buildSearchQuery(tc.query)
			options := SearchOptions{ContextLines: 1, MaxRegionLines: 5, MaxSnippetLines: 3}
			paths := []string{"src/first.go", "missing", "binary", "src/ctor.go", "alpha.go"}
			for i := 0; i < 130; i++ {
				paths = append(paths, fmt.Sprintf("other%d", i))
			}
			paths = append(paths, "last")
			files := map[string]string{
				"src/first.go": "unrelated",
				"binary":       "xyzzy\x00",
				"src/ctor.go":  "alpha omega",
				"alpha.go":     "// doc\nalpha omega",
				"last":         tc.last,
			}
			byFile := map[string][]SymbolRecord{
				"src/first.go": {{ID: "first", Kind: "function", Name: tc.name, StartLine: 1, EndLine: 1}},
				"src/ctor.go":  {{ID: "ctor", Kind: "method", Name: tc.name, QualifiedName: tc.name + "." + tc.name, Aliases: []string{"alpha"}, StartLine: 1, EndLine: 1}},
				"alpha.go":     {{ID: "other", Kind: "class", Name: tc.name, StartLine: 2, EndLine: 2, Signature: "alpha omega"}},
			}
			run := func(single bool) searchFileScan {
				t.Helper()
				reads := map[string]int{}
				tracker := &searchContentReadTracker{read: func(path string) (string, bool) {
					reads[path]++
					return files[path], path != "missing"
				}}
				scan, err := scanSearchFiles(t.Context(), q, paths, nil, nil, &searchSymbolIndex{}, byFile, options, tracker.Read, tracker, single)
				if err != nil {
					t.Fatal(err)
				}
				for _, path := range paths {
					want := 1
					if !single && path != "missing" && path != "binary" {
						want = 2
					}
					if reads[path] != want {
						t.Fatalf("reads[%s] = %d, want %d", path, reads[path], want)
					}
				}
				if scan.selectedReadFailures != 1 || scan.selectedInspected != len(paths)-1 || tracker.files-scan.rereadFiles != len(paths)-1 {
					t.Fatal("incorrect read accounting")
				}
				scan.rereadFiles, scan.rereadBytes = 0, 0
				return scan
			}
			old, now := run(false), run(true)
			if !reflect.DeepEqual(old, now) {
				t.Fatalf("changed scan\nold: %+v\nnow: %+v", old, now)
			}
			exact := false
			for _, c := range now.candidates {
				if c.result.SymbolID == "first" {
					exact = slices.Contains(c.result.Signals, "exact-symbol")
				}
				if len(c.result.Signals) == 0 {
					t.Fatal("empty provisional result escaped")
				}
			}
			if exact != tc.exact {
				t.Fatalf("first candidate exact = %t want %t; words %v", exact, tc.exact, q.matchableWords)
			}
		})
	}
}

func TestSearchSingleScanOverflowAndCancellation(t *testing.T) {
	text := strings.Repeat(" ", maxSearchContentCacheFileBytes+1) + "Needle"
	q := buildSearchQuery("Needle")
	tracker := &searchContentReadTracker{read: func(string) (string, bool) { return text, true }}
	options := SearchOptions{ContextLines: 1, MaxRegionLines: 5, MaxSnippetLines: 3}
	scan, err := scanSearchFiles(t.Context(), q, []string{"file"}, nil, nil, &searchSymbolIndex{}, nil, options, cachedContentReader(tracker.Read), tracker, true)
	if err != nil || len(scan.candidates) != 1 || tracker.files != 1 || tracker.bytes != int64(len(text)) || scan.rereadBytes != 0 {
		t.Fatalf("unexpected reads %d / %d bytes, candidates=%d, err=%v", tracker.files, tracker.bytes, len(scan.candidates), err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	_, err = scanSearchFiles(ctx, q, []string{"file"}, nil, nil, &searchSymbolIndex{}, nil, options, tracker.Read, tracker, true)
	if !errors.Is(err, context.Canceled) || tracker.files != 1 {
		t.Fatalf("cancelled scan reads=%d err=%v", tracker.files, err)
	}
}

func TestReadSearchBatchAdaptsWithoutChangingOrder(t *testing.T) {
	t.Parallel()
	paths := []string{"b", "a", "small", "oversize", "missing", "no-size", "tail"}
	files := []FileRecord{{Path: "a", Bytes: 5}, {Path: "b", Bytes: 5}, {Path: "oversize", Bytes: 100}}
	content := map[string]string{
		"a": "12345", "b": "abcde", "small": "s", "oversize": strings.Repeat("x", 100), "no-size": "123456", "tail": "tail",
	}
	var reads []string
	read := func(path string) (string, bool) {
		reads = append(reads, path)
		s, ok := content[path]
		return s, ok
	}
	for _, step := range []struct {
		growth         int64
		count, workers int
	}{
		{48, 3, 2}, // Size hint defers the large file before reading it.
		{1, 1, 1},  // An indivisible file still makes progress.
		{20, 2, 1}, // Missing size hint, stop after the actual bytes cross the target.
		{0, 1, 8},  // Unknown headroom restores normal concurrency.
	} {
		rest := paths[len(reads):]
		source, ready, workers, err := readSearchBatch(t.Context(), rest, files, read, 8, step.growth)
		if err != nil || len(source) != step.count || len(ready) != step.count || workers != step.workers {
			t.Fatalf("growth=%d: source=%d ready=%d workers=%d error=%v", step.growth, len(source), len(ready), workers, err)
		}
		for i, path := range rest[:step.count] {
			want, ok := content[path]
			if source[i] != want || ready[i] != ok {
				t.Fatalf("wrong content or status for %s", path)
			}
		}
	}
	if !slices.Equal(reads, paths) {
		t.Fatalf("reads=%v, want %v", reads, paths)
	}
}

func TestSearchSingleScanBodyGate(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct{ query, source string }{
		{"member", "readMemberIDs()"},
		{"key", "Key"},
		{"needle", "éneedleβ"},
		{"github", "GiTHuB()"},
		{"authentication", "authToken"},
		{"unknown", "other"},
		{"unknown", "unknownLongerName"},
	} {
		q := buildSearchQuery(tc.query)
		counts, length := searchTermCounts(tc.source, q)
		got, ok := makeSearchCandidate(q, "f", "", []string{tc.source}, 1, 1, SymbolRecord{}, 2)
		if ok != (len(counts) > 0) || ok && (!reflect.DeepEqual(got.termCounts, counts) || got.docLength != length) {
			t.Errorf("%s in %q: got %v %d %v want %v %d", tc.query, tc.source, got.termCounts, got.docLength, ok, counts, length)
		}
	}
}
