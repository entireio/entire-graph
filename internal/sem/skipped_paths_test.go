package sem

import "testing"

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
