package cli

import (
	"fmt"
	"io"
	"strings"
)

// This file is the single source of truth for `entire graph` help. The CLI is a
// hand-rolled dispatcher (see root.go), so instead of a framework we keep a small
// registry of commandDoc values and render both the grouped root listing and the
// per-command detail view from it. Adding a command here (and to the Run switch)
// is what makes it show up in help and answer `--help`.

const (
	stalledOutputNote  = "A stalled stdout reader can block output indefinitely. Resume reading or press Ctrl+C to interrupt the command."
	streamOutputNote   = "\n\n" + stalledOutputNote + " An NDJSON stream without its final summary is incomplete."
	relationFilterNote = "\n\n--relation takes relation types in any case, comma-separated or repeated, and keeps the union. An unknown type is an error that lists the valid ones, as is a value that names no type; capabilities --json lists them as supported_relation_types."
	analysisBudgetNote = " If --max-seconds cuts analysis short, the partial result includes W_ANALYSIS_BUDGET_EXCEEDED warnings about skipped work."
	diffComparisonNote = "\n\nBy default the two tips are compared (base..head), so work that reached base after head branched off is listed as head's change, often as removals. <base>...<head> or --merge-base compares head with the merge base of base and head instead, like `git diff base...head`, and notes it as W_MERGE_BASE_COMPARISON. When head was merged into base, that range is empty, so head is compared with its merge base with the first parent of the merge that brought it in (all of head's own commits, none of base's) and W_MERGED_BRANCH_FALLBACK says so; a head on base's first-parent history (no commits of its own, or fast-forwarded) leaves no record of its range, so nothing is compared. A shallow clone missing the merge base is reported as such. Changed files the diff does not analyze (lockfiles and other files outside the graph index, inventory-only languages, files with no parser) are listed under \"Changed, not analysed\" and carried in --json as W_CHANGED_NOT_ANALYZED or the warning that skipped them."
)

// cmdGroup buckets commands in the root listing by what the user is trying to do.
type cmdGroup int

const (
	groupSetup   cmdGroup = iota // set up the graph with a coding agent
	groupInspect                 // query the graph to locate/understand code
	groupAnalyze                 // change/risk analysis and reporting
	groupMeta                    // help, diagnostics, and version info
)

// groupTitles are the section headers, rendered in this order.
var groupOrder = []cmdGroup{groupSetup, groupInspect, groupAnalyze, groupMeta}

var groupTitles = map[cmdGroup]string{
	groupSetup:   "Set up your agent",
	groupInspect: "Inspect the graph",
	groupAnalyze: "Analyze changes & more",
	groupMeta:    "Help & diagnostics",
}

type flagDoc struct {
	name string // e.g. "--top-k"
	arg  string // value placeholder, empty for boolean flags, e.g. "n"
	def  string // default value shown as "(default: X)", empty to omit
	desc string
}

var workersFlagDoc = flagDoc{name: "--workers", arg: "n", desc: "Set parser workers (default: physical cores, subject to CPU and memory limits). Overrides " + envWorkers}

type argDoc struct {
	name string // e.g. "<checkpoint-id>"
	desc string
}

type commandDoc struct {
	name     string
	group    cmdGroup
	summary  string   // one line, shown in the root listing
	usage    []string // one or more usage lines
	long     string   // detail paragraph(s) shown under Usage
	args     []argDoc
	flags    []flagDoc
	examples []string
	aliasOf  string // if set, this command renders the target's help
	hidden   bool   // aliases are not listed in the root help
}

// intro is the one-line description printed above the root command listing.
const intro = "entire graph adds a deterministic, no-egress code graph to Entire checkpoints."

// commandDocs is the ordered registry. Every command dispatched in root.go's Run
// switch has an entry here (TestRegistryMatchesDispatch enforces the parity).
var commandDocs = []commandDoc{
	{
		name:    "health",
		group:   groupMeta,
		summary: "Report committed-tree indexing health, including healthy results",
		usage:   []string{"entire graph health [--repo path] [--format json] [--refresh] [--strict]"},
		long:    "Reports unique flagged source files, percentages, the inclusive 5% degradation threshold, language and diagnostic breakdowns, affected files and parser diagnostic locations. Documentation, configuration and data do not dilute the source denominator. Intentional skips are listed separately; stronger unsafe and unusable-graph safeguards still apply. Parser limitations do not establish invalid source code.\n\nDefaults to committed HEAD and the full profile. Reuses a matching index or builds one, announcing the build on stderr. --refresh rebuilds and invalidates derived query caches. Older health calculations are invalidated by cache versioning. Matching means the same tree, profile, provider and indexing policy; it does not include uncommitted source edits. doctor remains the provider capability check.",
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--json", desc: "Emit structured health JSON instead of text"},
			workersFlagDoc,
			{name: "--refresh", desc: "Rebuild even when a matching index exists"},
			{name: "--strict", desc: "Exit 4 when any file failed to analyze or health is not ok; the report is still printed"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Index profile"},
			{name: "--cache-dir", arg: "path", desc: "Override the shared index cache directory"},
			{name: "--format", arg: "text|json|auto", def: "text", desc: "Report format"},
			{name: "--head", desc: "Accepted for symmetry; health always uses committed HEAD"},
			{name: "--no-network", desc: "Accepted for symmetry; health is always local-only"},
			{name: "--ignore-file", arg: "path", desc: "Extra exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (repeatable)"},
		},
		examples: []string{"entire graph health", "entire graph health --repo . --json", "entire graph health --refresh"},
	},
	// ── Set up your agent ────────────────────────────────────────────────
	{
		name:    "setup",
		group:   groupSetup,
		summary: "Install the shared agent guide or manage a Codex-only installation",
		usage: []string{
			"entire graph setup [--repo path] [--strict | --normal] [--no-claude-hook] [--statusline | --no-statusline] [--dry-run]",
			"entire graph setup detect",
			"entire graph setup install codex [--repo path] [--dry-run]",
			"entire graph setup uninstall codex [--repo path] [--dry-run]",
		},
		long: "setup detect checks for codex on PATH without running it. You can install or remove the guide even if Codex is absent.\n\n" +
			"setup install codex manages AGENTS.md and .entire/agent-guide.md. setup uninstall codex undoes only what that installation owns. " +
			"Each action leaves CLAUDE.md, Claude Code settings and .git/info/exclude alone. Use --dry-run to preview which paths it would create, update or remove.\n\n" +
			"Standard setup writes a shared guide and managed references in AGENTS.md and CLAUDE.md. It preserves repository Graph/Brain activation and the saved guidance mode. --strict saves mandatory tool-use rules for all enabled products; --normal resets to normal guidance. New repositories default to normal. A file that already holds the rendered bytes is not rewritten or opened for writing, a managed block that differs only by blank lines at its edges is kept, an AGENTS.md or CLAUDE.md that is not UTF-8 is refused, and the row says when the guide it replaced held hand edits. Without --repo the home folder is never taken as the repository.\n\n" +
			"Standard setup also registers a Claude Code SubagentStart hook (entire graph hook claude-subagent-start) in the per-user .claude/settings.local.json (in a linked worktree, the main checkout's, which Claude Code reads there, unless the main checkout is the home folder), merged into existing settings and added once. When no repository ignore rule matches that file, setup adds it to .git/info/exclude so it stays untracked. Claude Code's Explore and Plan subagents do not load CLAUDE.md; the hook gives them the graph directive. --no-claude-hook skips it.\n\n" +
			"The Claude Code status line (entire graph statusline: this session's estimated graph tokens, never prices) is opt-in and goes in the same file. At a terminal setup asks before installing it, defaulting to no; without a terminal it installs it only with --statusline. It does not ask when ours is already installed, or when .claude/settings.local.json, .claude/settings.json or ~/.claude/settings.json already defines another: a project-local status line overrides the shared and user ones, so setup keeps that one and writes nothing. --statusline installs ours anyway, overriding a shared or user line in this repository; a status line already in settings.local.json is never replaced. A settings file that cannot be read skips the status line (not the guides) unless --statusline is given. --no-statusline skips it without reading any settings, and a skip never removes a status line installed earlier.\n\n" +
			"For standard setup, --dry-run lists the absolute paths that setup would create or change, including .git/info/exclude when needed. It performs the same checks without writing or prompting. If setup would ask about the status line, the preview marks it undecided. Pass --statusline or --no-statusline to choose.",
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Repository to update (default: current repo)"},
			{name: "--strict", desc: "Save strict guidance for all enabled products (exclusive with --normal)"},
			{name: "--normal", desc: "Save normal guidance for all enabled products (exclusive with --strict)"},
			{name: "--no-claude-hook", desc: "Do not register the Claude Code SubagentStart hook in .claude/settings.local.json"},
			{name: "--statusline", desc: "Install the status line without asking, even when .claude/settings.json or ~/.claude/settings.json defines another (exclusive with --no-statusline)"},
			{name: "--no-statusline", desc: "Do not install the Claude Code status line in .claude/settings.local.json"},
			{name: "--dry-run", desc: "List the paths this action would create, update or remove without writing"},
		},
		examples: []string{
			"entire graph setup --repo .",
			"entire graph setup --repo . --dry-run",
			"entire graph setup install codex --repo . --dry-run",
			"entire graph setup uninstall codex --repo . --dry-run",
		},
	},
	{
		name:     "hook",
		group:    groupSetup,
		hidden:   true,
		summary:  "Serve a coding-agent hook (run by the agent, not by hand)",
		usage:    []string{"entire graph hook claude-subagent-start < event.json"},
		long:     "claude-subagent-start reads a Claude Code SubagentStart event on stdin and prints {\"hookSpecificOutput\":{\"hookEventName\":\"SubagentStart\",\"additionalContext\":...}} carrying the compact graph directive, so subagents that do not load CLAUDE.md (Explore, Plan) still learn to use the graph. It prints nothing unless the event's cwd (else the current directory) is inside a git work tree, never builds an index, and fails open: malformed input prints nothing and exits 0. setup registers it.",
		examples: []string{`echo '{"hook_event_name":"SubagentStart","cwd":"'"$PWD"'","agent_type":"Explore"}' | entire graph hook claude-subagent-start`},
	},
	{
		name:    "statusline",
		group:   groupSetup,
		summary: "Render the Claude Code status line (run by Claude Code, not by hand)",
		usage:   []string{"entire graph statusline [--cache-dir path] < status.json"},
		long: "Reads Claude Code's status line JSON on stdin and prints at most two lines. Line 1 shows only what you act on: when HEAD has a committed-tree index, the graph's size as `index` reported it for that entry (full before fast), \"N nodes | M edges\" with the numbers written in full (nodes are symbols only, not files or external endpoints); when HEAD has none (full or fast profile), \"index N commits behind\" if a first-parent ancestor at most 5 commits back has one, else \"not indexed\", followed by \"run entire graph index\"; then, once the session has made a graph lookup, two estimated token figures from `stats --transcript` for the same session, gross (gross_covered_est_tokens) and net (modeled_balance_est_tokens, which can be negative; shown only when stats has a comparison). Line 2 is the context window's used percentage, omitted while Claude Code reports none. Token estimates only, never prices. Whole segments are dropped from the right to fit COLUMNS (default 120); NO_COLOR drops the colours.\n\n" +
			"The repository is workspace.project_dir, else workspace.current_dir, else cwd, walked up to its checkout root; outside a checkout it prints nothing. The computed figures are cached under <cache-dir>/statusline/, keyed on every in-scope transcript file's size and mtime, HEAD's tree and this binary. Any failure prints nothing and exits 0.",
		flags: []flagDoc{
			{name: "--cache-dir", arg: "path", desc: "Cache root holding the index and the status line figures"},
		},
		examples: []string{`echo '{"transcript_path":"/path/to/session.jsonl","workspace":{"project_dir":"'"$PWD"'"}}' | entire graph statusline`},
	},
	{
		name:    "agent-guide",
		group:   groupSetup,
		summary: "Print the coding-agent operating guide",
		usage:   []string{"entire graph agent-guide [--repo path] [--strict | --normal]"},
		long:    "Previews the same repository-specific workflow setup would install, without writing files. Inherits the saved guidance mode; --strict and --normal override this preview only. Save a mode with `setup --strict` or `setup --normal`. Outside a repository, prints standalone Graph guidance (normal unless --strict is supplied).",
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Project root (default: host repository or nearest repository)"},
			{name: "--strict", desc: "Preview strict guidance without saving (exclusive with --normal)"},
			{name: "--normal", desc: "Preview normal guidance without saving (exclusive with --strict)"},
		},
		examples: []string{"entire graph agent-guide"},
	},
	{
		name:    "index",
		group:   groupSetup,
		summary: "Build/warm a committed-tree cache variant for matching queries",
		usage:   []string{"entire graph index --repo . [--head] [--force] [--strict] [--workers n] [--profile syntax-only|fast|full] [--cache-dir path] [--report GRAPH_REPORT.md [--force-report]] [--format text|json|auto]"},
		long: "Prebuilds a durable, complete committed-tree snapshot. Later --head searches/neighbors can reuse it when caching is enabled and they resolve the same cache directory, profile, and ordered ignore/include inputs, with unchanged input-file contents and .graphignore. index defaults to full while query defaults to fast, so a default index does not warm a default query --head. Re-running index refreshes that cache variant: an unchanged tree hits, while a changed tree rebuilds. Pass --force to rebuild and overwrite the entry even when the tree is unchanged.\n\n" +
			"At a terminal it draws a live progress bar on stderr (only when it actually builds — a cache hit returns instantly) and prints a readable summary; piped or with --format json it emits the schema-versioned JSON summary that agents and CI consume. --report writes a human-readable GRAPH_REPORT.md rendered from the snapshot, so the same tree always renders the same bytes. The cache defaults to the platform per-user cache dir (macOS ~/Library/Caches/entire-graph; XDG_CACHE_HOME or ~/.cache elsewhere); --cache-dir and ENTIRE_PLUGIN_DATA_DIR override it.\n\n" +
			"A repo-root .graphignore (gitignore syntax) is honored by every graph command, on top of .gitignore. It must be UTF-8 text (a UTF-16 or other non-UTF-8 file is an error), and its rules match non-ASCII names in either Unicode normal form. Use it for tracked-but-vendored/generated sources — e.g. tree-sitter parser.c blobs — that otherwise surface as E_FILE_TOO_LARGE/E_PARSE_ERROR partial failures and a \"degraded\" completeness. Oversized/minified skips also no longer count toward \"degraded\" on their own.",
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Repository to index (default: current repo)"},
			{name: "--head", desc: "Accepted for symmetry with the query commands; index is always HEAD-only, so this is a no-op"},
			workersFlagDoc,
			{name: "--force", desc: "Rebuild the cache even if the tree is unchanged"},
			{name: "--strict", desc: "Exit 4 when any file failed to analyze or health is not ok; the partial graph is still cached and reported"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Parsing depth; full favors call-graph correctness"},
			{name: "--cache-dir", arg: "path", desc: "Override the committed-tree cache directory"},
			{name: "--report", arg: "path", desc: "Write a Markdown graph report, creating missing directories and leaving identical content untouched"},
			{name: "--force-report", desc: "Allow --report to replace an unrelated file or an annotated report"},
			{name: "--format", arg: "text|json|auto", def: "auto", desc: "Summary format; auto = text at a terminal, json when piped"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style rules to exclude paths (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist, repeatable)"},
		},
		examples: []string{
			"entire graph index --repo . --head",
			"entire graph index --repo . --head --format json",
		},
	},
	{
		name:    "capabilities",
		group:   groupSetup,
		summary: "List parsed languages, relation types, and features",
		usage:   []string{"entire graph capabilities --json"},
		long:    "Feature-detection surface: which languages are semantically parsed vs inventory-only (file records but no relations), the relation types supported, and enabled features. Check this before assuming a language has semantic relations.",
		flags: []flagDoc{
			{name: "--json", desc: "Required; emits the capabilities report as JSON"},
		},
		examples: []string{"entire graph capabilities --json"},
	},

	// ── Inspect the graph ────────────────────────────────────────────────
	{
		name:    "store",
		group:   groupInspect,
		summary: "Resolve the read-only committed-tree code store for local consumers",
		usage:   []string{`entire graph store [--repo path] [--profile full] [--cache-dir path] [--ignore-file path] [--include-file path]`},
		long:    "Returns a JSON descriptor containing the current committed-tree SQLite path, entry digest, provider metadata and counts. It never builds an index. A missing or incompatible store returns store_unavailable=true. Build the matching cache variant with entire graph index --head; the store is written by default and ENTIRE_GRAPH_SEARCH_STORE=0 disables automatic reads and writes. This command can still read an existing store. Consumers must open read-only and verify the entry digest; see docs/store-contract.md.",
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Indexing profile of the store to read (match the index that built it)"},
			{name: "--cache-dir", arg: "path", desc: "Cache directory holding the store (default: plugin data dir, else user cache dir)"},
			{name: "--ignore-file", arg: "path", desc: "Additional ignore file; repeatable, must match the indexed policy"},
			{name: "--include-file", arg: "path", desc: "Additional include file; repeatable, must match the indexed policy"},
		},
		examples: []string{`entire graph store --repo . --profile full`},
	},
	{
		name:    "context",
		group:   groupSetup,
		summary: "Task-relevant symbols, relations, and test suggestions from the committed-tree store (JSON)",
		usage: []string{
			`entire graph context --repo . --task "<task text>" [--limit N] [--tests-limit N] [--relations-limit N] [--allow-ancestor N] [--profile full] [--cache-dir path] [--ignore-file path] [--include-file path]`,
			`entire graph context --repo . --task-file <path|-> [flags]`,
		},
		long: "The delegation surface for downstream consumers such as Entire Brain's brief: task text in, the store's ranked task-relevant symbols plus their relation fan-out and test suggestions out, as one JSON document. It reads ONLY the committed tree's sqlite store sidecar — it never parses and never builds — so latency is bounded by indexed reads (measured ~0.5s on a 52k-symbol repository).\n\n" +
			"The store sidecar is written by default when the cache variant is built (`entire graph index --head`, or a cold `--head` lookup); ENTIRE_GRAPH_SEARCH_STORE=0 disables automatic reads and writes. This command can still read an existing store. Without one (or with a stale one), the response carries store_unavailable=true with empty lists, so a consumer degrades exactly as it would with the plugin absent instead of paying a parse.\n\n" +
			"--allow-ancestor N (opt-in, at most 5) answers an exact miss from the newest of the N nearest first-parent ancestors that has a store under the same provider version and ignore policy, provided the paths changed since then are known completely and number at most 5% of its indexed files. Every symbol, test and relation in a changed file is withheld, and the response carries a typed stale block (ancestor_commit, ancestor_tree, commits_behind, changed_files, excluded_records). Without the block the answer is exact. A refused ancestor returns the exact miss unchanged. `graph store` never serves an ancestor.",
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--ignore-file", arg: "path", desc: "Additional ignore file; repeatable, must match the indexed policy"},
			{name: "--include-file", arg: "path", desc: "Additional include file; repeatable, must match the indexed policy"},
			{name: "--task", arg: "text", desc: "Task text to find context for"},
			{name: "--task-file", arg: "path", desc: "Read the task from a file or - for stdin (up to 1 MiB). Use in place of --task"},
			{name: "--limit", arg: "N", def: "12", desc: "Maximum symbols returned"},
			{name: "--tests-limit", arg: "N", def: "6", desc: "Maximum test suggestions returned"},
			{name: "--relations-limit", arg: "N", def: "200", desc: "Maximum relations returned; highest confidence kept, relations_truncated signals a cut"},
			{name: "--allow-ancestor", arg: "N", def: "0", desc: "On an exact miss, serve a first-parent ancestor's store up to N (max 5) commits back, changed files withheld, marked by a stale block"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Indexing profile of the store to read (match the index that built it)"},
			{name: "--cache-dir", arg: "path", desc: "Cache directory holding the store (default: plugin data dir, else user cache dir)"},
		},
		examples: []string{
			`entire graph context --repo . --task "add a kind filter flag to the recall command"`,
			`entire graph context --repo . --task-file - < task.txt`,
		},
	},
	{name: "search", aliasOf: "query", hidden: true},
	{
		name:    "query",
		group:   groupInspect,
		summary: "Find the code for a task from a plain-language query (start here)",
		usage: []string{
			`entire graph query --query "issue or concept" --repo . [--in <dir>] [--top-k 10] [--format text|json|ndjson|agent] [--head] [--profile fast|full] [--deep]`,
			`entire graph query --query-file <path|-> [flags]`,
			`entire graph query [flags] "issue or concept"`,
		},
		long: "Ranked source regions for a plain-language description, with source and file:line inline, budgeted to drop straight into context. This is the first move for almost every locate task.\n\n" +
			"By default query returns: ranked candidate fix sites (top hits as full function bodies), RELATED SITES, the COVERING TEST plus other tests over the same code (ALSO COVERING), SAME-CONCEPT LITERAL (every place the concept is named, tagged EDIT/CONSUMER/DOC), a VERIFY line (the narrowest test command for the file), and a CLOSED-SET WARNING when a switch over a sealed set would fail at runtime. The three reference blocks (container map, signature types, declaration card) are OFF by default because they cost turns in agent sessions; --reference-blocks all turns them on for interactive reading.\n\n" +
			"--verify-block off (or --omit-verify, or " + envVerifyBlock + "=off) removes the VERIFY block and nothing else: the test command and the run-once/fix/stop advice that rides with it. That advice would help an agent with no tool just as much, so it exists for fair A/B comparisons (both arms get it, or neither). JSON then omits verify_command and reports stats.verify_omitted. In agent format the freed bytes go to ranked results under the same --max-context-bytes, so off is a different selection, not the on payload with lines deleted.\n\n" +
			"--top-k caps normal results, including automatic related sites and covering tests, without changing retrieval strategy. Explicit --callee-hop may add called-helper results beyond that cap, under its existing byte-budget and ranked-source protections. --deep additionally runs the exhaustive sparse (BM25) pass and fuses it with the semantic ranking (slower, reads every eligible file).\n\n" +
			"Ranking returns one region per unit, which is right for code and wrong for whole prose documents: one markdown document can hold the answer across several distant regions. So for prose the unit is the SECTION, not the file — a document's headed sections are ranked against every other section on their own scores, exactly as independent files would be (--document-resolution ranks a document as one unit instead). Separately, and on prose of any shape including headed documents, when fewer distinct units match than --top-k asked for, the spare slots are spent returning finer regions of the same document as results of their own (multi-resolution retrieval) — strictly additive, so it never displaces a unit and never breaches --max-context-bytes. --single-resolution turns that off. The two stack: a headed document can be ranked by section AND have spare slots filled with promoted passages, so a prose payload may carry both.",
		flags: []flagDoc{
			{name: "--query", arg: "text", desc: "The task or bug in one plain sentence; alternatively supply one final argument"},
			{name: "--query-file", arg: "path", desc: "Read the query from a file or - for stdin (up to 1 MiB). Use in place of inline text"},
			{name: "--repo", arg: "path", desc: "Repository to search (default: current repo)"},
			{name: "--in", arg: "dir", desc: "Search under this repository-relative directory before ranking. Exit 1 if no files are indexed there"},
			{name: "--top-k", arg: "n", def: "10", desc: "Maximum normal results, including related/covering entries (--callee-hop may add helpers)"},
			{name: "--format", arg: "text|json|ndjson|agent", def: "json", desc: "Output format; text is tiered for reading, agent is compact"},
			{name: "--head", desc: "Search committed objects directly. The default checks working-tree inputs before reusing the committed cache"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "fast", desc: "Parsing depth; use full for bug-fix/locate (call-graph active)"},
			{name: "--ranking", arg: "current|graph", def: "current", desc: "Experimental graph mode reranks semantic candidates before selection with personalized PageRank. JSON includes component scores"},
			{name: "--deep", desc: "Also run the exhaustive BM25 pass and fuse it (slower)"},
			{name: "--callee-hop", desc: "Add called-helper results beyond --top-k, subject to byte-budget and ranked-source protections"},
			{name: "--single-resolution", desc: "One result per ranked unit; do not spend spare slots on finer regions of a prose document"},
			{name: "--document-resolution", desc: "Rank a prose document as one unit; do not rank its sections separately"},
			{name: "--max-context-bytes", arg: "n", def: "24576", desc: "Output byte budget; 0 = unbounded. Unset with --format agent: the smallest of 4096/8192/16384 that shows the top hit whole, else 24576"},
			{name: "--reference-blocks", arg: "all|container-map,signature-types,type-card", desc: "Turn reference blocks back on (off by default)"},
			{name: "--verify-block", arg: "on|off", def: "on", desc: "off removes the VERIFY block (suggested test command plus its run/fix/stop advice) in every format; exists for fair A/B comparisons against an arm with no tool. Env: " + envVerifyBlock},
			{name: "--omit-verify", desc: "Shorthand for --verify-block off"},
			{name: "--max-indexed-files", arg: "n", desc: "Bound cold-search parsing to N files"},
			{name: "--index-all-files", desc: "Widen cold-search parsing to every file"},
			{name: "--cache-dir", arg: "path", desc: "Override the committed-tree cache directory"},
			{name: "--no-cache", desc: "Disable the committed-tree cache"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
		},
		examples: []string{
			`entire graph query --repo . --format text "token refresh returns 401"`,
			`entire graph query --repo . --query-file task.txt --format text`,
			`entire graph query --repo . --query "token refresh returns 401" --format text --top-k 8`,
			`entire graph query --repo . --query "csv export ordering" --profile full`,
			`entire graph query --repo . --in internal/cli --top-k 3 "parse arguments"`,
		},
	},
	{
		name:    "neighbors",
		group:   groupInspect,
		summary: "Who calls this / what does it call (targeted relations)",
		usage:   []string{"entire graph neighbors --symbol NAME|<file>:<line> --repo . [--in <dir>] [--relation TYPE[,TYPE...]] [--direction both|in|out] [--depth 1|2] [--limit 20]"},
		long: "Direct incoming/outgoing relations for one symbol, with definition locations, plus bounded two-hop paths at --depth 2. Use it when you want one specific relation/direction; for the full blast radius of a change, prefer impact.\n\n" +
			"Select a definition with --symbol <file>:<line>, or --symbol NAME plus --file/--line/--kind when a name is ambiguous. The ambiguity error prints the exact selector for each definition it found.\n\n" +
			"Repeat --symbol to ask about several symbols in one call: each is answered as its own lookup, in order (JSON one object per line, text under a \"== name ==\" header), and --max-context-bytes is shared evenly. JSON answers carry next_steps: follow-up commands derived from the answer." + relationFilterNote,
		flags: []flagDoc{
			{name: "--symbol", arg: "NAME|<file>:<line>", desc: "Symbol to inspect (required; repeatable)"},
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--in", arg: "dir", desc: "Limit definitions and neighbors to this repository-relative directory. Exit 1 if no files are indexed there"},
			{name: "--file", arg: "path", desc: "Disambiguate an ambiguous name by file"},
			{name: "--line", arg: "n", desc: "Disambiguate by line"},
			{name: "--kind", arg: "kind", desc: "Disambiguate by symbol kind"},
			{name: "--relation", arg: "TYPE[,TYPE...]", def: "CALLS", desc: "Relation types to follow (case-insensitive; CALLS includes CONSTRUCTS)"},
			{name: "--direction", arg: "both|in|out", def: "both", desc: "in = callers, out = callees"},
			{name: "--depth", arg: "1|2", def: "1", desc: "Hops to traverse"},
			{name: "--limit", arg: "n", def: "20", desc: "Max neighbors per direction"},
			{name: "--format", arg: "json|text|agent", desc: "Output format"},
			{name: "--max-context-bytes", arg: "n", def: "16384", desc: "Output byte budget for agent format"},
			{name: "--internal-only", desc: "Drop unresolved external endpoints"},
			{name: "--exclude-tests", desc: "Drop test-only neighbors"},
			{name: "--head", desc: "Query the committed tree (cached)"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Parsing depth"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
		},
		examples: []string{
			"entire graph neighbors --repo . --symbol validateToken --relation CALLS --direction in",
			"entire graph neighbors --repo . --symbol validateToken --direction out --depth 2",
			"entire graph neighbors --repo . --in internal/cli --symbol parseNeighborFlags --direction in",
		},
	},
	{
		name:    "impact",
		group:   groupInspect,
		summary: "One-shot blast radius for changing a symbol",
		usage:   []string{"entire graph impact --symbol NAME|<file>:<line> --repo . [--depth N|all] [--limit 15] [--format text|json]"},
		long: "The default overview shows callers up to two hops away, callees, types, data flows, co-change and siblings. Depths above two and all trace incoming calls, constructors and type dependencies to covering tests. Tests end a path. Missing paths cannot establish that a change is safe.\n\n" +
			"Ambiguous names return the definition list; rerun with --file/--line/--kind (or --symbol <file>:<line>) to pick one.\n\n" +
			"Repeat --symbol to analyze several symbols in one call, as neighbors does. JSON answers carry next_steps.",
		flags: []flagDoc{
			{name: "--symbol", arg: "NAME|<file>:<line>", desc: "Symbol to analyze (required; repeatable)"},
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--file", arg: "path", desc: "Disambiguate an ambiguous name by file"},
			{name: "--line", arg: "n", desc: "Disambiguate by line"},
			{name: "--kind", arg: "kind", desc: "Disambiguate by symbol kind"},
			{name: "--depth", arg: "N|all", def: "2", desc: "Positive depth or all for bounded closure"},
			{name: "--max-nodes", arg: "n", def: "5000", desc: "Deep traversal visited nodes including the focus"},
			{name: "--max-edges", arg: "n", def: "20000", desc: "Deep traversal examined edges"},
			{name: "--max-paths", arg: "n", def: "5000", desc: "Deep traversal retained paths across all results"},
			{name: "--max-path-steps", arg: "n", def: "20000", desc: "Deep traversal steps across retained paths"},
			{name: "--limit", arg: "n", def: "15", desc: "Max entries per section"},
			{name: "--format", arg: "text|json", desc: "Output format"},
			{name: "--max-context-bytes", arg: "n", def: "4096", desc: "Total text budget"},
			{name: "--exclude-tests", desc: "Drop test-only entries"},
			{name: "--head", desc: "Query the committed tree (cached)"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Parsing depth"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
		},
		examples: []string{"entire graph impact --repo . --symbol WriteText", "entire graph impact --repo . --symbol WriteText --depth all --format json", "entire graph impact --repo . --symbol WriteText --symbol ReadText"},
	},
	{
		name:    "file",
		group:   groupInspect,
		summary: "What a file defines and imports, and which files import it",
		usage:   []string{"entire graph file <path>... --repo . [--limit 50] [--format text|json] [--head]"},
		long:    "A file card from the graph's own records: the symbols defined in the file with their nesting, the IMPORTS relations leaving the file or a symbol in it (internal targets first, each with its resolution and confidence), and the files whose imports reach it. A path may be given in any spelling that names one indexed file, including a unique suffix. Several paths are answered in order. Reads the working tree unless --head is given. JSON answers carry next_steps.",
		args:    []argDoc{{name: "<path>", desc: "File to describe (repeatable; --path is the same)"}},
		flags: append([]flagDoc{
			{name: "--limit", arg: "n", def: "50", desc: "Max entries per list"},
		}, graphLookupFlagDocs...),
		examples: []string{"entire graph file internal/cli/root.go --repo .", "entire graph file root.go --repo . --format json"},
	},
	{
		name:    "path",
		group:   groupInspect,
		summary: "The shortest recorded path between two symbols",
		usage:   []string{"entire graph path --from NAME|<file>:<line> --to NAME|<file>:<line> --repo . [--relation TYPE[,TYPE...]] [--max-depth 8] [--undirected]"},
		long:    "Breadth-first search over recorded relations from --from to --to, reporting each hop's relation, confidence, resolution and, for a call, its line in the caller. Both ends resolve exactly as neighbors does; a name with several definitions starts from all of them. The default relations are the call family (CALLS, CONSTRUCTS, ASYNC_CALLS). When no path runs from --from to --to but one runs the other way, that path is shown and marked reverse. --undirected crosses relations in either direction and prefers a path inside the repository among equally short paths. If the chosen path crosses an external symbol, text labels it and JSON sets via_external to true. A missing path is not proof that none exists: static relations can be incomplete. JSON answers carry next_steps." + relationFilterNote,
		flags: append([]flagDoc{
			{name: "--from", arg: "NAME|<file>:<line>", desc: "Start symbol (required)"},
			{name: "--to", arg: "NAME|<file>:<line>", desc: "End symbol (required)"},
			{name: "--relation", arg: "TYPE[,TYPE...]", def: "CALLS,CONSTRUCTS,ASYNC_CALLS", desc: "Relation types to walk (case-insensitive)"},
			{name: "--max-depth", arg: "n", def: "8", desc: "Max hops"},
			{name: "--undirected", desc: "Walk relations in either direction"},
		}, graphLookupFlagDocs...),
		examples: []string{"entire graph path --repo . --from runSearch --to LoadOrBuildProviderSnapshot", "entire graph path --repo . --from main --to Leaf --format json"},
	},
	{
		name:    "entry-points",
		group:   groupInspect,
		summary: "Where execution enters: routes, main functions, jobs",
		usage:   []string{"entire graph entry-points --repo . [--kind route,tool,main,job] [--limit 100] [--exclude-tests] [--format text|json]"},
		long:    "Lists entry points from records the parsers produce: routes (HANDLES_ROUTE, HANDLES_GRPC, HANDLES_GRAPHQL and HANDLES_TRPC relations with their handlers, file-based routes such as Next.js and SvelteKit route files with the function that handles them, and route endpoints no handler reaches), tools (HANDLES_TOOL relations and tool symbols), main functions (a function or method named exactly main), and jobs (CI workflow jobs, and Kubernetes Job and CronJob resources). Exit status 2 when none is recorded. JSON answers carry next_steps.",
		flags: append([]flagDoc{
			{name: "--kind", arg: "route,tool,main,job", desc: "Entry point kinds to list (default: all)"},
			{name: "--limit", arg: "n", def: "100", desc: "Max entry points listed"},
			{name: "--exclude-tests", desc: "Drop entry points in test code"},
		}, graphLookupFlagDocs...),
		examples: []string{"entire graph entry-points --repo .", "entire graph entry-points --repo . --kind route --format json"},
	},
	{
		name:    "unused",
		group:   groupInspect,
		summary: "Functions, methods and types nothing uses",
		usage:   []string{"entire graph unused --repo . [--status unused,test-only,exported,mentioned,implicit|all] [--in DIR] [--limit 100] [--format text|json]"},
		long:    "Lists definitions that no recorded relation uses and whose name is written nowhere else in the repository. Because static relations miss some calls, a definition without a recorded use gets another status when it could still be used: test-only (only tests use it), exported (code outside the repository can use it), mentioned (its name is written elsewhere, with the first place), or implicit (a decorator, an override, a trait, a base type or a conventional name means a language, framework or runtime may call it). The default answer lists unused and counts the others. Checks C, C#, Go, Java, JavaScript, Python, Rust and TypeScript outside test code, and counts definitions in other languages as not checked. Something used only by unused code is not listed until that code is removed. A name built entirely at run time, or written only in a file Git ignores, is missed, so check before deleting. Requires the full profile. Finding nothing is a successful result. JSON answers carry next_steps.",
		flags: append([]flagDoc{
			{name: "--status", arg: "STATUS[,STATUS...]", def: "unused", desc: "Statuses to list: unused, test-only, exported, mentioned, implicit or all"},
			{name: "--in", arg: "DIR", desc: "Only list definitions in this directory; uses anywhere still count"},
			{name: "--limit", arg: "n", def: "100", desc: "Max definitions listed"},
		}, graphLookupDocs("full")...),
		examples: []string{"entire graph unused --repo .", "entire graph unused --repo . --in internal --status unused,test-only --format json"},
	},
	{
		name:    "cycles",
		group:   groupInspect,
		summary: "File import cycles and single edges between components",
		usage:   []string{"entire graph cycles --repo . [--condensed] [--format text|json] [--head]"},
		long:    "Lists each cyclic strongly connected component and its internal file imports. A breakable label means the graph has evidence of a function-local import or a positive Python TYPE_CHECKING guard. The condensed view groups all indexed files and highlights component pairs joined by one file edge. Reads the working tree by default. Uses the full profile for import evidence. Finding no cycles is a successful result. JSON answers carry next_steps.",
		flags: append([]flagDoc{
			{name: "--condensed", desc: "Show every component once and count imports between components"},
		}, graphLookupDocs("full")...),
		examples: []string{"entire graph cycles --repo .", "entire graph cycles --head --condensed --format json"},
	},
	{
		name:    "check-imports",
		group:   groupInspect,
		summary: "Reject direct imports across a file or directory boundary",
		usage:   []string{"entire graph check-imports --from PATH --forbid-import PATH [--repo .] [--head] [--format text|json]"},
		long:    "Check one rule against recorded direct imports. Paths are repository-relative and case-sensitive. Use / between components or . for the whole repository. The full profile is required. Each violating file pair is reported once. Exit 5 for violations, 4 for incomplete coverage, 2 for an unmatched path in a complete inventory, 1 for errors and 0 for a clean check.",
		flags: append([]flagDoc{
			{name: "--from", arg: "PATH", desc: "Importing file or directory (required)"},
			{name: "--forbid-import", arg: "PATH", desc: "Forbidden target file or directory (required)"},
		}, graphLookupDocs("full")...),
		examples: []string{"entire graph check-imports --repo . --from ui --forbid-import storage", "entire graph check-imports --head --from ui --forbid-import storage --json"},
	},
	{
		name:    "def",
		group:   groupInspect,
		summary: "What a name IS: declaration, fields, and method surface",
		usage:   []string{"entire graph def NAME|<file>:<line> --repo . [--members 15] [--format text|json]"},
		long:    "Structural declaration lookup: what a name is and, for a type, its fields and associated-function/method surface, drawn from the graph's own membership edges (inherent impl blocks, receiver methods, extension members, partial parts, one hop of trait/module/base acquisition). It reports a method's owning type, and for a trait/interface it reports who implements it. Membership is never inferred from a name resembling another name.",
		args: []argDoc{
			{name: "NAME|<file>:<line>", desc: "Symbol name, or a file:line selector"},
		},
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--file", arg: "path", desc: "Disambiguate an ambiguous name by file"},
			{name: "--line", arg: "n", desc: "Disambiguate by line"},
			{name: "--kind", arg: "kind", desc: "Disambiguate by symbol kind"},
			{name: "--members", arg: "n", def: "15", desc: "Max members listed per group"},
			{name: "--format", arg: "text|json", desc: "Output format"},
			{name: "--max-context-bytes", arg: "n", def: "4096", desc: "Total output budget, card and source, text or json, shared by all names; 0 = unbounded"},
			{name: "--head", desc: "Query the committed tree (cached)"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
		},
		examples: []string{"entire graph def Result --repo ."},
	},
	{
		name:    "explain",
		group:   groupInspect,
		summary: "Resolve symbols named by a failing build or test",
		usage: []string{
			"entire graph explain --repo . [--input-file <path|->] [--profile full] [--format text|json|agent] [--max-symbols 8] [--max-context-bytes 2048]",
		},
		long: "Reads failing build or test output from stdin or a file, passes that output through by default, and appends declarations for the symbols named by the failure. It queries the working tree by default so the declarations match the code that just failed. The command runs locally and deterministically without calling a model or network service. The VERIFY wrapper below uses POSIX sh, including on Windows. Replace only `" + explainExampleCommand + "` with your command. The wrapper streams output and preserves your command's failure status.",
		flags: []flagDoc{
			{name: "--input-file", arg: "path", desc: "Stream build or test output from a file or - for stdin (default)"},
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Parsing depth"},
			{name: "--cache-dir", arg: "path", desc: "Override the committed-tree cache directory"},
			{name: "--format", arg: "text|json|agent", def: "text", desc: "Output format for resolved declarations"},
			{name: "--head", desc: "Resolve declarations from HEAD instead of the working tree"},
			{name: "--worktree", desc: "Resolve declarations from the working tree (default)"},
			{name: "--no-cache", desc: "Disable the committed-tree cache"},
			{name: "--no-echo", desc: "Do not pass the input build output through before declarations"},
			{name: "--max-symbols", arg: "n", def: "8", desc: "Maximum distinct symbol names to resolve"},
			{name: "--max-context-bytes", arg: "n", def: "2048", desc: "Byte budget for the declaration block"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
		},
		examples: []string{
			`entire graph explain --repo . --input-file build.log --no-echo`,
			explainExample,
		},
	},
	{
		name:     "symbols",
		group:    groupInspect,
		summary:  "Stream every symbol definition (bulk NDJSON)",
		usage:    []string{"entire graph symbols --repo . --format ndjson [--worktree]"},
		long:     "A bulk NDJSON stream of every symbol record (stable compound-v1 ID, kind, qualified name, source range, signature, language, container). There is no name argument — grep the stream client-side, or prefer query/neighbors for a single lookup. The trailing summary record carries aggregate stats and completeness." + streamOutputNote,
		flags:    providerFlagDocs,
		examples: []string{"entire graph symbols --repo . --format ndjson"},
	},
	{
		name:    "edges",
		group:   groupInspect,
		summary: "Stream every relation (bulk NDJSON)",
		usage:   []string{"entire graph edges --repo . --format ndjson [--worktree] [--to ID|NAME] [--from ID|NAME] [--relation TYPE[,TYPE...]] [--min-confidence F] [--confidence-below F] [--resolution R[,R...]] [--provenance P[,P...]]"},
		long:    "A bulk NDJSON stream of every relation record across all relation types (CALLS, IMPORTS, EXTENDS, HANDLES_ROUTE, ...), each tagged with resolution and confidence. For one symbol's callers/callees use neighbors instead. The trailing summary record carries aggregate stats and completeness.\n\nThe filters combine: every one given must hold. --confidence-below 0.8 lists the relations below a confidence; --resolution name_only,import_external selects by how the target was resolved; --provenance AMBIGUOUS selects by the provenance label each record carries." + relationFilterNote + streamOutputNote,
		flags: append([]flagDoc{
			{name: "--to", arg: "ID|NAME", desc: "Keep relations whose destination matches a stable ID or trailing symbol name"},
			{name: "--from", arg: "ID|NAME", desc: "Keep relations whose source matches a stable ID or trailing symbol name"},
			{name: "--relation", arg: "TYPE[,TYPE...]", desc: "Keep one or more relation types (case-insensitive)"},
			{name: "--min-confidence", arg: "F", desc: "Keep relations whose confidence is at least F (0 to 1)"},
			{name: "--confidence-below", arg: "F", desc: "Keep relations whose confidence is below F (0 to 1)"},
			{name: "--resolution", arg: "R[,R...]", desc: "Keep relations with one of these resolutions (exact, import_resolved, name_only, ...)"},
			{name: "--provenance", arg: "P[,P...]", desc: "Keep relations with one of these provenance labels (EXTRACTED, INFERRED, AMBIGUOUS)"},
		}, providerFlagDocs...),
		examples: []string{
			"entire graph edges --repo . --format ndjson",
			"entire graph edges --repo . --to validateToken --relation CALLS",
			"entire graph edges --repo . --relation CALLS --confidence-below 0.8 --resolution name_only",
		},
	},
	{
		name:    "snapshot",
		group:   groupInspect,
		summary: "Export the whole graph: files, symbols, and relations",
		usage:   []string{"entire graph snapshot --repo . --format ndjson|compact-ndjson|scip [--worktree] [--output path]"},
		long:    "One header record, then file, external-endpoint, symbol, and relation records. Native and compact NDJSON stream so memory stays bounded; the experimental scip format assembles one complete protobuf Index in memory. The snapshot is a superset of symbols + edges + files for ingestion into agent memory or a store such as Entire Brain. compact-ndjson can be read by snapshot-query. scip reserves stderr for one machine-readable omission note and cannot be combined with --progress. Full Rust exports report measured references in omission note v2. Other profiles and the Go engine retain v1. Use --output to save the stream: a shell redirect writes whatever the shell encodes in, and Windows PowerShell 5.1 saves UTF-16LE, which snapshot-query refuses." + streamOutputNote,
		flags:   snapshotFlagDocs,
		examples: []string{
			"entire graph snapshot --repo . --format ndjson",
			"entire graph snapshot --repo . --format compact-ndjson --output graph.compact.ndjson",
			"entire graph snapshot --repo . --format scip --output index.scip",
		},
	},
	{
		name:    "snapshot-query",
		group:   groupInspect,
		summary: "Query a compact snapshot without rebuilding the graph",
		usage: []string{
			"entire graph snapshot-query --input graph.compact.ndjson --symbol NAME [--format ndjson]",
			"entire graph snapshot-query --input graph.compact.ndjson --from STABLE_ID [--relation TYPE[,TYPE...]] [--format ndjson]",
		},
		long: "Loads a compact-ndjson v1 snapshot from disk and emits deterministically ordered native NDJSON symbol or relation records. At least one of --symbol or --from is required; --relation narrows a --from query and cannot be used alone." + relationFilterNote,
		flags: []flagDoc{
			{name: "--input", arg: "path", desc: "Compact snapshot file to query (required)"},
			{name: "--symbol", arg: "name", desc: "Return symbols matching a stable ID, qualified name, or name"},
			{name: "--from", arg: "stable-id", desc: "Return relations whose source has this stable ID"},
			{name: "--relation", arg: "TYPE[,TYPE...]", desc: "Restrict a --from query to these relation types (case-insensitive)"},
			{name: "--format", arg: "ndjson", def: "ndjson", desc: "Required output format"},
		},
		examples: []string{
			"entire graph snapshot-query --input graph.compact.ndjson --symbol Cache.Refresh --format ndjson",
			"entire graph snapshot-query --input graph.compact.ndjson --from '<stable-id>' --relation CALLS --format ndjson",
		},
	},

	// ── Analyze changes & more ───────────────────────────────────────────
	{
		name:    "commit",
		group:   groupAnalyze,
		summary: "Entity-level change list for a commit vs its first parent",
		usage:   []string{"entire graph commit [rev] [--json] [--progress] [--max-seconds n] [--repo path]"},
		long:    "Entity-level change list (added / removed / renamed / signature-changed / body-changed / decoration-changed) with a heuristic dependent count, so a signature change with many dependents stands out." + analysisBudgetNote + " --repo must name the checkout root. Subdirectories are rejected.",
		args: []argDoc{
			{name: "rev", desc: "Commit to analyze (default: HEAD)"},
		},
		flags:    commonFlagDocs,
		examples: []string{"entire graph commit HEAD --json"},
	},
	{
		name:    "diff",
		group:   groupAnalyze,
		summary: "Entity-level change list between two refs",
		usage: []string{
			"entire graph diff --base <rev> --head <rev> [--json] [--progress] [--max-seconds n] [--repo path] [-- path...]",
			"entire graph diff <base> <head> [--json] [-- path...]",
			"entire graph diff <base>...<head> [--json] [-- path...]",
		},
		long: "Entity-level change list between two refs, with heuristic dependent counts. High dependent counts on a signature change mean run tests first. `analyze` is an alias for this command." + analysisBudgetNote + " --repo must name the checkout root. Subdirectories are rejected. Exactly two positional revisions are the base and head. Any other positional argument must name a path; an unknown revision is an error. A path filter after `--` that matches no file changed in the range, or only files the graph does not index, is reported as W_PATH_FILTER_NO_MATCH." + diffComparisonNote,
		flags: append([]flagDoc{
			{name: "--base", arg: "rev", def: "HEAD~1", desc: "Base revision"},
			{name: "--head", arg: "rev", def: "HEAD", desc: "Head revision"},
			{name: "--merge-base", desc: "Compare head with the merge base of base and head, as <base>...<head> does"},
		}, commonFlagDocs...),
		examples: []string{"entire graph diff --base main --head HEAD --json", "entire graph diff main...HEAD"},
	},
	{
		name:    "analyze",
		group:   groupAnalyze,
		aliasOf: "diff",
		hidden:  true,
	},
	{
		name:    "checkpoint",
		group:   groupAnalyze,
		summary: "Analyze the commit behind an Entire-Checkpoint trailer",
		usage:   []string{"entire graph checkpoint <checkpoint-id> [--json] [--repo path]"},
		long:    "Runs the entity-level change analysis for the commit referenced by an Entire-Checkpoint trailer. Useful when reviewing whether a checkpoint is safe to keep, revert, or continue. --repo must name the checkout root; subdirectories are rejected.",
		args: []argDoc{
			{name: "<checkpoint-id>", desc: "The checkpoint ID to analyze"},
		},
		flags: []flagDoc{
			{name: "--json", desc: "Emit the result as JSON"},
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
		},
		examples: []string{"entire graph checkpoint abc123 --json"},
	},
	{
		name:    "relation-diff",
		group:   groupAnalyze,
		summary: "Relation-level change list between two views of the repository",
		usage:   []string{"entire graph relation-diff --repo . [--base REV] [--head REV] [--relation TYPE[,TYPE...]] [--file path] [--limit 100] [--format text|json]"},
		long:    "Compares the relations of two views, keyed by relation type and the stable IDs of both ends: added, removed, and changed (same relation, different confidence or resolution). --base defaults to HEAD and --head to the working tree, so the default answer is what uncommitted edits did to the graph; give two revisions to compare commits. HEAD's commit is read from the index cache; any other commit is built from its tree without a cache, which takes as long as a cold index. DEFINES, CONTAINS and FILE_CHANGES_WITH are not compared unless --relation names them: the first two restate the symbol list diff already compares, and the third comes from history. --file keeps relations with an end in the file. Stable IDs survive ordinary edits, so a moved function keeps its relations; a renamed one shows removed and added relations. JSON answers carry next_steps. --repo must name the checkout root; subdirectories are rejected." + relationFilterNote,
		flags: []flagDoc{
			{name: "--base", arg: "REV", def: "HEAD", desc: "Base revision"},
			{name: "--head", arg: "REV", desc: "Head revision (default: the working tree)"},
			{name: "--relation", arg: "TYPE[,TYPE...]", desc: "Compare only these relation types (case-insensitive)"},
			{name: "--file", arg: "path", desc: "Keep relations with an end in this file (repeatable)"},
			{name: "--limit", arg: "n", def: "100", desc: "Max entries per list"},
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--format", arg: "text|json", def: "text", desc: "Output format"},
			{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Parsing depth"},
			{name: "--cache-dir", arg: "path", desc: "Override the shared index cache directory"},
			{name: "--no-cache", desc: "Do not read or write the index cache"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
		},
		examples: []string{"entire graph relation-diff --repo .", "entire graph relation-diff --repo . --base main --head HEAD --relation CALLS --format json"},
	},
	{
		name:    "risk",
		group:   groupAnalyze,
		summary: "Classify a changeset's graph-derived risk and recommend tests",
		usage:   []string{"entire graph risk [--base <rev> --head <rev> [--merge-base] | <base>..<head> | <base>...<head> | --checkpoint <id>] [--format text|json|markdown] [--fail-on low|medium|high] [--max-dependents n] [--max-entities n] [--repo path]"},
		long: "Composes semantic diff and per-entity impact analysis into a bounded changeset risk report. Graph evidence (callers, type consumers, and locations) is printed separately from the deterministic risk inference. Tests that call a changed entity are listed apart and never raise its level. When nothing in the change could be judged (an empty range, or only languages the graph inventories), the report says NOT ASSESSED and why, instead of a level. Test recommendations come only from graph caller and co-change paths and must be verified by running them.\n\n" +
			"Gate: --fail-on and --max-dependents make the command exit 5 after writing the whole report when the change is above a threshold. --fail-on compares the overall level (low < medium < high); a NOT ASSESSED change never meets it. --max-dependents compares each analyzed entity's graph dependents: its production direct callers plus the distinct production symbols that use it as a type (types the entity itself uses do not count), not the diff's short-name dependent count. An entity the graph did not resolve has no count to compare; JSON marks it graph_resolved false. Both cases, and entities left out by --max-entities, are named as gate notes. Exit 0 means no threshold was exceeded; 1 is an error. --format markdown writes a summary for a pull-request comment or job summary, with repository text escaped and the body kept under 60,000 bytes. --repo must name the checkout root; subdirectories are rejected." + diffComparisonNote,
		flags: []flagDoc{
			{name: "--base", arg: "rev", def: "HEAD~1", desc: "Base revision"},
			{name: "--head", arg: "rev", def: "HEAD", desc: "Head revision"},
			{name: "--merge-base", desc: "Compare head with the merge base of base and head, as <base>...<head> does"},
			{name: "--checkpoint", arg: "id", desc: "Analyze the semantic diff associated with an Entire checkpoint"},
			{name: "--format", arg: "text|json|markdown", def: "text", desc: "Output format"},
			{name: "--fail-on", arg: "low|medium|high", desc: "Exit 5 when the overall risk is at or above this level"},
			{name: "--max-dependents", arg: "n", desc: "Exit 5 when an analyzed entity has more than n graph dependents (direct callers plus symbols using it as a type)"},
			{name: "--max-entities", arg: "n", def: "5", desc: "Maximum changed entities to impact-analyze"},
			{name: "--profile", arg: "full|fast|syntax-only", def: "full", desc: "Graph snapshot profile"},
			{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
			{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
			{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
		},
		examples: []string{"entire graph risk --repo . --base HEAD~1 --head HEAD", "entire graph risk main..HEAD", "entire graph risk main...HEAD", "entire graph risk --checkpoint abc123 --format json", "entire graph risk main...HEAD --fail-on high --max-dependents 20 --format markdown"},
	},
	{
		name:    "stats",
		group:   groupAnalyze,
		summary: "Observed follow-up of graph results, plus a signed modeled balance; not measured savings",
		usage:   []string{"entire graph stats [--repo .] [--since 30d|7d|all] [--verbose] [--format text|json] [--sessions-dir path|--transcript path]"},
		long: "A local, read-only report for humans (agents should not run it as part of a task). It reads Claude Code transcripts under ~/.claude/projects/<path-slug>/ or $CLAUDE_CONFIG_DIR/projects/<path-slug>/, Codex rollouts for the checkout under $CODEX_HOME/sessions/ (default ~/.codex/sessions/), and Cursor JSONL under ~/.cursor/projects/<path-slug>/agent-transcripts/. Codex subagents are separate sessions. Both --sessions-dir and --transcript replace automatic discovery.\n\n" +
			"Use --verbose for counts by host. The by_host JSON object reports sessions, graph and exploration calls, result bytes and reported token usage for each host present in the window. Text that mentions a command does not count as a tool call.\n\n" +
			"Codex batches count distinct literal commands and use one follow-up slot. Polls and waits do not start new lookups. The window starts at completion. Incomplete and ambiguous output is reported separately and excluded from the model. A shell command is counted only in an allowed shape: a simple command of literal words and simple variables, optionally piped into head or tail with a count or grep with one pattern, reached at the top level through statements and && or || lists whose other members are cd, pushd, popd, true, : or a redirected echo or printf, after statements of those kinds, export of literals or other counted commands. Anything else, such as a function definition, set, exit, exec, a branch, loop, group, subshell or substitution, leaves it unconfirmed: its batch contributes unattributed bytes only. Codex rollouts over 256 MiB are reported and skipped, or rejected when selected with --transcript.\n\n" +
			"By DEFAULT it prints one line: OBSERVED FOLLOW-UP rates for graph locate results, then a signed modeled balance with its assumption and population. It is an observational proxy, not measured savings. Negative sessions remain in the total; a missing comparison is unavailable rather than zero. --verbose adds observed graph/exploration counts, result bytes, transcript-reported usage, every follow-up class, the legacy 1:1 model and assumptions.\n\n" +
			"Observed follow-up: each graph locate result (query/search/neighbors/impact) is classified by the next 5 tool calls issued AFTER the result was delivered, in the same transcript. ERROR (the result was an error) and INELIGIBLE (empty, or named no file) located nothing. RE-QUERY: another graph lookup, Grep, Glob or shell search came first. FOLLOW-UP READ: the agent first read a file whose path overlaps one the result named, sub-bucketed as overlapping lines, a different region, unknown span, or shared (the same read was span-attributed to another result). CENSORED: the transcript ended before 5 calls and nothing qualified. NO FOLLOW-UP: 5 calls were observed and none qualified. Absence of a follow-up is not an observed avoided call. Every class is counted; the modeled balance ASSUMES each no-follow-up result replaced one average exploration result of its session, and subtracts every locate result's bytes. Limits: path overlap is a suffix match on extension-bearing paths named in result rows (extensionless files are missed; a same-named file elsewhere can match; coverage diagnostics, VERIFY and \"No search results.\" name nothing); delivered line spans are known only when the whole output parsed as a search response; anything after the 5-call window is invisible; one read is span-attributed to one result and is a shared read for any other result naming that file; subagent work is not in the caller's window.\n\n" +
			"The legacy 1:1 model (--verbose, and the estimated_savings_* JSON keys) assumes each observed graph locate result (query/search/neighbors/impact) replaces ONE exploration result at the same session's average bytes/result, then subtracts graph bytes and converts bytes/4 to estimated tokens. Larger graph results contribute a modeled loss. The substitution and token conversion are assumptions, not evidence of causal or billed-token savings. Legacy positive-only JSON fields remain unchanged.\n\n" +
			"--transcript narrows the whole report to ONE session (that transcript plus any Claude Code subagent transcripts) instead of a whole project directory. Summaries of unchanged transcripts are memoised under the cache directory, keyed on file identity; --no-cache turns that off.",
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Repository whose sessions to report on (default: current repo)"},
			{name: "--since", arg: "30d|7d|all", def: "30d", desc: "Lookback window per call and usage record (<n>h|<n>d|<n>w, or all). Replays keep their original date. Retained transcripts include undated records."},
			{name: "--verbose", desc: "Print the full report instead of the single model line"},
			{name: "--format", arg: "text|json", def: "text", desc: "Output format (json is unaffected by --verbose)"},
			{name: "--sessions-dir", arg: "path", desc: "Override the transcript lookup directory"},
			{name: "--transcript", arg: "path", desc: "Report on a single session transcript"},
			{name: "--cache-dir", arg: "path", desc: "Where to memoise per-transcript summaries"},
			{name: "--no-cache", desc: "Re-parse every transcript instead of reusing the memo"},
		},
		examples: []string{"entire graph stats --repo .", "entire graph stats --repo . --since 7d --verbose"},
	},

	// ── Help & diagnostics ───────────────────────────────────────────────
	{
		name:     "help",
		group:    groupMeta,
		summary:  "List commands or show help for one command",
		usage:    []string{"entire graph help [command]"},
		long:     "Without a command, prints the grouped command listing. With a command, shows the same details as `entire graph <command> --help`.",
		examples: []string{"entire graph help", "entire graph help setup"},
	},
	{
		name: "configure", group: groupMeta,
		summary:  "Turn local invocation logging on or off for this user",
		usage:    []string{"entire graph configure --log=true|false"},
		long:     "Records arguments, task input, stdout, stderr and exit status across repositories. May include sensitive source and credentials. Off by default. ENTIRE_GRAPH_LOG=0 or 1 overrides the user setting.",
		flags:    []flagDoc{{name: "--log", desc: "true or false, stored in global graph.log"}},
		examples: []string{"entire graph configure --log=true", "entire graph configure --log=false"},
	},
	{
		name:    "doctor",
		group:   groupMeta,
		summary: "Diagnose the environment and confirm no-egress",
		usage:   []string{`entire graph doctor [--json] [--repo DIR] [--cache-dir DIR] [--assert "<command line>"]`},
		long: "Reports the resolved repo, the Entire environment variables, plugin-data-dir writability, the cache location and size (bytes, files, staging files left by killed runs, bytes per family), and confirms no_egress=true (no remote fetches, hosted APIs, telemetry, or grammar downloads). The cache is resolved as the repository commands resolve it (--cache-dir, then ENTIRE_PLUGIN_DATA_DIR, then the per-user cache directory; a relative path at the checkout top level) and only read.\n\n" +
			"It also checks the Rust engine every graph command starts: ENTIRE_GRAPH_RUST_BINARY or the companion beside this binary must exist, be executable and complete an empty provider exchange of the protocol version this wrapper speaks, and in a release build match the companion it bundles. It lists every distinct `entire` on PATH and warns when there is more than one, since only the first runs, for shells and the Claude Code hook alike.\n\n" +
			"--repo also checks that repository's installation: the guide, AGENTS.md and CLAUDE.md are current (setup --dry-run would change nothing), the Claude Code SubagentStart hook is registered where Claude Code reads it (in a linked worktree, the main checkout's .claude/settings.local.json), and setup's hook command answers with this build's directive when run through PATH. A hook rewritten to name another program is not run, since that file can come from the repository: a missing program is a problem, any other is reported as unverified. Without --repo the installation is not checked.\n\n" +
			"Every problem is reported, in the text or the JSON (problems, warnings), and then doctor exits non-zero.\n\n" +
			"--assert is the preflight: it parses a command line against this binary and exits non-zero if this binary would reject it, WITHOUT running anything — no repo read, no index build, no writes. Run it once before a batch or a benchmark cell so a flag set built for a different build fails at startup instead of failing the first call of every session and leaving an agent to explore by hand. Repeatable. It runs each command's real parser, so a command that requires a flag will say so; assert the command line you actually intend to run.",
		flags: []flagDoc{
			{name: "--json", desc: "Emit the report as JSON"},
			{name: "--repo", arg: "dir", desc: "Also check this repository's guide and Claude Code hook"},
			{name: "--cache-dir", arg: "dir", desc: "Cache root to report on"},
			{name: "--assert", arg: "cmdline", desc: "Verify this binary accepts a command line, without running it (repeatable)"},
		},
		examples: []string{
			"entire graph doctor --json",
			"entire graph doctor --repo .",
			`entire graph doctor --assert "query --profile full --top-k 10 --format text"`,
		},
	},
	{
		name:    "cache",
		group:   groupMeta,
		summary: "Prune old cache entries",
		usage:   []string{"entire graph cache prune [--repo PATH] [--cache-dir DIR] [--older-than 30d] [--dry-run] [--format text|json]"},
		long:    "`cache prune` removes cache artifacts no write has touched for --older-than (default 30d), staging files killed runs left (older than the smaller of --older-than and 24h), derived directories left empty, and older idle version directories. A version directory another process holds a lock in is skipped. Only the cache families, version directories and file names Entire Graph generates are touched: a cache root that holds other files loses none of them. Links are never followed and nothing outside the cache root is removed. A cache inside a checkout whose Git metadata the provider refuses is not pruned. The cache is resolved as the repository commands resolve it. A pruned entry is rebuilt by the next command that needs it.",
		flags: []flagDoc{
			{name: "--repo", arg: "path", desc: "Repository whose top level a relative cache path is placed at"},
			{name: "--cache-dir", arg: "dir", desc: "Cache root to prune"},
			{name: "--older-than", arg: "age", desc: "Remove artifacts unwritten for this long: <n>h, <n>d or <n>w (default 30d)"},
			{name: "--dry-run", desc: "Report what would be removed without removing it"},
			{name: "--format", arg: "text|json", desc: "Output format (default text)"},
		},
		examples: []string{
			"entire graph cache prune --dry-run",
			"entire graph cache prune --older-than 7d --format json",
		},
	},
	{
		name:    "version",
		group:   groupMeta,
		summary: "Print the plugin version (and provider name with --json)",
		usage:   []string{"entire graph version [--json]"},
		long:    "Prints the plugin version. With --json it also reports the provider name.",
		flags: []flagDoc{
			{name: "--json", desc: "Emit provider name and version as JSON"},
		},
		examples: []string{"entire graph version --json"},
	},
}

// graphLookupFlagDocs are the flags the whole-graph lookups share
// (graphLookupFlags).
var graphLookupFlagDocs = graphLookupDocs("syntax-only|fast|full")

func graphLookupDocs(profiles string) []flagDoc {
	return []flagDoc{
		{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
		{name: "--format", arg: "text|json", def: "text", desc: "Output format"},
		{name: "--head", desc: "Query the committed tree (cached)"},
		{name: "--profile", arg: profiles, def: "full", desc: "Parsing depth"},
		{name: "--cache-dir", arg: "path", desc: "Override the shared index cache directory"},
		{name: "--no-cache", desc: "Do not read or write the index cache"},
		{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
		{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
	}
}

// providerFlagDocs are shared by the snapshot/symbols/edges bulk-stream commands.
var providerFlagDocs = []flagDoc{
	{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
	{name: "--format", arg: "ndjson", def: "ndjson", desc: "Required output format"},
	workersFlagDoc,
	{name: "--worktree", desc: "Stream working-tree bytes directly, bypassing the stream cache"},
	{name: "--progress", desc: "Report cache hits and build progress on stderr"},
	{name: "--cache-dir", arg: "path", desc: "Use this directory for the shared index and record streams"},
	{name: "--no-cache", desc: "Bypass the shared index and record streams"},
	{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Parsing depth"},
	{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
	{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
	{name: "--output", arg: "path", desc: "Write the records to a file instead of stdout"},
}

// snapshotFlagDocs extend the bulk provider flags with complete-snapshot formats.
var snapshotFlagDocs = []flagDoc{
	{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
	{name: "--format", arg: "ndjson|compact-ndjson|scip", def: "ndjson", desc: "Output format; compact and scip require a complete snapshot"},
	workersFlagDoc,
	{name: "--worktree", desc: "Stream working-tree bytes directly, bypassing the stream cache"},
	{name: "--progress", desc: "Report cache hits and build progress on stderr (unavailable with scip)"},
	{name: "--cache-dir", arg: "path", desc: "Use this directory for the shared index and record streams"},
	{name: "--no-cache", desc: "Bypass the shared index and record streams"},
	{name: "--profile", arg: "syntax-only|fast|full", def: "full", desc: "Parsing depth"},
	{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
	{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
	{name: "--output", arg: "path", desc: "Write the records to a file instead of stdout; a shell redirect saves UTF-16LE in Windows PowerShell 5.1, which snapshot-query refuses"},
}

// commonFlagDocs are shared by the commit/diff/analyze change-analysis commands.
var commonFlagDocs = []flagDoc{
	{name: "--json", desc: "Emit the result as JSON"},
	{name: "--progress", desc: "Emit progress events to stderr"},
	{name: "--max-seconds", arg: "n", def: "120", desc: "Seconds for analysis only (0 = unlimited). Output writes can outlast the budget. " + stalledOutputNote},
	{name: "--repo", arg: "path", desc: "Repository (default: current repo)"},
	{name: "--ignore-file", arg: "path", desc: "Extra gitignore-style exclude rules (repeatable)"},
	{name: "--include-file", arg: "path", desc: "Re-include ignored paths (gitignore-style; not an allowlist)"},
}

// unexpectedArgumentsError explains an argument the parser did not recognise, and says the one
// thing that is usually true when the argument is flag-shaped: this binary is older than whatever
// wrote the command line.
//
// The old message ("search received unexpected arguments: --callee-hop") describes the symptom and
// not the cause, and the difference matters because of WHO reads it. A harness driving a flag set
// built for a newer binary gets an exit 1 and an empty payload on every single call, for the whole
// run — the agent's first mandated action fails, it falls back to exploring by hand, and the cell
// silently measures a graph arm that never reached the graph. Naming the version turns a run that
// looks broken into a run that reads as version skew, at the first call rather than the last.
//
// A positional argument keeps the plain wording: `search foo` is a typo, not a stale deploy, and
// telling its author about binary versions would be noise.
func unexpectedArgumentsError(command, version string, rest []string) error {
	var flags []string
	for _, arg := range rest {
		if strings.HasPrefix(arg, "-") && arg != "-" {
			flags = append(flags, arg)
		}
	}
	if len(flags) == 0 {
		return fmt.Errorf("%s received unexpected arguments: %s", command, strings.Join(rest, " "))
	}
	return fmt.Errorf(
		"%s does not accept %s in entire-graph %s: this binary may be older than the caller that built the command line; run \"entire graph %s --help\" for the flags it does accept (unexpected: %s)",
		command, strings.Join(flags, " "), versionOrUnknown(version), command, strings.Join(rest, " "))
}

// versionOrUnknown keeps the message honest when the binary was built without a version stamped in:
// printing an empty string beside "entire-graph" reads as a version rather than the absence of one.
func versionOrUnknown(version string) string {
	if strings.TrimSpace(version) == "" {
		return "(unknown version)"
	}
	return version
}

// findCommandDoc returns the doc for a command name, resolving aliases.
func findCommandDoc(name string) (commandDoc, bool) {
	for _, d := range commandDocs {
		if d.name == name {
			if d.aliasOf != "" {
				return findCommandDoc(d.aliasOf)
			}
			if supportsCheckouts(d.name) {
				d.flags = checkoutFlagDocs(d.flags)
			}
			return d, true
		}
	}
	return commandDoc{}, false
}

// wantsHelp reports whether the args request help for the command documented by doc.
//
// It reads the args the way the command's own parser will, because a flat scan for the two spellings
// cannot tell a request for help from DATA that happens to be spelled like one. Two ways it got that
// wrong: `search --query --help` is a search for the literal text "--help" and printed help instead,
// and `diff -- --help` addresses a path named `--help` — after the separator every remaining argument
// is positional by definition, so nothing there can be a flag at all.
//
// The value-taking flags come from the doc registry rather than a second list, because that registry
// is already the thing this file renders and the command parsers are already checked against it
// (agentguide_test.go). A hand-copied list here would be a third spelling of the same fact, and the
// one nothing would notice going stale.
func wantsHelp(doc commandDoc, args []string) bool {
	valued := make(map[string]bool, len(doc.flags))
	for _, flag := range doc.flags {
		if flag.arg != "" {
			valued[flag.name] = true
		}
	}
	for index := 0; index < len(args); index++ {
		switch {
		case args[index] == "--":
			return false
		case valued[args[index]]:
			// The next argument is this flag's VALUE, whatever it is spelled like.
			index++
		case args[index] == "--help" || args[index] == "-h":
			return true
		}
	}
	return false
}

// renderRootHelp prints the grouped, two-column command listing.
func renderRootHelp(w io.Writer) {
	fmt.Fprintln(w, intro)
	fmt.Fprintln(w)
	fmt.Fprintln(w, "Usage:")
	fmt.Fprintln(w, "  entire graph <command> [flags]")

	// Pad command names to a shared width for aligned summaries.
	width := 0
	for _, d := range commandDocs {
		if d.hidden {
			continue
		}
		if len(d.name) > width {
			width = len(d.name)
		}
	}

	for _, g := range groupOrder {
		fmt.Fprintf(w, "\n%s:\n", groupTitles[g])
		for _, d := range commandDocs {
			if d.hidden || d.group != g {
				continue
			}
			fmt.Fprintf(w, "  %-*s   %s\n", width, d.name, d.summary)
		}
	}

	fmt.Fprintln(w, "\nUse \"entire graph <command> --help\" for details on a command.")
	fmt.Fprintln(w, "Flags accept --flag value or --flag=value, in any order with positional arguments.")
	fmt.Fprintln(w, "A flag that takes one value may be given once. --format json selects JSON on every")
	fmt.Fprintln(w, "command that has it; --json is the same.")
	fmt.Fprintln(w, "\nExit status: 0 found, 1 error, 2 no match, 3 ambiguous name, 4 incomplete graph")
	fmt.Fprintln(w, "(--strict). The answer is printed either way; stderr carries a one-line reason.")
	fmt.Fprintln(w, "For coding agents: run \"entire graph agent-guide\" or \"entire graph setup\".")
}

// renderCommandHelp prints the detail view for one command.
func renderCommandHelp(out io.Writer, name string) error {
	w := &errCapturingWriter{w: out}
	doc, ok := findCommandDoc(name)
	if !ok {
		renderRootHelp(w)
		return w.err
	}

	fmt.Fprintf(w, "%s\n", doc.summary)

	if len(doc.usage) > 0 {
		fmt.Fprintln(w, "\nUsage:")
		for _, u := range doc.usage {
			fmt.Fprintf(w, "  %s\n", u)
		}
	}

	if doc.long != "" {
		fmt.Fprintf(w, "\n%s\n", doc.long)
	}

	if len(doc.args) > 0 {
		fmt.Fprintln(w, "\nArguments:")
		width := columnWidth(argLabels(doc.args))
		for _, a := range doc.args {
			writeTwoColumn(w, a.name, a.desc, width)
		}
	}

	if len(doc.flags) > 0 {
		fmt.Fprintln(w, "\nFlags:")
		labels := flagLabels(doc.flags)
		width := columnWidth(labels)
		for i, f := range doc.flags {
			desc := f.desc
			if f.def != "" {
				desc = fmt.Sprintf("%s (default: %s)", desc, f.def)
			}
			writeTwoColumn(w, labels[i], desc, width)
		}
	}

	if len(doc.examples) > 0 {
		fmt.Fprintln(w, "\nExamples:")
		for _, e := range doc.examples {
			fmt.Fprintf(w, "  %s\n", e)
		}
	}
	return w.err
}

// maxLabelWidth caps the flag/argument column so one long placeholder does not
// push every description far to the right. Labels wider than this get their
// description on the next line (see writeTwoColumn).
const maxLabelWidth = 26

// flagLabel renders the left column for a flag: "--name <arg>", or "--name arg"
// when the placeholder already carries its own delimiters (e.g. NAME|<file>:<line>),
// or just "--name" for a boolean flag.
func flagLabel(f flagDoc) string {
	switch {
	case f.arg == "":
		return f.name
	case strings.ContainsAny(f.arg, "<>|"):
		return f.name + " " + f.arg
	default:
		return f.name + " <" + f.arg + ">"
	}
}

// writeTwoColumn prints "  label   desc", padding label to width. When the label
// is wider than width (an over-long placeholder), the description drops to the
// next line, indented to the column, so the description column stays aligned.
func writeTwoColumn(w io.Writer, label, desc string, width int) {
	if len(label) > width {
		fmt.Fprintf(w, "  %s\n  %-*s   %s\n", label, width, "", desc)
		return
	}
	fmt.Fprintf(w, "  %-*s   %s\n", width, label, desc)
}

func flagLabels(flags []flagDoc) []string {
	labels := make([]string, len(flags))
	for i, f := range flags {
		labels[i] = flagLabel(f)
	}
	return labels
}

func argLabels(args []argDoc) []string {
	labels := make([]string, len(args))
	for i, a := range args {
		labels[i] = a.name
	}
	return labels
}

// columnWidth returns the label column width: the longest label, capped at
// maxLabelWidth so a single outlier does not widen the whole column.
func columnWidth(labels []string) int {
	width := 0
	for _, l := range labels {
		if n := len(l); n > width && n <= maxLabelWidth {
			width = n
		}
	}
	if width > maxLabelWidth {
		width = maxLabelWidth
	}
	return width
}

// commandNames returns the names of all listed (non-hidden) commands. Kept for
// use by tests that assert the root listing is complete.
func commandNames() []string {
	var names []string
	for _, d := range commandDocs {
		if !d.hidden {
			names = append(names, d.name)
		}
	}
	return names
}
