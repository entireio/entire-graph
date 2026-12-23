package sem

import (
	"sort"
	"strings"
	"unicode/utf8"
)

// Git permits arbitrary non-NUL path bytes. JSON replaces malformed UTF-8,
// which can merge two distinct paths before the companion resolves calls.
// Rust sorts paths and compound IDs as UTF-8 strings. Preserve raw byte
// order by placing an invalid byte after every string starting with the
// preceding Unicode scalar, but before the next scalar. The marker must
// therefore sort above every encoded character, even a literal MaxRune.
// NUL is reserved for this private protocol and cannot occur in Git paths.
const (
	literalMaxRune   = "\U0010ffff\x00"
	opaqueByteMarker = "\U0010ffff\x01\x00"
)

// precedingScalar returns the largest scalar whose UTF-8 encoding is less
// than s. s starts with a malformed byte, so DEL is always a lower bound.
// Skip surrogate code points to keep the search strictly monotone.
func precedingScalar(s string) rune {
	scalar := func(i int) rune {
		if i >= 0xd800 {
			i += 0x800
		}
		return rune(i)
	}
	next := sort.Search(utf8.MaxRune+1-0x800, func(i int) bool {
		return string(scalar(i)) > s
	})
	return scalar(next - 1)
}

func rustWirePath(s string) string {
	if utf8.ValidString(s) && !strings.ContainsRune(s, utf8.MaxRune) {
		return s
	}
	var b strings.Builder
	for len(s) != 0 {
		r, n := utf8.DecodeRuneInString(s)
		invalid := r == utf8.RuneError && n == 1
		if invalid {
			r = precedingScalar(s)
		}
		if r == utf8.MaxRune {
			b.WriteString(literalMaxRune)
		} else {
			b.WriteRune(r)
		}
		if invalid {
			b.WriteString(opaqueByteMarker)
			b.WriteRune(rune(s[0]))
		}
		s = s[n:]
	}
	return b.String()
}

func rustHostPath(s string) string {
	if !strings.Contains(s, "\x00") {
		return s
	}
	var b strings.Builder
	for len(s) != 0 {
		r, n := utf8.DecodeRuneInString(s)
		s = s[n:]
		if r == utf8.MaxRune {
			s = strings.TrimPrefix(s, "\x00")
		}
		if rest, ok := strings.CutPrefix(s, opaqueByteMarker); ok {
			if raw, size := utf8.DecodeRuneInString(rest); raw >= 0x80 && raw <= 0xff {
				b.WriteByte(byte(raw))
				s = rest[size:]
				continue
			}
		}
		b.WriteRune(r)
	}
	return b.String()
}

func mapRustSymbolPaths(s *SymbolRecord, convert func(string) string) {
	s.FilePath = convert(s.FilePath)
	s.ID = convert(s.ID)
	s.ContainerID = convert(s.ContainerID)
}
