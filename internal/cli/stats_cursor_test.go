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

func TestStatsCursorStreamResults(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name, tool    string
		calls, errors int
		bytes         int64
	}{
		{"unknown", `{"editToolCall":{"args":{"command":"entire graph query"},"result":{"success":{"stdout":"ignored"}}}}`, 0, 0, 0},
		{"no match", `{"shellToolCall":{"args":{"command":"entire graph query"},"result":{"success":{"stdout":"none","exitCode":2}}}}`, 1, 0, 4},
		{"ambiguous", `{"shellToolCall":{"args":{"command":"entire graph def"},"result":{"success":{"stdout":"a or b","exitCode":3}}}}`, 1, 0, 6},
		{"stderr", `{"shellToolCall":{"args":{"command":"entire graph query"},"result":{"success":{"stdout":"a.go:1","stderr":"warn","exitCode":0}}}}`, 1, 0, 10},
		{"failure", `{"shellToolCall":{"args":{"command":"entire graph query"},"result":{"success":{"stderr":"bad","exitCode":1}}}}`, 1, 1, 3},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			writeTranscript(t, dir, "stream.jsonl", `{"type":"tool_call","subtype":"completed","call_id":"q","tool_call":`+tc.tool+`}`)
			r := runStatsJSON(t, "--repo", t.TempDir(), "--sessions-dir", dir, "--format", "json", "--since", "all", "--no-cache")
			if r.Transcripts != 1 || r.MalformedLinesSkipped != 0 || r.ExplorationCalls != 0 ||
				r.GraphCalls != tc.calls || r.GraphReturnedBytes != tc.bytes || r.GraphLocateError != tc.errors {
				t.Fatalf("transcripts=%d malformed=%d exploration=%d graph=%d bytes=%d errors=%d", r.Transcripts, r.MalformedLinesSkipped, r.ExplorationCalls, r.GraphCalls, r.GraphReturnedBytes, r.GraphLocateError)
			}
		})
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

// Keep both spellings independent of the production slug generator: the
// drive colon and leading separators are dropped and every separator becomes
// '-'; the folded spelling also turns each character that is not an ASCII
// letter or digit into '-'. The volume is passed apart from the rest of the
// path so a drive letter is spelled the same on every platform.
func cursorFixtureProjectNames(volume, rest string) (exact, folded string) {
	slashes := strings.TrimSuffix(volume, ":") + strings.ReplaceAll(rest, string(filepath.Separator), "-")
	folded = strings.Map(func(r rune) rune {
		if r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9' {
			return r
		}
		return '-'
	}, slashes)
	return strings.TrimLeft(slashes, "-"), strings.TrimLeft(folded, "-")
}

// cursorRepoProjectNames spells the project names of a checkout path.
func cursorRepoProjectNames(repo string) (exact, folded string) {
	volume := filepath.VolumeName(repo)
	return cursorFixtureProjectNames(volume, repo[len(volume):])
}

func TestStatsCursorFixtureProjectNames(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		volume, exact, folded string
	}{
		{"", "synthetic-stats-3512-demo.app_v1 local", "synthetic-stats-3512-demo-app-v1-local"},
		{"C:", "C-synthetic-stats-3512-demo.app_v1 local", "C-synthetic-stats-3512-demo-app-v1-local"},
	} {
		rest := string(filepath.Separator) + filepath.Join("synthetic-stats-3512", "demo.app_v1 local")
		exact, folded := cursorFixtureProjectNames(tc.volume, rest)
		if exact != tc.exact || folded != tc.folded {
			t.Errorf("volume %q: got %q and %q, want %q and %q", tc.volume, exact, folded, tc.exact, tc.folded)
		}
	}
}

func cursorDiscoveryFixture(t *testing.T) (repo, exact, folded string) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	t.Setenv("CODEX_HOME", t.TempDir())
	// stats requires --repo to name a directory, so the checkout exists.
	repo = filepath.Join(t.TempDir(), "synthetic-stats-3512", "demo.app_v1 local")
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	exactName, foldedName := cursorRepoProjectNames(repo)
	root := filepath.Join(home, ".cursor", "projects")
	exact = filepath.Join(root, exactName, "agent-transcripts")
	folded = filepath.Join(root, foldedName, "agent-transcripts")
	return repo, exact, folded
}

func TestStatsCursorProjectDiscovery(t *testing.T) {
	repo, dir, folded := cursorDiscoveryFixture(t)
	root := filepath.Dir(filepath.Dir(dir))
	raw, err := os.ReadFile(filepath.Join("testdata", "stats-hosts", "cursor.jsonl"))
	if err != nil {
		t.Fatal(err)
	}
	writeTranscript(t, dir, "id/id.jsonl", string(raw))
	// The exact directory wins when both spellings exist.
	writeTranscript(t, folded, "other.jsonl", string(raw))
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

func TestStatsCursorProjectIdentity(t *testing.T) {
	// A colon is part of a Unix filename. Exercise the same distinction
	// with a dot on Windows, where colons are reserved for drive letters.
	repo, _, _ := cursorDiscoveryFixture(t)
	name := "demo:app"
	if filepath.VolumeName(repo) != "" {
		name = "demo.app"
	}
	repo = filepath.Join(filepath.Dir(repo), name)
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	exact, folded := cursorRepoProjectNames(repo)
	root := filepath.Join(os.Getenv("HOME"), ".cursor", "projects")
	store := func(project string, tokens int) string {
		dir := filepath.Join(root, project, "agent-transcripts")
		writeTranscript(t, dir, "s.jsonl", cursorLatePreamble(), fmt.Sprintf(`{"role":"assistant","message":{"usage":{"input_tokens":%d}}}`, tokens))
		return dir
	}
	store(strings.TrimSuffix(folded, "demo-app")+"demoapp", 99)
	args := []string{"--repo", repo, "--since", "all", "--format", "json", "--cache-dir", t.TempDir()}
	check := func(dir string, tokens int64) {
		t.Helper()
		for hits := range 2 {
			r := runStatsJSON(t, args...)
			if r.CursorSessionsDir != dir || r.SessionTokens.Total != tokens || r.CursorSessionsDirMissing != (dir == "") ||
				(dir != "" && r.TranscriptsFromCache != hits) {
				t.Errorf("got directory %q, %d tokens and %d cache hits, want %q and %d tokens", r.CursorSessionsDir, r.SessionTokens.Total, r.TranscriptsFromCache, dir, tokens)
			}
		}
	}
	check("", 0)
	check(store(folded, 22), 22)
	check(store(exact, 11), 11)
}

func TestStatsCursorFoldedProject(t *testing.T) {
	repo, _, folded := cursorDiscoveryFixture(t)
	const line = `{"role":"assistant","message":{"usage":{"input_tokens":23}}}`
	writeTranscript(t, folded, "folded.jsonl", line)
	r := runStatsJSON(t, "--repo", repo, "--since", "all", "--no-cache", "--format", "json")
	if r.CursorSessionsDir != folded || r.Sessions != 1 || r.ByHost["cursor"] == nil || r.ByHost["cursor"].SessionTokens.Total != 23 {
		t.Fatalf("directory=%q sessions=%d hosts=%+v", r.CursorSessionsDir, r.Sessions, r.ByHost)
	}
}

func TestStatsCursorMissingDirectory(t *testing.T) {
	repo, exact, _ := cursorDiscoveryFixture(t)
	other := t.TempDir()
	writeTranscript(t, other, "outside.jsonl", `{"role":"assistant","message":{"usage":{"input_tokens":71}}}`)
	if err := os.MkdirAll(filepath.Dir(exact), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(other, exact); err != nil {
		t.Logf("directory link control unavailable: %v", err)
	}
	var out bytes.Buffer
	args := []string{"--repo", repo, "--verbose", "--no-cache"}
	if err := runStats(t.Context(), Options{Stdout: &out}, args); err != nil {
		t.Fatal(err)
	}
	const diagnostic = "Cursor: no matching transcript directory"
	if !strings.Contains(out.String(), diagnostic) || strings.Contains(out.String(), "cursor: sessions") {
		t.Fatalf("automatic discovery: %s", out.String())
	}
	out.Reset()
	if err := runStats(t.Context(), Options{Stdout: &out}, append(args, "--sessions-dir", other)); err != nil {
		t.Fatal(err)
	}
	if strings.Contains(out.String(), diagnostic) || !strings.Contains(out.String(), "cursor: sessions 1") {
		t.Fatalf("explicit selection: %s", out.String())
	}
}

func TestStatsCursorCheckoutAlias(t *testing.T) {
	cursorDiscoveryFixture(t)
	target, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	alias := filepath.Join(t.TempDir(), "alias")
	if err := os.Symlink(target, alias); err != nil {
		t.Logf("checkout link unavailable: %v", err)
		return
	}
	// Only the resolved checkout has a project directory.
	slug := strings.TrimLeft(sessionSlugCandidates(strings.ReplaceAll(target, ":", ""))[0], "-")
	dir := filepath.Join(os.Getenv("HOME"), ".cursor", "projects", slug, "agent-transcripts")
	writeTranscript(t, dir, "resolved.jsonl", `{"role":"assistant","message":{"usage":{"input_tokens":37}}}`)
	r := runStatsJSON(t, "--repo", alias, "--since", "all", "--no-cache", "--format", "json")
	if r.CursorSessionsDir != dir || r.Sessions != 1 || r.ByHost["cursor"] == nil || r.SessionTokens.Total != 37 {
		t.Fatalf("directory=%q sessions=%d tokens=%d", r.CursorSessionsDir, r.Sessions, r.SessionTokens.Total)
	}
}

func TestStatsCursorPruneBeforeDiscovery(t *testing.T) {
	repo, dir, _ := cursorDiscoveryFixture(t)
	const event = `{"role":"assistant","message":{"usage":{"input_tokens":1}}}`
	old := time.Now().Add(-48 * time.Hour)
	writeTranscript(t, dir, "old.jsonl", event)
	oldPath := filepath.Join(dir, "old.jsonl")
	if err := os.Chtimes(oldPath, old, old); err != nil {
		t.Fatal(err)
	}
	for i := range statsCacheMinTranscripts {
		writeTranscript(t, dir, fmt.Sprintf("%d.jsonl", i), event)
	}
	info, err := os.Stat(filepath.Join(dir, "0.jsonl"))
	if err != nil {
		t.Fatal(err)
	}
	// The exact boundary stays eligible. The older file is retained only
	// for the memo, even when there is no Codex sessions directory.
	report := statsResponse{RepoRoot: repo}
	files, pruned, root, err := statsTranscripts(statsFlags{}, &report, info.ModTime())
	if root != nil {
		root.Close()
	}
	if err != nil || len(files) != statsCacheMinTranscripts || len(pruned) != 1 || pruned[0].path != oldPath {
		t.Fatalf("active=%d pruned=%d err=%v", len(files), len(pruned), err)
	}
	args := []string{"--repo", repo, "--format", "json", "--cache-dir", t.TempDir(), "--since"}
	full := runStatsJSON(t, append(args, "all")...)
	narrow := runStatsJSON(t, append(args, "1d")...)
	warm := runStatsJSON(t, append(args, "all")...)
	if full.Transcripts != statsCacheMinTranscripts+1 || narrow.Transcripts != statsCacheMinTranscripts ||
		narrow.TranscriptsConsidered != full.Transcripts || narrow.TranscriptsFromCache != narrow.Transcripts ||
		warm.TranscriptsFromCache != full.Transcripts || !reflect.DeepEqual(full.ByHost, warm.ByHost) {
		t.Fatalf("full=%d narrow=%d considered=%d cached=%d warm=%d", full.Transcripts, narrow.Transcripts, narrow.TranscriptsConsidered, narrow.TranscriptsFromCache, warm.TranscriptsFromCache)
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
	// A recent Claude file cannot extend a Cursor parent's window, even
	// when the selected file reveals its host only after the prefix probe.
	parent := filepath.Join(dir, "one.jsonl")
	old := time.Now().Add(-60 * 24 * time.Hour)
	if err := os.Chtimes(parent, old, old); err != nil {
		t.Fatal(err)
	}
	cache := t.TempDir()
	for range 2 {
		r := runStatsJSON(t, "--repo", repo, "--format", "json", "--since", "7d", "--cache-dir", cache, "--transcript", parent)
		if r.Sessions != 0 || r.Transcripts != 0 || r.TranscriptsFromCache != 0 || r.GraphCalls != 0 {
			t.Errorf("expired Cursor parent: sessions=%d files=%d cached=%d calls=%d", r.Sessions, r.Transcripts, r.TranscriptsFromCache, r.GraphCalls)
		}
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

func TestStatsTranscriptSiblingWindow(t *testing.T) {
	t.Parallel()
	const cursor = `{"role":"assistant","message":{"usage":{"input_tokens":99}}}`
	for _, tc := range []struct {
		name, sibling string
	}{
		{"codex", codexHeader("other", "/synthetic")},
		{"cursor", cursor},
		{"late-cursor", cursorLatePreamble() + cursor},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			parent := filepath.Join(dir, "parent.jsonl")
			writeTranscript(t, dir, "parent.jsonl", cursorLatePreamble(),
				toolUseLine(t, "", "Bash", "q", map[string]any{"command": "entire graph query"}),
				usageLine(t, "", 73, 0, 0, 0))
			old := time.Now().Add(-60 * 24 * time.Hour)
			if err := os.Chtimes(parent, old, old); err != nil {
				t.Fatal(err)
			}
			writeTranscript(t, dir, "parent/subagents/a.jsonl", tc.sibling)
			args := []string{"--repo", t.TempDir(), "--transcript", parent, "--format", "json", "--since", "7d"}
			cache := t.TempDir()
			for _, opt := range [][]string{{"--no-cache"}, {"--cache-dir", cache}, {"--cache-dir", cache}} {
				r := runStatsJSON(t, append(args, opt...)...)
				if r.Sessions != 0 || r.Transcripts != 0 || r.TranscriptsFromCache != 0 || r.GraphCalls != 0 || r.SessionTokens.Total != 0 {
					t.Errorf("excluded sibling revived parent: sessions=%d files=%d cached=%d calls=%d tokens=%d", r.Sessions, r.Transcripts, r.TranscriptsFromCache, r.GraphCalls, r.SessionTokens.Total)
				}
			}
			writeTranscript(t, dir, "parent/subagents/b.jsonl",
				toolUseLine(t, statsTime(0), "Read", "r", map[string]any{"file_path": "demo.go"}))
			for hits := range 2 {
				r := runStatsJSON(t, append(args, "--cache-dir", cache)...)
				if r.Sessions != 1 || r.Transcripts != 2 || r.TranscriptsConsidered != 2 || r.TranscriptsFromCache != hits*2 ||
					r.GraphCalls != 1 || r.ExplorationCalls != 1 || r.SessionTokens.Total != 73 {
					t.Errorf("genuine subagent: sessions=%d files=%d cached=%d graph=%d exploration=%d tokens=%d", r.Sessions, r.Transcripts, r.TranscriptsFromCache, r.GraphCalls, r.ExplorationCalls, r.SessionTokens.Total)
				}
			}
		})
	}
}

func TestStatsDirectorySiblingWindow(t *testing.T) {
	t.Parallel()
	// Moving the host record past the prefix must not change which session
	// owns a file's mtime. Keep both layouts large enough to enable caching.
	const cursor = `{"role":"assistant","message":{"usage":{"input_tokens":19}}}`
	preamble := cursorLatePreamble()
	claude := toolUseLine(t, "", "Bash", "q", map[string]any{"command": "entire graph query"}) + "\n" +
		usageLine(t, "", 73, 0, 0, 0)
	read := toolUseLine(t, statsTime(0), "Read", "r", map[string]any{"file_path": "demo.go"})
	late := preamble + cursor
	cursorOnly := map[string]*statsHostCounts{
		"cursor": {Sessions: 1, SessionTokens: statsTokens{Input: 19, Total: 19}},
	}
	claudeOnly := map[string]*statsHostCounts{
		"claude": {Sessions: 1, GraphCalls: 1, SessionTokens: statsTokens{Input: 73, Total: 73}},
	}
	mixed := map[string]*statsHostCounts{
		"cursor": cursorOnly["cursor"],
		"claude": {Sessions: 1, GraphCalls: 1, ExplorationCalls: 1, SessionTokens: statsTokens{Input: 73, Total: 73}},
	}
	for _, tc := range []struct {
		name, parent string
		siblings     []string
		wantFiles    int
		want         map[string]*statsHostCounts
	}{
		{"early Cursor sibling", claude, []string{cursor + "\n" + preamble}, 1, cursorOnly},
		{"late Cursor sibling", claude, []string{late}, 1, cursorOnly},
		{"expired late Cursor parent", late, []string{claude}, 1, claudeOnly},
		{"genuine subagent last", claude, []string{late, read}, 3, mixed},
		{"genuine subagent first", claude, []string{read, late}, 3, mixed},
		{"two independent siblings", claude, []string{late, late}, 2, map[string]*statsHostCounts{
			"cursor": {Sessions: 2, SessionTokens: statsTokens{Input: 38, Total: 38}},
		}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir, cache := t.TempDir(), t.TempDir()
			writeTranscript(t, dir, "parent.jsonl", tc.parent)
			old := time.Now().Add(-60 * 24 * time.Hour)
			if err := os.Chtimes(filepath.Join(dir, "parent.jsonl"), old, old); err != nil {
				t.Fatal(err)
			}
			for i, sibling := range tc.siblings {
				writeTranscript(t, dir, fmt.Sprintf("parent/subagents/%d.jsonl", i), sibling)
			}
			var sessions, calls int
			var tokens int64
			for _, host := range tc.want {
				sessions += host.Sessions
				calls += host.GraphCalls
				tokens += host.SessionTokens.Total
			}
			args := []string{"--repo", t.TempDir(), "--sessions-dir", dir, "--format", "json", "--since", "7d"}
			check := func(mode string, hits int, options ...string) {
				t.Helper()
				r := runStatsJSON(t, append(args, options...)...)
				if r.TranscriptsConsidered != 1+len(tc.siblings) || r.Transcripts != tc.wantFiles || r.TranscriptsFromCache != hits ||
					r.Sessions != sessions || r.GraphCalls != calls || r.SessionTokens.Total != tokens || !reflect.DeepEqual(r.ByHost, tc.want) {
					t.Errorf("%s: considered=%d files=%d hits=%d sessions=%d calls=%d tokens=%d Claude=%+v Cursor=%+v",
						mode, r.TranscriptsConsidered, r.Transcripts, r.TranscriptsFromCache, r.Sessions, r.GraphCalls, r.SessionTokens.Total, r.ByHost["claude"], r.ByHost["cursor"])
				}
			}
			check("uncached", 0, "--no-cache")
			check("cold", 0, "--cache-dir", cache)
			check("warm", tc.wantFiles, "--cache-dir", cache)
		})
	}
}

func TestStatuslineTranscriptSiblingScope(t *testing.T) {
	t.Parallel()
	dir, cache := t.TempDir(), t.TempDir()
	parent := filepath.Join(dir, "p.jsonl")
	writeGrossFile(t, dir, "demo.go", 4000)
	const row = "1. demo.go:1 func Demo()"
	writeTranscript(t, dir, "p.jsonl", toolUseLine(t, "", "Grep", "g", map[string]any{"pattern": "demo"}))
	writeTranscript(t, dir, "p/subagents/agent.jsonl", toolUseLine(t, "", "Read", "r", map[string]any{"file_path": "demo.go"}))
	writeTranscript(t, dir, "p/subagents/other.jsonl", cursorLatePreamble(),
		`{"role":"assistant","message":{"content":[{"type":"tool_use","id":"x","name":"Shell","input":{"command":"entire graph query --query demo"}}]}}`,
		fmt.Sprintf(`{"role":"user","message":{"content":[{"type":"tool_result","tool_use_id":"x","content":%q}]}}`, grossResult(t, 2744, row)))
	writeTranscript(t, dir, "p/subagents/codex.jsonl", codexHeader("other", dir), codexExec("y", "entire graph impact"))
	check := func(lookups int) {
		t.Helper()
		r := runStatsJSON(t, "--repo", dir, "--transcript", parent, "--format", "json", "--since", "all", "--no-cache")
		for range 2 {
			figures, ok := statuslineFiguresFor(t.Context(), parent, dir, "tree", cache, "test")
			line := renderStatuslineLine(statuslineMainSegments(0, statuslineGraphSize{}, figures), false)
			if !ok || r.GraphLocateCalls != lookups || r.ExplorationCalls != 2 || figures.Lookups != lookups ||
				figures.GrossTokens != r.GrossCoveredEstTokens || figures.GrossTokens != int64(lookups)*900 ||
				strings.Contains(line, "tok gross") != (lookups > 0) || (lookups > 0 && !strings.Contains(line, "~900 tok gross")) {
				t.Errorf("stats=%d lookups, status=%+v rendered=%q", r.GraphLocateCalls, figures, line)
			}
		}
	}
	check(0)
	writeTranscript(t, dir, "p/subagents/real.jsonl",
		toolUseLine(t, "", "Bash", "q", map[string]any{"command": "entire graph query --query demo"}),
		toolResultLine(t, "", "q", grossResult(t, 400, row)))
	check(1)
}

func TestStatsSingleTranscriptCacheAccounting(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	// The parent spans the cutoff and needs a rescan. The subagent stays
	// cached, and a cached sibling identified as Cursor is out of scope.
	writeTranscript(t, dir, "p.jsonl",
		toolUseLine(t, statsTime(-48*time.Hour), "Bash", "old", map[string]any{"command": "entire graph query"}),
		toolUseLine(t, statsTime(-time.Hour), "Bash", "new", map[string]any{"command": "entire graph impact"}))
	writeTranscript(t, dir, "p/subagents/a.jsonl",
		toolUseLine(t, statsTime(-time.Hour), "Read", "read", map[string]any{"file_path": "demo.go"}))
	writeTranscript(t, dir, "p/subagents/b.jsonl", cursorLatePreamble(),
		`{"role":"assistant","message":{"usage":{"input_tokens":91}}}`)
	args := []string{"--repo", t.TempDir(), "--format", "json", "--cache-dir", t.TempDir(), "--transcript", filepath.Join(dir, "p.jsonl"), "--since"}
	for _, tc := range []struct {
		window      string
		hits, calls int
	}{{"all", 0, 2}, {"1d", 1, 1}, {"all", 2, 2}} {
		r := runStatsJSON(t, append(args, tc.window)...)
		if r.TranscriptsConsidered != 2 || r.Transcripts != 2 || r.TranscriptsFromCache != tc.hits ||
			r.GraphCalls != tc.calls || r.ExplorationCalls != 1 || r.SessionTokens.Total != 0 || r.Sessions != 1 || r.ByHost["claude"] == nil {
			t.Fatalf("%s: considered=%d parsed=%d hits=%d graph=%d exploration=%d tokens=%d sessions=%d", tc.window, r.TranscriptsConsidered, r.Transcripts, r.TranscriptsFromCache, r.GraphCalls, r.ExplorationCalls, r.SessionTokens.Total, r.Sessions)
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
