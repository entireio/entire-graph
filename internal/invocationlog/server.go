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

	"github.com/entireio/entire-graph/internal/sem"
)

const (
	WriterCommand = "__graph_log_writer"
	idleTimeout   = 5 * time.Minute
	maxFrame      = 16 << 20
)

// A new writer owns an exclusive segment, even after a crash. Never append
// to a possibly incomplete line from a previous process.
type journal struct {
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
		root, err := sem.OpenCacheDirectory(filepath.Dir(j.dir), filepath.Base(j.dir), now.Format("2006-01-02"))
		if err != nil {
			return err
		}
		defer root.Close()
		name := now.Format("15")
		f, err := root.OpenFile(name+".jsonl", os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
		if errors.Is(err, os.ErrExist) {
			f, err = root.OpenFile(name+"-"+rand.Text()+".jsonl", os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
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

// Serve is run only in the detached writer. Binding the local endpoint
// arbitrates simultaneous starts. No invocation takes a file lock.
func Serve(dir, addr string, ready io.Writer) error {
	listener, err := listen(addr)
	if err != nil {
		return err
	}
	defer listener.Close()
	j := journal{dir: dir}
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
	timer := time.NewTimer(idleTimeout)
	defer timer.Stop()
	queue := make(chan submission)
	done := make(chan struct{})
	active := 0
	for {
		select {
		case c := <-incoming:
			if c == nil {
				return errors.New("log listener stopped")
			}
			timer.Stop()
			active++
			go readEvents(c, queue, done)
		case <-done:
			active--
			if active == 0 {
				timer.Reset(idleTimeout)
			}
		case event := <-queue:
			event.ack <- j.append(event.line, time.Now())
		case <-timer.C:
			return j.close()
		}
	}
}

func connect(dir string) (net.Conn, error) {
	addr, err := endpoint(dir)
	if err != nil {
		return nil, err
	}
	conn, err := dial(addr)
	if err == nil {
		return conn, nil
	}
	exe, err := os.Executable()
	if err != nil {
		return nil, err
	}
	cmd := exec.Command(exe, WriterCommand)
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
	_, _ = io.ReadFull(ready, marker[:])
	go cmd.Wait()
	// A competing invocation may have started the writer first.
	conn, err = dial(addr)
	if err != nil {
		return nil, fmt.Errorf("connect to local graph log writer: %w", err)
	}
	return conn, nil
}

func RunWriter(c Config) error {
	if !c.Enabled {
		return errors.New("logging disabled")
	}
	addr, err := endpoint(c.Directory)
	if err != nil {
		return err
	}
	return Serve(c.Directory, addr, os.Stdout)
}
