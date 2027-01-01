package invocationlog

import (
	"bufio"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"time"
)

const (
	WriterCommand = "__graph_log_writer"
	idleTimeout   = 5 * time.Minute
	maxFrame      = 16 << 20
)

// DirectoryOpener uses the same redirect checks as the Graph cache.
type DirectoryOpener func(string, ...string) (*os.Root, error)

// A new writer owns an exclusive segment, even after a crash. Never append
// to a possibly incomplete line from a previous process.
type journal struct {
	open DirectoryOpener
	dir  string
	hour string
	file *os.File
}

func (j *journal) close() error {
	if j.file == nil {
		return nil
	}
	err := j.file.Close()
	j.file = nil
	return err
}

func (j *journal) append(line []byte, now time.Time) error {
	now = now.UTC()
	hour := now.Format("2006-01-02/15")
	if j.file == nil || j.hour != hour {
		if err := j.close(); err != nil {
			return err
		}
		root, err := j.open(filepath.Dir(j.dir), filepath.Base(j.dir), now.Format("2006-01-02"))
		if err != nil {
			return err
		}
		defer root.Close()
		name := now.Format("15")
		f, err := root.OpenFile(name+".otlp.jsonl", os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
		if errors.Is(err, os.ErrExist) {
			f, err = root.OpenFile(name+"-"+rand.Text()+".otlp.jsonl", os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
		}
		if err != nil {
			return err
		}
		j.file = f
		j.hour = hour
	}
	_, err := j.file.Write(line)
	if err != nil {
		_ = j.close()
	}
	return err
}

type submission struct {
	line []byte
	ack  chan error
}

func readEvents(conn net.Conn, queue chan<- submission, done chan<- struct{}) {
	defer func() { conn.Close(); done <- struct{}{} }()
	scanner := bufio.NewScanner(conn)
	scanner.Buffer(nil, maxFrame)
	ack := make(chan error)
	for scanner.Scan() {
		line := scanner.Bytes()
		if !json.Valid(line) {
			return
		}
		// Scanner owns the buffer until the next Scan. Wait for the writer
		// before reusing it, and acknowledge only a successful file write.
		queue <- submission{append(line, '\n'), ack}
		if err := <-ack; err != nil {
			_, _ = conn.Write([]byte{0})
			return
		}
		if _, err := conn.Write([]byte{1}); err != nil {
			return
		}
	}
}

// serve is run only in the detached writer. Binding the local endpoint
// arbitrates simultaneous starts. No invocation takes a file lock.
func serve(dir, addr string, ready io.Writer, open DirectoryOpener, idle time.Duration) error {
	listener, err := listen(addr)
	if err != nil {
		return err
	}
	defer listener.Close()
	j := journal{dir: dir, open: open}
	defer j.close()
	incoming := make(chan net.Conn)
	stopped := make(chan struct{})
	defer close(stopped)
	go func() {
		for {
			c, err := listener.Accept()
			select {
			case incoming <- c:
			case <-stopped:
				if c != nil {
					c.Close()
				}
				return
			}
			if err != nil {
				return
			}
		}
	}()
	if _, err = ready.Write([]byte{1}); err != nil {
		return err
	}
	// Only an empty writer has an idle deadline. Disable the select case
	// while connected and give each idle period its own timer channel.
	deadline := time.After(idle)
	queue := make(chan submission)
	done := make(chan struct{})
	active := 0
	for {
		select {
		case c := <-incoming:
			if c == nil {
				return errors.New("log listener stopped")
			}
			deadline = nil
			active++
			go readEvents(c, queue, done)
		case <-done:
			active--
			if active == 0 {
				deadline = time.After(idle)
			}
		case event := <-queue:
			event.ack <- j.append(event.line, time.Now())
		case <-deadline:
			return j.close()
		}
	}
}

// Leave stale Unix sockets and unavailable Windows pipes untouched. A
// competing writer may own the next slot. Bound the total wait for busy pipes.
func locate(dir string) (string, net.Conn, error) {
	base, err := endpoint(dir)
	if err != nil {
		return "", nil, err
	}
	deadline := time.Now().Add(3 * time.Second)
	for slot := 0; slot < 1024; slot++ {
		// Never reuse a live pre-OTLP writer during upgrades or rollbacks.
		addr := fmt.Sprintf("%s-otlp-%d", base, slot)
		c, err := dial(addr)
		if stale(err) {
			if time.Now().After(deadline) {
				return "", nil, fmt.Errorf("locating local graph writer: %w", err)
			}
			continue
		}
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return "", nil, err
		}
		return addr, c, nil
	}
	return "", nil, errors.New("too many unavailable graph writer endpoints")
}

func connect(dir string) (net.Conn, error) {
	conn, err := connectOnce(dir)
	// Another writer may have won the bind and exited before our child
	// closed its readiness pipe. Rediscover the endpoint once in that case.
	if errors.Is(err, os.ErrNotExist) || stale(err) {
		return connectOnce(dir)
	}
	return conn, err
}

func connectOnce(dir string) (net.Conn, error) {
	addr, conn, err := locate(dir)
	if err != nil || conn != nil {
		return conn, err
	}
	exe, err := os.Executable()
	if err != nil {
		return nil, err
	}
	cmd := exec.Command(exe, WriterCommand)
	// Do not hold an invoking worktree open for the lifetime of the writer.
	// Pass the resolved location and opt-in through unchanged even if the
	// settings file changes between this call and the writer's startup.
	cmd.Dir = filepath.VolumeName(dir) + string(filepath.Separator)
	cmd.Env = append(os.Environ(), "ENTIRE_GRAPH_LOG=1", "ENTIRE_PLUGIN_DATA_DIR="+filepath.Dir(dir))
	detach(cmd)
	ready, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	if err = cmd.Start(); err != nil {
		return nil, err
	}
	defer ready.Close()
	var marker [1]byte
	// EOF can mean that another writer won the race to bind.
	_, _ = io.ReadFull(ready, marker[:])
	go cmd.Wait()
	conn, err = dial(addr)
	if err != nil {
		return nil, fmt.Errorf("connect to local graph log writer: %w", err)
	}
	return conn, nil
}

func RunWriter(c Config, open DirectoryOpener) error {
	return runWriter(c, open, idleTimeout)
}

func runWriter(c Config, open DirectoryOpener, idle time.Duration) error {
	if !c.Enabled {
		return errors.New("logging disabled")
	}
	addr, conn, err := locate(c.Directory)
	if err != nil {
		return err
	}
	if conn != nil {
		return conn.Close()
	}
	return serve(c.Directory, addr, os.Stdout, open, idle)
}
