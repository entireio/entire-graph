package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/agentsetup"
	"github.com/entireio/entire-graph/internal/commandlimit"
	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/sem"
)

// ignoreClaudeLocalSettings adds .claude/settings.local.json to the repository's info/exclude when
// the file exists and no ignore rule matches it. The help and docs call it per-user and untracked,
// and setup is what creates it, so leaving it to show up in `git status` (and in the next
// `git add -A`) would contradict both. info/exclude is local to the clone and never committed.
// settingsRoot is ClaudeLocalSettingsRoot's answer. It returns the exclude file and whether it was
// written; a directory that is not a checkout returns "", false, nil.
func ignoreClaudeLocalSettings(ctx context.Context, settingsRoot string) (string, bool, error) {
	return ignoreClaudeLocalSettingsPlanned(ctx, settingsRoot, nil, false)
}

// ignoreClaudeLocalSettingsPlanned is ignoreClaudeLocalSettings; with a plan (setup --dry-run) it
// records the exclude file, and any directory the append would create, instead of writing.
// settingsPlanned says the plan already creates settings.local.json, which the real run would have
// written by the time it gets here.
func ignoreClaudeLocalSettingsPlanned(ctx context.Context, settingsRoot string, plan *setupPlan, settingsPlanned bool) (string, bool, error) {
	if _, err := os.Lstat(filepath.Join(settingsRoot, filepath.FromSlash(agentsetup.ClaudeLocalSettings))); err != nil && !settingsPlanned {
		return "", false, nil
	}
	if _, inCheckout := checkoutTopLevel(settingsRoot); !inCheckout {
		return "", false, nil
	}
	if err := sem.EnsureGitMetadataSafeForSubprocess(settingsRoot); err != nil {
		return "", false, err
	}
	ignored, err := gitutil.PathIgnored(ctx, settingsRoot, agentsetup.ClaudeLocalSettings)
	if err != nil || ignored {
		return "", false, err
	}
	prefix, err := gitutil.RepoPrefix(ctx, settingsRoot)
	if err != nil {
		return "", false, err
	}
	rel := prefix + agentsetup.ClaudeLocalSettings
	if strings.ContainsAny(rel, "\n\r") {
		return "", false, errors.New("the repository path holds a line break, which an exclude pattern cannot")
	}
	comment, pattern := "# Claude Code per-user settings (entire graph setup)", "/"+escapeExcludePattern(rel)
	if plan != nil {
		exclude, entry, err := infoExcludeEntry(ctx, settingsRoot, comment, pattern)
		if err != nil || entry == nil {
			return exclude, false, err
		}
		plan.addMkdirAll(filepath.Dir(exclude))
		plan.addFile(exclude)
		return exclude, true, nil
	}
	exclude, added, err := appendInfoExclude(ctx, settingsRoot, comment, pattern)
	if err != nil {
		return exclude, added, err
	}
	// info/exclude has the lowest precedence of the repository's rules, so a .gitignore that
	// re-includes the file (`!/.claude/settings.local.json`) still wins. Ask again rather than
	// report an exclusion that did not take.
	if ignored, err := gitutil.PathIgnored(ctx, settingsRoot, agentsetup.ClaudeLocalSettings); err != nil {
		return exclude, added, err
	} else if !ignored {
		return exclude, added, errors.New("a repository rule re-includes it, so the " + exclude + " entry does not take")
	}
	return exclude, added, nil
}

// claudeHookProbeTimeout bounds the check of the registered hook command. The hook itself is
// bounded at 10 s in settings; it answers in milliseconds.
const claudeHookProbeTimeout = 10 * time.Second

// claudeHookProbeWaitDelay bounds the wait for the hook's pipes after it exits or is killed.
const claudeHookProbeWaitDelay = time.Second

// maxClaudeHookProbeOutput bounds what the check reads from the hook's stdout and stderr.
const maxClaudeHookProbeOutput = 64 << 10

// claudeHookProblem checks the hook command setup registers the way Claude Code runs it: through
// PATH. The registered command discards errors so that a broken hook never interrupts a subagent,
// which also means that a missing `entire`, or an older entire-graph that lacks the hook or carries
// a different directive, fails without a word on every subagent. Setup is the one moment someone
// is watching, so it says so. "" means the hook answered with this build's directive.
//
// The check runs only when the Entire CLI started setup (ENTIRE_CLI_VERSION is set), because the
// hook runs through that CLI; a test or a direct run of the plugin binary skips it. The
// claudeHookProbe seam replaces it.
func (o Options) claudeHookProblem(ctx context.Context, root string) string {
	if o.claudeHookProbe != nil {
		return o.claudeHookProbe(ctx, root)
	}
	if o.Env.CLIVersion == "" {
		return ""
	}
	return probeClaudeHookOnPath(ctx, root, exec.LookPath)
}

// probeClaudeHookOnPath runs `entire graph hook claude-subagent-start` from PATH with a
// SubagentStart event for root and compares its answer with this build's directive.
func probeClaudeHookOnPath(ctx context.Context, root string, lookPath func(string) (string, error)) string {
	// Outside a git work tree the hook prints nothing by design (writeClaudeSubagentStart), so an
	// empty answer there says nothing about the binary.
	if !insideGitWorkTree(root) {
		return ""
	}
	entire, err := lookPath("entire")
	if err != nil {
		return "no `entire` on PATH, so the hook prints nothing for subagents; put the Entire CLI on PATH"
	}
	event, err := json.Marshal(map[string]string{"hook_event_name": "SubagentStart", "cwd": root, "agent_type": "Explore"})
	if err != nil {
		return ""
	}
	ctx, cancel := commandlimit.Bound(ctx, entire, claudeHookProbeTimeout)
	defer cancel()
	var stdout, stderr bytes.Buffer
	cmd := exec.CommandContext(ctx, entire, "graph", "hook", "claude-subagent-start")
	cmd.Dir = root
	cmd.Stdin = bytes.NewReader(event)
	cmd.Stdout = &limitedBuffer{buffer: &stdout, limit: maxClaudeHookProbeOutput}
	cmd.Stderr = &limitedBuffer{buffer: &stderr, limit: maxClaudeHookProbeOutput}
	// The writers are not files, so Run waits for the copies from the child's pipes, which a
	// grandchild (the plugin process the CLI starts) can hold open after the CLI exits or is
	// killed. WaitDelay closes them that long after either, so the check stays bounded.
	commandlimit.Guard(ctx, cmd)
	cmd.WaitDelay = claudeHookProbeWaitDelay
	runErr := cmd.Run()
	var answer struct {
		HookSpecificOutput struct {
			AdditionalContext string `json:"additionalContext"`
		} `json:"hookSpecificOutput"`
	}
	_ = json.Unmarshal(bytes.TrimSpace(stdout.Bytes()), &answer)
	switch directive := answer.HookSpecificOutput.AdditionalContext; {
	case directive == agentsetup.SubagentDirective:
		return ""
	case directive != "":
		return "`" + agentsetup.SubagentHookCommand + "` runs " + entire + ", whose entire-graph answers with another version's directive; run `entire graph version` and update the plugin it names"
	}
	detail := ""
	if line, _, _ := strings.Cut(strings.TrimSpace(stderr.String()), "\n"); line != "" {
		detail = " (" + line + ")"
	} else if runErr != nil {
		detail = " (" + runErr.Error() + ")"
	}
	return "`" + agentsetup.SubagentHookCommand + "` runs " + entire + " and printed no directive" + detail +
		"; the hook discards errors, so subagents get nothing: run `entire graph version` and update the plugin it names"
}

// limitedBuffer keeps the first limit bytes written to it and discards the rest, reporting every
// write as complete so the child never blocks or fails on a full pipe.
type limitedBuffer struct {
	buffer *bytes.Buffer
	limit  int
}

func (l *limitedBuffer) Write(p []byte) (int, error) {
	if room := l.limit - l.buffer.Len(); room > 0 {
		l.buffer.Write(p[:min(room, len(p))])
	}
	return len(p), nil
}
