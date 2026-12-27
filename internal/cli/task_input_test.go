package cli

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"io/fs"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"testing/iotest"
)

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
			"file":  query(unused, "query", "--query-file", path),
			"stdin": query(strings.NewReader(task), "query", "--query-file=-"),
			"alias": query(nil, "search", "--query-file="+path),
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
	})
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
			{[]string{cmd, flag + "="}, "requires a path"},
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
		if got, err := readTaskInput("-", strings.NewReader(value)); err != nil || got != value {
			t.Fatalf("got %d bytes, want %d unchanged: %v", len(got), len(value), err)
		}
	}
	for _, value := range []string{"", " \t\n", strings.Repeat("x", maxTaskInputBytes+1)} {
		if _, err := readTaskInput("-", strings.NewReader(value)); err == nil {
			t.Errorf("accepted invalid input of length %d", len(value))
		}
	}
}
