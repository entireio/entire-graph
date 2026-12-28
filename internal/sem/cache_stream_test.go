package sem

import (
	"bytes"
	"compress/gzip"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strings"
	"testing"
)

// The streaming encoder is the goexperiment.jsonv2 file, and Go 1.27 (the go.mod floor, and the
// version CI, mise and release builds use) enables that experiment by default. The streaming
// bound in TestCacheEntryWriteStreamsEncoding applies only when that file is compiled, so a build
// that silently fell back to the buffering encoder would pass it vacuously. Only an explicit
// GOEXPERIMENT=nojsonv2 (the CI step that exercises the fallback) may compile the fallback; the
// toolchain records that opt-out in runtime.Version() as an "X:nojsonv2" suffix.
func TestDefaultBuildCompilesStreamingCacheEncoder(t *testing.T) {
	if cacheEncodeStreams {
		return
	}
	if strings.Contains(runtime.Version(), "nojsonv2") {
		t.Skipf("%s selects the buffering fallback on purpose", runtime.Version())
	}
	t.Fatalf("this build compiled the buffering cache encoder (cache_encode_legacy.go) without GOEXPERIMENT=nojsonv2; "+
		"cache writes would hold the whole encoding in memory and the streaming test is vacuous (toolchain %s)", runtime.Version())
}

func TestIndexStreamRefusesIncompleteSnapshots(t *testing.T) {
	repo := aliasGrepFixture(t, map[string]string{"a.go": "package p\nfunc First() {}\n"})
	ctx, dir := t.Context(), t.TempDir()
	const version = "replay-test"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	header, hit, err := PreindexProviderSummary(ctx, repo, version, opts, dir)
	if err != nil || hit || header.Stats.Symbols == 0 {
		t.Fatalf("expected a fresh index with symbols: %+v, hit=%v err=%v", header.Stats, hit, err)
	}
	binding, ok, err := loadCachedCompleteSearchSnapshotBinding(ctx, repo, version, opts, dir)
	if err != nil || !ok {
		t.Fatalf("load: ok=%v err=%v", ok, err)
	}
	path := filepath.Join(dir, binding.entry.relative)
	clean, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"history", "derived", "truncated", "timeout", "unmatched symbol"} {
		t.Run(name, func(t *testing.T) {
			tx, err := BeginProviderRecordsCache(ctx, repo, version, header.Commit, header.Tree, "snapshot", dir, opts)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, clean, 0600); err != nil {
				t.Fatal(err)
			}
			if name == "history" {
				tx.options.historyCochanges = &capturedFileCochanges{unavailable: true}
			} else {
				rewriteCachedJSON(t, path, func(row map[string]any) {
					snapshot := row["snapshot"].(map[string]any)
					switch name {
					case "derived":
						row["derived_from"] = "selective-view"
					case "truncated", "timeout":
						code := AnalysisBudgetExceededCode
						if name == "timeout" {
							code = "E_PARSE_TIMEOUT"
						}
						snapshot["Header"].(map[string]any)["partial_failures"] = []PartialFailure{{Code: code}}
					case "unmatched symbol":
						snapshot["Symbols"].([]any)[0].(map[string]any)["file_path"] = "absent.go"
					}
				})
			}
			var records, headers int
			hit, err := tx.ReplayIndex(func(record any) error {
				records++
				if _, ok := record.(SnapshotHeader); ok {
					headers++
				}
				return nil
			})
			if name == "unmatched symbol" {
				// Output has started. The caller must see a terminal error,
				// never a miss that would fall through to a second header.
				if !hit || err == nil || err.Error() != "index symbol without a matching file" || headers != 1 || records < 2 {
					t.Fatalf("hit=%v err=%v records=%d headers=%d", hit, err, records, headers)
				}
			} else if hit || err != nil || records != 0 {
				t.Fatalf("expected a clean miss before output, hit=%v err=%v records=%d", hit, err, records)
			}
		})
	}
}

func TestIndexStreamRejectsDamagedOrderBeforeOutput(t *testing.T) {
	repo := aliasGrepFixture(t, map[string]string{
		"a.go": "package p\nfunc First() { Second() }\n",
		"b.go": "package p\nfunc Second() {}\n",
	})
	ctx, dir := t.Context(), t.TempDir()
	const version = "order-test"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	header, hit, err := PreindexProviderSummary(ctx, repo, version, opts, dir)
	if err != nil || hit || header.Stats.Relations < 2 {
		t.Fatalf("expected a fresh index with multiple edges: %+v, hit=%v err=%v", header.Stats, hit, err)
	}
	tx, err := BeginProviderRecordsCache(ctx, repo, version, header.Commit, header.Tree, "edges", dir, opts)
	if err != nil {
		t.Fatal(err)
	}
	// An output error is final. A fallback here would emit a second header.
	seen := 0
	hit, err = tx.ReplayIndex(func(any) error { seen++; return io.ErrClosedPipe })
	if !hit || !errors.Is(err, io.ErrClosedPipe) || seen != 1 {
		t.Fatalf("write error: hit=%v err=%v records=%d", hit, err, seen)
	}
	preloaded, ok, err := loadCachedCompleteSearchSnapshotBinding(ctx, repo, version, opts, dir)
	if err != nil || !ok {
		t.Fatalf("load: ok=%v err=%v", ok, err)
	}
	path := filepath.Join(dir, preloaded.entry.relative)
	rewriteCachedJSON(t, path, func(row map[string]any) {
		order := row["stream_order"].([]any)
		order[0] = order[1]
	})
	seen = 0
	hit, err = tx.ReplayIndex(func(any) error { seen++; return nil })
	if hit || err != nil || seen != 0 {
		t.Fatalf("invalid permutation: hit=%v err=%v records=%d", hit, err, seen)
	}
}

// cacheEntry.write used json.Encoder, which marshals the whole value into one buffer before
// writing. Persisting a large snapshot therefore held the snapshot plus its entire uncompressed
// encoding. The write must stream: allocation during a write has to stay far below the size of
// the encoding.
func TestCacheEntryWriteStreamsEncoding(t *testing.T) {
	// ~48 MiB of JSON, in values that need no per-element allocation to encode.
	value := make([]string, 48<<10)
	line := strings.Repeat("x", 1<<10)
	for index := range value {
		value[index] = line
	}
	encodedSize := uint64(len(value) * (len(line) + 3))

	entry := testCacheEntry(t)
	var before, after runtime.MemStats
	runtime.GC()
	runtime.ReadMemStats(&before)
	if err := entry.write("stream", value); err != nil {
		t.Fatal(err)
	}
	runtime.ReadMemStats(&after)
	allocated := after.TotalAlloc - before.TotalAlloc
	// Only a jsonv2 toolchain has a streaming marshaler; the !goexperiment.jsonv2 fallback buffers
	// by design, so the bound applies there alone. The decode check below runs on both.
	if cacheEncodeStreams && allocated > encodedSize/4 {
		t.Fatalf("cache write allocated %d bytes for a %d-byte encoding; it buffers instead of streaming", allocated, encodedSize)
	}

	file, err := entry.open()
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	reader, err := gzip.NewReader(file)
	if err != nil {
		t.Fatal(err)
	}
	var decoded []string
	if err := json.NewDecoder(reader).Decode(&decoded); err != nil {
		t.Fatal(err)
	}
	if len(decoded) != len(value) || decoded[0] != line || decoded[len(decoded)-1] != line {
		t.Fatal("streamed cache artifact does not decode to the value written")
	}
}

// The streamed encoding must be byte-identical to what json.Encoder with SetEscapeHTML(false)
// produced, so artifacts written by either build are the same bytes and readers see no change.
func TestEncodeCacheValueMatchesV1Encoder(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "auth.go", "package auth\n\n// Validate checks <tokens> & \"quotes\"   é.\nfunc ValidateToken(raw string) (bool, error) { return raw != \"\", nil }\n\ntype Session struct{ ID string }\n\nfunc (s *Session) Refresh() error { _, err := ValidateToken(s.ID); return err }\n")
	write(t, repo, "web.ts", "export function handler(req: Request): Response { return fetch(\"/api/<x>&y\") as any }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	values := []any{
		cachedSearchSnapshot{},
		cacheGenerationMarker{Generation: "abc<&>"},
		map[string]any{"html": "<script>&amp;</script>", "sep": "  ", "bad": "\xff", "n": 1.5e300, "nil": nil},
	}
	for _, profile := range []Profile{ProfileFull, ProfileFast, ProfileSyntaxOnly} {
		snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		values = append(values, newCachedSearchSnapshot("test-version", snapshot.Header.Commit, snapshot.Header.Tree, ProviderSnapshotOptions{Profile: profile}, snapshot))
	}
	for index, value := range values {
		var legacy bytes.Buffer
		encoder := json.NewEncoder(&legacy)
		encoder.SetEscapeHTML(false)
		if err := encoder.Encode(value); err != nil {
			t.Fatal(err)
		}
		var streamed bytes.Buffer
		if err := encodeCacheValue(&streamed, value); err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(legacy.Bytes(), streamed.Bytes()) {
			t.Fatalf("value %d: streamed encoding differs from json.Encoder\nlegacy=%q\nstreamed=%q", index, legacy.String(), streamed.String())
		}
	}
}

func TestCacheEntryWriteDigestMatchesStoredBytes(t *testing.T) {
	entry := testCacheEntry(t)
	written, err := entry.writeDigest("digest", map[string]string{"k": "v"})
	if err != nil {
		t.Fatal(err)
	}
	stored, err := entry.digest()
	if err != nil {
		t.Fatal(err)
	}
	if written != stored {
		t.Fatal("digest of the stored artifact differs from the digest of the bytes written")
	}
	// Any change to the stored bytes must change the digest.
	path := filepath.Join(entry.root, entry.relative)
	content, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, content[:len(content)-1], 0o600); err != nil {
		t.Fatal(err)
	}
	if truncated, err := entry.digest(); err != nil || truncated == written {
		t.Fatalf("truncated artifact digest = %x, %v; want a different digest", truncated, err)
	}
}

// The digest re-read uses the same confined open as every reader, so an entry reachable only
// through a symlink out of the cache directory cannot verify.
func TestCacheEntryDigestRejectsSymlinkEscape(t *testing.T) {
	parent := t.TempDir()
	cacheDir := filepath.Join(parent, "cache")
	if err := os.MkdirAll(cacheDir, 0o700); err != nil {
		t.Fatal(err)
	}
	outside, err := newCacheEntry(filepath.Join(parent, "outside"), "search", "v1", strings.Repeat("d", 64))
	if err != nil {
		t.Fatal(err)
	}
	if err := outside.write("seed", "outside"); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join("..", "outside", "search"), filepath.Join(cacheDir, "search")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	inside, err := newCacheEntry(cacheDir, "search", "v1", strings.Repeat("d", 64))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := outside.digest(); err != nil {
		t.Fatalf("control: the outside entry itself must be readable: %v", err)
	}
	if _, err := inside.digest(); err == nil {
		t.Fatal("digest read followed a symlink out of the cache directory")
	}
}

func preindexTestRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "auth.go", "package auth\nfunc ValidateToken() bool { return true }\nfunc Login() bool { return ValidateToken() }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	return repo
}

// A preindex entry that does not hold exactly the bytes written (truncated or corrupted after
// the rename, or unreadable) must fail the explicit index command, which promises a durable
// artifact. Both the persist and its one retry see the damage here.
func TestPreindexRejectsCorruptedPersistedEntry(t *testing.T) {
	for _, damage := range []struct {
		name  string
		apply func(t *testing.T, path string)
	}{
		{"truncated", func(t *testing.T, path string) {
			content, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, content[:len(content)/2], 0o600); err != nil {
				t.Fatal(err)
			}
		}},
		{"corrupted", func(t *testing.T, path string) {
			content, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			content[len(content)/2] ^= 0xff
			if err := os.WriteFile(path, content, 0o600); err != nil {
				t.Fatal(err)
			}
		}},
		{"removed", func(t *testing.T, path string) {
			if err := os.Remove(path); err != nil {
				t.Fatal(err)
			}
		}},
	} {
		t.Run(damage.name, func(t *testing.T) {
			repo := preindexTestRepo(t)
			cacheDir := t.TempDir()
			verifications := 0
			_, _, err := preindexProviderSnapshotWithPersistenceVerifier(
				t.Context(), repo, "test-version", ProviderSnapshotOptions{Profile: ProfileFast}, cacheDir,
				func(entry cacheEntry) (cacheDigest, error) {
					verifications++
					damage.apply(t, filepath.Join(entry.root, entry.relative))
					return entry.digest()
				},
			)
			if err == nil {
				t.Fatal("preindex accepted a damaged persisted entry")
			}
			if verifications != 2 {
				t.Fatalf("verifications = %d, want the persist and one retry", verifications)
			}
		})
	}
}

// A mismatch on the first verification only (a concurrent writer replaced the entry) is retried,
// and the retry's intact entry is what later queries load.
func TestPreindexRetriesOneMismatchedPersist(t *testing.T) {
	repo := preindexTestRepo(t)
	cacheDir := t.TempDir()
	options := ProviderSnapshotOptions{Profile: ProfileFast}
	verifications := 0
	built, hit, err := preindexProviderSnapshotWithPersistenceVerifier(
		t.Context(), repo, "test-version", options, cacheDir,
		func(entry cacheEntry) (cacheDigest, error) {
			verifications++
			if verifications == 1 {
				return cacheDigest{}, errors.New("simulated unreadable entry")
			}
			return entry.digest()
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	if hit || verifications != 2 {
		t.Fatalf("hit=%t verifications=%d; want a miss verified twice", hit, verifications)
	}
	loaded, hit, err := loadCachedCompleteSearchSnapshot(t.Context(), repo, "test-version", options, cacheDir)
	if err != nil || !hit {
		t.Fatalf("persisted preindex not served: hit=%t err=%v", hit, err)
	}
	if !reflect.DeepEqual(loaded, built) {
		t.Fatal("served preindex differs from the snapshot preindex returned")
	}
}

// Equivalence: the persisted artifact is the same bytes the previous persist path produced
// (json.Encoder of the envelope), and it decodes to the snapshot preindex returned.
func TestPreindexPersistedEntryEquivalentToLegacyEncoding(t *testing.T) {
	repo := preindexTestRepo(t)
	for _, profile := range []Profile{ProfileFull, ProfileFast, ProfileSyntaxOnly} {
		cacheDir := t.TempDir()
		var persisted cacheEntry
		snapshot, _, err := preindexProviderSnapshotWithPersistenceVerifier(
			t.Context(), repo, "test-version", ProviderSnapshotOptions{Profile: profile}, cacheDir,
			func(entry cacheEntry) (cacheDigest, error) {
				persisted = entry
				return entry.digest()
			},
		)
		if err != nil {
			t.Fatal(err)
		}
		cached, err := readSearchSnapshot(persisted)
		if err != nil {
			t.Fatal(err)
		}
		if !reflect.DeepEqual(cached.Snapshot, snapshot) {
			t.Fatalf("%s: persisted snapshot does not decode to the returned snapshot", profile)
		}
		file, err := persisted.open()
		if err != nil {
			t.Fatal(err)
		}
		reader, err := gzip.NewReader(file)
		if err != nil {
			t.Fatal(err)
		}
		stored, err := io.ReadAll(reader)
		_ = file.Close()
		if err != nil {
			t.Fatal(err)
		}
		var legacy bytes.Buffer
		encoder := json.NewEncoder(&legacy)
		encoder.SetEscapeHTML(false)
		// The public snapshot is sorted and by itself carries no stream
		// permutation. Feed both encoders the same private order metadata.
		options := ProviderSnapshotOptions{Profile: profile, streamOrder: &cached.StreamOrder}
		if err := encoder.Encode(newCachedSearchSnapshot("test-version", snapshot.Header.Commit, snapshot.Header.Tree, options, snapshot)); err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(stored, legacy.Bytes()) {
			t.Fatalf("%s: persisted JSON differs from the legacy json.Encoder encoding", profile)
		}
	}
}

func TestRattleSnapshotRelationHeaders(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("Rattle uses the Rust companion")
	}
	repo := aliasGrepFixture(t, map[string]string{"lib.RT": "fn target() {}\n", "other.rs": "fn other() {}\n"})
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			spec := resolveProfile(profile)
			plain := leanHeader(sourceContext{paths: []string{"other.rs"}, listing: []string{"other.rs", "lib.RT"}}, "test", spec)
			mixed := leanHeader(sourceContext{paths: []string{"other.rs", "lib.RT"}}, "test", spec)
			for _, kind := range []string{ContractReference, ProofReference, GhostUse} {
				if slices.Contains(plain.RelationSet, kind) || slices.Contains(plain.SkippedRelations, kind) {
					t.Fatalf("unselected relation %s in Rust header", kind)
				}
				if slices.Contains(mixed.RelationSet, kind) != (profile != ProfileSyntaxOnly) || slices.Contains(mixed.SkippedRelations, kind) != (profile == ProfileSyntaxOnly) {
					t.Fatalf("incorrect placement of %s in mixed header", kind)
				}
			}
			if profile != ProfileFull {
				return
			}
			dir := t.TempDir()
			opts := ProviderSnapshotOptions{Profile: profile}
			header, _, err := PreindexProviderSummary(t.Context(), repo, "test", opts, dir)
			if err != nil {
				t.Fatal(err)
			}
			tx, err := BeginProviderRecordsCache(t.Context(), repo, "test", header.Commit, header.Tree, "snapshot", dir, opts)
			if err != nil {
				t.Fatal(err)
			}
			var got SnapshotHeader
			hit, err := tx.ReplayIndex(func(record any) error {
				if h, ok := record.(SnapshotHeader); ok {
					got = h
				}
				return nil
			})
			if err != nil || !hit || !slices.Equal(got.RelationSet, mixed.RelationSet) {
				t.Fatalf("replayed relations %v, hit=%v, error=%v", got.RelationSet, hit, err)
			}
		})
	}
}
