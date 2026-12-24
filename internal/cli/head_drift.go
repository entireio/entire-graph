package cli

import (
	"context"
	"encoding/json"

	"github.com/entireio/entire-graph/internal/sem"
)

// A `--head` answer quotes the committed tree. An agent that has just edited a
// file and asks again with `--head` gets the old code back, and nothing in the
// answer said so: the bodies looked current. withHeadDriftWarnings names every
// file of such an answer that differs in the working tree, one
// sem.HeadWorktreeDiffersCode run warning each, so JSON carries it in
// `warnings` and text/agent print it after the answer (writeRunWarningLines).
//
// sem.HeadDriftPaths decides what differs by hashing the raw bytes, as working
// tree verification does (ADR 0005): no Git status, no conversion filter. Files
// it could not compare are counted in one sem.HeadDriftUncheckedCode warning,
// so a check cut short by its bounds is never mistaken for a clean one.

// withHeadDriftWarnings appends one sem.HeadWorktreeDiffersCode warning per
// answer file that differs between tree and the working tree of root, and one
// sem.HeadDriftUncheckedCode warning when some could not be compared. paths is
// called only for a committed-tree answer (tree not empty): a working-tree
// answer cannot be stale against itself and pays nothing. The slice is fresh
// when anything is added, because warnings may share a backing array with a
// cached snapshot.
func withHeadDriftWarnings(ctx context.Context, root, tree string, warnings []sem.ProviderWarning, paths func() []string) []sem.ProviderWarning {
	if tree == "" {
		return warnings
	}
	drift := sem.HeadDriftPaths(ctx, root, tree, paths())
	if len(drift.Changed) == 0 && drift.Unchecked == 0 {
		return warnings
	}
	fresh := make([]sem.ProviderWarning, 0, len(warnings)+len(drift.Changed)+1)
	fresh = append(fresh, warnings...)
	for _, path := range drift.Changed {
		fresh = append(fresh, sem.HeadWorktreeDiffersWarning(path))
	}
	if drift.Unchecked > 0 {
		fresh = append(fresh, sem.HeadDriftUncheckedWarning(drift.Unchecked))
	}
	return fresh
}

// searchAnswerPaths are the files a query answer located, quoted or derived
// from: sem.SearchResponsePaths without the files its warnings and partial
// failures name, which the answer reports on but does not show.
func searchAnswerPaths(response sem.SearchResponse) []string {
	response.Warnings, response.PartialFailures = nil, nil
	return sem.SearchResponsePaths(response)
}

// headDriftAnswerKeys are the top-level fields of a relation or def response
// that hold diagnostics about the snapshot rather than locations of the answer.
// Their file paths name parse failures and skipped files anywhere in the repo,
// not code the answer quoted.
var headDriftAnswerKeys = map[string]bool{
	"warnings":           true,
	"partial_failures":   true,
	"completeness":       true,
	"completeness_scope": true,
	"skipped_mentions":   true,
	"stats":              true,
}

// answerFilePaths returns every `file_path` value in the JSON form of a def,
// neighbors or impact response, outside its diagnostic fields
// (headDriftAnswerKeys). Reading the wire form rather than each Go type keeps a
// location added to one of those responses later from escaping the notice.
func answerFilePaths(response any) []string {
	encoded, err := json.Marshal(response)
	if err != nil {
		return nil
	}
	var decoded map[string]any
	if err := json.Unmarshal(encoded, &decoded); err != nil {
		return nil
	}
	var paths []string
	for key, value := range decoded {
		if !headDriftAnswerKeys[key] {
			paths = collectFilePaths(value, paths)
		}
	}
	return paths
}

func collectFilePaths(value any, paths []string) []string {
	switch typed := value.(type) {
	case map[string]any:
		for key, child := range typed {
			if path, ok := child.(string); ok && key == "file_path" {
				paths = append(paths, path)
				continue
			}
			paths = collectFilePaths(child, paths)
		}
	case []any:
		for _, child := range typed {
			paths = collectFilePaths(child, paths)
		}
	}
	return paths
}

// committedTree is the tree a lookup snapshot was read from, or empty when it
// came from the working tree and so cannot be stale against it.
func committedTree(snapshot sem.ProviderSnapshot) string {
	if snapshotUsesWorktree(snapshot) {
		return ""
	}
	return snapshot.Header.Tree
}
