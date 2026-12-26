package corpus

import (
	"path"
	"strings"
)

// NeedsGit reports whether committing these files needs Git itself: an
// ignore or attributes file changes what `git add -A` stores, and only Git
// applies those rules faithfully.
func NeedsGit(files []File) bool {
	return HasFile(files, ".gitignore") || HasFile(files, ".gitattributes")
}

// PlainEligible reports whether a snapshot of the fixture read from a plain
// directory, with no repository, gives the same records as one read from the
// fixture committed as the single commit of a new repository. Two kinds of
// fixture differ, because the walk of an untracked tree differs from a
// commit: those with .gitignore or .gitattributes files, and those with a
// directory the walk skips when it is not tracked (isAmbiguousVendoredDirName
// and isInstalledDependencyDirName in internal/sem/provider.go). Entire's own
// state under .entire is skipped by path.
//
// The corpus test harness and the merge-base comparison
// (tools/mergebasecompare) both choose their replay path with it.
func PlainEligible(files []File) bool {
	if NeedsGit(files) {
		return false
	}
	for _, file := range files {
		parts := strings.Split(file.Path, "/")
		if parts[0] == ".entire" {
			return false
		}
		for _, part := range parts[:len(parts)-1] {
			if untrackedSkippedDirs[part] {
				return false
			}
		}
	}
	return true
}

// UntrackedSkippedDir reports whether the provider's working-tree walk skips
// a directory of this name when Git does not track it.
func UntrackedSkippedDir(name string) bool {
	return untrackedSkippedDirs[name]
}

// untrackedSkippedDirs mirrors the directory names the provider's worktree
// walk skips when Git does not track them.
// TestUntrackedSkippedDirsCoverTheProvider keeps it in step with the provider.
var untrackedSkippedDirs = map[string]bool{
	"build": true, "dist": true, "external": true, "deps": true,
	".venv": true, "venv": true, "site-packages": true, "__pycache__": true, ".pytest_cache": true,
	".mypy_cache": true, ".ruff_cache": true, ".tox": true, ".nox": true, ".eggs": true,
	".gradle": true, ".terraform": true, ".yarn": true, ".pnpm-store": true, "bower_components": true,
	".stack-work": true, ".dart_tool": true, ".svelte-kit": true, ".nuxt": true, ".parcel-cache": true,
	".turbo": true, ".idea": true, ".vs": true, "DerivedData": true, "node_modules": true, "vendor": true,
}

// HasFile reports whether any file of the fixture has this base name.
func HasFile(files []File, base string) bool {
	for _, file := range files {
		if path.Base(file.Path) == base {
			return true
		}
	}
	return false
}
