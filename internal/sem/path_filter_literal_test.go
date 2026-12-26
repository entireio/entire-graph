package sem

import (
	"slices"
	"testing"

	"github.com/entireio/entire-graph/internal/gitutil"
)

func TestChangedFilesUnderLiteralPath(t *testing.T) {
	t.Parallel()
	changed := []gitutil.ChangedFile{
		{Status: "M", Path: "src/a.go"},
		{Status: "R", Path: "lib/b.go", OldPath: "old/b.go"},
		{Status: "M", Path: "srcx/c.go"},
	}
	paths := func(files []gitutil.ChangedFile) []string {
		var out []string
		for _, file := range files {
			out = append(out, file.Path)
		}
		return out
	}
	for _, tc := range []struct {
		filter string
		want   []string
	}{
		{"src/a.go", []string{"src/a.go"}},
		{"src", []string{"src/a.go"}},
		{"old", []string{"lib/b.go"}},
		{"lib/b.go", []string{"lib/b.go"}},
		// Not literal, or not in clean form: Git decides.
		{"src/", nil},
		{"./src", nil},
		{"*.go", nil},
		{":(glob)src/*", nil},
		{"/src", nil},
		{"..", nil},
		{".", nil},
		{"", nil},
		// Literal but unmatched: Git is asked too.
		{"nope.go", nil},
		{"sr", nil},
	} {
		if got := paths(changedFilesUnderLiteralPath(changed, tc.filter)); !slices.Equal(got, tc.want) {
			t.Errorf("changedFilesUnderLiteralPath(%q) = %v; want %v", tc.filter, got, tc.want)
		}
	}
}
