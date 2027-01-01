package invocationlog

import (
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"time"
	"unicode/utf8"
)

type event struct {
	ID       string    `json:"invocation_id"`
	Seq      uint64    `json:"seq"`
	Time     time.Time `json:"time"`
	Kind     string    `json:"event"`
	RawArgs  [][]byte  `json:"argv_base64,omitempty"`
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

// A single sender orders stdout and stderr, including progress emitted
// concurrently and cancellation racing an abandoned terminal write.
type Recorder struct {
	start  time.Time
	events chan delivery
	done   chan struct{}
}

type delivery struct {
	event  event
	result chan error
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
	r := &Recorder{start: start, events: make(chan delivery), done: make(chan struct{})}
	go r.send(conn, c.Directory)
	e := event{Kind: "request", Args: args, Version: version, Repo: repo}
	for _, arg := range args {
		if !utf8.ValidString(arg) {
			// JSON strings cannot represent arbitrary Unix argv bytes.
			for _, raw := range args {
				e.RawArgs = append(e.RawArgs, []byte(raw))
			}
			break
		}
	}
	for _, a := range [][2]string{
		{"codex", "CODEX_SESSION_ID"},
		{"claude", "CLAUDE_CODE_SESSION_ID"},
		{"copilot", "COPILOT_AGENT_SESSION_ID"},
		{"cursor", "CURSOR_CONVERSATION_ID"},
		{"pi", "PI_SESSION_ID"},
		{"opencode", "OPENCODE_SESSION_ID"},
	} {
		if id := os.Getenv(a[1]); id != "" {
			e.Agent, e.Session = a[0], id
			if a[0] == "codex" {
				e.Thread = os.Getenv("CODEX_THREAD_ID")
			}
			break
		}
	}
	if err = r.record(e); err != nil {
		return nil, err
	}
	return r, nil
}

func (r *Recorder) record(e event) error {
	d := delivery{e, make(chan error, 1)}
	select {
	case <-r.done:
		return io.ErrClosedPipe
	case r.events <- d:
		return <-d.result
	}
}

func (r *Recorder) send(conn net.Conn, dir string) {
	defer close(r.done)
	defer func() {
		if conn != nil {
			conn.Close()
		}
	}()
	id := rand.Text()
	var failure error
	for seq := uint64(0); ; seq++ {
		d := <-r.events
		e := d.event
		e.ID, e.Seq, e.Time = id, seq, time.Now().UTC()
		if seq == 0 {
			e.Time = r.start.UTC()
		}
		if failure == nil {
			b, err := json.Marshal(e)
			if err == nil && len(b)+1 >= maxFrame {
				err = errors.New("invocation exceeds log frame size")
			}
			if err == nil {
				b = append(b, '\n')
				err = exchange(conn, b)
				// A writer can exit between dial and the first event, or crash
				// after writing but before ACK. Replay the identical ID and sequence.
				if err != nil && !errors.Is(err, errRejected) {
					conn.Close()
					conn, err = connect(dir)
					if err == nil {
						err = exchange(conn, b)
					}
				}
			}
			if err != nil {
				failure = fmt.Errorf("record %s: %w", e.Kind, err)
			}
		}
		d.result <- failure
		if e.Kind == "complete" || (seq == 0 && failure != nil) {
			return
		}
	}
}

var errRejected = errors.New("writer could not persist event")

func exchange(conn net.Conn, b []byte) error {
	if err := conn.SetDeadline(time.Now().Add(30 * time.Second)); err != nil {
		return err
	}
	if _, err := conn.Write(b); err != nil {
		return err
	}
	var ack [1]byte
	if _, err := io.ReadFull(conn, ack[:]); err != nil {
		return err
	}
	if ack[0] != 1 {
		return errRejected
	}
	return nil
}

func (r *Recorder) Finish(code int) error {
	if r == nil {
		return nil
	}
	err := r.record(event{Kind: "complete", Exit: &code, Duration: time.Since(r.start).Nanoseconds()})
	<-r.done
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
