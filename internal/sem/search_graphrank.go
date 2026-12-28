package sem

import (
	"context"
	"math"
	"path"
	"sort"
	"strings"
)

const (
	graphRankCandidateLimit  = 2000
	graphRankRelationLimit   = 100000
	graphRankTransitionLimit = 10000
	graphRankIterations      = 80
	graphRankTolerance       = 1e-8
)

type SearchRankingComponents struct {
	Lexical  float64 `json:"lexical"`
	Graph    float64 `json:"graph"`
	Combined float64 `json:"combined"`
}

type SearchRankingDiagnostics struct {
	Candidates     int     `json:"candidates"`
	Nodes          int     `json:"nodes"`
	InputRelations int     `json:"input_relations"`
	Transitions    int     `json:"transitions"`
	Iterations     int     `json:"iterations"`
	Residual       float64 `json:"residual"`
	Fallback       string  `json:"fallback,omitempty"`
}

type graphRankTransition struct {
	from, to int
	weight   float64
}

// Use the strongest evidence for each directed pair, including when a
// parameter type also appears as USES_TYPE. Reverse influence is half as
// strong. These transitions are local to ranking, never emitted as facts.
func graphRankTransitions(ctx context.Context, index map[string]int, relations []RelationRecord) ([]graphRankTransition, bool, error) {
	type pair struct{ from, to int }
	weights := make(map[pair]float64)
	for _, r := range relations {
		if err := ctx.Err(); err != nil {
			return nil, false, err
		}
		weight := r.Confidence
		if !(weight > 0 && weight <= 1) || RecursiveCall(r) {
			continue
		}
		switch r.Type {
		case "CALLS", "CONSTRUCTS", "ASYNC_CALLS":
		case "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE":
			weight *= .5
		default:
			continue
		}
		i, from := index[r.FromID]
		j, to := index[r.ToID]
		if !from || !to {
			continue
		}
		forward, reverse := pair{i, j}, pair{j, i}
		weights[forward] = max(weights[forward], weight)
		weights[reverse] = max(weights[reverse], .5*weight)
		if len(weights) > graphRankTransitionLimit {
			return nil, true, nil
		}
	}
	edges := make([]graphRankTransition, 0, len(weights))
	for p, weight := range weights {
		edges = append(edges, graphRankTransition{p.from, p.to, weight})
	}
	// Fix the floating-point summation order across providers and cache paths.
	sort.Slice(edges, func(i, j int) bool {
		if edges[i].from != edges[j].from {
			return edges[i].from < edges[j].from
		}
		return edges[i].to < edges[j].to
	})
	return edges, false, nil
}

// The restart distribution is also where dangling mass returns. With
// restart .25 the L1 contraction factor is at most .75 per iteration.
func personalizedPageRank(ctx context.Context, seeds []float64, edges []graphRankTransition, d *SearchRankingDiagnostics) ([]float64, error) {
	sum := 0.0
	for _, seed := range seeds {
		sum += seed
	}
	if sum == 0 {
		d.Fallback = "no_positive_seeds"
		return nil, nil
	}
	restart := make([]float64, len(seeds))
	for i, seed := range seeds {
		restart[i] = seed / sum
	}
	totals := make([]float64, len(seeds))
	for _, edge := range edges {
		totals[edge.from] += edge.weight
	}
	rank := append([]float64(nil), restart...)
	next := make([]float64, len(rank))
	for range graphRankIterations {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		dangling := 0.0
		for i, value := range rank {
			if totals[i] == 0 {
				dangling += value
			}
		}
		for i, seed := range restart {
			next[i] = (.25 + .75*dangling) * seed
		}
		for _, edge := range edges {
			next[edge.to] += .75 * rank[edge.from] * (edge.weight / totals[edge.from])
		}
		d.Iterations++
		d.Residual = 0
		for i := range next {
			d.Residual += math.Abs(next[i] - rank[i])
		}
		rank, next = next, rank
		if d.Residual < graphRankTolerance {
			return rank, nil
		}
	}
	d.Fallback = "iteration_bound"
	return nil, nil
}

// Rerank the final, already sorted semantic pool. No mutation until all
// bounds and convergence checks pass, so fallback retains even tie order.
func rerankSearchCandidates(ctx context.Context, candidates []searchCandidate, q searchQuery, snapshot ProviderSnapshot, graph *lazySearchGraph, components bool) (*SearchRankingDiagnostics, error) {
	return rerankWithRelationLimit(ctx, candidates, q, snapshot, graph, components, graphRankRelationLimit)
}

func rerankWithRelationLimit(ctx context.Context, candidates []searchCandidate, q searchQuery, snapshot ProviderSnapshot, graph *lazySearchGraph, components bool, relationLimit int) (*SearchRankingDiagnostics, error) {
	d := &SearchRankingDiagnostics{Candidates: len(candidates)}
	if len(candidates) > graphRankCandidateLimit {
		d.Fallback = "candidate_bound"
		return d, nil
	}
	pinned := make([]bool, len(candidates))
	hasPins := false
	paths := make(map[string]bool)
	for _, word := range strings.Fields(q.rawLower) {
		word = strings.Trim(word, ",:;()[]'\"\x60")
		word = strings.TrimPrefix(word, "./")
		paths[word] = true
		paths[strings.TrimSuffix(word, ".")] = true
	}
	index := make(map[string]int)
	nodes := make([]int, len(candidates))
	var seeds []float64
	maximum := 0.0
	for i, candidate := range candidates {
		r := candidate.result
		file := strings.ToLower(r.FilePath)
		if searchResultHasSignal(r, "exact-symbol") || paths[file] || paths[path.Base(file)] || file == strings.TrimSpace(q.rawLower) {
			pinned[i] = true
			hasPins = true
		}
		// Regions of one symbol share its strongest seed. Unattached regions
		// are separate dangling nodes. Negative path priors carry no mass.
		node, ok := index[r.SymbolID]
		if !ok {
			node = len(seeds)
			if r.SymbolID != "" {
				index[r.SymbolID] = node
			}
			seeds = append(seeds, 0)
		}
		nodes[i] = node
		seeds[node] = max(seeds[node], candidate.score)
		maximum = max(maximum, candidate.score)
	}
	d.Nodes = len(seeds)
	if maximum == 0 {
		d.Fallback = "no_positive_seeds"
		return d, nil
	}
	relations := snapshot.Relations
	if graph != nil {
		ids := make(map[string]bool, len(index))
		for id := range index {
			ids[id] = true
		}
		relations = graph.incidentLimit(ids, relationLimit+1)
		if graph.err != nil {
			return nil, errLazySearchGraph
		}
	}
	// Apply the same incident-row budget to the in-memory and indexed
	// readers. Neither unrelated files nor self-calls can disable ranking.
	if graph != nil {
		d.InputRelations = len(relations)
	} else {
		for _, r := range relations {
			if err := ctx.Err(); err != nil {
				return nil, err
			}
			_, from := index[r.FromID]
			_, to := index[r.ToID]
			if (from || to) && !RecursiveCall(r) {
				d.InputRelations++
				if d.InputRelations > relationLimit {
					break
				}
			}
		}
	}
	if d.InputRelations > relationLimit {
		d.Fallback = "input_relation_bound"
		return d, nil
	}
	edges, exceeded, err := graphRankTransitions(ctx, index, relations)
	if err != nil {
		return nil, err
	}
	if exceeded {
		d.Fallback = "transition_bound"
		return d, nil
	}
	d.Transitions = len(edges)
	if len(edges) == 0 {
		d.Fallback = "no_candidate_edges"
		return d, nil
	}
	rank, err := personalizedPageRank(ctx, seeds, edges, d)
	if err != nil || d.Fallback != "" {
		return d, err
	}
	peak := 0.0
	for _, value := range rank {
		peak = max(peak, value)
	}
	for i := range candidates {
		lexical, centrality := candidates[i].score/maximum, rank[nodes[i]]/peak
		combined := .8*lexical + .2*centrality
		var scores *SearchRankingComponents
		if components || hasPins && !pinned[i] {
			scores = &SearchRankingComponents{Lexical: lexical, Graph: centrality, Combined: combined}
		}
		if components {
			candidates[i].result.Ranking = scores
		}
		if !hasPins {
			candidates[i].score = combined * maximum
		} else if !pinned[i] {
			candidates[i].deferredGraphRank = scores
		}
	}
	if !hasPins {
		sortSearchCandidates(candidates)
	}
	return d, nil
}

// In a pool with exact hits, let current ranking fill the slots first.
// Moving even one earlier hit can consume the file quota of a later pin or
// change its diversity penalty. Reorder only movable semantic results after
// selection and sparse fusion. Preserve the score at each selected slot.
func applyDeferredGraphRank(selected []searchCandidate, q searchQuery) {
	var movable []searchCandidate
	for _, c := range selected {
		if c.deferredGraphRank != nil {
			c.score = c.deferredGraphRank.Combined
			movable = append(movable, c)
		}
	}
	if len(movable) < 2 {
		return
	}
	sortSearchCandidates(movable)
	// A new leading test must not undo fix-site promotion or move a pin.
	if selected[0].deferredGraphRank != nil {
		movable = promoteFixSiteOverLeadingTest(movable, q)
	}
	for i, c := range selected {
		if c.deferredGraphRank != nil {
			selected[i] = movable[0]
			selected[i].score = c.score
			movable = movable[1:]
		}
	}
}
