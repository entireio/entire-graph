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
	"github.com/entireio/entire-graph/internal/identity"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/testenv"
)

type input struct {
	ID        string
	Family    string
	Source    string
	Files     map[string]string
	Selectors bool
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
	Selectors                   map[string]map[string]any `json:",omitempty"`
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
	// Only the single index-hit progress line is specific to a cache replay.
	var diagnostics strings.Builder
	hits := 0
	for line := range strings.Lines(cached.Stderr) {
		if line == "graph progress phase=cache-hit source=index\n" {
			hits++
			continue
		}
		diagnostics.WriteString(line)
	}
	if hits != 1 {
		panic(fmt.Sprintf("expected one index cache hit, got %d: %s", hits, cached.Stderr))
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

// Selector results are relative to the two streams already observed. Only
// mixed-family fixtures can require a third, separately pinned stream.
func selectorResult(a, b, selected stream) any {
	got, off, all := digest(selected), digest(a), digest(b)
	switch {
	case got == off && got == all:
		return "same"
	case got == off:
		return "unset"
	case got == all:
		return "all"
	default:
		return compare(a, selected)
	}
}

func familyRoutes(languages []string) []string {
	var routes []string
	for line := range strings.Lines(identity.FamilyManifest()) {
		family, names, ok := strings.Cut(strings.TrimSpace(line), "|")
		if !ok {
			continue
		}
		for lang := range strings.SplitSeq(names, ",") {
			if slices.Contains(languages, lang) {
				routes = append(routes, family)
				break
			}
		}
	}
	return routes
}

// A route with no matching input must retain production behavior. Add one
// unrelated declaration to also exercise the mixed link transaction. Run
// both controls on fixtures that distinguish the engines, so a selector
// silently switching all families on cannot pass as a positive control.
func checkUnselected(dir, profile string, routes []string, old stream) {
	for _, probe := range []struct{ route, path, code string }{
		{"python", "route_selected.py", "def unique_probe(): pass"},
		{"go", "route_selected.go", "package probe\nfunc unique_probe() {}"},
		{"rust", "route_selected.rs", "fn unique_probe() {}"},
		{"zig", "route_selected.zig", "fn unique_probe() void {}"},
	} {
		if slices.Contains(routes, probe.route) {
			continue
		}
		snapshot := func(flag string) stream {
			args := []string{"snapshot", "--format", "ndjson", "--profile", profile, "--no-cache"}
			if flag != "" {
				args = append(args, flag)
			}
			return command(dir, args...)
		}
		check(os.Setenv("ENTIRE_GRAPH_NEXT", probe.route))
		if digest(snapshot("")) != digest(old) {
			panic(fmt.Sprintf("%s: %s changed unselected families %v", profile, probe.route, routes))
		}
		path := filepath.Join(dir, probe.path)
		f, err := os.OpenFile(path, os.O_CREATE|os.O_WRONLY|os.O_EXCL, 0600)
		check(err)
		_, err = f.WriteString(probe.code)
		check(err)
		check(f.Close())
		selected := snapshot("--worktree")
		check(os.Unsetenv("ENTIRE_GRAPH_NEXT"))
		baseline := snapshot("--worktree")
		check(os.Remove(path))
		if !slices.Contains(familyRoutes(inspect(baseline).Languages), probe.route) {
			panic(fmt.Sprintf("%s: missing marker %s", profile, probe.path))
		}
		if digest(selected) != digest(baseline) {
			panic(fmt.Sprintf("%s: mixed %s changed unselected families %v", profile, probe.route, routes))
		}
		return
	}
	panic("no independent selector available")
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
	var routes []string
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
			if in.Selectors {
				if !edited && profile == "full" {
					routes = familyRoutes(entry.Languages)
				}
				if digest(a) != digest(c) {
					checkUnselected(dir, profile, routes, a)
				}
				if entry.Selectors == nil {
					entry.Selectors = make(map[string]map[string]any)
				}
				entry.Selectors[fresh] = map[string]any{}
				for _, route := range routes {
					selected, cached := run(dir, profile, route)
					if digest(selected) != digest(cached) {
						panic(fmt.Sprintf("%s %s %s selector differs from cache replay", route, profile, fresh))
					}
					entry.Selectors[fresh][route] = selectorResult(a, c, selected)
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
