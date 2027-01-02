//go:build !windows

package sem

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

// A subprocess is required here: SQLite can block inside the filesystem open, before it can
// observe a cancelled query context. The parent kills a regressed reader instead of hanging too.
func TestSearchStoreReadersRejectFIFO(t *testing.T) {
	const helperEnv = "ENTIRE_GRAPH_TEST_FIFO_STORE_READER"
	if mode := os.Getenv(helperEnv); mode != "" {
		entry := cacheEntry{root: os.Getenv("ENTIRE_GRAPH_TEST_FIFO_STORE_ROOT"), relative: "entry.json.gz"}
		ctx, cancel := context.WithTimeout(t.Context(), 100*time.Millisecond)
		defer cancel()
		var err error
		switch mode {
		case "focused":
			_, db, readErr := openExactSearchStoreForEntry(ctx, entry, "tree", cacheEntry.digest, true)
			if db != nil {
				_ = db.Close()
			}
			err = readErr
		case "exact":
			_, db, readErr := openExactSearchStoreForEntry(ctx, entry, "tree", cacheEntry.digest, false)
			if db != nil {
				_ = db.Close()
			}
			err = readErr
		case "full":
			_, err = loadSearchStore(ctx, filepath.Join(entry.root, "entry.sqlite"), "")
		default:
			t.Fatalf("unknown reader %q", mode)
		}
		if err == nil {
			t.Fatal("FIFO was accepted as a store")
		}
		return
	}

	for _, entryPresent := range []bool{false, true} {
		entryState := "missing-entry"
		if entryPresent {
			entryState = "existing-entry"
		}
		t.Run(entryState, func(t *testing.T) {
			for _, linked := range []bool{false, true} {
				shape := "fifo"
				if linked {
					shape = "symlink-to-fifo"
				}
				t.Run(shape, func(t *testing.T) {
					root := t.TempDir()
					fifo := filepath.Join(root, "entry.sqlite")
					if linked {
						fifo = filepath.Join(root, "pipe")
					}
					if err := syscall.Mkfifo(fifo, 0o600); err != nil {
						t.Fatal(err)
					}
					if linked {
						if err := os.Symlink(fifo, filepath.Join(root, "entry.sqlite")); err != nil {
							t.Fatal(err)
						}
					}
					if entryPresent {
						if err := (cacheEntry{root: root, relative: "entry.json.gz"}).write("fixture", cachedSearchSnapshot{}); err != nil {
							t.Fatal(err)
						}
					}
					for _, mode := range []string{"focused", "exact", "full"} {
						t.Run(mode, func(t *testing.T) {
							ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
							defer cancel()
							cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestSearchStoreReadersRejectFIFO$")
							cmd.Env = append(os.Environ(), helperEnv+"="+mode, "ENTIRE_GRAPH_TEST_FIFO_STORE_ROOT="+root)
							output, err := cmd.CombinedOutput()
							if errors.Is(ctx.Err(), context.DeadlineExceeded) {
								t.Fatalf("%s reader blocked on a FIFO instead of falling back", mode)
							}
							if err != nil {
								t.Fatalf("reader failed: %v\n%s", err, strings.TrimSpace(string(output)))
							}
						})
					}
				})
			}
		})
	}
}

// A process-group-local probe misses a writer in a different job. Run
// both cleaners in an independent group while the parent retains the file.
func TestSearchStoreRetentionSeparateJob(t *testing.T) {
	const helper = "GRAPH_RETENTION_CLEANER"
	if cache := os.Getenv(helper); cache != "" {
		retentionIndex(t, os.Getenv("GRAPH_RETENTION_ROOT"), cache, true)
		for _, dry := range []bool{true, false} {
			report, err := PruneCache(t.Context(), cache, CachePruneOptions{DryRun: dry, OlderThan: 30 * 24 * time.Hour})
			if err != nil || report.ReclaimableFiles != 0 || report.RemovedFiles != 0 {
				t.Fatalf("prune: %+v, %v", report, err)
			}
		}
		return
	}
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(searchStoreKeepEnv, "3")
	repo, cache := retentionRepo(t), t.TempDir()
	retentionCommit(t, repo, 0)
	retentionIndex(t, repo, cache, false)
	version := filepath.Join(cache, "search", searchSnapshotCacheVersion())
	name := plantCacheFile(t, version, testStagingName, 48*time.Hour)
	file, err := os.OpenFile(name, os.O_WRONLY|os.O_APPEND, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	cmd := exec.CommandContext(t.Context(), os.Args[0], "-test.run=^TestSearchStoreRetentionSeparateJob$")
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Env = append(os.Environ(), helper+"="+cache, "GRAPH_RETENTION_ROOT="+repo)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("cleaner: %s %v", out, err)
	}
	if _, err := file.WriteString("done"); err != nil {
		t.Fatal(err)
	}
	if err := file.Close(); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(name, name+".done"); err != nil {
		t.Fatal(err)
	}
}
