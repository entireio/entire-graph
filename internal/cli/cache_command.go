package cli

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"path/filepath"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// defaultCachePruneAge is how long an artifact may go unwritten before
// `cache prune` removes it when --older-than is not given.
const defaultCachePruneAge = 30 * 24 * time.Hour

// runCache dispatches the `cache` subcommands. `prune` is the only one.
func runCache(ctx context.Context, opts Options, args []string) error {
	if len(args) == 0 || args[0] != "prune" {
		return errors.New("cache needs a subcommand: entire graph cache prune [--repo PATH] [--cache-dir DIR] [--older-than 30d] [--dry-run] [--format text|json]")
	}
	return runCachePrune(ctx, opts, args[1:])
}

func runCachePrune(ctx context.Context, opts Options, args []string) error {
	set := flag.NewFlagSet("cache prune", flag.ContinueOnError)
	set.SetOutput(io.Discard)
	var repo, cacheFlag, olderThan, format string
	var dryRun bool
	set.StringVar(&repo, "repo", "", "repository path")
	set.StringVar(&cacheFlag, "cache-dir", "", "cache directory")
	set.StringVar(&olderThan, "older-than", "", "age past which an unwritten artifact is removed")
	set.BoolVar(&dryRun, "dry-run", false, "report without removing")
	set.StringVar(&format, "format", "text", "text or json")
	if err := set.Parse(args); err != nil {
		return err
	}
	if set.NArg() != 0 {
		return unexpectedArgumentsError("cache prune", opts.Version, set.Args())
	}
	if format != "text" && format != "json" {
		return fmt.Errorf("cache prune --format must be text or json, got %q", format)
	}
	age := defaultCachePruneAge
	if olderThan != "" {
		parsed, err := parseSince(olderThan)
		if err != nil || parsed <= 0 {
			return fmt.Errorf("cache prune --older-than must be <n>h|<n>d|<n>w, got %q", olderThan)
		}
		age = parsed
	}
	cacheDir, err := cacheDirForMaintenance(ctx, opts, repo, cacheFlag)
	if err != nil {
		return err
	}
	if cacheDir == "" {
		return errors.New("cache prune: no cache directory (pass --cache-dir)")
	}
	result, err := sem.PruneCache(ctx, cacheDir, sem.CachePruneOptions{OlderThan: age, DryRun: dryRun})
	if err != nil {
		return fmt.Errorf("cache prune: %w", err)
	}
	if format == "json" {
		return json.NewEncoder(termsafe.NewJSONWriter(opts.Stdout)).Encode(result)
	}
	fmt.Fprintf(opts.Stdout, "cache_dir=%s\n", termsafe.Line(result.Dir))
	fmt.Fprintf(opts.Stdout, "dry_run=%t\n", result.DryRun)
	fmt.Fprintf(opts.Stdout, "removed_files=%d\n", result.RemovedFiles)
	fmt.Fprintf(opts.Stdout, "removed_bytes=%d\n", result.RemovedBytes)
	fmt.Fprintf(opts.Stdout, "reclaimable_files=%d\n", result.ReclaimableFiles)
	fmt.Fprintf(opts.Stdout, "removed_staging_files=%d\n", result.RemovedStagingFiles)
	fmt.Fprintf(opts.Stdout, "skipped_locked_dirs=%d\n", result.SkippedLockedDirs)
	fmt.Fprintf(opts.Stdout, "bytes_before=%d\n", result.BytesBefore)
	fmt.Fprintf(opts.Stdout, "bytes_after=%d\n", result.BytesAfter)
	return nil
}

// cacheDirForMaintenance resolves the cache root `doctor` and `cache prune`
// read, by the same precedence and placement as the repository commands but
// with no side effect: a relative path is placed at the checkout top level of
// the repository (explicit, else the one the command runs in), and against
// the working directory outside any checkout. Any failure of a chosen
// repository path is returned as the error, alongside the unplaced root; a
// failure to discover a repository when none was chosen is not an error here.
func cacheDirForMaintenance(ctx context.Context, opts Options, explicitRepo, flagValue string) (string, error) {
	repo, repoErr := resolveRepo(ctx, opts.Env, explicitRepo)
	var err error
	if chosenRepo(opts.Env, explicitRepo) != "" {
		err = repoErr
	}
	dir := resolveCacheDir(flagValue, opts.Env.PluginDataDir)
	if dir == "" {
		return "", err
	}
	if repoErr == nil {
		dir, _, _ = placeRepoCacheDir(repo, dir)
	}
	if abs, absErr := filepath.Abs(dir); absErr == nil {
		dir = abs
	}
	return dir, err
}
