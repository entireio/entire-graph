package sem

import (
	"slices"
	"strings"
	"testing"
)

func TestIgnoreCandidatePrefilterMatchesRegexp(t *testing.T) {
	rules := append([]ignoreRule(nil), builtinSecretIgnoreRules...)
	for _, pattern := range []string{"abc*", "abc?", "abc]", "abcé", "abc", "ABC", "**/*.yaml"} {
		rule, err := parseIgnoreRule(pattern, false, ignoreOrigin{})
		if err != nil || rule.expression == nil {
			t.Fatalf("invalid pattern %q", pattern)
		}
		rules = append(rules, rule)
	}
	for _, rule := range rules {
		for _, path := range []string{
			"", "abc", "abC", "ABC", "abc]", "abcé", "abc\xff",
			"credentials", "CREDENTIALS", "credentialſ", ".env", ".ENV", ".env.local",
			"secrets/local.yml", "x/secrets/local.YAML", "sample.key", "x.pkcs12",
		} {
			if got, want := rule.matchesCandidate(path), rule.expression.MatchString(path); got != want {
				t.Fatalf("rule %q path %q: match = %v, want %v", rule.pattern, path, got, want)
			}
		}
	}
}

func TestIgnoreSegmentPrecedence(t *testing.T) {
	tests := []struct {
		pattern string
		path    string
		isDir   bool
		want    ignoreMatchKind
	}{
		// The file's own name decides before an ancestor's, as in Git, where
		// `*` then `!*/` still ignores dir/file.txt.
		{"src", "src/src", false, ignoreSelfMatch},
		{"src", "src/other", false, ignoreAncestorMatch},
		{"src/", "other/src", false, ignoreNoMatch},
		{"src/", "other/src", true, ignoreSelfMatch},
		{"src/", "other/src/file", false, ignoreAncestorMatch},
		{"src/**", "src/src/file", false, ignoreSelfMatch},
		{"src/**/", "src/src/file", false, ignoreAncestorMatch},
		{"/src/file", "src/file/child", false, ignoreAncestorMatch},
	}
	for _, test := range tests {
		rule, err := parseIgnoreRule(test.pattern, false, ignoreOrigin{})
		if err != nil || rule.expression == nil {
			t.Fatalf("invalid pattern %q", test.pattern)
		}
		if got := rule.matchKind(test.path, test.isDir); got != test.want {
			t.Fatalf("%+v: got %v", test, got)
		}
	}
}

func TestIgnorePatternFailureKeepsOtherRules(t *testing.T) {
	for _, origin := range []ignoreOrigin{
		repoIgnoreOrigin(".gitignore"), repoIgnoreOrigin("pkg/.gitignore"), localIgnoreOrigin(".git/info/exclude"), graphIgnoreOrigin(), callerIgnoreOrigin("explicit.ignore"),
	} {
		t.Run(origin.label, func(t *testing.T) {
			budget := &ignoreRuleBudget{remaining: 2}
			m, err := loadNestedIgnoreMatcher("before.go\n# comment\n[\xff\nafter.go\n[\xfe", budget, origin)
			if err != nil {
				t.Fatal(err)
			}
			if len(m.badPatterns) != 1 || m.badPatterns[0].file != origin.label ||
				m.badPatterns[0].count != 2 || !slices.Equal(m.badPatterns[0].lines, []int{3, 5}) {
				t.Fatalf("pattern failures = %+v", m.badPatterns)
			}
			if budget.remaining != 0 || m.parsedRuleCount != 2 ||
				!m.Ignored("before.go", false) || !m.Ignored("after.go", false) || m.Ignored("keep.go", false) {
				t.Fatalf("invalid rule changed matching or consumed the rule budget: %+v", m.rules)
			}
		})
	}
}

func FuzzIgnoreFileBytes(f *testing.F) {
	for _, seed := range []string{"[\xff", "before\n[\xff\nafter", "\xef\xbb\xbf[a-z]\r\n", "!**/[\\", "[z-a]", "[!.-0]", "\x00\xfe\xff"} {
		f.Add([]byte(seed))
	}
	f.Fuzz(func(t *testing.T, data []byte) {
		for _, origin := range []ignoreOrigin{repoIgnoreOrigin(".gitignore"), graphIgnoreOrigin()} {
			var m ignoreMatcher
			// Encoding and resource limits can reject a file. Every rule
			// retained before the rejection must still be safe to evaluate.
			_ = m.loadContent(string(data), false, origin)
			for _, rule := range m.rules {
				if rule.expression == nil {
					t.Fatal("retained a rule without a compiled expression")
				}
			}
			m.Ignored("dir/file.go", false)
			m.MayIncludeDescendant("dir")
		}
	})
}

func TestIgnorePolicyWarningBounds(t *testing.T) {
	var m ignoreMatcher
	if err := m.loadContent(strings.Repeat("[\xff\n", 40), false, repoIgnoreOrigin(".gitignore")); err != nil {
		t.Fatal(err)
	}
	warnings := m.withPolicyWarnings(nil)
	if len(warnings) != 1 || !strings.Contains(warnings[0].Detail, "line 8 and 32 more") ||
		strings.Contains(warnings[0].Detail, "[") {
		t.Fatalf("unbounded or unsafe warning: %+v", warnings)
	}
	health := CompletenessReport{Health: GraphHealth{Status: "unsafe"}}
	if degradeForIgnorePolicy(&health, warnings) || health.Health.Status != "unsafe" {
		t.Fatalf("policy warning masked unsafe coverage: %+v", health)
	}
}
