package sem

import "testing"

func TestIgnoreCandidatePrefilterMatchesRegexp(t *testing.T) {
	rules := append([]ignoreRule(nil), builtinSecretIgnoreRules...)
	for _, pattern := range []string{"abc*", "abc?", "abc]", "abcé", "abc", "ABC", "**/*.yaml"} {
		rule, ok := parseIgnoreRule(pattern, false, ignoreOrigin{})
		if !ok {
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
		rule, ok := parseIgnoreRule(test.pattern, false, ignoreOrigin{})
		if !ok {
			t.Fatalf("invalid pattern %q", test.pattern)
		}
		if got := rule.matchKind(test.path, test.isDir); got != test.want {
			t.Fatalf("%+v: got %v", test, got)
		}
	}
}
