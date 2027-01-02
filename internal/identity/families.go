package identity

import _ "embed"

// The language registry is also checked by the Rust build.
//
//go:embed families.txt
var familyManifest string

// FamilyManifest returns the exact table embedded by the host.
func FamilyManifest() string { return familyManifest }
