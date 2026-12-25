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

// The whole-graph lookups (file, path, unresolved, entry-points) share one
// flag set and one load: each reads every relation of some family, so none of
// them can be served by a focused subgraph, and each answers from the full
// snapshot a cached lookup already keeps.

// graphLookupFlags is the flag set the whole-graph lookups share.
type graphLookupFlags struct {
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
func (flags *graphLookupFlags) parseShared(args []string, index int) (int, bool, error) {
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

// loadGraphLookupSnapshot loads the full snapshot the whole-graph lookups
// answer from, through the same cache as neighbors and impact. The returned
// repo is the one the command resolved.
func loadGraphLookupSnapshot(ctx context.Context, opts Options, flags graphLookupFlags) (sem.ProviderSnapshot, string, error) {
	repo, err := resolveRepo(ctx, opts.Env, flags.Repo)
	if err != nil {
		return sem.ProviderSnapshot{}, "", err
	}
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
		// call_site, and its variants such as imported_call_site.
		if evidence.StartLine <= 0 || (evidence.Kind != "call_site" && !strings.HasSuffix(evidence.Kind, "_call_site")) {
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

// symbolSelectorArg is the `--symbol` value that selects one definition: its
// <file>:<line> address when it has one, else its name.
func symbolSelectorArg(endpoint neighborEndpoint) string {
	if endpoint.FilePath != "" && endpoint.StartLine > 0 && !endpoint.External {
		return endpoint.FilePath + ":" + strconv.Itoa(endpoint.StartLine)
	}
	return endpointDisplayName(endpoint)
}

// lookupRepoArgs carries --repo and --head into a suggested command, so the
// suggestion reads the same repository view the answer did.
func lookupRepoArgs(repo string, worktree bool) []string {
	args := []string{"--repo", repo}
	if repo == "" {
		args = nil
	}
	if !worktree {
		args = append(args, "--head")
	}
	return args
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
