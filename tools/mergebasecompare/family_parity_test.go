//go:build darwin || linux

package main

import (
	"os"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/identity"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/testenv"
)

func TestMain(m *testing.M) {
	sem.SetCompanionDigestForTest(testenv.CompanionDigest)
	os.Exit(testenv.Run(m.Run, true))
}

// The ordered, cross-build comparison runs in the family-parity workflow.
// Here check that the public language inventory covers every registration.
func TestFamilyParity(t *testing.T) {
	if identity.FamilyManifest() == "" {
		t.Fatal("empty family manifest")
	}
	advertised := map[string]bool{}
	caps := sem.Capabilities()
	for _, language := range caps.SemanticLanguages {
		advertised[language] = true
	}
	for _, language := range caps.InventoryOnlyLanguages {
		advertised[language] = true
	}
	for line := range strings.Lines(identity.FamilyManifest()) {
		family, names, ok := strings.Cut(strings.TrimSpace(line), "|")
		if !ok || family == "" {
			t.Fatalf("invalid family registration %q", line)
		}
		for _, language := range strings.Split(names, ",") {
			if !advertised[language] {
				t.Errorf("duplicate or unadvertised registration: %s", language)
			}
			delete(advertised, language)
		}
	}
}
