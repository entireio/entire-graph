package cli

import (
	"context"
	"database/sql"
	"encoding/json"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"time"
)

// Devin keeps every session of a product in one SQLite database, and writes a
// transcript file only on request. The tables and message fields read here were
// observed with Devin CLI 3000.18.13.

// devinSession is one session of this checkout.
type devinSession struct {
	store, id, dir string
}

// devinStores lists the databases of Devin CLI and Devin Desktop that exist, each
// once: two of the folders can be the same one, through a link.
func devinStores() []string {
	var dirs []string
	if dir := os.Getenv("DEVIN_SESSIONS_DIR"); dir != "" {
		dirs = append(dirs, dir)
	}
	if runtime.GOOS == "windows" {
		if dir := os.Getenv("APPDATA"); dir != "" {
			dirs = append(dirs, filepath.Join(dir, "devin"))
		}
	} else if dir := os.Getenv("XDG_DATA_HOME"); dir != "" {
		dirs = append(dirs, filepath.Join(dir, "devin"))
	} else if home, err := os.UserHomeDir(); err == nil {
		dirs = append(dirs, filepath.Join(home, ".local", "share", "devin"))
	}
	var stores []string
	var files []os.FileInfo
	for _, dir := range dirs {
		if !filepath.IsAbs(dir) || remoteVolume(dir) {
			continue
		}
		for _, product := range []string{"cli", "cli-next"} {
			path := filepath.Join(dir, product, "sessions.db")
			info, err := os.Lstat(path)
			if err != nil || !info.Mode().IsRegular() ||
				slices.ContainsFunc(files, func(file os.FileInfo) bool { return os.SameFile(file, info) }) {
				continue
			}
			stores, files = append(stores, path), append(files, info)
		}
	}
	return stores
}

// openDevinStore never creates or changes the database. The timeout rides out
// Devin's own writes.
func openDevinStore(path string) (*sql.DB, error) {
	return sql.Open("sqlite", "file:"+(&url.URL{Path: filepath.ToSlash(path)}).EscapedPath()+"?mode=ro&_pragma=busy_timeout(2000)")
}

// devinSessions finds the sessions that last ran in this checkout. Devin can carry
// one to another checkout, and then keeps only the new folder; just its shell
// results name the folder they ran in. Such a session counts whole, in one place,
// so that its calls and its tokens stay together. A store that cannot be read is
// named in the report: its layout is Devin's to change.
func devinSessions(ctx context.Context, repo string, cutoff time.Time, report *statsResponse) []devinSession {
	if !filepath.IsAbs(repo) || remoteVolume(repo) {
		return nil
	}
	repo = filepath.Clean(repo)
	canonical, err := filepath.EvalSymlinks(repo)
	if err != nil {
		canonical = repo
	}
	var sessions []devinSession
	for _, store := range devinStores() {
		found, err := devinStoreSessions(ctx, store, cutoff)
		if err != nil {
			report.DevinStoresUnreadable = append(report.DevinStoresUnreadable, store)
			continue
		}
		for _, session := range found {
			if codexCheckout(repo, session.dir) || (repo != canonical && codexCheckout(canonical, session.dir)) {
				sessions = append(sessions, session)
				if report.DevinSessionsDir == "" {
					report.DevinSessionsDir = filepath.Dir(store)
				}
			}
		}
	}
	return sessions
}

func devinStoreSessions(ctx context.Context, store string, cutoff time.Time) ([]devinSession, error) {
	db, err := openDevinStore(store)
	if err != nil {
		return nil, err
	}
	defer db.Close()
	since := int64(0)
	if !cutoff.IsZero() {
		since = cutoff.Unix()
	}
	rows, err := db.QueryContext(ctx, `SELECT id, working_directory FROM sessions WHERE EXISTS (
		SELECT 1 FROM message_nodes WHERE session_id = sessions.id AND created_at >= ?) ORDER BY id`, since)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var sessions []devinSession
	for rows.Next() {
		session := devinSession{store: store}
		if err := rows.Scan(&session.id, &session.dir); err != nil {
			return nil, err
		}
		sessions = append(sessions, session)
	}
	return sessions, rows.Err()
}

type devinMessage struct {
	ID         string          `json:"message_id"`
	Role       string          `json:"role"`
	Content    json.RawMessage `json:"content"`
	ToolCallID string          `json:"tool_call_id"`
	ToolCalls  []struct {
		ID        string         `json:"id"`
		Name      string         `json:"name"`
		Arguments map[string]any `json:"arguments"`
	} `json:"tool_calls"`
	Metadata struct {
		CreatedAt string `json:"created_at"`
		Metrics   *struct {
			Input      int64 `json:"input_tokens"` // without cache reads
			Output     int64 `json:"output_tokens"`
			CacheRead  int64 `json:"cache_read_tokens"`
			CacheWrite int64 `json:"cache_creation_tokens"`
		} `json:"metrics"`
		Extensions struct {
			Result struct {
				Success *bool `json:"success"`
			} `json:"chisel/tool_result_meta"`
		} `json:"extensions"`
	} `json:"metadata"`
}

// Devin's names for the tools the shared classifiers know.
var devinTools = map[string]string{
	"exec": "Bash", "read": "Read", "grep": "Grep", "glob": "Glob", "find_file_by_name": "Glob",
	"edit": "Edit", "write": "Write", "notebook_edit": "NotebookEdit",
}

// Devin wraps a command's output in these two lines.
var devinExecOutput = regexp.MustCompile(`(?s)^Output from command in shell [^\n]*:\n(.*?)\n*Exit code: (-?\d+)\s*$`)

// summariseDevin reads every message Devin stored for a session, including those
// a compaction or revert took out of the conversation: they ran and were billed.
// Devin stores the conversation again when a session resumes, so the same message
// can appear many times. Only its ID stays the same.
func summariseDevin(ctx context.Context, session devinSession, cutoff time.Time) (fileSummary, error) {
	db, err := openDevinStore(session.store)
	if err != nil {
		return fileSummary{}, err
	}
	defer db.Close()
	rows, err := db.QueryContext(ctx, `SELECT CASE WHEN length(chat_message) <= ? THEN chat_message ELSE '' END, created_at
		FROM message_nodes WHERE session_id = ? ORDER BY row_id`, transcriptMaxLineBytes, session.id)
	if err != nil {
		return fileSummary{}, err
	}
	defer rows.Close()
	s := newFileScanner()
	calls := map[string]string{} // Devin's call ID -> the ID it was counted under
	for rows.Next() {
		var raw string
		var stored int64
		if err := rows.Scan(&raw, &stored); err != nil {
			return fileSummary{}, err
		}
		var message devinMessage
		if json.Unmarshal([]byte(raw), &message) != nil {
			s.Summary.Malformed++
			continue
		}
		if message.ID == "" {
			message.ID = strings.Join([]string{message.Role, message.Metadata.CreatedAt, message.ToolCallID}, "\x00")
		}
		if message.Role != "assistant" && message.Role != "tool" {
			continue
		}
		at, err := time.Parse(time.RFC3339, message.Metadata.CreatedAt)
		if err != nil {
			at = time.Unix(stored, 0)
		}
		if at.Before(cutoff) {
			continue
		}
		s.observeTimestamp(at)
		if message.Role == "tool" {
			s.deliverDevinResult(calls[message.ToolCallID], message)
			continue
		}
		if usage := message.Metadata.Metrics; usage != nil {
			s.consumeUsage(message.ID, statsTokens{
				Input: usage.Input, CacheWrite: usage.CacheWrite, CacheRead: usage.CacheRead, Output: usage.Output,
			})
		}
		for _, call := range message.ToolCalls {
			// Models can reuse a call ID in a later message.
			calls[call.ID] = message.ID + "\x00" + call.ID
			block := contentBlock{ID: calls[call.ID], Name: devinTools[call.Name], Input: call.Arguments}
			s.consumeToolUse(block, session.dir)
		}
	}
	if err := rows.Err(); err != nil {
		return fileSummary{}, err
	}
	s.finishFollowUp()
	return s.Summary, nil
}

func (s *fileScanner) deliverDevinResult(id string, message devinMessage) {
	text := toolResultText(message.Content)
	success := message.Metadata.Extensions.Result.Success
	failed := success != nil && !*success
	if parts := devinExecOutput.FindStringSubmatch(text); parts != nil {
		text = parts[1]
		if code, err := strconv.Atoi(parts[2]); err == nil {
			failed = code != 0 && code != ExitNoMatch && code != ExitAmbiguous
		}
	}
	s.deliverResult(id, text, failed)
}

// addDevin counts each session once. Sessions are read on every run: they share
// one database, so there is no finished file to remember a summary for.
func (c *statsCollector) addDevin(ctx context.Context, sessions []devinSession, cutoff time.Time, report *statsResponse) {
	for _, session := range sessions {
		c.considered++
		summary, err := summariseDevin(ctx, session, cutoff)
		if err != nil {
			if ctx.Err() == nil && !slices.Contains(report.DevinStoresUnreadable, session.store) {
				report.DevinStoresUnreadable = append(report.DevinStoresUnreadable, session.store)
			}
			continue
		}
		c.transcripts++
		c.malformed += summary.Malformed
		acc := c.session("devin\x00" + session.store + "\x00" + session.id)
		acc.merge(summary)
		acc.host = hostDevin
	}
}
