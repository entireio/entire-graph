package sem

import (
	"context"
	"errors"
	"path"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// Reasons a committed path is left out of the graph. Every path the listing
// drops without a parser diagnostic of its own is reported under one of these,
// so a clean health status can no longer hide a dropped dependency tree.
const (
	SkipSubmodule             = "submodule"
	SkipSymlink               = "symlink"
	SkipNestedRepository      = "nested_repository"
	SkipBuiltinDirectoryRule  = "builtin_directory_rule"
	SkipUnrecognizedExtension = "unrecognized_extension"
	SkipSize                  = "size"
	SkipMinified              = "minified"
)

// SkippedPath is one path left out of the graph and why.
type SkippedPath struct {
	Path   string `json:"path"`
	Reason string `json:"reason"`
	Detail string `json:"detail,omitempty"`
}

// SkipReport counts and lists the skipped paths of one committed snapshot.
// Total equals len(Paths): each path is counted once, under its first reason.
type SkipReport struct {
	Total    int            `json:"total"`
	ByReason map[string]int `json:"by_reason"`
	Paths    []SkippedPath  `json:"paths"`
}

// anyReincludes spares a path when any of its rule sets re-includes it.
type anyReincludes []vendorIgnoreRules

func (a anyReincludes) ReincludesDescendant(rel string) bool {
	for _, rules := range a {
		if rules.ReincludesDescendant(rel) {
			return true
		}
	}
	return false
}

func (a anyReincludes) ReincludesPath(rel string) bool {
	for _, rules := range a {
		if rules.ReincludesPath(rel) {
			return true
		}
	}
	return false
}

// filterVendoredPathsRecording is filterVendoredPaths that also records each
// path the built-in directory rule dropped.
func filterVendoredPathsRecording(paths []string, ignores vendorIgnoreRules, skipped []SkippedPath) ([]string, []SkippedPath) {
	filtered := paths[:0]
	for _, rel := range paths {
		if vendoredPath(rel, ignores) {
			if !hasGitDirComponent(rel) {
				skipped = append(skipped, SkippedPath{Path: rel, Reason: SkipBuiltinDirectoryRule,
					Detail: "built-in vendored-directory rule; re-include it with an --include-file rule or a `!dir/` negation"})
			}
			continue
		}
		filtered = append(filtered, rel)
	}
	return filtered, skipped
}

// resolveTreeLinks records every committed submodule and symlink, and maps a
// symlink that names a listed regular file inside the repository to that file,
// so an import through the link resolves to its target. A link that is itself
// excluded by the ignore rules is neither reported nor resolved, like any
// other excluded path.
func resolveTreeLinks(links []gitutil.TreeLink, paths []string, ignores ignoreMatcher, vendor vendorIgnoreRules, read contentReader, skipped []SkippedPath) (map[string]string, []SkippedPath) {
	if len(links) == 0 {
		return nil, skipped
	}
	listed := make(map[string]bool, len(paths))
	for _, p := range paths {
		listed[p] = true
	}
	var aliases map[string]string
	for _, link := range links {
		if ignores.Ignored(link.Path, link.Submodule) {
			continue
		}
		if link.Submodule {
			skipped = append(skipped, SkippedPath{Path: link.Path, Reason: SkipSubmodule,
				Detail: "submodule contents are not part of this repository's tree"})
			continue
		}
		if vendoredPath(link.Path, vendor) {
			skipped = append(skipped, SkippedPath{Path: link.Path, Reason: SkipBuiltinDirectoryRule,
				Detail: "built-in vendored-directory rule"})
			continue
		}
		target, ok := read(link.Path)
		resolved := ""
		if ok {
			resolved = inTreeLinkTarget(link.Path, target)
		}
		if resolved != "" && listed[resolved] {
			if aliases == nil {
				aliases = make(map[string]string)
			}
			aliases[link.Path] = resolved
			skipped = append(skipped, SkippedPath{Path: link.Path, Reason: SkipSymlink,
				Detail: "resolved to " + resolved})
			continue
		}
		skipped = append(skipped, SkippedPath{Path: link.Path, Reason: SkipSymlink,
			Detail: "target is not a listed file inside the repository"})
	}
	return aliases, skipped
}

// inTreeLinkTarget resolves a relative symlink target against the link's
// directory and returns the repository-relative path, or "" when the target is
// absolute or leaves the repository.
func inTreeLinkTarget(link, target string) string {
	target = strings.TrimSpace(target)
	if target == "" || strings.HasPrefix(target, "/") || strings.Contains(target, "\\") ||
		strings.ContainsAny(target, "\x00\n") {
		return ""
	}
	joined := path.Clean(path.Join(path.Dir(link), target))
	if joined == "." || joined == ".." || strings.HasPrefix(joined, "../") || hasGitDirComponent(joined) {
		return ""
	}
	return joined
}

// CommittedSkipReport lists the paths the committed snapshot built with opts
// leaves out: submodules, symlinks, untracked nested repositories, the
// built-in directory rule and unrecognised extensions from the listing, and
// size and minified skips from the snapshot's own partial failures.
func CommittedSkipReport(ctx context.Context, repo string, opts ProviderSnapshotOptions, failures []PartialFailure) (SkipReport, error) {
	opts.Worktree = false
	opts.OnlyFiles = nil
	sc, err := prepareSource(ctx, repo, opts)
	if err != nil {
		return SkipReport{}, err
	}
	if sc.close != nil {
		defer sc.close()
	}
	if sc.commit == "" {
		return SkipReport{}, errors.New("skip report needs a committed HEAD")
	}
	skipped := append([]SkippedPath(nil), sc.skipped...)
	// An untracked listing too large to read is not a reason to withhold the
	// rest of the report; nested repositories are then not named.
	nested, err := gitutil.ListUntrackedNestedRepositories(ctx, sc.absRepo)
	if err != nil && !errors.Is(err, gitutil.ErrWorktreeListingTruncated) {
		return SkipReport{}, err
	}
	for _, dir := range nested {
		if sc.ignores.Ignored(dir, true) {
			continue
		}
		skipped = append(skipped, SkippedPath{Path: dir, Reason: SkipNestedRepository,
			Detail: "untracked nested Git repository"})
	}
	rust := func() bool { return RustEngineEnabled() }
	for _, p := range sc.paths {
		if _, ok := languageForPathWithEngine(p, rust); ok || unsupportedLanguageHint(p) != "" {
			continue
		}
		if prefix, ok := sc.readPrefix(p, shebangSniffLimit); ok {
			if _, routed := languageForShebang(prefix); routed {
				continue
			}
		} else if over, isOversize := sc.oversizeAt(p); isOversize && over.Prefix != "" {
			if _, routed := languageForShebang(over.Prefix); routed {
				continue
			}
		}
		skipped = append(skipped, SkippedPath{Path: p, Reason: SkipUnrecognizedExtension,
			Detail: "no parser is registered for this file name"})
	}
	for _, failure := range failures {
		switch failure.Code {
		case "E_FILE_TOO_LARGE":
			skipped = append(skipped, SkippedPath{Path: failure.FilePath, Reason: SkipSize, Detail: failure.Detail})
		case "E_MINIFIED":
			skipped = append(skipped, SkippedPath{Path: failure.FilePath, Reason: SkipMinified, Detail: failure.Detail})
		}
	}
	return newSkipReport(skipped), nil
}

func newSkipReport(skipped []SkippedPath) SkipReport {
	sort.SliceStable(skipped, func(i, j int) bool { return skipped[i].Path < skipped[j].Path })
	report := SkipReport{ByReason: map[string]int{}, Paths: []SkippedPath{}}
	seen := make(map[string]bool, len(skipped))
	for _, s := range skipped {
		if s.Path == "" || seen[s.Path] {
			continue
		}
		seen[s.Path] = true
		report.Paths = append(report.Paths, s)
		report.ByReason[s.Reason]++
	}
	report.Total = len(report.Paths)
	return report
}
