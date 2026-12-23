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

func TestCompareRenameDoesNotPromoteRunnerUp(t *testing.T) {
	// A prefers C (same body), but B and C are an exact match. D is
	// similar enough to A to be tempting if the comparison runs again.
	a := Entity{Kind: "function", Name: "A", Fingerprint: "original", BodyHash: "body", Signature: "a b c d e f g h i j k l m n o p q r s"}
	b := Entity{Kind: "function", Name: "B", Fingerprint: "exact", Signature: "B"}
	c := Entity{Kind: "function", Name: "C", Fingerprint: "exact", BodyHash: "body", Signature: "C"}
	d := Entity{Kind: "function", Name: "D", Signature: a.Signature + " t"}
	if score := similarity(a, d); score < renameThreshold || score >= similarity(a, c) {
		t.Fatalf("invalid runner-up score %v", score)
	}
	for _, tc := range []struct{ old, winner, target, other Entity }{
		{a, b, c, d}, {d, c, b, a},
	} {
		changes, removed, added := compareEntities([]Entity{tc.old, tc.winner}, []Entity{tc.target, tc.other}, false)
		if len(changes) != 1 || changes[0].Type != "renamed" || changes[0].OldName != tc.winner.Name || changes[0].NewName != tc.target.Name ||
			len(removed) != 1 || removed[0].Name != tc.old.Name || len(added) != 1 || added[0].Name != tc.other.Name {
			t.Fatalf("unexpected rename or leftovers: %+v, %+v, %+v", changes, removed, added)
		}
	}

	// A local retry would consume A before this exact move could be seen.
	changes, removed, added := compareEntities([]Entity{a, b}, []Entity{c, d}, false)
	src := &fileDelta{path: "src.go", changes: changes, removed: removed, added: added}
	dst := &fileDelta{path: "dst.go", added: []Entity{a}}
	if warnings := reconcileMoves([]*fileDelta{src, dst}); len(warnings) != 0 || len(dst.changes) != 1 ||
		dst.changes[0].Type != "moved" || dst.changes[0].Name != "A" || dst.changes[0].Similarity != 1 {
		t.Fatalf("lost exact move: changes=%+v warnings=%+v", dst.changes, warnings)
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
