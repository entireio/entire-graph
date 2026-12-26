package cli

import (
	"context"
	"fmt"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/sem"
)

// Codes of the notes `diff` and `risk` attach when they compare a branch from its merge base.
// Both describe the whole comparison, not one file.
const (
	// mergeBaseComparisonCode says the base tree is the merge base, not the base tip.
	mergeBaseComparisonCode = "W_MERGE_BASE_COMPARISON"
	// mergedBranchFallbackCode says the merge-base range was empty because the head was merged
	// into the base, so the head was compared with its merge base with the first parent of the
	// merge that brought it in: every commit the head had of its own, none of the base's.
	mergedBranchFallbackCode = "W_MERGED_BRANCH_FALLBACK"
)

// splitRevisionRange reads a Git range argument. "A...B" asks for B against the merge base of A
// and B; "A..B" is the two tips. ok is false when arg is not a range at all. An empty side is
// returned empty, for validateRevision to reject: both sides are named explicitly.
func splitRevisionRange(arg string) (base, head string, mergeBase, ok bool) {
	if strings.HasPrefix(arg, "-") {
		return "", "", false, false
	}
	if before, after, found := strings.Cut(arg, "..."); found {
		base, head, mergeBase = before, after, true
	} else if before, after, found := strings.Cut(arg, ".."); found {
		base, head = before, after
	} else {
		return "", "", false, false
	}
	return base, head, mergeBase, true
}

// comparison is the pair of revisions a diff actually compares, with the notes that explain
// how they were chosen. In merge-base mode both are commit IDs, pinned when the base was
// selected so a branch that moves meanwhile cannot pair a new head with an old merge base;
// headLabel then keeps the caller's spelling of the head for the result.
type comparison struct {
	base, head string
	headLabel  string
	notes      []sem.ProviderWarning
}

// displayHead is the head as the result names it.
func (c comparison) displayHead() string {
	if c.headLabel != "" {
		return c.headLabel
	}
	return c.head
}

// resolveComparison picks the two revisions to compare. Without mergeBase it returns base and
// head unchanged: the two tips, so anything that reached base after head branched off shows up
// as head's change. With mergeBase it compares head against the merge base of base and head,
// the way `git diff base...head` does, so only head's own side of the history is listed.
//
// When that range is empty because head was merged into base (base reached it through a
// merge's other parent), it finds the merge on base's first-parent history that brought head
// in and compares head with the merge base of head and that merge's first parent: every
// commit head had of its own, and none of base's, even when head's tip is itself a merge of
// base. It says so rather than printing nothing or listing base's later work as removals. A
// head on base's first-parent history (a branch with no commits of its own, one that was
// fast-forwarded into base, or base itself) leaves no record of its own range, so nothing is
// compared and the note says why.
func resolveComparison(ctx context.Context, repo, base, head string, mergeBase bool) (comparison, error) {
	if !mergeBase {
		return comparison{base: base, head: head}, nil
	}
	// The diff analysis applies this guard before its own first Git call; the revisions here are
	// resolved earlier, so the guard has to come first here too.
	if err := sem.EnsureGitMetadataSafeForSubprocess(repo); err != nil {
		return comparison{}, err
	}
	baseCommit, err := gitutil.RevParse(ctx, repo, base+"^{commit}")
	if err != nil {
		return comparison{}, fmt.Errorf("merge-base comparison: base %q does not name a commit: %w", base, err)
	}
	headCommit, err := gitutil.RevParse(ctx, repo, head+"^{commit}")
	if err != nil {
		return comparison{}, fmt.Errorf("merge-base comparison: head %q does not name a commit: %w", head, err)
	}
	bases, err := gitutil.MergeBases(ctx, repo, baseCommit, headCommit)
	if err != nil {
		return comparison{}, err
	}
	if len(bases) == 0 {
		shallow, shallowErr := gitutil.IsShallow(ctx, repo)
		if shallowErr != nil {
			return comparison{}, shallowErr
		}
		if shallow {
			return comparison{}, fmt.Errorf("merge-base comparison: this repository is a shallow clone and its history does not reach a common ancestor of %s and %s; fetch more history (git fetch --deepen=<n>, or git fetch --unshallow) and retry", base, head)
		}
		return comparison{}, fmt.Errorf("merge-base comparison: %s and %s have no common ancestor; compare the two tips with --base %s --head %s", base, head, base, head)
	}
	pinned := comparison{head: headCommit, headLabel: head}
	if bases[0] != headCommit {
		detail := fmt.Sprintf("compared %s with its merge base with %s (%s); changes that reached %s after that point are not listed", head, base, bases[0], base)
		if len(bases) > 1 {
			detail += fmt.Sprintf("; the histories have %d merge bases and the first one Git reports was used", len(bases))
		}
		pinned.base = bases[0]
		pinned.notes = []sem.ProviderWarning{comparisonNote(mergeBaseComparisonCode, "the base is the merge base, not the tip of "+base, detail)}
		return pinned, nil
	}
	nothingOwn := func(why string) comparison {
		pinned.base = headCommit
		pinned.notes = []sem.ProviderWarning{comparisonNote(mergeBaseComparisonCode, "nothing is compared",
			fmt.Sprintf("%s %s; the merge-base range is empty and %s's own range cannot be recovered, so nothing is compared", head, why, head))}
		return pinned
	}
	if headCommit == baseCommit {
		return nothingOwn("is the same commit as " + base), nil
	}
	if _, err := gitutil.FirstParent(ctx, repo, headCommit); err != nil {
		// A root commit has no parent, and checking the first-parent history for it would
		// walk all of base's history.
		return nothingOwn("is a root commit already contained in " + base), nil
	}
	onChain, err := gitutil.OnFirstParentChain(ctx, repo, baseCommit, headCommit)
	if err != nil {
		return comparison{}, err
	}
	if onChain {
		return nothingOwn("is on the first-parent history of " + base + ": it has no commits of its own, or it was fast-forwarded into " + base + ", and then history no longer records where its own range began"), nil
	}
	merge, err := gitutil.BringingMerge(ctx, repo, baseCommit, headCommit)
	if err != nil {
		return comparison{}, err
	}
	if merge == "" {
		return nothingOwn("is contained in " + base + " but no merge on its first-parent history brought it in"), nil
	}
	mergeParent, err := gitutil.FirstParent(ctx, repo, merge)
	if err != nil {
		return comparison{}, err
	}
	forks, err := gitutil.MergeBases(ctx, repo, headCommit, mergeParent)
	if err != nil {
		return comparison{}, err
	}
	if len(forks) == 0 {
		return nothingOwn("was brought into " + base + " by " + merge + " from an unrelated history"), nil
	}
	pinned.base = forks[0]
	pinned.notes = []sem.ProviderWarning{comparisonNote(mergedBranchFallbackCode,
		"the base is where "+head+" stood apart from "+base+" before the merge that brought it in",
		fmt.Sprintf("%s was merged into %s by %s, so the merge-base range is empty; compared %s with its merge base (%s) with that merge's first parent (%s), which lists every commit %s had of its own and none of %s's", head, base, merge, head, forks[0], mergeParent, head, base))}
	return pinned, nil
}

func comparisonNote(code, effect, detail string) sem.ProviderWarning {
	return sem.ProviderWarning{
		Code:                 code,
		Severity:             "info",
		EffectOnCompleteness: effect,
		EffectScope:          sem.DiagnosticEffectScope(code, ""),
		Detail:               detail,
	}
}
