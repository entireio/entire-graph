package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"runtime"
	"sort"
	"strconv"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// The whole-graph lookups (file, path, entry-points, cycles) share one
// flag set and one load: each reads every relation of some family, so none of
// them can be served by a focused subgraph, and each answers from the full
// snapshot a cached lookup already keeps.

// graphLookupFlags is the flag set the whole-graph lookups share.
type graphLookupFlags struct {
	checkoutFlags
	Repo         string
	Format       string
	Profile      string
	Worktree     bool
	CacheDir     string
	DisableCache bool
	IgnoreFile   []string
	IncludeFile  []string
	Limit        int
}

// graphLookupValueFlags are the shared flags that take a value, for argnorm.
var graphLookupValueFlags = []string{"--repo", "--format", "--profile", "--cache-dir", "--ignore-file", "--include-file", "--limit"}

func newGraphLookupFlags(limit int) graphLookupFlags {
	return graphLookupFlags{Format: "text", Profile: "full", Worktree: true, Limit: limit}
}

// parseShared consumes args[index] when it is one of the shared flags. It
// reports the index of the last argument it consumed and whether it consumed
// any.
func (flags *graphLookupFlags) parseShared(command string, args []string, index int) (int, bool, error) {
	value := func() (string, int, error) {
		if index+1 >= len(args) {
			return "", index, fmt.Errorf("%s requires a value", args[index])
		}
		return args[index+1], index + 1, nil
	}
	var err error
	switch args[index] {
	case "--repo":
		flags.Repo, index, err = value()
	case "--format":
		flags.Format, index, err = value()
	case "--profile":
		flags.Profile, index, err = value()
	case "--cache-dir":
		flags.CacheDir, index, err = value()
	case "--ignore-file":
		var item string
		item, index, err = value()
		flags.IgnoreFile = append(flags.IgnoreFile, item)
	case "--submodules", "--nested-repo":
		if !supportsCheckouts(command) {
			return index, false, nil
		}
		index, err = flags.parseCheckout(args, index)
	case "--include-file":
		var item string
		item, index, err = value()
		flags.IncludeFile = append(flags.IncludeFile, item)
	case "--limit":
		flags.Limit, index, err = searchPositiveIntFlag(args, index)
	case "--head":
		flags.Worktree = false
	case "--worktree":
		flags.Worktree = true
	case "--no-cache":
		flags.DisableCache = true
	default:
		return index, false, nil
	}
	return index, true, err
}

func (flags graphLookupFlags) validateFormat(command string) error {
	if flags.Format != "text" && flags.Format != "json" {
		return fmt.Errorf("%s --format must be text or json, got %q", command, flags.Format)
	}
	return nil
}

// loadGraphLookupSnapshot returns the context bound to this snapshot so
// the answer checks working files against the same selected commits.
func loadGraphLookupSnapshot(ctx context.Context, opts Options, flags graphLookupFlags) (sem.ProviderSnapshot, context.Context, error) {
	ctx, repo, err := flags.resolveCheckout(ctx, opts.Env, flags.Repo)
	if err != nil {
		return sem.ProviderSnapshot{}, ctx, err
	}
	snapshot, _, err := loadRepoLookupSnapshot(ctx, opts, repo, flags)
	return snapshot, ctx, err
}

// loadRepoLookupSnapshot uses the caller's resolved repository and selection.
// Historical comparisons pass a parent-only context for both sides.
func loadRepoLookupSnapshot(ctx context.Context, opts Options, repo string, flags graphLookupFlags) (sem.ProviderSnapshot, string, error) {
	profile, err := parseProfile(flags.Profile)
	if err != nil {
		return sem.ProviderSnapshot{}, "", err
	}
	cacheDir := resolveRepoCacheDir(ctx, repo, flags.CacheDir, opts.Env.PluginDataDir)
	snapshot, _, err := loadLookupSnapshot(ctx, repo, opts.Version, sem.ProviderSnapshotOptions{
		NoNetwork:    true,
		Worktree:     flags.Worktree,
		IgnoreFiles:  flags.IgnoreFile,
		IncludeFiles: flags.IncludeFile,
		Profile:      profile,
	}, cacheDir, flags.DisableCache, lookupFocus{}, opts.Env.TraceLoad, opts.Stderr)
	return snapshot, repo, err
}

// lookupWarnings is a fresh copy of the snapshots' own warnings, without
// repeats, so an answer keeps diagnostics such as W_FILE_LIMIT that say its
// records may be incomplete. The slice is fresh because a cached snapshot's
// header may share its backing array.
func lookupWarnings(snapshots ...sem.ProviderSnapshot) []sem.ProviderWarning {
	var warnings []sem.ProviderWarning
	seen := map[string]bool{}
	for _, snapshot := range snapshots {
		for _, warning := range snapshot.Header.Warnings {
			key := warning.Code + "\x00" + warning.FilePath + "\x00" + warning.Detail
			if !seen[key] {
				seen[key] = true
				warnings = append(warnings, warning)
			}
		}
	}
	return warnings
}

// graphEndpoints maps every file, symbol and external ID of a snapshot to the
// endpoint neighbors reports for it.
func graphEndpoints(snapshot sem.ProviderSnapshot) map[string]neighborEndpoint {
	endpoints := make(map[string]neighborEndpoint, len(snapshot.Files)+len(snapshot.Symbols)+len(snapshot.Externals))
	for _, file := range snapshot.Files {
		endpoints[file.ID] = endpointForFile(file)
	}
	for _, symbol := range snapshot.Symbols {
		endpoints[symbol.ID] = endpointForSymbol(symbol)
	}
	for _, external := range snapshot.Externals {
		endpoints[external.ID] = endpointForExternal(external)
	}
	return endpoints
}

// endpointOrID is the endpoint an ID names, or a bare endpoint carrying the ID
// when the snapshot holds no record for it.
func endpointOrID(endpoints map[string]neighborEndpoint, id string) neighborEndpoint {
	if endpoint, ok := endpoints[id]; ok {
		return endpoint
	}
	return neighborEndpoint{ID: id, Name: id}
}

// endpointFileLine renders "path:line", "path", or "" for an endpoint.
func endpointFileLine(endpoint neighborEndpoint) string {
	switch {
	case endpoint.FilePath == "":
		return ""
	case endpoint.StartLine > 0:
		return endpoint.FilePath + ":" + strconv.Itoa(endpoint.StartLine)
	default:
		return endpoint.FilePath
	}
}

// relationDetail is the first written detail a relation's evidence carries:
// the call text for a call, the import spelling for an import.
func relationDetail(relation sem.RelationRecord) string {
	for _, evidence := range relation.Evidence {
		if evidence.Detail != "" {
			return evidence.Detail
		}
	}
	return ""
}

// relationCallLine is the line of a call inside its caller. A call's evidence
// names the caller's body span and the written call, not the call's line, so
// the line is recovered the way neighbors recovers it (resolveCallSite). 0
// when the relation is not a call or the call cannot be found in the source.
func relationCallLine(read lineReader, relation sem.RelationRecord) int {
	if read == nil {
		return 0
	}
	for _, evidence := range relation.Evidence {
		// call_site, its variants such as imported_call_site, and
		// go_route_handler_call.
		if evidence.StartLine <= 0 || (evidence.Kind != "call_site" && !strings.HasSuffix(evidence.Kind, "_call_site") && evidence.Kind != "go_route_handler_call") {
			continue
		}
		if site, found := resolveCallSite(read, evidence.FilePath, callTokenFromDetail(evidence.Detail, ""), evidence.StartLine, evidence.EndLine); found {
			return site.Line
		}
		return 0
	}
	return 0
}

// nextStep is one follow-up command a JSON answer suggests. Args is the exact
// argument vector after "entire graph"; Command is the same command spelled
// for a POSIX shell, omitted where no safe spelling exists (shellQuoteArgument).
type nextStep struct {
	Command string   `json:"command,omitempty"`
	Args    []string `json:"args"`
	Reason  string   `json:"reason"`
}

func newNextStep(reason string, args ...string) nextStep {
	step := nextStep{Args: args, Reason: reason}
	words := []string{"entire", "graph"}
	for _, arg := range args {
		quoted, ok := shellQuoteArgument(runtime.GOOS, arg)
		if !ok {
			return step
		}
		words = append(words, quoted)
	}
	step.Command = strings.Join(words, " ")
	return step
}

// symbolSelectorArgs selects one definition in a suggested command: its name
// with --file, --line and --kind, the spelling the ambiguity listing prints.
// The bare <file>:<line> form would select every definition on that line.
// An endpoint without a location is selected by name alone.
func symbolSelectorArgs(endpoint neighborEndpoint) []string {
	name := endpoint.Name
	if name == "" {
		name = endpointDisplayName(endpoint)
	}
	if endpoint.External || endpoint.FilePath == "" || endpoint.StartLine <= 0 {
		return []string{"--symbol", endpointDisplayName(endpoint)}
	}
	args := []string{"--symbol", name, "--file", endpoint.FilePath, "--line", strconv.Itoa(endpoint.StartLine)}
	if endpoint.Kind != "" {
		args = append(args, "--kind", endpoint.Kind)
	}
	return args
}

// lookupView is the repository view an answer read: the repository, the
// tree (working or committed), and the index variant (profile, cache
// directory and policy files).
type lookupView struct {
	checkoutFlags
	Repo        string
	Worktree    bool
	Profile     string
	CacheDir    string
	IgnoreFile  []string
	IncludeFile []string
}

// args carries the view into a suggested command, so following the
// suggestion reads the same index the answer came from.
func (view lookupView) args() []string {
	var args []string
	if view.Repo != "" {
		args = append(args, "--repo", view.Repo)
	}
	if !view.Worktree {
		args = append(args, "--head")
	}
	// full is the default of every command a suggestion names.
	if view.Profile != "" && view.Profile != "full" {
		args = append(args, "--profile", view.Profile)
	}
	if view.CacheDir != "" {
		args = append(args, "--cache-dir", view.CacheDir)
	}
	if view.submodules {
		args = append(args, "--submodules")
	}
	for _, name := range view.nested {
		args = append(args, "--nested-repo", name)
	}
	for _, file := range view.IgnoreFile {
		args = append(args, "--ignore-file", file)
	}
	for _, file := range view.IncludeFile {
		args = append(args, "--include-file", file)
	}
	return args
}

func (flags graphLookupFlags) view() lookupView {
	return lookupView{checkoutFlags: flags.checkoutFlags, Repo: flags.Repo, Worktree: flags.Worktree, Profile: flags.Profile, CacheDir: flags.CacheDir, IgnoreFile: flags.IgnoreFile, IncludeFile: flags.IncludeFile}
}

// suggest is newNextStep for a command about one definition: verb, the
// definition's selector, extra arguments, then the view.
func suggest(reason, verb string, endpoint neighborEndpoint, view lookupView, extra ...string) nextStep {
	args := append([]string{verb}, symbolSelectorArgs(endpoint)...)
	args = append(append(args, extra...), view.args()...)
	return newNextStep(reason, args...)
}

// writeLookupJSON writes one JSON answer the way the other lookups do.
func writeLookupJSON(out io.Writer, value any) error {
	encoder := json.NewEncoder(termsafe.NewJSONWriter(out))
	encoder.SetEscapeHTML(false)
	return encoder.Encode(value)
}

// sortEndpoints orders endpoints by file, line, then display name.
func sortEndpoints(endpoints []neighborEndpoint) {
	sort.SliceStable(endpoints, func(left, right int) bool {
		a, b := endpoints[left], endpoints[right]
		if a.FilePath != b.FilePath {
			return a.FilePath < b.FilePath
		}
		if a.StartLine != b.StartLine {
			return a.StartLine < b.StartLine
		}
		return endpointDisplayName(a) < endpointDisplayName(b)
	})
}
