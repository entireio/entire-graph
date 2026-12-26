package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// impactThroughSnapshot: Sub.run overrides Middle.run, which overrides
// Base.run. callBase calls Base.run through the base type and outer calls
// callBase. SomeClass is called only through its helper method, which holds
// a nested function that someone else calls.
func impactThroughSnapshot() sem.ProviderSnapshot {
	return sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "base", Name: "Base", QualifiedName: "Base", Kind: "class", FilePath: "app.py", StartLine: 1},
			{ID: "base.run", Name: "run", QualifiedName: "Base.run", Kind: "method", FilePath: "app.py", StartLine: 2, ContainerID: "base"},
			{ID: "middle", Name: "Middle", QualifiedName: "Middle", Kind: "class", FilePath: "app.py", StartLine: 5},
			{ID: "middle.run", Name: "run", QualifiedName: "Middle.run", Kind: "method", FilePath: "app.py", StartLine: 6, ContainerID: "middle"},
			{ID: "sub", Name: "Sub", QualifiedName: "Sub", Kind: "class", FilePath: "app.py", StartLine: 9},
			{ID: "sub.run", Name: "run", QualifiedName: "Sub.run", Kind: "method", FilePath: "app.py", StartLine: 10, ContainerID: "sub"},
			{ID: "callBase", Name: "call_base", QualifiedName: "call_base", Kind: "function", FilePath: "use.py", StartLine: 1},
			{ID: "callMiddle", Name: "call_middle", QualifiedName: "call_middle", Kind: "function", FilePath: "use.py", StartLine: 4},
			{ID: "outer", Name: "outer", QualifiedName: "outer", Kind: "function", FilePath: "use.py", StartLine: 7},
			{ID: "some", Name: "SomeClass", QualifiedName: "SomeClass", Kind: "class", FilePath: "some.py", StartLine: 1},
			{ID: "some.helper", Name: "helper", QualifiedName: "SomeClass.helper", Kind: "method", FilePath: "some.py", StartLine: 2, ContainerID: "some"},
			{ID: "some.helper.inner", Name: "inner", QualifiedName: "SomeClass.helper.inner", Kind: "function", FilePath: "some.py", StartLine: 3, ContainerID: "some.helper"},
			{ID: "useSome", Name: "use_some", QualifiedName: "use_some", Kind: "function", FilePath: "use.py", StartLine: 10},
			{ID: "useInner", Name: "use_inner", QualifiedName: "use_inner", Kind: "function", FilePath: "use.py", StartLine: 13},
		},
		Relations: []sem.RelationRecord{
			{FromID: "sub.run", ToID: "middle.run", Type: "OVERRIDES", Resolution: "exact", Confidence: 0.85},
			{FromID: "middle.run", ToID: "base.run", Type: "OVERRIDES", Resolution: "exact", Confidence: 0.85},
			{FromID: "callBase", ToID: "base.run", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
			{FromID: "callMiddle", ToID: "middle.run", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
			{FromID: "outer", ToID: "callBase", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
			{FromID: "some", ToID: "some.helper", Type: "CONTAINS", Resolution: "exact", Confidence: 1},
			{FromID: "useSome", ToID: "some.helper", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
			{FromID: "useInner", ToID: "some.helper.inner", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
		},
	}
}

func impactCaller(t *testing.T, section impactSection, id string) impactEntry {
	t.Helper()
	for _, entry := range section.Entries {
		if entry.Endpoint.ID == id {
			return entry
		}
	}
	t.Fatalf("caller %s missing from %#v", id, section.Entries)
	return impactEntry{}
}

func TestImpactListsCallersOfEveryOverriddenMethod(t *testing.T) {
	t.Parallel()
	response := buildImpactResponseOnDisk(impactThroughSnapshot(), impactFlags{Symbol: "Sub.run", Depth: 2, Limit: defaultImpactSectionLimit})
	if response.Callers.Total != 3 || response.Callers.Direct != 2 || response.Callers.Transitive != 1 {
		t.Fatalf("callers = %#v", response.Callers)
	}
	middle := impactCaller(t, response.Callers, "callMiddle")
	if middle.Depth != 1 || middle.Via != "Middle.run" || middle.Detail != impactThroughBaseDetail {
		t.Fatalf("caller of the parent method = %#v", middle)
	}
	base := impactCaller(t, response.Callers, "callBase")
	if base.Depth != 1 || base.Via != "Base.run" || base.Detail != impactThroughBaseDetail {
		t.Fatalf("caller of the grandparent method = %#v", base)
	}
	// The call may dispatch to another override, so it is never confirmed.
	if base.EvidenceState != sem.EvidencePartial {
		t.Fatalf("through-base caller evidence = %q, want partial", base.EvidenceState)
	}
	if outer := impactCaller(t, response.Callers, "outer"); outer.Depth != 2 || outer.Via != "call_base" || outer.Detail != "" ||
		outer.EvidenceState != sem.EvidencePartial {
		t.Fatalf("second hop through a base = %#v", outer)
	}
	var text bytes.Buffer
	writeImpactText(&text, response)
	if !strings.Contains(text.String(), "- call_base (use.py:1) [via Base.run, through base]") {
		t.Fatalf("text does not label the caller through the base:\n%s", text.String())
	}
}

// Control: the base method itself keeps its own callers and gains no
// callers from its overrides.
func TestImpactOnABaseMethodDoesNotListOverrideCallers(t *testing.T) {
	t.Parallel()
	snapshot := impactThroughSnapshot()
	snapshot.Relations = append(snapshot.Relations, sem.RelationRecord{FromID: "outer", ToID: "sub.run", Type: "CALLS", Resolution: "exact"})
	response := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "Base.run", Depth: 1, Limit: defaultImpactSectionLimit})
	if response.Callers.Total != 1 || response.Callers.Entries[0].Endpoint.ID != "callBase" || response.Callers.Entries[0].Detail != "" {
		t.Fatalf("callers = %#v", response.Callers)
	}
}

// A caller that calls the focus directly is reported once, without the label.
func TestImpactDirectCallerWinsOverTheSameCallerThroughABase(t *testing.T) {
	t.Parallel()
	snapshot := impactThroughSnapshot()
	snapshot.Relations = append(snapshot.Relations, sem.RelationRecord{FromID: "callBase", ToID: "sub.run", Type: "CALLS", Resolution: "exact"})
	response := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "Sub.run", Depth: 1, Limit: defaultImpactSectionLimit})
	entry := impactCaller(t, response.Callers, "callBase")
	if entry.Detail != "" || entry.Via != "" || entry.EvidenceState != sem.EvidenceConfirmed {
		t.Fatalf("direct caller = %#v", entry)
	}
	if response.Callers.Total != 2 {
		t.Fatalf("callers = %#v", response.Callers)
	}
}

func TestImpactOnAClassRollsUpCallersOfItsMembers(t *testing.T) {
	t.Parallel()
	response := buildImpactResponseOnDisk(impactThroughSnapshot(), impactFlags{Symbol: "SomeClass", Depth: 2, Limit: defaultImpactSectionLimit})
	if response.Callers.Total != 1 {
		t.Fatalf("callers = %#v", response.Callers)
	}
	entry := impactCaller(t, response.Callers, "useSome")
	if entry.Via != "SomeClass.helper" || entry.Detail != impactThroughMemberDetail || entry.Depth != 1 {
		t.Fatalf("member caller = %#v", entry)
	}
	if response.Degenerate || impactDegenerateReason(response) != "" {
		t.Fatalf("a class called through its members is not degenerate: %#v", response)
	}
}

// Negative: a method does not roll up the callers of a function nested in it.
func TestImpactOnAMethodDoesNotRollUpNestedFunctions(t *testing.T) {
	t.Parallel()
	response := buildImpactResponseOnDisk(impactThroughSnapshot(), impactFlags{Symbol: "SomeClass.helper", Depth: 1, Limit: defaultImpactSectionLimit})
	if response.Callers.Total != 1 || response.Callers.Entries[0].Endpoint.ID != "useSome" {
		t.Fatalf("callers = %#v", response.Callers)
	}
}

func TestImpactTwoHopCallerThroughAPartialHopIsNotConfirmed(t *testing.T) {
	t.Parallel()
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "Focus", QualifiedName: "Focus", Kind: "function", FilePath: "a.go", StartLine: 1},
			{ID: "mid", Name: "Mid", QualifiedName: "Mid", Kind: "function", FilePath: "a.go", StartLine: 5},
			{ID: "top", Name: "Top", QualifiedName: "Top", Kind: "function", FilePath: "a.go", StartLine: 9},
		},
		Relations: []sem.RelationRecord{
			{FromID: "mid", ToID: "focus", Type: "CALLS", Resolution: "type_inferred", Confidence: 0.7},
			{FromID: "top", ToID: "mid", Type: "CALLS", Resolution: "exact", Confidence: 0.95},
		},
	}
	response := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "Focus", Depth: 2, Limit: defaultImpactSectionLimit})
	if mid := impactCaller(t, response.Callers, "mid"); mid.EvidenceState != sem.EvidencePartial {
		t.Fatalf("partial hop = %#v", mid)
	}
	if top := impactCaller(t, response.Callers, "top"); top.EvidenceState != sem.EvidencePartial {
		t.Fatalf("a caller of a partial caller is labelled %q, want partial", top.EvidenceState)
	}
}

func TestImpactPathsStartFromOverriddenMethods(t *testing.T) {
	t.Parallel()
	flags, err := parseImpactFlags([]string{"--symbol", "Sub.run", "--depth", "all"})
	if err != nil {
		t.Fatal(err)
	}
	response, err := buildImpactAnalysis(t.Context(), impactThroughSnapshot(), flags, nil)
	if err != nil || response.Traversal == nil {
		t.Fatalf("impact: %v, %#v", err, response)
	}
	var found bool
	for _, result := range response.Traversal.Results {
		if result.Endpoint.ID != "outer" {
			continue
		}
		found = true
		steps := result.Paths[0].Steps
		if len(steps) != 4 || steps[0].Relation != "OVERRIDES" || steps[0].Direction != "out" || steps[1].ToID != "base.run" ||
			steps[2].FromID != "callBase" || steps[3].FromID != "outer" {
			t.Fatalf("path = %#v", steps)
		}
	}
	if !found {
		t.Fatalf("outer is not a dependent: %#v", response.Traversal.Results)
	}
	var text bytes.Buffer
	writeImpactPaths(&text, response)
	if want := "- outer (use.py:7) -CALLS-> call_base -CALLS-> Base.run <-OVERRIDES- Middle.run <-OVERRIDES- Sub.run"; !strings.Contains(text.String(), want) {
		t.Fatalf("path text lacks %q:\n%s", want, text.String())
	}
}

// End to end through the focused store read that `impact --head` uses.
func TestImpactHeadReadsCallersThroughBasesAndMembers(t *testing.T) {
	repo := t.TempDir()
	git := func(args ...string) {
		t.Helper()
		cmd := exec.Command("git", args...)
		cmd.Dir = repo
		if output, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v %s", args, err, output)
		}
	}
	git("init", "-q")
	git("config", "user.email", "fixture@example.test")
	git("config", "user.name", "Fixture")
	source := `class Base:
    def run(self) -> int:
        return 1


class Middle(Base):
    pass


class Sub(Middle):
    def run(self) -> int:
        return 2


def call_base(b: Base) -> int:
    return b.run()


class SomeClass:
    def helper(self) -> int:
        return 3


def use_some(s: SomeClass) -> int:
    return s.helper()
`
	if err := os.WriteFile(filepath.Join(repo, "app.py"), []byte(source), 0o600); err != nil {
		t.Fatal(err)
	}
	git("add", "app.py")
	git("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")
	cache := filepath.Join(t.TempDir(), "cache")
	var out bytes.Buffer
	opts := Options{Stdout: &out, Stderr: &out, Version: "impact-through-test"}
	if err := runIndex(context.Background(), opts, []string{"--repo", repo, "--cache-dir", cache, "--format", "json"}); err != nil {
		t.Fatalf("index: %v %s", err, out.String())
	}
	for _, test := range []struct{ symbol, caller, via, detail string }{
		{"Sub.run", "call_base", "Base.run", impactThroughBaseDetail},
		{"SomeClass", "use_some", "SomeClass.helper", impactThroughMemberDetail},
	} {
		var stdout, stderr bytes.Buffer
		opts := Options{Stdout: &stdout, Stderr: &stderr, Version: "impact-through-test"}
		if err := runImpact(context.Background(), opts, []string{"--repo", repo, "--head", "--cache-dir", cache, "--symbol", test.symbol, "--format", "json"}); err != nil {
			t.Fatalf("impact %s: %v %s", test.symbol, err, stderr.String())
		}
		var response impactResponse
		if err := json.Unmarshal(stdout.Bytes(), &response); err != nil {
			t.Fatal(err)
		}
		if !response.IndexCacheHit {
			t.Fatalf("impact %s did not read the indexed store", test.symbol)
		}
		if len(response.Callers.Entries) != 1 {
			t.Fatalf("impact %s callers = %#v", test.symbol, response.Callers)
		}
		entry := response.Callers.Entries[0]
		if entry.Endpoint.Name != test.caller || entry.Via != test.via || entry.Detail != test.detail {
			t.Fatalf("impact %s caller = %#v", test.symbol, entry)
		}
	}
}

// Break caught: seeds with longer paths in one FIFO queue reached x through
// Base.run (three steps) before its two-step route through mid, so x was
// expanded only at depth three and --depth 3 lost outer.
func TestImpactPathsStayBreadthFirstWithLongerSeeds(t *testing.T) {
	t.Parallel()
	snapshot := impactThroughSnapshot()
	snapshot.Symbols = append(snapshot.Symbols,
		sem.SymbolRecord{ID: "mid", Name: "mid", QualifiedName: "mid", Kind: "function", FilePath: "use.py", StartLine: 20},
		sem.SymbolRecord{ID: "x", Name: "x", QualifiedName: "x", Kind: "function", FilePath: "use.py", StartLine: 23},
		sem.SymbolRecord{ID: "top", Name: "top", QualifiedName: "top", Kind: "function", FilePath: "use.py", StartLine: 26},
	)
	snapshot.Relations = append(snapshot.Relations,
		sem.RelationRecord{FromID: "mid", ToID: "sub.run", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
		sem.RelationRecord{FromID: "x", ToID: "mid", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
		sem.RelationRecord{FromID: "x", ToID: "base.run", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
		sem.RelationRecord{FromID: "top", ToID: "x", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
	)
	flags, err := parseImpactFlags([]string{"--symbol", "Sub.run", "--depth", "3"})
	if err != nil {
		t.Fatal(err)
	}
	response, err := buildImpactAnalysis(t.Context(), snapshot, flags, nil)
	if err != nil || response.Traversal == nil {
		t.Fatalf("impact: %v, %#v", err, response)
	}
	for _, result := range response.Traversal.Results {
		switch result.Endpoint.ID {
		case "x":
			if len(result.Paths[0].Steps) != 2 {
				t.Fatalf("x first reached by %d steps, want 2: %#v", len(result.Paths[0].Steps), result.Paths[0].Steps)
			}
		case "top":
			return
		}
	}
	t.Fatalf("top, three steps from Sub.run through mid and x, is missing: %#v", response.Traversal.Results)
}

// Break caught: OVERRIDES is an exact edge, so a dependent found only through
// a base method read as confirmed in the path report.
func TestImpactPathsThroughABaseAreNotConfirmed(t *testing.T) {
	t.Parallel()
	flags, err := parseImpactFlags([]string{"--symbol", "Sub.run", "--depth", "all"})
	if err != nil {
		t.Fatal(err)
	}
	response, err := buildImpactAnalysis(t.Context(), impactThroughSnapshot(), flags, nil)
	if err != nil || response.Traversal == nil {
		t.Fatalf("impact: %v, %#v", err, response)
	}
	if response.Traversal.EvidenceState == sem.EvidenceConfirmed {
		t.Fatalf("path report through a base is %q", response.Traversal.EvidenceState)
	}
	// Control: a focus with only exact direct callers stays confirmed.
	flags.Symbol = "call_base"
	response, err = buildImpactAnalysis(t.Context(), impactThroughSnapshot(), flags, nil)
	if err != nil || response.Traversal == nil {
		t.Fatalf("impact: %v, %#v", err, response)
	}
	if response.Traversal.EvidenceState != sem.EvidenceConfirmed {
		t.Fatalf("exact direct path report is %q", response.Traversal.EvidenceState)
	}
}

// Break caught: the overridden methods were pre-marked as seen, so a base
// method that really calls the focus was dropped from its callers.
func TestImpactKeepsAnOverriddenMethodThatCallsTheFocus(t *testing.T) {
	t.Parallel()
	snapshot := impactThroughSnapshot()
	// Base.run(s) delegates to s.run(): a genuine caller of Sub.run.
	snapshot.Relations = append(snapshot.Relations,
		sem.RelationRecord{FromID: "base.run", ToID: "sub.run", Type: "CALLS", Resolution: "type_inferred", Confidence: 0.8})
	response := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "Sub.run", Depth: 2, Limit: defaultImpactSectionLimit})
	if entry := impactCaller(t, response.Callers, "base.run"); entry.Depth != 1 || entry.Detail != "" {
		t.Fatalf("base method calling the focus = %#v", entry)
	}
	flags, err := parseImpactFlags([]string{"--symbol", "Sub.run", "--depth", "all"})
	if err != nil {
		t.Fatal(err)
	}
	deep, err := buildImpactAnalysis(t.Context(), snapshot, flags, nil)
	if err != nil || deep.Traversal == nil {
		t.Fatalf("impact: %v, %#v", err, deep)
	}
	for _, result := range deep.Traversal.Results {
		if result.Endpoint.ID == "base.run" && len(result.Paths[0].Steps) == 1 && result.Paths[0].Steps[0].Relation == "CALLS" {
			return
		}
	}
	t.Fatalf("deep walk lacks the base method that calls the focus: %#v", deep.Traversal.Results)
}

// Negative: Middle.run's super call reaches Base.run statically and never
// dispatches to Sub.run, so it is not a caller of Sub.run through the base.
func TestImpactDoesNotListSuperCallsBetweenOverriddenMethods(t *testing.T) {
	t.Parallel()
	snapshot := impactThroughSnapshot()
	snapshot.Relations = append(snapshot.Relations,
		sem.RelationRecord{FromID: "middle.run", ToID: "base.run", Type: "CALLS", Resolution: "exact", Confidence: 0.9})
	response := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "Sub.run", Depth: 2, Limit: defaultImpactSectionLimit})
	for _, entry := range response.Callers.Entries {
		if entry.Endpoint.ID == "middle.run" {
			t.Fatalf("a super call between overridden methods is listed as a caller: %#v", entry)
		}
	}
	flags, err := parseImpactFlags([]string{"--symbol", "Sub.run", "--depth", "all"})
	if err != nil {
		t.Fatal(err)
	}
	deep, err := buildImpactAnalysis(t.Context(), snapshot, flags, nil)
	if err != nil || deep.Traversal == nil {
		t.Fatalf("impact: %v, %#v", err, deep)
	}
	for _, result := range deep.Traversal.Results {
		if result.Endpoint.ID == "middle.run" {
			t.Fatalf("deep walk lists a super call between overridden methods: %#v", result.Paths)
		}
	}
}

// impactSiblingSnapshot: Left.work and Right.work both override Root.work.
// RootUser.viaRoot calls through Root, RightUser.direct calls Right.work.
func impactSiblingSnapshot() sem.ProviderSnapshot {
	return sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "root", Name: "Root", QualifiedName: "Root", Kind: "class", FilePath: "app.py", StartLine: 1},
			{ID: "root.work", Name: "work", QualifiedName: "Root.work", Kind: "method", FilePath: "app.py", StartLine: 2, ContainerID: "root"},
			{ID: "left", Name: "Left", QualifiedName: "Left", Kind: "class", FilePath: "app.py", StartLine: 5},
			{ID: "left.work", Name: "work", QualifiedName: "Left.work", Kind: "method", FilePath: "app.py", StartLine: 6, ContainerID: "left"},
			{ID: "right", Name: "Right", QualifiedName: "Right", Kind: "class", FilePath: "app.py", StartLine: 9},
			{ID: "right.work", Name: "work", QualifiedName: "Right.work", Kind: "method", FilePath: "app.py", StartLine: 10, ContainerID: "right"},
			{ID: "rootUser", Name: "RootUser", QualifiedName: "RootUser", Kind: "class", FilePath: "use.py", StartLine: 1},
			{ID: "rootUser.viaRoot", Name: "viaRoot", QualifiedName: "RootUser.viaRoot", Kind: "method", FilePath: "use.py", StartLine: 2, ContainerID: "rootUser"},
			{ID: "rightUser", Name: "RightUser", QualifiedName: "RightUser", Kind: "class", FilePath: "use.py", StartLine: 5},
			{ID: "rightUser.direct", Name: "direct", QualifiedName: "RightUser.direct", Kind: "method", FilePath: "use.py", StartLine: 6, ContainerID: "rightUser"},
			{ID: "top", Name: "top", QualifiedName: "top", Kind: "function", FilePath: "use.py", StartLine: 9},
		},
		Relations: []sem.RelationRecord{
			{FromID: "left.work", ToID: "root.work", Type: "OVERRIDES", Resolution: "exact", Confidence: 0.85},
			{FromID: "right.work", ToID: "root.work", Type: "OVERRIDES", Resolution: "exact", Confidence: 0.85},
			{FromID: "rootUser.viaRoot", ToID: "root.work", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
			{FromID: "rightUser.direct", ToID: "right.work", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
			{FromID: "top", ToID: "rootUser.viaRoot", Type: "CALLS", Resolution: "exact", Confidence: 0.9},
		},
	}
}

// Break caught: the deep walk followed incoming OVERRIDES from Root.work into
// Right.work, a sibling override, and on to callers of Right.work, none of
// which a change to Left.work can affect.
func TestImpactPathsDoNotReachSiblingOverridesThroughABase(t *testing.T) {
	t.Parallel()
	for _, depth := range []string{"3", "all"} {
		flags, err := parseImpactFlags([]string{"--symbol", "Left.work", "--depth", depth})
		if err != nil {
			t.Fatal(err)
		}
		response, err := buildImpactAnalysis(t.Context(), impactSiblingSnapshot(), flags, nil)
		if err != nil || response.Traversal == nil {
			t.Fatalf("depth %s: impact: %v, %#v", depth, err, response)
		}
		found := map[string]impactPathResult{}
		for _, result := range response.Traversal.Results {
			found[result.Endpoint.ID] = result
		}
		for _, sibling := range []string{"right.work", "rightUser.direct"} {
			if result, ok := found[sibling]; ok {
				t.Fatalf("depth %s: %s is listed as a dependent of Left.work: %#v", depth, sibling, result.Paths)
			}
		}
		// Control: the caller through the base and its own caller stay,
		// labelled as reached through Root.work.
		for _, id := range []string{"rootUser.viaRoot", "top"} {
			result, ok := found[id]
			if !ok {
				t.Fatalf("depth %s: %s is missing: %#v", depth, id, response.Traversal.Results)
			}
			steps := result.Paths[0].Steps
			if steps[0].Relation != "OVERRIDES" || steps[0].ToID != "root.work" || steps[1].FromID != "rootUser.viaRoot" {
				t.Fatalf("depth %s: %s path = %#v", depth, id, steps)
			}
		}
		if response.Traversal.EvidenceState == sem.EvidenceConfirmed {
			t.Fatalf("depth %s: path report through a base is confirmed", depth)
		}
	}
}

// Control: the deep walk from the base method itself still lists both
// overrides and the callers of each.
func TestImpactOnABaseMethodStillListsItsOverrides(t *testing.T) {
	t.Parallel()
	flags, err := parseImpactFlags([]string{"--symbol", "Root.work", "--depth", "all"})
	if err != nil {
		t.Fatal(err)
	}
	deep, err := buildImpactAnalysis(t.Context(), impactSiblingSnapshot(), flags, nil)
	if err != nil || deep.Traversal == nil {
		t.Fatalf("impact: %v, %#v", err, deep)
	}
	found := map[string]bool{}
	for _, result := range deep.Traversal.Results {
		found[result.Endpoint.ID] = true
	}
	for _, id := range []string{"left.work", "right.work", "rightUser.direct", "rootUser.viaRoot", "top"} {
		if !found[id] {
			t.Fatalf("deep impact on Root.work lacks %s: %#v", id, deep.Traversal.Results)
		}
	}
}
