package agentsetup

import (
	"strings"
	"testing"
	"time"
)

// TestScanMarkdownCodeClassifiesLines pins the CommonMark rules the managed-marker search relies
// on. Each want letter is one line: T text, C code, O inside a fence that is never closed.
func TestScanMarkdownCodeClassifiesLines(t *testing.T) {
	tests := []struct {
		name    string
		content string
		want    string
	}{
		{"backtick fence", "a\n```\nx\n```\nb\n", "TCCCT"},
		{"tilde fence", "a\n~~~\nx\n~~~\nb\n", "TCCCT"},
		{"info string", "```md title\nx\n```\nb\n", "CCCT"},
		{"backtick in backtick info is not a fence", "```a`b\nx\n", "TT"},
		{"backtick in tilde info is a fence", "~~~a`b\nx\n~~~\n", "CCC"},
		{"longer opening run needs as long a close", "````\n```\nx\n````\nb\n", "CCCCT"},
		{"longer close is fine", "```\nx\n`````\nb\n", "CCCT"},
		{"other character does not close", "```\n~~~\n```\nb\n", "CCCT"},
		{"close with trailing text does not close", "```\n``` x\n```\nb\n", "CCCT"},
		{"close with trailing spaces closes", "```\nx\n```  \nb\n", "CCCT"},
		{"three spaces of indent open and close", "   ```\nx\n   ```\nb\n", "CCCT"},
		{"four spaces of indent is indented code", "    ```\nb\n", "CT"},
		{"close indented four does not close", "```\n    ```\n```\nb\n", "CCCT"},
		{"two-character run is not a fence", "``\nx\n", "TT"},
		{"unclosed fence runs to end of file", "a\n```\nx\ny\n", "TOOO"},
		{"indented code after a blank line", "a\n\n    x\nb\n", "TTCT"},
		{"indented code at the start", "    x\n", "C"},
		{"indented code cannot interrupt a paragraph", "a\n    x\n", "TT"},
		{"tab is four columns", "a\n\n\tx\n", "TTC"},
		{"space then tab is four columns", "a\n\n  \tx\n", "TTC"},
		{"heading ends a paragraph", "# h\n    x\n", "TC"},
		{"crlf line endings", "a\r\n```\r\nx\r\n```\r\nb\r\n", "TCCCT"},
		{"byte-order mark before a fence", "\xef\xbb\xbf```\nx\n```\nb\n", "CCCT"},
		{"no trailing newline", "```\nx\n```", "CCC"},
		{"fence in a bullet item", "- a\n  ```\n  x\n  ```\nb\n", "TCCCT"},
		{"fence opening a bullet item", "- ```\n  x\n  ```\n", "CCC"},
		{"fence in an ordered item with wide marker", "10. a\n\n    ```\n    x\n    ```\nb\n", "TTCCCT"},
		{"fence ends with its list item", "- a\n  ```\n  x\nb\n", "TCCT"},
		{"nested list fence", "- a\n  - b\n    ```\n    x\n    ```\n", "TTCCC"},
		{"indented code inside a list item", "- a\n\n      x\n", "TTC"},
		{"lazy continuation keeps the list item", "- a\nlazy\n  ```\n  x\n  ```\n", "TTCCC"},
		{"nested fences: inner run is content", "````\n```\nx\n```\n````\nb\n", "CCCCCT"},
		{"html comment hides a fence", "<!--\n```\n-->\nb\n", "TTTT"},
		{"one-line comment opens nothing", "<!-- x -->\n```\nx\n```\n", "TCCC"},
		{"thematic break is not a list", "* * *\n    x\n", "TC"},
		{"block quote is text", "> ```\n> x\n", "TT"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			lines := scanMarkdownCode([]byte(tt.content))
			var got strings.Builder
			for _, line := range lines {
				got.WriteByte("TCO"[line.kind])
			}
			if got.String() != tt.want {
				t.Fatalf("scanMarkdownCode(%q) = %s, want %s", tt.content, got.String(), tt.want)
			}
		})
	}
}

func TestScanMarkdownCodeOffsetsCoverTheContent(t *testing.T) {
	content := "\xef\xbb\xbfa\r\n```\nx\n"
	lines := scanMarkdownCode([]byte(content))
	want := [][2]int{{0, 5}, {6, 9}, {10, 11}}
	if len(lines) != len(want) {
		t.Fatalf("got %d lines, want %d", len(lines), len(want))
	}
	for i, line := range lines {
		if line.start != want[i][0] || line.end != want[i][1] {
			t.Fatalf("line %d spans %d-%d, want %d-%d", i, line.start, line.end, want[i][0], want[i][1])
		}
	}
	if lines[2].fence != 1 || lines[2].kind != mdOpenFence {
		t.Fatalf("open fence line not attributed to its opener: %+v", lines[2])
	}
}

// TestScanMarkdownCodeBoundsListNesting: a line of a million nested list markers is a 2 MiB file
// setup accepts. Every list item opened on a line rescans the rest of it, so the nesting bound is
// what keeps the scan linear; without it this line takes about a trillion steps.
func TestScanMarkdownCodeBoundsListNesting(t *testing.T) {
	content := []byte(strings.Repeat("- ", 1<<20) + "x\n" + "```\n" + agentPointerBegin + "\n```\n")
	done := make(chan []mdLine, 1)
	go func() { done <- scanMarkdownCode(content) }()
	select {
	case lines := <-done:
		if got := len(lines); got != 4 || lines[0].kind != mdText || lines[2].kind != mdCode {
			t.Fatalf("unexpected classification of %d lines: %+v", got, lines)
		}
	case <-time.After(20 * time.Second):
		t.Fatal("scanning deeply nested list markers did not finish: the nesting bound is missing")
	}
}
