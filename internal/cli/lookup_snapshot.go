package cli

import (
	"context"
	"fmt"
	"io"
	"path/filepath"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
)

type impactBatchKey struct{}

// A full working-tree snapshot can answer every symbol in the batch. A
// focused read only covers its own symbol and must never be reused here.
type impactBatch struct {
	full     *sem.ProviderSnapshot
	cacheHit bool
}

// lookupFocus is what one lookup verb reads from the graph: the subgraph to
// load (docs/perf/focus-read-sets.md lists each verb's) and the verb's own
// exact resolution, which decides whether that subgraph can answer.
type lookupFocus struct {
	focus sem.SnapshotFocus
	// resolvesExactly reports whether the verb's exact resolution finds every
	// name it was asked for in snapshot. Nil means the verb never falls back
	// to a fuzzy match, so any focused snapshot answers it.
	resolvesExactly func(snapshot sem.ProviderSnapshot) bool
}

// loadLookupSnapshot loads the snapshot a lookup verb (neighbors, def, impact,
// explain) answers from, with LoadOrBuildProviderSnapshot's results. It asks
// the sidecar for the focused subgraph the verb reads and, when the sidecar
// cannot serve it, gets the full snapshot from the same call.
//
// Exact resolution matches the same symbols on a focused snapshot as on the
// full one: the focus's starting set holds every symbol an exact answer can
// name. The fuzzy ladder an exact miss falls to ranks over every symbol, so
// when resolvesExactly finds nothing in the focused snapshot it is dropped and
// the full snapshot is loaded, and the verb then runs exactly as it always has.
//
// A focused snapshot is read-only and local to the verb that asked for it. Its
// slices are partial, so it must never reach a cache write, a preloaded full
// snapshot, or the selective derivation `query` builds from one. The verb
// reads it, answers, and drops it.
//
// With traceLoad (EntireEnv.TraceLoad) it writes one line to stderr naming the
// load that served the verb, focused or full (traceLookupLoad).
func loadLookupSnapshot(ctx context.Context, repo, version string, options sem.ProviderSnapshotOptions,
	cacheDir string, disableCache bool, lookup lookupFocus, traceLoad bool, stderr io.Writer) (sem.ProviderSnapshot, bool, error) {
	batch, _ := ctx.Value(impactBatchKey{}).(*impactBatch)
	if options.Worktree && batch != nil && batch.full != nil {
		return *batch.full, batch.cacheHit, nil
	}
	// One hash of the gz entry serves the focused attempt and the fallback.
	ctx = sem.WithLookupDigestMemo(ctx)
	lookup.focus.Accept = lookup.resolvesExactly
	snapshot, focused, cacheHit, err := sem.LoadFocusedProviderSnapshot(ctx, repo, version, options, cacheDir, disableCache, lookup.focus)
	if err == nil && options.Worktree && batch != nil && !focused {
		batch.full, batch.cacheHit = &snapshot, cacheHit
	}
	if err == nil && traceLoad {
		traceLookupLoad(stderr, focused)
	}
	return snapshot, cacheHit, err
}

// traceLookupLoad writes the ENTIRE_GRAPH_TRACE_LOAD line. It is a test hook at
// the process boundary: tests read it to tell which load served a lookup, so a
// focused read that fails quietly cannot hide behind the full load's identical
// answer. It goes to stderr only, never into verb output.
func traceLookupLoad(stderr io.Writer, focused bool) {
	if stderr == nil {
		return
	}
	load := "full"
	if focused {
		load = "focused"
	}
	fmt.Fprintf(stderr, "entire-graph: index load %s\n", load)
}

// focusSelectors are the --file and --kind filters a focus narrows its starting
// set by, spelled as exact resolution compares them (parseSymbolRef): --file
// normalised against the root the snapshot will carry as Header.RepoRoot,
// which is filepath.Abs of the repo the verb loads, and --kind trimmed. A root
// that cannot be resolved drops the --file filter, which only widens the set.
func focusSelectors(repo, file, kind string) (string, string) {
	kind = strings.TrimSpace(kind)
	root, err := filepath.Abs(repo)
	if err != nil {
		return "", kind
	}
	return normalizeSymbolRefFile(file, root), kind
}

// symbolResolvesExactly is the exact half of neighbors' and impact's name
// resolution (resolveFocusSymbolsOrFuzzy without the ladder).
func symbolResolvesExactly(snapshot sem.ProviderSnapshot, symbol, file string, line int, kind string) bool {
	ref := parseSymbolRef(symbol, file, line, kind, snapshot.Header.RepoRoot, snapshotFilePaths(snapshot))
	return len(resolveFocusSymbols(snapshot.Symbols, ref)) > 0
}

// impactCallTypes and impactTouchTypes are the relation families impact
// reads: the call family (impactCallRelation), and the type family
// (impactTypeRelation) with DATA_FLOWS and the READS_FIELD of its readers.
var (
	impactCallTypes  = []string{"CALLS", "CONSTRUCTS", "ASYNC_CALLS"}
	impactTouchTypes = []string{"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "DATA_FLOWS", "READS_FIELD", sem.ContractReference, sem.ProofReference, sem.GhostUse}
	// Value users need their own test markers because the caller walk
	// never visits sources reached only by the terminal reference hop.
	valueUseHop = sem.FocusHop{Types: []string{valueReferenceRelation}, In: true, Terminal: true, SourceTests: true}
	// testScopeHop reads the outgoing TESTS edges of the symbols the previous
	// hop reached, so a caller that is test code only by scope (a Rust
	// #[cfg(test)] module) is classified as a test. See markTestScopedEndpoints.
	testScopeHop = sem.FocusHop{Types: []string{"TESTS"}, Out: true, Terminal: true}
)

// neighborLookupFocus reads one hop of the requested relation, in the
// requested directions, from the symbols --file and --kind select, and the
// outgoing TESTS edges of the symbols it reaches. --depth 2 pairs the focus's
// own incoming and outgoing edges, so it needs no second hop.
// repo is the repository the verb loads.
func neighborLookupFocus(flags neighborFlags, repo string) lookupFocus {
	types := flags.relations()
	if slices.Contains(types, "CALLS") && !slices.Contains(types, "CONSTRUCTS") {
		types = append(types, "CONSTRUCTS")
	}
	hops := []sem.FocusHop{{Types: types, In: flags.Direction != "out", Out: flags.Direction != "in"}, testScopeHop}
	if flags.countsValueReferences() {
		hops = append([]sem.FocusHop{valueUseHop}, hops...)
	}
	file, kind := focusSelectors(repo, flags.File, flags.Kind)
	return lookupFocus{
		focus: sem.SnapshotFocus{
			Names: []string{flags.Symbol},
			Hops:  hops,
			File:  file,
			Kind:  kind,
		},
		resolvesExactly: func(snapshot sem.ProviderSnapshot) bool {
			// An exact hit outside --in must still fall back to the full
			// inventory for fuzzy matches inside the directory.
			return symbolResolvesExactly(flags.scopedSnapshot(snapshot), flags.Symbol, flags.File, flags.Line, flags.Kind)
		},
	}
}

// impactLookupFocus reads the call, type and data-flow edges touching the
// focus and the imports of it, then one more hop of incoming calls per extra level of --depth, plus
// the focus's container, siblings and members. The caller hops also start from
// the methods the focus overrides and from its members. Only callers are walked further:
// the callee and type hops are terminal, so a focus that calls a function with
// ten thousand callers, or a type ten thousand functions use, does not load
// their callers too. The focus is the symbols --file and --kind select, so
// `--symbol init --file x.c` does not walk every other init. repo is the
// repository the verb loads.
func impactLookupFocus(flags impactFlags, repo string) lookupFocus {
	// The two-hop sidecar view lacks incoming type and TESTS edges. An
	// empty focus selects the full snapshot without allocating N hops.
	if flags.deepImpact() {
		return lookupFocus{}
	}
	hops := []sem.FocusHop{
		{Types: impactTouchTypes, In: true, Out: true, Terminal: true},
		{Types: impactCallTypes, Out: true, Terminal: true},
		// A function value ends a path without adding its users to the caller walk.
		valueUseHop,
		// What imports the focus: the importers of a dependency record.
		{Types: []string{"IMPORTS"}, In: true, Terminal: true},
		// Blood service needers and providers.
		{Types: []string{"RESOURCE_DEPENDS_ON", "IMPLEMENTS", "CONFIGURES"}, In: true, Terminal: true, FrontierLanguage: "Blood", FrontierKind: "service"},
	}
	// Callers through an overridden method or a member count as callers of
	// the focus (impact_through.go), so the caller hops start from those too.
	for range impactOverrideLevels {
		hops = append(hops, sem.FocusHop{Types: []string{"OVERRIDES"}, Out: true, Widen: true})
	}
	hops = append(hops,
		sem.FocusHop{Types: []string{"CONTAINS"}, Out: true, Widen: true},
		sem.FocusHop{Types: impactCallTypes, In: true},
		testScopeHop,
	)
	for depth := 2; depth <= flags.Depth; depth++ {
		hops = append(hops, sem.FocusHop{Types: impactCallTypes, In: true}, testScopeHop)
	}
	file, kind := focusSelectors(repo, flags.File, flags.Kind)
	return lookupFocus{
		focus: sem.SnapshotFocus{Names: []string{flags.Symbol}, Hops: hops, Kinship: true, File: file, Kind: kind},
		resolvesExactly: func(snapshot sem.ProviderSnapshot) bool {
			return symbolResolvesExactly(snapshot, flags.Symbol, flags.File, flags.Line, flags.Kind)
		},
	}
}

// defLookupFocus reads every spelling of every name, their members,
// supertypes and subtypes, the members' OVERRIDES, and the supertypes'
// members. One snapshot answers all the names, so it is kept only when every
// one of them resolves by name, including case variants.
func defLookupFocus(flags defFlags, names []string) lookupFocus {
	var forms []string
	for _, name := range names {
		forms = append(forms, defQualifiedNameForms(name)...)
	}
	return lookupFocus{
		focus: sem.SnapshotFocus{
			Names: forms,
			Hops: []sem.FocusHop{
				{Types: []string{"CONTAINS", "EXTENDS", "INHERITS", "IMPLEMENTS"}, In: true, Out: true},
				{Types: []string{"OVERRIDES"}, Out: true},
			},
			Kinship: true,
		},
		resolvesExactly: func(snapshot sem.ProviderSnapshot) bool {
			index := &defIndex{symbols: snapshot.Symbols, filePaths: snapshotFilePaths(snapshot), repoRoot: snapshot.Header.RepoRoot}
			for _, name := range names {
				query := flags
				query.Symbol = name
				if matches, _ := index.resolveSpelling(query); len(matches) == 0 {
					return false
				}
			}
			return true
		},
	}
}

// explainLookupFocus reads the candidates' same-named symbols and their
// containers. Explain matches names exactly and has no fuzzy ladder, so a
// focused snapshot always answers it.
func explainLookupFocus(candidates []explainCandidate) lookupFocus {
	names := make([]string, 0, len(candidates))
	for _, candidate := range candidates {
		names = append(names, candidate.Name)
	}
	return lookupFocus{focus: sem.SnapshotFocus{Names: names, Kinship: true}}
}
