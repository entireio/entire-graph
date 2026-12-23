package sem

import (
	"strings"
	"unicode/utf8"
)

// Git permits arbitrary non-NUL path bytes. JSON replaces malformed UTF-8,
// which can merge two distinct paths before the companion resolves calls.
// Reserve NUL inside this private transport only. Keep valid Unicode, path
// separators, extensions and compound ID delimiters unchanged. The leading
// high rune keeps escaped 0xff after valid names in lexical comparisons.
const opaqueByteMarker = "\U0010ffff\x00"

func rustWirePath(s string) string {
	if utf8.ValidString(s) {
		return s
	}
	var b strings.Builder
	for len(s) != 0 {
		r, n := utf8.DecodeRuneInString(s)
		if r == utf8.RuneError && n == 1 {
			b.WriteString(opaqueByteMarker)
			b.WriteRune(rune(s[0]))
		} else {
			b.WriteString(s[:n])
		}
		s = s[n:]
	}
	return b.String()
}

func rustHostPath(s string) string {
	if !strings.Contains(s, opaqueByteMarker) {
		return s
	}
	var b strings.Builder
	for {
		before, after, ok := strings.Cut(s, opaqueByteMarker)
		b.WriteString(before)
		if !ok {
			return b.String()
		}
		r, n := utf8.DecodeRuneInString(after)
		if r < 0x80 || r > 0xff {
			b.WriteString(opaqueByteMarker)
			s = after
			continue
		}
		b.WriteByte(byte(r))
		s = after[n:]
	}
}

func mapRustSymbolPaths(s *SymbolRecord, convert func(string) string) {
	s.FilePath = convert(s.FilePath)
	s.ID = convert(s.ID)
	s.ContainerID = convert(s.ContainerID)
}
