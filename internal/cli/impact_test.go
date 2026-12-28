package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// impactFixtureSnapshot exercises every impact section from one synthetic
// snapshot: depth-2 callers, callees, both type-consumer directions, a data
// flow, a co-change edge on the focus file, and a same-container sibling.
func impactFixtureSnapshot() sem.ProviderSnapshot {
	return sem.ProviderSnapshot{
		Files: []sem.FileRecord{
			{ID: "repo:file:app.go", Path: "app.go"},
			{ID: "repo:file:orders.go", Path: "orders.go"},
		},
		Symbols: []sem.SymbolRecord{
			{ID: "svc", Name: "Service", QualifiedName: "Service", Kind: "struct", FilePath: "app.go", StartLine: 3},
			{ID: "orders", Name: "Orders", QualifiedName: "Service.Orders", Kind: "method", FilePath: "app.go", StartLine: 10, ContainerID: "svc"},
			{ID: "sibling", Name: "List", QualifiedName: "Service.List", Kind: "method", FilePath: "app.go", StartLine: 20, ContainerID: "svc"},
			{ID: "caller1", Name: "Handler", QualifiedName: "Handler", Kind: "function", FilePath: "web.go", StartLine: 5},
			{ID: "caller2", Name: "Route", QualifiedName: "Route", Kind: "function", FilePath: "web.go", StartLine: 15},
			{ID: "callee", Name: "SortOrders", QualifiedName: "SortOrders", Kind: "function", FilePath: "orders.go", StartLine: 8},
			{ID: "limitType", Name: "Limit", QualifiedName: "Limit", Kind: "type", FilePath: "app.go", StartLine: 1},
			{ID: "sink", Name: "Sink", QualifiedName: "Sink", Kind: "function", FilePath: "orders.go", StartLine: 30},
		},
		Relations: []sem.RelationRecord{
			{FromID: "caller1", ToID: "orders", Type: "CALLS"},
			{FromID: "caller2", ToID: "caller1", Type: "CALLS"},
			{FromID: "orders", ToID: "callee", Type: "CALLS"},
			{FromID: "orders", ToID: "limitType", Type: "PARAM_TYPE"},
			{FromID: "sink", ToID: "orders", Type: "USES_TYPE"},
			{FromID: "orders", ToID: "sink", Type: "DATA_FLOWS"},
			{FromID: "repo:file:app.go", ToID: "repo:file:orders.go", Type: "FILE_CHANGES_WITH",
				Reason: "files changed together in 3 recent commits"},
		},
	}
}

func TestImpactBuildsAllSectionsFromSnapshot(t *testing.T) {
	t.Parallel()
	response := buildImpactResponseOnDisk(impactFixtureSnapshot(), impactFlags{
		Symbol: "Orders", Depth: 2, Limit: defaultImpactSectionLimit,
	})
	if response.DisambiguationRequired || response.FocusMatchesTotal != 1 {
		t.Fatalf("focus resolution = %#v", response)
	}
	if response.Focus == nil || response.Focus.ID != "orders" {
		t.Fatalf("focus = %#v", response.Focus)
	}
	if response.Container == nil || response.Container.ID != "svc" {
		t.Fatalf("container = %#v", response.Container)
	}

	if response.Callers.Total != 2 || response.Callers.Direct != 1 || response.Callers.Transitive != 1 {
		t.Fatalf("callers section = %#v", response.Callers)
	}
	if response.Callers.Entries[0].Endpoint.ID != "caller1" || response.Callers.Entries[0].Depth != 1 {
		t.Fatalf("direct caller = %#v", response.Callers.Entries[0])
	}
	if got := response.Callers.Entries[1]; got.Endpoint.ID != "caller2" || got.Depth != 2 || got.Via != "Handler" {
		t.Fatalf("transitive caller = %#v", got)
	}

	if response.Callees.Total != 1 || response.Callees.Entries[0].Endpoint.ID != "callee" {
		t.Fatalf("callees section = %#v", response.Callees)
	}

	if response.TypeConsumers.Total != 2 || response.TypeConsumers.In != 1 || response.TypeConsumers.Out != 1 {
		t.Fatalf("type consumers section = %#v", response.TypeConsumers)
	}
	if response.DataFlows.Total != 1 || response.DataFlows.Out != 1 ||
		response.DataFlows.Entries[0].Endpoint.ID != "sink" {
		t.Fatalf("data flows section = %#v", response.DataFlows)
	}

	if response.CoChanges.Total != 1 ||
		response.CoChanges.Entries[0].Endpoint.FilePath != "orders.go" ||
		!strings.Contains(response.CoChanges.Entries[0].Detail, "3 recent commits") {
		t.Fatalf("co-change section = %#v", response.CoChanges)
	}

	if response.Siblings.Total != 1 ||
		response.Siblings.Entries[0].Endpoint.ID != "sibling" ||
		response.Siblings.Entries[0].Detail != "sibling" {
		t.Fatalf("siblings section = %#v", response.Siblings)
	}
}

func TestImpactDepthOneSkipsTransitiveCallers(t *testing.T) {
	t.Parallel()
	response := buildImpactResponseOnDisk(impactFixtureSnapshot(), impactFlags{
		Symbol: "Orders", Depth: 1, Limit: defaultImpactSectionLimit,
	})
	if response.Callers.Total != 1 || response.Callers.Transitive != 0 {
		t.Fatalf("depth-1 callers = %#v", response.Callers)
	}
}

func TestImpactContainerFocusListsMembers(t *testing.T) {
	t.Parallel()
	response := buildImpactResponseOnDisk(impactFixtureSnapshot(), impactFlags{
		Symbol: "Service", Depth: 2, Limit: defaultImpactSectionLimit,
	})
	if response.Siblings.Total != 2 {
		t.Fatalf("container members = %#v", response.Siblings)
	}
	for _, entry := range response.Siblings.Entries {
		if entry.Detail != "member" {
			t.Fatalf("container focus entry not a member: %#v", entry)
		}
	}
}

func TestImpactAmbiguousSymbolListsDefinitionsAndFileDisambiguates(t *testing.T) {
	t.Parallel()
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "b-target", Name: "Target", QualifiedName: "Target", FilePath: "b.go", StartLine: 4},
			{ID: "a-target", Name: "Target", QualifiedName: "Target", FilePath: "a.go", StartLine: 9},
			{ID: "caller", Name: "Caller", QualifiedName: "Caller", FilePath: "c.go", StartLine: 1},
		},
		Relations: []sem.RelationRecord{
			{FromID: "caller", ToID: "a-target", Type: "CALLS"},
		},
	}
	ambiguous := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "Target", Depth: 2, Limit: 15})
	if !ambiguous.DisambiguationRequired || ambiguous.FocusMatchesTotal != 2 {
		t.Fatalf("ambiguous response = %#v", ambiguous)
	}
	if len(ambiguous.Definitions) != 2 ||
		ambiguous.Definitions[0].ID != "a-target" || ambiguous.Definitions[1].ID != "b-target" {
		t.Fatalf("definition list = %#v", ambiguous.Definitions)
	}
	if ambiguous.Focus != nil || ambiguous.Callers.Total != 0 {
		t.Fatalf("ambiguous response expanded sections: %#v", ambiguous)
	}
	var text bytes.Buffer
	writeImpactText(&text, ambiguous)
	if !strings.Contains(text.String(), `"Target" matches 2 definitions`) ||
		strings.Contains(text.String(), "rerun with the selector") ||
		!strings.Contains(text.String(), "Target (a.go:9)") ||
		!strings.Contains(text.String(), "--symbol Target --file a.go --line 9") {
		t.Fatalf("ambiguous text output:\n%s", text.String())
	}

	resolved := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "Target", File: "a.go", Depth: 2, Limit: 15})
	if resolved.DisambiguationRequired || resolved.Focus == nil || resolved.Focus.ID != "a-target" {
		t.Fatalf("--file did not disambiguate: %#v", resolved)
	}
	if resolved.Callers.Total != 1 || resolved.Callers.Entries[0].Endpoint.ID != "caller" {
		t.Fatalf("resolved callers = %#v", resolved.Callers)
	}
}

func TestImpactNoMatchTextSuggestsFile(t *testing.T) {
	t.Parallel()
	response := buildImpactResponseOnDisk(sem.ProviderSnapshot{}, impactFlags{Symbol: "Missing", Depth: 2, Limit: 15})
	var text bytes.Buffer
	writeImpactText(&text, response)
	if !strings.Contains(text.String(), `No symbols matched "Missing"`) {
		t.Fatalf("no-match text output:\n%s", text.String())
	}
}

func TestImpactSectionCapEmitsMoreMarker(t *testing.T) {
	t.Parallel()
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "Focus", QualifiedName: "Focus", FilePath: "focus.go", StartLine: 1},
			{ID: "c1", Name: "CallerA", QualifiedName: "CallerA", FilePath: "a.go", StartLine: 1},
			{ID: "c2", Name: "CallerB", QualifiedName: "CallerB", FilePath: "b.go", StartLine: 1},
			{ID: "c3", Name: "CallerC", QualifiedName: "CallerC", FilePath: "c.go", StartLine: 1},
		},
		Relations: []sem.RelationRecord{
			{FromID: "c1", ToID: "focus", Type: "CALLS"},
			{FromID: "c2", ToID: "focus", Type: "CALLS"},
			{FromID: "c3", ToID: "focus", Type: "CALLS"},
		},
	}
	response := buildImpactResponseOnDisk(snapshot, impactFlags{Symbol: "Focus", Depth: 1, Limit: 2})
	if response.Callers.Total != 3 || len(response.Callers.Entries) != 2 {
		t.Fatalf("capped callers = %#v", response.Callers)
	}
	var text bytes.Buffer
	writeImpactText(&text, response)
	if !strings.Contains(text.String(), "- ... +1 more") {
		t.Fatalf("cap marker missing:\n%s", text.String())
	}
}

func TestImpactBoundedOutputStaysUnderBudget(t *testing.T) {
	t.Parallel()
	symbols := []sem.SymbolRecord{
		{ID: "focus", Name: "Focus", QualifiedName: "Focus", FilePath: "focus.go", StartLine: 1},
	}
	var relations []sem.RelationRecord
	for index := 0; index < 40; index++ {
		id := string(rune('a'+index%26)) + strings.Repeat("x", index)
		symbols = append(symbols, sem.SymbolRecord{
			ID: id, Name: "caller_" + id, QualifiedName: "pkg.caller_" + id,
			FilePath: "callers/" + id + ".go", StartLine: index + 1,
		})
		relations = append(relations, sem.RelationRecord{FromID: id, ToID: "focus", Type: "CALLS"})
	}
	response := buildImpactResponseOnDisk(
		sem.ProviderSnapshot{Symbols: symbols, Relations: relations},
		impactFlags{Symbol: "Focus", Depth: 1, Limit: defaultImpactSectionLimit},
	)
	const budget = 512
	var out bytes.Buffer
	if err := writeImpactBounded(&out, response, budget); err != nil {
		t.Fatal(err)
	}
	if out.Len() > budget {
		t.Fatalf("bounded output %d bytes exceeds %d budget:\n%s", out.Len(), budget, out.String())
	}
	if !strings.Contains(out.String(), "more") && !strings.Contains(out.String(), "!output-truncated") {
		t.Fatalf("bounded output has no truncation signal:\n%s", out.String())
	}
}

func TestImpactEndToEndOnFixtureRepo(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Tests")
	git(t, repo, "config", "user.email", "tests@entire.local")
	write(t, repo, "app.go", `package app

type Config struct{ Limit int }

func Orders(cfg Config) []string {
	return sortOrders(nil, cfg.Limit)
}

func sortOrders(items []string, limit int) []string {
	return items
}

func handler() {
	Orders(Config{})
}

func route() {
	handler()
}
`)
	write(t, repo, "other.go", "package app\n\nfunc other() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "fixture")
	write(t, repo, "app.go", `package app

// touched
type Config struct{ Limit int }

func Orders(cfg Config) []string {
	return sortOrders(nil, cfg.Limit)
}

func sortOrders(items []string, limit int) []string {
	return items
}

func handler() {
	Orders(Config{})
}

func route() {
	handler()
}
`)
	write(t, repo, "other.go", "package app\n\n// touched\nfunc other() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "co-change")

	cacheDir := t.TempDir()
	run := func(extra ...string) string {
		t.Helper()
		var out bytes.Buffer
		args := append([]string{
			"impact", "--repo", repo, "--symbol", "Orders", "--head", "--cache-dir", cacheDir,
		}, extra...)
		if err := Run(t.Context(), Options{
			Version: "0.1.0",
			Env:     EntireEnv{RepoRoot: repo},
			Stdout:  &out,
		}, args); err != nil {
			t.Fatal(err)
		}
		return out.String()
	}

	text := run("--format", "text")
	for _, want := range []string{
		"Orders — function, app.go:",
		"Summary:\n- 2 production callers",
		"Callers (",
		"handler (app.go:",
		"route (app.go:",
		"via handler",
		"Callees (",
		"sortOrders (app.go:",
		"Types (",
		"Config (app.go:",
		"Co-change coupling (",
		"other.go [files changed together in 2 recent commits]",
		"- No sibling coupling found",
	} {
		if !strings.Contains(text, want) {
			t.Fatalf("impact text missing %q:\n%s", want, text)
		}
	}

	var response impactResponse
	if err := json.Unmarshal([]byte(run("--format", "json")), &response); err != nil {
		t.Fatal(err)
	}
	if response.FormatVersion != 1 || response.Focus == nil || response.Focus.Name != "Orders" {
		t.Fatalf("impact JSON focus = %#v", response)
	}
	if response.Callers.Direct < 1 || response.Callers.Transitive < 1 {
		t.Fatalf("impact JSON callers = %#v", response.Callers)
	}
	if response.Callees.Total < 1 || response.TypeConsumers.Total < 1 || response.CoChanges.Total < 1 {
		t.Fatalf("impact JSON sections = callees %#v type %#v cochange %#v",
			response.Callees, response.TypeConsumers, response.CoChanges)
	}
	if !response.IndexCacheHit {
		t.Fatalf("second impact run missed the index cache: %#v", response.Stats)
	}
}

// TestImpactDegenerateReplacesEmptyScaffolding is FIX 2. Measured over 8 sessions: all 3
// retrieval-miss instances produced a zero-filled blast radius that reads like an answer
// (carbon-2752 isLongYear 0/0, prometheus Config.ScrapeConfigs 0/0/0, three.js build/*-only) and 0 of
// the 5 payload-hit instances did. The marker is what lets a harness drop the block entirely.
func TestImpactDegenerateReplacesEmptyScaffolding(t *testing.T) {
	t.Parallel()
	focus := neighborEndpoint{Name: "isLongYear", QualifiedName: "Carbon.isLongYear",
		Kind: "method", FilePath: "src/Carbon/Traits/Date.php", StartLine: 12}
	for _, testCase := range []struct {
		name     string
		response impactResponse
		want     string
	}{
		{
			name:     "nothing reaches it and it reaches nothing",
			response: impactResponse{Query: "isLongYear", Focus: &focus},
			want:     impactDegenerateNoRelations,
		},
		{
			name: "every relation lands in built output",
			response: impactResponse{Query: "WebGLRenderer", Focus: &focus,
				Callers: impactSection{Total: 2, Entries: []impactEntry{
					{Endpoint: neighborEndpoint{FilePath: "build/three.module.js", StartLine: 9}},
					{Endpoint: neighborEndpoint{FilePath: "build/three.cjs", StartLine: 4}},
				}}},
			want: impactDegenerateBundleOnly,
		},
		{
			name: "one real caller among built output is a real answer",
			response: impactResponse{Query: "WebGLRenderer", Focus: &focus,
				Callers: impactSection{Total: 2, Entries: []impactEntry{
					{Endpoint: neighborEndpoint{FilePath: "build/three.module.js", StartLine: 9}},
					{Endpoint: neighborEndpoint{FilePath: "src/renderers/WebGLRenderer.js", StartLine: 40}},
				}}},
			want: "",
		},
		{
			name: "a single caller is enough to be worth reading",
			response: impactResponse{Query: "isLongYear", Focus: &focus,
				Callers: impactSection{Total: 1, Entries: []impactEntry{
					{Endpoint: neighborEndpoint{FilePath: "src/Carbon/Carbon.php", StartLine: 88}},
				}}},
			want: "",
		},
		{
			// SUPERSEDES the round-4 expectation, which said co-change does not rescue a degenerate
			// answer. Turn-level forensics of 12 sessions moved co-change INTO the numerator: it is the
			// one heuristic section that names FILES a reader can act on, so a payload carrying it has
			// told the caller something. Siblings alone still do not.
			name: "co-change files are actionable, so they do rescue it",
			response: impactResponse{Query: "isLongYear", Focus: &focus,
				CoChanges: impactSection{Total: 3, Entries: []impactEntry{
					{Endpoint: neighborEndpoint{FilePath: "src/Carbon/Carbon.php"}},
				}}},
			want: "",
		},
		{
			name: "siblings alone do not rescue it",
			response: impactResponse{Query: "isLongYear", Focus: &focus,
				Siblings: impactSection{Total: 4, Entries: []impactEntry{
					{Endpoint: neighborEndpoint{FilePath: "src/Carbon/Traits/Date.php"}},
				}}},
			want: impactDegenerateNoRelations,
		},
	} {
		t.Run(testCase.name, func(t *testing.T) {
			t.Parallel()
			got := impactDegenerateReason(testCase.response)
			if got != testCase.want {
				t.Fatalf("reason = %q, want %q", got, testCase.want)
			}
			var out bytes.Buffer
			writeImpactDegenerate(&out, testCase.response, got)
			if testCase.want == "" {
				return
			}
			rendered := strings.TrimRight(out.String(), "\n")
			if strings.Count(rendered, "\n") != 0 {
				t.Fatalf("marker is not a single line:\n%s", rendered)
			}
			if !strings.HasPrefix(rendered, impactDegenerateMarker+": ") {
				t.Fatalf("marker prefix is not machine-matchable: %q", rendered)
			}
			if !strings.Contains(rendered, testCase.want) {
				t.Fatalf("marker omits the reason: %q", rendered)
			}
		})
	}
}

// TestImpactBundlePathNamesOnlyGeneratedOutput guards the predicate: a false positive here suppresses
// a real answer, so only names whose contents are by definition not hand-edited may match.
func TestImpactBundlePathNamesOnlyGeneratedOutput(t *testing.T) {
	t.Parallel()
	for _, path := range []string{
		"build/three.module.js", "dist/index.js", "vendor/autoload.php",
		"node_modules/lib/x.js", "target/classes/A.class", "js/app.min.js", "web/app.bundle.js",
	} {
		if !impactBundlePath(path) {
			t.Fatalf("%q was not recognised as generated output", path)
		}
	}
	for _, path := range []string{
		"src/renderers/WebGLRenderer.js", "src/Carbon/Carbon.php", "internal/sem/search.go",
		// "builder" and "distance" merely CONTAIN the segment names; matching them would suppress
		// real answers in ordinary source.
		"src/builder/Assembler.java", "lib/distance/haversine.rb", "pkg/outbound/client.go",
	} {
		if impactBundlePath(path) {
			t.Fatalf("%q was wrongly treated as generated output", path)
		}
	}
}

func TestImpactRattleSeparatesContractsAndProofs(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("Rattle uses the Rust companion")
	}
	src, err := os.ReadFile("../sem/testdata/langmatrix/rattle/ledger.rt")
	if err != nil {
		t.Fatal(err)
	}
	repo := t.TempDir()
	write(t, repo, "ledger.rt", string(src))
	for _, format := range []string{"json", "text"} {
		var out bytes.Buffer
		if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, []string{"impact", "--repo", repo, "--symbol", "accepts", "--format", format}); err != nil {
			t.Fatal(err)
		}
		if format == "text" {
			for _, want := range []string{"Contracts (1)", "Proofs (1)", "ordinary (ledger.rt:", "reserve (ledger.rt:", "check (ledger.rt:"} {
				if !strings.Contains(out.String(), want) {
					t.Errorf("missing %q in %s", want, out.String())
				}
			}
			continue
		}
		var got impactResponse
		if err := json.Unmarshal(out.Bytes(), &got); err != nil {
			t.Fatal(err)
		}
		for name, part := range map[string]*impactSection{"ordinary": &got.Callers, "reserve": got.Contracts, "check": got.Proofs} {
			if part == nil || part.Total != 1 || len(part.Entries) != 1 || part.Entries[0].Endpoint.Name != name {
				t.Errorf("want only %s, got %+v", name, part)
			}
		}
	}
}

func TestImpactRattleAllDepthTextLimit(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("Rattle uses the Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "limits.rt", "fn target() {}\n"+
		"fn first() ghost x: { target } requires { target } { prove! { target } }\n"+
		"fn second() ghost y: { target } requires { target } { prove! { target } }\n")
	for _, limit := range []string{"1", "2"} {
		var out bytes.Buffer
		args := []string{"impact", "--repo", repo, "--symbol", "target", "--depth", "all", "--format", "text", "--limit", limit}
		if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, args); err != nil {
			t.Fatal(err)
		}
		for _, title := range []string{"Contracts", "Proofs", "Ghost uses"} {
			_, rest, found := strings.Cut(out.String(), title+" (2):\n")
			section, _, _ := strings.Cut(rest, "\n\n")
			want := 2
			if limit == "1" {
				want = 1
			}
			if !found || strings.Count(section, "(limits.rt:") != want || strings.Contains(section, "+1 more") != (limit == "1") {
				t.Fatalf("%s with limit %s:\n%s", title, limit, out.String())
			}
		}
	}
}

func TestImpactRattleGhostOnly(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("Rattle uses the Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "spec.rt", "ghost Budget = { ℕ };\nfn reserve() ghost cap: { Budget } {}\n")
	for _, depth := range []string{"2", "all"} {
		for _, format := range []string{"json", "text"} {
			var out bytes.Buffer
			args := []string{"impact", "--repo", repo, "--symbol", "Budget", "--depth", depth, "--format", format}
			if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, args); err != nil {
				t.Fatal(err)
			}
			if format == "text" {
				if !strings.Contains(out.String(), "Ghost uses (1)") || !strings.Contains(out.String(), "reserve (spec.rt:") {
					t.Errorf("depth %s missing ghost use in %s", depth, out.String())
				}
				continue
			}
			var got impactResponse
			if err := json.Unmarshal(out.Bytes(), &got); err != nil {
				t.Fatal(err)
			}
			part := got.GhostUses
			if part == nil || part.Total != 1 || len(part.Entries) != 1 || part.Entries[0].Endpoint.Name != "reserve" || got.Callers.Total != 0 {
				t.Fatalf("depth %s unexpected ghost uses in %s", depth, out.String())
			}
			if reason := impactDegenerateReason(got); reason != "" {
				t.Errorf("depth %s suppressed ghost use: %s", depth, reason)
			}
		}
	}
}
