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
			opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
			if profile == ProfileSyntaxOnly {
				assertRustSnapshotParity(t, repo, opts)
				return
			}
			run := func(engine string) []byte {
				return checkMainNestedCalls(t, repo, profile, engine, snapshotParityStream(t, repo, opts, engine))
			}
			compareSnapshotStreams(t, run("go"), run("rust"))
		})
	}
}

// Go scans nested definitions as part of their enclosing Python functions.
// Check the exact extra records in the Go stream and their absence in Rust.
// The shared records, including the actual inner calls, retain wire parity.
func checkMainNestedCalls(t *testing.T, repo string, profile Profile, engine string, stream []byte) []byte {
	t.Helper()
	prefix := "local/" + filepath.Base(repo) + ":Python:"
	notices := prefix + "notifications.py:"
	constructor := func(from, class string, start, end int) RelationRecord {
		r := RelationRecord{
			RecordType: "relation", FromID: notices + from, ToID: notices + "class:" + class, Type: "CONSTRUCTS",
			Confidence: 0.92, Reason: "direct call expression resolved to same-file symbol",
			RelationScope: "file", Resolution: "exact", TargetKind: "symbol", WarningCodes: []string{},
		}
		if profile == ProfileFull {
			r.Evidence = []Evidence{{Kind: "call_site", FilePath: "notifications.py", StartLine: start, EndLine: end, Detail: class}}
		}
		return r
	}
	extras := []RelationRecord{
		constructor("function:outer", "Mailer", 74, 81),
		constructor("method:Captured.invoke", "Other", 96, 100),
		constructor("method:Separate.notify", "Other", 105, 108),
	}
	if profile == ProfileFull {
		extras = append([]RelationRecord{{
			RecordType: "relation", FromID: prefix + "nested.py:function:outer", ToID: prefix + "main.py:function:run", Type: "CALLS",
			Confidence: 0.68, Reason: "direct call expression matched globally unique symbol name",
			RelationScope: "workspace", Resolution: "name_only", TargetKind: "symbol", WarningCodes: []string{},
			Evidence: []Evidence{{Kind: "call_site", FilePath: "nested.py", StartLine: 1, EndLine: 11, Detail: "run"}},
		}}, extras...)
	}
	var rest bytes.Buffer
	counts := map[string]int{}
	total, matched := 0, 0
	summarySeen := false
	for line := range bytes.Lines(stream) {
		var row struct {
			RecordType string `json:"record_type"`
			FromID     string `json:"from_id"`
			Type       string `json:"type"`
		}
		if err := json.Unmarshal(line, &row); err != nil {
			t.Fatal(err)
		}
		switch row.RecordType {
		case "relation":
			counts[row.Type]++
			total++
			index := slices.IndexFunc(extras, func(extra RelationRecord) bool { return row.Type == extra.Type && row.FromID == extra.FromID })
			if index >= 0 {
				want, err := json.Marshal(extras[index])
				if err != nil {
					t.Fatal(err)
				}
				if engine != "go" || index != matched || !bytes.Equal(bytes.TrimSuffix(line, []byte("\n")), want) {
					t.Fatalf("%s: unexpected enclosing call %s", engine, line)
				}
				matched++
				continue
			}
		case "summary":
			var summary SnapshotSummary
			if err := json.Unmarshal(line, &summary); err != nil {
				t.Fatal(err)
			}
			if summarySeen || summary.Stats.Relations != total || !maps.Equal(summary.Completeness.Relations, counts) {
				t.Fatalf("%s: inconsistent summary for %d relations: %s", engine, total, line)
			}
			summarySeen = true
			// Only adjust counts for records already matched byte for byte.
			if engine == "go" {
				for _, extra := range extras[:matched] {
					summary.Stats.Relations--
					summary.Completeness.Relations[extra.Type]--
				}
				if err := json.NewEncoder(&rest).Encode(summary); err != nil {
					t.Fatal(err)
				}
				continue
			}
		}
		rest.Write(line)
	}
	if !summarySeen || engine == "go" && matched != len(extras) {
		t.Fatalf("%s: matched %d of %d enclosing calls, summary present %t", engine, matched, len(extras), summarySeen)
	}
	return rest.Bytes()
}

func snapshotParityStream(t *testing.T, repo string, opts ProviderSnapshotOptions, engine string) []byte {
	t.Helper()
	t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
	var b bytes.Buffer
	if err := StreamSnapshot(t.Context(), repo, "test", opts, json.NewEncoder(&b).Encode); err != nil {
		t.Fatal(err)
	}
	return b.Bytes()
}

func assertRustSnapshotParity(t *testing.T, repo string, opts ProviderSnapshotOptions) {
	t.Helper()
	compareSnapshotStreams(t, snapshotParityStream(t, repo, opts, "go"), snapshotParityStream(t, repo, opts, "rust"))
}

func compareSnapshotStreams(t *testing.T, want, got []byte) {
	t.Helper()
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
