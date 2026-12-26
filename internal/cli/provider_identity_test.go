package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"testing"

	"github.com/entireio/entire-graph/internal/identity"
	"github.com/entireio/entire-graph/internal/sem"
)

// `version --json` must advertise the SAME parser identity the provider stamps
// into snapshots, because that is how a consumer decides whether its persisted
// symbol IDs are still valid without building a snapshot first.
//
// This compares against sem.IdentityRevision rather than a literal so the
// revision has one home. The literal itself is pinned in
// sem.TestParserIdentityRevisionsSnapshotAndCaches, together with the cache
// namespaces it must propagate into; duplicating it here only created a second
// place to forget.
func TestVersionAdvertisesParserIdentity(t *testing.T) {
	var out bytes.Buffer
	if err := Run(context.Background(), Options{Stdout: &out, Version: "same-release"}, []string{"version", "--json"}); err != nil {
		t.Fatal(err)
	}
	var info map[string]string
	if err := json.Unmarshal(out.Bytes(), &info); err != nil {
		t.Fatal(err)
	}
	// Guard against the vacuous pass: an absent field unmarshals to "", which
	// would match an empty constant.
	if sem.IdentityRevision() == "" {
		t.Fatal("sem.IdentityRevision() is empty; snapshots would advertise no parser identity")
	}
	if info["identity_revision"] != sem.IdentityRevision() {
		t.Fatalf("version --json advertises identity_revision=%q, want %q; full output = %v",
			info["identity_revision"], sem.IdentityRevision(), info)
	}
}

// `capabilities --json` lists the revisions identity_revision is derived from
// (an additive field), and they derive exactly what `version --json` reports.
func TestCapabilitiesListIdentityRevisionsPerLanguage(t *testing.T) {
	var version, capabilities bytes.Buffer
	if err := Run(context.Background(), Options{Stdout: &version, Version: "same-release"}, []string{"version", "--json"}); err != nil {
		t.Fatal(err)
	}
	if err := Run(context.Background(), Options{Stdout: &capabilities, Version: "same-release"}, []string{"capabilities", "--json"}); err != nil {
		t.Fatal(err)
	}
	var info map[string]string
	if err := json.Unmarshal(version.Bytes(), &info); err != nil {
		t.Fatal(err)
	}
	var report struct {
		SemanticLanguages []string `json:"semantic_languages"`
		IdentityRevisions struct {
			Core      string            `json:"core"`
			Languages map[string]string `json:"languages"`
		} `json:"identity_revisions"`
	}
	if err := json.Unmarshal(capabilities.Bytes(), &report); err != nil {
		t.Fatal(err)
	}
	listed := identity.Revisions{Core: report.IdentityRevisions.Core, Languages: report.IdentityRevisions.Languages}
	if listed.Core == "" || listed.Derive() != info["identity_revision"] {
		t.Fatalf("capabilities identity_revisions %+v derive %q, version reports %q", report.IdentityRevisions, listed.Derive(), info["identity_revision"])
	}
	// Every semantically parsed language has its own revision.
	for _, language := range report.SemanticLanguages {
		if _, ok := listed.Languages[language]; !ok {
			t.Errorf("semantic language %q has no identity revision file under internal/identity/revisions/languages", language)
		}
	}
}
