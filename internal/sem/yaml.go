package sem

import (
	"strings"
	"unicode"
)

func yamlLineKey(line string) (string, bool) {
	trimmed := strings.TrimSpace(line)
	if yamlIgnoreTrimmedLine(trimmed) || strings.HasPrefix(trimmed, "- ") {
		return "", false
	}
	colon := yamlKeyColonIndex(trimmed)
	if colon <= 0 {
		return "", false
	}
	key := strings.TrimSpace(trimmed[:colon])
	if key == "" || strings.HasPrefix(key, "{") || strings.HasPrefix(key, "[") {
		return "", false
	}
	return yamlUnquote(key), true
}

func yamlLineValue(line string) string {
	trimmed := strings.TrimSpace(line)
	colon := yamlKeyColonIndex(trimmed)
	if colon < 0 || colon+1 >= len(trimmed) {
		return ""
	}
	return yamlUnquote(strings.TrimSpace(yamlStripInlineComment(trimmed[colon+1:])))
}

func yamlKeyColonIndex(value string) int {
	var quote rune
	escaped := false
	for index, char := range value {
		if quote != 0 {
			if quote == '"' && char == '\\' && !escaped {
				escaped = true
				continue
			}
			if char == quote && !escaped {
				quote = 0
			}
			escaped = false
			continue
		}
		switch char {
		case '\'', '"':
			quote = char
		case ':':
			return index
		}
	}
	return -1
}

func yamlStripInlineComment(value string) string {
	var quote rune
	escaped := false
	for index, char := range value {
		if quote != 0 {
			if quote == '"' && char == '\\' && !escaped {
				escaped = true
				continue
			}
			if char == quote && !escaped {
				quote = 0
			}
			escaped = false
			continue
		}
		switch char {
		case '\'', '"':
			quote = char
		case '#':
			if index == 0 || unicode.IsSpace(rune(value[index-1])) {
				return strings.TrimSpace(value[:index])
			}
		}
	}
	return strings.TrimSpace(value)
}

func yamlUnquote(value string) string {
	value = strings.TrimSpace(value)
	if len(value) >= 2 {
		first := value[0]
		last := value[len(value)-1]
		if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
			return value[1 : len(value)-1]
		}
	}
	return value
}

func yamlIndent(line string) int {
	count := 0
	for _, char := range line {
		switch char {
		case ' ':
			count++
		case '\t':
			count += 2
		default:
			return count
		}
	}
	return count
}

func yamlIgnoreLine(line string) bool {
	return yamlIgnoreTrimmedLine(strings.TrimSpace(line))
}

func yamlIgnoreTrimmedLine(line string) bool {
	return line == "" || strings.HasPrefix(line, "#") || line == "---" || line == "..."
}
