package cli

import (
	"bytes"
	"cmp"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// TestImpactListsHoldingTypesAndConstantReaders runs impact over the
// testdata/impact-members fixtures: each declares Customer and an Order that
// holds it in a field, and some read an exported constant, one of them
// through a barrel file. A Customer whose only use is a field type used to
// have no incoming edge at all.
func TestImpactListsHoldingTypesAndConstantReaders(t *testing.T) {
	t.Parallel()
	// users lists further type consumers each fixture pins: a type, and the
	// declarations impact must list as its consumers.
	cases := []struct {
		fixture, holder, constant, reader string
		users                             map[string][]string
	}{
		{fixture: "cpp"},
		{fixture: "csharp", constant: "Max", reader: "Order.Limit", users: map[string][]string{
			"AuditedAttribute": {"Order", "Order.Limit"}, "Tag": {"Repo.Load"},
		}},
		{fixture: "dart"},
		{fixture: "go", constant: "MaxItems", reader: "Limit"},
		{fixture: "java", constant: "MAX", reader: "Order.limit", users: map[string][]string{
			"Audited": {"Order", "Order.limit"},
		}},
		{fixture: "kotlin"},
		{fixture: "php", holder: "Shop.Order", constant: "MAX", reader: "Shop.Order.limit", users: map[string][]string{
			"Audited": {"Shop.Order", "Shop.Order.limit"}, "NotFound": {"Shop.Order.limit"}, "Customer": {"Shop.Order.limit"},
		}},
		{fixture: "py", users: map[string][]string{"audited": {"Order.limit"}}},
		{fixture: "rust"},
		{fixture: "scala"},
		{fixture: "swift"},
		{fixture: "ts", constant: "MAX_ITEMS", reader: "Order.limit", users: map[string][]string{
			"Audited": {"Order", "Order.limit"}, "Invoice": {"typed"},
		}},
	}
	for _, tc := range cases {
		t.Run(tc.fixture, func(t *testing.T) {
			t.Parallel()
			repo := impactMembersRepo(t, tc.fixture)
			got := impactMembersJSON(t, repo, "Customer")
			holder := cmp.Or(tc.holder, "Order")
			if !impactSectionHas(got.TypeConsumers, holder, "in") {
				t.Fatalf("impact on Customer lists no holding type %s: %+v", holder, got.TypeConsumers)
			}
			for focus, users := range tc.users {
				got := impactMembersJSON(t, repo, focus)
				for _, user := range users {
					// A decorator function's users call it.
					if !impactSectionHas(got.TypeConsumers, user, "in") && !impactSectionHas(got.Callers, user, "in") {
						t.Errorf("impact on %s lists no consumer %s: types %+v, callers %+v", focus, user, got.TypeConsumers, got.Callers)
					}
				}
			}
			if tc.constant == "" {
				return
			}
			got = impactMembersJSON(t, repo, tc.constant)
			if got.Readers == nil || !impactSectionHas(*got.Readers, tc.reader, "in") {
				t.Fatalf("impact on %s lists no reader %s: %+v", tc.constant, tc.reader, got.Readers)
			}
		})
	}
}

func TestImpactJavaEnumMember(t *testing.T) {
	t.Parallel()
	repo := impactMembersRepo(t, "java-enum")
	viewer := impactMembersJSON(t, repo, "Viewer")
	if viewer.Focus.QualifiedName != "Role.Viewer" || !impactSectionHas(viewer.readers(), "Access.defaultRole", "in") {
		t.Fatalf("expected Access.defaultRole to read Role.Viewer, got %+v, readers %+v", viewer.Focus, viewer.Readers)
	}
	admin := impactMembersJSON(t, repo, "Admin")
	if admin.Focus.QualifiedName != "Role.Admin" || admin.Readers != nil {
		t.Fatalf("expected unread Role.Admin, got %+v, readers %+v", admin.Focus, admin.Readers)
	}
}

// A type that nothing holds and a constant that nothing reads keep their
// empty sections, and the readers key stays out of the JSON answer.
func TestImpactWithoutReadersOmitsTheSection(t *testing.T) {
	t.Parallel()
	repo := impactMembersRepo(t, "go")
	got := impactMembersJSON(t, repo, "Order")
	if got.Readers != nil {
		t.Fatalf("readers on a type: %+v", got.Readers)
	}
	if impactSectionHas(got.TypeConsumers, "Customer", "in") {
		t.Fatalf("Customer does not hold Order: %+v", got.TypeConsumers)
	}
	var out bytes.Buffer
	err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "impact-test", Stdout: &out},
		[]string{"impact", "--symbol", "Order", "--format", "json", "--no-cache"})
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Contains(out.Bytes(), []byte(`"readers"`)) {
		t.Fatalf("readers key without readers:\n%s", out.String())
	}
}

func impactMembersRepo(t *testing.T, fixture string) string {
	t.Helper()
	return fixtureRepo(t, filepath.Join("testdata", "impact-members", fixture), "repo")
}

// fixtureRepo commits a copy of the fixture directory root as a new
// repository named name, which is also the key inside every symbol ID.
func fixtureRepo(t *testing.T, root, name string) string {
	t.Helper()
	repo := filepath.Join(t.TempDir(), name)
	err := filepath.WalkDir(root, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		content, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		// A Windows checkout can turn the fixture's line endings into CRLF.
		write(t, repo, filepath.ToSlash(rel), strings.ReplaceAll(string(content), "\r\n", "\n"))
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Fixture Test")
	git(t, repo, "config", "user.email", "fixture@example.invalid")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "fixture")
	return repo
}

func impactMembersJSON(t *testing.T, repo, symbol string) impactResponse {
	t.Helper()
	var out bytes.Buffer
	err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "impact-test", Stdout: &out},
		[]string{"impact", "--symbol", symbol, "--format", "json", "--no-cache"})
	var got impactResponse
	if err != nil || json.Unmarshal(out.Bytes(), &got) != nil {
		t.Fatalf("impact %s: %v\n%s", symbol, err, out.String())
	}
	if got.DisambiguationRequired || got.Focus == nil || got.Focus.Name != symbol {
		t.Fatalf("impact %s did not focus one symbol:\n%s", symbol, out.String())
	}
	return got
}

func impactSectionHas(section impactSection, qualifiedName, direction string) bool {
	for _, entry := range section.Entries {
		if entry.Endpoint.QualifiedName == qualifiedName && entry.Direction == direction {
			return true
		}
	}
	return false
}

func TestImpactPHPEnumCase(t *testing.T) {
	t.Parallel()
	repo := impactMembersRepo(t, "php-enum")
	viewer := impactMembersJSON(t, repo, "Viewer")
	if viewer.Focus.QualifiedName != "Role.Viewer" || viewer.Readers == nil ||
		len(viewer.Readers.Entries) != 1 || !impactSectionHas(*viewer.Readers, "defaultRole", "in") {
		t.Fatalf("expected only defaultRole to read Role.Viewer, got %+v, readers %+v", viewer.Focus, viewer.Readers)
	}
	admin := impactMembersJSON(t, repo, "Admin")
	if admin.Focus.QualifiedName != "Role.Admin" || admin.Readers != nil {
		t.Fatalf("expected unread Role.Admin, got %+v, readers %+v", admin.Focus, admin.Readers)
	}
}

// A reader in a file that failed to parse is never confirmed evidence.
func TestImpactReadersInAFlaggedFileArePartial(t *testing.T) {
	t.Parallel()
	focus := neighborEndpoint{ID: "c", Name: "LIMIT", FilePath: "c.ts"}
	response := impactResponse{
		Focus: &focus,
		Readers: &impactSection{Entries: []impactEntry{{
			Endpoint:      neighborEndpoint{ID: "r", Name: "read", FilePath: "broken.ts"},
			Relation:      "READS_FIELD",
			EvidenceState: sem.EvidenceConfirmed,
		}}},
	}
	header := sem.SnapshotHeader{PartialFailures: []sem.PartialFailure{{
		Code: "E_PARSE_ERROR", FilePath: "broken.ts", EffectScope: "file",
	}}}
	finalizeImpactEvidence(&response, &header)
	if got := response.Readers.Entries[0].EvidenceState; got == sem.EvidenceConfirmed {
		t.Fatalf("reader in a flagged file kept %q", got)
	}
}

// A reader that requires verification is named among the flagged locations
// of the answer's verification note, like an entry of any other section.
func TestImpactVerificationNoteNamesFlaggedReaders(t *testing.T) {
	t.Parallel()
	focus := neighborEndpoint{ID: "c", Name: "LIMIT", FilePath: "c.ts", Language: "TypeScript"}
	confirmed := impactSection{EvidenceState: sem.EvidenceConfirmed}
	response := impactResponse{
		Focus:   &focus,
		Callers: confirmed, Callees: confirmed, TypeConsumers: confirmed,
		DataFlows: confirmed, CoChanges: confirmed, Siblings: confirmed,
		Readers: &impactSection{EvidenceState: sem.EvidenceConfirmed, Entries: []impactEntry{{
			Endpoint:      neighborEndpoint{ID: "r", Name: "read", FilePath: "reader.ts", StartLine: 7},
			Relation:      "READS_FIELD",
			EvidenceState: sem.EvidenceRequiresVerification,
		}}},
	}
	header := sem.SnapshotHeader{LanguageTiers: map[string]string{"TypeScript": "semantic"}}
	finalizeImpactEvidence(&response, &header)
	if response.EvidenceState != sem.EvidenceRequiresVerification {
		t.Fatalf("answer kept %q", response.EvidenceState)
	}
	if !strings.Contains(response.EvidenceNote, "reader.ts") {
		t.Fatalf("note leaves out the flagged reader: %q", response.EvidenceNote)
	}
}
