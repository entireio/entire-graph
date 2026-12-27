package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// `relation-diff` compares the relations of two views of the repository: by
// default the committed tree (HEAD) with the working tree, or any two
// revisions. A relation is keyed by its type and the stable IDs of its two
// ends, so it is added, removed, or changed (same key, different confidence or
// resolution). Stable IDs survive ordinary edits, so a moved function keeps its
// relations; a renamed one removes the old relations and adds new ones.

const defaultRelationDiffLimit = 100

// relationDiffDefaultExcluded are left out unless --relation names them:
// DEFINES and CONTAINS restate the symbol list the entity diff already
// compares, and FILE_CHANGES_WITH comes from history rather than source.
var relationDiffDefaultExcluded = []string{"CONTAINS", "DEFINES", "FILE_CHANGES_WITH"}

type relationDiffFlags struct {
	graphLookupFlags
	Base      string
	Head      string
	Relations []string
	Files     []string
}

type relationDiffEntry struct {
	Relation   string           `json:"relation"`
	From       neighborEndpoint `json:"from"`
	To         neighborEndpoint `json:"to"`
	Confidence float64          `json:"confidence"`
	Resolution string           `json:"resolution,omitempty"`
	Provenance string           `json:"provenance"`
	// BaseConfidence and BaseResolution are the base side of a changed
	// relation.
	BaseConfidence *float64 `json:"base_confidence,omitempty"`
	BaseResolution string   `json:"base_resolution,omitempty"`
}

type relationDiffResponse struct {
	Base            string                `json:"base"`
	BaseCommit      string                `json:"base_commit,omitempty"`
	Head            string                `json:"head"`
	HeadCommit      string                `json:"head_commit,omitempty"`
	Relations       []string              `json:"relations,omitempty"`
	Excluded        []string              `json:"excluded_relations,omitempty"`
	Files           []string              `json:"files,omitempty"`
	Added           []relationDiffEntry   `json:"added"`
	Removed         []relationDiffEntry   `json:"removed"`
	Changed         []relationDiffEntry   `json:"changed"`
	AddedTotal      int                   `json:"added_total"`
	RemovedTotal    int                   `json:"removed_total"`
	ChangedTotal    int                   `json:"changed_total"`
	Truncated       bool                  `json:"truncated"`
	PartialFailures []sem.PartialFailure  `json:"partial_failures"`
	Warnings        []sem.ProviderWarning `json:"warnings,omitempty"`
	NextSteps       []nextStep            `json:"next_steps,omitempty"`
}

func parseRelationDiffFlags(args []string) (relationDiffFlags, error) {
	flags := relationDiffFlags{graphLookupFlags: newGraphLookupFlags(defaultRelationDiffLimit)}
	for index := 0; index < len(args); index++ {
		arg := args[index]
		// --head takes a revision here, so it is read before the shared flags,
		// where it would select the committed tree.
		if arg == "--base" || arg == "--head" || arg == "--relation" || arg == "--file" {
			if index+1 >= len(args) {
				return flags, fmt.Errorf("%s requires a value", arg)
			}
			index++
			value := args[index]
			switch arg {
			case "--base", "--head":
				if err := validateRevision(arg, value); err != nil {
					return flags, err
				}
				if arg == "--base" {
					flags.Base = value
				} else {
					flags.Head = value
				}
			case "--relation":
				relations, err := appendRelationFilter(flags.Relations, value)
				if err != nil {
					return flags, err
				}
				flags.Relations = relations
			case "--file":
				flags.Files = append(flags.Files, value)
			}
			continue
		}
		if arg == "--submodules" || arg == "--nested-repo" {
			return flags, fmt.Errorf("unknown relation-diff flag %q", arg)
		}
		if arg == "--worktree" {
			return flags, errors.New("relation-diff compares the working tree when --head is not given; --worktree is not needed")
		}
		next, ok, err := flags.parseShared(args, index)
		if err != nil {
			return flags, err
		}
		if !ok {
			return flags, fmt.Errorf("relation-diff received unexpected argument %q", arg)
		}
		index = next
	}
	if flags.Base == "" {
		flags.Base = "HEAD"
	}
	return flags, flags.validateFormat("relation-diff")
}

func runRelationDiff(ctx context.Context, opts Options, args []string) error {
	flags, err := parseRelationDiffFlags(args)
	if err != nil {
		return err
	}
	repo, err := resolveRepo(ctx, opts.Env, flags.Repo)
	if err != nil {
		return err
	}
	if err := requireRangeRepoRoot(ctx, repo, "relation-diff"); err != nil {
		return err
	}
	base, err := loadRevisionSnapshot(ctx, opts, repo, flags.graphLookupFlags, flags.Base)
	if err != nil {
		return err
	}
	head, err := loadRevisionSnapshot(ctx, opts, repo, flags.graphLookupFlags, flags.Head)
	if err != nil {
		return err
	}
	response := buildRelationDiff(base, head, flags)
	response.Warnings = lookupWarnings(base, head)
	headIsHEAD := false
	if commit, _, err := gitutil.HeadCommitAndTree(ctx, repo); err == nil && flags.Head != "" {
		headIsHEAD = commit == head.Header.Commit
	}
	response.NextSteps = relationDiffNextSteps(response, flags, headIsHEAD)
	if flags.Format == "json" {
		err = writeLookupJSON(opts.Stdout, response)
	} else {
		err = writeRelationDiffText(termsafe.NewWriter(opts.Stdout), response)
	}
	return err
}

// loadRevisionSnapshot loads one side of the comparison: the working tree for
// an empty revision, the cached committed snapshot for HEAD's commit, and an
// uncached build for any other commit.
func loadRevisionSnapshot(ctx context.Context, opts Options, repo string, flags graphLookupFlags, revision string) (sem.ProviderSnapshot, error) {
	if revision == "" {
		flags.Worktree = true
		snapshot, _, err := loadGraphLookupSnapshot(ctx, opts, withRepo(flags, repo))
		return snapshot, err
	}
	commit, err := gitutil.RevParse(ctx, repo, revision+"^{commit}")
	if err != nil {
		return sem.ProviderSnapshot{}, fmt.Errorf("relation-diff: %q does not name a commit: %w", revision, err)
	}
	if head, _, headErr := gitutil.HeadCommitAndTree(ctx, repo); headErr == nil && head == commit {
		flags.Worktree = false
		snapshot, _, err := loadGraphLookupSnapshot(ctx, opts, withRepo(flags, repo))
		return snapshot, err
	}
	profile, err := parseProfile(flags.Profile)
	if err != nil {
		return sem.ProviderSnapshot{}, err
	}
	return sem.BuildProviderSnapshotAtRevision(ctx, repo, opts.Version, commit, sem.ProviderSnapshotOptions{
		NoNetwork:    true,
		IgnoreFiles:  flags.IgnoreFile,
		IncludeFiles: flags.IncludeFile,
		Profile:      profile,
	})
}

func withRepo(flags graphLookupFlags, repo string) graphLookupFlags {
	flags.Repo = repo
	return flags
}

type relationDiffKey struct {
	relation string
	from     string
	to       string
}

func buildRelationDiff(base, head sem.ProviderSnapshot, flags relationDiffFlags) relationDiffResponse {
	response := relationDiffResponse{
		Base: flags.Base, BaseCommit: base.Header.Commit, Head: flags.Head, HeadCommit: head.Header.Commit,
		Relations: flags.Relations,
		Added:     []relationDiffEntry{}, Removed: []relationDiffEntry{}, Changed: []relationDiffEntry{},
		PartialFailures: []sem.PartialFailure{},
	}
	if response.Head == "" {
		response.Head = "working tree"
		response.HeadCommit = ""
	}
	keep := func(relationType string) bool { return true }
	if len(flags.Relations) > 0 {
		wanted := map[string]bool{}
		for _, relation := range flags.Relations {
			wanted[relation] = true
		}
		keep = func(relationType string) bool { return wanted[strings.ToUpper(relationType)] }
	} else {
		response.Excluded = relationDiffDefaultExcluded
		excluded := map[string]bool{}
		for _, relation := range relationDiffDefaultExcluded {
			excluded[relation] = true
		}
		keep = func(relationType string) bool { return !excluded[strings.ToUpper(relationType)] }
	}
	baseEndpoints, headEndpoints := graphEndpoints(base), graphEndpoints(head)
	var files map[string]bool
	if len(flags.Files) > 0 {
		files = map[string]bool{}
		for _, file := range flags.Files {
			for _, snapshot := range []sem.ProviderSnapshot{base, head} {
				if record, ok := fileCardFile(snapshot, file); ok {
					files[record.Path] = true
				}
			}
			files[normalizeSymbolRefFile(file, head.Header.RepoRoot)] = true
		}
		response.Files = make([]string, 0, len(files))
		for file := range files {
			response.Files = append(response.Files, file)
		}
		sort.Strings(response.Files)
	}
	inFiles := func(endpoints map[string]neighborEndpoint, relation sem.RelationRecord) bool {
		if files == nil {
			return true
		}
		return files[endpointOrID(endpoints, relation.FromID).FilePath] || files[endpointOrID(endpoints, relation.ToID).FilePath]
	}
	index := func(snapshot sem.ProviderSnapshot, endpoints map[string]neighborEndpoint) map[relationDiffKey]sem.RelationRecord {
		out := map[relationDiffKey]sem.RelationRecord{}
		for _, relation := range snapshot.Relations {
			if !keep(relation.Type) || !inFiles(endpoints, relation) {
				continue
			}
			key := relationDiffKey{relation: relation.Type, from: relation.FromID, to: relation.ToID}
			if existing, ok := out[key]; !ok || relation.Confidence > existing.Confidence {
				out[key] = relation
			}
		}
		return out
	}
	before, after := index(base, baseEndpoints), index(head, headEndpoints)
	entry := func(relation sem.RelationRecord, endpoints map[string]neighborEndpoint) relationDiffEntry {
		return relationDiffEntry{
			Relation: relation.Type, From: endpointOrID(endpoints, relation.FromID), To: endpointOrID(endpoints, relation.ToID),
			Confidence: relation.Confidence, Resolution: relation.Resolution,
			Provenance: sem.EdgeProvenance(relation.Type, relation.Resolution),
		}
	}
	for key, relation := range after {
		previous, existed := before[key]
		switch {
		case !existed:
			response.Added = append(response.Added, entry(relation, headEndpoints))
		case previous.Confidence != relation.Confidence || previous.Resolution != relation.Resolution:
			changed := entry(relation, headEndpoints)
			confidence := previous.Confidence
			changed.BaseConfidence, changed.BaseResolution = &confidence, previous.Resolution
			response.Changed = append(response.Changed, changed)
		}
	}
	for key, relation := range before {
		if _, ok := after[key]; !ok {
			response.Removed = append(response.Removed, entry(relation, baseEndpoints))
		}
	}
	response.AddedTotal, response.RemovedTotal, response.ChangedTotal = len(response.Added), len(response.Removed), len(response.Changed)
	for _, list := range []*[]relationDiffEntry{&response.Added, &response.Removed, &response.Changed} {
		sortRelationDiffEntries(*list)
		if len(*list) > flags.Limit {
			*list = (*list)[:flags.Limit]
			response.Truncated = true
		}
	}
	seen := map[string]bool{}
	for _, failure := range append(append([]sem.PartialFailure{}, base.Header.PartialFailures...), head.Header.PartialFailures...) {
		key := failure.Code + "\x00" + failure.FilePath + "\x00" + failure.Detail
		if !seen[key] {
			seen[key] = true
			response.PartialFailures = append(response.PartialFailures, failure)
		}
	}
	return response
}

func sortRelationDiffEntries(entries []relationDiffEntry) {
	sort.SliceStable(entries, func(left, right int) bool {
		a, b := entries[left], entries[right]
		if a.From.FilePath != b.From.FilePath {
			return a.From.FilePath < b.From.FilePath
		}
		if a.From.ID != b.From.ID {
			return a.From.ID < b.From.ID
		}
		if a.Relation != b.Relation {
			return a.Relation < b.Relation
		}
		return a.To.ID < b.To.ID
	})
}

// relationDiffNextSteps suggests impact on a symbol the head side gained a
// relation to, read from the view the head side was: the working tree, or
// the committed tree when --head named HEAD's commit. impact cannot read any
// other commit, so a diff ending there suggests nothing.
func relationDiffNextSteps(response relationDiffResponse, flags relationDiffFlags, headIsHEAD bool) []nextStep {
	view := flags.view()
	switch {
	case flags.Head == "":
		view.Worktree = true
	case headIsHEAD:
		view.Worktree = false
	default:
		return nil
	}
	for _, entry := range response.Added {
		if entry.To.External || entry.To.FilePath == "" || entry.To.StartLine == 0 {
			continue
		}
		return []nextStep{suggest("blast radius of the first symbol that gained a relation", "impact", entry.To, view)}
	}
	return nil
}

func writeRelationDiffText(out io.Writer, response relationDiffResponse) error {
	var err error
	write := func(format string, args ...any) {
		if err == nil {
			_, err = fmt.Fprintf(out, format, args...)
		}
	}
	base := response.Base
	if response.BaseCommit != "" {
		base += " (" + shortCommit(response.BaseCommit) + ")"
	}
	head := response.Head
	if response.HeadCommit != "" {
		head += " (" + shortCommit(response.HeadCommit) + ")"
	}
	write("Relations %s -> %s: %d added, %d removed, %d changed\n", base, head, response.AddedTotal, response.RemovedTotal, response.ChangedTotal)
	if len(response.Excluded) > 0 {
		write("Not compared: %s (name them with --relation)\n", strings.Join(response.Excluded, ", "))
	}
	section := func(title, sign string, entries []relationDiffEntry, total int) {
		if total == 0 {
			return
		}
		write("\n%s (%d):\n", title, total)
		for _, entry := range entries {
			change := ""
			if entry.BaseConfidence != nil {
				change = fmt.Sprintf(" (was %s %.2f)", entry.BaseResolution, *entry.BaseConfidence)
			}
			write("%s %s -%s-> %s [%s %.2f]%s %s\n", sign, endpointDisplayName(entry.From), entry.Relation,
				endpointDisplayName(entry.To), entry.Resolution, entry.Confidence, change, endpointFileLine(entry.From))
		}
		if total > len(entries) {
			write("%s ... %d more (raise --limit)\n", sign, total-len(entries))
		}
	}
	section("Added", "+", response.Added, response.AddedTotal)
	section("Removed", "-", response.Removed, response.RemovedTotal)
	section("Changed", "~", response.Changed, response.ChangedTotal)
	if err == nil {
		appendLookupWarnings(out, response.Warnings)
	}
	return err
}

func shortCommit(commit string) string {
	if len(commit) > 12 {
		return commit[:12]
	}
	return commit
}
