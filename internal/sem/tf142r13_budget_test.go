package sem

import (
	"context"
	"strings"
	"testing"
)

// A read that exhausts its budget must not reach the parser.
func TestTF142R13ProcessProviderFileStopsBetweenReadAndParse(t *testing.T) {
	t.Parallel()
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	minified := strings.Repeat("x", 8000) + "\n"
	sc := sourceContext{
		key: "gh/example/repo",
		read: func(path string) (string, bool) {
			// The budget expires while this synchronous read is "in flight".
			cancel()
			return minified, true
		},
	}
	spec := resolveProfile(ProfileFast)

	result := processProviderFile(ctx, sc, spec, 0, 0, "pkg.js")
	if result.file != nil {
		t.Fatalf("processProviderFile emitted a file record for a read that expired the budget in flight: %+v", result.file)
	}
	if len(result.failures) != 0 {
		t.Fatalf("processProviderFile emitted failures for a file dropped by cancellation, want none (silent drop like the post-parse check): %+v", result.failures)
	}
}

// TestTF142R13ProcessProviderFileUnbudgetedStillClassifiesMinified is the
// widening direction: with no budget in play, a minified file must still be
// recorded with E_MINIFIED exactly as before.
func TestTF142R13ProcessProviderFileUnbudgetedStillClassifiesMinified(t *testing.T) {
	t.Parallel()
	minified := strings.Repeat("x", 8000) + "\n"
	sc := sourceContext{
		key:  "gh/example/repo",
		read: func(path string) (string, bool) { return minified, true },
	}
	spec := resolveProfile(ProfileFast)

	result := processProviderFile(context.Background(), sc, spec, 0, 0, "pkg.js")
	if result.file == nil {
		t.Fatal("processProviderFile dropped an unbudgeted minified file entirely, want a file record with E_MINIFIED")
	}
	var sawMinified bool
	for _, f := range result.failures {
		if f.Code == "E_MINIFIED" {
			sawMinified = true
		}
	}
	if !sawMinified {
		t.Fatalf("processProviderFile did not classify an unbudgeted minified file as E_MINIFIED: %+v", result.failures)
	}
}

// A mounted route must be resolved before the relation sink can cancel.
func TestTF142R13MountedRouteCancellation(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "router.js", `const router = require('express').Router();
app.use('/svc', router);
router.get('/x', handler);
function handler(req, res) {}
`)
	checkStreamCancellation(t, repo, func(record any) bool {
		edge, ok := record.(RelationRecord)
		return ok && edge.Type == "HANDLES_ROUTE" && edge.ToID == "external:route:/svc/x"
	})
}
