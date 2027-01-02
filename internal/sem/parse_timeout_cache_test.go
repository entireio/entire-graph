package sem

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

// A worker startup error is transient even with a known file path.
func unavailableWorkerSnapshot() cachedSearchSnapshot {
	var cache cachedSearchSnapshot
	cache.Tree = strings.Repeat("c", 40)
	cache.Snapshot.Header.PartialFailures = []PartialFailure{{
		Code:                 "E_PARSE_WORKER",
		Severity:             "warning",
		FilePath:             "src/big.ts",
		EffectOnCompleteness: "file record emitted but symbol parsing skipped because worker startup failed",
	}}
	return cache
}

// TestEverySearchSnapshotWriterRefusesARunDependentSnapshot drives the same
// writers as the truncation guard. Startup failures must not become hits.
func TestEverySearchSnapshotWriterRefusesARunDependentSnapshot(t *testing.T) {
	t.Parallel()
	cache := unavailableWorkerSnapshot()
	writers := []struct {
		name  string
		write func(cacheEntry) error
	}{
		{"writeSearchSnapshot", func(entry cacheEntry) error {
			return writeSearchSnapshot(entry, cache)
		}},
		{"writeSearchSnapshotAndStore", func(entry cacheEntry) error {
			_, err := writeSearchSnapshotAndStore(context.Background(), entry, cache)
			return err
		}},
		{"persistVerifiedSearchSnapshot", func(entry cacheEntry) error {
			_, err := persistVerifiedSearchSnapshot(context.Background(), entry, cache,
				func(cacheEntry) (cacheDigest, error) {
					t.Fatal("a run-dependent snapshot must be refused before anything is written")
					return cacheDigest{}, nil
				}, nil)
			return err
		}},
		{"writeSearchSnapshotCounts", func(entry cacheEntry) error {
			return writeSearchSnapshotCounts(entry, cache)
		}},
	}
	for _, writer := range writers {
		t.Run(writer.name, func(t *testing.T) {
			entry := truncationTestEntry(t)
			if err := writer.write(entry); !errors.Is(err, ErrRunDependentSnapshotNotCacheable) {
				t.Fatalf("%s stored a snapshot with a worker error (err = %v)", writer.name, err)
			}
			if _, err := readSearchSnapshot(entry); err == nil {
				t.Fatalf("%s left a readable entry behind", writer.name)
			}
		})
	}
}

func TestPythonRetryTimeoutKeepsUnsafeHealthAndCachedDiagnostics(t *testing.T) {
	t.Parallel()
	// python_timeout_keeps_grouped_declarations checks these frames against
	// a real Python parse with the recovery budget exhausted on a worker.
	stream, err := os.Open("testdata/python-retry-timeout.ndjson.golden")
	if err != nil {
		t.Fatal(err)
	}
	defer stream.Close()
	const path = "recovery/worker.py"
	p := rustProvider{
		count: 1, decoder: json.NewDecoder(stream),
		pending: []providerFileResult{{
			path: path, parsed: true, file: &FileRecord{ID: "repo:file:" + path, Path: path},
		}},
	}
	cache := cachedSearchSnapshot{Tree: strings.Repeat("c", 40)}
	if err := p.files(t.Context(), func(r providerFileResult) error {
		cache.Snapshot.Files = append(cache.Snapshot.Files, *r.file)
		cache.Snapshot.Symbols = append(cache.Snapshot.Symbols, r.symbols...)
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if symbols := cache.Snapshot.Symbols; len(symbols) != 1 || symbols[0].Name != "before" || symbols[0].Recovered {
		t.Fatalf("expected the original function, got %+v", symbols)
	}
	var done rustRelationRow
	if err := p.decode(t.Context(), &done); err != nil {
		t.Fatal(err)
	}
	failures := done.Failures
	if done.RecordType != "done" || len(failures) != 2 {
		t.Fatalf("expected both Python failures, got %+v", done)
	}
	codes := make(map[string]bool)
	for _, failure := range failures {
		if failure.FilePath != path {
			t.Fatalf("failure attributed to a different file: %+v", failure)
		}
		codes[failure.Code] = true
	}
	if !codes["E_PARSE_ERROR"] || !codes["E_PARSE_TIMEOUT"] {
		t.Fatalf("missing syntax error or recovery timeout: %+v", failures)
	}
	cache.Snapshot.Header.PartialFailures = failures
	stats := ProviderStats{Files: 1, ParsedFiles: 1, Symbols: len(cache.Snapshot.Symbols), PartialFailures: len(failures)}
	health := calculateGraphHealth(cache.Snapshot.Files, failures, stats)
	if health.Status != "unsafe" || health.FlaggedFiles != 1 {
		t.Fatalf("two diagnostics should flag a single unsafe file: %+v", health)
	}
	entry := truncationTestEntry(t)
	if err := writeSearchSnapshot(entry, cache); err != nil {
		t.Fatal(err)
	}
	restored, err := readSearchSnapshot(entry)
	if err != nil || !reflect.DeepEqual(restored.Snapshot.Header.PartialFailures, failures) || len(restored.Snapshot.Symbols) != 1 || restored.Snapshot.Symbols[0].Name != "before" {
		t.Fatalf("retry diagnostics and original declaration must survive replay: %v, %+v", err, restored.Snapshot)
	}
}

// Control: a failure caused by the bytes themselves is the tree's answer and
// is still cached, so the refusal is not a blanket one on partial failures.
func TestSearchSnapshotWithByteDependentFailureStillWrites(t *testing.T) {
	t.Parallel()
	cache := unavailableWorkerSnapshot()
	cache.Snapshot.Header.PartialFailures[0].Code = "E_PARSE_ERROR"
	entry := truncationTestEntry(t)
	if err := writeSearchSnapshot(entry, cache); err != nil {
		t.Fatalf("writeSearchSnapshot refused a parse error: %v", err)
	}
	if _, err := readSearchSnapshot(entry); err != nil {
		t.Fatalf("snapshot with a parse error did not land: %v", err)
	}
}

func TestProviderRecordsCacheRefusesRunDependentSnapshot(t *testing.T) {
	t.Parallel()
	repo, cacheDir := t.TempDir(), t.TempDir()
	const (
		version = "test-v1"
		tree    = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
		mode    = "snapshot"
	)
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	records := []byte("{\"record_type\":\"header\"}\n")
	summary := &SnapshotSummary{RecordType: "summary", PartialFailures: unavailableWorkerSnapshot().Snapshot.Header.PartialFailures}
	// The refusal is an error so the CLI says "not stored", as it does for a
	// truncation, and the spool is discarded: the CLI drops its reference
	// after Store, so a spool left open here leaked its temp file.
	if err := storeProviderRecordsForTest(context.Background(), repo, version, tree, mode, cacheDir, opts, records, summary); !errors.Is(err, ErrRunDependentSnapshotNotCacheable) {
		t.Fatalf("store after worker startup failure: err = %v", err)
	}
	if err := filepath.WalkDir(cacheDir, func(path string, d fs.DirEntry, err error) error {
		if err == nil && !d.IsDir() && strings.Contains(d.Name(), "stream") {
			t.Errorf("refused Store left its spool behind: %s", path)
		}
		return err
	}); err != nil {
		t.Fatal(err)
	}
	if _, _, hit, err := LoadProviderRecords(context.Background(), repo, version, tree, tree, mode, cacheDir, opts); err != nil {
		t.Fatalf("load: %v", err)
	} else if hit {
		t.Fatal("records with a worker startup failure were stored and replayed")
	}
}

// timeoutRepo commits a TypeScript file whose relation-phase scope parse is
// large enough to observe an expired budget (see
// TestTypeScriptRelationScanParseTimeoutRecordsPartialFailure).
func timeoutRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	var source strings.Builder
	source.WriteString("namespace Utils { export function parse() {} }\n")
	source.WriteString("export function run() { Utils.parse(); }\n")
	for i := 0; i < 2000; i++ {
		fmt.Fprintf(&source, "export function generated%d(value: number) { return value; }\n", i)
	}
	write(t, repo, "src/parser.ts", source.String())
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	return repo
}

func hasCode(warnings []ProviderWarning, code string) bool {
	for _, warning := range warnings {
		if warning.Code == code {
			return true
		}
	}
	return false
}

// Not parallel: the first run expires the package-wide scope budget.
func TestPreindexReplaysFileTimeoutUntilForced(t *testing.T) {
	repo, dir := timeoutRepo(t), t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	saved := jsScanParseTimeout
	jsScanParseTimeout = time.Nanosecond
	first, hit, err := PreindexProviderSnapshot(t.Context(), repo, "v", opts, dir)
	jsScanParseTimeout = saved
	if err != nil || hit || len(first.Header.PartialFailures) == 0 || hasCode(first.Header.Warnings, SnapshotNotCachedCode) || hasRelationBySymbolName(first, "CALLS", "run", "parse") {
		t.Fatalf("expected a partial, stored cold result: hit=%v err=%v header=%+v", hit, err, first.Header)
	}
	for _, failure := range first.Header.PartialFailures {
		if failure.Code != "E_PARSE_TIMEOUT" || failure.FilePath != "src/parser.ts" {
			t.Fatalf("unexpected failure: %+v", failure)
		}
	}
	second, hit, err := PreindexProviderSnapshot(t.Context(), repo, "v", opts, dir)
	if err != nil || !hit || !reflect.DeepEqual(first.Header.PartialFailures, second.Header.PartialFailures) || hasRelationBySymbolName(second, "CALLS", "run", "parse") {
		t.Fatalf("expected the original timeout on a hit: hit=%v err=%v header=%+v", hit, err, second.Header)
	}
	opts.ForceRebuild = true
	clean, hit, err := PreindexProviderSnapshot(t.Context(), repo, "v", opts, dir)
	if err != nil || hit || len(clean.Header.PartialFailures) > 0 || !hasRelationBySymbolName(clean, "CALLS", "run", "parse") {
		t.Fatalf("forced rebuild did not recover: hit=%v err=%v header=%+v", hit, err, clean.Header)
	}
	opts.ForceRebuild = false
	replay, hit, err := PreindexProviderSnapshot(t.Context(), repo, "v", opts, dir)
	if err != nil || !hit || len(replay.Header.PartialFailures) > 0 || !hasRelationBySymbolName(replay, "CALLS", "run", "parse") {
		t.Fatalf("clean replacement was not replayed: hit=%v err=%v header=%+v", hit, err, replay.Header)
	}
}

// corruptSearchEntries overwrites every complete search entry under cacheDir
// and returns how many it damaged.
func corruptSearchEntries(t *testing.T, cacheDir string) int {
	t.Helper()
	n := 0
	err := filepath.WalkDir(filepath.Join(cacheDir, "search"), func(path string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if !d.IsDir() && strings.HasSuffix(path, ".json.gz") {
			n++
			return os.WriteFile(path, []byte("garbage"), 0o644)
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	return n
}

// TestCorruptedSearchEntryIsRebuiltWithWarning is the trail's second case: a
// damaged entry yields the correct answer and a warning saying it was rebuilt,
// through `index` and through a lookup.
func TestCorruptedSearchEntryIsRebuiltWithWarning(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.go", "package a\n\nfunc A() int { return B() }\n\nfunc B() int { return 1 }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	cacheDir := t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}

	// Control: a cold cache is an ordinary miss, not damage.
	cold, hit, err := PreindexProviderSummary(t.Context(), repo, "v", opts, cacheDir)
	if err != nil {
		t.Fatal(err)
	}
	if hit || hasCode(cold.Warnings, CacheEntryRebuiltCode) {
		t.Fatalf("cold index: hit=%v warnings=%#v", hit, cold.Warnings)
	}

	if corruptSearchEntries(t, cacheDir) == 0 {
		t.Fatal("index wrote no entry to corrupt")
	}
	rebuilt, hit, err := PreindexProviderSummary(t.Context(), repo, "v", opts, cacheDir)
	if err != nil {
		t.Fatalf("a corrupted entry must not fail index: %v", err)
	}
	if hit {
		t.Fatal("a corrupted entry was reported as a hit")
	}
	if !hasCode(rebuilt.Warnings, CacheEntryRebuiltCode) {
		t.Fatalf("rebuilt index carries no %s warning: %#v", CacheEntryRebuiltCode, rebuilt.Warnings)
	}
	if rebuilt.Stats.Symbols != cold.Stats.Symbols || rebuilt.Stats.Relations != cold.Stats.Relations {
		t.Fatalf("rebuilt counts %+v differ from the original %+v", rebuilt.Stats, cold.Stats)
	}

	// The warning belongs to the run that rebuilt; the entry it wrote is clean.
	again, hit, err := PreindexProviderSummary(t.Context(), repo, "v", opts, cacheDir)
	if err != nil {
		t.Fatal(err)
	}
	if !hit || hasCode(again.Warnings, CacheEntryRebuiltCode) {
		t.Fatalf("index after the rebuild: hit=%v warnings=%#v", hit, again.Warnings)
	}

	// A lookup on a damaged entry: same answer, same warning.
	corruptSearchEntries(t, cacheDir)
	snapshot, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "v", opts, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("lookup reported a corrupted entry as a hit")
	}
	if !hasCode(snapshot.Header.Warnings, CacheEntryRebuiltCode) {
		t.Fatalf("lookup carries no %s warning: %#v", CacheEntryRebuiltCode, snapshot.Header.Warnings)
	}
	if !hasRelationBySymbolName(snapshot, "CALLS", "A", "B") {
		t.Fatalf("rebuilt lookup lost A -> B: %#v", relationsOfType(snapshot.Relations, "CALLS"))
	}
	if !IsRunWarning(CacheEntryRebuiltCode) || DiagnosticEffectScope(CacheEntryRebuiltCode, "") != EffectScopeSnapshot {
		t.Fatal("the rebuild warning must be a snapshot-scoped run warning")
	}
}

// A selective `query --head` that rebuilds a damaged complete entry reports
// the complete header (onCompleteDerivation), so the warning must be there too.
func TestSelectiveQueryReportsRebuiltCompleteEntry(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.go", "package a\n\nfunc A() int { return B() }\n\nfunc B() int { return 1 }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	cacheDir := t.TempDir()
	if _, _, err := PreindexProviderSummary(t.Context(), repo, "v", ProviderSnapshotOptions{Profile: ProfileFull}, cacheDir); err != nil {
		t.Fatal(err)
	}
	if corruptSearchEntries(t, cacheDir) == 0 {
		t.Fatal("index wrote no entry to corrupt")
	}
	var reported *SnapshotHeader
	options := ProviderSnapshotOptions{
		Profile:              ProfileFull,
		OnlyFiles:            []string{"a.go"},
		onCompleteDerivation: func(header SnapshotHeader) { reported = &header },
	}
	snapshot, hit, err := loadOrBuildSearchSnapshot(t.Context(), repo, "v", options, cacheDir, false, nil)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("a damaged complete entry was served as a hit")
	}
	if reported == nil {
		t.Fatal("the selection was not derived from a rebuilt complete snapshot")
	}
	if !hasCode(reported.Warnings, CacheEntryRebuiltCode) {
		t.Fatalf("complete header the query reports lacks %s: %#v", CacheEntryRebuiltCode, reported.Warnings)
	}
	n := 0
	for _, warning := range snapshot.Header.Warnings {
		if warning.Code == CacheEntryRebuiltCode {
			n++
		}
	}
	if n != 1 {
		t.Fatalf("selective snapshot carries %d %s warnings, want 1: %#v", n, CacheEntryRebuiltCode, snapshot.Header.Warnings)
	}
}

// A real provider process is necessary here. A synthetic failure frame
// cannot show that a native assertion leaves its caller and cache intact.
func TestParserFailureIsFileLocal(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	heredoc := func(n int) string {
		tag := strings.Repeat("R", n)
		return "value = <<" + tag + "\ndef hidden; end\n" + tag + "\ndef visible; end\n"
	}
	packet := make([]byte, 188)
	for i := 1; i < 187; i++ {
		packet[i] = byte(i)
	}
	packet[0] = 0x47
	var filler strings.Builder
	for i := 0; i < 128; i++ {
		filler.Write([]byte{0x47, 0x1f, 0xff, 0x10 | byte(i%16)})
		filler.WriteString(strings.Repeat("\xff", 184))
	}
	for _, route := range []string{"", "all"} {
		t.Setenv("ENTIRE_GRAPH_NEXT", route)
		for _, tc := range []struct{ path, body, language, code string }{
			{"control.rb", heredoc(255), "Ruby", ""},
			{"edge.rb", heredoc(256), "Ruby", ""},
			{"long.rb", heredoc(300), "Ruby", ""},
			{"budget.ts", strings.Repeat("x=/[;\n", 8192) + "function visible() {}\n", "TypeScript", "E_PARSE_ERROR"},
			{"short.ts", filler.String()[:7*188], "TypeScript", "E_BINARY"},
			{"filler.ts", filler.String(), "TypeScript", "E_BINARY"},
			{"bad.ts", "\x00\xff\x01\x02", "TypeScript", "E_BINARY"},
			{"video.ts", strings.Repeat(string(packet), 128), "TypeScript", "E_BINARY"},
			{"broken.inc", "procedure Foo;\n" + strings.Repeat("\x00", 100), "Pascal", "E_BINARY"},
			// The semicolon is byte 1024, then 1025. Classification counts tokens,
			// so leading whitespace and comments must not truncate a declaration.
			{"at.inc", strings.Repeat(" ", 1009) + "procedure Ping;\n" + strings.Repeat("\x00", 1500), "Pascal", "E_BINARY"},
			{"past.inc", strings.Repeat(" ", 1010) + "procedure Ping;\n" + strings.Repeat("\x00", 1500), "Pascal", "E_BINARY"},
			{"comment.inc", "{" + strings.Repeat("x", 1024) + "}\nprocedure Entry;\n" + strings.Repeat("\x00", 1500), "Pascal", "E_BINARY"},
			{"zeros.ts", strings.Repeat("\x00", 900000), "TypeScript", "E_BINARY"},
		} {
			t.Run(route+"/"+tc.path, func(t *testing.T) {
				repo, dir := t.TempDir(), t.TempDir()
				initRepo(t, repo)
				writeFile(t, repo, "live.py", "def target():\n    return 1\n\ndef caller():\n    return target()\n")
				writeFile(t, repo, "real.ts", "export function real() { return 1 }\n")
				writeFile(t, repo, "other.inc", "unrelated\n"+strings.Repeat("\x00", 100))
				writeFile(t, repo, "disk.vhd", "conectix"+strings.Repeat("\x00", 64))
				writeFile(t, repo, tc.path, tc.body)
				git(t, repo, "add", ".")
				git(t, repo, "commit", "-m", "mixed source")
				opts := ProviderSnapshotOptions{Profile: ProfileFull}
				for _, wantHit := range []bool{false, true} {
					snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, "v", opts, dir)
					if err != nil || hit != wantHit || !hasRelationBySymbolName(snap, "CALLS", "caller", "target") {
						t.Fatalf("healthy caller or replay missing: hit=%v err=%v header=%+v", hit, err, snap.Header)
					}
					if len(snap.Files) != 3 || hasCode(snap.Header.Warnings, UndecodedSourceCode) {
						t.Fatalf("unexpected inventory or text warning: %+v %+v", snap.Files, snap.Header.Warnings)
					}
					found, visible := false, false
					for _, symbol := range snap.Symbols {
						if symbol.FilePath == "real.ts" && symbol.Name == "real" {
							found = true
						}
						if symbol.FilePath == tc.path {
							if symbol.Name == "hidden" {
								t.Fatal("heredoc content became code")
							}
							visible = visible || symbol.Name == "visible"
						}
					}
					if !found || (tc.code != "E_BINARY" && !visible) {
						t.Fatalf("missing declarations: real=%v visible=%v", found, visible)
					}
					failures := snap.Header.PartialFailures
					if tc.code == "" {
						if len(failures) != 0 {
							t.Fatalf("control failed: %+v", failures)
						}
						continue
					}
					language := tc.language
					if tc.code == "E_PARSE_ERROR" {
						// Syntax errors take their language from the file record.
						language = ""
					}
					if len(failures) != 1 || failures[0].Code != tc.code || failures[0].FilePath != tc.path || failures[0].Language != language || failures[0].EffectScope != EffectScopeFile || failures[0].Detail == "" {
						t.Fatalf("expected one file diagnostic, got %+v", failures)
					}
					health := snap.Header.Completeness.Health
					counts := health.Languages[tc.language]
					if health.Languages["Python"].FlaggedFiles != 0 {
						t.Fatalf("unrelated language affected: %+v", health)
					}
					if tc.code == "E_BINARY" {
						if counts.IntentionalSkippedFiles != 1 || counts.FlaggedFiles != 0 || snap.Header.Stats.ParsedFiles != 2 {
							t.Fatalf("binary reached parser: %+v", snap.Header)
						}
					} else if counts.FlaggedFiles != 1 || counts.SourceFiles != 2 || counts.IntentionalSkippedFiles != 0 || health.Status != "unsafe" || snap.Header.Stats.ParsedFiles != 3 {
						t.Fatalf("expected one flagged syntax error in parsed TypeScript: %+v", health)
					}
				}
				if tc.code != "" {
					writeFile(t, repo, tc.path, "")
					git(t, repo, "commit", "-am", "repair file")
					clean, hit, err := PreindexProviderSnapshot(t.Context(), repo, "v", opts, dir)
					if err != nil || hit || len(clean.Header.PartialFailures) != 0 || !hasRelationBySymbolName(clean, "CALLS", "caller", "target") {
						t.Fatalf("edited tree: hit=%v err=%v header=%+v", hit, err, clean.Header)
					}
				}
			})
		}
	}
}

// The native worker test injects a real abort and a rejected allocation.
// Replay those two file-local outcomes here without depending on a grammar
// defect to trigger them on a particular platform.
func TestParserFaultCacheReplay(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	for _, route := range []string{"", "all"} {
		t.Setenv("ENTIRE_GRAPH_NEXT", route)
		for _, code := range []string{"E_PARSE_CRASH", "E_PARSE_MEMORY"} {
			t.Run(route+"/"+code, func(t *testing.T) {
				repo, dir := t.TempDir(), t.TempDir()
				initRepo(t, repo)
				writeFile(t, repo, "live.py", "def target(): return 1\ndef caller(): return target()\n")
				writeFile(t, repo, "fault.rb", "# no declarations\n")
				git(t, repo, "add", ".")
				git(t, repo, "commit", "-m", "mixed source")
				opts := ProviderSnapshotOptions{Profile: ProfileFull}
				var entry cacheEntry
				snap, hit, err := preindexProviderSnapshotWithPersistenceVerifier(t.Context(), repo, "v", opts, dir, func(e cacheEntry) (cacheDigest, error) {
					entry = e
					return e.digest()
				})
				if err != nil || hit || len(snap.Header.PartialFailures) != 0 {
					t.Fatalf("initial snapshot: hit=%v err=%v header=%+v", hit, err, snap.Header)
				}
				failures := []PartialFailure{{Code: code, Severity: "warning", FilePath: "fault.rb", Language: "Ruby", EffectScope: EffectScopeFile, Detail: "isolated worker stopped"}}
				snap.Header.PartialFailures = failures
				snap.Header.Stats.PartialFailures = 1
				snap.Header.Stats.ParsedFiles = 1
				snap.Header.Completeness.Health = calculateGraphHealth(snap.Files, failures, snap.Header.Stats)
				// Preserve the provider's exact cache key, metadata and healthy records.
				cached, err := readSearchSnapshot(entry)
				if err != nil {
					t.Fatal(err)
				}
				cached.Snapshot.Header = snap.Header
				if err := writeSearchSnapshot(entry, cached); err != nil {
					t.Fatal(err)
				}
				restored, hit, err := PreindexProviderSnapshot(t.Context(), repo, "v", opts, dir)
				if err != nil || !hit {
					t.Fatalf("expected cached failure: hit=%v err=%v", hit, err)
				}
				for _, result := range []ProviderSnapshot{snap, restored} {
					h := result.Header.Completeness.Health
					if !reflect.DeepEqual(result.Header.PartialFailures, failures) || h.Status == "ok" || h.Languages["Ruby"].FlaggedFiles != 1 || h.Languages["Ruby"].Status != "degraded" || h.Languages["Python"].FlaggedFiles != 0 || !hasRelationBySymbolName(result, "CALLS", "caller", "target") {
						t.Fatalf("lost isolated failure or healthy call: %+v", result.Header)
					}
				}
				writeFile(t, repo, "fault.rb", "def repaired; end\n")
				git(t, repo, "commit", "-am", "repair file")
				clean, hit, err := PreindexProviderSnapshot(t.Context(), repo, "v", opts, dir)
				if err != nil || hit || clean.Header.Tree == restored.Header.Tree || len(clean.Header.PartialFailures) != 0 || !hasRelationBySymbolName(clean, "CALLS", "caller", "target") {
					t.Fatalf("repair: hit=%v err=%v header=%+v", hit, err, clean.Header)
				}
			})
		}
	}
}

func TestBinaryContentEvidence(t *testing.T) {
	for _, test := range []struct {
		text   string
		binary bool
	}{
		{"\x00\xff\x01\x02\x03", true},
		{"\x01\x02\x03\x04text", true},
		{"a\x00b\x00c\x00", false},
		{"a\x00\xe9\x00c\x00", false},
		{"\x00a\x00\xe9\x00c", false},
		{"\x00a\x00\x81\x00c", true},
		{"\x00\xff\x00\xff", true},
		{"\x00a\x00b\x00c", false},
		{"readable line\ntext\n\xff\x00", false},
		{"\x00\x00\x00\x00", true},
	} {
		if binarySource(test.text) != test.binary {
			t.Errorf("incorrect classification of %q", test.text)
		}
	}
}

func TestFileReadFailureKeepsCachePolicy(t *testing.T) {
	failures := []PartialFailure{{Code: "E_FILE_READ", FilePath: "missing.go", EffectScope: EffectScopeFile}}
	if partialFailuresRunDependent(failures) {
		t.Fatal("ordinary read error made the entire snapshot uncacheable")
	}
	failures = append(failures, PartialFailure{Code: "E_PARSE_WORKER", FilePath: "scan.ts", EffectScope: EffectScopeFile})
	if !partialFailuresRunDependent(failures) {
		t.Fatal("transient worker failure permitted snapshot reuse")
	}
}
