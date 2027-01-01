package invocationlog

import (
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"sync"
	"time"
	"unicode/utf8"
)

type event struct {
	ID       string    `json:"invocation_id"`
	Seq      uint64    `json:"seq"`
	Time     time.Time `json:"time"`
	Kind     string    `json:"event"`
	Args     []string  `json:"argv,omitempty"`
	Agent    string    `json:"agent,omitempty"`
	Session  string    `json:"session_id,omitempty"`
	Thread   string    `json:"thread_id,omitempty"`
	Version  string    `json:"version,omitempty"`
	Repo     string    `json:"repo,omitempty"`
	Text     string    `json:"text,omitempty"`
	Binary   []byte    `json:"base64,omitempty"`
	Exit     *int      `json:"exit_code,omitempty"`
	Duration int64     `json:"duration_ns,omitempty"`
}

type Recorder struct {
	// Only orders concurrent streams inside one invocation. A blocked
	// terminal write must never hold this mutex.
	mu    sync.Mutex
	id    string
	seq   uint64
	start time.Time
	conn  net.Conn
	err   error
}

func Start(c Config, version, repo string, args []string) (*Recorder, error) {
	if !c.Enabled {
		return nil, nil
	}
	start := time.Now()
	conn, err := connect(c.Directory)
	if err != nil {
		return nil, err
	}
	r := &Recorder{conn: conn, id: rand.Text(), start: start}
	e := event{Kind: "request", Args: args, Version: version, Repo: repo}
	for _, a := range [][2]string{{"codex", "CODEX_SESSION_ID"}, {"claude", "CLAUDE_CODE_SESSION_ID"}, {"copilot", "COPILOT_AGENT_SESSION_ID"}, {"cursor", "CURSOR_CONVERSATION_ID"}, {"pi", "PI_SESSION_ID"}, {"opencode", "OPENCODE_SESSION_ID"}} {
		if id := os.Getenv(a[1]); id != "" {
			e.Agent, e.Session = a[0], id
			if a[0] == "codex" {
				e.Thread = os.Getenv("CODEX_THREAD_ID")
			}
			break
		}
	}
	if err = r.record(e); err != nil {
		conn.Close()
		return nil, err
	}
	return r, nil
}

func (r *Recorder) record(e event) error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.err != nil {
		return r.err
	}
	if r.conn == nil {
		return io.ErrClosedPipe
	}
	e.ID, e.Seq, e.Time = r.id, r.seq, time.Now().UTC()
	r.seq++
	b, err := json.Marshal(e)
	if err == nil && len(b)+1 >= maxFrame {
		err = errors.New("invocation exceeds log frame size")
	}
	if err == nil {
		err = r.conn.SetDeadline(time.Now().Add(30 * time.Second))
	}
	if err == nil {
		_, err = r.conn.Write(append(b, '\n'))
	}
	if err == nil {
		var ack [1]byte
		_, err = io.ReadFull(r.conn, ack[:])
		if err == nil && ack[0] != 1 {
			err = errors.New("writer could not persist event")
		}
	}
	if err != nil {
		r.err = fmt.Errorf("record %s: %w", e.Kind, err)
	}
	return r.err
}

func (r *Recorder) Finish(code int) error {
	if r == nil {
		return nil
	}
	err := r.record(event{Kind: "complete", Exit: &code, Duration: time.Since(r.start).Nanoseconds()})
	r.mu.Lock()
	defer r.mu.Unlock()
	r.conn.Close()
	r.conn = nil
	return err
}

type stream struct {
	rec  *Recorder
	kind string
	dst  io.Writer
}

func (s stream) Unwrap() io.Writer { return s.dst }
func (r *Recorder) Writer(kind string, dst io.Writer) io.Writer {
	if r == nil {
		return dst
	}
	return stream{r, kind, dst}
}
func (s stream) Write(p []byte) (int, error) {
	total := 0
	for len(p) > 0 {
		b := p[:min(len(p), 64<<10)]
		e := event{Kind: s.kind}
		if utf8.Valid(b) {
			e.Text = string(b)
		} else {
			e.Binary = b
		}
		if err := s.rec.record(e); err != nil {
			return total, err
		}
		n, err := s.dst.Write(b)
		total += n
		if err != nil {
			return total, err
		}
		if n != len(b) {
			return total, io.ErrShortWrite
		}
		p = p[n:]
	}
	return total, nil
}

// Input wraps the already selected reader, after terminal and cancellation
// handling. Never open the file a second time or prefetch from a pipe.
func (r *Recorder) Input(src io.Reader) io.Reader {
	if r == nil || src == nil {
		return src
	}
	return io.TeeReader(src, r.Writer("input", io.Discard))
}
