package cli

import (
	"bufio"
	"bytes"
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"
	"time"
)

type devinTestRow struct {
	CreatedAt int64           `json:"created_at"`
	Message   json.RawMessage `json:"chat_message"`
}

// devinStoreFixture points discovery at an empty home and returns a checkout and
// a store with the tables of Devin CLI 3000.18.13.
func devinStoreFixture(t *testing.T) (repo, store string, db *sql.DB) {
	t.Helper()
	home := t.TempDir()
	for _, name := range []string{"HOME", "USERPROFILE"} {
		t.Setenv(name, home)
	}
	for _, name := range []string{"CODEX_HOME", "CLAUDE_CONFIG_DIR", "XDG_DATA_HOME", "APPDATA"} {
		t.Setenv(name, "")
	}
	t.Setenv("DEVIN_SESSIONS_DIR", filepath.Join(home, "devin # data"))
	store = filepath.Join(home, "devin # data", "cli", "sessions.db")
	return t.TempDir(), store, newDevinStore(t, store)
}

func newDevinStore(t *testing.T, store string) *sql.DB {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(store), 0o755); err != nil {
		t.Fatal(err)
	}
	// Create the file first, so that SQLite takes the path as it is.
	if err := os.WriteFile(store, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	db, err := openDevinStore(store)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec(`CREATE TABLE refused (id TEXT)`); err == nil {
		t.Fatal("stats can write to the store")
	}
	db.Close()
	db, err = sql.Open("sqlite", store)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { db.Close() })
	for _, statement := range []string{
		`PRAGMA journal_mode = WAL`,
		`CREATE TABLE sessions (id TEXT PRIMARY KEY, working_directory TEXT NOT NULL)`,
		`CREATE TABLE message_nodes (row_id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL,
			node_id INTEGER NOT NULL, chat_message TEXT NOT NULL, created_at INTEGER NOT NULL)`,
	} {
		if _, err := db.Exec(statement); err != nil {
			t.Fatal(err)
		}
	}
	return db
}

func addDevinSession(t *testing.T, db *sql.DB, id, dir string, rows ...devinTestRow) {
	t.Helper()
	if _, err := db.Exec(`INSERT INTO sessions VALUES (?, ?)`, id, dir); err != nil {
		t.Fatal(err)
	}
	for i, row := range rows {
		if _, err := db.Exec(`INSERT INTO message_nodes (session_id, node_id, chat_message, created_at) VALUES (?, ?, ?, ?)`,
			id, i, string(row.Message), row.CreatedAt); err != nil {
			t.Fatal(err)
		}
	}
}

func devinCall(at time.Time, message, call, tool, arguments string) devinTestRow {
	return devinTestRow{at.Unix(), json.RawMessage(fmt.Sprintf(
		`{"message_id":%q,"role":"assistant","content":"","tool_calls":[{"id":%q,"name":%q,"arguments":%s}],
		"metadata":{"created_at":%q,"metrics":{"input_tokens":10,"output_tokens":2,"cache_read_tokens":5,"cache_creation_tokens":null}}}`,
		message, call, tool, arguments, at.UTC().Format(time.RFC3339Nano)))}
}

func devinResult(at time.Time, message, call, content string, success bool) devinTestRow {
	return devinTestRow{at.Unix(), json.RawMessage(fmt.Sprintf(
		`{"message_id":%q,"role":"tool","content":%q,"tool_call_id":%q,
		"metadata":{"created_at":%q,"extensions":{"chisel/tool_result_meta":{"success":%t}}}}`,
		message, content, call, at.UTC().Format(time.RFC3339Nano), success))}
}

const (
	devinQuery  = `{"command":"entire graph query --query demo"}`
	devinOutput = "Output from command in shell 774b9f:\ndemo.go:1\n\nExit code: "
)

// The fixture was recorded with Devin CLI 3000.18.13, without system messages.
// The session was resumed, so most of its messages are stored several times.
func TestStatsDevinRecordedSession(t *testing.T) {
	repo, store, db := devinStoreFixture(t)
	raw, err := os.ReadFile(filepath.Join("testdata", "stats-devin", "resumed.jsonl"))
	if err != nil {
		t.Fatal(err)
	}
	var rows []devinTestRow
	lines := bufio.NewScanner(bytes.NewReader(raw))
	lines.Buffer(nil, 1<<20)
	for lines.Scan() {
		var row devinTestRow
		if err := json.Unmarshal(lines.Bytes(), &row); err != nil {
			t.Fatal(err)
		}
		rows = append(rows, row)
	}
	addDevinSession(t, db, "snapdragon-layer", repo, rows...)
	r := runStatsJSON(t, "--repo", repo, "--since", "all", "--format", "json")
	host := r.ByHost["devin"]
	if len(r.ByHost) != 1 || host == nil {
		t.Fatalf("hosts: %+v", r.ByHost)
	}
	// Two shell reads and one read of a file, once each.
	if host.Sessions != 1 || host.ExplorationCalls != 3 || host.GraphCalls != 0 || r.MalformedLinesSkipped != 0 {
		t.Errorf("host: %+v, malformed %d", host, r.MalformedLinesSkipped)
	}
	if got := host.SessionTokens; got != devinFixtureTokens(t, rows) {
		t.Errorf("tokens: %+v, want %+v", got, devinFixtureTokens(t, rows))
	}
	if r.SessionsDir != filepath.Dir(store) || r.DevinSessionsDir != r.SessionsDir || r.DevinStoresUnreadable != nil {
		t.Errorf("source: %q, %q, %v", r.SessionsDir, r.DevinSessionsDir, r.DevinStoresUnreadable)
	}
}

func devinFixtureTokens(t *testing.T, rows []devinTestRow) statsTokens {
	t.Helper()
	byID := map[string]statsTokens{}
	for _, row := range rows {
		var m map[string]any
		if err := json.Unmarshal(row.Message, &m); err != nil {
			t.Fatal(err)
		}
		if u, ok := m["metadata"].(map[string]any)["metrics"].(map[string]any); ok {
			n := func(key string) int64 { v, _ := u[key].(float64); return int64(v) }
			byID[m["message_id"].(string)] = statsTokens{Input: n("input_tokens"), Output: n("output_tokens"), CacheRead: n("cache_read_tokens")}
		}
	}
	var total statsTokens
	for _, tokens := range byID {
		total.Input += tokens.Input
		total.Output += tokens.Output
		total.CacheRead += tokens.CacheRead
	}
	total.Total = total.Input + total.Output + total.CacheRead
	if len(byID) < 5 || total.CacheRead == 0 {
		t.Fatalf("fixture has too little usage: %+v", byID)
	}
	return total
}

func TestStatsDevinFollowUpAndReplay(t *testing.T) {
	repo, _, db := devinStoreFixture(t)
	now := time.Now()
	query, result := devinCall(now, "m1", "c", "exec", devinQuery), devinResult(now, "m2", "c", devinOutput+"0", true)
	read := devinCall(now, "m3", "c", "read", `{"file_path":"demo.go"}`) // the model reused the call ID
	content := devinResult(now, "m4", "c", "package demo", true)
	addDevinSession(t, db, "one", repo, query, query, result, read, query, result, read, content)
	r := runStatsJSON(t, "--repo", repo, "--format", "json")
	want := statsHostCounts{Sessions: 1, GraphCalls: 1, ExplorationCalls: 1, GraphReturnedBytes: 9, ExplorationReturnedBytes: 12,
		SessionTokens: statsTokens{Input: 20, CacheRead: 10, Output: 4, Total: 34}}
	if host := r.ByHost["devin"]; host == nil || *host != want {
		t.Fatalf("got %+v, want %+v", host, want)
	}
	if r.GraphLocateReadAnyway != 1 || r.Transcripts != 1 || r.TranscriptsConsidered != 1 {
		t.Errorf("follow-up reads %d, transcripts %d of %d", r.GraphLocateReadAnyway, r.Transcripts, r.TranscriptsConsidered)
	}
	var out bytes.Buffer
	if err := runStats(t.Context(), Options{Stdout: &out}, []string{"--repo", repo, "--verbose"}); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out.String(), "devin: sessions 1 · graph calls 1 · exploration calls 1") {
		t.Errorf("text report: %s", out.String())
	}
}

func TestStatsDevinIncompleteMessages(t *testing.T) {
	repo, _, db := devinStoreFixture(t)
	now := time.Now()
	strip := func(row devinTestRow, field string) devinTestRow {
		var m map[string]any
		if err := json.Unmarshal(row.Message, &m); err != nil {
			t.Fatal(err)
		}
		delete(m, field)
		delete(m["metadata"].(map[string]any), field)
		raw, err := json.Marshal(m)
		if err != nil {
			t.Fatal(err)
		}
		return devinTestRow{row.CreatedAt, raw}
	}
	// Without an ID, messages are told apart by when they were written.
	first := strip(devinCall(now, "", "a", "exec", devinQuery), "message_id")
	second := strip(devinCall(now.Add(time.Second), "", "b", "glob", `{"pattern":"*"}`), "message_id")
	third := strip(devinCall(now.Add(2*time.Second), "", "c", "find_file_by_name", `{"pattern":"**/*.go"}`), "message_id")
	addDevinSession(t, db, "ids", repo, first, second, third, first, second, third)
	// Without a time, the time it was stored counts.
	addDevinSession(t, db, "times", repo, strip(devinCall(now.Add(-60*24*time.Hour), "m1", "a", "exec", devinQuery), "created_at"),
		strip(devinCall(now, "m2", "b", "exec", devinQuery), "created_at"))
	r := runStatsJSON(t, "--repo", repo, "--format", "json")
	if r.Sessions != 2 || r.GraphCalls != 2 || r.ExplorationCalls != 2 || r.SessionTokens.Total != 4*17 {
		t.Errorf("sessions %d, graph calls %d, exploration calls %d, tokens %+v", r.Sessions, r.GraphCalls, r.ExplorationCalls, r.SessionTokens)
	}
}

// A file read after it was edited can't reuse what the graph showed before.
func TestStatsDevinEditBeforeRead(t *testing.T) {
	repo, _, db := devinStoreFixture(t)
	now := time.Now()
	const file = `{"file_path":"demo.go"}`
	const found = `{"results":[{"file_path":"demo.go","snippet_start_line":1,"snippet":"package demo"}]}`
	rows := []devinTestRow{devinCall(now, "m1", "a", "exec", devinQuery),
		devinResult(now, "m2", "a", strings.Replace(devinOutput, "demo.go:1", found, 1)+"0", true)}
	addDevinSession(t, db, "read", repo, append(slices.Clone(rows), devinCall(now, "m3", "b", "read", file))...)
	addDevinSession(t, db, "edited", repo, append(slices.Clone(rows), devinCall(now, "m3", "b", "edit", file),
		devinCall(now, "m4", "c", "read", file))...)
	if r := runStatsJSON(t, "--repo", repo, "--format", "json"); r.GraphLocateReadAnyway != 2 || r.GraphLocateReadOverlapping != 1 {
		t.Errorf("follow-up reads %d, overlapping %d", r.GraphLocateReadAnyway, r.GraphLocateReadOverlapping)
	}
}

func TestStatsDevinFailedLookup(t *testing.T) {
	now := time.Now()
	for _, test := range []struct {
		output  string
		success bool
		failed  int
	}{
		{devinOutput + "1", true, 1},
		{devinOutput + "0", false, 0}, // the exit code is the more precise of the two
		{devinOutput + fmt.Sprint(ExitNoMatch), true, 0},
		{devinOutput + fmt.Sprint(ExitAmbiguous), true, 0},
		{"demo.go:1", false, 1},
		{"demo.go:1", true, 0},
	} {
		repo, _, db := devinStoreFixture(t)
		addDevinSession(t, db, "one", repo, devinCall(now, "m1", "c", "exec", devinQuery), devinResult(now, "m2", "c", test.output, test.success))
		if r := runStatsJSON(t, "--repo", repo, "--format", "json"); r.GraphCalls != 1 || r.GraphLocateError != test.failed {
			t.Errorf("%q, success %t: calls %d, errors %d", test.output, test.success, r.GraphCalls, r.GraphLocateError)
		}
	}
}

func TestStatsDevinScope(t *testing.T) {
	repo, _, db := devinStoreFixture(t)
	now := time.Now()
	call := func(at time.Time) devinTestRow { return devinCall(at, "m1", "c", "exec", devinQuery) }
	nested := filepath.Join(repo, "nested")
	for _, dir := range []string{filepath.Join(repo, "sub"), filepath.Join(nested, ".git")} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	addDevinSession(t, db, "sub", filepath.Join(repo, "sub"), call(now))
	addDevinSession(t, db, "nested", nested, call(now))
	addDevinSession(t, db, "other", t.TempDir(), call(now))
	addDevinSession(t, db, "old", repo, call(now.Add(-60*24*time.Hour)))
	// Stored again now, but written 60 days ago.
	addDevinSession(t, db, "resumed", repo, devinTestRow{now.Unix(), call(now.Add(-60 * 24 * time.Hour)).Message},
		devinCall(now, "m2", "d", "grep", `{"pattern":"x"}`))
	for since, want := range map[string][3]int{"30d": {2, 1, 1}, "all": {3, 3, 1}} {
		r := runStatsJSON(t, "--repo", repo, "--since", since, "--format", "json")
		if got := [3]int{r.Sessions, r.GraphCalls, r.ExplorationCalls}; got != want {
			t.Errorf("--since %s: sessions, graph and exploration calls %v, want %v", since, got, want)
		}
	}
	// Explicit selection replaces discovery.
	if r := runStatsJSON(t, "--repo", repo, "--sessions-dir", t.TempDir(), "--format", "json"); r.Sessions != 0 || r.DevinSessionsDir != "" {
		t.Errorf("explicit selection: %+v", r)
	}
}

func TestStatsDevinThroughALinkedCheckout(t *testing.T) {
	repo, _, db := devinStoreFixture(t)
	repo, err := filepath.EvalSymlinks(repo)
	if err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(t.TempDir(), "link")
	if err := os.Symlink(repo, link); err != nil {
		t.Skip(err)
	}
	addDevinSession(t, db, "one", repo, devinCall(time.Now(), "m1", "c", "exec", devinQuery))
	if r := runStatsJSON(t, "--repo", link, "--format", "json"); r.Sessions != 1 || r.GraphCalls != 1 {
		t.Errorf("sessions %d, graph calls %d", r.Sessions, r.GraphCalls)
	}
}

func TestStatsDevinStoreReachedThroughTwoFolders(t *testing.T) {
	repo, store, db := devinStoreFixture(t)
	addDevinSession(t, db, "one", repo, devinCall(time.Now(), "m1", "c", "exec", devinQuery))
	data := t.TempDir()
	if err := os.Symlink(filepath.Dir(filepath.Dir(store)), filepath.Join(data, "devin")); err != nil {
		t.Skip(err)
	}
	t.Setenv("XDG_DATA_HOME", data)
	t.Setenv("APPDATA", data)
	if r := runStatsJSON(t, "--repo", repo, "--format", "json"); r.Sessions != 1 || r.GraphCalls != 1 {
		t.Errorf("sessions %d, graph calls %d", r.Sessions, r.GraphCalls)
	}
}

// A session that Devin carried to another checkout counts there, and only there.
func TestStatsDevinMovedSessionCountsOnce(t *testing.T) {
	repo, _, db := devinStoreFixture(t)
	other := t.TempDir()
	addDevinSession(t, db, "one", repo, devinCall(time.Now(), "m1", "c", "exec", devinQuery))
	if _, err := db.Exec("UPDATE sessions SET working_directory = ?", other); err != nil {
		t.Fatal(err)
	}
	for dir, want := range map[string]int64{repo: 0, other: 1} {
		if r := runStatsJSON(t, "--repo", dir, "--format", "json"); int64(r.Sessions) != want || int64(r.GraphCalls) != want {
			t.Errorf("%s: sessions %d, graph calls %d, want %d", dir, r.Sessions, r.GraphCalls, want)
		}
	}
}

// Devin's stores name their sessions on their own.
func TestStatsDevinSameSessionIDInTwoStores(t *testing.T) {
	repo, store, db := devinStoreFixture(t)
	desktop := newDevinStore(t, filepath.Join(filepath.Dir(filepath.Dir(store)), "cli-next", "sessions.db"))
	for _, db := range []*sql.DB{db, desktop} {
		addDevinSession(t, db, "one", repo, devinCall(time.Now(), "m1", "c", "exec", devinQuery))
	}
	if r := runStatsJSON(t, "--repo", repo, "--format", "json"); r.Sessions != 2 || r.GraphCalls != 2 {
		t.Errorf("sessions %d, graph calls %d", r.Sessions, r.GraphCalls)
	}
}

func TestStatsDevinUnreadableStore(t *testing.T) {
	repo, store, db := devinStoreFixture(t)
	addDevinSession(t, db, "one", repo, devinCall(time.Now(), "m1", "c", "exec", devinQuery),
		devinTestRow{time.Now().Unix(), json.RawMessage(`{"message_id":`)})
	desktop := filepath.Join(filepath.Dir(filepath.Dir(store)), "cli-next", "sessions.db")
	if err := os.MkdirAll(filepath.Dir(desktop), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(desktop, []byte(strings.Repeat("not a database ", 100)), 0o600); err != nil {
		t.Fatal(err)
	}
	r := runStatsJSON(t, "--repo", repo, "--format", "json")
	if r.GraphCalls != 1 || r.MalformedLinesSkipped != 1 || !slices.Equal(r.DevinStoresUnreadable, []string{desktop}) {
		t.Errorf("calls %d, malformed %d, unreadable %v", r.GraphCalls, r.MalformedLinesSkipped, r.DevinStoresUnreadable)
	}
	if _, err := db.Exec(`ALTER TABLE message_nodes RENAME COLUMN chat_message TO message`); err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	if err := runStats(t.Context(), Options{Stdout: &out}, []string{"--repo", repo, "--verbose"}); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{store, desktop} {
		if !strings.Contains(out.String(), "Devin: cannot read "+path) {
			t.Errorf("%s is not reported:\n%s", path, out.String())
		}
	}
}

func TestStatsWithoutDevinIsUnchanged(t *testing.T) {
	repo, exact, _ := cursorDiscoveryFixture(t)
	writeTranscript(t, exact, "a.jsonl", `{"role":"assistant","message":{"usage":{"input_tokens":71}}}`)
	t.Setenv("DEVIN_SESSIONS_DIR", "")
	t.Setenv("XDG_DATA_HOME", "")
	before := runStatsJSON(t, "--repo", repo, "--format", "json")
	store := filepath.Join(t.TempDir(), "cli", "sessions.db")
	db := newDevinStore(t, store)
	addDevinSession(t, db, "other", t.TempDir(), devinCall(time.Now(), "m1", "c", "exec", devinQuery))
	t.Setenv("DEVIN_SESSIONS_DIR", filepath.Dir(filepath.Dir(store)))
	if after := runStatsJSON(t, "--repo", repo, "--format", "json"); before.Sessions != 1 || !reflect.DeepEqual(before, after) {
		t.Errorf("before %+v\nafter %+v", before, after)
	}
}
