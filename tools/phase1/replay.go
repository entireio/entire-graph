//go:build darwin || linux

// Command replay runs isolated public CLI comparisons. Each worker handles
// fixtures serially because ENTIRE_GRAPH_NEXT is a process-wide setting.
package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/cli"
	"github.com/entireio/entire-graph/internal/corpus"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/testenv"
)

type input struct {
	ID     string
	Family string
	Source string
	Files  map[string]string
}
type stream struct {
	Exit          int
	Stderr, Error string
	Output        []byte
}
type pair struct {
	Old, New stream
}
type observation struct {
	Old, New   string
	Difference *pair `json:",omitempty"`
}
type result struct {
	ID, Family, Profile, Edited string
	Languages                   []string
	Failures                    []json.RawMessage `json:",omitempty"`
	Runs                        map[string]observation
	Cached                      map[string]observation
}

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func digest(s stream) string {
	h := sha256.New()
	check(json.NewEncoder(h).Encode([]any{s.Exit, s.Stderr, s.Error}))
	h.Write(s.Output)
	return fmt.Sprintf("%x", h.Sum(nil))
}

func compare(a, b stream) observation {
	x := observation{Old: digest(a), New: digest(b)}
	if x.Old != x.New {
		x.Difference = &pair{a, b}
	}
	return x
}

func git(dir string, args ...string) []byte {
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	data, err := cmd.CombinedOutput()
	if err != nil {
		panic(fmt.Sprintf("git %v: %v: %s", args, err, data))
	}
	return data
}

func command(dir string, args ...string) stream {
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	var out, log bytes.Buffer
	err := cli.Run(ctx, cli.Options{Version: "dev", Env: cli.EnvFromOS(), Stdout: &out, Stderr: &log}, append(args, "--repo", dir))
	check(ctx.Err())
	r := stream{Output: out.Bytes(), Stderr: log.String()}
	if err != nil {
		r.Error = err.Error()
		r.Exit = int(cli.ExitCode(err))
	}
	return r
}

type summary struct {
	Kind      string `json:"record_type"`
	Languages []string
	Failures  []json.RawMessage `json:"partial_failures"`
}

func inspect(s stream) summary {
	var end summary
	if s.Exit != 0 {
		if s.Exit == 1 && len(s.Output) == 0 && strings.HasPrefix(s.Error, "read ignore file ") {
			return end
		}
		panic(fmt.Sprintf("unexpected exit %d: %s %s", s.Exit, s.Stderr, s.Error))
	}
	data, ok := bytes.CutSuffix(s.Output, []byte("\n"))
	split := bytes.LastIndexByte(data, '\n')
	if !ok || split < 0 {
		panic("empty or truncated snapshot")
	}
	check(json.Unmarshal(data[split+1:], &end))
	if end.Kind != "summary" {
		panic("missing summary")
	}
	return end
}

func run(dir, profile, route string) (stream, stream) {
	if route == "unset" {
		check(os.Unsetenv("ENTIRE_GRAPH_NEXT"))
	} else {
		check(os.Setenv("ENTIRE_GRAPH_NEXT", route))
	}
	opts := []string{"--profile", profile, "--cache-dir", filepath.Join(filepath.Dir(dir), route, profile)}
	snapshot := func(flag string) stream {
		return command(dir, append([]string{"snapshot", "--format", "ndjson", flag}, opts...)...)
	}
	fresh := snapshot("--no-cache")
	inspect(fresh)
	index := command(dir, append([]string{"index", "--head", "--format", "json"}, opts...)...)
	if fresh.Exit != 0 && index.Exit == fresh.Exit && index.Error == fresh.Error && len(index.Output) == 0 {
		// Invalid policy files refuse indexing before a cache can exist.
		return fresh, index
	}
	if index.Exit != 0 {
		panic(fmt.Sprintf("index: %d %s %s", index.Exit, index.Error, index.Stderr))
	}
	cached := snapshot("--progress")
	inspect(cached)
	if !strings.Contains(cached.Stderr, "phase=cache-hit source=index") {
		panic("no cache replay: " + cached.Stderr)
	}
	// Only progress telemetry is specific to the cache observation.
	var diagnostics strings.Builder
	for line := range strings.Lines(cached.Stderr) {
		if !strings.Contains(line, "phase=cache-hit source=index") {
			diagnostics.WriteString(line)
		}
	}
	cached.Stderr = diagnostics.String()
	return fresh, cached
}

func filesFor(in input) []corpus.File {
	if in.Source != "" {
		if strings.HasSuffix(in.Source, ".fixture") {
			raw, err := os.ReadFile(in.Source)
			check(err)
			files, err := corpus.Parse(raw)
			check(err)
			return files
		}
		files, err := corpus.ReadDir(in.Source)
		check(err)
		return files
	}
	var files []corpus.File
	for path, code := range in.Files {
		files = append(files, corpus.File{Path: path, Data: []byte(code)})
	}
	return files
}

func replay(in input, enc *json.Encoder) {
	defer func() {
		if err := recover(); err != nil {
			panic(fmt.Sprintf("%s: %v", in.ID, err))
		}
	}()
	root, err := os.MkdirTemp("", "case-")
	check(err)
	defer os.RemoveAll(root)
	dir := filepath.Join(root, "fixture")
	files := filesFor(in)
	check(corpus.WriteDir(dir, files))
	git(dir, "init", "--template=", "-q", "-b", "main", ".")
	git(dir, "add", "-A")
	git(dir, "commit", "-q", "--allow-empty", "-m", "fixture")
	profiles := []string{"full", "fast", "syntax-only"}
	results := map[string]*result{}
	var edit string
	for _, edited := range []bool{false, true} {
		if edited {
			if edit == "" {
				paths := strings.Split(string(git(dir, "ls-files", "-z")), "\x00")
				for _, p := range paths {
					if p != "" {
						edit = p
						if p != ".graphignore" {
							break
						}
					}
				}
			}
			if edit == "" {
				panic("no tracked file to edit")
			}
			file, err := os.OpenFile(filepath.Join(dir, edit), os.O_WRONLY|os.O_APPEND, 0)
			check(err)
			_, err = file.WriteString("\n")
			check(err)
			check(file.Close())
			git(dir, "--literal-pathspecs", "commit", "-qm", "edit", "--", edit)
		}
		for _, profile := range profiles {
			entry := results[profile]
			if entry == nil {
				entry = &result{ID: in.ID, Family: in.Family, Profile: profile, Runs: map[string]observation{}, Cached: map[string]observation{}}
				results[profile] = entry
			}
			a, b := run(dir, profile, "unset")
			c, d := run(dir, profile, "all")
			fresh, warm := "fresh", "warm"
			if edited {
				fresh, warm = "edit_fresh", "edit"
				entry.Edited = edit
			} else {
				entry.Languages = inspect(a).Languages
				entry.Failures = inspect(a).Failures
				for _, lang := range inspect(c).Languages {
					if !slices.Contains(entry.Languages, lang) {
						entry.Languages = append(entry.Languages, lang)
					}
				}
				if edit == "" && a.Exit == 0 {
					for line := range bytes.Lines(a.Output) {
						var row struct {
							Kind           string `json:"record_type"`
							Path, Language string
						}
						check(json.Unmarshal(line, &row))
						if row.Kind == "file" && row.Language != "" && slices.ContainsFunc(files, func(f corpus.File) bool { return f.Path == row.Path }) {
							edit = row.Path
							break
						}
					}
				}
			}
			entry.Runs[fresh] = compare(a, c)
			entry.Runs[warm] = compare(b, d)
			if x := compare(a, b); x.Difference != nil {
				entry.Cached["unset-"+warm] = x
			}
			if x := compare(c, d); x.Difference != nil {
				entry.Cached["all-"+warm] = x
			}
			if edited {
				check(enc.Encode(entry))
			}
		}
	}
}

func main() {
	check(os.Setenv("ENTIRE_GRAPH_TEST_PIN", "1"))
	sem.SetCompanionDigestForTest(testenv.CompanionDigest)
	sem.SetBuildVersion("dev")
	os.Exit(testenv.Run(func() int {
		if testenv.CompanionDigest(os.Getenv("ENTIRE_GRAPH_RUST_BINARY")) == nil {
			panic("set ENTIRE_GRAPH_RUST_BINARY to an absolute path")
		}
		root, err := os.MkdirTemp("", "replay-")
		check(err)
		defer os.RemoveAll(root)
		check(os.Setenv("ENTIRE_PLUGIN_DATA_DIR", root))
		check(os.Setenv("ENTIRE_GRAPH_ENGINE", "rust"))
		check(os.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "0"))
		check(os.Setenv("ENTIRE_GRAPH_NEXT", "invalid-route"))
		guard := command(root, "snapshot", "--format", "ndjson", "--worktree", "--no-cache")
		if guard.Exit == 0 || !strings.Contains(guard.Error, `ENTIRE_GRAPH_NEXT: unknown graph family "invalid-route"`) {
			panic("inactive route selection: " + guard.Error)
		}
		decoder, encoder := json.NewDecoder(os.Stdin), json.NewEncoder(os.Stdout)
		for {
			var in input
			err := decoder.Decode(&in)
			if err == io.EOF {
				break
			}
			check(err)
			replay(in, encoder)
		}
		return 0
	}, true))
}
