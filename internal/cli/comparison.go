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
	// mergedBranchFallbackCode says the merge-base range was empty because the head is already
	// contained in the base, so the head's tip was compared with its first parent instead.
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
// merge's other parent), it falls back to head's tip against its first parent and says so,
// rather than printing nothing or listing the base's later work as removals. A head that is
// simply on base's first-parent history (a branch with no commits of its own, or base itself)
// has nothing of its own, and is compared with itself, as `git diff base...head` is.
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
			fmt.Sprintf("%s %s, so it has no commits of its own relative to %s and the merge-base range is empty", head, why, base))}
		return pinned
	}
	if headCommit == baseCommit {
		return nothingOwn("is the same commit as " + base), nil
	}
	parent, err := gitutil.FirstParent(ctx, repo, headCommit)
	if err != nil {
		// A root commit has no first parent to fall back to, and checking the first-parent
		// history for it would walk all of base's history.
		return nothingOwn("is a root commit already contained in " + base), nil
	}
	onChain, err := gitutil.OnFirstParentChain(ctx, repo, baseCommit, headCommit)
	if err != nil {
		return comparison{}, err
	}
	if onChain {
		return nothingOwn("is on the first-parent history of " + base), nil
	}
	pinned.base = parent
	pinned.notes = []sem.ProviderWarning{comparisonNote(mergedBranchFallbackCode,
		"only the tip commit of "+head+" is compared",
		fmt.Sprintf("%s was merged into %s, so the merge-base range is empty; compared the tip of %s with its first parent (%s) instead", head, base, head, parent))}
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
