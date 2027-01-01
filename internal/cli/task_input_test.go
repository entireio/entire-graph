package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"io/fs"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"testing/iotest"
	"testing/synctest"
	"time"

	"golang.org/x/text/encoding/unicode"
)

func utf16Input(t *testing.T, order unicode.Endianness, text string) string {
	t.Helper()
	encoded, err := unicode.UTF16(order, unicode.UseBOM).NewEncoder().String(text)
	if err != nil {
		t.Fatal(err)
	}
	return encoded
}

func TestTaskInputParity(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "1")
	repo, cache, inputs := t.TempDir(), t.TempDir(), t.TempDir()
	gitForTest(t, repo, "init", "-q")
	write(t, repo, "ledger.go", "package ledger\n\nfunc CalibrateLedger() int { return 1 }\n")
	gitForTest(t, repo, "add", "ledger.go")
	gitForTest(t, repo, "commit", "-qm", "fixture")

	run := func(t *testing.T, stdin io.Reader, command string, args ...string) string {
		t.Helper()
		var out bytes.Buffer
		base := []string{command, "--repo", repo, "--cache-dir", cache, "--profile", "full"}
		if err := Run(t.Context(), Options{Stdin: stdin, Stdout: &out}, append(base, args...)); err != nil {
			t.Fatalf("%s %q: %v", command, args, err)
		}
		return out.String()
	}
	run(t, nil, "index", "--head", "--format", "json")
	const task = "CalibrateLedger 'single' \"double\" `literal` $(unexpanded)\nand $()"
	write(t, inputs, "one task.txt", task)
	path := filepath.Join(inputs, "one task.txt")
	write(t, inputs, "wide.txt", utf16Input(t, unicode.LittleEndian, task))
	widePath := filepath.Join(inputs, "wide.txt")
	wideStdin := func() io.Reader {
		return iotest.OneByteReader(strings.NewReader(utf16Input(t, unicode.BigEndian, task)))
	}
	unused := iotest.ErrReader(errors.New("unexpected stdin read"))
	t.Run("query", func(t *testing.T) {
		query := func(stdin io.Reader, command string, args ...string) string {
			return run(t, stdin, command, append([]string{"--head", "--format", "text"}, args...)...)
		}
		want := query(unused, "query", "--query", task)
		if !strings.Contains(want, "ledger.go:3") {
			t.Fatalf("missing definition in inline result: %s", want)
		}
		for source, got := range map[string]string{
			"file":         query(unused, "query", "--query-file", path),
			"stdin":        query(strings.NewReader(task), "query", "--query-file=-"),
			"alias":        query(nil, "search", "--query-file="+path),
			"UTF-16 file":  query(unused, "query", "--query-file", widePath),
			"UTF-16 stdin": query(wideStdin(), "query", "--query-file=-"),
		} {
			if got != want {
				t.Errorf("%s got %q, want %q", source, got, want)
			}
		}
	})
	t.Run("context", func(t *testing.T) {
		lookup := func(stdin io.Reader, args ...string) contextResponse {
			var response contextResponse
			if err := json.Unmarshal([]byte(run(t, stdin, "context", args...)), &response); err != nil {
				t.Fatal(err)
			}
			response.LatencyMS = 0
			return response
		}
		want := lookup(unused, "--task", task)
		if len(want.Symbols) == 0 || want.Symbols[0].Name != "CalibrateLedger" {
			t.Fatalf("missing symbol in inline result: %+v", want)
		}
		if got := lookup(unused, "--task-file="+path); !reflect.DeepEqual(got, want) {
			t.Errorf("file got %+v, want %+v", got, want)
		}
		if got := lookup(strings.NewReader(task), "--task-file", "-", "--allow-ancestor", "1"); !reflect.DeepEqual(got, want) {
			t.Errorf("stdin got %+v, want %+v", got, want)
		}
		if got := lookup(unused, "--task-file", widePath); !reflect.DeepEqual(got, want) {
			t.Errorf("UTF-16 file got %+v, want %+v", got, want)
		}
		if got := lookup(wideStdin(), "--task-file=-"); !reflect.DeepEqual(got, want) {
			t.Errorf("UTF-16 stdin got %+v, want %+v", got, want)
		}
		for source, got := range map[string]contextResponse{
			"inline": lookup(unused, "-task", task),
			"file":   lookup(unused, "-task-file", path),
			"stdin":  lookup(strings.NewReader(task), "-task-file=-"),
		} {
			if !reflect.DeepEqual(got, want) {
				t.Errorf("single-dash %s got %+v, want %+v", source, got, want)
			}
		}
	})
	t.Run("explain", func(t *testing.T) {
		log := "ledger.go:5:1: undefined: CalibrateLedger\n" + task + "\n"
		write(t, inputs, "build.log", log)
		path := filepath.Join(inputs, "build.log")
		want := run(t, strings.NewReader(log), "explain", "--head", "--no-echo")
		if !strings.Contains(want, "CalibrateLedger") || strings.Contains(want, "undefined:") {
			t.Fatalf("expected declarations alone, got %q", want)
		}
		if got := run(t, nil, "explain", "--head", "--input-file="+path, "--no-echo"); got != want {
			t.Errorf("file got %q, want %q", got, want)
		}
		echoed := run(t, strings.NewReader(log), "explain", "--head", "--input-file", "-")
		if got := run(t, unused, "explain", "--head", "--input-file", path); got != echoed || !strings.HasPrefix(got, log) {
			t.Errorf("echoed file got %q, want %q", got, echoed)
		}
		for _, order := range []unicode.Endianness{unicode.LittleEndian, unicode.BigEndian} {
			wide := utf16Input(t, order, log)
			write(t, inputs, "wide.log", wide)
			widePath := filepath.Join(inputs, "wide.log")
			if got := run(t, unused, "explain", "--head", "--input-file", widePath, "--no-echo"); got != want {
				t.Errorf("UTF-16 file got %q, want %q", got, want)
			}
			stream := iotest.OneByteReader(strings.NewReader(wide))
			if got := run(t, stream, "explain", "--head"); got != wide+want {
				t.Errorf("UTF-16 stdin got %q, want original bytes followed by %q", got, want)
			}
			// Removing the encoded LF must leave the declaration boundary unchanged.
			write(t, inputs, "wide.log", wide[:len(wide)-2])
			if got := run(t, unused, "explain", "--head", "--input-file", widePath); got != wide+want {
				t.Errorf("unterminated UTF-16 file got %q, want encoded newline before %q", got, want)
			}
		}
	})
}

func TestTaskInputCancellationLeavesStdinUsable(t *testing.T) {
	for _, cmd := range []struct{ name, flag string }{{"query", "--query-file"}, {"context", "--task-file"}} {
		t.Run(cmd.name, func(t *testing.T) {
			in, writer, err := os.Pipe()
			if err != nil {
				t.Fatal(err)
			}
			defer in.Close()
			defer writer.Close()
			if _, err := io.WriteString(writer, "partial"); err != nil {
				t.Fatal(err)
			}
			opts := Options{Stdin: in, Env: EntireEnv{RepoRoot: t.TempDir()}}
			ctx, cancel := context.WithTimeout(t.Context(), 250*time.Millisecond)
			defer cancel()
			done := make(chan error, 1)
			go func() { done <- Run(ctx, opts, []string{cmd.name, cmd.flag, "-"}) }()
			select {
			case err := <-done:
				if !errors.Is(err, context.DeadlineExceeded) {
					t.Fatalf("want deadline error with writer still open, got %v", err)
				}
			case <-time.After(3 * time.Second):
				writer.Close()
				<-done
				t.Fatal("blocked stdin read ignored cancellation")
			}

			// Cancellation must neither close stdin nor leave a read behind that
			// can consume the next command's input.
			if _, err := io.WriteString(writer, "next"); err != nil {
				t.Fatal(err)
			}
			writer.Close()
			if got, err := io.ReadAll(in); err != nil || string(got) != "next" {
				t.Fatalf("stdin after cancellation = %q, %v", got, err)
			}
		})
	}
}

func TestTaskInputCancelledBeforeRead(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	stdin := strings.NewReader("still available")
	for _, path := range []string{"-", filepath.Join(t.TempDir(), "missing")} {
		if _, err := readTaskInput(ctx, path, stdin); !errors.Is(err, context.Canceled) {
			t.Errorf("cancelled task %q returned %v", path, err)
		}
	}
	if stdin.Len() != int(stdin.Size()) {
		t.Fatal("cancelled task consumed stdin")
	}
}

func TestTaskInputInterruptsEmbeddedStream(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		in, writer := net.Pipe() // synchronous in-memory stream
		defer in.Close()
		defer writer.Close()
		ctx, cancel := context.WithCancel(t.Context())
		defer cancel()
		done := make(chan error, 1)
		go func() {
			_, err := readTaskInput(ctx, "-", StdinWithReadDeadline(in, time.Time{}))
			done <- err
		}()
		synctest.Wait() // the reader is blocked, with no bytes available
		cancel()
		if err := <-done; !errors.Is(err, context.Canceled) {
			t.Fatalf("expected cancellation, got %v", err)
		}
		go func() {
			_, err := io.WriteString(writer, "next")
			done <- err
		}()
		var got [4]byte
		if _, err := io.ReadFull(in, got[:]); err != nil || string(got[:]) != "next" {
			t.Fatalf("stream after cancellation = %q, %v", got, err)
		}
		if err := <-done; err != nil {
			t.Fatal(err)
		}
	})
}

func TestTaskInputRestoresCallerDeadline(t *testing.T) {
	repo := t.TempDir()
	for _, cmd := range []struct{ name, flag string }{{"query", "--query-file"}, {"context", "--task-file"}} {
		for _, mode := range []string{"explicit", "borrowed"} {
			t.Run(cmd.name+"/"+mode, func(t *testing.T) {
				synctest.Test(t, func(t *testing.T) {
					in, writer := net.Pipe()
					defer in.Close()
					defer writer.Close()
					due := time.Now().Add(time.Second)
					if err := in.SetReadDeadline(due); err != nil {
						t.Fatal(err)
					}
					opts := Options{Stdin: in, Env: EntireEnv{RepoRoot: repo}}
					if mode == "explicit" {
						opts.Stdin = StdinWithReadDeadline(in, due)
					}
					ctx, cancel := context.WithCancel(t.Context())
					defer cancel()
					done := make(chan error, 1)
					go func() { done <- Run(ctx, opts, []string{cmd.name, cmd.flag, "-"}) }()
					synctest.Wait()
					cancel()
					timer := time.AfterFunc(2*time.Second, func() { writer.Close() })
					defer timer.Stop()
					if err := <-done; !errors.Is(err, context.Canceled) {
						t.Fatalf("expected cancellation, got %v", err)
					}
					if mode == "explicit" && !time.Now().Before(due) {
						t.Fatal("cancellation waited for the caller's deadline")
					}
					// A stale interrupt would fail early. Clearing the deadline
					// would leave the read blocked until the writer closes.
					if _, err := in.Read(make([]byte, 1)); !errors.Is(err, os.ErrDeadlineExceeded) || !time.Now().Equal(due) {
						t.Fatalf("read finished at %v with %v, want timeout at %v", time.Now(), err, due)
					}
				})
			})
		}
	}
}

func TestTaskInputMarkedText(t *testing.T) {
	const text = "  測試📁\r\n"
	for _, input := range []string{"\ufeff" + text, utf16Input(t, unicode.LittleEndian, text), utf16Input(t, unicode.BigEndian, text)} {
		got, err := readTaskInput(t.Context(), "-", iotest.OneByteReader(strings.NewReader(input)))
		if err != nil || got != text {
			t.Errorf("split byte order mark and character reads got %q, %v", got, err)
		}
	}
	for _, input := range []string{
		"\xff\xfe",
		utf16Input(t, unicode.LittleEndian, strings.Repeat("a", maxTaskInputBytes/2)),
		utf16Input(t, unicode.BigEndian, strings.Repeat("界", maxTaskInputBytes/3+1)),
	} {
		if _, err := readTaskInput(t.Context(), "-", strings.NewReader(input)); err == nil {
			t.Errorf("accepted empty or oversized marked input of %d bytes", len(input))
		}
	}
}

func TestExplainStreamsShortUnmarkedInput(t *testing.T) {
	var out bytes.Buffer
	probe := &explainStreamProbe{echoed: &out, head: "\n", tail: "done\n"}
	if err := Run(t.Context(), Options{Stdin: probe, Stdout: &out}, []string{"explain"}); err != nil {
		t.Fatal(err)
	}
	if out.String() != probe.head+probe.tail {
		t.Fatalf("echoed %q", out.String())
	}
}

func TestExplainEchoesOriginalBytes(t *testing.T) {
	dir := t.TempDir()
	for _, tc := range []struct{ name, input, echo string }{
		{"empty", "", ""},
		{"UTF8 BOM", "\xef\xbb\xbfx\n", "\xef\xbb\xbfx\n"},
		{"UTF16 BE", "\xfe\xff\x00x\x00\n", "\xfe\xff\x00x\x00\n"},
		{"UTF16 LE", "\xff\xfex\x00\n\x00", "\xff\xfex\x00\n\x00"},
		{"UTF16 BE unterminated", "\xfe\xff\x00x", "\xfe\xff\x00x\x00\n"},
		{"UTF16 LE unterminated", "\xff\xfex\x00", "\xff\xfex\x00\n\x00"},
		{"UTF16 BE CRLF", "\xfe\xff\x00\r\x00\n", "\xfe\xff\x00\r\x00\n"},
		{"UTF16 LE CRLF", "\xff\xfe\r\x00\n\x00", "\xff\xfe\r\x00\n\x00"},
		// A final 0x0a byte alone does not make the code unit a line feed.
		{"UTF16 BE U+010A", "\xfe\xff\x01\x0a", "\xfe\xff\x01\x0a\x00\n"},
		{"UTF16 LE U+0A01", "\xff\xfe\x01\x0a", "\xff\xfe\x01\x0a\n\x00"},
		{"UTF16 BE BOM only", "\xfe\xff", "\xfe\xff\x00\n"},
		{"UTF16 LE BOM only", "\xff\xfe", "\xff\xfe\n\x00"},
		{"BOM only", "\xef\xbb\xbf", "\xef\xbb\xbf\n"},
		{"CRLF", "x\r\n", "x\r\n"},
		{"unterminated", "x", "x\n"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			write(t, dir, "build.log", tc.input)
			for _, args := range [][]string{
				{"explain"}, {"explain", "--input-file=-"},
				{"explain", "--input-file", filepath.Join(dir, "build.log")},
			} {
				var out bytes.Buffer
				opts := Options{Stdin: iotest.OneByteReader(strings.NewReader(tc.input)), Stdout: &out}
				if err := Run(t.Context(), opts, args); err != nil {
					t.Fatalf("%v: %v", args, err)
				}
				if out.String() != tc.echo {
					t.Errorf("%v echoed %x, want %x", args, out.Bytes(), tc.echo)
				}
			}
		})
	}
}

func TestTaskInputValidation(t *testing.T) {
	for _, spec := range []string{"query --query-file missing.txt", "search --query-file=-"} {
		if err := checkPreflight("dev", spec); err != nil {
			t.Errorf("preflight should only parse %q: %v", spec, err)
		}
	}
	for _, args := range [][]string{
		{"query", "--query", "", "--query-file", "-"},
		{"query", "--query-file", "-", "--query", "other"},
		{"query", "other", "--query-file", "-"},
		{"context", "--task-file", "-", "--task", ""},
		{"context", "--task", "other", "--task-file", "-"},
		{"context", "-task-file=-", "--task", "other"},
		{"context", "--task", "other", "-task-file=-"},
		{"context", "--task-file=-", "-task", "other"},
		{"context", "-task", "other", "--task-file=-"},
		{"context", "--task-file", "-", "other"},
	} {
		stdin := strings.NewReader("must stay unread")
		if err := Run(t.Context(), Options{Stdin: stdin}, args); err == nil || stdin.Len() != int(stdin.Size()) {
			t.Errorf("%q must fail before reading stdin, got %v", args, err)
		}
	}
	repo := t.TempDir()
	opts := Options{Env: EntireEnv{RepoRoot: repo}}
	for cmd, flag := range map[string]string{"query": "--query-file", "context": "--task-file", "explain": "--input-file"} {
		for _, tc := range []struct {
			args []string
			want string
		}{
			{[]string{cmd, flag}, strings.TrimPrefix(flag, "--")},
			// An empty path is refused before the command runs, as every empty path value is.
			{[]string{cmd, flag + "="}, flag + " requires a non-empty value"},
			{[]string{cmd, flag, "-", flag, "-"}, "more than once"},
			{[]string{cmd, flag, "-"}, "stdin"},
		} {
			if err := Run(t.Context(), opts, tc.args); err == nil || !strings.Contains(err.Error(), tc.want) {
				t.Errorf("%q: got %v, want error containing %q", tc.args, err, tc.want)
			}
		}
		args := []string{cmd, flag, filepath.Join(repo, "missing.txt")}
		if err := Run(t.Context(), opts, args); !errors.Is(err, fs.ErrNotExist) {
			t.Errorf("%q: expected a file error, got %v", args, err)
		}
		failure := errors.New("pipe broke")
		broken := opts
		broken.Stdin = io.MultiReader(strings.NewReader("partial"), iotest.ErrReader(failure))
		if err := Run(t.Context(), broken, []string{cmd, flag, "-"}); !errors.Is(err, failure) {
			t.Errorf("%s: expected the pipe error, got %v", cmd, err)
		}
	}
}

func TestContextRejectsDuplicateTaskSourcesBeforeReading(t *testing.T) {
	repo := t.TempDir()
	missing := filepath.Join(repo, "missing.txt")
	for _, prefixes := range [][2]string{{"--", "-"}, {"-", "--"}, {"-", "-"}, {"--", "--"}} {
		for _, tc := range []struct{ flag, first, second string }{
			{"task-file", missing, "-"},
			{"task-file", "-", missing},
			{"task", "first", "second"},
			{"task", "", "second"},
		} {
			first, second := prefixes[0]+tc.flag, prefixes[1]+tc.flag
			for _, args := range [][]string{
				{"context", first, tc.first, second, tc.second},
				{"context", first, tc.first, second + "=" + tc.second},
				{"context", first + "=" + tc.first, second, tc.second},
				{"context", first + "=" + tc.first, second + "=" + tc.second},
			} {
				stdin := strings.NewReader("must stay unread")
				opts := Options{Env: EntireEnv{RepoRoot: repo}, Stdin: stdin}
				err := Run(t.Context(), opts, args)
				if err == nil || !strings.Contains(err.Error(), "more than once") || stdin.Len() != int(stdin.Size()) {
					t.Errorf("%q: expected duplicate error before input, got %v and read %d bytes", args, err, stdin.Size()-int64(stdin.Len()))
				}
			}
		}
	}
}

func TestTaskInputBoundsAndLiteralText(t *testing.T) {
	const literal = "  --help\r\n'quoted' `tick` $()\n"
	for _, value := range []string{literal, strings.Repeat("x", maxTaskInputBytes)} {
		if got, err := readTaskInput(t.Context(), "-", strings.NewReader(value)); err != nil || got != value {
			t.Fatalf("got %d bytes, want %d unchanged: %v", len(got), len(value), err)
		}
	}
	for _, value := range []string{"", " \t\n", strings.Repeat("x", maxTaskInputBytes+1)} {
		if _, err := readTaskInput(t.Context(), "-", strings.NewReader(value)); err == nil {
			t.Errorf("accepted invalid input of length %d", len(value))
		}
	}
}

// A regressed read on the idle terminal cannot observe context cancellation
// in the JSON handlers. Keep the reader in a killable process.
func runWithTerminal(t *testing.T) bool {
	t.Helper()
	const child = "ENTIRE_GRAPH_TEST_TERMINAL_INPUT"
	if os.Getenv(child) == "" {
		if runtime.GOOS != "darwin" && runtime.GOOS != "linux" {
			t.Skip("requires a Unix pseudo-terminal")
		}
		python, err := exec.LookPath("python3")
		if err != nil {
			t.Skipf("pseudo-terminal helper unavailable: %v", err)
		}
		// The controller alone does not support terminal attributes on
		// every system. Give the command the slave and keep its peer open.
		const withTerminal = `
import os, pty, sys
controller, terminal = pty.openpty()
os.dup2(terminal, 0)
os.set_inheritable(controller, True)
os.execv(sys.argv[1], sys.argv[1:])
`
		ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
		defer cancel()
		cmd := exec.CommandContext(ctx, python, "-c", withTerminal, os.Args[0], "-test.run=^"+t.Name()+"$")
		cmd.Env = append(os.Environ(), child+"=1")
		cmd.WaitDelay = time.Second
		if output, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("terminal input: %v (%v)\n%s", err, ctx.Err(), output)
		}
		return false
	}
	return true
}

func TestPipedCommandsRejectTerminalInput(t *testing.T) {
	if !runWithTerminal(t) {
		return
	}
	repo := t.TempDir()
	for _, args := range [][]string{
		{"statusline"}, {"hook", claudeSubagentStartHook}, {"explain"},
		{"query", "--query-file", "-"}, {"context", "--task-file", "-"},
	} {
		var out bytes.Buffer
		opts := Options{Env: EntireEnv{RepoRoot: repo}, Stdin: os.Stdin, Stdout: &out}
		err := Run(t.Context(), opts, args)
		if err == nil || !strings.Contains(err.Error(), "stdin") || out.Len() != 0 {
			t.Errorf("%v: want input instructions and empty stdout, got %v, %q", args, err, out.String())
		}
	}
}

func TestRedirectedStdinIsNotTerminal(t *testing.T) {
	null, err := os.Open(os.DevNull)
	if err != nil {
		t.Fatal(err)
	}
	defer null.Close()
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer r.Close()
	defer w.Close()
	for _, f := range []*os.File{null, r} {
		if isTerminalReader(f) || isTerminal(f) || isTerminalReader(StdinWithReadDeadline(f, time.Time{})) {
			t.Errorf("redirected %s treated as a terminal", f.Name())
		}
	}
}
