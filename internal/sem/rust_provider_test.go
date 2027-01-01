package sem

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"
)

// Exercise the production host and its companion directly, avoiding all
// cache reads. Compare progress at the same boundaries as the record stream.
// Wall clocks and host memory usage naturally differ between runs.
func TestRustProviderWorkerOrder(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := writeProviderParallelFixture(t)
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Provider Test")
	git(t, repo, "config", "user.email", "provider@example.invalid")
	// The receiver type lives in a.go. Syntax-only must not resolve this container.
	writeFile(t, repo, "method.go", "package sample\n\nfunc (t Thing) Label() string { return t.Value }\n")
	writeFile(t, repo, "go.mod", "module example.org/app\n")
	writeFile(t, repo, "api/run.go", "package api\n\nimport \"example.org/app/lib\"\n\nfunc Run() { lib.Helper() }\n")
	writeFile(t, repo, "lib/helper.go", "package lib\n\nfunc Helper() {}\n")
	writeFile(t, repo, "commands/run.json", `{"function":"Run"}`)
	writeFile(t, repo, "package.json", `{"name":"provider","version":"1.0.0","imports":{"#math":"./math.ts"}}`)
	writeFile(t, repo, "tsconfig.json", `{"extends":"./base.json"}`)
	writeFile(t, repo, "base.json", `{"compilerOptions":{"paths":{"@app/*":["./*"]}}}`)
	writeFile(t, repo, "math.ts", "export function plus(x: number) { return x + 1 }\n")
	writeFile(t, repo, "main.ts", "import { Model } from '@app/model'\nimport { plus } from '#math'\nexport function run() { return plus(new Model().value()) }\n")
	writeFile(t, repo, "model.h", "struct Model { int value; };\n")
	writeFile(t, repo, "model.ts", "export class Model { value() { return 1 } }\n")
	git(t, repo, "add", "-A")
	git(t, repo, "commit", "-qm", "fixture")
	writeFile(t, repo, "package.json", `{"name":"provider","version":"2.0.0"}`)
	writeFile(t, repo, "api/run.go", "package api\n\nfunc LocalChange() {}\n")
	writeFile(t, repo, "new.py", "def worktree_only():\n    return 2\n")
	policy := t.TempDir()
	writeFile(t, policy, "ignore", "api/**\nlib/**\n")
	writeFile(t, policy, "include", "api/run.go\n")

	type trace struct {
		phase                           BuildPhase
		total, done, symbols, relations int
	}
	run := func(t *testing.T, workers int, opts ProviderSnapshotOptions) ([]byte, []trace, []string) {
		t.Helper()
		var buf bytes.Buffer
		var progress []trace
		var versions []string
		opts.ProjectVersion = func(v string) { versions = append(versions, v) }
		opts.Progress = func(e ProgressEvent) {
			progress = append(progress, trace{e.Phase, e.FilesTotal, e.FilesDone, e.Symbols, e.Relations})
		}
		if err := streamSnapshotWithWorkerCount(t.Context(), repo, "test", opts, workers, json.NewEncoder(&buf).Encode); err != nil {
			t.Fatalf("%d workers: %v", workers, err)
		}
		return buf.Bytes(), progress, versions
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		for _, tc := range []struct {
			name string
			opts ProviderSnapshotOptions
		}{
			{"head", ProviderSnapshotOptions{MaxFiles: -1, MaxParseBytes: -1}},
			{"worktree", ProviderSnapshotOptions{Worktree: true, MaxParseBytes: 512}},
			{"file-limit", ProviderSnapshotOptions{MaxFiles: 3}},
			{"selective", ProviderSnapshotOptions{OnlyFiles: []string{"api/run.go", "lib/helper.go"}}},
			{"selective-js", ProviderSnapshotOptions{OnlyFiles: []string{"main.ts", "math.ts", "model.ts"}}},
			{"empty", ProviderSnapshotOptions{OnlyFiles: []string{"missing.go"}}},
			{"policy", ProviderSnapshotOptions{IgnoreFiles: []string{filepath.Join(policy, "ignore")}, IncludeFiles: []string{filepath.Join(policy, "include")}}},
		} {
			t.Run(string(profile)+"/"+tc.name, func(t *testing.T) {
				opts := tc.opts
				opts.Profile = profile
				want, wp, wv := run(t, 1, opts)
				checkRustStreamGolden(t, repo, want)
				got, gp, gv := run(t, 4, opts)
				if !bytes.Equal(want, got) {
					i := 0
					for i < min(len(got), len(want)) && got[i] == want[i] {
						i++
					}
					t.Errorf("snapshot byte %d differs\nserial: %s\nparallel: %s", i, want[max(0, i-60):min(len(want), i+170)], got[max(0, i-60):min(len(got), i+170)])
				}
				if !slices.Equal(wp, gp) {
					t.Errorf("progress differs: serial %v, parallel %v", wp, gp)
				}
				version := "1.0.0"
				if opts.Worktree {
					version = "2.0.0"
				}
				if !slices.Equal(wv, gv) || !slices.Equal(wv, []string{version}) {
					t.Errorf("project version: serial %q, parallel %q, want %q", wv, gv, version)
				}
			})
		}
	}
}

// A cancelled request and a failing sink must both stop a running worker,
// preserve the original error and suppress the success summary.
func TestRustProviderStopsEarly(t *testing.T) {
	repo := writeProviderParallelFixture(t)
	sinkErr := errors.New("stop consuming")
	for _, at := range []string{"file", "parse", "relation", "sink"} {
		t.Run(at, func(t *testing.T) {
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, Progress: func(e ProgressEvent) {
				if at == "parse" && e.Phase == BuildPhaseParse && e.FilesDone == e.FilesTotal {
					cancel()
				}
			}}
			err := StreamSnapshot(ctx, repo, "test", opts, func(record any) error {
				switch record.(type) {
				case FileRecord:
					if at == "file" {
						cancel()
					}
				case RelationRecord:
					if at == "relation" {
						cancel()
					}
					if at == "sink" {
						return sinkErr
					}
				case SnapshotSummary:
					t.Error("unexpected success summary")
				}
				return nil
			})
			want := context.Canceled
			if at == "sink" {
				want = sinkErr
			}
			if !errors.Is(err, want) {
				t.Fatalf("got %v, want %v", err, want)
			}
		})
	}
}

// Pin the different Markdown section boundaries for Rust and the Go fallback.
func TestMarkdownEngineSections(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Guide.md", "# First\n~~~~go\n# hidden\n~~~\n~~~~\n- ~~~js\n  # hidden\n# Visible\n~~~\n# Last\n")
	for _, engine := range []string{"", "rust", "go"} {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			want := []string{"First:1-1", "Visible:8-8", "Last:10-10"}
			tier := "inventory-only"
			if engine != "go" {
				want = []string{"First:1-7", "Visible:8-10"}
				tier = "semantic"
			}
			for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
				snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
				if err != nil {
					t.Fatal(err)
				}
				var got []string
				for _, symbol := range snap.Symbols {
					if symbol.Kind == "section" {
						got = append(got, fmt.Sprintf("%s:%d-%d", symbol.Name, symbol.StartLine, symbol.EndLine))
					}
				}
				if !slices.Equal(got, want) || snap.Header.LanguageTiers["Markdown"] != tier {
					t.Fatalf("%s: got sections %v tiers %v, want %v %s", profile, got, snap.Header.LanguageTiers, want, tier)
				}
			}
		})
	}
}

// Exercise the public wire stream including ordering, diagnostics, and
// relation evidence. TestRustChangeParserGolden covers the raw diff parser.
func TestRustMixedLanguageWorkerOrder(t *testing.T) {
	repo := t.TempDir()
	writeGoDispatchFixture(t, repo)
	writeGoInterfaceIdentityFixture(t, repo)
	for path, source := range map[string]string{
		"Lib/genericpath.py": "def isdir(path):\n    return False\n",
		"Lib/shutil.py":      "import os\ndef copy2(src, dst):\n    if os.path.isdir(dst):\n        return dst\n    return src\n",
		"Json.fs":            "module Json\nlet serialize (x: int) = x + 1\n",
		"Use.fs":             "module Use\nopen Json\nlet run (x: int) = Json.serialize(x)\n",

		"Guide.md":        "# First\n~~~~go\n# hidden\n~~~\n~~~~\n- ~~~js\n  # hidden\n# Visible\n~~~\n# Last\n",
		"client.go":       "package api\nfunc first() {}; func query() { graphql.NewRequest(\"query Read { item }\") }\n",
		"a.go":            "package api\nfunc Left(n int) int { return Right(n) }\n",
		"b.go":            "package api\nfunc Right(n int) int { return Left(n) }\n",
		"src/pkg/lib.py":  "def read():\n    return 10\n",
		"main.py":         "try:\n    from pkg import lib\nexcept ImportError:\n    from src.pkg import lib\n@wrap(1)\ndef run():\n    lib.CACHE.clear()\n    return lib.read()\n",
		"view.rs":         "struct View;\nimpl View { fn get(&self) -> &[u8] { &[] } }\nfn use_view(name: View) { let name = name.get(); }\n",
		"template.py":     "def greet(name):\n    return t'Hello {name}'\n",
		"header.hpp":      "_LIBCPP_BEGIN_NAMESPACE_STD\ntemplate<class T>\n_LIBCPP_HIDE_FROM_ABI T copy(T x) { return x; }\n_LIBCPP_END_NAMESPACE_STD\n",
		"db.sql":          "SELECT * FROM things qualify LIMIT 1;\n",
		"Page.vue":        "<template><p id='valid' data-id='no' :id='dynamic'/></template>\n<script setup lang='ts'>\nimport { read, type Item } from './util'\ndefineProps<{data: Item}>()\nread()\nemit('ready')\n</script>\n",
		"util.ts":         "export interface Item { id: string }\nexport function read(): Item { return {id: 'a'} }\n",
		"Scope.vue":       "<script lang='ts'>\nnamespace Utils { export function parse() {} }\nexport function run() { Utils.parse(); }\n</script>\n",
		"unsupported.vue": "<template><span id='kept'/></template><script lang='coffee'>x = 1</script>\n",
		"broken.vue":      "<script>function broken( {</script>\n",
		"malformed.py":    "def broken(:\n    return 1\n",
	} {
		writeFile(t, repo, path, source)
	}
	writeParserResolutionFixtures(t, repo)
	writeCockroachFixtures(t, repo)
	for i, sql := range malformedCockroachStatements() {
		writeFile(t, repo, fmt.Sprintf("malformed_%d.sql", i), sql)
	}
	for i, sql := range unrelatedCockroachStatements() {
		writeFile(t, repo, fmt.Sprintf("unrelated_%d.sql", i), sql)
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			stream := assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
			assertRustMainDeclarations(t, profile, stream)
		})
	}
}

// Pin the package variables and embedding edges in their original order
// in every applicable Rust profile, including those with digest fixtures.
func assertRustMainDeclarations(t *testing.T, profile Profile, stream []byte) {
	t.Helper()
	var header struct {
		Key string `json:"repo_key"`
	}
	if err := json.Unmarshal(bytes.SplitN(stream, []byte("\n"), 2)[0], &header); err != nil || header.Key == "" {
		t.Fatal("missing repository key")
	}
	extra, err := os.ReadFile("testdata/rust-declarations.ndjson")
	if err != nil {
		t.Fatal(err)
	}
	extra = bytes.ReplaceAll(extra, []byte("<repo>:"), []byte(header.Key+":"))
	extra = bytes.ReplaceAll(extra, []byte("\r\n"), []byte("\n"))
	for line := range bytes.Lines(extra) {
		var record struct {
			Type string `json:"type"`
		}
		if err := json.Unmarshal(line, &record); err != nil {
			t.Fatal(err)
		}
		if profile != ProfileFull && (record.Type == "EXTENDS" || record.Type == "INHERITS") {
			continue
		}
		_, rest, found := bytes.Cut(stream, line)
		if !found {
			t.Fatalf("missing or out of order Rust declaration record: %s", line)
		}
		stream = rest
	}
}

func assertSnapshotWorkerOrder(t *testing.T, repo string, opts ProviderSnapshotOptions) []byte {
	t.Helper()
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	export := func(workers int) []byte {
		var b bytes.Buffer
		if err := streamSnapshotWithWorkerCount(t.Context(), repo, "test", opts, workers, json.NewEncoder(&b).Encode); err != nil {
			t.Fatal(err)
		}
		return b.Bytes()
	}
	want, got := export(1), export(4)
	checkRustStreamGolden(t, repo, want)
	if !bytes.Equal(want, got) {
		i := 0
		for i < min(len(want), len(got)) && want[i] == got[i] {
			i++
		}
		t.Errorf("snapshot byte %d differs\nserial: %s\nparallel: %s", i, want[max(0, i-100):min(len(want), i+240)], got[max(0, i-100):min(len(got), i+240)])
	}
	return want
}

// Pin all records, including evidence, warnings and the summary. Each
// worker-order test and profile has its own expectation under streamsDir;
// three representative streams also keep their record order verbatim.
// Neither form keeps the header fields that are not output of the fixture,
// the identity revision among them, and both replace the commit and tree with
// a placeholder. Only the temporary checkout and Git object IDs vary between
// runs.
func checkRustStreamGolden(t *testing.T, repo string, raw []byte) {
	t.Helper()
	header, _, _ := bytes.Cut(raw, []byte("\n"))
	var h struct {
		Key                   string `json:"repo_key"`
		Commit, Tree, Profile string
	}
	if err := json.Unmarshal(header, &h); err != nil {
		t.Fatal(err)
	}
	// Require the live revision even when regenerating streams.
	const key = `"identity_revision":"`
	live := key + IdentityRevision() + `"`
	if bytes.Count(header, []byte(key)) != 1 || !bytes.Contains(header, []byte(live)) {
		t.Fatalf("expected identity revision %s in %s", IdentityRevision(), header)
	}
	stream := normalizeSnapshotRoot(string(raw), repo)
	if strings.HasPrefix(h.Key, "local/") {
		stream = strings.ReplaceAll(stream, h.Key, "local/fixture")
	}
	for _, id := range []string{h.Commit, h.Tree} {
		if id != "" {
			stream = strings.ReplaceAll(stream, id, "<git-id>")
		}
	}
	if path, ok := representativeStreams[t.Name()]; ok {
		recordStreamExpectation(path)
		header, records, _ := strings.Cut(stream, "\n")
		stream = streamExpectationHeader(t, header) + "\n" + records
		if *updateGolden || *updateStreams {
			if err := os.WriteFile(path, []byte(stream), 0644); err != nil {
				t.Fatal(err)
			}
			return
		}
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		want := normalizeSnapshotText(string(data))
		if stream != want {
			regenerate := fmt.Sprintf("go test ./internal/sem -run '%s' -update-streams", streamRunPattern(t.Name()))
			if missing, extra := streamRecordDelta(want, stream); len(missing)+len(extra) > 0 {
				t.Fatalf("fixture %s differs from %s; review, then record it with:\n\t%s\n\n%s", t.Name(), path, regenerate, streamRecordDiff(want, stream))
			}
			i := 0
			for i < min(len(stream), len(want)) && stream[i] == want[i] {
				i++
			}
			line := 1 + strings.Count(stream[:i], "\n")
			t.Fatalf("fixture %s has the records of %s in another order from line %d; review, then record it with:\n\t%s", t.Name(), path, line, regenerate)
		}
		return
	}

	checkStreamExpectation(t, h.Profile, stream)
}

// The child is this cgo test executable. On Windows it needs the build
// toolchain DLLs on PATH. The distributed companion remains self-contained.
func providerProbeEnv(env []string, mode string) []string {
	if runtime.GOOS == "windows" {
		env = append(env, "PATH="+os.Getenv("PATH"))
	}
	return append(env, mode)
}

// The child finishes a header, then either starts a frame or closes the
// stream. Keep stdin open until the parent terminates the child.
func TestRustProviderInterruptedStream(t *testing.T) {
	const mode = "GRAPH_TEST_INTERRUPTED_STREAM"
	if child := os.Getenv(mode); child != "" {
		header := "[2,0]\n"
		if child == "partial" {
			header += "{"
		}
		fmt.Fprint(os.Stdout, header)
		switch child {
		case "clean":
			os.Exit(0)
		case "closed":
			os.Stdout.Close()
		}
		_, _ = io.Copy(io.Discard, os.Stdin)
		os.Exit(0)
	}
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"killed", "partial", "clean", "closed"} {
		t.Run(name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			cmd := rustCommand(ctx, binary, "-test.run=^TestRustProviderInterruptedStream$")
			cmd.Raw.Env = providerProbeEnv(cmd.Raw.Env, mode+"="+name)
			in, err := cmd.Raw.StdinPipe()
			if err != nil {
				t.Fatal(err)
			}
			defer in.Close()
			out, err := cmd.Raw.StdoutPipe()
			if err != nil {
				t.Fatal(err)
			}
			if err := cmd.Start(); err != nil {
				t.Fatal(err)
			}
			p := &rustProvider{cmd: cmd, decoder: json.NewDecoder(out)}
			defer p.close()
			if err := p.files(ctx, nil); err != nil {
				t.Fatal(err)
			}
			killed := name == "killed" || name == "partial"
			if killed {
				if err := cmd.Raw.Process.Kill(); err != nil {
					t.Fatal(err)
				}
			}
			_, err = p.relations(ctx, nil)
			if !killed {
				if !errors.Is(err, io.EOF) {
					t.Fatalf("expected original EOF, got %v", err)
				}
				return
			}
			var exit *exec.ExitError
			if !errors.As(err, &exit) || !strings.Contains(err.Error(), exit.Error()) {
				t.Fatalf("missing child exit status: %v", err)
			}
			if runtime.GOOS != "windows" && !strings.Contains(err.Error(), os.Kill.String()) {
				t.Fatalf("missing termination signal: %v", err)
			}
		})
	}
}

// Synchronize on stdout after closing stdin so even a small request fails
// on its first write. Exercise both owners of the child wait.
func TestRustProviderInterruptedInput(t *testing.T) {
	const mode = "GRAPH_TEST_INTERRUPTED_INPUT"
	if os.Getenv(mode) != "" {
		if err := os.Stdin.Close(); err != nil {
			os.Exit(1)
		}
		fmt.Fprint(os.Stdout, "!")
		os.Exit(42)
	}
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"direct", "checkpoints"} {
		t.Run(name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			cmd := rustCommand(ctx, binary, "-test.run=^TestRustProviderInterruptedInput$")
			cmd.Raw.Env = providerProbeEnv(cmd.Raw.Env, mode+"=1")
			in, err := cmd.Raw.StdinPipe()
			if err != nil {
				t.Fatal(err)
			}
			out, err := cmd.Raw.StdoutPipe()
			if err != nil {
				t.Fatal(err)
			}
			if err := cmd.Start(); err != nil {
				t.Fatal(err)
			}
			p := &rustProvider{cmd: cmd, decoder: json.NewDecoder(out)}
			defer p.close()
			var ready [1]byte
			if _, err := io.ReadFull(out, ready[:]); err != nil || ready[0] != '!' {
				t.Fatalf("child did not close stdin: %v", err)
			}
			if name == "checkpoints" {
				p.extraction = &indexExtraction{partial: &partialIndex{}}
			}
			err = p.sendRequest(ctx, in, sourceContext{}, profileSpec{name: ProfileSyntaxOnly}, defaultMaxParseBytes, 1)
			var exit *exec.ExitError
			if !errors.As(err, &exit) || exit.ExitCode() != 42 {
				t.Fatalf("expected child exit status 42, got %v", err)
			}
		})
	}
}
