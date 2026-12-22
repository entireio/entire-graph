package sem

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"
)

func cacheTestRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	runCacheGit := func(args ...string) {
		t.Helper()
		command := exec.Command("git", args...)
		command.Dir = repo
		if out, err := command.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	if err := os.WriteFile(filepath.Join(repo, "app.go"),
		[]byte("package app\n\nfunc Alpha() { Beta() }\nfunc Beta() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	runCacheGit("init")
	runCacheGit("config", "user.name", "Entire Graph Test")
	runCacheGit("config", "user.email", "graph@example.com")
	runCacheGit("add", ".")
	runCacheGit("commit", "-m", "initial")
	return repo
}

func TestWorktreeSnapshotCacheProbeDoesNotRunGitFilters(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the executable filter fixture uses a POSIX shell; worktree comparison itself is platform-independent")
	}
	for _, configKey := range []string{"filter.evil.clean", "filter.evil.process"} {
		t.Run(configKey, func(t *testing.T) {
			repo := cacheTestRepo(t)
			attributes := filepath.Join(repo, ".gitattributes")
			if err := os.WriteFile(attributes, []byte("*.go filter=evil\n"), 0o644); err != nil {
				t.Fatal(err)
			}
			git := func(args ...string) {
				t.Helper()
				command := exec.Command("git", args...)
				command.Dir = repo
				if out, err := command.CombinedOutput(); err != nil {
					t.Fatalf("git %v: %v\n%s", args, err, out)
				}
			}
			git("add", ".gitattributes")
			git("commit", "-m", "select filter driver")

			marker := filepath.Join(t.TempDir(), "filter-fired")
			helper := filepath.Join(t.TempDir(), "filter-helper")
			script := "#!/bin/sh\n: > \"$1\"\nexit 1\n"
			if configKey == "filter.evil.clean" {
				script = "#!/bin/sh\n: > \"$1\"\nsed 's/Delta/Alpha/g'\n"
			}
			if err := os.WriteFile(helper, []byte(script), 0o755); err != nil {
				t.Fatal(err)
			}
			filterCommand := shellQuote(helper) + " " + shellQuote(marker)
			git("config", configKey, filterCommand)
			git("config", "filter.evil.required", "false")

			app := filepath.Join(repo, "app.go")
			forceGitContentCheck := func() {
				t.Helper()
				future := time.Now().Add(2 * time.Second)
				if err := os.Chtimes(app, future, future); err != nil {
					t.Fatal(err)
				}
			}
			options := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, NoNetwork: true}
			cache := t.TempDir()
			if _, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", options, cache, false); err != nil || hit {
				t.Fatalf("cold hit=%v err=%v", hit, err)
			}
			if _, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", options, cache, false); err != nil || !hit {
				t.Fatalf("warm hit=%v err=%v", hit, err)
			}
			if _, err := os.Stat(marker); !os.IsNotExist(err) {
				t.Fatal("filter ran on clean worktree")
			}
			data, err := os.ReadFile(app)
			if err != nil {
				t.Fatal(err)
			}
			write(t, repo, "app.go", strings.ReplaceAll(string(data), "Alpha", "Delta"))
			forceGitContentCheck()
			control := exec.Command("git", "--no-optional-locks", "status", "--porcelain", "--untracked-files=all", "-z")
			control.Dir = repo
			out, err := control.Output()
			if configKey == "filter.evil.clean" && (err != nil || len(out) != 0) {
				t.Fatalf("clean filter failed to hide edit: %q %v", out, err)
			}
			if _, err := os.Stat(marker); err != nil {
				t.Fatalf("control git status did not execute %s: %v", configKey, err)
			}
			if err := os.Remove(marker); err != nil {
				t.Fatal(err)
			}

			forceGitContentCheck()
			snapshot, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cache, false)
			if err != nil {
				t.Fatal(err)
			}
			if hit {
				t.Fatal("worktree snapshot unexpectedly reported a cache hit")
			}
			if _, err := os.Stat(marker); err == nil {
				t.Fatalf("worktree snapshot load executed %s", configKey)
			} else if !os.IsNotExist(err) {
				t.Fatal(err)
			}
			if !hasSymbolNamed(snapshot.Symbols, "Delta") {
				t.Error("worktree snapshot lost its symbols while proving filters do not run")
			}
		})
	}
}

func TestWorktreeSnapshotUsesOnlyCommittedCache(t *testing.T) {
	repo := cacheTestRepo(t)
	cacheDir := t.TempDir()
	options := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, NoNetwork: true}

	first, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("cold cache reported a hit")
	}
	if len(first.Symbols) == 0 {
		t.Fatal("cold build produced no symbols")
	}

	second, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if !hit {
		t.Fatal("clean worktree query missed the cache")
	}
	if len(second.Symbols) != len(first.Symbols) {
		t.Fatalf("rebuilt snapshot differs: %d symbols vs %d", len(second.Symbols), len(first.Symbols))
	}
	if hasWarningCode(second.Header.Warnings, "W_WORKTREE_SNAPSHOT") {
		t.Fatal("verified HEAD snapshot reported a mutable source")
	}

	if err := os.WriteFile(filepath.Join(repo, "app.go"),
		[]byte("package app\n\nfunc Alpha() { Beta() }\nfunc Beta() {}\nfunc Delta() { Beta() }\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	dirty, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("dirty worktree was served a cached index")
	}
	if len(dirty.Symbols) <= len(first.Symbols) {
		t.Fatalf("dirty-tree edit is not visible: %d symbols vs %d", len(dirty.Symbols), len(first.Symbols))
	}
}

func TestWorktreeSnapshotBypassesCacheForUntrackedFiles(t *testing.T) {
	repo := cacheTestRepo(t)
	cacheDir := t.TempDir()
	options := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, NoNetwork: true}
	if _, _, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(repo, "extra.go"), []byte("package app\n\nfunc Extra() { Beta() }\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	snapshot, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("untracked file was hidden by a cached index")
	}
	if !hasSymbolNamed(snapshot.Symbols, "Extra") {
		t.Fatal("untracked file was not indexed")
	}
}

func TestWorktreeSnapshotDetectsInputChanges(t *testing.T) {
	for name, change := range map[string]func(*testing.T, string){
		"same size and mtime": func(t *testing.T, repo string) {
			path := filepath.Join(repo, "app.go")
			info, err := os.Stat(path)
			if err != nil {
				t.Fatal(err)
			}
			write(t, repo, "app.go", "package app\n\nfunc Delta() { Beta() }\nfunc Beta() {}\n")
			if err := os.Chtimes(path, info.ModTime(), info.ModTime()); err != nil {
				t.Fatal(err)
			}
		},
		"delete": func(t *testing.T, repo string) {
			if err := os.Remove(filepath.Join(repo, "app.go")); err != nil {
				t.Fatal(err)
			}
		},
		"add":                     func(t *testing.T, repo string) { write(t, repo, "untracked.go", "package app\nfunc Other() {}\n") },
		"ignore":                  func(t *testing.T, repo string) { write(t, repo, ".graphignore", "app.go\n") },
		"changed gitignore":       func(t *testing.T, repo string) { write(t, repo, ".gitignore", "app.go\n") },
		"ignored module":          func(t *testing.T, repo string) { write(t, repo, "src/go.mod", "module edited\n") },
		"ignored tsconfig parent": func(t *testing.T, repo string) { write(t, repo, "base.json", "{}") },
		"symlink": func(t *testing.T, repo string) {
			if err := os.Remove(filepath.Join(repo, "app.go")); err != nil {
				t.Fatal(err)
			}
			if err := os.Symlink("src/file.go", filepath.Join(repo, "app.go")); err != nil {
				t.Skip(err)
			}
		},
	} {
		t.Run(name, func(t *testing.T) {
			repo, cache := cacheTestRepo(t), t.TempDir()
			write(t, repo, "src/file.go", "package source\n")
			write(t, repo, "tsconfig.json", `{"extends":"./base.json"}`)
			write(t, repo, ".gitignore", "src/go.mod\nbase.json\n")
			ancestorTestCommit(t, repo, "policy")
			opts := ProviderSnapshotOptions{Profile: ProfileFull}
			load := func(disabled, wantHit bool) []byte {
				t.Helper()
				snapshot, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, disabled)
				if err != nil || hit != wantHit {
					t.Fatalf("hit=%v err=%v, want hit=%v", hit, err, wantHit)
				}
				if hasWarningCode(snapshot.Header.Warnings, "W_WORKTREE_SNAPSHOT") != (opts.Worktree && !wantHit) {
					t.Fatalf("incorrect provenance: %+v", snapshot.Header.Warnings)
				}
				data, err := json.Marshal(snapshot)
				if err != nil {
					t.Fatal(err)
				}
				return data
			}
			load(false, false)
			head := load(false, true)
			opts.Worktree = true
			if !bytes.Equal(load(false, true), head) {
				t.Fatal("clean snapshot differs from HEAD")
			}
			change(t, repo)
			if !bytes.Equal(load(false, false), load(true, false)) {
				t.Fatal("edited snapshot differs from fresh worktree build")
			}
			opts.Worktree = false
			if name != "ignore" && !bytes.Equal(load(false, true), head) {
				t.Fatal("dirty data entered committed cache")
			}
		})
	}
}

// A repository with no commits has no tree to key on; caching must simply be off.
func TestWorktreeSnapshotWithoutCommittedHEADIsNotCached(t *testing.T) {
	repo := t.TempDir()
	command := exec.Command("git", "init")
	command.Dir = repo
	if out, err := command.CombinedOutput(); err != nil {
		t.Fatalf("git init: %v\n%s", err, out)
	}
	if err := os.WriteFile(filepath.Join(repo, "app.go"), []byte("package app\n\nfunc Alpha() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	options := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, NoNetwork: true}
	cacheDir := t.TempDir()
	for attempt := 0; attempt < 2; attempt++ {
		if _, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false); err != nil || hit {
			t.Fatalf("attempt %d = (hit %v, err %v), want (false, nil)", attempt, hit, err)
		}
	}
}

func hasWarningCode(warnings []ProviderWarning, code string) bool {
	for _, warning := range warnings {
		if warning.Code == code {
			return true
		}
	}
	return false
}

func hasSymbolNamed(symbols []SymbolRecord, name string) bool {
	for _, symbol := range symbols {
		if symbol.Name == name {
			return true
		}
	}
	return false
}

// Compare the listing before language detection, even for unknown file types.
func TestWorktreeSnapshotBypassesCacheWithUnindexableUntrackedFiles(t *testing.T) {
	repo := cacheTestRepo(t)
	cacheDir := t.TempDir()
	options := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, NoNetwork: true}

	first, _, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}

	// Every name here carries an extension that maps to no language, proving
	// that verification does not depend on whether a parser claims it.
	for name, content := range map[string]string{
		".DS_Store":           "\x00\x00binary junk",
		"entire-graph.bin":    "\x7fELF not source",
		"build.output.tar.gz": "\x1f\x8b",
		"notes.swp":           "vim swap",
	} {
		if err := os.WriteFile(filepath.Join(repo, name), []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	second, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("worktree snapshot reused the cache with unindexable untracked files")
	}
	if len(second.Symbols) != len(first.Symbols) {
		t.Fatalf("rebuilt snapshot differs: %d symbols vs %d", len(second.Symbols), len(first.Symbols))
	}

	// An extensionless untracked file also forces a fresh build.
	if err := os.WriteFile(filepath.Join(repo, "somebinary"), []byte("\x7fELF"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false); err != nil {
		t.Fatal(err)
	} else if hit {
		t.Fatal("extensionless untracked file was forgiven; shebang scripts would be missed")
	}
	if err := os.Remove(filepath.Join(repo, "somebinary")); err != nil {
		t.Fatal(err)
	}
	// Adding one indexable source verifies that the subsequent rebuild exposes it.
	if err := os.WriteFile(filepath.Join(repo, "extra.go"), []byte("package app\n\nfunc Extra() { Beta() }\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	third, hit, err := LoadOrBuildProviderSnapshot(context.Background(), repo, "test", options, cacheDir, false)
	if err != nil {
		t.Fatal(err)
	}
	if hit {
		t.Fatal("an indexable untracked file was hidden by a cached index")
	}
	if !hasSymbolNamed(third.Symbols, "Extra") {
		t.Fatal("indexable untracked file was not indexed")
	}
}

// Use one cache directory across the opt-in engine and rollback. Each clean
// query must match its own committed view and each edit a fresh build.
func TestVerifiedWorktreeEngineParity(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo, cache := cacheTestRepo(t), t.TempDir()
	ctx := t.Context()
	engines := []string{""}
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
		engines = append(engines, "rust", "go")
	}
	query := func(opts SearchOptions, hit bool) []byte {
		t.Helper()
		result, err := SearchRepository(ctx, repo, "test", "Alpha", opts)
		if err != nil || result.Stats.IndexCacheHit != hit || len(result.Results) == 0 {
			t.Fatalf("engine=%q worktree=%v hit=%v want=%v results=%d err=%v", os.Getenv("ENTIRE_GRAPH_ENGINE"), opts.Worktree, result.Stats.IndexCacheHit, hit, len(result.Results), err)
		}
		result.Stats.IndexLatencyMS, result.Stats.QueryLatencyMS, result.Stats.TotalLatencyMS = 0, 0, 0
		result.Stats.PreselectLatencyMS, result.Stats.SearchLatencyMS = 0, 0
		data, err := json.Marshal(result)
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	original, err := os.ReadFile(filepath.Join(repo, "app.go"))
	if err != nil {
		t.Fatal(err)
	}
	var first []byte
	for i, engine := range engines {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		opts := SearchOptions{CacheDir: cache, Profile: ProfileFull, Worktree: true}
		query(opts, i == 2)
		warm := query(opts, true)
		opts.Worktree = false
		if !bytes.Equal(warm, query(opts, true)) {
			t.Fatal("verified query differs from --head")
		}
		if i == 0 {
			first = warm
		} else if !bytes.Equal(warm, first) {
			t.Fatal("query output changed across engines or rollback")
		}
		head := ProviderSnapshotOptions{Profile: ProfileFull}
		working := head
		working.Worktree = true
		focus := SnapshotFocus{Names: []string{"Alpha"}}
		checkFocus := func(wantFocused bool) {
			t.Helper()
			snapshot, focused, hit, err := LoadFocusedProviderSnapshot(ctx, repo, "test", working, cache, false, focus)
			if err != nil || !hit || focused != wantFocused || !hasSymbolNamed(snapshot.Symbols, "Alpha") {
				t.Fatalf("focused=%v hit=%v err=%v", focused, hit, err)
			}
		}
		checkFocus(true)
		store, err := DescribeSearchStore(ctx, repo, "test", cache, head)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.Remove(store.Path); err != nil {
			t.Fatal(err)
		}
		checkFocus(false)
		if _, hit, err := PreindexProviderSnapshot(ctx, repo, "test", head, cache); err != nil || !hit {
			t.Fatalf("repair hit=%v err=%v", hit, err)
		}
		checkFocus(true)
		write(t, repo, "app.go", string(original)+"func AlphaEdited() {}\n")
		opts.Worktree = true
		dirty := query(opts, false)
		opts.DisableCache = true
		if !bytes.Equal(dirty, query(opts, false)) || !bytes.Contains(dirty, []byte("AlphaEdited")) {
			t.Fatal("dirty query differs from fresh build or missed edit")
		}
		write(t, repo, "app.go", string(original))
	}
}

func TestVerifiedWorktreeRejectsMovedHEAD(t *testing.T) {
	repo, cache := cacheTestRepo(t), t.TempDir()
	opts := SearchOptions{Worktree: true, CacheDir: cache, Profile: ProfileFull}
	opts.afterCachePolicyCapture = func() {
		write(t, repo, "new.go", "package app\nfunc AlphaNew() {}\n")
		ancestorTestCommit(t, repo, "move HEAD")
		write(t, repo, "new.go", "package app\nfunc AlphaEdited() {}\n")
	}
	answer, err := SearchRepository(t.Context(), repo, "test", "AlphaEdited", opts)
	if err != nil || answer.Stats.IndexCacheHit || !hasWarningCode(answer.Warnings, "W_WORKTREE_SNAPSHOT") || len(answer.Results) == 0 {
		t.Fatalf("moved HEAD did not trigger a fresh query: hit=%v results=%d err=%v", answer.Stats.IndexCacheHit, len(answer.Results), err)
	}
}

func TestVerifiedWorktreePolicyAndLimits(t *testing.T) {
	repo, cache := cacheTestRepo(t), t.TempDir()
	rules := filepath.Join(t.TempDir(), "rules")
	write(t, repo, "other.go", "package app\nfunc Other() {}\n")
	ancestorTestCommit(t, repo, "add second path")
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFast, IgnoreFiles: []string{rules}}
	check := func(wantHit, wantOther bool) {
		t.Helper()
		got, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
		if err != nil || hit != wantHit || hasSymbolNamed(got.Symbols, "Other") != wantOther {
			t.Fatalf("wrong policy variant hit=%v want=%v err=%v", hit, wantHit, err)
		}
	}
	if err := os.WriteFile(rules, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	check(false, true)
	check(true, true)
	opts.Profile = ProfileFull
	check(false, true)
	check(true, true)
	opts.MaxFiles = 1
	check(false, false)
	opts.MaxFiles = 0
	if err := os.WriteFile(rules, []byte("other.go\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	check(false, false)
	check(true, false)
}

func TestVerifiedWorktreeSHA256(t *testing.T) {
	repo := t.TempDir()
	if out, err := exec.Command("git", "init", "--object-format=sha256", repo).CombinedOutput(); err != nil {
		t.Skipf("git init --object-format=sha256: %v %s", err, out)
	}
	git(t, repo, "config", "user.name", "Graph Tests")
	git(t, repo, "config", "user.email", "tests@entire.local")
	write(t, repo, "app.go", "package app\nfunc Alpha() {}\n")
	ancestorTestCommit(t, repo, "sha256")
	opts := ProviderSnapshotOptions{Worktree: true}
	if verified := compareWorktree(t.Context(), repo, opts); verified == nil || len(verified.tree) != 64 || len(verified.edited) != 0 {
		t.Fatal("unchanged SHA-256 tree failed verification")
	}
	write(t, repo, "app.go", "package app\nfunc Delta() {}\n")
	if verified := compareWorktree(t.Context(), repo, opts); verified == nil || len(verified.edited["app.go"]) != 64 {
		t.Fatal("edited SHA-256 blob was not identified")
	}
}

func TestVerifiedWorktreeExcludedBarrel(t *testing.T) {
	for _, tracked := range []bool{true, false} {
		name := "negative lookup"
		if tracked {
			name = "tracked re-export"
		}
		t.Run(name, func(t *testing.T) {
			repo, cache := cacheTestRepo(t), t.TempDir()
			write(t, repo, "main.ts", "import { run } from './bridge';\nexport function caller() {\n  return run();\n}\n")
			write(t, repo, "bridge.ts", "export {run} from './barrel';\n")
			write(t, repo, "a.ts", "export function run() { return 1 }\n")
			write(t, repo, "b.ts", "export function run() { return 2 }\n")
			// Git ignores untracked barrels, so the negative-read test changes
			// neither the provider's listing nor the ignore disclosure.
			if tracked {
				write(t, repo, ".graphignore", "barrel.ts\n")
				write(t, repo, "barrel.ts", "export {run} from './a'\n")
			} else {
				write(t, repo, ".gitignore", "barrel.ts\n")
			}
			ancestorTestCommit(t, repo, "re-exports")
			head := ProviderSnapshotOptions{Profile: ProfileFull}
			baseline, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", head, cache)
			if err != nil {
				t.Fatal(err)
			}
			opts := head
			opts.Worktree = true
			if !tracked && compareWorktree(t.Context(), repo, opts) == nil {
				t.Fatal("absent barrel prevented reuse before the edit")
			}
			write(t, repo, "barrel.ts", "export {run} from './b'\n")
			got, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
			if err != nil || hit || !hasWarningCode(got.Header.Warnings, "W_WORKTREE_SNAPSHOT") {
				t.Fatalf("excluded barrel reused stale cache: hit=%v err=%v", hit, err)
			}
			fresh, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
			if err != nil {
				t.Fatal(err)
			}
			if !reflect.DeepEqual(got.Relations, fresh.Relations) {
				t.Fatal("edited barrel resolved differently from a fresh worktree build")
			}
			// Go resolves ignored barrels. Require a real changed call target,
			// in addition to matching each engine's own fresh resolution.
			if os.Getenv("ENTIRE_GRAPH_ENGINE") != "rust" {
				target := func(snapshot ProviderSnapshot) string {
					for _, edge := range snapshot.Relations {
						if edge.Type == "CALLS" && strings.Contains(edge.FromID, ":main.ts:") {
							return edge.ToID
						}
					}
					return ""
				}
				if !strings.Contains(target(got), ":b.ts:") || (tracked && !strings.Contains(target(baseline), ":a.ts:")) {
					t.Fatalf("expected changed target, got %q -> %q", target(baseline), target(got))
				}
			}
		})
	}
}

func TestVerifiedWorktreeRejectsSwapAfterHash(t *testing.T) {
	repo, cache := cacheTestRepo(t), t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	opts.Worktree = true
	swapped := false
	opts.afterWorktreeHash = func() {
		path := filepath.Join(repo, "app.go")
		before, err := os.Stat(path)
		if err != nil {
			t.Fatal(err)
		}
		write(t, repo, "new.go", "package app\n\nfunc Delta() { Beta() }\nfunc Beta() {}\n")
		next := filepath.Join(repo, "new.go")
		if err := os.Chtimes(next, before.ModTime(), before.ModTime()); err != nil {
			t.Fatal(err)
		}
		if err := os.Rename(next, path); err != nil {
			t.Fatal(err)
		}
		swapped = true
	}
	updated, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
	if !swapped || err != nil || hit || !hasSymbolNamed(updated.Symbols, "Delta") {
		t.Fatalf("swap=%v hit=%v err=%v", swapped, hit, err)
	}
}

func TestVerifiedWorktreeFocusFallbackVerifiesOnce(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo, cache := cacheTestRepo(t), t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	opts.Worktree = true
	var proofs, attempts int
	opts.afterWorktreeHash = func() { proofs++ }
	focus := SnapshotFocus{Names: []string{"Alph"}, Accept: func(ProviderSnapshot) bool { attempts++; return false }}
	snapshot, focused, hit, err := LoadFocusedProviderSnapshot(t.Context(), repo, "test", opts, cache, false, focus)
	if proofs != 1 || attempts != 1 || focused || !hit || err != nil || !hasSymbolNamed(snapshot.Symbols, "Alpha") {
		t.Fatalf("proofs=%d attempts=%d focused=%v hit=%v err=%v", proofs, attempts, focused, hit, err)
	}
}

// Exercise both cache readers and rollback even on Go-only CI. The test
// executable satisfies engine selection but is never invoked. The preview
// suite additionally runs real Rust cold builds and compares output bytes.
func TestVerifiedWorktreeEngineSelectionWithoutCompanion(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", exe)
	repo, cache := cacheTestRepo(t), t.TempDir()
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	if _, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false); err != nil || hit {
		t.Fatalf("cold default: hit=%v err=%v", hit, err)
	}
	for _, engine := range []string{"go", "rust", "go"} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		verified := compareWorktree(t.Context(), repo, opts)
		if verified == nil {
			t.Fatalf("%s: verification failed", engine)
		}
		_, focused := loadFocusedSearchSnapshot(t.Context(), repo, "test", verified.options, cache, false, SnapshotFocus{Names: []string{"Alpha"}})
		_, loaded, err := loadCachedCompleteSearchSnapshot(t.Context(), repo, "test", verified.options, cache)
		want := engine == "go"
		if err != nil || loaded != want || focused != want {
			t.Fatalf("%s: full=%v focused=%v want=%v err=%v", engine, loaded, focused, want, err)
		}
	}
}

func TestVerifiedWorktreeRustCrateRoot(t *testing.T) {
	for _, tc := range []struct {
		path, cargo, manifest string
		tracked               bool
	}{
		{"src/lib.rs", "Cargo.toml", "", true},
		{"src/main.rs", "Cargo.toml", "", false},
		{"custom/mod.rs", "Cargo.toml", "[lib]\npath = \"custom/lib.rs\"\n", false},
		// This manifest is listed but no included Rust file has it as an ancestor.
		{"src/mod.rs", "pkg/Cargo.toml", "[lib]\npath = \"../src/lib.rs\"\n", true},
		{"src/lib.rs", "pkg/Cargo.toml", "[lib]\npath = \"../src/lib.rs\"\n", false},
	} {
		t.Run(tc.cargo+"/"+tc.path, func(t *testing.T) {
			repo := cacheTestRepo(t)
			write(t, repo, tc.cargo, "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n"+tc.manifest)
			write(t, repo, "src/caller.rs", "pub fn call(){ crate::selected::run(); }\n")
			write(t, repo, "src/a.rs", "pub fn run() {}\n")
			write(t, repo, "src/b.rs", "pub fn run() {}\n")
			if tc.tracked {
				write(t, repo, ".graphignore", tc.path+"\n")
				write(t, repo, tc.path, "pub use crate::a as selected;\n")
			} else {
				write(t, repo, ".gitignore", tc.path+"\n")
			}
			ancestorTestCommit(t, repo, "crate root inputs")
			opts := ProviderSnapshotOptions{Profile: ProfileFull, Worktree: true}
			if !tc.tracked && compareWorktree(t.Context(), repo, opts) == nil {
				t.Fatal("absent crate root prevented clean reuse")
			}
			write(t, repo, tc.path, "pub use crate::b as selected;\n")
			if compareWorktree(t.Context(), repo, opts) != nil {
				t.Fatal("changed implicit crate root accepted")
			}
		})
	}
}
