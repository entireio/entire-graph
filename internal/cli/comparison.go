package cli

import (
	"context"
	"errors"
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
// how they were chosen. head stays the caller's label; base is the label as given, or the
// commit ID the merge-base selection picked.
type comparison struct {
	base, head string
	notes      []sem.ProviderWarning
}

// resolveComparison picks the two revisions to compare. Without mergeBase it returns base and
// head unchanged: the two tips, so anything that reached base after head branched off shows up
// as head's change. With mergeBase it compares head against the merge base of base and head,
// the way `git diff base...head` does, so only head's own side of the history is listed.
//
// When that range is empty because head is already contained in base (the branch was merged),
// it falls back to head's tip against its first parent and says so, rather than printing
// nothing or listing the base's later work as removals.
func resolveComparison(ctx context.Context, repo, base, head string, mergeBase bool) (comparison, error) {
	if !mergeBase {
		return comparison{base: base, head: head}, nil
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
	if bases[0] != headCommit {
		detail := fmt.Sprintf("compared %s with its merge base with %s (%s); changes that reached %s after that point are not listed", head, base, bases[0], base)
		if len(bases) > 1 {
			detail += fmt.Sprintf("; the histories have %d merge bases and the first one Git reports was used", len(bases))
		}
		return comparison{base: bases[0], head: head, notes: []sem.ProviderWarning{comparisonNote(mergeBaseComparisonCode,
			"the base is the merge base, not the tip of "+base, detail)}}, nil
	}
	parent, err := gitutil.FirstParent(ctx, repo, headCommit)
	if err != nil {
		return comparison{}, errors.Join(fmt.Errorf("merge-base comparison: %s is already contained in %s and has no parent to compare it with", head, base), err)
	}
	return comparison{base: parent, head: head, notes: []sem.ProviderWarning{comparisonNote(mergedBranchFallbackCode,
		"only the tip commit of "+head+" is compared",
		fmt.Sprintf("%s is already contained in %s, so the merge-base range is empty; compared the tip of %s with its first parent (%s) instead", head, base, head, parent))}}, nil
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
