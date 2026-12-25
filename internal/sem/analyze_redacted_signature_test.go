package sem

import "testing"

// Without change keys, a diff compares the shown signatures, which redact a
// credential default on both sides: the change worker's digest of the
// signature as written keeps an edited value a signature change.
func TestRedactedSignatureEditIsSignatureChange(t *testing.T) {
	entity := func(written string) Entity {
		return Entity{
			Kind:             "function",
			Name:             "connect",
			Signature:        `def connect(password=<redacted>, mode="fast")`,
			BodyHash:         "same",
			StartLine:        1,
			EndLine:          2,
			writtenSignature: written,
		}
	}
	changes := Compare([]Entity{entity("digest-a")}, []Entity{entity("digest-b")})
	if len(changes) != 1 || changes[0].Type != "signature_changed" {
		t.Fatalf("an edited redacted default: %+v, want one signature_changed", changes)
	}
	if changes := Compare([]Entity{entity("digest-a")}, []Entity{entity("digest-a")}); len(changes) != 0 {
		t.Fatalf("an unchanged redacted default: %+v, want none", changes)
	}
}
