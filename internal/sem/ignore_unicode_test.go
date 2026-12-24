package sem

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"unicode/utf16"
)

const (
	cafeNFC = "café"  // é as one code point
	cafeNFD = "café" // e followed by a combining acute accent
)

// unicodeIgnoreRepo commits files exactly as named. core.precomposeunicode is
// off so Git on macOS records a decomposed name as written, as Git on Linux
// always does.
func unicodeIgnoreRepo(t *testing.T, files map[string]string) (string, string) {
	t.Helper()
	repo := t.TempDir()
	for name, content := range files {
		writeFile(t, repo, name, content)
	}
	git(t, repo, "init")
	git(t, repo, "config", "core.precomposeunicode", "false")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	git(t, repo, "config", "commit.gpgsign", "false")
	git(t, repo, "add", "-f", ".")
	git(t, repo, "commit", "-m", "unicode ignore fixture")
	return repo, rev(t, repo, "HEAD")
}

// TestGraphIgnoreMatchesEitherUnicodeNormalForm: macOS hands out decomposed
// names and most editors write composed ones, so a rule and the path it names
// can spell the same "café" differently. Each case keeps an ASCII sibling
// that must survive and an unaccented "cafe" that the rule must not reach.
func TestGraphIgnoreMatchesEitherUnicodeNormalForm(t *testing.T) {
	for _, tc := range []struct {
		name   string
		files  map[string]string
		hidden string
	}{
		{
			name:   "decomposed rule, composed path",
			files:  map[string]string{".graphignore": "ign/" + cafeNFD + ".go\n", "ign/" + cafeNFC + ".go": "package ign\n"},
			hidden: "ign/" + cafeNFC + ".go",
		},
		{
			name:   "composed rule, decomposed path",
			files:  map[string]string{".graphignore": "ign/" + cafeNFC + ".go\n", "ign/" + cafeNFD + ".go": "package ign\n"},
			hidden: "ign/" + cafeNFD + ".go",
		},
		{
			name:   "control: same form on both sides",
			files:  map[string]string{".graphignore": "ign/" + cafeNFC + ".go\n", "ign/" + cafeNFC + ".go": "package ign\n"},
			hidden: "ign/" + cafeNFC + ".go",
		},
		{
			name:   "basename rule under a decomposed directory",
			files:  map[string]string{".graphignore": cafeNFC + "/\n", "src/" + cafeNFD + "/x.go": "package x\n"},
			hidden: "src/" + cafeNFD + "/x.go",
		},
		{
			name:   "nested policy inside a decomposed directory",
			files:  map[string]string{cafeNFD + "/.graphignore": "drop.go\n", cafeNFD + "/drop.go": "package x\n"},
			hidden: cafeNFD + "/drop.go",
		},
		{
			name: "decomposed rule in a nested policy, composed path",
			files: map[string]string{
				"pkg/.graphignore":            cafeNFD + ".go\n",
				"pkg/" + cafeNFC + ".go":      "package pkg\n",
				"pkg/deep/" + cafeNFC + ".go": "package deep\n",
			},
			hidden: "pkg/" + cafeNFC + ".go",
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			tc.files["ign/keep.go"] = "package ign\n"
			tc.files["ign/cafe.go"] = "package ign\n"
			repo, head := unicodeIgnoreRepo(t, tc.files)
			for _, revision := range []string{"", head} {
				got := listedGoFiles(t, repo, revision, sourceOptions{})
				if slices.Contains(got, tc.hidden) {
					t.Errorf("revision %q lists %q, which its rule names: %q", revision, tc.hidden, got)
				}
				if !slices.Contains(got, "ign/keep.go") || !slices.Contains(got, "ign/cafe.go") {
					t.Errorf("revision %q dropped a path no rule names: %q", revision, got)
				}
			}
		})
	}
}

// TestGraphIgnoreMustBeUTF8 refuses a .graphignore or caller rule file that
// is not UTF-8 text. Read as bytes, a UTF-16 file yields rules that match
// nothing, so the files it hides were indexed without a word.
func TestGraphIgnoreMustBeUTF8(t *testing.T) {
	utf16LE := func(s string, bom bool) string {
		var out []byte
		if bom {
			out = append(out, 0xff, 0xfe)
		}
		for _, unit := range utf16.Encode([]rune(s)) {
			out = append(out, byte(unit), byte(unit>>8))
		}
		return string(out)
	}
	utf16BE := func(s string) string {
		out := []byte{0xfe, 0xff}
		for _, unit := range utf16.Encode([]rune(s)) {
			out = append(out, byte(unit>>8), byte(unit))
		}
		return string(out)
	}
	for _, tc := range []struct {
		name, content, want string
	}{
		{"UTF-16LE with a byte-order mark", utf16LE("skip/\n", true), "UTF-16"},
		{"UTF-16BE with a byte-order mark", utf16BE("skip/\n"), "UTF-16"},
		{"UTF-16LE without a byte-order mark", utf16LE("skip/\n", false), "line 1 is not valid UTF-8"},
		{"Windows-1252", "skip/\ncaf\xe9.go\n", "line 2 is not valid UTF-8"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo, head := unicodeIgnoreRepo(t, map[string]string{
				".graphignore": tc.content, "skip/a.go": "package skip\n", "keep.go": "package keep\n",
			})
			for _, revision := range []string{"", head} {
				_, err := openSource(t.Context(), repo, revision, sourceOptions{})
				if err == nil || !strings.Contains(err.Error(), ".graphignore") || !strings.Contains(err.Error(), tc.want) {
					t.Errorf("revision %q: err = %v, want a .graphignore error naming %q", revision, err, tc.want)
				}
			}
			if _, err := loadWorktreeIgnoreMatcher(repo, nil, nil); err == nil {
				t.Error("worktree matcher accepted the file")
			}

			nested, nestedHead := unicodeIgnoreRepo(t, map[string]string{
				"pkg/.graphignore": tc.content, "pkg/skip/a.go": "package skip\n",
			})
			for _, revision := range []string{"", nestedHead} {
				if _, err := openSource(t.Context(), nested, revision, sourceOptions{}); err == nil {
					t.Errorf("revision %q accepted a nested pkg/.graphignore that is not UTF-8", revision)
				}
			}

			caller := filepath.Join(t.TempDir(), "rules")
			if err := os.WriteFile(caller, []byte(tc.content), 0o644); err != nil {
				t.Fatal(err)
			}
			if _, err := loadWorktreeIgnoreMatcher(t.TempDir(), []string{caller}, nil); err == nil {
				t.Error("--ignore-file accepted the file")
			}
			if _, err := loadWorktreeIgnoreMatcher(t.TempDir(), nil, []string{caller}); err == nil {
				t.Error("--include-file accepted the file")
			}
		})
	}

	t.Run("control: UTF-8 rules, BOM and all, still load", func(t *testing.T) {
		repo, head := unicodeIgnoreRepo(t, map[string]string{
			".graphignore": "\xef\xbb\xbfskip/\n" + cafeNFC + ".go\n", "skip/a.go": "package skip\n", "keep.go": "package keep\n",
		})
		for _, revision := range []string{"", head} {
			if got := listedGoFiles(t, repo, revision, sourceOptions{}); !slices.Equal(got, []string{"keep.go"}) {
				t.Errorf("revision %q: %q", revision, got)
			}
		}
	})

	t.Run("control: Git reads .gitignore as bytes, and so do we", func(t *testing.T) {
		var matcher ignoreMatcher
		if err := matcher.loadContent("skip/\ncaf\xe9.go\n", false, repoIgnoreOrigin(".gitignore")); err != nil {
			t.Fatalf(".gitignore with a Windows-1252 byte: %v", err)
		}
		if !matcher.Ignored("skip/a.go", false) {
			t.Error("the ASCII rule after a Windows-1252 line no longer applies")
		}
	})
}

// TestNestedGraphIgnoreKeepsNormalFormDistinctDirectories: Linux file systems
// keep "café" composed and decomposed as two directories. Each keeps its own
// nested policy; a negation in one must not reopen a file the other hides.
func TestNestedGraphIgnoreKeepsNormalFormDistinctDirectories(t *testing.T) {
	var base ignoreMatcher
	rules := newNestedIgnoreRules(base)
	if err := rules.addFile(cafeNFC+"/.graphignore", "a.go\n"); err != nil {
		t.Fatal(err)
	}
	if err := rules.addFile(cafeNFD+"/.graphignore", "!a.go\n"); err != nil {
		t.Fatal(err)
	}
	base.nested = rules.byDir
	if !base.Ignored(cafeNFC+"/a.go", false) {
		t.Error("the composed directory's own rule no longer hides its a.go")
	}
	if base.Ignored(cafeNFD+"/a.go", false) {
		t.Error("the composed directory's rule hid the decomposed directory's a.go")
	}
}

// TestGitReadIgnoreFilesKeepGitByteComparison: Git compares .gitignore and
// .git/info/exclude patterns byte for byte, so the graph does too.
func TestGitReadIgnoreFilesKeepGitByteComparison(t *testing.T) {
	for _, origin := range []ignoreOrigin{repoIgnoreOrigin(".gitignore"), localIgnoreOrigin(".git/info/exclude")} {
		var matcher ignoreMatcher
		if err := matcher.loadContent(cafeNFC+".go\n", false, origin); err != nil {
			t.Fatal(err)
		}
		if !matcher.Ignored("src/"+cafeNFC+".go", false) {
			t.Errorf("%s: the same-form control is not hidden", origin.label)
		}
		if matcher.Ignored("src/"+cafeNFD+".go", false) {
			t.Errorf("%s: a composed rule hid a decomposed path Git keeps", origin.label)
		}
	}
}

// TestComposedGraphNegationReincludesDecomposedPath holds the vendored-tree
// heuristic to the same normal-form-blind reading as the matcher.
func TestComposedGraphNegationReincludesDecomposedPath(t *testing.T) {
	for _, dir := range []string{"", "pkg"} {
		var matcher ignoreMatcher
		if err := matcher.loadContent("vendor/*\n!vendor/"+cafeNFC+"/\n", false, graphIgnoreOrigin()); err != nil {
			t.Fatal(err)
		}
		prefix := strings.TrimPrefix(dir+"/", "/")
		if !matcher.reincludesDescendantUnder(dir, prefix+"vendor/"+cafeNFD) {
			t.Errorf("dir %q: the negation does not reach the decomposed directory", dir)
		}
		if !matcher.reincludesPathUnder(dir, prefix+"vendor/"+cafeNFD+"/a.go") {
			t.Errorf("dir %q: the negation does not reach a file under the decomposed directory", dir)
		}
		if matcher.reincludesDescendantUnder(dir, prefix+"vendor/other") {
			t.Errorf("dir %q: the negation reached an unrelated directory", dir)
		}
	}
}
