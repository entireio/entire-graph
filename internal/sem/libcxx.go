package sem

import (
	"regexp"
	"strings"
)

// libc++ headers use configuration macros in place of C++ syntax. Limit
// substitutions to known spellings. The entity walker reads the original
// bytes, so the parser view must preserve every offset and line ending.
var (
	libcxxAnnotation          = regexp.MustCompile(`\b_LIBCPP_(?:(?:HIDE|EXPORTED)_FROM_ABI|CONSTEXPR(?:_SINCE_CXX[0-9]+)?|DEPRECATED_IN_CXX[0-9]+|ALWAYS_INLINE|LIFETIMEBOUND|NO_UNIQUE_ADDRESS|NODEBUG)\b`)
	libcxxNoexcept            = regexp.MustCompile(`\b_NOEXCEPT_?\b`)
	libcxxAlignmentComparison = regexp.MustCompile(`\b_LIBCPP_ALIGNOF\(\w+\)\s*>=\s*_LIBCPP_ALIGNOF\(\w+\)`)
	libcxxIteratorTag         = regexp.MustCompile(`\btypename\s+(?:std::)?\w+<\w+>::(?:template\s+)?\w+(?:<\w+>)?\s*\(\s*\)`)
	libcxxOutputIterator      = regexp.MustCompile(`(?m)^[ \t]*_LIBCPP_REQUIRE_CPP17_OUTPUT_ITERATOR\([^;{}]*\);`)
)

func maskLibcxxOutputChecks(content string) string {
	// This assertion accepts a type (including decltype expressions), not
	// just values. Leave malformed or incomplete invocations for diagnostics.
	return libcxxOutputIterator.ReplaceAllStringFunc(content, func(call string) string {
		if balancedCallEnd(call, strings.IndexByte(call, '(')) != len(call)-1 {
			return call
		}
		masked := []byte(call)
		for i, b := range masked {
			if b != '\n' && b != '\r' && b != ';' {
				masked[i] = ' '
			}
		}
		return string(masked)
	})
}

func maskLibcxxLine(text string) string {
	switch strings.TrimSpace(text) {
	case "_LIBCPP_BEGIN_NAMESPACE_STD":
		return paddedReplacement(leadingWhitespace(text), "namespace std {", len(text))
	case "_LIBCPP_END_NAMESPACE_STD":
		return paddedReplacement(leadingWhitespace(text), "}", len(text))
	case "_LIBCPP_PUSH_MACROS", "_LIBCPP_POP_MACROS":
		return maskLineText(text)
	}
	if strings.Contains(text, "_LIBCPP_") {
		text = replacePatternSameLength(text, libcxxAnnotation, "")
		text = maskCPlusPlusFunctionLikeMacro(text, "_LIBCPP_NO_SANITIZE", "")
		// Parenthesize the comparison so the '>' cannot close a template.
		text = libcxxAlignmentComparison.ReplaceAllStringFunc(text, func(s string) string {
			return sameLengthReplacement("("+strings.ReplaceAll(s, "_LIBCPP_ALIGNOF", "alignof")+")", len(s))
		})
	}
	if strings.Contains(text, "_NOEXCEPT") {
		text = replacePatternSameLength(text, libcxxNoexcept, "noexcept")
	}
	// A dependent tag temporary passed as an argument is parsed as a
	// declaration when the disambiguating typename is present.
	if strings.Contains(text, "typename") {
		text = libcxxIteratorTag.ReplaceAllStringFunc(text, func(s string) string {
			return strings.Repeat(" ", len("typename")) + s[len("typename"):]
		})
	}
	return text
}
