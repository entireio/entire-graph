package sem

import (
	"os"
	"path/filepath"
	"testing"
)

func TestInTreeLinkTarget(t *testing.T) {
	for _, tc := range []struct{ link, target, want string }{
		{"pkg/link.ts", "../src/real.ts", "src/real.ts"},
		{"link.go", "real.go", "real.go"},
		{"a/b/link", "./c", "a/b/c"},
		{"link.ts", "../outside.ts", ""},
		{"pkg/link.ts", "../../outside.ts", ""},
		{"link.ts", "/etc/passwd", ""},
		{"link.ts", ".git/config", ""},
		{"link.ts", "", ""},
		{"pkg/link", "..", ""},
	} {
		if got := inTreeLinkTarget(tc.link, tc.target); got != tc.want {
			t.Errorf("inTreeLinkTarget(%q, %q) = %q, want %q", tc.link, tc.target, got, tc.want)
		}
	}
}

func TestMentionWord(t *testing.T) {
	for in, want := range map[string]string{"Vend": "Vend", "pkg.Type.Method": "Method", "a::b": "b", "Foo()": "Foo", "": "", "...": ""} {
		if got := mentionWord(in); got != want {
			t.Errorf("mentionWord(%q) = %q, want %q", in, got, want)
		}
	}
}

func TestRetargetedSymlinkDeclinesWorktreeReuse(t *testing.T) {
	// A C include through a link: the JS import probe would refuse any link
	// on its own, so this exercises the symlink check itself.
	repo := cacheTestRepo(t)
	write(t, repo, "include/real.h", "int real(void);\n")
	write(t, repo, "include/other.h", "int other(void);\n")
	write(t, repo, "main.c", "#include \"link.h\"\nint main(void) { return real(); }\n")
	if err := os.Symlink("include/real.h", filepath.Join(repo, "link.h")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	ancestorTestCommit(t, repo, "linked sources")
	opts := ProviderSnapshotOptions{Profile: ProfileFull, Worktree: true}
	if compareWorktree(t.Context(), repo, opts) == nil {
		t.Fatal("an unchanged symlink prevented reuse")
	}
	if err := os.Remove(filepath.Join(repo, "link.h")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("include/other.h", filepath.Join(repo, "link.h")); err != nil {
		t.Fatal(err)
	}
	if compareWorktree(t.Context(), repo, opts) != nil {
		t.Fatal("a retargeted symlink still allowed committed-snapshot reuse")
	}
}
