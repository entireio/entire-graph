//go:build darwin || linux

// Replay the public CLI against a separately built pre-switch reference.
// Only the reference process ever loads historical code.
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
	"github.com/entireio/entire-graph/internal/gitutil"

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
	Reference                   string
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

// Retain stable ledger labels for the historical and current streams.
const referenceLabel = "unset"
const referenceCommit = "e21ebc2a567b5bdbf66ff766fa90372972312d44"

func run(dir, profile, label string) (stream, stream) {
	opts := []string{"--profile", profile, "--cache-dir", filepath.Join(filepath.Dir(dir), label, profile)}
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

type request struct{ Dir, Profile string }
type answer struct {
	Fresh, Cached stream
	Identity      string
}

// The old host must reject invalid selectors. This also fails closed if a
// current executable is supplied as its own reference.
func serveReference(root string) {
	check(os.Setenv("ENTIRE_GRAPH_NEXT", "invalid-route"))
	guard := command(root, "snapshot", "--format", "ndjson", "--worktree", "--no-cache")
	if guard.Exit == 0 || !strings.Contains(guard.Error, `ENTIRE_GRAPH_NEXT: unknown graph family "invalid-route"`) {
		panic("not the pinned reference host")
	}
	check(os.Setenv("ENTIRE_GRAPH_NEXT", "off"))
	decoder, encoder := json.NewDecoder(os.Stdin), json.NewEncoder(os.Stdout)
	for {
		var req request
		err := decoder.Decode(&req)
		if err == io.EOF {
			return
		}
		check(err)
		a, b := run(req.Dir, req.Profile, referenceLabel)
		check(encoder.Encode(answer{a, b, sem.IdentityRevision()}))
	}
}

// Normalize only the verified revision field on the first wire record.
// The cache replay of each build is still checked at its native identity.
func normalize(s stream, revision string) stream {
	if s.Exit != 0 {
		return s
	}
	first, rest, ok := bytes.Cut(s.Output, []byte("\n"))
	field := func(id string) []byte { return []byte(`"identity_revision":"` + id + `"`) }
	if !ok || bytes.Count(first, field(revision)) != 1 {
		panic("unexpected identity in reference header")
	}
	s.Output = append(append(bytes.Replace(first, field(revision), field(sem.IdentityRevision()), 1), '\n'), rest...)
	return s
}

type reference struct {
	send    *json.Encoder
	receive *json.Decoder
}

func (r reference) read(dir, profile string) (stream, stream) {
	check(r.send.Encode(request{dir, profile}))
	var a answer
	check(r.receive.Decode(&a))
	if a.Identity != "97-af4f5f72a1669219" || a.Identity == sem.IdentityRevision() {
		panic("reference identity is not independent")
	}
	if digest(a.Fresh) != digest(a.Cached) {
		panic("reference cache mismatch")
	}
	return normalize(a.Fresh, a.Identity), normalize(a.Cached, a.Identity)
}

func replay(in input, enc *json.Encoder, ref reference) {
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
	ctx := context.Background()
	check(gitutil.CommitFixture(ctx, dir, ""))
	profiles := []string{"full", "fast", "syntax-only"}
	results := map[string]*result{}
	var edit string

	for _, edited := range []bool{false, true} {
		if edited {
			if edit == "" {
				paths, err := gitutil.ListIndexFiles(ctx, dir)
				check(err)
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
			check(gitutil.CommitFixture(ctx, dir, edit))
		}
		for _, profile := range profiles {
			entry := results[profile]
			if entry == nil {
				entry = &result{Reference: referenceCommit, ID: in.ID, Family: in.Family, Profile: profile, Runs: map[string]observation{}, Cached: map[string]observation{}}
				results[profile] = entry
			}
			a, b := ref.read(dir, profile)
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
				entry.Cached[referenceLabel+"-"+warm] = x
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
		check(os.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "0"))
		if len(os.Args) == 2 && os.Args[1] == "--reference" {
			serveReference(root)
			return 0
		}
		if len(os.Args) != 3 {
			panic("provide pinned reference worker and companion")
		}
		cmd := exec.Command(os.Args[1], "--reference")
		cmd.Env = append(os.Environ(), "ENTIRE_GRAPH_RUST_BINARY="+os.Args[2])
		cmd.Stderr = os.Stderr
		stdin, err := cmd.StdinPipe()
		check(err)
		stdout, err := cmd.StdoutPipe()
		check(err)
		check(cmd.Start())
		defer func() { check(stdin.Close()); check(cmd.Wait()) }()
		ref := reference{json.NewEncoder(stdin), json.NewDecoder(stdout)}
		decoder, encoder := json.NewDecoder(os.Stdin), json.NewEncoder(os.Stdout)
		for {
			var in input
			err := decoder.Decode(&in)
			if err == io.EOF {
				break
			}
			check(err)
			replay(in, encoder, ref)
		}
		return 0
	}, true))
}
