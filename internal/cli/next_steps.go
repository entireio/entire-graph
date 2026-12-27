package cli

// Next-step hints for the JSON answers of neighbors, impact and def. Each is
// a follow-up command derived from the answer itself: narrowing an ambiguous
// name to one definition, or the lookup that answers the natural next
// question about the symbol found. They never repeat the query just answered.

func neighborNextSteps(response neighborResponse, flags neighborFlags) []nextStep {
	view := flags.view()
	if len(response.Matches) == 0 {
		return nil
	}
	first := response.Matches[0].Symbol
	if response.DisambiguationRequired || response.FuzzyMatch {
		args := []string{"--relation", flags.Relation, "--direction", flags.Direction}
		if flags.In != "" {
			args = append(args, "--in", string(flags.In))
		}
		return []nextStep{suggest("narrow the answer to the first definition listed", "neighbors", first, view, args...)}
	}
	return []nextStep{suggest("the full blast radius of changing this symbol", "impact", first, view)}
}

func impactNextSteps(response impactResponse, flags impactFlags) []nextStep {
	view := flags.view()
	if response.Focus == nil {
		if len(response.Definitions) == 0 {
			return nil
		}
		return []nextStep{suggest("narrow the answer to the first definition listed", "impact", response.Definitions[0], view)}
	}
	var steps []nextStep
	if response.Callers.Total > 0 {
		steps = append(steps, suggest("trace callers two hops out with their call sites", "neighbors", *response.Focus, view, "--direction", "in", "--depth", "2", "--format", "agent"))
	}
	if response.Focus.FilePath != "" {
		steps = append(steps, newNextStep("what else the focus's file defines and imports",
			append([]string{"file", "--path", response.Focus.FilePath}, view.args()...)...))
	}
	return steps
}

func defNextSteps(response defResponse, flags defFlags) []nextStep {
	if len(response.Declarations) == 0 {
		return nil
	}
	view := flags.view()
	first := response.Declarations[0]
	declaration := neighborEndpoint{Name: first.Name, QualifiedName: first.QualifiedName, Kind: first.Kind, FilePath: first.FilePath, StartLine: first.StartLine}
	return []nextStep{
		suggest("the blast radius of changing the first declaration", "impact", declaration, view),
		newNextStep("what else its file defines and imports", append([]string{"file", "--path", first.FilePath}, view.args()...)...),
	}
}

func (flags neighborFlags) view() lookupView {
	return lookupView{checkoutFlags: flags.checkoutFlags, Repo: flags.Repo, Worktree: flags.Worktree, Profile: flags.Profile, CacheDir: flags.CacheDir, IgnoreFile: flags.IgnoreFile, IncludeFile: flags.IncludeFile}
}

func (flags impactFlags) view() lookupView {
	return lookupView{checkoutFlags: flags.checkoutFlags, Repo: flags.Repo, Worktree: flags.Worktree, Profile: flags.Profile, CacheDir: flags.CacheDir, IgnoreFile: flags.IgnoreFile, IncludeFile: flags.IncludeFile}
}

func (flags defFlags) view() lookupView {
	return lookupView{checkoutFlags: flags.checkoutFlags, Repo: flags.Repo, Worktree: flags.Worktree, Profile: flags.Profile, CacheDir: flags.CacheDir, IgnoreFile: flags.IgnoreFile, IncludeFile: flags.IncludeFile}
}
