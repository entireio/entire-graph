package sem

import (
	"bytes"
	"fmt"
	"strings"
	"unicode/utf16"
	"unicode/utf8"
)

// sourceByteOrderMarks are fixed strings Git grep can find in every source
// DecodeSource decodes by its byte-order mark (UTF-16 and UTF-32, either byte
// order), whose terms Git cannot match in the raw bytes.
var sourceByteOrderMarks = []string{"\xff\xfe", "\xfe\xff"}

// byteOrderMarkScanHook runs before every Git scan for byte-order marks. It is
// nil in production; tests set it to prove a warm query starts none.
var byteOrderMarkScanHook func()

// hasSourceByteOrderMark reports whether content starts with a byte-order
// mark DecodeSource decodes by.
func hasSourceByteOrderMark(content string) bool {
	return strings.HasPrefix(content, "\xff\xfe") || strings.HasPrefix(content, "\xfe\xff") ||
		strings.HasPrefix(content, "\x00\x00\xfe\xff")
}

// byteOrderMarkCoverage splits corpus by what snapshot, whose cache recorded
// FileRecord.ByteOrderMarked, says about byte-order marks: marked lists the
// files recorded as starting with one, and unrecorded the corpus paths it
// cannot vouch for -- those without a file record (an unsupported language, a
// build constraint) and those skipped as too large, whose bytes it may not
// have seen. A query scans only the unrecorded paths.
func byteOrderMarkCoverage(snapshot ProviderSnapshot, corpus []string) (marked, unrecorded []string) {
	recorded := make(map[string]bool, len(snapshot.Files))
	for _, file := range snapshot.Files {
		recorded[file.Path] = true
		if file.ByteOrderMarked {
			marked = append(marked, file.Path)
		}
	}
	for _, failure := range snapshot.Header.PartialFailures {
		if failure.Code == "E_FILE_TOO_LARGE" {
			delete(recorded, failure.FilePath)
		}
	}
	for _, path := range corpus {
		if !recorded[path] {
			unrecorded = append(unrecorded, path)
		}
	}
	return marked, unrecorded
}

// DecodeSource applies the Rust core's source-decoding rule
// (rust/graph-core/src/encoding.rs) to text the host displays, so a quoted
// body reads as the symbols parsed from it. Both sides run the cases in
// testdata/source_encodings.json.
//
// It returns data itself for content shown as is: UTF-8, and damaged UTF-8
// whose multi-byte characters outnumber its invalid bytes. A UTF-16 or UTF-32 file with a byte-order mark, and any
// other non-UTF-8 file without NUL bytes, is decoded (the latter as
// Windows-1252). The error names why anything else cannot be decoded.
func DecodeSource(data []byte) ([]byte, error) {
	switch {
	case bytes.HasPrefix(data, []byte{0xFF, 0xFE, 0, 0}):
		return decodeUTF32(data[4:], false, "UTF-32LE")
	case bytes.HasPrefix(data, []byte{0, 0, 0xFE, 0xFF}):
		return decodeUTF32(data[4:], true, "UTF-32BE")
	case bytes.HasPrefix(data, []byte{0xFF, 0xFE}):
		return decodeUTF16(data[2:], false, "UTF-16LE")
	case bytes.HasPrefix(data, []byte{0xFE, 0xFF}):
		return decodeUTF16(data[2:], true, "UTF-16BE")
	}
	if utf8.Valid(data) || mostlyUTF8(data) {
		return data, nil
	}
	if bytes.IndexByte(data, 0) >= 0 {
		return nil, fmt.Errorf("source is not UTF-8 and contains NUL bytes; UTF-16 and UTF-32 are decoded only with a byte-order mark")
	}
	return decodeWindows1252(data)
}

// mostlyUTF8 reports whether data's well-formed multi-byte UTF-8 characters
// outnumber its invalid bytes, which marks damaged UTF-8 rather than another
// encoding. A stray valid sequence in Windows-1252 text (`é…”` is E9 85 94)
// does not.
func mostlyUTF8(data []byte) bool {
	multibyte, invalid := 0, 0
	for len(data) > 0 {
		// An invalid byte decodes with size 1; a real U+FFFD has size 3.
		_, size := utf8.DecodeRune(data)
		if size > 1 {
			multibyte++
		} else if data[0] >= utf8.RuneSelf {
			invalid++
		}
		data = data[size:]
	}
	return multibyte > invalid
}

func decodeUTF16(data []byte, bigEndian bool, name string) ([]byte, error) {
	if len(data)%2 != 0 {
		return nil, fmt.Errorf("%s source has an odd number of bytes", name)
	}
	units := make([]uint16, len(data)/2)
	for i := range units {
		hi, lo := data[2*i+1], data[2*i]
		if bigEndian {
			hi, lo = lo, hi
		}
		units[i] = uint16(hi)<<8 | uint16(lo)
	}
	out := make([]byte, 0, len(data))
	for i := 0; i < len(units); i++ {
		unit := units[i]
		switch {
		case utf16.IsSurrogate(rune(unit)):
			if unit < 0xDC00 && i+1 < len(units) {
				if r := utf16.DecodeRune(rune(unit), rune(units[i+1])); r != utf8.RuneError {
					out = utf8.AppendRune(out, r)
					i++
					continue
				}
			}
			return nil, fmt.Errorf("%s source has an unpaired surrogate %#06x", name, unit)
		default:
			out = utf8.AppendRune(out, rune(unit))
		}
	}
	return out, nil
}

func decodeUTF32(data []byte, bigEndian bool, name string) ([]byte, error) {
	if len(data)%4 != 0 {
		return nil, fmt.Errorf("%s source has a length that is not a multiple of four bytes", name)
	}
	out := make([]byte, 0, len(data))
	for i := 0; i < len(data); i += 4 {
		c := data[i : i+4]
		value := uint32(c[3])<<24 | uint32(c[2])<<16 | uint32(c[1])<<8 | uint32(c[0])
		if bigEndian {
			value = uint32(c[0])<<24 | uint32(c[1])<<16 | uint32(c[2])<<8 | uint32(c[3])
		}
		if value > utf8.MaxRune || (value >= 0xD800 && value <= 0xDFFF) {
			return nil, fmt.Errorf("%s source has an invalid code point %#x", name, value)
		}
		out = utf8.AppendRune(out, rune(value))
	}
	return out, nil
}

// windows1252High maps 0x80-0x9F; zero marks the five unassigned bytes. The
// rest of the high half is Latin-1.
var windows1252High = [32]rune{
	0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021,
	0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0,
	0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
	0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
}

func decodeWindows1252(data []byte) ([]byte, error) {
	out := make([]byte, 0, len(data)+len(data)/8)
	for _, b := range data {
		r := rune(b)
		if b >= 0x80 && b <= 0x9F {
			if r = windows1252High[b-0x80]; r == 0 {
				return nil, fmt.Errorf("source is neither UTF-8 nor Windows-1252: byte %#02x is unassigned in Windows-1252", b)
			}
		}
		out = utf8.AppendRune(out, r)
	}
	return out, nil
}

// decodeSourceText is DecodeSource for a content reader's string. Every
// byte-order mark it decodes holds a byte that is never valid UTF-8, so valid
// text is returned without a copy. Undecodable text is returned as read, and
// the readers' NUL checks still refuse it as binary.
func decodeSourceText(content string) string {
	if utf8.ValidString(content) {
		return content
	}
	decoded, err := DecodeSource([]byte(content))
	if err != nil {
		return content
	}
	return string(decoded)
}

// decodedContentReader serves read's files through decodeSourceText, so
// search ranks and quotes the text the parser saw.
func decodedContentReader(read contentReader) contentReader {
	return func(path string) (string, bool) {
		content, ok := read(path)
		if !ok {
			return content, ok
		}
		return decodeSourceText(content), true
	}
}

// decodeSourcePrefix decodes the leading bytes of a file for routing by its
// first line. A UTF-16 or UTF-32 prefix is cut back to whole code units (and
// a split surrogate pair) first; any other prefix is returned as it is, since
// a shebang line is ASCII in every encoding decoded here.
func decodeSourcePrefix(prefix string) string {
	unit := 0
	switch {
	case strings.HasPrefix(prefix, "\xff\xfe\x00\x00"), strings.HasPrefix(prefix, "\x00\x00\xfe\xff"):
		unit = 4
	case strings.HasPrefix(prefix, "\xff\xfe"), strings.HasPrefix(prefix, "\xfe\xff"):
		unit = 2
	default:
		return prefix
	}
	whole := prefix[:len(prefix)-len(prefix)%unit]
	for cut := 0; cut <= 2 && len(whole) >= unit; cut += unit {
		if decoded, err := DecodeSource([]byte(whole)); err == nil {
			return string(decoded)
		}
		whole = whole[:len(whole)-unit]
	}
	return prefix
}
