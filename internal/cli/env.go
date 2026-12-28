package cli

import (
	"os"
	"path/filepath"
)

const (
	envMemoryLimitBytes = "ENTIRE_GRAPH_MEMORY_LIMIT_BYTES"
	envWorkers          = "ENTIRE_GRAPH_WORKERS"
	envCLIVersion       = "ENTIRE_CLI_VERSION"
	envRepoRoot         = "ENTIRE_REPO_ROOT"
	envPluginDataDir    = "ENTIRE_PLUGIN_DATA_DIR"
	// envReferenceBlocks turns the search reference blocks back on for a whole session, so an
	// interactive user does not have to add flags to every call. Its value is a comma-separated list
	// of `container-map`, `signature-types`, `type-card`, or `all`. See searchReferenceBlocks.
	envReferenceBlocks = "ENTIRE_GRAPH_REFERENCE_BLOCKS"
	// envVerifyBlock is the session-wide default for `--verify-block on|off`. An explicit flag wins.
	// It exists so an A/B harness can suppress the VERIFY block for a whole arm without editing the
	// agent's command line. See searchVerifyBlock.
	envVerifyBlock = "ENTIRE_GRAPH_VERIFY_BLOCK"
	// envPresearch names a file holding the payload for this session, computed BEFORE the agent
	// started. When it is set, `search` echoes those bytes instead of querying — see
	// echoPresearchPayload for the measurement that motivates it.
	//
	// envPresearchAlias is the same knob under the prefix the benchmark harness already uses for
	// every one of its search knobs (EG_TOPK, EG_DEEP, EG_MAXBYTES, EG_PROFILE), so the harness can
	// set it beside them; the ENTIRE_GRAPH_ name is the one this repo documents, and it wins.
	envPresearch      = "ENTIRE_GRAPH_PRESEARCH"
	envPresearchAlias = "EG_PRESEARCH"
	// envSearchSession names the file that carries ONE task's search state between calls. The CLI is
	// one-shot, so nothing else can tell the second search of a task from the first; setting it is
	// what turns the search echo on. See searchSession.
	envSearchSession = "EG_SEARCH_SESSION"
	// envMaxSearches is how many searches of that session actually run a query (default 1, `0`
	// disables the echo). See searchSession for the measurement.
	envMaxSearches = "EG_MAX_SEARCHES"
	// envTraceLoad, set to 1, makes a lookup verb (neighbors, def, impact, explain) write one
	// stderr line naming the load that served it, focused or full, so a test at the process
	// boundary can tell a focused read that failed quietly from one that answered. It is never
	// verb output and is not documented for users.
	envTraceLoad = "ENTIRE_GRAPH_TRACE_LOAD"
)

// cacheDirName is this provider's directory inside the platform's per-user cache
// root. It is namespaced by product, not by repository: the cache is keyed on the
// git tree hash, so one directory holds every repository's entries without them
// colliding.
const cacheDirName = "entire-graph"

// resolveCacheDir decides where the tree-hash record cache lives. An explicit
// --cache-dir wins, then the data directory Entire hands a plugin
// (ENTIRE_PLUGIN_DATA_DIR), and otherwise the platform's per-user cache
// directory — `os.UserCacheDir` is the convention: XDG_CACHE_HOME (or
// ~/.cache) on Unix, ~/Library/Caches on macOS, %LocalAppData% on Windows.
//
// That last step is the point. Committed-tree caching was implemented but
// inert for anyone who had not exported ENTIRE_PLUGIN_DATA_DIR by hand, so the
// documented "same tree hits" path never hit and every `--head` query re-parsed
// the repository from scratch. Only WHERE the cache lands is decided here.
// The provider verifies working-tree inputs before reusing a committed
// entry. --no-cache still disables the cache outright.
// A platform with no resolvable cache root falls back to the previous
// behaviour of not caching at all.
func resolveCacheDir(flagValue, pluginDataDir string) string {
	if flagValue != "" {
		return flagValue
	}
	if pluginDataDir != "" {
		return pluginDataDir
	}
	base, err := os.UserCacheDir()
	if err != nil || base == "" {
		return ""
	}
	return filepath.Join(base, cacheDirName)
}

// EntireEnv captures environment variables supplied by Entire when it dispatches
// an external plugin command.
type EntireEnv struct {
	MemoryLimitBytes string
	Workers          string
	CLIVersion       string
	RepoRoot         string
	PluginDataDir    string
	// ReferenceBlocks is the session-wide default for the off-by-default search reference blocks.
	ReferenceBlocks string
	// VerifyBlock is the session-wide default for whether search emits its VERIFY block ("on"/"off").
	VerifyBlock string
	// PresearchPath is the file holding this session's pre-computed search payload, or "" when the
	// caller has not pre-delivered one. See envPresearch.
	PresearchPath string
	// SearchSession is the state file for one task's searches; empty means the echo is off.
	SearchSession string
	// MaxSearches is how many of that task's searches run a query; empty means the default of 1.
	MaxSearches string
	// TraceLoad makes each lookup verb write which load served it to stderr
	// (traceLookupLoad). It is a test hook, not a user feature; see envTraceLoad.
	TraceLoad bool
}

func EnvFromOS() EntireEnv {
	presearch := os.Getenv(envPresearch)
	if presearch == "" {
		presearch = os.Getenv(envPresearchAlias)
	}
	return EntireEnv{
		MemoryLimitBytes: os.Getenv(envMemoryLimitBytes),
		Workers:          os.Getenv(envWorkers),
		CLIVersion:       os.Getenv(envCLIVersion),
		RepoRoot:         os.Getenv(envRepoRoot),
		PluginDataDir:    os.Getenv(envPluginDataDir),
		ReferenceBlocks:  os.Getenv(envReferenceBlocks),
		VerifyBlock:      os.Getenv(envVerifyBlock),
		PresearchPath:    presearch,
		SearchSession:    os.Getenv(envSearchSession),
		MaxSearches:      os.Getenv(envMaxSearches),
		TraceLoad:        os.Getenv(envTraceLoad) == "1",
	}
}

func valueOrUnset(value string) string {
	if value == "" {
		return "<unset>"
	}
	return value
}
