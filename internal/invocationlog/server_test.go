package invocationlog

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/testenv"
)

func testDirectory(base string, parts ...string) (*os.Root, error) {
	dir := filepath.Join(base, filepath.Join(parts...))
	if err := os.MkdirAll(dir, 0700); err != nil {
		return nil, err
	}
	return os.OpenRoot(dir)
}

func startTestWriter(t *testing.T, open DirectoryOpener) Config {
	t.Helper()
	cfg := Config{Enabled: true, Directory: filepath.Join(t.TempDir(), "log")}
	addr, _, err := locate(cfg.Directory)
	if err != nil {
		t.Fatal(err)
	}
	ready, w := io.Pipe()
	done := make(chan error, 1)
	go func() {
		err := serve(cfg.Directory, addr, w, open, 500*time.Millisecond)
		w.CloseWithError(err)
		done <- err
	}()
	var marker [1]byte
	if _, err := io.ReadFull(ready, marker[:]); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		ready.Close()
		select {
		case err := <-done:
			if err != nil {
				t.Error(err)
			}
		case <-time.After(5 * time.Second):
			t.Error("writer did not stop after last client")
		}
	})
	return cfg
}

// Decode the wire fields independently of the encoder's Go types.
type wireValue struct {
	Text  string `json:"stringValue"`
	Bytes []byte `json:"bytesValue"`
	Int   string `json:"intValue"`
	Array struct {
		Values []wireValue `json:"values"`
	} `json:"arrayValue"`
}

type wireRecord struct {
	Name       string    `json:"eventName"`
	Timestamp  string    `json:"timeUnixNano"`
	Body       wireValue `json:"body"`
	Attributes []struct {
		Key   string    `json:"key"`
		Value wireValue `json:"value"`
	} `json:"attributes"`
}

func readRecord(t *testing.T, line []byte) (wireRecord, map[string]wireValue) {
	t.Helper()
	var req struct {
		Resources []struct {
			Scopes []struct {
				Records []wireRecord `json:"logRecords"`
			} `json:"scopeLogs"`
		} `json:"resourceLogs"`
	}
	if err := json.Unmarshal(line, &req); err != nil {
		t.Fatal(err)
	}
	if len(req.Resources) != 1 || len(req.Resources[0].Scopes) != 1 || len(req.Resources[0].Scopes[0].Records) != 1 {
		t.Fatal("expected one OTLP log record")
	}
	rec := req.Resources[0].Scopes[0].Records[0]
	attrs := map[string]wireValue{}
	for _, a := range rec.Attributes {
		if _, ok := attrs[a.Key]; ok {
			t.Fatalf("duplicate attribute %s", a.Key)
		}
		attrs[a.Key] = a.Value
	}
	if attrs["invocation_id"].Text == "" || attrs["seq"].Int == "" || rec.Timestamp == "" {
		t.Fatal("missing identity or timestamp")
	}
	return rec, attrs
}

func TestOTLPValues(t *testing.T) {
	cfg := startTestWriter(t, testDirectory)
	args := []string{"query", "", "a\n\"λ", string([]byte{0xff})}
	r, err := Start(cfg, "v1", "repo", args)
	if err != nil {
		t.Fatal(err)
	}
	if err = r.Finish(0); err != nil {
		t.Fatal(err)
	}
	paths, err := filepath.Glob(filepath.Join(cfg.Directory, "*", "*.otlp.jsonl"))
	if err != nil || len(paths) == 0 {
		t.Fatalf("paths %v: %v", paths, err)
	}
	var lines [][]byte
	for _, path := range paths {
		b, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		lines = append(lines, bytes.Split(bytes.TrimSuffix(b, []byte("\n")), []byte("\n"))...)
	}
	if len(lines) != 2 {
		t.Fatalf("got %d lines", len(lines))
	}
	rec, a := readRecord(t, lines[0])
	raw := a["argv_base64"].Array.Values
	argv := a["argv"].Array.Values
	if rec.Timestamp != fmt.Sprint(r.start.UnixNano()) || a["version"].Text != "v1" || a["repo"].Text != "repo" || len(argv) != len(args) || len(raw) != len(args) {
		t.Fatal("request metadata")
	}
	for i, arg := range args {
		if raw[i].Bytes == nil || string(raw[i].Bytes) != arg || i < 3 && argv[i].Text != arg {
			t.Fatalf("argument %d", i)
		}
	}
	_, end := readRecord(t, lines[1])
	if end["exit_code"].Int != "0" || end["duration_ns"].Int == "" {
		t.Fatal("completion metadata")
	}
}

func TestConcurrentInvocations(t *testing.T) {
	cfg := startTestWriter(t, testDirectory)
	t.Setenv("CODEX_SESSION_ID", "session")
	t.Setenv("CODEX_THREAD_ID", "thread")
	payload := bytes.Repeat([]byte{0xff, 0, 10, 13}, 20000)
	var wg sync.WaitGroup
	for i := range 10 {
		wg.Go(func() {
			r, err := Start(cfg, "v1", "repo", []string{"query", fmt.Sprint(i)})
			if err != nil {
				t.Error(err)
				return
			}
			defer func() {
				if err := r.Finish(2); err != nil {
					t.Error(err)
				}
			}()
			if _, err := io.ReadAll(r.Input(bytes.NewBufferString("task"))); err != nil {
				t.Error(err)
				return
			}
			var out bytes.Buffer
			w := r.Writer("stdout", &out)
			if w.(interface{ Unwrap() io.Writer }).Unwrap() != &out {
				t.Error("lost terminal identity")
			}
			if _, err := w.Write(payload); err != nil || !bytes.Equal(out.Bytes(), payload) {
				t.Errorf("changed stdout: %v", err)
			}
			if _, err := r.Writer("stderr", io.Discard).Write([]byte("no match")); err != nil {
				t.Error(err)
			}
		})
	}
	wg.Wait()
	paths, err := filepath.Glob(filepath.Join(cfg.Directory, "*", "*.otlp.jsonl"))
	if err != nil || len(paths) == 0 {
		t.Fatalf("paths: %v %v", paths, err)
	}
	seen := map[string][]wireRecord{}
	for _, p := range paths {
		f, err := os.Open(p)
		if err != nil {
			t.Fatal(err)
		}
		s := bufio.NewScanner(f)
		s.Buffer(nil, maxFrame)
		for s.Scan() {
			rec, attrs := readRecord(t, s.Bytes())
			id := attrs["invocation_id"].Text
			if attrs["seq"].Int != fmt.Sprint(len(seen[id])) {
				t.Fatal("sequence gap")
			}
			switch rec.Name {
			case "graph.request":
				if attrs["session_id"].Text != "session" || attrs["thread_id"].Text != "thread" || attrs["agent"].Text != "codex" {
					t.Fatal("session metadata")
				}
			case "graph.complete":
				if attrs["exit_code"].Int != "2" {
					t.Fatal("incorrect exit code")
				}
			}
			seen[id] = append(seen[id], rec)
		}
		if err := s.Err(); err != nil {
			t.Fatal(err)
		}
		f.Close()
	}
	if len(seen) != 10 {
		t.Fatalf("got %d invocations", len(seen))
	}
	for _, events := range seen {
		if len(events) != 6 {
			t.Fatalf("got %d records", len(events))
		}
		for i, kind := range []string{"request", "input", "stdout", "stdout", "stderr", "complete"} {
			if events[i].Name != "graph."+kind {
				t.Fatalf("order at %d: %s", i, events[i].Name)
			}
		}
		if events[1].Body.Text != "task" || !bytes.Equal(append(events[2].Body.Bytes, events[3].Body.Bytes...), payload) || events[4].Body.Text != "no match" {
			t.Fatal("incorrect content")
		}
	}
}

func TestRejectedRequest(t *testing.T) {
	cfg := startTestWriter(t, func(string, ...string) (*os.Root, error) { return nil, os.ErrPermission })
	if _, err := Start(cfg, "", "", nil); !errors.Is(err, errRejected) {
		t.Fatalf("wanted rejection, got %v", err)
	}
}

func TestRestartAndRollover(t *testing.T) {
	j := journal{dir: filepath.Join(t.TempDir(), "log"), open: testDirectory}
	defer j.close()
	now := time.Date(2026, 12, 31, 23, 59, 59, 0, time.UTC)
	for _, tm := range []time.Time{now, now.Add(time.Second), now} {
		if err := j.append([]byte("{}\n"), tm); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.close(); err != nil {
		t.Fatal(err)
	}
	files, err := filepath.Glob(filepath.Join(j.dir, "*", "*.otlp.jsonl"))
	if err != nil || len(files) != 3 {
		t.Fatalf("segments: %v %v", files, err)
	}
	for _, file := range files {
		if b, err := os.ReadFile(file); err != nil || string(b) != "{}\n" {
			t.Fatalf("bad segment %q: %v", b, err)
		}
	}
}

func TestUnacknowledgedOutputIsNotForwarded(t *testing.T) {
	client, server := net.Pipe()
	defer server.Close()
	r := &Recorder{start: time.Now(), events: make(chan delivery), done: make(chan struct{})}
	go r.send(client, "")
	go func() {
		defer server.Close()
		s := bufio.NewScanner(server)
		if s.Scan() {
			server.Write([]byte{1})
		}
		if s.Scan() {
			server.Write([]byte{0})
		}
	}()
	if err := r.record(event{Kind: "request"}); err != nil {
		t.Fatal(err)
	}
	var dst bytes.Buffer
	if _, err := r.Writer("stdout", &dst).Write([]byte("answer")); !errors.Is(err, errRejected) || dst.Len() != 0 {
		t.Fatalf("unlogged delivery %q: %v", dst.String(), err)
	}
	if err := r.Finish(0); !errors.Is(err, errRejected) {
		t.Errorf("command lost logging failure: %v", err)
	}
}

// The old writer persisted a request but died before returning the ACK.
// Recovery must replay exactly the same record, including ID and timestamp.
func TestLostAcknowledgment(t *testing.T) {
	cfg := startTestWriter(t, testDirectory)
	client, old := net.Pipe()
	r := &Recorder{start: time.Now(), events: make(chan delivery), done: make(chan struct{})}
	go r.send(client, cfg.Directory)
	original := make(chan []byte, 1)
	go func() {
		line, _ := bufio.NewReader(old).ReadBytes('\n')
		original <- line
		old.Close()
	}()
	if err := r.record(event{Kind: "request", Args: []string{"version"}}); err != nil {
		t.Fatal(err)
	}
	if err := r.Finish(0); err != nil {
		t.Fatal(err)
	}
	paths, err := filepath.Glob(filepath.Join(cfg.Directory, "*", "*.otlp.jsonl"))
	if err != nil || len(paths) != 1 {
		t.Fatalf("paths %v: %v", paths, err)
	}
	data, err := os.ReadFile(paths[0])
	if err != nil {
		t.Fatal(err)
	}
	first := <-original
	if len(first) == 0 || !bytes.HasPrefix(data, first) || bytes.Count(data, []byte{'\n'}) != 2 {
		t.Fatalf("replayed %q, wanted %q and a completion", data, first)
	}
}

func TestOTLPNonUTF8Metadata(t *testing.T) {
	raw := string([]byte{'p', 0xff})
	b, err := marshalOTLP(event{ID: "id", Kind: "request", Time: time.Now(), Repo: raw, Session: raw, Thread: raw})
	if err != nil {
		t.Fatal(err)
	}
	_, attrs := readRecord(t, b)
	for _, k := range []string{"repo", "session_id", "thread_id"} {
		if string(attrs[k].Bytes) != raw {
			t.Errorf("%s did not preserve bytes", k)
		}
	}
}

func TestWriterStaysAliveWithIdleClient(t *testing.T) {
	cfg := startTestWriter(t, testDirectory)
	conn, err := connect(cfg.Directory)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	// Exercise the same connection directly so a reconnect cannot mask expiry.
	line := []byte("{}\n")
	if err := exchange(conn, line); err != nil {
		t.Fatal(err)
	}
	time.Sleep(650 * time.Millisecond)
	if err := exchange(conn, line); err != nil {
		t.Fatal(err)
	}
}

// Re-execute the test binary as the real detached writer. A short idle period
// releases the open journal before Windows removes the temporary directory.
func TestMain(m *testing.M) {
	if len(os.Args) == 2 && os.Args[1] == WriterCommand {
		cfg, err := Load(context.Background(), os.Getenv("ENTIRE_PLUGIN_DATA_DIR"))
		cwd, cwdErr := os.Getwd()
		if err != nil || cwdErr != nil || filepath.Dir(cwd) != cwd || runWriter(cfg, testDirectory, 500*time.Millisecond) != nil {
			os.Exit(1)
		}
		return
	}
	os.Exit(testenv.OfflineGit(m.Run))
}

func TestConcurrentWriterStartup(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "log")
	cfg := Config{Enabled: true, Directory: dir}
	var wg sync.WaitGroup
	start := make(chan struct{})
	for range 2 {
		wg.Go(func() {
			<-start
			rec, err := Start(cfg, "dev", "", []string{"version"})
			if err == nil {
				err = rec.Finish(0)
			}
			if err != nil {
				t.Error(err)
			}
		})
	}
	close(start)
	wg.Wait()
	// Dialing to probe liveness resets the idle timer. Instead wait until the
	// endpoint can be bound by a replacement.
	addr, err := endpoint(dir)
	if err != nil {
		t.Fatal(err)
	}
	until := time.Now().Add(10 * time.Second)
	for {
		l, err := listen(slotAddress(addr, 0))
		if err == nil {
			l.Close()
			break
		}
		if time.Now().After(until) {
			t.Fatalf("writer did not release endpoint: %v", err)
		}
		time.Sleep(50 * time.Millisecond)
	}
	paths, err := filepath.Glob(filepath.Join(dir, "*", "*.otlp.jsonl"))
	if err != nil || len(paths) == 0 {
		t.Fatalf("writer segments: %v %v", paths, err)
	}
	seen := map[string][]string{}
	for _, p := range paths {
		b, err := os.ReadFile(p)
		if err != nil {
			t.Fatal(err)
		}
		for _, line := range bytes.Split(bytes.TrimSuffix(b, []byte("\n")), []byte("\n")) {
			rec, attrs := readRecord(t, line)
			id := attrs["invocation_id"].Text
			seen[id] = append(seen[id], rec.Name)
		}
	}
	if len(seen) != 2 {
		t.Fatalf("got %d calls", len(seen))
	}
	for _, names := range seen {
		if len(names) != 2 || names[0] != "graph.request" || names[1] != "graph.complete" {
			t.Fatalf("events: %v", names)
		}
	}
}

func TestWriterKeyConcurrentPublication(t *testing.T) {
	dir := t.TempDir()
	var wg sync.WaitGroup
	keys := make([]string, 16)
	for i := range keys {
		wg.Go(func() {
			k, err := writerKey(dir)
			if err != nil {
				t.Error(err)
			}
			keys[i] = k
		})
	}
	wg.Wait()
	for _, key := range keys {
		if len(key) != 32 || key != keys[0] {
			t.Fatal("writers disagreed on the key")
		}
	}
	other, err := writerKey(t.TempDir())
	if err != nil || other == keys[0] {
		t.Fatal("expected independent private keys", err)
	}
	entries, err := os.ReadDir(dir)
	if err != nil || len(entries) != 1 {
		t.Fatalf("unexpected files after startup: %v %v", entries, err)
	}
}
