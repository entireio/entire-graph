package cli

import (
	"bufio"
	"context"
	"errors"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/entireio/cli/transcript"
)

// Only the stats command probes Codex metadata. The Claude status line never
// walks a Codex home or opens unrelated transcripts.
// statsTranscripts also returns the Cursor files and Codex rollouts skipped
// because their mtime precedes the cutoff and no active session shares them. Their
// memo entries must survive a narrow window for a later wider one.
func statsTranscripts(flags statsFlags, report *statsResponse, cutoff time.Time) ([]transcriptFile, []transcriptFile, *os.Root, error) {
	var files, pruned []transcriptFile
	explicit := flags.SessionsDir != "" || flags.Transcript != ""
	if report.SessionsDirFound {
		var err error
		files, err = listTranscriptFiles(report.SessionsDir, flags.Transcript != "")
		if err != nil {
			return nil, nil, nil, err
		}
	}
	if explicit {
		for i := range files {
			// Defer opening possible subagents until the full parent summary
			// confirms they belong in scope.
			if flags.Transcript != "" && files[i].path != flags.Transcript {
				continue
			}
			if files[i].identifyStandaloneSession() && flags.Transcript != "" {
				return files[i : i+1], nil, nil, nil
			}
		}
		return files, nil, nil, nil
	}
	cursorDir, cursors, cursorPruned := cursorTranscripts(report.RepoRoot, cutoff)
	report.CursorSessionsDirMissing = cursorDir == ""
	if len(cursors)+len(cursorPruned) > 0 {
		files = append(files, cursors...)
		report.CursorSessionsDir = cursorDir
		if !report.SessionsDirFound {
			report.SessionsDir, report.SessionsDirFound = cursorDir, true
		}
	}
	home := os.Getenv("CODEX_HOME")
	if home == "" {
		user, err := os.UserHomeDir()
		if err != nil {
			return files, cursorPruned, nil, nil
		}
		home = filepath.Join(user, ".codex")
	}
	if remoteVolume(home) || report.RepoRoot == "" || remoteVolume(report.RepoRoot) {
		return files, cursorPruned, nil, nil
	}
	dir, err := filepath.Abs(filepath.Join(home, "sessions"))
	if err != nil || remoteVolume(dir) {
		return files, cursorPruned, nil, nil
	}
	info, err := os.Lstat(dir)
	if err != nil || !info.IsDir() || info.Mode()&os.ModeIrregular != 0 {
		return files, cursorPruned, nil, nil
	}
	root, err := os.OpenRoot(dir)
	if err != nil {
		return files, cursorPruned, nil, nil
	}
	repo := filepath.Clean(report.RepoRoot)
	canonical, err := filepath.EvalSymlinks(repo)
	if err != nil {
		canonical = repo
	}
	// Keep the handle through cache misses and window rescans. Skip links,
	// devices and unreadable subtrees in the global sessions directory.
	_ = fs.WalkDir(root.FS(), ".", func(path string, entry fs.DirEntry, err error) error {
		if err != nil || entry.IsDir() || !entry.Type().IsRegular() || !strings.HasSuffix(path, ".jsonl") {
			return nil
		}
		info, err := entry.Info()
		if err != nil || !info.Mode().IsRegular() {
			return nil
		}
		name := filepath.FromSlash(path)
		file := transcriptFile{root: root, path: name, identity: filepath.Join(dir, name), size: info.Size(), modTime: info.ModTime()}
		if !cutoff.IsZero() && info.ModTime().Before(cutoff) {
			pruned = append(pruned, file)
			return nil
		}
		cwd, ok := identifyCodex(&file, file.prefix())
		if !ok || !(codexCheckout(repo, cwd) || (repo != canonical && codexCheckout(canonical, cwd))) {
			return nil
		}
		files = append(files, file)
		report.CodexSessionsDir = dir
		if !report.SessionsDirFound {
			report.SessionsDir, report.SessionsDirFound = dir, true
		}
		return nil
	})
	// An older rollout of a session that is active in the window can hold
	// its pre-window usage baseline or the original IDs of replayed calls.
	// The session prune and the window exclude its records from the counts.
	// Codex names each rollout after its session, so only rollouts named
	// after an active session are opened.
	active := map[string]bool{}
	for _, file := range files {
		if file.codex {
			active[file.session] = true
		}
	}
	if len(active) > 0 && len(pruned) > 0 {
		kept := pruned[:0]
		for _, file := range pruned {
			if !codexNamesActiveSession(file.path, active) {
				kept = append(kept, file)
				continue
			}
			cwd, ok := identifyCodex(&file, file.prefix())
			if ok && active[file.session] && (codexCheckout(repo, cwd) || (repo != canonical && codexCheckout(canonical, cwd))) {
				files = append(files, file)
			} else {
				kept = append(kept, file)
			}
		}
		pruned = kept
	}
	return files, append(pruned, cursorPruned...), root, nil
}

// codexNamesActiveSession reports a rollout file name that ends with the ID
// of an active session, as in rollout-<timestamp>-<session id>.jsonl.
func codexNamesActiveSession(path string, active map[string]bool) bool {
	name := strings.TrimSuffix(filepath.Base(path), ".jsonl")
	for session := range active {
		id, ok := strings.CutPrefix(session, "codex\x00")
		if ok && id != "" && (name == id || strings.HasSuffix(name, "-"+id)) {
			return true
		}
	}
	return false
}

// Reject unrelated paths lexically before touching the filesystem. A nested
// checkout or symlink must not pull another project's usage into this report.
func codexCheckout(repo, cwd string) bool {
	if !filepath.IsAbs(cwd) || remoteVolume(cwd) {
		return false
	}
	rel, err := filepath.Rel(repo, cwd)
	if err != nil || !filepath.IsLocal(rel) {
		return false
	}
	if rel == "." {
		return true
	}
	root, err := os.OpenRoot(repo)
	if err != nil {
		return false
	}
	defer root.Close()
	for path := rel; path != "."; path = filepath.Dir(path) {
		if info, err := root.Lstat(path); err != nil || !info.IsDir() || info.Mode()&os.ModeIrregular != 0 {
			return false
		}
		if _, err := root.Lstat(filepath.Join(path, ".git")); !errors.Is(err, fs.ErrNotExist) {
			return false
		}
	}
	return true
}

func (file transcriptFile) open() (*os.File, error) {
	if file.root != nil {
		return file.root.Open(file.path)
	}
	return os.Open(file.readPath())
}

// Let the shared parser decide the format. Only read a bounded prefix while
// walking a global sessions directory. A session_meta line can itself exceed
// 64KiB when it contains the agent instructions.
func (file transcriptFile) prefix() []byte {
	f, err := file.open()
	if err != nil {
		return nil
	}
	defer f.Close()
	reader := bufio.NewReaderSize(f, 64<<10)
	prefix, err := readTranscriptLine(reader)
	if err != nil && err != io.EOF {
		return nil
	}
	if n := reader.Buffered(); n > 0 {
		tail, _ := reader.Peek(n)
		prefix = append(prefix, tail...)
	}
	return prefix
}

// A positive probe identifies an independent session. A negative probe
// leaves the decision to the scanner because the preamble can be long.
func (file *transcriptFile) identifyStandaloneSession() bool {
	prefix := file.prefix()
	if _, ok := identifyCodex(file, prefix); ok {
		return true
	}
	if cursorPrefix(prefix) {
		file.session = "cursor\x00" + file.readPath()
		return true
	}
	return false
}

func identifyCodex(file *transcriptFile, prefix []byte) (string, bool) {
	id, cwd, ok := transcript.CodexRolloutMetadata(prefix)
	if ok {
		if id == "" {
			id = file.readPath()
		}
		file.session = "codex\x00" + id
		file.codex = true
	}
	return cwd, ok
}

// Shell sessions and wrapper cells allocate IDs independently.
type codexExecutionID struct {
	id   string
	cell bool
}

func codexCell(name string) bool {
	switch name {
	case "exec", "functions.exec", "wait", "functions.wait":
		return true
	}
	return false
}

type codexExecution struct {
	conditionalID           string
	cell                    bool
	ids                     []string // summary call IDs in this invocation, one per classified command
	output                  strings.Builder
	ambiguous, failed, done bool
}

// The shared parser needs a complete rollout for format and usage
// detection. Bound both the enumerated size and concurrent appends.
const codexRolloutLimit = 256 << 20

func readCodexRollout(file transcriptFile, limit int64) ([]byte, bool) {
	if file.size > limit {
		return nil, true
	}
	f, err := file.open()
	if err != nil {
		return nil, false
	}
	defer f.Close()
	raw, err := io.ReadAll(io.LimitReader(f, limit+1))
	if err != nil {
		return nil, false
	}
	if int64(len(raw)) > limit {
		return nil, true
	}
	return raw, false
}

// Matched deliveries need only a key. For an orphan retain enough to
// apply the time window and report unattributed bytes, never the output.
type codexDelivery struct {
	Orphan bool   `json:"o,omitempty"`
	CallID string `json:"c,omitempty"`
	Bytes  int64  `json:"b,omitempty"`
}

func (a *sessionAcc) orphanTotals() (int, int64) {
	var results int
	var bytes int64
	for _, d := range a.deliveries {
		if d.Orphan {
			results++
			bytes += d.Bytes
		}
	}
	return results, bytes
}

// Use original delivery order, never compacted calls with inlined results.
// A wait or poll aliases an outstanding execution. It neither consumes a slot
// in the follow-up window nor issues another lookup.
func (c *statsCollector) summariseCodex(ctx context.Context, file transcriptFile, window *statsWindow) (fileSummary, bool) {
	if ctx.Err() != nil {
		return fileSummary{}, false
	}
	raw, oversized := readCodexRollout(file, codexRolloutLimit)
	if oversized {
		c.oversized++
	}
	if raw == nil {
		return fileSummary{}, false
	}
	rollout, ok := transcript.ReadCodexRollout(raw)
	if !ok {
		return fileSummary{}, false
	}
	s := newFileScanner()
	s.window = window
	calls := map[string]*codexExecution{}
	executions := map[codexExecutionID]*codexExecution{}
	s.Summary.CodexEvents = len(rollout.Events)
	// Wrapped executions may emit several notifications on the same call.
	// None of the intermediate notifications closes the follow-up window.
	lastCellDelivery := map[string]int{}
	for i, e := range rollout.Events {
		if ctx.Err() != nil {
			return fileSummary{}, false
		}
		if e.Result != nil && codexCell(e.Name) {
			lastCellDelivery[e.CallID] = i
		}
	}
	for i, e := range rollout.Events {
		if ctx.Err() != nil {
			return fileSummary{}, false
		}
		// CLI usage events are normalized, non-overlapping deltas within
		// one rollout. Reconstruct the session counters before filtering:
		// another copy can start at any snapshot and omit earlier deltas.
		if u := e.Usage; u != nil {
			s.Summary.CodexUsage.Input += u.InputTokens
			s.Summary.CodexUsage.CacheRead += u.CacheReadTokens
			s.Summary.CodexUsage.CacheWrite += u.CacheWriteTokens
			s.Summary.CodexUsage.Output += u.OutputTokens
		}
		if ts, err := time.Parse(time.RFC3339, e.Timestamp); err == nil {
			if window != nil && ts.Before(window.cutoff) {
				if e.Usage != nil {
					window.codexBefore = maxStatsTokens(window.codexBefore, s.Summary.CodexUsage)
				} else if e.Result == nil && e.CallID != "" {
					window.calls[e.CallID] = true
				}
				continue
			}
			s.observeTimestamp(ts)
		}
		if e.Usage != nil {
			continue
		}
		id := e.CallID
		if id == "" {
			id = "event:" + strconv.Itoa(i)
		}
		execution := codexExecutionID{e.ExecutionID, codexCell(e.Name)}
		if e.Result == nil {
			if _, seen := calls[id]; seen || (window != nil && window.calls[id]) {
				continue
			}
			switch e.Name {
			case "write_stdin", "functions.write_stdin", "wait", "functions.wait":
				calls[id] = executions[execution]
				continue
			}
			run := &codexExecution{cell: execution.cell}
			calls[id] = run
			if e.ExecutionID != "" {
				executions[execution] = run
			}
			batch, cwd := codexCommands(ctx, e.Name, e.Input, rollout.CWD)
			if ctx.Err() != nil {
				return fileSummary{}, false
			}
			run.ambiguous = batch.ambiguous
			before := len(s.Timeline)
			for j, command := range batch.commands {
				key := id
				if j != 0 {
					key += "\x00" + strconv.Itoa(j)
				}
				s.consumeToolUse(contentBlock{Name: "Bash", ID: key, Input: map[string]any{"command": command}}, cwd)
				if _, ok := s.Pending[key]; ok {
					run.ids = append(run.ids, key)
				} else {
					// A command the classifier did not take up may still
					// have printed into the batch output.
					run.ambiguous = true
				}
			}
			if batch.conditional && len(run.ids) == 0 {
				run.conditionalID = id
				if s.Summary.Unconfirmed == nil {
					s.Summary.Unconfirmed = map[string]int64{}
				}
				s.Summary.Unconfirmed[id] = 0
			}
			if len(s.Timeline) == before {
				s.Timeline = append(s.Timeline, timelineEntry{})
			}
			for j := before + 1; j < len(s.Timeline); j++ {
				s.Timeline[j].BatchSibling = true
			}
			continue
		}
		if window != nil && window.calls[id] {
			continue
		}
		if s.Summary.Deliveries == nil {
			s.Summary.Deliveries = map[string]codexDelivery{}
		}
		if e.Orphan {
			s.Summary.Deliveries[e.DeliveryID] = codexDelivery{Orphan: true, CallID: id, Bytes: int64(len(e.Result.Output))}
			continue
		}
		s.Summary.Deliveries[e.DeliveryID] = codexDelivery{}
		run, known := calls[id]
		if !known && e.ExecutionID != "" {
			run = executions[execution]
		}
		if run == nil || run.done || (len(run.ids) == 0 && run.conditionalID == "") {
			continue
		}
		if e.ExecutionID != "" {
			executions[codexExecutionID{e.ExecutionID, run.cell}] = run
		}
		if lastCellDelivery[id] > i {
			// Multiple producers can share one wrapper. Count all the bytes
			// without pricing a notification as the command's answer.
			run.ambiguous = true
			e.Partial = true
		}
		if run.conditionalID != "" {
			s.Summary.Unconfirmed[run.conditionalID] += int64(len(e.Result.Output))
			run.done = !e.Partial
			continue
		}
		if e.OutputSnapshot != nil {
			s.Summary.Calls[s.Pending[run.ids[0]]].Conflict = true
			continue
		}
		run.output.WriteString(e.Result.Output)
		// Exit 2 or 3 from a lookup is an answer, not a failure.
		failed := e.Result.Status == transcript.ToolStatusError
		if code := e.Result.ExitCode; code != nil && (*code == ExitNoMatch || *code == ExitAmbiguous) {
			failed = false
		}
		run.failed = run.failed || failed
		if e.Partial {
			continue
		}
		run.done = true
		if len(run.ids) == 1 && !run.ambiguous {
			s.deliverResult(run.ids[0], run.output.String(), run.failed)
		} else {
			// A combined result has no reliable command boundaries. Store the
			// byte count once and do not price it as a result of any one command.
			for _, key := range run.ids {
				s.Summary.Calls[s.Pending[key]].Ambiguous = true
			}
			s.Summary.Calls[s.Pending[run.ids[0]]].Unattributed = int64(run.output.Len())
		}
		run.output.Reset()
	}
	for _, run := range calls {
		if run != nil && !run.done && len(run.ids) > 0 {
			s.Summary.Calls[s.Pending[run.ids[0]]].Partial = int64(run.output.Len())
		}
	}
	s.finishFollowUp()
	return s.Summary, true
}
