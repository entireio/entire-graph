package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/entireio/entire-graph/internal/agentsetup"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// doctorChecks collects doctor's checks into the report and, for text output, prints each as it
// is settled. A problem makes doctor exit non-zero once everything has been reported; a warning
// does not.
type doctorChecks struct {
	report   map[string]any
	text     bool
	out      io.Writer
	problems []string
	warnings []string
}

func (c *doctorChecks) line(format string, args ...any) {
	if c.text {
		fmt.Fprintln(c.out, termsafe.Line(fmt.Sprintf(format, args...)))
	}
}

func (c *doctorChecks) problem(message string) {
	c.problems = append(c.problems, message)
	c.line("problem: %s", message)
}

func (c *doctorChecks) warning(message string) {
	c.warnings = append(c.warnings, message)
	c.line("warning: %s", message)
}

// finish writes the JSON report and turns the problems into doctor's error.
func (c *doctorChecks) finish() error {
	c.report["problems"] = append([]string{}, c.problems...)
	c.report["warnings"] = append([]string{}, c.warnings...)
	if !c.text {
		if err := json.NewEncoder(termsafe.NewJSONWriter(c.out)).Encode(c.report); err != nil {
			return err
		}
	}
	switch len(c.problems) {
	case 0:
		return nil
	case 1:
		return fmt.Errorf("doctor: %s", c.problems[0])
	default:
		return fmt.Errorf("doctor: %d problems, the first: %s", len(c.problems), c.problems[0])
	}
}

// engine checks the Rust companion every graph command starts: present, executable, starting,
// and completing a provider exchange of the version this wrapper speaks (sem.ProbeRustEngine).
func (c *doctorChecks) engine(ctx context.Context) {
	status, err := sem.ProbeRustEngine(ctx)
	c.report["engine"] = status
	if err != nil {
		c.problem(err.Error() + "; every graph command needs it (set ENTIRE_GRAPH_RUST_BINARY to a working standalone-graph, or reinstall the plugin)")
		return
	}
	switch status.Engine {
	case "go":
		c.line("engine=go (the frozen rollback engine; no companion needed)")
	default:
		bundled := ""
		if status.Bundled != "" {
			bundled = " bundled=" + status.Bundled
		}
		c.line("engine=%s path=%s protocol=%d%s", status.Engine, status.Path, status.Protocol, bundled)
	}
}

// entireOnPath reports every distinct `entire` executable on PATH, in PATH order. Only the first
// runs, for a shell and for the Claude Code hook alike, so a second one means an update may have
// landed where nothing runs it.
func (c *doctorChecks) entireOnPath(pathList string) {
	found := entireBinariesOnPath(pathList, runtime.GOOS, os.Getenv("PATHEXT"))
	c.report["entire_on_path"] = append([]string{}, found...)
	if len(found) == 0 {
		c.line("entire_on_path=%s", valueOrUnset(""))
		return
	}
	c.line("entire_on_path=%s", strings.Join(found, string(os.PathListSeparator)))
	if len(found) > 1 {
		c.warning(fmt.Sprintf("%d entire binaries on PATH; only the first, %s, runs (for shells and the Claude Code hook alike), so %s never does: remove the one you do not update",
			len(found), found[0], strings.Join(found[1:], ", ")))
	}
}

// entireBinariesOnPath lists the distinct `entire` executables in pathList, in order. Two entries
// naming the same file (a symlink, or one directory listed twice) count once. Relative entries
// are skipped, as exec.LookPath refuses what they find.
func entireBinariesOnPath(pathList, goos, pathExt string) []string {
	names := []string{"entire"}
	if goos == "windows" {
		names = nil
		if pathExt == "" {
			pathExt = ".COM;.EXE;.BAT;.CMD"
		}
		for _, ext := range strings.Split(pathExt, ";") {
			if ext != "" {
				names = append(names, "entire"+strings.ToLower(ext))
			}
		}
	}
	var found []string
	var seen []os.FileInfo
	for _, dir := range filepath.SplitList(pathList) {
		if dir == "" || !filepath.IsAbs(dir) {
			continue
		}
	names:
		for _, name := range names {
			path := filepath.Join(dir, name)
			info, err := os.Stat(path)
			if err != nil || !info.Mode().IsRegular() || (goos != "windows" && info.Mode().Perm()&0o111 == 0) {
				continue
			}
			for _, other := range seen {
				if os.SameFile(info, other) {
					continue names
				}
			}
			seen = append(seen, info)
			found = append(found, path)
		}
	}
	return found
}

// installation is doctor --repo: the guide and the Claude hook are installed, current and
// resolvable for root, a linked worktree included.
//
// "Current" is setup's own answer: setup --dry-run's plan (agentsetup.PlanInstall,
// PlanClaudeSubagentHook) lists nothing, so the check cannot disagree with what setup would do.
// The hook is looked for where Claude Code reads it, which for a linked worktree is the main
// checkout (agentsetup.ClaudeLocalSettingsRoot), and is run the way Claude Code runs it, through
// PATH, from root (probeClaudeHookOnPath).
func (c *doctorChecks) installation(ctx context.Context, opts Options, root string) {
	render := func() (string, error) { return agentsetup.Preview(root, "graph", agentsetup.Options{}) }
	setupHint := "run `entire graph setup --repo " + shellQuotedRepoDir(root) + "`"
	var guide agentsetup.Plan
	switch err := agentsetup.PlanInstall(root, render, &guide); {
	case err != nil:
		c.report["agent_instructions"] = "unresolvable"
		c.problem("agent instructions: " + err.Error())
	case len(guide.Writes()) > 0:
		state, changes := "stale", plannedChanges(guide.Writes())
		for _, write := range guide.Writes() {
			if write.Path == agentsetup.Path && write.Create {
				state = "missing"
			}
		}
		c.report["agent_instructions"] = state
		c.problem(fmt.Sprintf("agent instructions are %s in %s: setup would %s; %s", state, root, changes, setupHint))
	default:
		c.report["agent_instructions"] = "current"
		c.line("agent_instructions=current")
	}

	settingsRoot := agentsetup.ClaudeLocalSettingsRoot(root)
	settings := filepath.Join(settingsRoot, filepath.FromSlash(agentsetup.ClaudeLocalSettings))
	c.report["claude_settings"] = settings
	where := settings
	if settingsRoot != root {
		where += " (the main checkout's file, which Claude Code reads in this linked worktree)"
	}
	var hook agentsetup.Plan
	switch err := agentsetup.PlanClaudeSubagentHook(settingsRoot, &hook); {
	case err != nil:
		c.report["claude_hook"] = "unresolvable"
		c.problem("Claude hook: " + err.Error())
		return
	case len(hook.Writes()) > 0:
		c.report["claude_hook"] = "missing"
		c.problem("Claude hook: " + where + " has no `" + agentsetup.SubagentHookCommand + "` SubagentStart hook, so Explore and Plan subagents never hear of the graph; " + setupHint)
		return
	}
	// Only setup's own command is run: `entire`, resolved through PATH, as Claude Code resolves
	// it. The settings file can come from the repository, so a program spelled there is never run;
	// a missing one is a problem, and anything else is reported as unverified.
	commands, err := agentsetup.RegisteredSubagentHookCommands(settingsRoot)
	if err != nil || len(commands) == 0 {
		c.report["claude_hook"] = "unresolvable"
		c.problem(fmt.Sprintf("Claude hook: could not read the registered command from %s (%v)", where, err))
		return
	}
	program, known := agentsetup.SubagentHookProgram(commands[0])
	switch {
	case !known:
		c.report["claude_hook"] = "unverified"
		c.warning("Claude hook: cannot tell which program `" + commands[0] + "` in " + where + " runs, so it was not checked; check it by hand")
		return
	case program != "entire":
		if _, err := exec.LookPath(program); err != nil {
			c.report["claude_hook"] = "unresolvable"
			c.problem("Claude hook: `" + commands[0] + "` in " + where + " runs " + program + ", which is missing or not executable (" + err.Error() + "); the hook discards errors, so subagents get nothing")
			return
		}
		c.report["claude_hook"] = "unverified"
		c.warning("Claude hook: `" + commands[0] + "` in " + where + " runs " + program + ", which doctor does not run (a path in that file may come from the repository); check its answer by hand")
		return
	}
	probe := opts.claudeHookProbe
	if probe == nil {
		probe = func(ctx context.Context, root string) string { return probeClaudeHookOnPath(ctx, root, exec.LookPath) }
	}
	if problem := probe(ctx, root); problem != "" {
		c.report["claude_hook"] = "unresolvable"
		c.problem("Claude hook: " + problem)
		return
	}
	c.report["claude_hook"] = "current"
	c.line("claude_hook=current %s", where)
}

// plannedChanges words a plan for a problem line: "create A, update B".
func plannedChanges(writes []agentsetup.PlannedWrite) string {
	parts := make([]string, 0, len(writes))
	for _, write := range writes {
		verb := "update "
		if write.Create {
			verb = "create "
		}
		parts = append(parts, verb+write.Path)
	}
	return strings.Join(parts, ", ")
}
