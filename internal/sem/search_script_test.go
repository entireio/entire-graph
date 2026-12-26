package sem

import (
	"slices"
	"strings"
	"testing"
)

func TestFoldLatinAccentsFoldsLatinOnly(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct{ in, want string }{
		{"impôt", "impot"},
		{"impôt", "impot"}, // decomposed
		{"Übermaß", "Ubermaß"},
		{"résumé", "resume"},
		{"plain", "plain"},
		// Marks on other scripts are letters of their own words.
		{"が", "が"},
		{"が", "が"},
		{"й", "й"},
		{"ё", "ё"},
		{"計算", "計算"},
	} {
		if got := FoldLatinAccents(tc.in); got != tc.want {
			t.Errorf("FoldLatinAccents(%q) = %q, want %q", tc.in, got, tc.want)
		}
	}
}

func TestSearchUnspacedSegments(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		in   string
		want []string
	}{
		{"计算总价", []string{"计算", "算总", "总价"}},
		{"ユーザー登録", []string{"ユー", "ーザ", "ザー", "ー登", "登録"}},
		{"사용자조회", []string{"사용", "용자", "자조", "조회"}},
		{"算", []string{"算"}},
		{"get计算", []string{"计算"}},
		{"получить", nil},
		{"plain", nil},
		// A prolonged sound mark does not start a run.
		{"ーa", nil},
	} {
		if got := searchUnspacedSegments(tc.in); !slices.Equal(got, tc.want) {
			t.Errorf("searchUnspacedSegments(%q) = %q, want %q", tc.in, got, tc.want)
		}
	}
}

func TestBuildSearchQueryAcceptsEveryScript(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		query string
		want  []string
	}{
		{"计算总价", []string{"计算总价", "计算", "总价"}},
		{"получить пользователя", []string{"получить", "пользователя"}},
		{"사용자 조회", []string{"사용자", "조회"}},
		{"f", []string{"f"}},
		// A typed accent is kept; the accent-free spelling is not added.
		{"impôt", []string{"impôt"}},
	} {
		q := buildSearchQuery(tc.query)
		for _, term := range tc.want {
			if !q.termSet[term] {
				t.Errorf("buildSearchQuery(%q) terms %q lack %q", tc.query, q.terms, term)
			}
		}
	}
	if q := buildSearchQuery("impôt"); q.termSet["impot"] {
		t.Errorf("a typed accent was folded away: %q", q.terms)
	}
	// One-letter words count only when nothing longer does.
	if q := buildSearchQuery("parse a config"); q.termSet["a"] {
		t.Errorf("a one-letter word became a term beside longer ones: %q", q.terms)
	}
	// ASCII queries keep their terms.
	for _, query := range []string{"parse config file", "readFile", "MAX_SIZE limit", "login flow"} {
		if q := buildSearchQuery(query); len(q.terms) == 0 {
			t.Errorf("buildSearchQuery(%q) has no terms", query)
		}
	}
}

func TestSearchMatcherFoldsAccentsInText(t *testing.T) {
	t.Parallel()
	matcher := newSearchTermMatcher([]string{"impot", "revenu", "absent"})
	got := matcher.match("def impôt(revenu):")
	if !got[0] || !got[1] || got[2] {
		t.Fatalf("match = %v, want [true true false]", got)
	}
	if !textMatchesSearchQuery(buildSearchQuery("impot"), "Calcule l'impôt") {
		t.Fatal("textMatchesSearchQuery did not fold the text")
	}
	// A typed accent does not match the accent-free text.
	if got := newSearchTermMatcher([]string{"impôt"}).match("def impot():"); got[0] {
		t.Fatal("a typed accent matched text without it")
	}
}

func TestSearchQueryNamedPaths(t *testing.T) {
	t.Parallel()
	query := "what does billing.py do in pkg.util.strings, and SegmentInfos.replace() or v1.2 or e.g."
	files, modules := searchQueryNamedPaths(searchQueryWordPattern.FindAllString(query, -1), dottedCallMentionsIn(query))
	if !slices.Equal(files, []string{"billing.py"}) {
		t.Errorf("files = %q", files)
	}
	// Dotted words are module paths only by shape; a file must still match.
	// A call names a member, not a module.
	if !slices.Contains(modules, "pkg/util/strings") || slices.Contains(modules, "v1/2") || slices.Contains(modules, "segmentinfos/replace") {
		t.Errorf("modules = %q", modules)
	}
	q := searchQuery{namedFiles: files, namedModules: modules}
	for path, want := range map[string]bool{
		"app/billing.py":               true,
		"billing.py":                   true,
		"app/billing.pyc":              false,
		"app/sub_billing.py":           false,
		"pkg/util/strings.py":          true,
		"src/pkg/util/strings.py":      true,
		"pkg/util/strings/__init__.py": true,
		"pkg/util/strings_test.py":     false,
		"segmentinfos/replace.java":    false,
	} {
		if got := searchQueryNamesPath(q, strings.ToLower(path)); got != want {
			t.Errorf("searchQueryNamesPath(%q) = %v, want %v", path, got, want)
		}
	}
}

func TestSearchAccentTolerantPatternsSpellEveryAccent(t *testing.T) {
	t.Parallel()
	patterns, _ := searchAccentTolerantPatterns(buildSearchQuery("impot"))
	if len(patterns) == 0 || !strings.Contains(patterns[0], "ô") || !strings.Contains(patterns[0], "Ô") {
		t.Fatalf("patterns = %q", patterns)
	}
	// Every accented spelling starts with one of the scanned prefixes.
	for _, spelling := range []string{"ô", "Ô", "o\u0302", "ǰ", "ṩ", "\u212a"} {
		found := false
		for _, prefix := range searchLatinAccentPrefixes() {
			found = found || strings.Contains(spelling, prefix)
		}
		if !found {
			t.Errorf("no prefix of %q in %q", spelling, searchLatinAccentPrefixes())
		}
	}
	// A letter without accented forms still matches in either case.
	if patterns, _ := searchAccentTolerantPatterns(buildSearchQuery("qualite")); len(patterns) == 0 || !strings.HasPrefix(patterns[0], "(q|Q)") {
		t.Errorf("patterns = %q", patterns)
	}
}

func TestStoreContextTokensKeepWordsBeforeSegments(t *testing.T) {
	t.Parallel()
	tokens := storeContextTokens("请修复在加载用户配置文件时发生的空指针异常问题 loadUserConfig")
	if !slices.Contains(tokens, "loaduserconfig") || len(tokens) > 16 {
		t.Fatalf("tokens = %q", tokens)
	}
	if !slices.Contains(tokens, "加载") {
		t.Fatalf("segments missing: %q", tokens)
	}
	// ASCII tasks keep their tokens.
	if got := storeContextTokens("render the widget name"); !slices.Equal(got, []string{"render", "widget", "name"}) {
		t.Fatalf("tokens = %q", got)
	}
}

func TestSearchAccentedFilesKeepsTextAndAttributeBinaryOnly(t *testing.T) {
	repo := t.TempDir()
	initRepo(t, repo)
	writeFile(t, repo, ".gitattributes", "diff.py -diff\n")
	writeFile(t, repo, "tax.py", "def impôt():\n    return 1\n")
	writeFile(t, repo, "diff.py", "def taxé():\n    return 2\n")
	writeFile(t, repo, "image.bin", "\x00\x01impôt\x00")
	writeFile(t, repo, "plain.py", "def plain():\n    return 3\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "accents")
	paths := []string{".gitattributes", "diff.py", "image.bin", "plain.py", "tax.py"}
	for _, treeish := range []string{"HEAD", ""} {
		got, err := searchAccentedFiles(t.Context(), repo, treeish, paths)
		if err != nil {
			t.Fatal(err)
		}
		slices.Sort(got)
		if !slices.Equal(got, []string{"diff.py", "tax.py"}) {
			t.Errorf("treeish %q: accented files = %q, want diff.py and tax.py", treeish, got)
		}
	}
}

func TestSearchAccentFoldTermsSkipOneLetterTerms(t *testing.T) {
	t.Parallel()
	if terms := searchAccentFoldTerms(buildSearchQuery("x")); len(terms) != 0 {
		t.Errorf("one-letter query folds %q", terms)
	}
	if terms := searchAccentFoldTerms(buildSearchQuery("pi")); !slices.Equal(terms, []string{"pi"}) {
		t.Errorf("pi folds %q", terms)
	}
}
