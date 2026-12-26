package agentsetup

import (
	"bytes"
	"sort"
	"strings"
)

// mdLineKind says whether a line of an instruction file is Markdown code.
type mdLineKind uint8

const (
	// mdText is any line outside a fenced or indented code block.
	mdText mdLineKind = iota
	// mdCode is a fence line, a line inside a closed fence, or an indented code line.
	mdCode
	// mdOpenFence is a line from the opening fence of a fence that is never closed to the end
	// of the file. CommonMark makes it code, but a fence left open by mistake is
	// indistinguishable from one meant to run to the end, so callers treat it as unknown.
	mdOpenFence
)

// mdLine is one line of the scanned content. start and end are byte offsets into the content;
// end excludes the line feed. fence is the 0-based line of the opening fence for mdOpenFence.
type mdLine struct {
	start, end int
	kind       mdLineKind
	fence      int
}

// scanMarkdownCode is the one reader that decides which lines of AGENTS.md / CLAUDE.md are
// Markdown code, so a managed marker shown in a sample is never taken for the real one. It
// follows the CommonMark rules that decide code-block membership: fenced code (a run of at least
// three backticks or tildes indented at most three columns, a backtick fence's info string
// holding no backtick, closed only by a run of the same character at least as long with nothing
// after it but whitespace, or by the end of its list item, or by the end of the file), indented
// code (four columns, which cannot interrupt a paragraph), tab stops of four columns, list items
// (whose content may hold fences of its own), HTML comment blocks (whose content is not code
// and opens no fence), CRLF line endings and a leading byte-order mark. Block quotes and other
// HTML blocks are read as paragraph text.
func scanMarkdownCode(content []byte) []mdLine {
	var (
		lines      []mdLine
		containers []int // content indent of each open list item, relative to its parent
		paragraph  bool  // the previous line was paragraph text a lazy line may continue
		fence      *mdFence
		comment    = -1 // container depth of an open HTML comment block, or -1
	)
	for start := 0; start < len(content); {
		end := bytes.IndexByte(content[start:], '\n')
		next := len(content)
		if end < 0 {
			end = len(content)
		} else {
			end += start
			next = end + 1
		}
		raw := content[start:end]
		if start == 0 {
			raw = bytes.TrimPrefix(raw, []byte("\xef\xbb\xbf"))
		}
		raw = bytes.TrimSuffix(raw, []byte("\r"))
		line := mdLine{start: start, end: end, kind: mdText}
		s := expandMarkdownTabs(raw)
		blank := strings.TrimSpace(s) == ""

		pos, matched := 0, 0
		for matched < len(containers) {
			if blank {
				matched++
				continue
			}
			if leadingSpaces(s[pos:]) < containers[matched] {
				break
			}
			pos += containers[matched]
			matched++
		}

		switch {
		case fence != nil && fence.depth <= matched:
			line.kind = mdCode
			if closesFence(s[pos:], fence) {
				fence = nil
			}
			lines = append(lines, line)
			start = next
			continue
		case fence != nil:
			// The list item holding the fence ended, and the fence with it.
			fence, paragraph = nil, false
			containers = containers[:matched]
		case comment >= 0 && comment <= matched:
			if strings.Contains(s[pos:], "-->") {
				comment = -1
			}
			lines = append(lines, line)
			start = next
			continue
		case comment >= 0:
			comment, paragraph = -1, false
			containers = containers[:matched]
		}

		if matched < len(containers) {
			if paragraph && !blank && !startsMarkdownBlock(s[pos:]) {
				// A lazy continuation line keeps the paragraph and its list items open.
				lines = append(lines, line)
				start = next
				continue
			}
			containers = containers[:matched]
			paragraph = false
		}

		for {
			rest := s[pos:]
			indent := leadingSpaces(rest)
			body := rest[indent:]
			if blank {
				paragraph = false
				break
			}
			if indent >= 4 {
				if !paragraph {
					line.kind = mdCode
				}
				break
			}
			if char, width, ok := openingFence(body); ok {
				fence = &mdFence{char: char, width: width, depth: len(containers), line: len(lines)}
				line.kind, paragraph = mdCode, false
				break
			}
			if strings.HasPrefix(body, "<!--") {
				if !strings.Contains(body[len("<!--"):], "-->") {
					comment = len(containers)
				}
				paragraph = false
				break
			}
			if isThematicBreak(body) || isATXHeading(body) || (paragraph && isSetextUnderline(body)) {
				paragraph = false
				break
			}
			if width, contentIndent, ok := listItemStart(body, paragraph); ok && len(containers) < maxListNesting {
				containers = append(containers, indent+contentIndent)
				paragraph = false
				if strings.TrimSpace(body[width:]) == "" {
					break
				}
				pos += indent + contentIndent
				continue
			}
			paragraph = true
			break
		}
		lines = append(lines, line)
		start = next
	}
	if fence != nil {
		for i := fence.line; i < len(lines); i++ {
			lines[i].kind, lines[i].fence = mdOpenFence, fence.line
		}
	}
	return lines
}

// maxListNesting bounds the list items open at once. Each item opened on a line rescans the rest
// of that line, so without a bound a line of repeated "- " costs time quadratic in its length.
// A marker nested deeper than this is read as paragraph text.
const maxListNesting = 64

type mdFence struct {
	char  byte
	width int
	depth int
	line  int
}

// expandMarkdownTabs replaces each tab with the spaces up to the next four-column tab stop, so
// indentation can be measured in columns. The result is only read, never written back.
func expandMarkdownTabs(line []byte) string {
	if bytes.IndexByte(line, '\t') < 0 {
		return string(line)
	}
	var b strings.Builder
	column := 0
	for _, c := range line {
		if c == '\t' {
			for n := 4 - column%4; n > 0; n-- {
				b.WriteByte(' ')
			}
			column += 4 - column%4
			continue
		}
		b.WriteByte(c)
		column++
	}
	return b.String()
}

func leadingSpaces(s string) int {
	return len(s) - len(strings.TrimLeft(s, " "))
}

func runOf(s string, c byte) int {
	return len(s) - len(strings.TrimLeft(s, string(c)))
}

// openingFence reports a fence opener in a line with its indentation already removed.
func openingFence(body string) (byte, int, bool) {
	if body == "" || (body[0] != '`' && body[0] != '~') {
		return 0, 0, false
	}
	char := body[0]
	width := runOf(body, char)
	if width < 3 || (char == '`' && strings.Contains(body[width:], "`")) {
		return 0, 0, false
	}
	return char, width, true
}

func closesFence(rest string, fence *mdFence) bool {
	indent := leadingSpaces(rest)
	if indent > 3 {
		return false
	}
	body := rest[indent:]
	width := runOf(body, fence.char)
	return width >= fence.width && strings.TrimSpace(body[width:]) == ""
}

func isThematicBreak(body string) bool {
	if body == "" || !strings.ContainsRune("-*_", rune(body[0])) {
		return false
	}
	count := 0
	for i := 0; i < len(body); i++ {
		switch body[i] {
		case body[0]:
			count++
		case ' ':
		default:
			return false
		}
	}
	return count >= 3
}

func isATXHeading(body string) bool {
	level := runOf(body, '#')
	return level >= 1 && level <= 6 && (len(body) == level || body[level] == ' ')
}

func isSetextUnderline(body string) bool {
	trimmed := strings.TrimRight(body, " ")
	return trimmed != "" && runOf(trimmed, '=') == len(trimmed)
}

// listItemStart reports a list marker in a line with its indentation already removed: the width
// of the marker and the content indent of the item it opens, both relative to the marker. When a
// paragraph is open, only a non-empty bullet item or an ordered item numbered 1 can interrupt it.
func listItemStart(body string, paragraph bool) (int, int, bool) {
	width := 0
	switch {
	case body != "" && strings.ContainsRune("-+*", rune(body[0])):
		width = 1
	default:
		digits := len(body) - len(strings.TrimLeft(body, "0123456789"))
		if digits == 0 || digits > 9 || digits >= len(body) || (body[digits] != '.' && body[digits] != ')') {
			return 0, 0, false
		}
		if paragraph && body[:digits] != "1" {
			return 0, 0, false
		}
		width = digits + 1
	}
	after := body[width:]
	if after != "" && after[0] != ' ' {
		return 0, 0, false
	}
	if strings.TrimSpace(after) == "" {
		if paragraph {
			return 0, 0, false
		}
		return width, width + 1, true
	}
	spaces := leadingSpaces(after)
	if spaces > 4 {
		// The item's content is indented code; the item itself starts one column after its marker.
		spaces = 1
	}
	return width, width + spaces, true
}

// startsMarkdownBlock reports whether a line, read at the given container level, opens a block
// that ends a paragraph instead of continuing it lazily.
func startsMarkdownBlock(rest string) bool {
	indent := leadingSpaces(rest)
	if indent >= 4 {
		return false
	}
	body := rest[indent:]
	if _, _, ok := openingFence(body); ok {
		return true
	}
	if _, _, ok := listItemStart(body, true); ok {
		return true
	}
	return strings.HasPrefix(body, "<!--") || isThematicBreak(body) || isATXHeading(body)
}

// liveTokens returns the offsets of token in content that lie outside Markdown code, and the
// 1-based line of the first occurrence inside a fence that is never closed (0 when none).
func liveTokens(content []byte, lines []mdLine, token string) (offsets []int, openFenceLine int) {
	needle := []byte(token)
	for from := 0; ; {
		at := bytes.Index(content[from:], needle)
		if at < 0 {
			return offsets, openFenceLine
		}
		at += from
		from = at + len(needle)
		i := sort.Search(len(lines), func(i int) bool { return lines[i].end >= at })
		kind := mdText
		if i < len(lines) {
			kind = lines[i].kind
		}
		switch kind {
		case mdText:
			offsets = append(offsets, at)
		case mdOpenFence:
			if openFenceLine == 0 {
				openFenceLine = i + 1
			}
		}
	}
}

// hasLiveToken reports whether token appears in content outside Markdown code. An occurrence
// inside a fence that is never closed counts, because nothing can rule it out.
func hasLiveToken(content []byte, token string) bool {
	offsets, open := liveTokens(content, scanMarkdownCode(content), token)
	return len(offsets) > 0 || open > 0
}

// endsInOpenFence returns the 1-based line of a fence that is still open at the end of the
// file, or 0.
func endsInOpenFence(lines []mdLine) int {
	if len(lines) == 0 || lines[len(lines)-1].kind != mdOpenFence {
		return 0
	}
	return lines[len(lines)-1].fence + 1
}
