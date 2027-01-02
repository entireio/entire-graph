package sem

import "strings"

// typeLikeKind reports whether a symbol kind can participate in OO/type
// relations as a supertype anchor (class, interface, struct, trait, etc.).
func typeLikeKind(kind string) bool {
	switch kind {
	case "class", "interface", "struct", "trait", "type", "enum", "record", "object", "protocol":
		return true
	}
	return false
}

// CallableSignatureTail returns the part of a callable's signature that starts at
// its OWN parameter list — `(start: TextSize, end: TextSize) -> Self` for
// `pub const fn deletion(...)`.
//
// It cannot simply take the first `(`: a Go method signature opens with its
// RECEIVER (`func (e *Edit) Deletion(start, end uint32) *Edit`), so the first
// parenthesis belongs to the receiver and slicing there renders the member as
// `Deletion(e *Edit) Deletion(...)`. The parameter list is the one that opens
// immediately after the member's own name.
func CallableSignatureTail(name, signature string) (string, bool) {
	if name == "" {
		return "", false
	}
	for offset := 0; ; {
		index := strings.Index(signature[offset:], name)
		if index < 0 {
			break
		}
		index += offset
		offset = index + len(name)
		// The occurrence must be the whole identifier, not a substring of a
		// longer one, and it must be followed by a parameter list.
		if index > 0 && isIdentifierByte(signature[index-1]) {
			continue
		}
		rest := strings.TrimLeft(signature[offset:], " \t")
		if strings.HasPrefix(rest, "(") || strings.HasPrefix(rest, "<") {
			return rest, true
		}
	}
	if index := strings.Index(signature, "("); index >= 0 {
		return signature[index:], true
	}
	return "", false
}

func isIdentifierByte(b byte) bool {
	return b == '_' || (b >= '0' && b <= '9') || (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z')
}

// IsTypeLikeKind reports whether a symbol kind names a type — something whose
// members are its public surface. Query-side consumers need the same predicate
// the extractor uses, so the classification of "is this a container of members"
// cannot drift between what the graph builds and what a lookup reads out of it.
func IsTypeLikeKind(kind string) bool { return typeLikeKind(kind) }
