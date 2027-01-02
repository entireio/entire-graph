package cli

import (
	"bytes"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
	"os/signal"
	"path/filepath"
	"runtime"
	"runtime/debug"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/entireio/entire-graph/internal/agentsetup"
	"github.com/entireio/entire-graph/internal/commandlimit"
	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/invocationlog"
	"github.com/entireio/entire-graph/internal/membudget"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

type Options struct {
	logging  invocationlog.Config
	recorder *invocationlog.Recorder
	Version  string
	Env      EntireEnv
	Stdout   io.Writer
	Stderr   io.Writer
	// Stdin supplies build output to explain by default. Query and context
	// read it only when the caller explicitly selects "-" as the input file.
	// OS files support cancellation directly. For a deadline-capable stream
	// use StdinWithReadDeadline to allow interruption. A plain reader can
	// only observe cancellation between reads.
	Stdin io.Reader
	// Only Execute sets this hook. Library callers of Run must never change
	// the process-wide GC limit or join the standalone command budget.
	startMemoryBudget func() func()
	// Resolve once per command so cache policy, parser and replay agree.
	maxParseBytes int
	// An invalid setting suppresses the index state, not the transcript figures.
	skipStatusIndex bool
	// buildInfo overrides how the session replay reads this binary's build metadata. Unexported and
	// nil in production (debug.ReadBuildInfo); tests set it to exercise specific producer identities.
	buildInfo func() (*debug.BuildInfo, bool)
	// streamSnapshot stands in for sem.StreamSnapshot when non-nil. It exists so
	// tests can hand runProviderRecords a summary no build in sem produces any
	// more -- one marked truncated -- and prove the cache refusals still hold.
	streamSnapshot func(ctx context.Context, repo, providerVersion string, options sem.ProviderSnapshotOptions, emit func(record any) error) error
	// homeDir stands in for os.UserHomeDir when non-nil: the home whose .claude/settings.json setup
	// inspects for an existing status line; when set, CLAUDE_CONFIG_DIR is not read. Tests set it so
	// they never read the real one.
	homeDir func() string
	// interactive stands in for "stdin and stdout are both terminals" when non-nil: whether setup
	// may ask before installing the status line. Tests set it to answer the prompt through Stdin.
	interactive func() bool
	// claudeHookProbe stands in for setup's check of the registered Claude Code hook command when
	// non-nil (claudeHookProblem): it returns the problem to report, or "".
	claudeHookProbe func(ctx context.Context, root string) string
}

// snapshotOptions binds the same input policy to a graph and any follow-up
// reads, including the skipped-name hints on a lookup miss.
func (opts Options) snapshotOptions(profile sem.Profile, worktree bool, ignore, include []string) sem.ProviderSnapshotOptions {
	return sem.ProviderSnapshotOptions{
		MaxParseBytes: opts.maxParseBytes, NoNetwork: true, Worktree: worktree,
		Profile: profile, IgnoreFiles: ignore, IncludeFiles: include,
	}
}

// claudeConfigDir is Claude Code's config directory, found as Claude Code finds it:
// CLAUDE_CONFIG_DIR when set, else <home>/.claude; "" when neither is known. It holds the user's
// settings.json (setup's user scope) and projects/<slug>/ (the transcripts stats reads).
func claudeConfigDir() string {
	if dir := os.Getenv("CLAUDE_CONFIG_DIR"); dir != "" {
		return dir
	}
	if home, err := os.UserHomeDir(); err == nil && home != "" {
		return filepath.Join(home, ".claude")
	}
	return ""
}

// userSettingsDir is the directory whose settings.json setup inspects for the user's status line:
// claudeConfigDir, unless the homeDir test seam is set, which stands in for the whole lookup
// (<seam>/.claude) so a test never reads the real environment's CLAUDE_CONFIG_DIR. "" skips the
// user scope.
func (o Options) userSettingsDir() string {
	if o.homeDir == nil {
		return claudeConfigDir()
	}
	if home := o.homeDir(); home != "" {
		return filepath.Join(home, ".claude")
	}
	return ""
}

// isInteractive reports whether setup may ask a question: stdin and stdout are both terminals.
func (o Options) isInteractive() bool {
	if o.interactive != nil {
		return o.interactive()
	}
	return isTerminalReader(o.Stdin) && isTerminal(o.Stdout)
}

// SignalError reports that Execute stopped because it received a signal
// asking the process to terminate (SIGINT/SIGTERM), rather than because the
// command itself failed.
//
// signal.NotifyContext turns the signal into an ordinary context.Canceled,
// indistinguishable from any other cancellation once it reaches Run's
// return value — so without this, main's generic "print the error, exit 1"
// path reported an operator's Ctrl-C the same way it reports a real command
// failure, regressing the exit statuses (130 for SIGINT, 143 for SIGTERM) a
// program with no signal handling at all would have had for free, and that
// shells and supervisors already know how to interpret. Callers that care
// can use errors.As to recover the signal and choose the conventional
// 128+signal status instead.
type SignalError struct {
	Signal os.Signal
	Err    error
}

func (e *SignalError) Error() string { return e.Err.Error() }
func (e *SignalError) Unwrap() error { return e.Err }

// Execute is the process entry point. It runs the command under a context that
// is actually cancellable, which the provider path depends on: every phase of
// the indexer polls ctx.Err() (see internal/sem/provider.go), so under the
// previous context.Background() those checks could never fire and an
// interrupted index could only be stopped by killing the process mid-write.
//
// The first SIGINT/SIGTERM cancels the context and restores the default signal
// handler, so a second one still kills the process immediately. Without that
// restore, installing a handler would make a runaway index HARDER to stop than
// before, which is the opposite of the point.
//
// Signal delivery is handled with signal.Notify rather than
// signal.NotifyContext specifically so the received signal itself survives
// past cancellation, for SignalError below — NotifyContext's context carries
// no record of which signal (or that one at all, versus a caller-driven
// cancellation) caused Done to close. The signal race itself lives in
// runUnderSignals, split out so it is testable without going through real
// command dispatch.
func Execute(version string, args []string) error {
	return executeRecorded(version, args, invocationlog.Config{}, nil)
}

// executeRecorded leaves final diagnostics and the actual exit status to RunProcess.
func executeRecorded(version string, args []string, cfg invocationlog.Config, rec *invocationlog.Recorder) error {
	// The stamped version decides whether the caches are keyed as a release's.
	sem.SetBuildVersion(version)
	// Use the same output policy for both spellings of command help.
	if len(args) > 0 {
		command := args[0]
		if command == "help" && len(args) == 2 {
			command = args[1]
		}
		if spec, _ := commandArgSpecFor(command); spec.reportBrokenPipe {
			signal.Ignore(syscall.SIGPIPE)
		}
	}
	return runUnderSignals(func(ctx context.Context) error {
		return Run(ctx, Options{
			Version:           version,
			Env:               EnvFromOS(),
			logging:           cfg,
			recorder:          rec,
			Stdout:            rec.Writer("stdout", os.Stdout),
			Stderr:            rec.Writer("stderr", os.Stderr),
			Stdin:             os.Stdin,
			startMemoryBudget: membudget.Start,
		}, args)
	})
}

// runUnderSignals runs run under a context canceled by the first
// SIGINT/SIGTERM this process receives, and wraps a non-nil result in a
// *SignalError when that signal is what stopped it.
func runUnderSignals(run func(context.Context) error) error {
	sigCh := make(chan os.Signal, 1)
	signal.Notify(sigCh, os.Interrupt, syscall.SIGTERM)
	defer signal.Stop(sigCh)

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	// caughtCh, not a plain variable: it is written from this goroutine and
	// read from the one running run after it returns, and a channel handoff
	// is what makes that safe without a separate lock. The send
	// happens-before cancel() in program order, and cancel() closing
	// ctx.Done() happens-before run observes it, so if run returned BECAUSE
	// of this signal, the send below is already complete by the time the
	// non-blocking receive after run runs.
	caughtCh := make(chan os.Signal, 1)
	stopWatch := make(chan struct{})
	defer close(stopWatch)
	go func() {
		select {
		case sig := <-sigCh:
			handleFirstSignal(sig, caughtCh, cancel, func() { signal.Stop(sigCh) })
		case <-stopWatch:
		}
	}()

	err := run(ctx)
	// A signal may race with successful completion. Only attribute an error
	// returned by run to cancellation; do not turn completed output into failure.
	if err == nil {
		return nil
	}

	var caught os.Signal
	select {
	case caught = <-caughtCh:
	default:
	}
	if caught != nil {
		if errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded) {
			return &SignalError{Signal: caught, Err: err}
		}
		// A signal racing with an independent failure must not replace the
		// real exit status with the conventional 130/143 cancellation codes.
		return err
	}
	return err
}

// handleFirstSignal runs once, when the first SIGINT/SIGTERM is received.
//
// stop restores the default disposition and is called FIRST, before the handoff
// and before cancellation. While signal.Notify is still registered the runtime
// keeps routing signals into sigCh, and sigCh has a one-slot buffer that nobody
// reads again -- so every signal arriving before stop returns is BUFFERED, not
// delivered to the process. That is a second Ctrl-C on a stuck run being
// swallowed instead of killing it. Restoring first shrinks that window to the
// signal package's own bookkeeping; leaving it until last widened it by the
// handoff plus cancel(), and cancel() is not free: it walks and closes every
// child context, running each of their cancellation paths, while the terminal
// looks unresponsive.
//
// The window cannot be closed entirely from here -- a signal delivered between
// the receive and stop's effect still lands in the buffer -- so this is a
// narrowing, not an elimination. The ordering is what is testable and what is
// asserted.
func handleFirstSignal(sig os.Signal, caughtCh chan<- os.Signal, cancel context.CancelFunc, stop func()) {
	stop()
	caughtCh <- sig
	cancel()
}

const writeBytesChunkSize = 64 * 1024

// contextChunkWriter wraps w so each Write honors ctx cancellation. Large
// writes are chunked the same way writeBytesWithContext does, so a blocked
// stdout pipe cannot prevent SIGINT/SIGTERM from stopping the command.
//
// The write itself runs on a goroutine because a write to a full pipe blocks in
// the kernel and no context can interrupt it. Abandoning that goroutine is the
// only way to return on cancellation, which forces two rules on this type:
//
//   - The goroutine must never hold the CALLER's buffer. io.Writer forbids
//     retaining p past Write's return, and the callers here reuse theirs
//     between calls (json.Encoder keeps one encodeState buffer; io.MultiWriter
//     hands the same slice to every sink). An abandoned goroutine reading p
//     while the caller refills it is a data race that writes torn records.
//     Each chunk is therefore copied into a buffer this writer owns.
//   - At most one goroutine may ever be abandoned per writer. Once the context
//     is done the loop below returns at its first check without starting
//     another, so a permanently blocked sink strands one goroutine and one
//     scratch buffer for the rest of the process, not one per Write.
type contextChunkWriter struct {
	ctx context.Context
	w   io.Writer
	// scratch is the buffer handed to the write goroutine. Only one write is
	// ever in flight per writer, so it is reused across chunks; on abandonment
	// it is released rather than reused, because the goroutine that outlived
	// the Write still owns it.
	scratch []byte
}

func (cw *contextChunkWriter) Write(b []byte) (int, error) {
	written := 0
	for len(b) > 0 {
		if err := cw.ctx.Err(); err != nil {
			if written == 0 {
				return 0, err
			}
			return written, err
		}
		n := writeBytesChunkSize
		if n > len(b) {
			n = len(b)
		}
		if cap(cw.scratch) < n {
			cw.scratch = make([]byte, writeBytesChunkSize)
		}
		chunk := cw.scratch[:n]
		copy(chunk, b[:n])
		type writeResult struct {
			n   int
			err error
		}
		done := make(chan writeResult, 1)
		go func() {
			wrote, err := cw.w.Write(chunk)
			done <- writeResult{wrote, err}
		}()
		select {
		case <-cw.ctx.Done():
			// The goroutine is still inside cw.w.Write and still owns chunk.
			// Drop this writer's claim on the backing array so nothing can
			// reuse it underneath that write.
			cw.scratch = nil
			return written, cw.ctx.Err()
		case res := <-done:
			if res.n < 0 || res.n > n {
				return written, io.ErrShortWrite
			}
			written += res.n
			if res.err != nil {
				return written, res.err
			}
			if res.n < n {
				return written, io.ErrShortWrite
			}
			b = b[res.n:]
		}
	}
	return written, nil
}

// Unwrap exposes the sink underneath so callers that need the CONCRETE writer
// still find it through the wrapper. isTerminal type-asserts *os.File to decide
// `index`'s output format and whether to draw a progress bar; without this,
// wrapping stdout would silently turn a terminal into a pipe.
func (cw *contextChunkWriter) Unwrap() io.Writer { return cw.w }

// writeBytesWithContext writes b to w in chunks, returning ctx.Err() as soon as
// the context is canceled. A cache hit can be megabytes; a plain Write would
// ignore SIGINT until the whole buffer is flushed.
func writeBytesWithContext(ctx context.Context, w io.Writer, b []byte) error {
	_, err := contextChunkWriterFor(ctx, w).Write(b)
	return err
}

func Run(ctx context.Context, opts Options, args []string) error {
	if opts.Version == "" {
		opts.Version = "dev"
	}
	if opts.Stdout == nil {
		opts.Stdout = io.Discard
	}
	if opts.Stderr == nil {
		opts.Stderr = io.Discard
	}

	// Every command's output goes through the cancellable writer, not just the
	// ones that stream a graph. Execute trades the first SIGINT's "terminate the
	// process" for "cancel this context", and that trade is only honest if every
	// path HAS an observation point: a command that writes straight to a pipe
	// whose reader has stalled parks inside write(2), where no cancellation can
	// reach it, and the operator who already pressed Ctrl-C has to press it
	// again — strictly worse than the no-handler behavior this replaced. Wrapping
	// once here covers the paths with no long-running work of their own (help,
	// capabilities, version, agent-guide, init-agents, snapshot-query, doctor)
	// and the diagnostics on stderr (progress events, partial-snapshot warnings)
	// without threading a context through each of them. The streaming commands
	// below wrap again for their own sinks; a second wrapper only re-chunks
	// bytes that are already 64 KiB or smaller, and its ctx check is the same
	// check.
	opts.Stdout = contextChunkWriterFor(ctx, opts.Stdout)
	opts.Stderr = contextChunkWriterFor(ctx, opts.Stderr)

	if len(args) == 0 {
		printHelp(opts.Stdout)
		return nil
	}

	// Per-command help: `entire graph <cmd> --help` prints that command's detail
	// view and exits, without touching each runX. Only fires for commands that
	// have a doc entry — which includes `help` itself, so `help --help` prints
	// help's own detail view rather than the root listing. A bare `--help` has
	// no command word and is handled above.
	if doc, ok := findCommandDoc(args[0]); ok && wantsHelp(doc, args[1:]) {
		return renderCommandHelp(opts.Stdout, args[0])
	}

	normalized, err := normalizeCommandArgs(args[0], args[1:])
	if err != nil {
		return err
	}
	args = append([]string{args[0]}, normalized...)
	return commandlimit.Run(ctx, func(ctx context.Context) error { return dispatch(ctx, opts, args) })
}

// dispatch runs one command with arguments already normalized by Run.
func dispatch(ctx context.Context, opts Options, args []string) error {
	// Graph and transcript workloads share a memory budget. Lightweight
	// commands return directly to avoid starting a process monitor.
	var budgeted func(context.Context, Options, []string) error
	switch args[0] {
	case "diff":
		budgeted = runDiff
	case "commit":
		budgeted = runCommit
	case "checkpoint":
		budgeted = runCheckpoint
	case "analyze":
		budgeted = runAnalyze
	case "configure":
		if err := parseConfigureArgs(args[1:]); err != nil {
			return err
		}
		path, err := invocationlog.Configure(ctx, args[2] == "true")
		if err != nil {
			return err
		}
		_, err = fmt.Fprintf(opts.Stdout, "graph.log=%s (%s)\n", args[2], termsafe.Line(path))
		return err
	case "doctor":
		return runDoctor(ctx, opts, args[1:])
	case "cache":
		return runCache(ctx, opts, args[1:])
	case "capabilities":
		return runCapabilities(opts, args[1:])
	case "snapshot", "symbols", "edges":
		budgeted = func(ctx context.Context, opts Options, flags []string) error {
			return runProviderRecords(ctx, opts, flags, args[0])
		}
	case "snapshot-query":
		return runSnapshotQuery(opts, args[1:])
	case "query", "search":
		budgeted = runSearch
	case "store":
		budgeted = runStore
	case "context":
		budgeted = runContext
	case "index":
		budgeted = runIndex
	case "health":
		budgeted = runHealth
	case "def":
		budgeted = runDef
	case "explain":
		budgeted = runExplain
	case "neighbors":
		budgeted = func(ctx context.Context, opts Options, flags []string) error {
			return runPerSymbol(ctx, opts, flags, "neighbors", "json", runNeighbors)
		}
	case "impact":
		budgeted = func(ctx context.Context, opts Options, flags []string) error {
			return runPerSymbol(ctx, opts, flags, "impact", "text", runImpact)
		}
	case "file":
		budgeted = runFileCard
	case "path":
		budgeted = runPath
	case "entry-points":
		budgeted = runEntryPoints
	case "unused":
		budgeted = runUnused
	case "cycles":
		budgeted = runCycles
	case "check-imports":
		budgeted = runCheckImports
	case "relation-diff":
		budgeted = runRelationDiff
	case "risk":
		budgeted = runRisk
	case "stats":
		budgeted = runStats
	case "statusline":
		// Resolve the graph options below, but never start a memory monitor.
	case "agent-guide":
		return runAgentGuide(ctx, opts, args[1:])
	case "setup":
		return runSetup(ctx, opts, args[1:])
	case "hook":
		return runHook(opts, args[1:])
	case "version", "--version", "-v":
		if len(args) > 1 && args[1] == "--json" {
			return json.NewEncoder(termsafe.NewJSONWriter(opts.Stdout)).Encode(map[string]string{
				"provider":          sem.ProviderName,
				"version":           opts.Version,
				"identity_revision": sem.IdentityRevision(),
			})
		}
		fmt.Fprintln(opts.Stdout, opts.Version)
		return nil
	case "help", "--help", "-h":
		if args[0] == "help" && len(args) == 2 {
			return renderCommandHelp(opts.Stdout, args[1])
		}
		printHelp(opts.Stdout)
		return nil
	case "init-agents":
		// Removed, not aliased: the rename should propagate to scripts and docs,
		// but the failure has to say where the command went or every caller built
		// against an older release is left diagnosing a typo that is not one.
		return fmt.Errorf("init-agents was folded into \"setup\"; run \"entire graph setup\" (same flags)")
	default:
		return fmt.Errorf("unknown command %q; run \"entire graph help\" to list commands", args[0])
	}
	if args[0] != "stats" {
		if err := sem.ValidateExtensionAliases(); err != nil {
			if args[0] == "statusline" {
				opts.skipStatusIndex = true
				return runStatusline(ctx, opts, args[1:])
			}
			return err
		}
	}
	switch args[0] {
	case "stats", "diff", "analyze", "commit", "checkpoint":
		// These commands do not load a graph snapshot.
	default:
		limit, err := sem.ConfiguredMaxParseBytes()
		opts.maxParseBytes = limit
		if args[0] == "statusline" {
			opts.skipStatusIndex = err != nil
			return runStatusline(ctx, opts, args[1:])
		}
		if err != nil {
			return err
		}
	}
	if opts.startMemoryBudget != nil {
		stop := opts.startMemoryBudget()
		defer stop()
		if raw := opts.Env.MemoryLimitBytes; raw != "" {
			limit, err := strconv.ParseUint(raw, 10, 63)
			if err != nil || limit == 0 {
				return fmt.Errorf("%s must be a positive decimal byte count up to %d", envMemoryLimitBytes, int64(math.MaxInt64))
			}
			return membudget.RunLimited(ctx, int64(limit), func(limited context.Context) error {
				opts.Stdout = contextChunkWriterFor(limited, opts.Stdout)
				opts.Stderr = contextChunkWriterFor(limited, opts.Stderr)
				return budgeted(limited, opts, args[1:])
			})
		}
	}
	return budgeted(ctx, opts, args[1:])
}

// printHelp renders the grouped root listing. Per-command detail lives in
// renderCommandHelp; both read from the commandDocs registry in help.go.
func printHelp(out io.Writer) {
	renderRootHelp(out)
}

func runDoctor(ctx context.Context, opts Options, args []string) error {
	asJSON := false
	var asserts []string
	var cacheFlag, repoFlag string
	for index := 0; index < len(args); index++ {
		switch args[index] {
		case "--json":
			asJSON = true
		case "--repo":
			if index+1 >= len(args) || args[index+1] == "" {
				return errors.New("doctor --repo needs a directory")
			}
			index++
			repoFlag = args[index]
		case "--cache-dir":
			if index+1 >= len(args) {
				return errors.New("doctor --cache-dir needs a directory")
			}
			index++
			cacheFlag = args[index]
		case "--assert":
			// Repeatable: a harness usually drives more than one verb, and finding out about the
			// second one only after the first has been fixed costs another whole run.
			if index+1 >= len(args) {
				return errors.New("doctor --assert needs a command line, for example --assert \"search --profile full\"")
			}
			index++
			asserts = append(asserts, args[index])
		default:
			return errors.New("doctor accepts only --json, --repo DIR, --cache-dir DIR and --assert \"<command line>\"")
		}
	}
	// The assertions run FIRST and stop the report: a caller that asked whether this binary can
	// serve its command line wants that answer, and printing an otherwise-healthy environment
	// report above the failure buries it.
	for _, spec := range asserts {
		if err := checkPreflight(opts.Version, spec); err != nil {
			return err
		}
	}
	if len(asserts) > 0 && !asJSON {
		for _, spec := range asserts {
			fmt.Fprintf(opts.Stdout, "assert_ok=%q\n", spec)
		}
	}
	if opts.logging.Source == "" {
		cfg, err := loadInvocationSettings(ctx, opts.Env.PluginDataDir, opts.Stderr)
		if err != nil {
			return err
		}
		opts.logging = cfg
	}
	report := map[string]any{
		"provider":  sem.ProviderName,
		"version":   opts.Version,
		"no_egress": true,
		"logging":   opts.logging,
		"environment": map[string]string{
			envCLIVersion:    valueOrUnset(opts.Env.CLIVersion),
			envRepoRoot:      valueOrUnset(opts.Env.RepoRoot),
			envPluginDataDir: valueOrUnset(opts.Env.PluginDataDir),
		},
		"phase_1_local_only": map[string]bool{
			"fetch_remote_code":              false,
			"download_grammars_or_assets":    false,
			"upload_telemetry":               false,
			"call_hosted_model_apis":         false,
			"call_remote_embedding_provider": false,
			"perform_network_discovery":      false,
		},
	}
	if len(asserts) > 0 {
		// Reaching here means every assertion parsed, so the JSON says so explicitly rather than
		// leaving a caller to infer success from the absence of an error.
		report["asserted_command_lines"] = asserts
	}
	if !asJSON {
		fmt.Fprintf(opts.Stdout, "ENTIRE_CLI_VERSION=%s\n", valueOrUnset(opts.Env.CLIVersion))
		fmt.Fprintf(opts.Stdout, "ENTIRE_REPO_ROOT=%s\n", valueOrUnset(opts.Env.RepoRoot))
		fmt.Fprintf(opts.Stdout, "ENTIRE_PLUGIN_DATA_DIR=%s\n", valueOrUnset(opts.Env.PluginDataDir))
		fmt.Fprintln(opts.Stdout, "no_egress=true")
		fmt.Fprintf(opts.Stdout, "logging=%t\nlogging_source=%s\nlogging_directory=%s\n", opts.logging.Enabled, opts.logging.Source, termsafe.Line(opts.logging.Directory))
	}

	if opts.Env.PluginDataDir != "" {
		if err := os.MkdirAll(opts.Env.PluginDataDir, 0o700); err != nil {
			return fmt.Errorf("create plugin data dir: %w", err)
		}
		probe, err := os.CreateTemp(opts.Env.PluginDataDir, ".write-test-*")
		if err != nil {
			return fmt.Errorf("write plugin data dir: %w", err)
		}
		probeName := probe.Name()
		if err := probe.Close(); err != nil {
			return fmt.Errorf("close plugin data probe: %w", err)
		}
		if err := os.Remove(probeName); err != nil {
			return fmt.Errorf("remove plugin data probe: %w", err)
		}
		report["plugin_data_dir"] = "writable"
		if !asJSON {
			fmt.Fprintln(opts.Stdout, "plugin_data_dir=writable")
		}
	}

	// Where the cache lives and how big it is: a cache is derivative state, and
	// one entry can be many times the size of the source it was built from.
	// A --repo that names no directory is reported below as repo_error and a
	// problem; the cache is still measured where it would be without placement.
	cacheDir, _ := cacheDirForMaintenance(ctx, opts, repoFlag, cacheFlag)
	cache := sem.MeasureCache(cacheDir)
	report["cache"] = cache
	if !asJSON {
		fmt.Fprintf(opts.Stdout, "cache_dir=%s\n", termsafe.Line(valueOrUnset(cache.Dir)))
		fmt.Fprintf(opts.Stdout, "cache_exists=%t\n", cache.Exists)
		fmt.Fprintf(opts.Stdout, "cache_bytes=%d\n", cache.Bytes)
		fmt.Fprintf(opts.Stdout, "cache_files=%d\n", cache.Files)
		fmt.Fprintf(opts.Stdout, "cache_staging_files=%d\n", cache.StagingFiles)
		if cache.Truncated {
			fmt.Fprintln(opts.Stdout, "cache_size_truncated=true")
		}
	}

	// The engine every graph command starts, and the entire binaries a shell or a hook could
	// run. A failure in either is a problem: doctor reports everything, then exits non-zero.
	checks := &doctorChecks{report: report, text: !asJSON, out: opts.Stdout}
	checks.engine(ctx)
	checks.entireOnPath(os.Getenv("PATH"))

	repo, err := resolveRepo(ctx, opts.Env, repoFlag)
	if err == nil {
		// Snapshot construction converts the resolved repository to an absolute,
		// cleaned path before deriving either RepoRoot or RepoKey. Doctor is the
		// preflight for that snapshot, so advertise the same spelling rather than
		// the caller's possibly-relative ENTIRE_REPO_ROOT value.
		repo, err = filepath.Abs(repo)
	}
	if err != nil {
		report["repo_root"] = ""
		report["repo_error"] = err.Error()
		if !asJSON {
			fmt.Fprintf(opts.Stdout, "repo_root=%s\n", valueOrUnset(""))
			fmt.Fprintf(opts.Stdout, "repo_error=%s\n", err)
		}
		// Any failure of a chosen path, from either source, is a problem; a
		// failure to discover a repository when none was chosen is not.
		if chosen := chosenRepo(opts.Env, repoFlag); chosen != "" {
			source := "--repo "
			if repoFlag == "" {
				source = "ENTIRE_REPO_ROOT "
			}
			if errors.Is(err, agentsetup.ErrNoSuchDirectory) {
				// The message already names the path.
				checks.problem(source + err.Error())
			} else {
				checks.problem(source + chosen + ": " + err.Error())
			}
		}
		return checks.finish()
	}
	report["repo_root"] = repo
	// The repo_key and schema_version this binary WILL use are part of the
	// doctor report so a consumer can verify the seam contract up front. Brain
	// runs doctor before every snapshot; discovering a repo_key rule mismatch or
	// an unsupported schema major here costs milliseconds, whereas discovering
	// it from the finished snapshot costs the whole (up to 30 minute) run.
	report["repo_key"] = sem.RepoKey(ctx, repo)
	report["schema_version"] = sem.SchemaVersion
	if !asJSON {
		fmt.Fprintf(opts.Stdout, "repo_root=%s\n", repo)
	}
	// --repo asks whether that repository is set up for agents. Without it the installation is
	// not checked: doctor also runs before every Brain snapshot, in repositories that may never
	// have run setup.
	if repoFlag != "" {
		checks.installation(ctx, opts, repo)
	}
	return checks.finish()
}

func runCapabilities(opts Options, args []string) error {
	if len(args) != 1 || args[0] != "--json" {
		return errors.New("capabilities requires --json")
	}
	if err := sem.ValidateExtensionAliases(); err != nil {
		return err
	}
	return json.NewEncoder(termsafe.NewJSONWriter(opts.Stdout)).Encode(sem.Capabilities())
}

// Validate the stream settings once, before opening a caller-named file.
// The encoder uses the same decisions for stdout and staged output.
type recordStreamOptions struct {
	profile                     sem.Profile
	filterActive, compact, scip bool
}

func runProviderRecords(ctx context.Context, opts Options, args []string, mode string) error {
	flags, rest, err := parseProviderFlags(args)
	if err != nil {
		return err
	}
	flags.Workers, err = opts.Env.resolveWorkers(flags.Workers)
	if err != nil {
		return err
	}
	if len(rest) != 0 {
		return unexpectedArgumentsError(mode, opts.Version, rest)
	}
	if mode != "snapshot" && mode != "symbols" && mode != "edges" {
		return fmt.Errorf("unknown provider record mode %q", mode)
	}
	stream := recordStreamOptions{
		filterActive: flags.relationFilterActive(),
		compact:      flags.Format == "compact-ndjson",
		scip:         flags.Format == "scip",
	}
	if flags.Format != "ndjson" && !stream.compact && !stream.scip {
		if mode == "snapshot" {
			return fmt.Errorf("%s requires --format ndjson, compact-ndjson, or scip", mode)
		}
		return fmt.Errorf("%s requires --format ndjson", mode)
	}
	if (stream.compact || stream.scip) && mode != "snapshot" {
		return fmt.Errorf("--format %s is only valid for snapshot", flags.Format)
	}
	if (stream.compact || stream.scip) && stream.filterActive {
		return fmt.Errorf("--format %s requires a complete snapshot; remove the relation filters (--to/--from/--relation/--min-confidence/--confidence-below/--resolution/--provenance)", flags.Format)
	}
	if stream.scip && flags.Progress {
		return errors.New("--format scip cannot be combined with --progress; stderr is reserved for the JSON omission note")
	}
	stream.profile, err = parseProfile(flags.Profile)
	if err != nil {
		return err
	}
	if stream.filterActive && mode == "symbols" {
		return fmt.Errorf("--to/--from/--relation/--min-confidence/--confidence-below/--resolution/--provenance filter relations; use `edges` (not `symbols`)")
	}
	repo, err := resolveRepo(ctx, opts.Env, flags.Repo)
	if err == nil {
		ctx, err = sem.WithCheckouts(ctx, repo, flags.submodules, flags.nested)
	}
	if err != nil {
		return err
	}
	// Only records follow --output. Ordinary files publish after the whole
	// stream succeeds. Existing pipes and character devices receive it live.
	if flags.Output == "" {
		return writeProviderRecords(ctx, opts, repo, mode, flags, stream, opts.Stdout)
	}
	file, err := openOutputFile(ctx, repo, flags.Output, 0o644)
	if err != nil {
		return fmt.Errorf(`open --output file "%s": %w`, termsafe.Line(flags.Output), err)
	}
	defer file.discard()
	sink := &errCapturingWriter{w: file}
	producerErr := writeProviderRecords(ctx, opts, repo, mode, flags, stream, sink)
	if sink.err != nil {
		err = sink.err
	} else if producerErr != nil {
		return producerErr
	} else {
		err = file.publish(ctx, nil)
	}
	if err != nil {
		return fmt.Errorf(`write --output file "%s": %w`, termsafe.Line(flags.Output), err)
	}
	return nil
}

func writeProviderRecords(ctx context.Context, opts Options, repo, mode string, flags providerFlags, stream recordStreamOptions, recordsOut io.Writer) error {
	filterActive, compact, scip := stream.filterActive, stream.compact, stream.scip
	options := opts.snapshotOptions(stream.profile, flags.Worktree, flags.IgnoreFiles, flags.IncludeFiles)
	options.Workers = flags.Workers
	options.NoNetwork = flags.NoNetwork
	if flags.Progress {
		options.Progress = func(event sem.ProgressEvent) {
			fmt.Fprintf(opts.Stderr, "graph progress phase=%s files=%d/%d symbols=%d relations=%d heap=%d rss=%d elapsed=%s\n",
				event.Phase,
				event.FilesDone,
				event.FilesTotal,
				event.Symbols,
				event.Relations,
				event.HeapAlloc,
				event.MaxRSSBytes,
				event.Elapsed.Round(time.Millisecond),
			)
		}
	}
	// Native and compact encoders stream records directly. SCIP must collect the
	// complete graph before writing its single protobuf Index message.
	var scipEncoder *sem.SCIPSnapshotEncoder
	newRecordEncoder := func(out io.Writer) func(any) error {
		if scip {
			// NOT wrapped. `--format scip` writes a binary protobuf Index, and the C1
			// rewrite is defined over a TEXT stream: it would rewrite any 0xc2 0x8X
			// pair the wire format happens to contain -- a varint, a length prefix, a
			// UTF-8 name -- into six ASCII bytes, and the result no longer parses as
			// an Index at all. A hostile pathname in this stream reaches a terminal
			// only after a consumer has decoded the protobuf and chosen to render it,
			// which is that consumer's escape to apply, not this encoder's.
			scipEncoder = sem.NewSCIPSnapshotEncoder(out, "")
			return scipEncoder.Encode
		}
		// Wrapped once here rather than in either branch below: both encoders write
		// repository-controlled pathnames and entity names, and a snapshot carries no
		// source text, so a hostile PATHNAME is the only C1 these streams can hold.
		out = termsafe.NewJSONWriter(out)
		var encode func(any) error
		if compact {
			encode = sem.NewCompactSnapshotEncoder(out).Encode
		} else {
			encoder := json.NewEncoder(out)
			encoder.SetEscapeHTML(false) // match json.Marshal used elsewhere (no < escaping)
			encode = encoder.Encode
		}
		// The header names no absolute path: the stream's paths are all
		// repository-relative, and a snapshot file must not disclose where the
		// repository was checked out. capture still sees the real root, which
		// the records cache checks before it stores an entry.
		return func(record any) error {
			if header, ok := record.(sem.SnapshotHeader); ok {
				header.RepoRoot = sem.PortableRepoRoot
				header.SchemaFeatures = withPortableRepoRootFeature(header.SchemaFeatures)
				record = header
			}
			return encode(record)
		}
	}
	encodeRecord := newRecordEncoder(contextChunkWriterFor(ctx, recordsOut))
	if scipEncoder != nil {
		// The version is read inside the snapshot build, through the reader that
		// is already validated, bounded and pinned to this snapshot's revision.
		// Reading it here instead would run Git before the metadata preflight and
		// touch the filesystem without the provider's guards.
		scipEncoder.ConfigureSnapshot(&options)
	}

	// Targeted edge query: when --to/--from/--relation is set, emit only matching
	// relations (plus header/summary), never files/symbols. Turns "callers of X"
	// into a tiny reply instead of dumping the whole graph for the caller to grep.
	// Streaming-safe: idMatches keys off the stable ID's trailing name segment, so
	// no in-memory symbol table is needed. Only meaningful in edges/snapshot modes.
	// Capture the summary as it streams past so we can loudly warn on a partial
	// parse. Without this the CLI discards the summary and a run that silently
	// parsed only a fraction of the repo (e.g. a mis-scoped subdir) looks clean.
	var summary *sem.SnapshotSummary
	var snapshotHeader sem.SnapshotHeader
	capture := func(record any) {
		switch r := record.(type) {
		case sem.SnapshotHeader:
			snapshotHeader = r
		case sem.SnapshotSummary:
			s := r
			summary = &s
		}
	}

	streamSnapshot := opts.streamSnapshot
	if streamSnapshot == nil {
		streamSnapshot = sem.StreamSnapshot
	}
	// Serve from the committed-record cache when possible. The cache is keyed on
	// the exact HEAD commit and tree, the mode, and output-affecting options, so
	// an unchanged HEAD skips the expensive re-index. It is deliberately bypassed
	// for --worktree, whose source cannot be pinned to one tree, and for SCIP.
	//
	// A targeted edge query (--to/--from/--relation) reads and fills the SAME
	// entry an unfiltered `edges` run does and filters it, because its output is
	// exactly that stream's header, matching relations and summary. It used to
	// take no cache at all, so `--cache-dir` was accepted and silently ignored and
	// every "callers of X" rebuilt the whole graph.
	outputMode := mode
	if filterActive {
		outputMode = "edges"
	}
	cacheMode := outputMode
	if compact && !filterActive {
		cacheMode = "snapshot:compact-ndjson-v1"
	}
	cacheDir := resolveRepoCacheDir(ctx, repo, flags.CacheDir, opts.Env.PluginDataDir)
	useCache := !flags.DisableCache && !flags.Worktree && !scip && cacheDir != ""
	var commit, tree string
	cacheContext := ctx
	if useCache {
		var validationErr error
		cacheContext, validationErr = sem.WithGitMetadataValidationForSetup(ctx, repo)
		if validationErr != nil {
			// Cache probing is optional and runs before provider construction. Unsafe
			// metadata disables the probe; the provider below selects its warned,
			// filesystem-only fallback without starting Git.
			useCache = false
		}
	}
	if useCache {
		if c, t, headErr := gitutil.HeadCommitAndTree(cacheContext, repo); headErr == nil && c != "" && t != "" {
			commit = c
			tree = t
		} else {
			useCache = false
		}
	}
	var recordsCache *sem.ProviderRecordsCacheTransaction
	if useCache {
		var err error
		recordsCache, err = sem.BeginProviderRecordsCache(cacheContext, repo, opts.Version, commit, tree, cacheMode, cacheDir, options)
		if err != nil {
			// Cache setup is optional. The uncached stream below will surface any
			// policy-input error that also prevents a correct build.
			recordsCache = nil
		} else {
			// Pin matcher construction to the exact policy bytes that keyed this
			// lookup, and carry the same transaction through storage below.
			options = recordsCache.Options()
		}
	}
	// The spool is created only on a cache miss and consumed by Store; the
	// deferred Abandon covers every other exit (stream error, provenance
	// refusal upstream of Store) so a failed run leaves no temporary behind.
	var spool *sem.ProviderRecordsSpool
	defer func() { spool.Abandon() }()

	reportHit := func(source string) {
		if flags.Progress {
			fmt.Fprintf(opts.Stderr, "graph progress phase=cache-hit source=%s\n", source)
		}
	}
	// A complete index can serve every stream shape except SCIP, which
	// needs private reference data. Use the live encoder and filter so a
	// replay needs neither a second parse nor a cache file per output mode.
	matched := 0
	emit := func(record any) error {
		capture(record)
		if !includeRecord(outputMode, record) {
			return nil
		}
		if r, ok := record.(sem.RelationRecord); ok && filterActive {
			if !relationMatches(r, flags) {
				return nil
			}
			matched++
		}
		return encodeRecord(record)
	}
	tryIndex := func() (bool, error) {
		hit, err := recordsCache.ReplayIndex(emit)
		if hit && err == nil {
			reportHit("index")
			warnIfPartial(opts.Stderr, flags.Worktree, summary)
		}
		return hit, err
	}
	if filterActive {
		reportMatched := func(matched int) {
			fmt.Fprintf(opts.Stderr, "graph: %d edge(s) matched (--to=%q --from=%q --relation=%s)\n",
				matched, flags.To, flags.From, strings.Join(flags.Relation, ","))
		}
		if recordsCache != nil {
			if records, cachedSummary, hit := recordsCache.LoadPortable(); hit {
				filtered, matched, ok := filterCachedEdgeRecords(records, flags)
				if ok {
					// Same wrap as the unfiltered hit below: escaping is idempotent, and an
					// entry written before the C1 rule must not reach the terminal raw.
					if err := writeBytesWithContext(ctx, termsafe.NewJSONWriter(recordsOut), filtered); err != nil {
						return err
					}
					reportHit("records")
					warnIfPartial(opts.Stderr, flags.Worktree, cachedSummary)
					reportMatched(matched)
					return nil
				}
			}
		}
		if hit, err := tryIndex(); hit || err != nil {
			if err == nil {
				reportMatched(matched)
			}
			return err
		}
		// On a miss, the unfiltered edges stream is teed into the cache entry while
		// only the matching relations reach stdout, so the next targeted query on
		// this tree, whatever it asks, is a hit.
		var cacheRecord func(any) error
		if spool = beginRecordsSpool(recordsCache, opts.Stderr); spool != nil {
			cacheRecord = newRecordEncoder(spool)
		}
		if err := streamSnapshot(ctx, repo, opts.Version, options, func(record any) error {
			if cacheRecord != nil && includeRecord("edges", record) {
				if err := cacheRecord(record); err != nil {
					return err
				}
			}
			return emit(record)
		}); err != nil {
			return err
		}
		warnIfPartial(opts.Stderr, flags.Worktree, summary)
		truncated := sem.SnapshotTruncated(summary)
		if truncated {
			// Same refusal as the main path: a truncated index must not become
			// the cached answer. An earlier merge of this hunk kept the warning
			// and the Store, which printed "were not cached" and then cached.
			// The spool is left for the deferred Abandon.
			fmt.Fprintln(opts.Stderr, "graph: index is truncated (E_ANALYSIS_BUDGET_EXCEEDED); the matched edges are partial and were not cached")
		}
		reportMatched(matched)
		if spool != nil && !truncated {
			// Best effort: a failed cache write never fails the command, but it is
			// said once on stderr rather than silently costing a re-parse per run.
			if err := recordsCache.Store(spool, summary, snapshotHeader); err != nil {
				warnf(opts.Stderr, "provider records cache not stored: %v", err)
			}
			spool = nil
		}
		return nil
	}

	if recordsCache != nil {
		if records, cachedSummary, hit := recordsCache.LoadPortable(); hit {
			// Replayed bytes need the same wrap the encoder below gets. This path does
			// not go through encodeRecord at all, so a cache entry written before the
			// C1 rule existed — or by any build that predates it — would stream the
			// repository's raw control straight to the terminal on every hit. Escaping
			// is idempotent, so a clean entry passes through unchanged.
			if err := writeBytesWithContext(ctx, termsafe.NewJSONWriter(recordsOut), records); err != nil {
				return err
			}
			reportHit("records")
			warnIfPartial(opts.Stderr, flags.Worktree, cachedSummary)
			return nil
		}
	}

	if hit, err := tryIndex(); hit || err != nil {
		return err
	}
	// On a miss, tee the serialized record stream into the disk spool so we can
	// persist it after a successful run without a second pass over the graph.
	// The spool gzips to a temporary file in the cache directory, so the tee's
	// memory stays constant whatever the graph's size: the cache is on by
	// default, and an in-memory capture here once held the command's ENTIRE
	// output — or, capped, silently stored nothing on exactly the large
	// repositories the cache matters most for.
	//
	// The record side stays wrapped for cancellation: a run that is cancelled
	// must stop writing, not drain the rest of the graph into a pipe nobody is
	// reading, or into an --output file nobody will finish. The wrapper is
	// idempotent, so this is a no-op when the destination was already wrapped
	// at entry.
	if spool = beginRecordsSpool(recordsCache, opts.Stderr); spool != nil {
		encodeRecord = newRecordEncoder(io.MultiWriter(contextChunkWriterFor(ctx, recordsOut), spool))
	}
	if err := streamSnapshot(ctx, repo, opts.Version, options, emit); err != nil {
		return err
	}
	if scipEncoder != nil {
		if err := writeSCIPOmissionNote(opts.Stderr, scipOmissionNoteWithSummary(scipEncoder.OmissionNote(), summary)); err != nil {
			return err
		}
	} else {
		warnIfPartial(opts.Stderr, flags.Worktree, summary)
	}
	if sem.SnapshotTruncated(summary) {
		// A truncated graph must never become the cached answer for this tree:
		// the cache key is the tree and the graph-shaping options, so a stored
		// truncation would be served to every later caller as if it were the
		// complete index. The spool is left non-nil so the deferred Abandon
		// discards it.
		fmt.Fprintln(opts.Stderr, "graph: index is truncated (E_ANALYSIS_BUDGET_EXCEEDED); result is partial and was not cached")
	} else if spool != nil {
		// Best effort: a failed cache write never fails the command, but it is
		// said once on stderr rather than silently costing a re-parse per run.
		if err := recordsCache.Store(spool, summary, snapshotHeader); err != nil {
			warnf(opts.Stderr, "provider records cache not stored: %v", err)
		}
		spool = nil
	}
	return nil
}

// beginRecordsSpool opens the disk spool a cold run tees its records into, or
// returns nil (after one stderr line) when the cache cannot take them. The
// spool writes ALWAYS report success to the io.MultiWriter that also feeds
// stdout only in the sense that a working spool never short-writes; a spool
// that cannot even open is dropped here so no cache failure can abort the
// stream the command exists to produce. Its predecessor buffered the capture
// in memory under a 64MB cap and silently stored nothing past it, so every
// repository whose snapshot outgrew the cap re-parsed on each run.
func beginRecordsSpool(recordsCache *sem.ProviderRecordsCacheTransaction, stderr io.Writer) *sem.ProviderRecordsSpool {
	spool, err := recordsCache.NewSpool()
	if err != nil {
		warnf(stderr, "provider records cache unavailable: %v", err)
		return nil
	}
	return spool
}

func scipOmissionNoteWithSummary(note sem.SCIPOmissionNote, summary *sem.SnapshotSummary) sem.SCIPOmissionNote {
	if summary == nil {
		return note
	}
	note.WarningCount = len(summary.Warnings)
	note.PartialFailureCount = len(summary.PartialFailures)
	// The records themselves, not just how many. SCIP cannot represent a file
	// that was discovered but not parsed, so without these the note is the only
	// place that information could have survived, and it was being reduced to an
	// integer.
	note.PartialFailures = summary.PartialFailures
	// Which languages were only inventoried, so a consumer can scope trust per
	// language the way the feed contract expects.
	note.LanguageTiers = summary.LanguageTiers
	level := summary.Stats.CompletenessLevel
	if level == "" || level == "ok" {
		return note
	}
	note.PartialSnapshot = true
	note.CompletenessLevel = level
	return note
}

func writeSCIPOmissionNote(w io.Writer, note sem.SCIPOmissionNote) error {
	// The note is the one TEXT stream `--format scip` writes, and it is written to
	// a terminal. It is wrapped for the same structural reason every other machine
	// encoder here is: a sink left unwrapped is the one the next field added to
	// this record forgets about.
	encoder := json.NewEncoder(termsafe.NewJSONWriter(w))
	encoder.SetEscapeHTML(false)
	return encoder.Encode(note)
}

// warnIfPartial prints a loud stderr banner when the snapshot did not fully cover
// the repository, so a silent partial parse (the #1 sharp edge: running in a
// mis-scoped subdir without --worktree, which indexes only a stray config file
// and reports "ok") becomes impossible to miss. Silent on a clean "ok" run.
func warnIfPartial(w io.Writer, worktree bool, s *sem.SnapshotSummary) {
	if s == nil {
		return
	}
	level := s.Stats.CompletenessLevel
	if level == "" || level == "ok" {
		return
	}
	headline := fmt.Sprintf("⚠️  graph is %s: parsed %d/%d files, %d symbols, %d relations (languages: %s).",
		strings.ToUpper(level), s.Stats.ParsedFiles, s.Stats.Files, s.Stats.Symbols,
		s.Stats.Relations, strings.Join(s.Languages, ", "))
	if sem.ShouldUseColor(w) {
		// Loud warning tier: bright yellow, one slot above warnf's plain
		// yellow (palette @ bc9a821d reserves "11" for the louder tier).
		headline = "\x1b[93m" + headline + "\x1b[0m"
	}
	fmt.Fprintf(w, "\n%s\n", headline)
	switch {
	case s.Stats.Files <= 2 && !worktree:
		fmt.Fprintf(w, "   Only %d file(s) were discovered — you may be indexing a subdirectory or an\n"+
			"   unexpected commit. Run from the repo root, or pass --worktree to index the\n"+
			"   working tree instead of HEAD.\n", s.Stats.Files)
	case s.Stats.ParsedFiles*2 < s.Stats.Files:
		fmt.Fprintf(w, "   Over half the discovered files were not parsed (unsupported language or\n"+
			"   parse errors). Graph queries will miss code in those files.\n")
	default:
		fmt.Fprintf(w, "   The graph is incomplete; treat query results as partial.\n")
	}
}

// filterCachedEdgeRecords applies a targeted edge query to a cached `edges`
// stream, which holds only the header, relations and summary (includeRecord):
// relation lines pass when they match and everything else passes, exactly as
// the uncached targeted stream decides. Lines are passed through as stored, so a
// hit is byte-identical to the miss that wrote it. A line that does not decode reports !ok, and the caller
// rebuilds rather than trusting an entry it cannot read.
func filterCachedEdgeRecords(records []byte, flags providerFlags) ([]byte, int, bool) {
	var filtered bytes.Buffer
	matched := 0
	for len(records) > 0 {
		line := records
		if index := bytes.IndexByte(records, '\n'); index >= 0 {
			line, records = records[:index+1], records[index+1:]
		} else {
			records = nil
		}
		if len(bytes.TrimSpace(line)) == 0 {
			continue
		}
		var kind sem.ProviderRecord
		if err := json.Unmarshal(line, &kind); err != nil {
			return nil, 0, false
		}
		if kind.RecordType == "relation" {
			var relation sem.RelationRecord
			if err := json.Unmarshal(line, &relation); err != nil {
				return nil, 0, false
			}
			if !relationMatches(relation, flags) {
				continue
			}
			matched++
		}
		filtered.Write(line)
	}
	return filtered.Bytes(), matched, true
}

// includeRecord filters streamed records for the symbols and edges modes, which
// emit a subset of the full snapshot.
func includeRecord(mode string, record any) bool {
	switch record.(type) {
	case sem.FileRecord, sem.ExternalRecord:
		return mode == "snapshot"
	case sem.SymbolRecord:
		return mode == "snapshot" || mode == "symbols"
	case sem.RelationRecord:
		return mode == "snapshot" || mode == "edges"
	default: // header, summary
		return true
	}
}

// defaultMaxSeconds sets the analysis budget for diff, commit and analyze.
// Passing --max-seconds 0 disables it. The caller's context still governs
// writing the result and any W_ANALYSIS_BUDGET_EXCEEDED warnings to stdout.
const defaultMaxSeconds = 120

type commonFlags struct {
	Repo     string
	JSON     bool
	Progress bool
	// MaxSeconds is the overall analysis budget in seconds; -1 means the flag
	// was not given (commands apply their default), 0 means unlimited.
	MaxSeconds int
	// IgnoreFiles and IncludeFiles carry the same policy files the snapshot
	// family accepts, so a diff covers exactly the files that snapshot indexes.
	IgnoreFiles  []string
	IncludeFiles []string
}

type providerFlags struct {
	checkoutFlags
	Workers      int
	Repo         string
	Format       string
	Profile      string
	NoNetwork    bool
	Worktree     bool
	Progress     bool
	IgnoreFiles  []string
	IncludeFiles []string
	// Targeted edge filters (edges mode). When any is set the command emits only
	// the matching relation records (plus header/summary) instead of the whole
	// graph, so "callers of X" is a tiny reply rather than a 50MB dump that the
	// caller then greps client-side. --to/--from match a symbol by full stable ID
	// or by trailing name segment (IDs are `...:kind:name`); --relation is one or
	// more edge types (comma-separated, case-insensitive), e.g. CALLS,REFERENCES.
	To       string
	From     string
	Relation []string
	// MinConfidence keeps relations whose confidence is at least the value,
	// ConfidenceBelow those strictly below it; nil leaves either unbounded.
	// Resolution and Provenance keep relations whose resolution (exact,
	// import_resolved, name_only, ...) or derived provenance (EXTRACTED,
	// INFERRED, AMBIGUOUS; sem.EdgeProvenance) is one of the values given.
	MinConfidence   *float64
	ConfidenceBelow *float64
	Resolution      []string
	Provenance      []string
	// CacheDir/DisableCache control the committed-record cache. Empty CacheDir
	// falls back to ENTIRE_PLUGIN_DATA_DIR; --no-cache disables it entirely.
	CacheDir     string
	DisableCache bool
	// Output sends the record stream to a file instead of stdout. The saved
	// artifact is what `snapshot-query --input` reads, and the only way to
	// produce one used to be a shell redirect -- which in Windows PowerShell
	// 5.1 saves UTF-16LE and makes the file unreadable. Writing it here never
	// meets a shell. Progress, warnings and the SCIP omission note stay on
	// stderr either way.
	Output string
}

// idMatches reports whether a stable symbol ID matches a user-supplied selector:
// either the exact ID, or a trailing name segment (IDs end `...:kind:name`, so
// `getConfPath` or `function:getConfPath` both select it). Streaming-safe — no
// symbol table needed.
func idMatches(id, sel string) bool {
	return id == sel || strings.HasSuffix(id, ":"+sel)
}

// relationMatches applies the relation filters (--to, --from, --relation and the
// confidence, resolution and provenance filters) to one edge.
func relationMatches(r sem.RelationRecord, f providerFlags) bool {
	if f.To != "" && !idMatches(r.ToID, f.To) {
		return false
	}
	if f.From != "" && !idMatches(r.FromID, f.From) {
		return false
	}
	if len(f.Relation) > 0 && !slices.Contains(f.Relation, strings.ToUpper(r.Type)) {
		return false
	}
	if f.MinConfidence != nil && r.Confidence < *f.MinConfidence {
		return false
	}
	if f.ConfidenceBelow != nil && r.Confidence >= *f.ConfidenceBelow {
		return false
	}
	if len(f.Resolution) > 0 && !slices.Contains(f.Resolution, strings.ToLower(r.Resolution)) {
		return false
	}
	if len(f.Provenance) > 0 && !slices.Contains(f.Provenance, sem.EdgeProvenance(r.Type, r.Resolution)) {
		return false
	}
	return true
}

// relationFilterActive reports whether any relation filter is set, which
// limits the edges stream to the matching relations.
func (f providerFlags) relationFilterActive() bool {
	return f.To != "" || f.From != "" || len(f.Relation) > 0 || f.MinConfidence != nil ||
		f.ConfidenceBelow != nil || len(f.Resolution) > 0 || len(f.Provenance) > 0
}

// parseConfidenceFlag reads a confidence bound between 0 and 1.
func parseConfidenceFlag(name, raw string) (*float64, error) {
	value, err := strconv.ParseFloat(strings.TrimSpace(raw), 64)
	if err != nil || math.IsNaN(value) || value < 0 || value > 1 {
		return nil, fmt.Errorf("%s requires a number from 0 to 1, got %q", name, raw)
	}
	return &value, nil
}

// parseProfile validates the --profile value. Empty defaults to full.
func parseProfile(value string) (sem.Profile, error) {
	switch value {
	case "", "full":
		return sem.ProfileFull, nil
	case "fast":
		return sem.ProfileFast, nil
	case "syntax-only":
		return sem.ProfileSyntaxOnly, nil
	default:
		return "", fmt.Errorf("unknown --profile %q (want full, fast, or syntax-only)", value)
	}
}

func workerFlagValue(args []string, index int) (int, int, error) {
	value, next, err := searchFlagValue(args, index)
	if err != nil {
		return 0, index, err
	}
	workers, err := parseWorkers("--workers", value)
	return workers, next, err
}

func parseWorkers(source, value string) (int, error) {
	n, err := strconv.Atoi(value)
	if err != nil || n < 1 {
		return 0, fmt.Errorf("%s requires a positive integer, got %q", source, value)
	}
	return n, nil
}

func (env EntireEnv) resolveWorkers(flag int) (int, error) {
	if flag == 0 && env.Workers != "" {
		return parseWorkers(envWorkers, env.Workers)
	}
	return flag, nil
}

func parseProviderFlags(args []string) (providerFlags, []string, error) {
	flags := providerFlags{Format: "ndjson"}
	var rest []string
	for i := 0; i < len(args); i++ {
		switch args[i] {
		case "--workers":
			var err error
			flags.Workers, i, err = workerFlagValue(args, i)
			if err != nil {
				return flags, nil, err
			}
		case "--repo":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--repo requires a value")
			}
			flags.Repo = args[i]
		case "--output":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--output requires a value")
			}
			flags.Output = args[i]
		case "--format":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--format requires a value")
			}
			flags.Format = args[i]
		case "--profile":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--profile requires a value")
			}
			flags.Profile = args[i]
		case "--no-network":
			flags.NoNetwork = true
		case "--worktree":
			flags.Worktree = true
		case "--progress":
			flags.Progress = true
		case "--ignore-file":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--ignore-file requires a value")
			}
			flags.IgnoreFiles = append(flags.IgnoreFiles, args[i])
		case "--submodules", "--nested-repo":
			next, err := flags.parseCheckout(args, i)
			if err != nil {
				return flags, nil, err
			}
			i = next
		case "--include-file":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--include-file requires a value")
			}
			flags.IncludeFiles = append(flags.IncludeFiles, args[i])
		case "--cache-dir":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--cache-dir requires a value")
			}
			flags.CacheDir = args[i]
		case "--no-cache":
			flags.DisableCache = true
		case "--to":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--to requires a value")
			}
			flags.To = args[i]
		case "--from":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--from requires a value")
			}
			flags.From = args[i]
		case "--relation":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--relation requires a value")
			}
			relations, err := appendRelationFilter(flags.Relation, args[i])
			if err != nil {
				return flags, nil, err
			}
			flags.Relation = relations
		case "--min-confidence", "--confidence-below":
			name := args[i]
			i++
			if i >= len(args) {
				return flags, nil, fmt.Errorf("%s requires a value", name)
			}
			bound, err := parseConfidenceFlag(name, args[i])
			if err != nil {
				return flags, nil, err
			}
			if name == "--min-confidence" {
				flags.MinConfidence = bound
			} else {
				flags.ConfidenceBelow = bound
			}
		case "--resolution", "--provenance":
			name := args[i]
			i++
			if i >= len(args) {
				return flags, nil, fmt.Errorf("%s requires a value", name)
			}
			for _, part := range strings.Split(args[i], ",") {
				part = strings.TrimSpace(part)
				switch {
				case part == "":
				case name == "--resolution":
					flags.Resolution = append(flags.Resolution, strings.ToLower(part))
				default:
					part = strings.ToUpper(part)
					if part != sem.ProvenanceExtracted && part != sem.ProvenanceInferred && part != sem.ProvenanceAmbiguous {
						return flags, nil, fmt.Errorf("--provenance must be EXTRACTED, INFERRED or AMBIGUOUS, got %q", part)
					}
					flags.Provenance = append(flags.Provenance, part)
				}
			}
		default:
			rest = append(rest, args[i])
		}
	}
	return flags, rest, nil
}

func parseCommonFlags(args []string) (commonFlags, []string, error) {
	flags := commonFlags{MaxSeconds: -1}
	var rest []string
	for i := 0; i < len(args); i++ {
		arg := args[i]
		switch arg {
		case "--json":
			flags.JSON = true
		case "--progress":
			flags.Progress = true
		case "--max-seconds":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--max-seconds requires a value")
			}
			seconds, err := strconv.Atoi(args[i])
			if err != nil || seconds < 0 {
				return flags, nil, fmt.Errorf("--max-seconds requires a non-negative integer, got %q", args[i])
			}
			flags.MaxSeconds = seconds
		case "--repo":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--repo requires a value")
			}
			flags.Repo = args[i]
		case "--ignore-file":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--ignore-file requires a value")
			}
			flags.IgnoreFiles = append(flags.IgnoreFiles, args[i])
		case "--include-file":
			i++
			if i >= len(args) {
				return flags, nil, errors.New("--include-file requires a value")
			}
			flags.IncludeFiles = append(flags.IncludeFiles, args[i])
		case "--":
			rest = append(rest, args[i+1:]...)
			return flags, rest, nil
		default:
			rest = append(rest, arg)
		}
	}
	return flags, rest, nil
}

func runCommit(ctx context.Context, opts Options, args []string) error {
	flags, rest, err := parseCommonFlags(args)
	if err != nil {
		return err
	}
	rev := "HEAD"
	if len(rest) > 0 {
		rev = rest[0]
	}
	if len(rest) > 1 {
		return errors.New("commit accepts at most one revision")
	}
	if err := validateRevision("commit", rev); err != nil {
		return err
	}
	repo, err := resolveRepo(ctx, opts.Env, flags.Repo)
	if err != nil {
		return err
	}
	if err := requireRangeRepoRoot(ctx, repo, "commit"); err != nil {
		return err
	}
	base, err := gitutil.FirstParent(ctx, repo, rev)
	if err != nil {
		return explainMissingHead(ctx, repo, err)
	}
	return analyzeAndPrint(ctx, opts, repo, comparison{base: base, head: rev}, nil, flags)
}

func runCheckpoint(ctx context.Context, opts Options, args []string) error {
	flags, rest, err := parseCommonFlags(args)
	if err != nil {
		return err
	}
	if flags.Progress {
		return errors.New("checkpoint does not support --progress")
	}
	if flags.MaxSeconds >= 0 {
		return errors.New("checkpoint does not support --max-seconds")
	}
	if len(rest) != 1 {
		return errors.New("checkpoint requires exactly one checkpoint ID")
	}
	repo, err := resolveRepo(ctx, opts.Env, flags.Repo)
	if err != nil {
		return err
	}
	if err := requireRangeRepoRoot(ctx, repo, "checkpoint"); err != nil {
		return err
	}
	result, err := sem.AnalyzeCheckpointWithOptions(ctx, repo, rest[0], sem.AnalyzeOptions{
		IgnoreFiles:  flags.IgnoreFiles,
		IncludeFiles: flags.IncludeFiles,
	})
	if err != nil {
		return err
	}
	return printResult(ctx, opts.Stdout, result, flags.JSON, opts.Version)
}

func runAnalyze(ctx context.Context, opts Options, args []string) error {
	return runDiff(ctx, opts, args)
}

// validateRevision rejects a revision value that Git would read as an option instead.
//
// Every revision this package accepts is eventually spliced into a git argv — `git diff -z
// --raw --find-renames <base> <head> --` in gitutil.ChangedFiles, `git rev-parse
// <rev>^` in gitutil.FirstParent, `git show <rev>^{tree}:<path>` in gitutil.ShowFile. Git
// parses options anywhere ahead of `--`, so a value beginning with '-' stops being a revision
// and becomes a flag of the command it lands in: `diff --base '--output=FILE'` exited 0 having
// truncated FILE and replaced it with git's own name-status output (CWE-88), and `commit
// '--output=FILE'` reached the same argv because `git rev-parse '--output=FILE^'` does not
// fail first.
//
// Refusing at the boundary costs nothing legitimate. Values beginning with "--" are always
// Git options; bare "-" is ambiguous with git's path/option syntax. Single-hyphen refs such as
// "-foo" are valid and must not be rejected here — gitutil uses "--end-of-options" elsewhere
// when splicing user paths into git argv.
func validateRevision(name, rev string) error {
	if rev == "" {
		return fmt.Errorf("%s requires a revision", name)
	}
	if strings.HasPrefix(rev, "--") {
		return fmt.Errorf("%s %q is not a revision: a revision cannot begin with %q, which Git would read as an option", name, rev, "--")
	}
	if rev == "-" {
		return fmt.Errorf("%s %q is not a revision: bare %q is ambiguous with git's path/option syntax", name, rev, "-")
	}
	if strings.ContainsRune(rev, '\x00') {
		return fmt.Errorf("%s %q is not a revision: a revision cannot contain a NUL byte", name, rev)
	}
	return nil
}

// diffFlags is the parsed argument set for `diff` and its `analyze` alias.
type diffFlags struct {
	common commonFlags
	base   string
	head   string
	paths  []string
	// positional is the subset of paths given before the `--` separator. resolveDiffPositionals
	// checks those against the repository; paths after `--` are taken as written.
	positional []string
	// revisionFlags records whether --base or --head was given, which rules out reading two
	// positional arguments as the revisions.
	revisionFlags bool
	// mergeBase compares head with the merge base of base and head instead of with base's tip:
	// set by --merge-base or by an A...B range.
	mergeBase bool
	// compared is the merge-base comparison when resolveDiffPositionals already selected it to
	// check path arguments against the range that will be compared.
	compared *comparison
}

// parseDiffFlags parses `diff`/`analyze` arguments, returning any flag-shaped argument it does
// not recognize separately from the path filters, so the caller can reject it the way every
// other verb does.
//
// Separating the two is the point. The parsing used to live inline in runDiff, whose default
// branch filed EVERY unrecognized token under paths — so `diff --jsonn` exited 0 having filtered
// the diff to a path that does not exist, and printed "No semantic entity changes detected". A
// mistyped flag was answered with a confident empty result, which for a verb whose whole job is
// telling you what changed is the worst possible way to be wrong.
//
// Paths that genuinely look like flags still work: that is what the documented `-- path...`
// separator is for.
// diffValueFlags are the `diff`/`analyze` flags whose value is the NEXT argument: the two
// parseCommonFlags consumes and the two the loop below does. It exists only for the separator scan
// above, which runs before either parser and so cannot ask them.
var diffValueFlags = map[string]bool{
	"--repo":         true,
	"--max-seconds":  true,
	"--ignore-file":  true,
	"--include-file": true,
	"--base":         true,
	"--head":         true,
}

func parseDiffFlags(args []string) (diffFlags, []string, error) {
	parsed := diffFlags{base: "HEAD~1", head: "HEAD"}

	// Split on `--` here rather than letting parseCommonFlags consume it: that function flattens
	// everything after the separator into rest, which would leave a literal path named `--base`
	// indistinguishable from the real flag.
	//
	// Skipping each value-taking flag's value is what keeps `--` a separator rather than a pattern:
	// `diff --repo --` addresses a repository directory literally named `--`, and a raw scan cut the
	// arguments off in front of it and failed with "--repo requires a value" — with no `--repo=--`
	// spelling to fall back on, because these parsers accept no `=` form.
	flagArgs, literalPaths := args, []string(nil)
	for i := 0; i < len(args); i++ {
		if diffValueFlags[args[i]] {
			i++
			continue
		}
		if args[i] == "--" {
			flagArgs, literalPaths = args[:i], args[i+1:]
			break
		}
	}

	common, rest, err := parseCommonFlags(flagArgs)
	if err != nil {
		return diffFlags{}, nil, err
	}
	parsed.common = common

	var unknown []string
	for i := 0; i < len(rest); i++ {
		switch rest[i] {
		case "--base":
			i++
			if i >= len(rest) {
				return diffFlags{}, nil, errors.New("--base requires a value")
			}
			if err := validateRevision("--base", rest[i]); err != nil {
				return diffFlags{}, nil, err
			}
			parsed.base, parsed.revisionFlags = rest[i], true
		case "--head":
			i++
			if i >= len(rest) {
				return diffFlags{}, nil, errors.New("--head requires a value")
			}
			if err := validateRevision("--head", rest[i]); err != nil {
				return diffFlags{}, nil, err
			}
			parsed.head, parsed.revisionFlags = rest[i], true
		case "--merge-base":
			parsed.mergeBase = true
		default:
			if strings.HasPrefix(rest[i], "-") && rest[i] != "-" {
				unknown = append(unknown, rest[i])
				continue
			}
			parsed.paths = append(parsed.paths, rest[i])
		}
	}
	parsed.positional = parsed.paths
	parsed.paths = append(append([]string(nil), parsed.paths...), literalPaths...)
	return parsed, unknown, nil
}

func runDiff(ctx context.Context, opts Options, args []string) error {
	parsed, unknown, err := parseDiffFlags(args)
	if err != nil {
		return err
	}
	if len(unknown) != 0 {
		return unexpectedArgumentsError("diff", opts.Version, unknown)
	}

	repo, err := resolveRepo(ctx, opts.Env, parsed.common.Repo)
	if err != nil {
		return err
	}
	if err := requireRangeRepoRoot(ctx, repo, "diff"); err != nil {
		return err
	}
	if err := resolveDiffPositionals(ctx, repo, &parsed); err != nil {
		return err
	}
	// A revision that does not resolve in a repository with no commits at all is that, not a
	// typo in the revision. explainMissingHead leaves every error alone while HEAD resolves.
	compared := parsed.compared
	if compared == nil {
		resolved, err := resolveComparison(ctx, repo, parsed.base, parsed.head, parsed.mergeBase)
		if err != nil {
			return explainMissingHead(ctx, repo, err)
		}
		compared = &resolved
	}
	return explainMissingHead(ctx, repo, analyzeAndPrint(ctx, opts, repo, *compared, parsed.paths, parsed.common))
}

// resolveDiffPositionals decides what the arguments before `--` mean.
//
// Exactly two positional arguments without --base/--head are the base and head when both resolve
// to a tree and neither names a path; paths after `--` still filter, as in `git diff A B -- path`. Otherwise every positional
// argument must name a path, the way `git diff` requires before its own `--`: a path in the
// working tree, the index, base or head, or one changed in the range. Anything else is an error
// that points at --base/--head. Arguments after `--` skip this check; a filter there that matches
// nothing is reported by the analysis as W_PATH_FILTER_NO_MATCH.
func resolveDiffPositionals(ctx context.Context, repo string, parsed *diffFlags) error {
	if len(parsed.positional) == 0 {
		return nil
	}
	isRevision := func(arg string) bool {
		_, err := gitutil.RevParse(ctx, repo, arg+"^{tree}")
		return err == nil
	}
	if len(parsed.positional) == 1 && !parsed.revisionFlags {
		if base, head, mergeBase, ok := splitRevisionRange(parsed.positional[0]); ok {
			// A path that happens to contain ".." keeps its meaning as a path filter.
			named, err := diffArgumentNamesPath(ctx, repo, parsed.positional[0], parsed.base, parsed.head)
			if err != nil {
				return err
			}
			if !named {
				if err := validateRevision("range base", base); err != nil {
					return err
				}
				if err := validateRevision("range head", head); err != nil {
					return err
				}
				if !isRevision(base) || !isRevision(head) {
					return fmt.Errorf("diff: range %q does not name two revisions", parsed.positional[0])
				}
				parsed.base, parsed.head = base, head
				parsed.mergeBase = parsed.mergeBase || mergeBase
				parsed.paths = parsed.paths[1:]
				parsed.positional = nil
				return nil
			}
		}
	}
	if len(parsed.positional) == 2 && !parsed.revisionFlags &&
		isRevision(parsed.positional[0]) && isRevision(parsed.positional[1]) {
		// Read as paths, the two arguments would filter the default range, so a name that is a
		// path anywhere in that range (including one deleted by it) is ambiguous. A path deleted
		// before the default base cannot match that range under either reading.
		for _, arg := range parsed.positional {
			named, err := diffArgumentNamesPath(ctx, repo, arg, parsed.base, parsed.head)
			if err != nil {
				return err
			}
			if named {
				return fmt.Errorf("diff: %q is both a revision and a path; use --base <rev> --head <rev> for revisions, or put paths after \"--\"", arg)
			}
		}
		parsed.base, parsed.head = parsed.positional[0], parsed.positional[1]
		parsed.paths = parsed.paths[len(parsed.positional):]
		parsed.positional = nil
		return nil
	}
	if !isRevision(parsed.base) || !isRevision(parsed.head) {
		// The analysis reports an unresolvable --base or --head with its own error.
		return nil
	}
	// A path filter must match the range that will be compared. With --merge-base that range
	// starts at the merge base, where a path both tips have since deleted still exists.
	rangeBase, rangeHead := parsed.base, parsed.head
	namingRevisions := []string{parsed.base, parsed.head}
	if parsed.mergeBase {
		compared, err := resolveComparison(ctx, repo, parsed.base, parsed.head, true)
		if err != nil {
			return err
		}
		parsed.compared = &compared
		rangeBase, rangeHead = compared.base, compared.head
		namingRevisions = append(namingRevisions, compared.base)
	}
	for _, arg := range parsed.positional {
		named, err := diffArgumentNamesPath(ctx, repo, arg, namingRevisions...)
		if err != nil {
			return err
		}
		if named {
			continue
		}
		changed, err := gitutil.ChangedFiles(ctx, repo, rangeBase, rangeHead, []string{arg})
		if err != nil {
			return err
		}
		if len(changed) != 0 {
			continue
		}
		if isRevision(arg) {
			return fmt.Errorf("diff: %q is a revision, not a path; diff takes revisions as --base <rev> --head <rev>, or as exactly two arguments: diff <base> <head>", arg)
		}
		return fmt.Errorf("diff: %q is neither a path in the repository nor a revision; to compare revisions use --base <rev> --head <rev>, and to filter by a path that may match nothing put it after \"--\"", arg)
	}
	return nil
}

// diffArgumentNamesPath reports whether arg names a path in the working tree, matches a file in
// the index, or names a path in one of the given revisions. The working-tree check stays on the
// repository's volume, so an ancestor link to a network share is not followed.
func diffArgumentNamesPath(ctx context.Context, repo, arg string, revisions ...string) (bool, error) {
	if sem.WorktreePathExists(repo, arg) {
		return true, nil
	}
	for _, rev := range revisions {
		if _, err := gitutil.RevParse(ctx, repo, rev+":"+arg); err == nil {
			return true, nil
		}
	}
	return gitutil.IndexMatchesPathspec(ctx, repo, arg)
}

func requireRangeRepoRoot(ctx context.Context, repo, command string) error {
	if err := sem.EnsureGitMetadataSafeForSubprocess(repo); err != nil {
		return err
	}
	prefix, err := gitutil.RepoPrefix(ctx, repo)
	if err != nil {
		return explainNotARepository(repo, err)
	}
	if prefix != "" {
		return fmt.Errorf("%s requires --repo to name the checkout root; subdirectories are not supported", command)
	}
	return nil
}

func resolveRepo(ctx context.Context, env EntireEnv, explicit string) (string, error) {
	if chosen := chosenRepo(env, explicit); chosen != "" {
		if err := checkChosenRepo(chosen, sem.RepoRootRedirectsOffVolume); err != nil {
			return "", err
		}
		return chosen, nil
	}
	if os.Getenv("GIT_CEILING_DIRECTORIES") != "" {
		// Git canonicalizes ceiling entries before discovery. A caller-controlled
		// Windows UNC entry can therefore perform network I/O before Git looks for
		// repository metadata. Apply the boundary in-process with the provider's
		// same-volume resolver and never pass its raw path list to a subprocess.
		if root, ok := discoverImplicitCheckoutRoot("."); ok {
			return root, nil
		}
		return "", errors.New("no Git repository found below GIT_CEILING_DIRECTORIES; " + repoHint)
	}
	if err := sem.EnsureGitMetadataSafeForSubprocess("."); err != nil {
		// Preserve the provider's warned filesystem-only fallback without asking
		// Git to discover the checkout. Analyze entry points apply their own strict
		// guard before resolving revisions.
		if root, ok := discoverImplicitCheckoutRoot("."); ok {
			return root, nil
		}
		return ".", nil
	}
	root, err := gitutil.RepoRoot(ctx, ".")
	if err != nil {
		return "", explainNotARepository("", err)
	}
	return root, nil
}

// chosenRepo is the repository path the caller chose, --repo before
// ENTIRE_REPO_ROOT, or "" when the command is left to discover one.
func chosenRepo(env EntireEnv, explicit string) string {
	return cmp.Or(explicit, env.RepoRoot)
}

// checkChosenRepo applies the one rule for a chosen repository path: it must
// be confirmed to be a directory. The metadata guard's same-volume resolver
// asks first, so a path it refuses as an off-volume redirect keeps the guard's
// refusal and is never stat'ed, which would follow the redirect.
func checkChosenRepo(chosen string, redirectsOffVolume func(string) bool) error {
	if redirectsOffVolume(chosen) {
		if err := sem.EnsureGitMetadataSafeForSubprocess(chosen); err != nil {
			return err
		}
	}
	return agentsetup.RequireDirectory(chosen)
}

// discoverImplicitCheckoutRoot applies an inherited ceiling without a Git
// subprocess.
//
// It is not the only answer to GIT_CEILING_DIRECTORIES in this binary, and the
// other one is deliberately weaker. internal/agentsetup applies the same rule
// lexically, never touching the filesystem, and leaves its walk unfenced when
// an entry does not match. That is right there: its answer only decides where
// a guide is written, while the path THIS function returns is one Git is then
// run in, so an entry that cannot be resolved safely has to fail closed here.
//
// Consolidating the two is not available. internal/cli imports
// internal/agentsetup, so the dependency cannot run the other way; the guarded
// resolver below lives on internal/sem; and entire-brain keeps its own copy of
// internal/agentsetup, byte-identical file by file, with no sem package at all
// -- a dependency there would fork the two copies for good. With no usable ceiling it keeps the established two-spelling
// filesystem fallback. Git canonicalizes entries before the first empty list
// element, while an empty element promises that subsequent entries contain no
// symlinks and can stay lexical. Canonicalization uses the provider's guarded
// same-volume walk, which refuses off-volume and UNC redirects before probing
// them. Unresolvable entries are discarded just as Git discards them.
func discoverImplicitCheckoutRoot(dir string) (string, bool) {
	abs, err := filepath.Abs(dir)
	if err != nil {
		return "", false
	}
	abs = filepath.Clean(abs)

	type ceilingEntry struct {
		path         string
		canonicalize bool
	}
	var entries []ceilingEntry
	canonicalize := true
	for _, entry := range strings.Split(os.Getenv("GIT_CEILING_DIRECTORIES"), string(os.PathListSeparator)) {
		// Git documents ceiling entries as absolute paths. The first empty
		// entry disables canonicalization for every subsequent entry.
		if entry == "" {
			canonicalize = false
			continue
		}
		absoluteEntry, absolute := sem.GitAbsolutePath(abs, entry)
		if !absolute {
			if sem.GitAbsolutePathNeedsFailClosed(entry) {
				return "", false
			}
			continue
		}
		entries = append(entries, ceilingEntry{path: filepath.Clean(absoluteEntry), canonicalize: canonicalize})
	}
	if len(entries) == 0 {
		return discoverCheckoutRoot(dir)
	}

	resolver, resolution := sem.NewGitCeilingPathResolver(abs)
	if resolution != sem.GitCeilingPathResolved {
		if resolution != sem.GitCeilingPathUnsupported {
			return "", false
		}
		// Platforms without a safe mount inventory retain the prior lexical
		// behavior only when the caller put every usable entry after the
		// empty marker and therefore promised that none needs resolution.
		var ceilings []string
		for _, entry := range entries {
			if entry.canonicalize {
				return "", false
			}
			ceilings = append(ceilings, entry.path)
		}
		return discoverImplicitCheckoutRootBelowCeilings(abs, abs, ceilings, nil)
	}
	defer resolver.Close()

	physicalAbs, resolution := resolver.Canonicalize(abs)
	if resolution != sem.GitCeilingPathResolved {
		return "", false
	}
	ceilings := make([]string, 0, len(entries))
	for _, entry := range entries {
		ceiling := entry.path
		if entry.canonicalize {
			resolved, resolution := resolver.Canonicalize(ceiling)
			switch resolution {
			case sem.GitCeilingPathResolved:
				ceiling = resolved
			case sem.GitCeilingPathUnresolvable:
				continue
			default:
				// Exact Git parity would require following the unsafe path to
				// learn whether it aliases an ancestor. Refuse implicit
				// discovery rather than risk either network I/O or walking
				// through a boundary whose canonical spelling is unknown.
				return "", false
			}
		}
		ceilings = append(ceilings, ceiling)
	}
	return discoverImplicitCheckoutRootBelowCeilings(abs, physicalAbs, ceilings, resolver)
}

func discoverImplicitCheckoutRootBelowCeilings(namedStart, physicalStart string, ceilings []string, resolver *sem.GitCeilingPathResolver) (string, bool) {
	applicable := ceilings[:0]
	for _, ceiling := range ceilings {
		rel, err := filepath.Rel(ceiling, physicalStart)
		if err == nil && rel != "." && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) && !filepath.IsAbs(rel) {
			applicable = append(applicable, ceiling)
		}
	}
	abs := physicalStart
	for {
		for _, ceiling := range applicable {
			equal := abs == ceiling
			if runtime.GOOS == "windows" {
				equal = strings.EqualFold(abs, ceiling)
			}
			if equal {
				return "", false
			}
		}
		if resolver == nil {
			if _, err := os.Lstat(filepath.Join(abs, ".git")); err == nil {
				return abs, true
			}
		} else {
			exists, resolution := resolver.HasGitEntry(abs)
			if resolution != sem.GitCeilingPathResolved {
				return "", false
			}
			if exists {
				return preferredCheckoutRootSpelling(resolver, namedStart, abs)
			}
		}
		parent := filepath.Dir(abs)
		if parent == abs {
			return "", false
		}
		abs = parent
	}
}

// preferredCheckoutRootSpelling preserves the caller-visible spelling used by
// the filesystem fallback when it names the physical checkout Git discovery
// found. This matters on systems such as macOS where /var is an alias for
// /private/var: ceilings must be compared physically, but an unrelated ceiling
// must not silently change the checkout path returned to existing callers.
func preferredCheckoutRootSpelling(resolver *sem.GitCeilingPathResolver, namedStart, physicalRoot string) (string, bool) {
	for candidate := namedStart; ; candidate = filepath.Dir(candidate) {
		resolved, resolution := resolver.Canonicalize(candidate)
		if resolution == sem.GitCeilingPathUnsafe {
			return "", false
		}
		equal := resolved == physicalRoot
		if runtime.GOOS == "windows" {
			equal = strings.EqualFold(resolved, physicalRoot)
		}
		if resolution == sem.GitCeilingPathResolved && equal {
			return candidate, true
		}
		parent := filepath.Dir(candidate)
		if parent == candidate {
			return physicalRoot, true
		}
	}
}

// analyzeAndPrint analyzes the compared range and prints the result. The comparison's notes
// describe how the two revisions were chosen and lead the result's warnings.
func analyzeAndPrint(ctx context.Context, opts Options, repo string, compared comparison, paths []string, flags commonFlags) error {
	maxSeconds := flags.MaxSeconds
	if maxSeconds < 0 {
		maxSeconds = defaultMaxSeconds
	}
	analyzeOptions := sem.AnalyzeOptions{
		MaxDuration:  time.Duration(maxSeconds) * time.Second,
		IgnoreFiles:  flags.IgnoreFiles,
		IncludeFiles: flags.IncludeFiles,
	}
	if flags.Progress {
		analyzeOptions.Progress = func(event sem.AnalyzeProgressEvent) {
			fmt.Fprintln(opts.Stderr, diffProgressLine(event))
		}
	}
	result, err := sem.AnalyzeGitRangeWithOptions(ctx, repo, compared.base, compared.head, paths, analyzeOptions)
	if err != nil {
		return err
	}
	result.Head = compared.displayHead()
	if len(compared.notes) > 0 {
		result.Warnings = append(append([]sem.ProviderWarning(nil), compared.notes...), result.Warnings...)
	}
	return printResult(ctx, opts.Stdout, result, flags.JSON, opts.Version)
}

// diffProgressLine renders one --progress event for stderr.
//
// It is a named function rather than an inline closure because of the escaping:
// event.Path is a raw Git pathname carried through from `git diff -z`, which may
// hold any byte but NUL and '/', and this is the one sink that has to escape by
// value instead of by wrapping its writer — stderr also carries the progress
// bar's own cursor control (see progressbar.go), which a wrap could not tell
// apart from an injected sequence.
func diffProgressLine(event sem.AnalyzeProgressEvent) string {
	line := fmt.Sprintf("graph diff progress phase=%s files=%d/%d elapsed=%s",
		event.Phase,
		event.FilesDone,
		event.FilesTotal,
		event.Elapsed.Round(time.Millisecond),
	)
	if event.Path != "" {
		line += " file=" + termsafe.Line(event.Path)
	}
	return line
}

func printResult(ctx context.Context, out io.Writer, result sem.Result, asJSON bool, producerVersion string) error {
	// ProducerVersion is set here, the one place a Result is rendered, rather
	// than at each of the two callers — it needs the CLI's build-time version
	// (Options.Version), which the sem package that builds the rest of the
	// Result has no access to.
	result.ProducerVersion = producerVersion
	// The context wrapper can stop mid-stream, and sem.WriteText has no error
	// return at all, so both render paths need somewhere for a write failure to
	// land. Without it a canceled or broken stdout produced truncated output and
	// a nil error, which the process then reports as exit status 0 -- a partial
	// answer indistinguishable from a complete one.
	sink := &errCapturingWriter{w: contextChunkWriterFor(ctx, out)}
	if asJSON {
		encoded, err := json.MarshalIndent(result, "", "  ")
		if err != nil {
			return err
		}
		fmt.Fprintln(termsafe.NewJSONWriter(sink), string(encoded))
		return sink.err
	}
	sem.WriteText(sink, result)
	return sink.err
}

// errCapturingWriter keeps the first write error for a sink whose caller
// discards it (fmt.Fprintln) or has no way to report it (sem.WriteText).
// Subsequent writes are dropped rather than re-attempted, so one failure does
// not turn into a burst of them against an already-broken stdout.
type errCapturingWriter struct {
	w   io.Writer
	err error
}

func (ew *errCapturingWriter) Write(b []byte) (int, error) {
	if ew.err != nil {
		return 0, ew.err
	}
	n, err := ew.w.Write(b)
	if err != nil {
		ew.err = err
	}
	return n, err
}

// withPortableRepoRootFeature announces, in an output header's sorted
// schema_features, that its repo_root is sem.PortableRepoRoot rather than the
// checkout path, so a consumer can tell it from a header written before.
func withPortableRepoRootFeature(features []string) []string {
	if slices.Contains(features, sem.PortableRepoRootFeature) {
		return features
	}
	out := append(slices.Clone(features), sem.PortableRepoRootFeature)
	slices.Sort(out)
	return out
}
