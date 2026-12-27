package cli

import (
	"bytes"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

// These hand-written transcripts deliberately reuse call IDs across hosts.
// The Codex session ID also matches the Claude filename.
func TestStatsHostParity(t *testing.T) {
	t.Parallel()
	dir := filepath.Join("testdata", "stats-hosts")
	repo := t.TempDir()
	want := statsHostCounts{
		Sessions: 1, GraphCalls: 1, ExplorationCalls: 1,
		GraphReturnedBytes: 21, ExplorationReturnedBytes: 12,
		SessionTokens: statsTokens{Input: 9, CacheRead: 3, Output: 4, Total: 16},
	}
	var equivalent statsResponse
	for _, name := range []string{"claude", "codex", "cursor"} {
		r := runStatsJSON(t, "--repo", repo, "--since", "all", "--no-cache", "--format", "json",
			"--transcript", filepath.Join(dir, name+".jsonl"))
		host := r.ByHost[name]
		if len(r.ByHost) != 1 || host == nil || *host != want {
			t.Fatalf("%s: got %+v, want %+v", name, host, want)
		}
		if r.GraphLocateReadAnyway != 1 || r.GraphFirstSessions != 1 || r.MalformedLinesSkipped != 0 {
			t.Fatalf("%s: follow-up reads=%d, graph first=%d, malformed=%d", name, r.GraphLocateReadAnyway, r.GraphFirstSessions, r.MalformedLinesSkipped)
		}
		// Only the origin and host label differ. Compare the entire report,
		// including the verb, exploration, follow-up and usage breakdowns.
		r.SessionsDir, r.ByHost = "", nil
		if name == "claude" {
			equivalent = r
		} else if !reflect.DeepEqual(r, equivalent) {
			t.Errorf("%s: report differs from Claude\n%+v\n%+v", name, r, equivalent)
		}
	}
	args := []string{"--repo", repo, "--sessions-dir", dir, "--since", "all", "--no-cache"}
	mixed := runStatsJSON(t, append(args, "--format", "json")...)
	if len(mixed.ByHost) != 3 || mixed.Sessions != 3 || mixed.GraphCalls != 3 || mixed.ExplorationCalls != 3 ||
		mixed.GraphReturnedBytes != 63 || mixed.ExplorationReturnedBytes != 36 || mixed.SessionTokens.Total != 48 || mixed.GraphLocateReadAnyway != 3 {
		t.Fatalf("mixed report: %+v", mixed)
	}
	var out bytes.Buffer
	if err := runStats(t.Context(), Options{Stdout: &out}, append(args, "--verbose")); err != nil {
		t.Fatal(err)
	}
	for name, row := range mixed.ByHost {
		if *row != want || !strings.Contains(out.String(), name+": sessions 1 · graph calls 1 · exploration calls 1") {
			t.Errorf("%s: %+v\n%s", name, row, out.String())
		}
	}
}

func TestStatsCursorStream(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	const start = `{"type":"tool_call","subtype":"started","call_id":"g","tool_call":{"shellToolCall":{"args":{"command":"entire graph query --query demo"}}}}`
	const done = `{"type":"tool_call","subtype":"completed","call_id":"g","tool_call":{"shellToolCall":{"args":{"command":"entire graph query --query demo"},"result":{"success":{"stdout":"demo.go:1","exitCode":0}}}}}`
	writeTranscript(t, dir, "stream.jsonl",
		`{"type":"user","message":{"content":[{"type":"text","text":"entire graph impact"}]}}`,
		start, start,
		`{"type":"tool_call","subtype":"started","call_id":"r","tool_call":{"readToolCall":{"args":{"path":"demo.go"}}}}`,
		done, done,
		`{"type":"tool_call","subtype":"completed","call_id":"r","tool_call":{"readToolCall":{"args":{"path":"demo.go"},"result":{"success":{"content":"abc"}}}}}`,
		`{"type":"tool_call","subtype":"completed","call_id":"again","tool_call":{"readToolCall":{"args":{"path":"demo.go","offset":1,"limit":1},"result":{"success":{"content":"de"}}}}}`,
		`{"type":"tool_call","subtype":"completed","call_id":"bad","tool_call":{"shellToolCall":{"args":{"command":"entire graph query --query bad"},"result":{"error":{"message":"oops"}}}}}`,
	)
	r := runStatsJSON(t, "--repo", t.TempDir(), "--sessions-dir", dir, "--format", "json", "--since", "all", "--no-cache")
	if r.ByHost["cursor"] == nil || r.GraphCalls != 2 || r.ExplorationCalls != 2 || r.GraphReturnedBytes != 13 ||
		r.ExplorationReturnedBytes != 5 || r.GraphLocateReadAnyway != 1 || r.GraphLocateError != 1 {
		t.Fatalf("stream: %+v", r)
	}
	for _, kind := range []string{kindReadWhole, kindReadRange} {
		if got, ok := findCount(r.ExplorationByKind, kind); !ok || got.Calls != 1 {
			t.Errorf("missing %s: %+v", kind, r.ExplorationByKind)
		}
	}
}

func TestStatsCursorWindowAndCache(t *testing.T) {
	t.Parallel()
	dir, repo, cache := t.TempDir(), t.TempDir(), t.TempDir()
	before := time.Now().Add(-48 * time.Hour).UnixMilli()
	now := time.Now().UnixMilli()
	for i := range statsCacheMinTranscripts {
		writeTranscript(t, dir, fmt.Sprintf("nested/%d.jsonl", i),
			fmt.Sprintf(`{"type":"tool_call","subtype":"started","timestamp_ms":%d,"call_id":"old","tool_call":{"shellToolCall":{"args":{"command":"entire graph query"}}}}`, before),
			fmt.Sprintf(`{"type":"tool_call","subtype":"completed","timestamp_ms":%d,"call_id":"old","tool_call":{"shellToolCall":{"args":{"command":"entire graph query"},"result":{"success":{"stdout":"old"}}}}}`, now),
			`{"role":"user","message":{"content":[{"type":"text","text":"entire graph query"},{"type":"tool_use","id":"fake","name":"Shell","input":{"command":"entire graph query"}}]}}`,
			`{"role":"assistant","message":{"content":[{"type":"tool_use","id":"f","name":"Grep","input":{"pattern":"demo"}}]}}`)
	}
	run := func(since string) statsResponse {
		return runStatsJSON(t, "--repo", repo, "--sessions-dir", dir, "--cache-dir", cache, "--format", "json", "--since", since)
	}
	full := run("all")
	recent := run("1d")
	warm := run("all")
	if full.GraphCalls != statsCacheMinTranscripts || full.ExplorationCalls != statsCacheMinTranscripts ||
		recent.GraphCalls != 0 || recent.ExplorationCalls != statsCacheMinTranscripts ||
		warm.TranscriptsFromCache != statsCacheMinTranscripts || !reflect.DeepEqual(full.ByHost, warm.ByHost) ||
		warm.ByHost["cursor"] == nil || warm.ByHost["cursor"].Sessions != statsCacheMinTranscripts {
		t.Fatalf("full=%+v, recent=%+v, warm=%+v", full, recent, warm)
	}
}

func TestStatsCursorProjectDiscovery(t *testing.T) {
	home, repo := t.TempDir(), t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	t.Setenv("CODEX_HOME", t.TempDir())
	root := filepath.Join(home, ".cursor", "projects")
	slug := strings.TrimLeft(strings.NewReplacer("/", "-", ":", "").Replace(filepath.ToSlash(repo)), "-")
	dir := filepath.Join(root, slug, "agent-transcripts")
	raw, err := os.ReadFile(filepath.Join("testdata", "stats-hosts", "cursor.jsonl"))
	if err != nil {
		t.Fatal(err)
	}
	writeTranscript(t, dir, "id/id.jsonl", string(raw))
	writeTranscript(t, root, "other/agent-transcripts/foreign.jsonl", string(raw))
	if err := os.Symlink(filepath.Join(root, "other", "agent-transcripts", "foreign.jsonl"), filepath.Join(dir, "linked.jsonl")); err != nil {
		t.Logf("link control unavailable: %v", err)
	}
	args := []string{"--repo", repo, "--format", "json", "--since", "all", "--no-cache"}
	r := runStatsJSON(t, args...)
	if r.CursorSessionsDir != dir || !r.SessionsDirFound || r.Sessions != 1 || r.Transcripts != 1 ||
		r.ByHost["cursor"] == nil || r.GraphCalls != 1 || r.ExplorationCalls != 1 {
		t.Fatalf("discovery: %+v", r)
	}
	// All three stores can use the same session name and tool IDs.
	claude := filepath.Join(os.Getenv("CLAUDE_CONFIG_DIR"), "projects", sessionSlugCandidates(repo)[0])
	writeTranscript(t, claude, "id.jsonl", toolUseLine(t, statsTime(0), "Glob", "scan", map[string]any{"pattern": "*.go"}))
	writeTranscript(t, filepath.Join(os.Getenv("CODEX_HOME"), "sessions"), "id.jsonl",
		codexHeader("id", repo), codexExec("scan", "entire graph query --query demo"), codexOutput("scan", "demo.go:1"))
	mixed := runStatsJSON(t, args...)
	if len(mixed.ByHost) != 3 || mixed.Sessions != 3 || mixed.GraphCalls != 2 || mixed.ExplorationCalls != 2 ||
		mixed.ByHost["claude"].GraphCalls != 0 || mixed.ByHost["codex"].ExplorationCalls != 0 || mixed.ByHost["cursor"].ExplorationCalls != 1 {
		t.Fatalf("mixed discovery: %+v", mixed)
	}
	empty := runStatsJSON(t, append(args, "--sessions-dir", t.TempDir())...)
	if empty.CursorSessionsDir != "" || empty.Sessions != 0 || empty.ByHost == nil || len(empty.ByHost) != 0 {
		t.Fatalf("explicit override leaked automatic sessions: %+v", empty)
	}
}

func TestStatsCursorSingleTranscript(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	// The directory shares the stem but is not part of the Cursor session.
	writeTranscript(t, dir, "one/subagents/other.jsonl",
		toolUseLine(t, statsTime(0), "Grep", "shared", map[string]any{"pattern": "other"}))
	for _, lines := range [][]string{
		{`{"role":"assistant","message":{"content":[{"type":"tool_use","id":"shared","name":"Shell","input":{"command":"entire graph def one"}}]}}`},
		{`{"type":"user","message":{"content":[{"type":"text","text":"look up one"}]}}`,
			`{"type":"tool_call","subtype":"started","call_id":"shared","tool_call":{"shellToolCall":{"args":{"command":"entire graph def one"}}}}`},
	} {
		writeTranscript(t, dir, "one.jsonl", lines...)
		r := runStatsJSON(t, "--repo", t.TempDir(), "--format", "json", "--transcript", filepath.Join(dir, "one.jsonl"), "--no-cache")
		if r.Transcripts != 1 || r.Sessions != 1 || r.ByHost["cursor"] == nil || r.GraphCalls != 1 || r.ExplorationCalls != 0 {
			t.Fatalf("transcripts=%d sessions=%d graph=%d exploration=%d", r.Transcripts, r.Sessions, r.GraphCalls, r.ExplorationCalls)
		}
	}
}

func TestStatsCursorRoleBoundaries(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "role.jsonl",
		`{"role":"user","message":{"usage":{"input_tokens":99},"content":[{"type":"tool_use","id":"g","name":"Shell","input":{"command":"entire graph impact"}}]}}`,
		`{"role":"assistant","message":{"content":[{"type":"tool_use","id":"g","name":"Shell","input":{"command":"entire graph query --query demo"}}]}}`,
		`{"role":"assistant","message":{"content":[{"type":"tool_result","tool_use_id":"g","content":"wrong"}]}}`,
		`{"role":"user","message":{"content":[{"type":"tool_result","tool_use_id":"g","content":"demo.go:1"}]}}`,
		`{"role":"assistant","message":{"content":[{"type":"tool_use","id":"r","name":"Read","input":{"path":"demo.go"}},{"type":"tool_use","id":"x","name":"Unknown","input":{"command":"entire graph query"}}]}}`)
	r := runStatsJSON(t, "--repo", t.TempDir(), "--format", "json", "--sessions-dir", dir, "--since", "all", "--no-cache")
	if r.SessionTokens.Total != 0 || r.GraphCalls != 1 || r.GraphReturnedBytes != 9 || r.ExplorationCalls != 1 || r.GraphLocateReadAnyway != 1 {
		t.Fatalf("role boundaries: %+v", r)
	}
}

func TestStatsCursorUsageOnlyRoles(t *testing.T) {
	t.Parallel()
	const assistant = `{"role":"assistant","message":{"id":"answer","usage":{"input_tokens":13,"output_tokens":5}}}`
	const user = `{"role":"user","message":{"id":"prompt","usage":{"input_tokens":91}}}`
	const text = `{"role":"assistant","message":{"content":[{"type":"text","text":"answer"}]}}`
	for name, lines := range map[string][]string{
		"usage alone": {assistant},
		"user usage":  {text, user, assistant, assistant},
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			writeTranscript(t, dir, "usage.jsonl", lines...)
			r := runStatsJSON(t, "--repo", t.TempDir(), "--sessions-dir", dir, "--since", "all", "--format", "json", "--no-cache")
			want := statsTokens{Input: 13, Output: 5, Total: 18}
			host := r.ByHost["cursor"]
			if len(r.ByHost) != 1 || host == nil || host.SessionTokens != want || r.SessionTokens != want || r.Sessions != 1 {
				t.Fatalf("cursor=%+v claude=%+v total=%d", host, r.ByHost["claude"], r.SessionTokens.Total)
			}
		})
	}
}

// Multiple complete records place the first host signal beyond the prefix
// probe and make the file large enough to exercise the summary cache.
func cursorLatePreamble() string {
	line := `{"type":"system","text":"` + strings.Repeat("p", 8192) + `"}` + "\n"
	return strings.Repeat(line, statsCacheMinTranscriptBytes/len(line)+1)
}

func TestStatsCursorLateHostSingleTranscript(t *testing.T) {
	t.Parallel()
	dir, repo := t.TempDir(), t.TempDir()
	writeTranscript(t, dir, "one.jsonl", cursorLatePreamble(),
		`{"role":"assistant","message":{"content":[{"type":"tool_use","id":"g","name":"Shell","input":{"command":"entire graph query --query one"}}]}}`,
		`{"role":"user","message":{"content":[{"type":"tool_result","tool_use_id":"g","content":"demo.go:1"}]}}`)
	writeTranscript(t, dir, "one/subagents/other.jsonl",
		toolUseLine(t, statsTime(0), "Bash", "other", map[string]any{"command": "entire graph query --query two"}),
		toolResultLine(t, statsTime(0), "other", "demo.go:2"))
	args := []string{"--repo", repo, "--format", "json", "--since", "all", "--cache-dir", t.TempDir(), "--transcript", filepath.Join(dir, "one.jsonl")}
	for hits := range 2 {
		r := runStatsJSON(t, args...)
		if r.Sessions != 1 || r.Transcripts != 1 || r.TranscriptsConsidered != 1 || r.TranscriptsFromCache != hits ||
			len(r.ByHost) != 1 || r.ByHost["cursor"] == nil || r.GraphCalls != 1 || r.GraphReturnedBytes != 9 {
			t.Fatalf("sessions=%d files=%d considered=%d cached=%d graph=%d bytes=%d", r.Sessions, r.Transcripts, r.TranscriptsConsidered, r.TranscriptsFromCache, r.GraphCalls, r.GraphReturnedBytes)
		}
	}
	all := runStatsJSON(t, "--repo", repo, "--format", "json", "--since", "all", "--sessions-dir", dir, "--no-cache")
	if all.Sessions != 2 || all.GraphCalls != 2 || all.GraphReturnedBytes != 18 || len(all.ByHost) != 2 {
		t.Fatalf("directory lost a session: %+v", all.ByHost)
	}
}

func TestStatsClaudeSingleExcludesStandaloneSiblings(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "parent.jsonl", toolUseLine(t, statsTime(0), "Bash", "g", map[string]any{"command": "entire graph query"}))
	nested := filepath.Join(dir, "parent", "subagents")
	writeTranscript(t, nested, "agent.jsonl", toolUseLine(t, statsTime(0), "Grep", "r", map[string]any{"pattern": "demo"}))
	writeTranscript(t, nested, "other.jsonl", codexHeader("other", dir), codexExec("x", "entire graph query"))
	writeTranscript(t, nested, "early.jsonl", `{"role":"assistant","message":{"usage":{"input_tokens":17}}}`)
	writeTranscript(t, nested, "late.jsonl", cursorLatePreamble(),
		`{"role":"assistant","message":{"usage":{"input_tokens":19}}}`)
	args := []string{"--repo", t.TempDir(), "--format", "json", "--since", "all", "--cache-dir", t.TempDir(), "--transcript", filepath.Join(dir, "parent.jsonl")}
	for hits := range 2 {
		r := runStatsJSON(t, args...)
		if r.Transcripts != 2 || r.TranscriptsConsidered != 2 || r.TranscriptsFromCache != hits*2 ||
			r.Sessions != 1 || len(r.ByHost) != 1 || r.ByHost["claude"] == nil ||
			r.GraphCalls != 1 || r.ExplorationCalls != 1 || r.SessionTokens.Total != 0 {
			t.Fatalf("files=%d considered=%d cached=%d sessions=%d hosts=%+v", r.Transcripts, r.TranscriptsConsidered, r.TranscriptsFromCache, r.Sessions, r.ByHost)
		}
	}
}

func TestStatsCursorIgnoresSystemResults(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "events.jsonl",
		`{"role":"assistant","message":{"content":[{"type":"tool_use","id":"g","name":"Shell","input":{"command":"entire graph query --query demo"}}]}}`,
		`{"role":"system","message":{"content":[{"type":"tool_result","tool_use_id":"g","content":"fake.go:1"}]}}`,
		`{"type":"system","role":"system","message":{"usage":{"input_tokens":8},"content":[{"type":"tool_result","tool_use_id":"g","content":"fake.go:2"}]}}`,
		`{"role":"user","message":{"content":[{"type":"tool_result","tool_use_id":"g","content":"demo.go:1-3 Hello"}]}}`,
		`{"role":"assistant","message":{"content":[{"type":"tool_use","id":"r","name":"Read","input":{"path":"demo.go"}}]}}`)
	r := runStatsJSON(t, "--repo", t.TempDir(), "--sessions-dir", dir, "--format", "json", "--since", "all", "--no-cache")
	if r.GraphReturnedBytes != 17 || r.GraphLocateReadAnyway != 1 || r.SessionTokens.Total != 0 || r.ByHost["cursor"] == nil || r.ByHost["cursor"].GraphReturnedBytes != 17 {
		t.Fatalf("graph bytes=%d follow-up reads=%d tokens=%d", r.GraphReturnedBytes, r.GraphLocateReadAnyway, r.SessionTokens.Total)
	}
}
