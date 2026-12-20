package sem

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// Issue #425: a single [include] path that names a bare file beside
// .git/config is fully knowable from inside the repository, so the metadata
// preflight should read it instead of refusing the repository outright.

const localIncludeRemote = "[remote \"x\"]\n\turl = /tmp/nowhere\n"

func writeGitFile(t *testing.T, gitDir, name, content string) {
	t.Helper()
	if err := os.WriteFile(filepath.Join(gitDir, name), []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestGitMetadataGuardAllowsBareFilenameIncludeInGitDir(t *testing.T) {
	cases := []struct {
		name   string
		config string
	}{
		{name: "include after core", config: "[core]\n\tbare = false\n[include]\n\tpath = extra\n"},
		{name: "include only", config: "[include]\n\tpath = extra\n"},
		{name: "case and CRLF", config: "[InClUdE]\r\n\tPaTh = extra\r\n"},
		{name: "quoted value with trailing comment", config: "[include]\n\tpath = \"extra\" ; ovnfs remotes\n"},
		{name: "include before later sections", config: "[include]\n\tpath = extra\n[core]\n\tbare = false\n"},
	}
	for _, tt := range cases {
		t.Run(tt.name, func(t *testing.T) {
			repo, gitDir := gitConfigPreflightFixture(t)
			writeGitFile(t, gitDir, "extra", localIncludeRemote)
			writeGitFile(t, gitDir, "config", tt.config)
			if !gitMetadataSafeForSubprocess(repo) {
				t.Fatalf("bare-filename include beside .git/config was refused:\n%s", tt.config)
			}
		})
	}
}

func TestGitMetadataGuardStillRefusesOtherLocalIncludes(t *testing.T) {
	cases := []struct {
		name   string
		config string
		files  map[string]string
	}{
		{
			name:   "home-relative path",
			config: "[include]\n\tpath = ~/extra\n",
		},
		{
			name:   "prefix-relative path",
			config: "[include]\n\tpath = %(prefix)/extra\n",
			files:  map[string]string{"extra": localIncludeRemote},
		},
		{
			name:   "parent directory",
			config: "[include]\n\tpath = ../extra\n",
		},
		{
			name:   "subdirectory",
			config: "[include]\n\tpath = info/extra\n",
			files:  map[string]string{"info/extra": localIncludeRemote},
		},
		{
			name:   "absolute path",
			config: "[include]\n\tpath = /etc/gitconfig\n",
		},
		{
			name:   "empty include section",
			config: "[include]\n# no path\n[core]\n\tbare = false\n",
		},
		{
			name:   "second empty include section",
			config: "[include]\n\tpath = extra\n[include]\n",
			files:  map[string]string{"extra": localIncludeRemote},
		},
		{
			name:   "two includes",
			config: "[include]\n\tpath = extra\n[include]\n\tpath = more\n",
			files:  map[string]string{"extra": localIncludeRemote, "more": localIncludeRemote},
		},
		{
			name:   "two paths in one section",
			config: "[include]\n\tpath = extra\n\tpath = more\n",
			files:  map[string]string{"extra": localIncludeRemote, "more": localIncludeRemote},
		},
		{
			name:   "include inside the included file",
			config: "[include]\n\tpath = extra\n",
			files:  map[string]string{"extra": "[include]\n\tpath = more\n", "more": localIncludeRemote},
		},
		{
			name:   "includeIf",
			config: "[includeIf \"gitdir:**\"]\n\tpath = extra\n",
			files:  map[string]string{"extra": localIncludeRemote},
		},
		{
			// Git silently skips a missing include. Refuse instead: the preflight
			// cannot prove nothing appears there before Git reads it.
			name:   "included file is missing",
			config: "[include]\n\tpath = extra\n",
		},
		{
			name:   "config includes itself",
			config: "[include]\n\tpath = config\n",
		},
		{
			name:   "dotted include subsection",
			config: "[include.sub]\n\tpath = extra\n",
			files:  map[string]string{"extra": localIncludeRemote},
		},
		{
			name:   "include section with another key",
			config: "[include]\n\tother = extra\n",
		},
		{
			name:   "path without a value",
			config: "[include]\n\tpath\n",
		},
		{
			name:   "empty path",
			config: "[include]\n\tpath =\n",
		},
		{
			name:   "backslash path",
			config: "[include]\n\tpath = info\\\\extra\n",
		},
		{
			name:   "included file is unparseable",
			config: "[include]\n\tpath = extra\n",
			files:  map[string]string{"extra": "this is not git config\n"},
		},
	}
	for _, tt := range cases {
		t.Run(tt.name, func(t *testing.T) {
			repo, gitDir := gitConfigPreflightFixture(t)
			for name, content := range tt.files {
				if err := os.MkdirAll(filepath.Dir(filepath.Join(gitDir, name)), 0o755); err != nil {
					t.Fatal(err)
				}
				writeGitFile(t, gitDir, name, content)
			}
			writeGitFile(t, gitDir, "config", tt.config)
			if gitMetadataSafeForSubprocess(repo) {
				t.Fatalf("include passed metadata preflight:\n%s", tt.config)
			}
		})
	}
}

func TestGitMetadataGuardChecksPromisorInLocalInclude(t *testing.T) {
	// Same stand-in as TestGitMetadataGuardRejectsPromisorConfiguration: pin
	// detection, not the GIT_NO_LAZY_FETCH version gate.
	useGitLazyFetchGuard(t, gitBeforeLazyFetchGuard)
	repo, gitDir := gitConfigPreflightFixture(t)
	writeGitFile(t, gitDir, "extra", "[remote \"origin\"]\n\tpromisor = true\n")
	writeGitFile(t, gitDir, "config", "[include]\n\tpath = extra\n")
	if gitMetadataSafeForSubprocess(repo) {
		t.Fatal("promisor remote declared in an included file passed metadata preflight")
	}
}

func TestGitLocalConfigPreflightAppliesIncludeInGitOrder(t *testing.T) {
	read := func(name string) ([]byte, bool) {
		if name != "extra" {
			return nil, false
		}
		return []byte("[core]\n\tworktree = from-include\n"), true
	}
	cases := []struct {
		name   string
		config string
		want   string
	}{
		{name: "include wins over earlier key", config: "[core]\n\tworktree = before\n[include]\n\tpath = extra\n", want: "from-include"},
		{name: "later key wins over include", config: "[include]\n\tpath = extra\n[core]\n\tworktree = after\n", want: "after"},
	}
	for _, tt := range cases {
		t.Run(tt.name, func(t *testing.T) {
			got, ok := parseGitLocalConfigPreflightWithInclude([]byte(tt.config), read)
			if !ok || got.hasInclude {
				t.Fatalf("config was not admitted: ok=%v hasInclude=%v", ok, got.hasInclude)
			}
			if got.coreWorktree != tt.want {
				t.Fatalf("core.worktree = %q, want %q", got.coreWorktree, tt.want)
			}
		})
	}
}

func TestGitLocalConfigPreflightWithoutReaderStillRefusesInclude(t *testing.T) {
	got, ok := parseGitLocalConfigPreflight([]byte("[include]\n\tpath = extra\n"))
	if !ok || !got.hasInclude {
		t.Fatalf("include without a reader was not flagged: ok=%v hasInclude=%v", ok, got.hasInclude)
	}
}

func TestGitMetadataRefusalNamesOnlyUnfollowableIncludes(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	writeGitFile(t, gitDir, "extra", localIncludeRemote)
	writeGitFile(t, gitDir, "config", "[include]\n\tpath = extra\n")
	if reason := describeGitMetadataRefusal(repo); strings.Contains(reason, "include") {
		t.Fatalf("admitted include was named as a refusal cause: %q", reason)
	}

	writeGitFile(t, gitDir, "config", "[include]\n\tpath = ../extra\n")
	if reason := describeGitMetadataRefusal(repo); !strings.Contains(reason, "include") {
		t.Fatalf("refused include was not named as the cause: %q", reason)
	}
}

func TestGitMetadataGuardRefusesSymlinkedLocalInclude(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	writeGitFile(t, gitDir, "real-extra", localIncludeRemote)
	if err := os.Symlink("real-extra", filepath.Join(gitDir, "extra")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	resolver, err := newSameVolumePathResolver(repo)
	if err != nil {
		t.Fatal(err)
	}
	defer resolver.Close()
	if f, _, err := resolver.openWithLeafPolicy(filepath.Join(gitDir, "extra"), true); err == nil {
		_ = f.Close()
		t.Fatal("include lookup followed the symlink before checking its destination")
	}
	writeGitFile(t, gitDir, "config", "[include]\n\tpath = extra\n")
	if gitMetadataSafeForSubprocess(repo) {
		t.Fatal("include reached through a symlink passed metadata preflight")
	}
}

func TestGitMetadataGuardChecksCoreWorktreeFromLocalInclude(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	writeGitFile(t, gitDir, "config", "[include]\n\tpath = extra\n")

	writeGitFile(t, gitDir, "extra", "[core]\n\tworktree = ..\n")
	if !gitMetadataSafeForSubprocess(repo) {
		t.Fatal("same-filesystem core.worktree from an included file was refused")
	}

	writeGitFile(t, gitDir, "extra", "[core]\n\tworktree = \"\x01not-a-path\n")
	if gitMetadataSafeForSubprocess(repo) {
		t.Fatal("malformed core.worktree from an included file passed metadata preflight")
	}
}

func TestGitMetadataGuardChecksWorktreeConfigEnabledByLocalInclude(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	writeGitFile(t, gitDir, "extra", "[extensions]\n\tworktreeConfig = true\n")
	writeGitFile(t, gitDir, "config", "[include]\n\tpath = extra\n")
	writeGitFile(t, gitDir, "config.worktree", "[include]\n\tpath = extra\n")
	if gitMetadataSafeForSubprocess(repo) {
		t.Fatal("include in a config.worktree enabled through an included file passed metadata preflight")
	}
}

func TestGitMetadataGuardLocalIncludeCannotDisableDirectWorktreeConfig(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	writeGitFile(t, gitDir, "config", "[extensions]\nworktreeConfig = true\n[include]\npath = extra\n")
	writeGitFile(t, gitDir, "extra", "[extensions]\nworktreeConfig = false\n")
	writeGitFile(t, gitDir, "config.worktree", "[include]\npath = extra\n")
	if gitMetadataSafeForSubprocess(repo) {
		t.Fatal("included setting hid an active config.worktree")
	}

	// A later setting in the repository file wins in both views.
	writeGitFile(t, gitDir, "config", "[extensions]\nworktreeConfig = true\n[include]\npath = extra\n[extensions]\nworktreeConfig = false\n")
	if !gitMetadataSafeForSubprocess(repo) {
		t.Fatal("inactive config.worktree was still checked")
	}
}

func TestGitMetadataGuardRefusesDirectoryLocalInclude(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	if err := os.MkdirAll(filepath.Join(gitDir, "extra"), 0o755); err != nil {
		t.Fatal(err)
	}
	writeGitFile(t, gitDir, "config", "[include]\n\tpath = extra\n")
	if gitMetadataSafeForSubprocess(repo) {
		t.Fatal("include naming a directory passed metadata preflight")
	}
}

func TestGitMetadataGuardBoundsLocalIncludeRead(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	writeGitFile(t, gitDir, "extra", string(bytes.Repeat([]byte{'#'}, maxGitFileBytes+1)))
	writeGitFile(t, gitDir, "config", "[include]\n\tpath = extra\n")
	if gitMetadataSafeForSubprocess(repo) {
		t.Fatal("oversized included config passed bounded preflight")
	}
}
