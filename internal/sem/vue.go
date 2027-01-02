package sem

import (
	"path/filepath"
	"regexp"
	"strings"
)

// Vue single-file components (.vue) are parsed through their script blocks.
// The <script> and <script setup> bodies are ordinary JavaScript or TypeScript,
// so the file is parsed under that dialect's grammar, exactly like a .js/.ts
// file, but against a view in which every byte outside those bodies (the
// template, styles and custom blocks) is blanked to a space. Newlines are kept,
// so every line, column and byte offset in the view is the same as in the file
// and no position needs remapping. The language label stays "Vue", mirroring
// how Flow JavaScript keeps its "JavaScript" label under the TSX grammar.

// vueScriptView is a .vue file reduced to its script bodies.
type vueScriptView struct {
	// content has the source's exact length; only script bodies survive.
	content string
	// dialect is "js", "jsx", "ts" or "tsx".
	dialect     string
	unsupported bool // non-empty inline script with an unknown language
}

// vueScriptViewOf returns the script view of a single-file component. It
// reports false when the file has no non-blank script body, or when a script
// declares a lang the provider does not parse (coffee, livescript), in which
// case the caller keeps the inventory-only extraction.
func vueScriptViewOf(content string) (vueScriptView, bool) {
	blocks := vueBlocks(content, "script")
	dialect := ""
	hasBody := false
	for _, block := range blocks {
		if strings.TrimSpace(content[block.bodyStart:block.bodyEnd]) == "" {
			continue
		}
		lang := "js"
		if match := vueLangAttrRe.FindStringSubmatch(block.attrs); match != nil {
			lang = strings.ToLower(match[1])
		}
		switch lang {
		case "js", "javascript", "jsx", "ts", "typescript", "tsx":
		default:
			return vueScriptView{unsupported: true}, false
		}
		dialect = vueMergeDialect(dialect, lang)
		hasBody = true
	}
	if !hasBody {
		return vueScriptView{}, false
	}
	masked := []byte(content)
	keep := make([]bool, len(masked))
	for _, block := range blocks {
		for i := block.bodyStart; i < block.bodyEnd; i++ {
			keep[i] = true
		}
	}
	for i, ch := range masked {
		if !keep[i] && ch != '\n' && ch != '\r' {
			masked[i] = ' '
		}
	}
	return vueScriptView{content: string(masked), dialect: dialect}, true
}

var vueLangAttrRe = regexp.MustCompile(`(?i)(?:^|\s)lang\s*=\s*["']?([^"'\s>/]+)`)

// vueMergeDialect combines the dialects of a file's script blocks. A component
// may pair <script lang="ts"> with <script setup lang="ts">; mixed blocks parse
// under the grammar that accepts both, TSX being the superset.
func vueMergeDialect(current, lang string) string {
	switch lang {
	case "javascript":
		lang = "js"
	case "typescript":
		lang = "ts"
	}
	if current == "" || current == lang {
		return lang
	}
	typed := current == "ts" || current == "tsx" || lang == "ts" || lang == "tsx"
	jsx := current == "tsx" || current == "jsx" || lang == "tsx" || lang == "jsx"
	switch {
	case typed && jsx:
		return "tsx"
	case typed:
		return "ts"
	case jsx:
		return "jsx"
	}
	return "js"
}

type vueBlock struct {
	attrs              string
	bodyStart, bodyEnd int
}

// VueTemplateBody returns the body of the top-level template. Its byte range
// excludes neighboring scripts even when the blocks share a single line.
func VueTemplateBody(content string) string {
	blocks := vueBlocks(content, "template")
	if len(blocks) == 0 {
		return ""
	}
	return content[blocks[0].bodyStart:blocks[0].bodyEnd]
}

// vueBlocks walks the outer blocks of a Vue SFC, skipping comments and
// preserving the attributes of self-closing blocks such as <script src="…"/>.
func vueBlocks(content, wanted string) []vueBlock {
	var blocks []vueBlock
	lower := asciiLower(content)
	for i := 0; i < len(content); {
		lt := strings.IndexByte(content[i:], '<')
		if lt < 0 {
			break
		}
		i += lt
		if strings.HasPrefix(content[i:], "<!--") {
			i = vueCommentEnd(content, i)
			continue
		}
		name, attrs, tagEnd, selfClosing, ok := vueOpenTag(content, i)
		if !ok {
			i++
			continue
		}
		bodyEnd, next := tagEnd, tagEnd
		if !selfClosing {
			bodyEnd, next = vueBlockEnd(content, lower, name, tagEnd)
		}
		if name == wanted {
			blocks = append(blocks, vueBlock{attrs: attrs, bodyStart: tagEnd, bodyEnd: bodyEnd})
		}
		i = next
	}
	return blocks
}

func vueCommentEnd(content string, start int) int {
	if end := strings.Index(content[start+4:], "-->"); end >= 0 {
		return start + 4 + end + 3
	}
	return len(content)
}

// vueOpenTag parses the opening tag at content[at] ('<'). It returns the
// lowercased tag name, the raw attribute text, the index just past '>', and
// whether the tag closes itself. Quoted attribute values may contain '>'.
func vueOpenTag(content string, at int) (name, attrs string, end int, selfClosing, ok bool) {
	i := at + 1
	start := i
	for i < len(content) && (isASCIILetter(content[i]) || (i > start && (isASCIIDigit(content[i]) || content[i] == '-'))) {
		i++
	}
	if i == start || !vueTagNameEnds(content, i) {
		return "", "", 0, false, false
	}
	name = strings.ToLower(content[start:i])
	attrStart := i
	var quote byte
	for ; i < len(content); i++ {
		ch := content[i]
		switch {
		case quote != 0:
			if ch == quote {
				quote = 0
			}
		case ch == '"' || ch == '\'':
			quote = ch
		case ch == '<':
			return "", "", 0, false, false
		case ch == '>':
			attrs = content[attrStart:i]
			return name, attrs, i + 1, strings.HasSuffix(strings.TrimSpace(attrs), "/"), true
		}
	}
	return "", "", 0, false, false
}

// Only native spellings enter RCDATA or raw text. A component such as
// <Title> can still have normal children. Neither comments nor tag-like
// strings in the text can open a new block or end an enclosing template.
func vueRawText(name string) bool {
	switch name {
	case "textarea", "title", "script", "style", "iframe", "noscript", "xmp", "noembed", "noframes":
		return true
	}
	return false
}

func vueRawTextEnd(text, name string, start int) int {
	for {
		offset := strings.Index(text[start:], "</")
		if offset < 0 {
			return len(text)
		}
		start += offset + 2
		end := start + len(name)
		if end <= len(text) && strings.EqualFold(text[start:end], name) && vueTagNameEnds(text, end) {
			if gt := strings.IndexByte(text[end:], '>'); gt >= 0 {
				return end + gt + 1
			}
			return len(text)
		}
	}
}

// vueBlockEnd returns the start and end of the closing tag for a top-level
// block named name whose opening tag ends at from. Same-name tags nest (a
// <template> holds <template v-slot> children); raw-text blocks like <style>
// have no nested tags of their own name.
func vueBlockEnd(content, lower, name string, from int) (int, int) {
	depth := 1
	closing := "</" + name
	delimiters := "<"
	if name == "template" {
		delimiters = "<{"
	}
	for i := from; i < len(content); {
		next := strings.IndexAny(content[i:], delimiters)
		if next < 0 {
			break
		}
		i += next
		switch {
		case strings.HasPrefix(content[i:], "{{"):
			// Tag-like text in interpolation expressions is not markup.
			end := strings.Index(content[i+2:], "}}")
			if end < 0 {
				// An unmatched opener is plain text. No later opener can
				// close either, so scan only for tags in the remaining text.
				delimiters = "<"
				i += 2
				continue
			}
			i += end + 4
		case content[i] == '{':
			i++
		case name == "template" && strings.HasPrefix(content[i:], "<!--"):
			i = vueCommentEnd(content, i)
		case strings.HasPrefix(lower[i:], closing) && vueTagNameEnds(lower, i+len(closing)):
			depth--
			gt := strings.IndexByte(content[i:], '>')
			if gt < 0 {
				return len(content), len(content)
			}
			if depth == 0 {
				return i, i + gt + 1
			}
			i += gt + 1
		case name != "script" && name != "style":
			// Consume the whole opening tag, including quoted attributes.
			tag, _, end, selfClosing, ok := vueOpenTag(content, i)
			if !ok {
				i++
				continue
			}
			if tag == name && !selfClosing {
				depth++
			} else if name == "template" && !selfClosing && vueRawText(content[i+1:i+1+len(tag)]) {
				end = vueRawTextEnd(content, tag, end)
			}
			i = end
		default:
			i++
		}
	}
	return len(content), len(content)
}

// asciiLower lowercases ASCII letters only, so the result keeps the input's
// byte length and every offset into it is an offset into the input. Tag names
// are ASCII, and strings.ToLower is not length-preserving: `İ`, the Kelvin
// sign and invalid UTF-8 bytes change size, which shifted block boundaries
// and could slice past the end of the copy.
func asciiLower(s string) string {
	lower := []byte(s)
	for i, ch := range lower {
		if ch >= 'A' && ch <= 'Z' {
			lower[i] = ch + ('a' - 'A')
		}
	}
	return string(lower)
}

func vueTagNameEnds(lower string, at int) bool {
	if at >= len(lower) {
		return true
	}
	ch := lower[at]
	return ch == '>' || ch == '/' || ch == ' ' || ch == '\t' || ch == '\n' || ch == '\r'
}

func isASCIILetter(ch byte) bool { return (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') }
func isASCIIDigit(ch byte) bool  { return ch >= '0' && ch <= '9' }

// isVuePath reports whether path is a single-file component.
func isVuePath(path string) bool {
	return strings.EqualFold(filepath.Ext(path), ".vue")
}

// scriptAnalysisLanguage is the language whose relation rules apply to a
// symbol or file. A Vue component's script is analysed as TypeScript, the
// superset its JavaScript and TypeScript dialects share; every other language
// is itself.
func scriptAnalysisLanguage(language string) string {
	if language == "Vue" {
		return "TypeScript"
	}
	return language
}

// jsImporterExtension reports whether a file with this extension imports
// JavaScript modules: JS/TS sources and Vue components, whose script view is
// one. It is deliberately not jsLikeExtension, which also gates framework
// passes (Express, NestJS) that components never take part in.
func jsImporterExtension(ext string) bool {
	return jsLikeExtension(ext) || strings.EqualFold(ext, ".vue")
}
