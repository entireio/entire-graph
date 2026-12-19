package sem

import (
	"context"
	"slices"
	"testing"
)

func TestCompareAmbiguousRenames(t *testing.T) {
	fn := func(name string) Entity {
		return Entity{Kind: "function", Name: name, Fingerprint: "same", Signature: name}
	}
	for _, tc := range []struct {
		name          string
		before, after []Entity
	}{
		{"two successors", []Entity{fn("Old")}, []Entity{fn("NewOne"), fn("NewTwo")}},
		{"two predecessors", []Entity{fn("OldOne"), fn("OldTwo")}, []Entity{fn("New")}},
		{"two of each", []Entity{fn("OldOne"), fn("OldTwo")}, []Entity{fn("NewOne"), fn("NewTwo")}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var want []EntityChange
			for _, old := range tc.before {
				want = append(want, removedChange(old))
			}
			for _, added := range tc.after {
				want = append(want, addedChange(added))
			}
			sortChanges(want)
			for range 16 {
				got := Compare(tc.before, tc.after)
				if !slices.Equal(got, want) {
					t.Fatalf("got %+v, want %+v", got, want)
				}
				slices.Reverse(tc.before)
				slices.Reverse(tc.after)
			}
		})
	}
}

func TestCompareRenamePrefersUniqueBest(t *testing.T) {
	weak := Entity{Kind: "function", Name: "A", BodyHash: "body"}
	strong := Entity{Kind: "function", Name: "B", BodyHash: "body", Fingerprint: "exact"}
	newFn := Entity{Kind: "function", Name: "C", BodyHash: "body", Fingerprint: "exact"}
	got := Compare([]Entity{weak, strong}, []Entity{newFn})
	if len(got) != 2 || got[0] != removedChange(weak) ||
		got[1].Type != "renamed" || got[1].OldName != "B" || got[1].NewName != "C" || got[1].Similarity != 1 {
		t.Fatalf("want A removed and B renamed to C, got %+v", got)
	}
}

func TestAnalyzeGitRangeAmbiguousRenameCannotBecomeMove(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")

	write(t, repo, "a.go", "package p\nfunc Old() int { return 7 }\nfunc Clear(s string) string { return s }\n")
	write(t, repo, "b.go", "package p\nfunc Outside() int { return 9 }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	base := rev(t, repo, "HEAD")
	write(t, repo, "a.go", "package p\nfunc NewOne() int { return 7 }\nfunc NewTwo() int { return 7 }\nfunc Renamed(s string) string { return s }\n")
	write(t, repo, "b.go", "package p\nfunc Outside() int { return 9 }\nfunc Third() int { return 7 }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "add identical functions in both files")
	head := rev(t, repo, "HEAD")

	for _, tc := range []struct {
		from, to string
		want     []string
	}{
		{base, head, []string{"added NewOne", "added NewTwo", "added Third", "removed Old", "renamed Clear Renamed"}},
		{head, base, []string{"added Old", "removed NewOne", "removed NewTwo", "removed Third", "renamed Renamed Clear"}},
	} {
		result, err := AnalyzeGitRange(context.Background(), repo, tc.from, tc.to, nil)
		if err != nil {
			t.Fatal(err)
		}
		for _, warning := range result.Warnings {
			if warning.Code == "W_MOVE_AMBIGUOUS" {
				t.Fatalf("ambiguous local rename leaked into move detection: %+v", warning)
			}
		}
		var got []string
		for _, file := range result.Files {
			for _, c := range file.Changes {
				if c.Type == "renamed" {
					got = append(got, c.Type+" "+c.OldName+" "+c.NewName)
				} else {
					got = append(got, c.Type+" "+c.Name)
				}
			}
		}
		slices.Sort(got)
		if !slices.Equal(got, tc.want) {
			t.Fatalf("got %q, want %q", got, tc.want)
		}
	}
}
