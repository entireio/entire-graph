package sem

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"sort"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func writeProviderParallelFixture(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	writeFile(t, repo, "a.go", `package sample

type Thing struct{ Value string }
func NewThing(value string) Thing { return Thing{Value: value} }
`)
	writeFile(t, repo, "b.go", `package sample

func UseThing() string { return NewThing("ok").Value }
`)
	writeFile(t, repo, "broken.go", "package sample\nfunc Broken( {\n")
	writeFile(t, repo, "odd dir/雪 test.py", "def unusual_name(value):\n    return value\n")
	writeFile(t, repo, "big.ts", "export function huge() { return 1 }\n"+string(bytes.Repeat([]byte("// generated payload\n"), 80)))
	writeFile(t, repo, "unsupported.for", "subroutine unsupported\nend subroutine unsupported\n")
	return repo
}

func TestSnapshotWorkerCount(t *testing.T) {
	for _, tc := range []struct{ requested, procs, logical, physical, want int }{
		{0, 32, 32, 16, 16},
		{0, 32, 32, 0, 32},
		{0, 4, 32, 16, 4},
		{0, 64, 32, 0, 32},
		{24, 32, 32, 16, 24},
		{48, 64, 32, 16, 32},
		{32, 8, 32, 16, 8},
		{1, 32, 32, 16, 1},
	} {
		got := chooseWorkers(tc.requested, tc.procs, tc.logical, func() int {
			if tc.requested > 0 {
				t.Fatal("explicit worker count probed topology")
			}
			return tc.physical
		})
		if got != tc.want {
			t.Errorf("%+v: got %d workers", tc, got)
		}
	}
}

func TestProviderWorkerCountCapsGOMAXPROCSAtEight(t *testing.T) {
	for _, test := range []struct {
		maxProcs int
		want     int
	}{{0, 1}, {1, 1}, {2, 2}, {8, 8}, {9, 8}, {64, 8}} {
		if got := boundedProviderWorkerCount(test.maxProcs); got != test.want {
			t.Fatalf("boundedProviderWorkerCount(%d) = %d, want %d", test.maxProcs, got, test.want)
		}
	}
}

func snapshotBytesWithWorkers(t *testing.T, repo string, workers int) ([]byte, SnapshotSummary, []FileRecord) {
	t.Helper()
	var out bytes.Buffer
	encoder := json.NewEncoder(&out)
	encoder.SetEscapeHTML(false)
	var summary SnapshotSummary
	var files []FileRecord
	err := streamSnapshotWithWorkerCount(t.Context(), repo, "test-version", ProviderSnapshotOptions{
		Worktree:      true,
		MaxParseBytes: 512,
	}, workers, func(record any) error {
		switch typed := record.(type) {
		case SnapshotSummary:
			summary = typed
		case FileRecord:
			files = append(files, typed)
		}
		return encoder.Encode(record)
	})
	if err != nil {
		t.Fatal(err)
	}
	return out.Bytes(), summary, files
}

// Changing worker count must be operational only: graph bytes, record order,
// failure accounting, and completeness all remain the serial contract.
func TestStreamSnapshotParallelWorkersPreserveExactOutput(t *testing.T) {
	repo := writeProviderParallelFixture(t)
	serial, serialSummary, serialFiles := snapshotBytesWithWorkers(t, repo, 1)
	for _, workers := range []int{2, 8} {
		parallel, summary, files := snapshotBytesWithWorkers(t, repo, workers)
		if !bytes.Equal(parallel, serial) {
			t.Fatalf("%d-worker snapshot differs from serial output\nserial:\n%s\nparallel:\n%s", workers, serial, parallel)
		}
		if !reflect.DeepEqual(summary, serialSummary) {
			t.Fatalf("%d-worker summary changed:\nserial=%#v\nparallel=%#v", workers, serialSummary, summary)
		}
		if !reflect.DeepEqual(files, serialFiles) {
			t.Fatalf("%d-worker file emission order changed:\nserial=%#v\nparallel=%#v", workers, serialFiles, files)
		}
	}
}

func TestStreamSnapshotParallelPreservesFailuresCountsAndUnusualPaths(t *testing.T) {
	repo := writeProviderParallelFixture(t)
	_, summary, files := snapshotBytesWithWorkers(t, repo, 8)

	failureCodes := map[string]bool{}
	for _, failure := range summary.PartialFailures {
		failureCodes[failure.Code] = true
	}
	for _, want := range []string{"E_PARSE_ERROR", "E_FILE_TOO_LARGE", "E_UNSUPPORTED_LANGUAGE"} {
		if !failureCodes[want] {
			t.Fatalf("missing %s in parallel failures: %#v", want, summary.PartialFailures)
		}
	}
	foundUnusual := false
	for _, file := range files {
		if file.Path == "odd dir/雪 test.py" {
			foundUnusual = true
		}
	}
	if !foundUnusual {
		t.Fatalf("unusual path missing from ordered file records: %#v", files)
	}
	if summary.Stats.Files != len(files) {
		t.Fatalf("summary files = %d, emitted files = %d", summary.Stats.Files, len(files))
	}
	if summary.Stats.PartialFailures != len(summary.PartialFailures) {
		t.Fatalf("summary failure count = %d, failures = %d", summary.Stats.PartialFailures, len(summary.PartialFailures))
	}
	if summary.Completeness.Languages["Go"].Files == 0 || summary.Completeness.Languages["Python"].Files != 1 {
		t.Fatalf("language completeness changed: %#v", summary.Completeness.Languages)
	}
}

func TestStreamSnapshotParallelEmissionIsRepeatable(t *testing.T) {
	repo := writeProviderParallelFixture(t)
	want, _, _ := snapshotBytesWithWorkers(t, repo, 8)
	for repeat := 0; repeat < 5; repeat++ {
		got, _, _ := snapshotBytesWithWorkers(t, repo, 8)
		if !bytes.Equal(got, want) {
			t.Fatalf("repeat %d changed streamed bytes\nwant:\n%s\ngot:\n%s", repeat, want, got)
		}
	}
}

func TestStreamSnapshotCancellationNeverEmitsSummary(t *testing.T) {
	for _, workers := range []int{1, 8} {
		for _, at := range []string{"after-parse", "during-relations", "after-relations"} {
			t.Run(fmt.Sprintf("%d-workers/%s", workers, at), func(t *testing.T) {
				repo := t.TempDir()
				// All relations are local: no external-record loop may rescue
				// cancellation that the relation scanner observes internally.
				writeFile(t, repo, "local.go", "package sample\nfunc Local() {}\n")
				ctx, cancel := context.WithCancel(t.Context())
				defer cancel()
				canceled, summarized := false, false
				err := streamSnapshotWithWorkerCount(ctx, repo, "test-version", ProviderSnapshotOptions{
					Worktree: true,
					Profile:  ProfileFull,
					Progress: func(event ProgressEvent) {
						if (at == "after-parse" && event.Phase == BuildPhaseParse && event.FilesDone == event.FilesTotal) ||
							(at == "after-relations" && event.Phase == BuildPhaseRelations) {
							canceled = true
							cancel()
						}
					},
				}, workers, func(record any) error {
					switch record := record.(type) {
					case RelationRecord:
						if at == "during-relations" && record.Type == "DEFINES" {
							canceled = true
							cancel()
						}
					case SnapshotSummary:
						summarized = true
					}
					return nil
				})
				if !canceled {
					t.Fatal("test never reached the cancellation point")
				}
				if !errors.Is(err, context.Canceled) || summarized {
					t.Fatalf("error = %v, emitted summary = %v; want context.Canceled and no summary", err, summarized)
				}
			})
		}
	}
}

func repositoryFilePaths(t *testing.T, repo string) []string {
	t.Helper()
	var paths []string
	if err := filepath.WalkDir(repo, func(path string, entry os.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if entry.IsDir() {
			return nil
		}
		relative, err := filepath.Rel(repo, path)
		if err != nil {
			return err
		}
		paths = append(paths, filepath.ToSlash(relative))
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	sort.Strings(paths)
	return paths
}

func TestStreamSnapshotEmitterFailureStopsPipelineWithoutArtifacts(t *testing.T) {
	repo := writeProviderParallelFixture(t)
	before := repositoryFilePaths(t, repo)
	wantErr := errors.New("stop emitter")
	emittedFiles := 0
	emittedSummary := false
	err := streamSnapshotWithWorkerCount(t.Context(), repo, "test-version", ProviderSnapshotOptions{
		Worktree:      true,
		MaxParseBytes: 512,
	}, 8, func(record any) error {
		switch record.(type) {
		case FileRecord:
			emittedFiles++
			return wantErr
		case SnapshotSummary:
			emittedSummary = true
		}
		return nil
	})
	if !errors.Is(err, wantErr) {
		t.Fatalf("StreamSnapshot error = %v, want emitter error", err)
	}
	if emittedFiles != 1 || emittedSummary {
		t.Fatalf("emission continued after error: files=%d summary=%v", emittedFiles, emittedSummary)
	}
	if after := repositoryFilePaths(t, repo); !reflect.DeepEqual(after, before) {
		t.Fatalf("emitter failure left artifacts:\nbefore=%v\nafter=%v", before, after)
	}
}

func TestProviderFilePipelineReducerFailureJoinsWorkers(t *testing.T) {
	paths := make([]string, 100)
	for i := range paths {
		paths[i] = "file"
	}
	var active atomic.Int32
	var processed atomic.Int32
	wantErr := errors.New("stop reducer")
	err := runProviderFilePipeline(t.Context(), nil, paths, 8,
		func(_ context.Context, index int, path string) providerFileResult {
			active.Add(1)
			defer active.Add(-1)
			processed.Add(1)
			time.Sleep(time.Millisecond)
			return providerFileResult{index: index, path: path}
		},
		func(providerFileResult) error { return wantErr },
	)
	if !errors.Is(err, wantErr) {
		t.Fatalf("pipeline error = %v, want reducer error", err)
	}
	if got := active.Load(); got != 0 {
		t.Fatalf("pipeline returned with %d active workers", got)
	}
	if got := processed.Load(); got >= int32(len(paths)) {
		t.Fatalf("reducer failure did not stop work: processed %d of %d", got, len(paths))
	}
}

// A reducer that consumes completion order instead of path order would make
// streamed graph bytes depend on scheduler timing. Staggering the workers makes
// that mutation deterministic: later indexes finish first, but the reducer must
// still see the original sequence.
func TestProviderFilePipelineReducesInOriginalOrder(t *testing.T) {
	paths := []string{"a.go", "b.go", "c.go", "d.go"}
	var reduced []int
	err := runProviderFilePipeline(t.Context(), nil, paths, 4,
		func(_ context.Context, index int, path string) providerFileResult {
			time.Sleep(time.Duration(len(paths)-index) * time.Millisecond)
			return providerFileResult{index: index, path: path}
		},
		func(result providerFileResult) error {
			reduced = append(reduced, result.index)
			return nil
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	if want := []int{0, 1, 2, 3}; !reflect.DeepEqual(reduced, want) {
		t.Fatalf("reducer order = %v, want original path order %v", reduced, want)
	}
}

// A canceled caller must not wait for the remaining path list, and returning
// from the pipeline is also the join point: no worker may still be active.
func TestProviderFilePipelineCancellationJoinsWorkers(t *testing.T) {
	paths := make([]string, 100)
	for i := range paths {
		paths[i] = "file"
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	var active atomic.Int32
	started := make(chan struct{})
	var startedOnce sync.Once
	done := make(chan error, 1)
	go func() {
		done <- runProviderFilePipeline(ctx, nil, paths, 4,
			func(_ context.Context, index int, path string) providerFileResult {
				active.Add(1)
				startedOnce.Do(func() { close(started) })
				time.Sleep(2 * time.Millisecond)
				active.Add(-1)
				return providerFileResult{index: index, path: path}
			},
			func(providerFileResult) error { return nil },
		)
	}()

	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("workers did not start")
	}
	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("pipeline error = %v, want context.Canceled", err)
	}
	if got := active.Load(); got != 0 {
		t.Fatalf("pipeline returned with %d active workers", got)
	}
}

// If admission is tied only to worker/channel capacity, an early slow path can
// let every later file finish and accumulate in memory. Holding index zero
// proves the scheduler never starts more than 2*workers unreduced files.
func TestProviderFilePipelineBoundsOutstandingResults(t *testing.T) {
	const workers = 3
	paths := make([]string, 40)
	for i := range paths {
		paths[i] = string(rune('a' + i))
	}

	var started atomic.Int32
	releaseFirst := make(chan struct{})
	done := make(chan error, 1)
	go func() {
		done <- runProviderFilePipeline(t.Context(), nil, paths, workers,
			func(ctx context.Context, index int, path string) providerFileResult {
				started.Add(1)
				if index == 0 {
					select {
					case <-releaseFirst:
					case <-ctx.Done():
					}
				}
				return providerFileResult{index: index, path: path}
			},
			func(providerFileResult) error { return nil },
		)
	}()

	deadline := time.Now().Add(2 * time.Second)
	for started.Load() < 2*workers && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if started.Load() < 2*workers {
		close(releaseFirst)
		t.Fatalf("pipeline started only %d files before deadline", started.Load())
	}
	time.Sleep(40 * time.Millisecond)
	beforeRelease := started.Load()
	close(releaseFirst)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if beforeRelease > 2*workers {
		t.Fatalf("started %d unreduced files, want at most %d", beforeRelease, 2*workers)
	}
}

func BenchmarkStreamSnapshotWorkerCounts(b *testing.B) {
	repo := b.TempDir()
	for fileIndex := 0; fileIndex < 600; fileIndex++ {
		var source bytes.Buffer
		source.WriteString("package bench\n\n")
		for symbolIndex := 0; symbolIndex < 40; symbolIndex++ {
			fmt.Fprintf(&source, "func F%d_%d(value int) int { return value + %d }\n", fileIndex, symbolIndex, symbolIndex)
		}
		path := filepath.Join(repo, fmt.Sprintf("pkg/f%04d.go", fileIndex))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			b.Fatal(err)
		}
		if err := os.WriteFile(path, source.Bytes(), 0o644); err != nil {
			b.Fatal(err)
		}
	}

	for _, workers := range []int{1, 2, 8} {
		b.Run(fmt.Sprintf("workers=%d", workers), func(b *testing.B) {
			b.ReportAllocs()
			var summary SnapshotSummary
			for range b.N {
				if err := streamSnapshotWithWorkerCount(b.Context(), repo, "bench-version", ProviderSnapshotOptions{
					Worktree: true,
					Profile:  ProfileSyntaxOnly,
				}, workers, func(record any) error {
					if typed, ok := record.(SnapshotSummary); ok {
						summary = typed
					}
					return nil
				}); err != nil {
					b.Fatal(err)
				}
			}
			b.ReportMetric(float64(summary.Stats.Files), "files/op")
			b.ReportMetric(float64(summary.Stats.Symbols), "symbols/op")
			b.ReportMetric(float64(summary.Stats.Relations), "relations/op")
		})
	}
}

func TestProviderWorkersForBudget(t *testing.T) {
	for _, tc := range []struct {
		growth int64
		want   int
	}{{0, 8}, {1, 1}, {12 * defaultMaxParseBytes, 3}, {32 * defaultMaxParseBytes, 8}, {1 << 50, 8}} {
		if got := providerWorkersForBudget(8, defaultMaxParseBytes, tc.growth); got != tc.want {
			t.Fatalf("growth %d: got %d workers, want %d", tc.growth, got, tc.want)
		}
	}
}

func TestProviderFilePipelineIsolatesPanic(t *testing.T) {
	paths := []string{"before.ts", "bad.ts", "after.ts"}
	for _, workers := range []int{1, 3} {
		var seen []string
		err := runProviderFilePipeline(t.Context(), nil, paths, workers,
			func(_ context.Context, i int, path string) providerFileResult {
				sc := sourceContext{key: "test", read: func(path string) (string, bool) {
					if path == "bad.ts" {
						panic("bad input")
					}
					return "export function f() {}", true
				}}
				return readProviderFile(t.Context(), sc, profileSpec{}, 512, i, path)
			},
			func(r providerFileResult) error {
				if r.index != len(seen) {
					t.Fatalf("unexpected result order: %d", r.index)
				}
				seen = append(seen, r.path)
				if r.index == 1 {
					if r.parsed || len(r.failures) != 1 || r.failures[0].FilePath != r.path || r.failures[0].Code != "E_PARSE_ERROR" {
						t.Fatalf("bad failure result: %+v", r)
					}
					failure := r.failures[0]
					if r.file == nil || r.file.Path != r.path || r.file.ID != fileID("test", r.path) || r.file.Language != "TypeScript" ||
						failure.Language != r.file.Language || failure.EffectScope != EffectScopeFile || failure.Detail != "file worker panicked: bad input" {
						t.Fatalf("incomplete file or diagnostic: %+v %+v", r.file, failure)
					}
				} else if !r.parsed || len(r.failures) != 0 {
					t.Fatalf("lost adjacent file: %+v", r)
				}
				return nil
			})
		if err != nil || !reflect.DeepEqual(seen, paths) {
			t.Fatalf("%d workers: got %v, %v", workers, seen, err)
		}
	}
}

// TestSnapshotHashMatchesSingleWorkerAcrossRuns checks that the parallel
// parse folds results in file order: every run at any worker count hashes
// like the single-worker snapshot, including oversized-file failures.
func TestSnapshotHashMatchesSingleWorkerAcrossRuns(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	for i := range 512 {
		body := "export function f() {}\n"
		if i == 1 || i == 2 {
			body = "export function increment(value: number) { return value + 1 }\n"
		}
		if i%3 == 0 {
			body += "// " + string(bytes.Repeat([]byte("large"), 100)) + "\n"
		}
		writeFile(t, repo, fmt.Sprintf("src/rate%03d.ts", i), body)
	}
	git(t, repo, "add", ".")
	git(t, repo, "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "commit", "-qm", "fixture")
	run := func(profile Profile, workers int) [sha256.Size]byte {
		var out bytes.Buffer
		enc := json.NewEncoder(&out)
		// Bypass the host CPU cap. The companion still limits parsers to
		// the runner's CPUs. Library tests run without the memory controller.
		opts := ProviderSnapshotOptions{MaxParseBytes: 128, Profile: profile}
		if err := streamSnapshotWithWorkerCount(t.Context(), repo, "test", opts, workers, func(row any) error {
			if summary, ok := row.(SnapshotSummary); ok {
				if summary.Stats.Files != 512 || len(summary.PartialFailures) != 171 {
					t.Fatalf("%d workers: unexpected counts %+v", workers, summary.Stats)
				}
				for _, failure := range summary.PartialFailures {
					if failure.Code != "E_FILE_TOO_LARGE" {
						t.Fatalf("unexpected failure %+v", failure)
					}
				}
			}
			return enc.Encode(row)
		}); err != nil {
			t.Fatal(err)
		}
		if profile == ProfileFull && !bytes.Contains(out.Bytes(), []byte(`"SIMILAR_TO"`)) {
			t.Fatal("full profile did not exercise similarity resolution")
		}
		return sha256.Sum256(out.Bytes())
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		serial := run(profile, 1)
		runs := 1
		if profile == ProfileFull {
			runs = 10
		}
		for i := range runs {
			workers := []int{8, 2, 3, 4}[i%4]
			if got := run(profile, workers); got != serial {
				t.Fatalf("%s run %d with %d workers: snapshot hash %x, single worker %x", profile, i+1, workers, got, serial)
			}
		}
	}
}

func TestBladeLiteralStylesOnly(t *testing.T) {
	css := string(bytes.Repeat([]byte("h1{color:red}"), 500))
	doc := "<style>\n" + css + "\n</style>\n@yield('body')"
	if !looksMinified(doc) {
		t.Fatal("fixture must trigger the general test")
	}
	if !bladeStyleOnly("Blade", doc) || bladeStyleOnly("PHP", doc) {
		t.Fatal("only literal Blade styles should be exempt")
	}
	for _, src := range []string{css, "<style>\n" + css, doc + "\n" + css, "<style>\n</style>" + css + "\n</style>", "<script>\n" + css + "\n</script>"} {
		if bladeStyleOnly("Blade", src) {
			t.Error("nonliteral, malformed, or outside style")
		}
	}
}

func TestProviderMaskWindowBoundsPendingFiles(t *testing.T) {
	raw := "package x\nfunc sample() {}"
	pending := providerFileResult{path: "file.go", searchContent: &raw}
	next := pending
	var w searchTextWriter
	m := maskWindow{limit: maskReservation(raw)}
	m.prepare(&w, &pending)
	m.prepare(&w, &next)
	if pending.prepared == nil || next.prepared != nil || m.used.Load() != m.limit || next.searchContent == nil {
		t.Fatal("expected one prepared file and one serial fallback")
	}
	m.release(&pending)
	m.prepare(&w, &next)
	if next.prepared == nil || pending.prepared != nil || pending.searchContent != nil || m.used.Load() != m.limit {
		t.Fatal("reservation not returned to the next worker")
	}
	m.release(&next)
	if m.used.Load() != 0 {
		t.Fatal("leaked mask reservation")
	}
}

// registrationCandidateCounts counts, across the whole corpus, how many symbols
// of a kind a registration table can bind carry each handler name. A verb is
// attached only to a name that is counted exactly once, so the count has to be
// complete before the FIRST candidate is emitted.
//
// It is a separate pass because the file pipeline cannot supply it. That
// pipeline reduces results as workers finish -- the coordinator admits only
// twice the worker count of unreduced results -- so at the moment a handler's
// own file is reduced, the files after it have not been parsed and its rivals
// are not yet knowable. Holding the candidate RECORDS back until the loop ended
// answered that, but it moved them out of their file's place in the record
// stream: a symbol from the first file was written after the last file's record
// and its symbols, which the snapshot format documents as impossible ("file
// records, then symbol records, emitted per file as parsing progresses"), and a
// consumer that closes file-scoped state when the next file record arrives has
// nowhere to put them. Buffering the DECISION instead keeps every symbol in its
// own file's block.
//
// The cost is confined to repositories that ship a registration table: with no
// commands/<name>.json the map is empty and this returns immediately. Where
// there is one, files not known to be empty are read and tokenized once more.
// Only files that mention a handler name are parsed a second time.
func registrationCandidateCounts(
	ctx context.Context,
	sc sourceContext,
	spec profileSpec,
	maxParseBytes int,
	workers int,
	aliasesByHandler map[string][]string,
) (map[string]int, error) {
	counts := map[string]int{}
	if len(aliasesByHandler) == 0 {
		return counts, nil
	}
	err := runProviderFilePipeline(ctx, ctx.Err, sc.paths, workers,
		func(workerCtx context.Context, index int, path string) providerFileResult {
			// An empty input cannot mention a handler. Its normal pass still
			// owns any file record or diagnostic.
			if sc.emptyFiles[path] {
				return providerFileResult{index: index, path: path}
			}
			content, readable := sc.read(path)
			if !readable || !mentionsRegistrationHandlerInFile(path, content, aliasesByHandler) {
				return providerFileResult{index: index, path: path}
			}
			return processProviderFile(workerCtx, sc, spec, maxParseBytes, index, path)
		},
		func(result providerFileResult) error {
			for _, symbol := range result.symbols {
				if len(aliasesByHandler[symbol.Name]) > 0 && registrationBindableKind(symbol.Kind) {
					counts[symbol.Name]++
				}
			}
			return nil
		},
	)
	if err != nil {
		return nil, err
	}
	return counts, nil
}

// Keep the candidate census regression tests independent of the parallel
// provider. The public provider sends file bodies to the same Rust core.
func processProviderFile(ctx context.Context, sc sourceContext, spec profileSpec, limit, index int, path string) providerFileResult {
	result := readProviderFile(ctx, sc, spec, limit, index, path)
	if !result.parsed {
		return result
	}
	parser, err := newChangeParser(ctx, time.Time{})
	if err != nil {
		panic(err)
	}
	defer parser.abort()
	entities, _, _, err := parser.parse(ctx, path, result.source)
	if err != nil {
		panic(err)
	}
	// The registration census consumes only the declaration name and kind.
	for _, e := range entities {
		result.symbols = append(result.symbols, SymbolRecord{Name: e.Name, Kind: e.Kind})
	}
	return result
}
