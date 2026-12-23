package sem

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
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
			assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
			const use = "file:dispatch/other/use.go"
			const factory = "Go:dispatch/other/use.go:function:Factory"
			const run = "Python:main.py:function:run"
			expected := []providerEdge{
				{"go", "IMPORTS", use, "external:import:example.org/dispatch", "name_only"},
				{"rust", "IMPORTS", use, "file:dispatch/defaults.go", "import_resolved"},
				{"rust", "CALLS", run, "Python:src/pkg/lib.py:function:read", "import_resolved"},
			}
			if profile == ProfileFull {
				expected = append(expected,
					providerEdge{"go", "CALLS", factory, "external:symbol:example.org/dispatch.NewPrimary", "import_external"},
					providerEdge{"rust", "CALLS", factory, "Go:dispatch/worker.go:function:NewPrimary", "import_resolved"},
					providerEdge{"go", "CALLS", run, "external:symbol:pkg.read", "import_external"},
					providerEdge{"go", "CALLS", run, "external:symbol:src.pkg.read", "import_external"},
				)
			}
			assertRustSnapshotParity(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile}, expected...)
		})
	}
}

type providerEdge struct{ engine, kind, from, to, resolution string }

func barrel(from, to string) providerEdge {
	return providerEdge{"rust", "IMPORTS", "file:" + from, "file:" + to, "import_resolved"}
}

// Pin each intentional engine difference separately. Compare the remaining
// ordered records byte for byte. For divergent fixtures, independently check
// each summary's totals against all records received, including those edges.
func assertRustSnapshotParity(t *testing.T, repo string, opts ProviderSnapshotOptions, changes ...providerEdge) {
	t.Helper()
	export := func(engine string) []byte {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		var b bytes.Buffer
		encode := json.NewEncoder(&b).Encode
		expected := map[providerEdge]bool{}
		external := map[string]bool{}
		if opts.Profile != ProfileSyntaxOnly {
			for _, edge := range changes {
				if edge.engine != engine {
					continue
				}
				expected[edge] = true
				if strings.HasPrefix(edge.to, "external:") {
					external[edge.to] = true
				}
			}
		}
		counts := map[string]int{}
		total := 0
		key := "local/" + filepath.Base(repo) + ":"
		if err := StreamSnapshot(t.Context(), repo, "test", opts, func(record any) error {
			if len(changes) == 0 || opts.Profile == ProfileSyntaxOnly {
				return encode(record)
			}
			switch r := record.(type) {
			case RelationRecord:
				counts[r.Type]++
				total++
				edge := providerEdge{engine, r.Type, strings.TrimPrefix(r.FromID, key), strings.TrimPrefix(r.ToID, key), r.Resolution}
				if expected[edge] {
					delete(expected, edge)
					return nil
				}
			case ExternalRecord:
				if external[r.ID] {
					delete(external, r.ID)
					return nil
				}
			case SnapshotSummary:
				if r.Stats.Relations != total || !maps.Equal(r.Completeness.Relations, counts) {
					t.Errorf("%s totals disagree with the stream: %+v, %v vs %d, %v", engine, r.Stats, r.Completeness.Relations, total, counts)
				}
				// Compare all fields except the two counts checked above.
				r.Stats.Relations = 0
				r.Completeness.Relations = nil
				return encode(r)
			}
			return encode(record)
		}); err != nil {
			t.Fatal(err)
		}
		if len(expected) != 0 || len(external) != 0 {
			t.Errorf("%s missing expected edges %v or endpoints %v", engine, expected, external)
		}
		return b.Bytes()
	}
	want, got := export("go"), export("rust")
	if !bytes.Equal(want, got) {
		i := 0
		for i < min(len(want), len(got)) && want[i] == got[i] {
			i++
		}
		t.Errorf("snapshot byte %d differs\nGo: %s\nRust: %s", i, want[max(0, i-100):min(len(want), i+240)], got[max(0, i-100):min(len(got), i+240)])
	}
}

func assertSnapshotWorkerOrder(t *testing.T, repo string, opts ProviderSnapshotOptions) {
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
}

var rustGoldenMu sync.Mutex

// Pin all records, including evidence, warnings and the summary. Store
// representative streams verbatim for review and digest the rest.
// Only the temporary checkout and Git object IDs vary between runs.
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
	stream := normalizeSnapshotRoot(string(raw), repo)
	if strings.HasPrefix(h.Key, "local/") {
		stream = strings.ReplaceAll(stream, h.Key, "local/fixture")
	}
	for _, id := range []string{h.Commit, h.Tree} {
		if id != "" {
			stream = strings.ReplaceAll(stream, id, "<git-id>")
		}
	}
	var fixture string
	switch t.Name() {
	case "TestRustProviderWorkerOrder/full/head":
		fixture = "provider"
	case "TestRustMixedLanguageWorkerOrder/full":
		fixture = "mixed"
	case "TestVueCorpusWorkerOrder/helpdesk/full":
		fixture = "vue-helpdesk"
	}
	if fixture != "" {
		path := filepath.Join("testdata", "rust-"+fixture+".ndjson.golden")
		if *updateGolden {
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
			i := 0
			for i < min(len(stream), len(want)) && stream[i] == want[i] {
				i++
			}
			line := 1 + strings.Count(stream[:i], "\n")
			start := max(0, i-80)
			t.Fatalf("%s line %d differs at byte offset %d\nwant %q\n got %q", path, line, i,
				want[start:min(len(want), i+160)], stream[start:min(len(stream), i+160)])
		}
		return
	}

	const path = "testdata/rust-streams.golden"
	prefix := t.Name() + "\t" + h.Profile + "\t"
	got := fmt.Sprintf("%s%d\t%x", prefix, strings.Count(stream, "\n"), sha256.Sum256([]byte(stream)))
	rustGoldenMu.Lock()
	defer rustGoldenMu.Unlock()
	data, err := os.ReadFile(path)
	if err != nil && !(*updateGolden && os.IsNotExist(err)) {
		t.Fatal(err)
	}
	lines := strings.Split(strings.TrimSpace(normalizeSnapshotText(string(data))), "\n")
	if *updateGolden {
		lines = slices.DeleteFunc(lines, func(line string) bool { return line == "" || strings.HasPrefix(line, prefix) })
		lines = append(lines, got)
		slices.Sort(lines)
		if err := os.WriteFile(path, []byte(strings.Join(lines, "\n")+"\n"), 0644); err != nil {
			t.Fatal(err)
		}
		return
	}
	if !slices.Contains(lines, got) {
		t.Fatalf("Rust snapshot differs from %s, got %s\n%s", path, got, stream)
	}
}
