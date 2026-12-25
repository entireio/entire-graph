package cli

// Next-step hints for the JSON answers of neighbors, impact and def. Each is
// a follow-up command derived from the answer itself: narrowing an ambiguous
// name to one definition, or the lookup that answers the natural next
// question about the symbol found. They never repeat the query just answered.

func neighborNextSteps(response neighborResponse, flags neighborFlags) []nextStep {
	repoArgs := lookupRepoArgs(flags.Repo, flags.Worktree)
	if len(response.Matches) == 0 {
		return nil
	}
	first := response.Matches[0].Symbol
	selector := symbolSelectorArg(first)
	if response.DisambiguationRequired || response.FuzzyMatch {
		return []nextStep{newNextStep("narrow the answer to the first definition listed",
			append([]string{"neighbors", "--symbol", selector, "--relation", flags.Relation, "--direction", flags.Direction}, repoArgs...)...)}
	}
	steps := []nextStep{newNextStep("the full blast radius of changing this symbol",
		append([]string{"impact", "--symbol", selector}, repoArgs...)...)}
	return steps
}

func impactNextSteps(response impactResponse, flags impactFlags) []nextStep {
	repoArgs := lookupRepoArgs(flags.Repo, flags.Worktree)
	if response.Focus == nil {
		if len(response.Definitions) == 0 {
			return nil
		}
		return []nextStep{newNextStep("narrow the answer to the first definition listed",
			append([]string{"impact", "--symbol", symbolSelectorArg(response.Definitions[0])}, repoArgs...)...)}
	}
	selector := symbolSelectorArg(*response.Focus)
	var steps []nextStep
	if response.Callers.Total > 0 {
		steps = append(steps, newNextStep("trace callers two hops out with their call sites",
			append([]string{"neighbors", "--symbol", selector, "--direction", "in", "--depth", "2", "--format", "agent"}, repoArgs...)...))
	}
	if response.Focus.FilePath != "" {
		steps = append(steps, newNextStep("what else the focus's file defines and imports",
			append([]string{"file", response.Focus.FilePath}, repoArgs...)...))
	}
	return steps
}

func defNextSteps(response defResponse, flags defFlags) []nextStep {
	if len(response.Declarations) == 0 {
		return nil
	}
	repoArgs := lookupRepoArgs(flags.Repo, flags.Worktree)
	first := response.Declarations[0]
	selector := symbolSelectorArg(neighborEndpoint{Name: first.Name, QualifiedName: first.QualifiedName, FilePath: first.FilePath, StartLine: first.StartLine})
	return []nextStep{
		newNextStep("the blast radius of changing the first declaration",
			append([]string{"impact", "--symbol", selector}, repoArgs...)...),
		newNextStep("what else its file defines and imports",
			append([]string{"file", first.FilePath}, repoArgs...)...),
	}
}
