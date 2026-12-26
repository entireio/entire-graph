package cli

import (
	"cmp"
	"math"
	"slices"

	"github.com/entireio/entire-graph/internal/sem"
)

// Callers that reach the focus only through another symbol. A call through a
// base type may dispatch to an override, so a method's blast radius includes
// the callers of every method it overrides or implements. A type's blast radius
// includes the callers of its members, which is where most calls to it land.
const (
	impactThroughBaseDetail   = "through base"
	impactThroughMemberDetail = "through member"
)

// impactThrough is one symbol whose callers count as callers of the focus.
// Steps lead from the focus to it in stored relation direction.
type impactThrough struct {
	id     string
	name   string
	detail string
	state  sem.EvidenceState
	steps  []impactPathStep
}

// impactOverrideLevels bounds the override chain impact follows up from a
// method, one OVERRIDES edge per level. The focused store read
// (impactLookupFocus) loads exactly these levels, so both stop at the same
// place.
const impactOverrideLevels = 8

func impactThroughSymbols(snapshot sem.ProviderSnapshot, focus sem.SymbolRecord, endpoints map[string]neighborEndpoint) []impactThrough {
	overrides := map[string][]sem.RelationRecord{}
	for _, relation := range snapshot.Relations {
		if relation.Type == "OVERRIDES" && relation.FromID != relation.ToID {
			overrides[relation.FromID] = append(overrides[relation.FromID], relation)
		}
	}
	var through []impactThrough
	seen := map[string]bool{focus.ID: true}
	// A caller through the base type may reach another override instead, so
	// such a caller is never better than partial evidence.
	frontier := []impactThrough{{id: focus.ID, state: sem.EvidencePartial}}
	for depth := 0; depth < impactOverrideLevels && len(frontier) > 0; depth++ {
		var next []impactThrough
		for _, node := range frontier {
			edges := overrides[node.id]
			slices.SortFunc(edges, func(a, b sem.RelationRecord) int {
				return cmp.Or(cmp.Compare(a.ToID, b.ToID), compareImpactEdges(a, b))
			})
			for _, edge := range edges {
				endpoint, ok := endpoints[edge.ToID]
				if seen[edge.ToID] || !ok || endpoint.External {
					continue
				}
				seen[edge.ToID] = true
				steps := append(slices.Clip(node.steps), impactPathStep{
					FromID: edge.FromID, ToID: edge.ToID, Relation: edge.Type, Direction: "out",
					Resolution: edge.Resolution, Confidence: edge.Confidence, Evidence: edge.Evidence,
					EvidenceDropped: edge.EvidenceDropped, WarningCodes: edge.WarningCodes,
				})
				base := impactThrough{
					id: edge.ToID, name: endpointDisplayName(endpoint), detail: impactThroughBaseDetail,
					state: sem.WorstEvidenceState(node.state, sem.RelationEvidenceState(edge)), steps: steps,
				}
				through = append(through, base)
				next = append(next, base)
			}
		}
		frontier = next
	}
	switch focus.Kind {
	case "method", "function", "constructor":
		// A nested function is not called through its enclosing function.
		return through
	}
	for _, symbol := range snapshot.Symbols {
		if symbol.ContainerID != focus.ID || symbol.ID == focus.ID || seen[symbol.ID] {
			continue
		}
		switch symbol.Kind {
		case "method", "function", "constructor":
		default:
			continue
		}
		seen[symbol.ID] = true
		// Membership is read off the symbol records, not inferred.
		through = append(through, impactThrough{
			id: symbol.ID, name: endpointDisplayName(endpointForSymbol(symbol)), detail: impactThroughMemberDetail,
			state: sem.EvidenceConfirmed,
			steps: []impactPathStep{{FromID: focus.ID, ToID: symbol.ID, Relation: "CONTAINS", Direction: "out", Confidence: 1}},
		})
	}
	return through
}

func impactThroughIDs(through []impactThrough) []string {
	ids := make([]string, len(through))
	for i, t := range through {
		ids[i] = t.id
	}
	return ids
}

func (t impactThrough) path() impactPath {
	weakest := 1.0
	for _, step := range t.steps {
		weakest = math.Min(weakest, step.Confidence)
	}
	return impactPath{Steps: slices.Clone(t.steps), WeakestConfidence: weakest}
}
