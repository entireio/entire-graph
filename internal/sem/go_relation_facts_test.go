package sem

import "testing"

// Compare the complete ordered relation stream, including resolution, evidence
// and duplicate emissions, with independent input slices for each run.
func TestGoRelationFactsRelationsMatchReference(t *testing.T) {
	repo := writeProviderParallelFixture(t)
	writeParallelSharedStateFixture(t, repo)
	assertCompanionRelationOrder(t, repo)
}
