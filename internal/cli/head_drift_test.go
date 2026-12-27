package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// newHeadDriftRepo commits a.go (Alpha calls Beta), c.go (Gamma) and
// sub/d.go (Delta), then edits a.go in the working tree only.
func newHeadDriftRepo(t *testing.T) string {
	t.Helper()
	repo := newRiskScopeRepo(t, map[string]string{
		"go.mod":   "module example.com/drift\n\ngo 1.22\n",
		"a.go":     "package drift\n\nfunc Alpha() int { return Beta() }\n\nfunc Beta() int { return 1 }\n",
		"c.go":     "package drift\n\nfunc Gamma() int { return 2 }\n",
		"sub/d.go": "package sub\n\nfunc Delta() int { return 3 }\n",
	})
	write(t, repo, "a.go", "package drift\n\nfunc Alpha() int { return Beta() + 40 }\n\nfunc Beta() int { return 7 }\n")
	return repo
}

func runHeadDriftCLI(t *testing.T, repo, stdin string, args ...string) string {
	t.Helper()
	var stdout, stderr bytes.Buffer
	err := Run(t.Context(), Options{
		Version: "test",
		Env:     EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
		Stdin:   strings.NewReader(stdin),
		Stdout:  &stdout,
		Stderr:  &stderr,
	}, args)
	if err != nil {
		t.Fatalf("%v: %v\nstdout:\n%s\nstderr:\n%s", args, err, stdout.String(), stderr.String())
	}
	return stdout.String()
}

func headDriftLine(path string) string {
	return "- warning " + sem.HeadWorktreeDiffersCode + ": " + path + " ("
}

// headDriftJSONPaths returns the file paths of the drift warnings in a JSON
// answer's top-level warnings.
func headDriftJSONPaths(t *testing.T, out string) []string {
	t.Helper()
	var payload struct {
		Warnings []sem.ProviderWarning `json:"warnings"`
	}
	if err := json.Unmarshal([]byte(strings.TrimSpace(out)), &payload); err != nil {
		t.Fatalf("decode %q: %v", out, err)
	}
	var paths []string
	for _, warning := range payload.Warnings {
		if warning.Code != sem.HeadWorktreeDiffersCode {
			continue
		}
		if warning.EffectScope != sem.EffectScopeFile || warning.EffectOnCompleteness == "" {
			t.Errorf("drift warning %+v lacks its scope or effect", warning)
		}
		paths = append(paths, warning.FilePath)
	}
	return paths
}

func TestHeadAnswerNamesFilesThatDifferInTheWorkingTree(t *testing.T) {
	repo := newHeadDriftRepo(t)
	const buildOutput = "./a.go:3:1: undefined: Alpha\n"
	for _, tc := range []struct {
		name  string
		stdin string
		args  []string
	}{
		{name: "query", args: []string{"query", "--head", "--format", "agent", "--query", "Alpha returns Beta"}},
		{name: "query text", args: []string{"query", "--head", "--format", "text", "--query", "Alpha returns Beta"}},
		{name: "def", args: []string{"def", "--head", "Alpha"}},
		{name: "neighbors", args: []string{"neighbors", "--head", "--format", "agent", "--symbol", "Alpha", "--direction", "out"}},
		{name: "impact", args: []string{"impact", "--head", "--symbol", "Beta"}},
		{name: "explain", stdin: buildOutput, args: []string{"explain", "--head", "--no-echo"}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			out := runHeadDriftCLI(t, repo, tc.stdin, tc.args...)
			if strings.Count(out, headDriftLine("a.go")) != 1 {
				t.Fatalf("--head answer does not name a.go as changed once:\n%s", out)
			}
			for _, clean := range []string{"c.go", "sub/d.go"} {
				if strings.Contains(out, headDriftLine(clean)) {
					t.Fatalf("drift notice names %s, which the answer did not use or which is unchanged:\n%s", clean, out)
				}
			}
		})
	}
}

func TestHeadAnswerJSONCarriesDriftWarnings(t *testing.T) {
	repo := newHeadDriftRepo(t)
	for _, args := range [][]string{
		{"query", "--head", "--format", "json", "--query", "Alpha returns Beta"},
		{"def", "--head", "--format", "json", "Alpha"},
		{"neighbors", "--head", "--format", "json", "--symbol", "Alpha", "--direction", "out"},
		{"impact", "--head", "--format", "json", "--symbol", "Beta"},
	} {
		t.Run(args[0], func(t *testing.T) {
			if got := headDriftJSONPaths(t, runHeadDriftCLI(t, repo, "", args...)); !slices.Equal(got, []string{"a.go"}) {
				t.Fatalf("drift warnings = %q, want [a.go]", got)
			}
		})
	}
}

// Controls: an unchanged file, and the working-tree default, carry no notice.
func TestHeadDriftNoticeOnlyWhenTheAnsweredFileDiffers(t *testing.T) {
	repo := newHeadDriftRepo(t)
	for _, args := range [][]string{
		{"def", "--head", "Gamma"},
		{"def", "Alpha"},
		{"neighbors", "--format", "agent", "--symbol", "Alpha", "--direction", "out"},
		{"query", "--format", "agent", "--query", "Alpha returns Beta"},
	} {
		t.Run(strings.Join(args, " "), func(t *testing.T) {
			if out := runHeadDriftCLI(t, repo, "", args...); strings.Contains(out, sem.HeadWorktreeDiffersCode) {
				t.Fatalf("answer carries a drift notice it should not:\n%s", out)
			}
		})
	}
	if got := headDriftJSONPaths(t, runHeadDriftCLI(t, repo, "", "def", "--head", "--format", "json", "Gamma")); len(got) != 0 {
		t.Fatalf("unchanged c.go drew drift warnings %q", got)
	}
}

// With --repo naming a subdirectory, answer paths are relative to it, and so
// is the notice.
func TestHeadDriftNoticeUsesTheAnswersPathsUnderASubdirectory(t *testing.T) {
	repo := newHeadDriftRepo(t)
	write(t, repo, "sub/d.go", "package sub\n\nfunc Delta() int { return 33 }\n")
	out := runHeadDriftCLI(t, repo, "", "def", "--repo", repo+"/sub", "--head", "--format", "json", "Delta")
	if got := headDriftJSONPaths(t, out); !slices.Equal(got, []string{"d.go"}) {
		t.Fatalf("drift warnings = %q, want [d.go]:\n%s", got, out)
	}
}

// Multi-name def prints each changed file once, after every card.
func TestDefHeadDriftNoticeOncePerInvocation(t *testing.T) {
	repo := newHeadDriftRepo(t)
	out := runHeadDriftCLI(t, repo, "", "def", "--head", "Alpha", "Beta", "Gamma")
	if strings.Count(out, headDriftLine("a.go")) != 1 || !strings.HasSuffix(strings.TrimSpace(out), "for the current file)") {
		t.Fatalf("def notice is not one line after the cards:\n%s", out)
	}
}

// The diagnostics of a response name files the answer never quoted; only its
// locations count.
func TestAnswerFilePathsSkipsDiagnostics(t *testing.T) {
	response := neighborResponse{
		Matches: []neighborFocus{{
			Symbol: neighborEndpoint{FilePath: "focus.go"},
			Incoming: []neighborEdge{{
				Endpoint: neighborEndpoint{FilePath: "caller.go"},
				CallSite: &callSite{FilePath: "site.go", Line: 3},
			}},
		}},
		Warnings:        []sem.ProviderWarning{{Code: "W_UNSUPPORTED_FILE", FilePath: "warned.go"}},
		PartialFailures: []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "failed.go"}},
		SkippedMentions: []sem.SkippedPath{{Path: "skipped.go"}},
	}
	got := answerFilePaths(response)
	slices.Sort(got)
	if want := []string{"caller.go", "focus.go", "site.go"}; !slices.Equal(got, want) {
		t.Fatalf("answerFilePaths = %q, want %q", got, want)
	}
}

// The search session cap replays a stored --head answer verbatim. A file edited
// after it was recorded is named on the replay, outside the stored bytes.
func TestSearchSessionReplayNamesFilesEditedSinceTheRecording(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"go.mod": "module example.com/drift\n\ngo 1.22\n",
		"a.go":   "package drift\n\nfunc Alpha() int { return Beta() }\n\nfunc Beta() int { return 1 }\n",
	})
	env := EntireEnv{
		RepoRoot:      repo,
		PluginDataDir: t.TempDir(),
		SearchSession: filepath.Join(t.TempDir(), "session.json"),
		MaxSearches:   "1",
	}
	argv := []string{"query", "--query", "Alpha returns Beta", "--format", "agent", "--head"}
	recorded, _ := runVerbWithEnv(t, repo, env, argv)
	if strings.Contains(recorded, sem.HeadWorktreeDiffersCode) {
		t.Fatalf("clean recording carries a drift notice:\n%s", recorded)
	}
	write(t, repo, "a.go", "package drift\n\nfunc Alpha() int { return Beta() + 40 }\n\nfunc Beta() int { return 7 }\n")
	replayed, _ := runVerbWithEnv(t, repo, env, argv)
	if !strings.Contains(replayed, "func Alpha() int { return Beta() }") {
		t.Fatalf("second query was not the replay of the first:\n%s", replayed)
	}
	if !strings.HasSuffix(strings.TrimSpace(replayed), strings.TrimSpace(headDriftLine("a.go"))+"changed in the working tree; this answer shows the committed code, rerun without --head for the current file)") {
		t.Fatalf("replay does not end with the drift notice for a.go:\n%s", replayed)
	}
}

// A query's warnings name files the answer reports on but never shows, such
// as the first source file the repository's own ignore rules removed. Editing
// that file does not make the answer's code stale, so it draws no notice.
func TestQueryHeadDriftIgnoresFilesOnlyItsDiagnosticsName(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"go.mod":            "module example.com/drift\n\ngo 1.22\n",
		".graphignore":      "ignored/\n",
		"a.go":              "package drift\n\nfunc Alpha() int { return Beta() }\n\nfunc Beta() int { return 1 }\n",
		"ignored/hidden.go": "package ignored\n\nfunc Hidden() int { return 1 }\n",
	})
	write(t, repo, "ignored/hidden.go", "package ignored\n\nfunc Hidden() int { return 2 }\n")
	out := runHeadDriftCLI(t, repo, "", "query", "--head", "--format", "json", "--query", "Alpha returns Beta")
	var payload struct {
		Warnings []sem.ProviderWarning `json:"warnings"`
	}
	if err := json.Unmarshal([]byte(out), &payload); err != nil {
		t.Fatal(err)
	}
	named := false
	for _, warning := range payload.Warnings {
		named = named || warning.FilePath == "ignored/hidden.go" && warning.Code != sem.HeadWorktreeDiffersCode
	}
	if !named {
		t.Fatalf("fixture: no diagnostic names ignored/hidden.go:\n%s", out)
	}
	if got := headDriftJSONPaths(t, out); len(got) != 0 {
		t.Fatalf("drift warnings = %q for a file only a diagnostic names", got)
	}
}

func TestQueryHeadExactNameChecksOnlyReturnedFiles(t *testing.T) {
	const focus = "package grove\n\nfunc SummitBeacon() string {\n password := \"syntheticCanary\"\n return password\n}\n"
	const caller = "package grove\n\nfunc ReadTimber() string { return SummitBeacon() }\n"
	repo := newRiskScopeRepo(t, map[string]string{"focus.go": focus, "caller.go": caller})
	write(t, repo, "focus.go", focus+"// edited\n")
	write(t, repo, "caller.go", caller+"// edited\n")
	for _, store := range []string{"1", "0"} {
		t.Run("store="+store, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", store)
			common := []string{"--head", "--profile", "full", "--cache-dir", t.TempDir()}
			runHeadDriftCLI(t, repo, "", append([]string{"index"}, common...)...)
			query := func(format string, budget ...string) string {
				args := append([]string{"query", "--query", "SummitBeacon", "--top-k", "8", "--format", format}, common...)
				return runHeadDriftCLI(t, repo, "", append(args, budget...)...)
			}
			for _, out := range []string{query("agent"), query("agent", "--max-context-bytes", "4096")} {
				if !strings.Contains(out, "Index: cache-hit") || !strings.Contains(out, "1 other result omitted") ||
					!strings.Contains(out, headDriftLine("focus.go")) || strings.Contains(out, "caller.go") {
					t.Errorf("want a warm answer warning only about the definition:\n%s", out)
				}
				if !strings.Contains(out, "<redacted>") || strings.Contains(out, "syntheticCanary") || strings.Contains(out, "[complete]") {
					t.Errorf("exact definition lost its masking safeguards:\n%s", out)
				}
			}
			// An exact answer needs room for its omission note. The ordinary
			// fallback may have room for just the first result, or for none.
			tight := query("agent", "--max-context-bytes", "64")
			if !strings.Contains(tight, headDriftLine("focus.go")) || strings.Contains(tight, "caller.go") {
				t.Errorf("tight answer should check just the definition:\n%s", tight)
			}
			if tiny := query("agent", "--max-context-bytes", "1"); strings.Contains(tiny, sem.HeadWorktreeDiffersCode) {
				t.Errorf("answer with no locations checked a file:\n%s", tiny)
			}
			// Both files appear in the unbounded ranking and still need checking.
			if paths := headDriftJSONPaths(t, query("json")); !slices.Equal(paths, []string{"caller.go", "focus.go"}) {
				t.Errorf("JSON drift paths = %v, want the caller and definition", paths)
			}
			out := query("agent", "--max-context-bytes", "0")
			if !strings.Contains(out, headDriftLine("caller.go")) || !strings.Contains(out, headDriftLine("focus.go")) {
				t.Errorf("unbounded answer lost a drift warning:\n%s", out)
			}
		})
	}
}

// A working-tree answer cannot be stale against itself, so its paths are never
// collected.
func TestHeadDriftSkipsPathCollectionForAWorkingTreeAnswer(t *testing.T) {
	warnings := []sem.ProviderWarning{{Code: "W_FILE_LIMIT"}}
	got := withHeadDriftWarnings(t.Context(), t.TempDir(), "", warnings, func() []string {
		t.Fatal("answer paths collected for a working-tree answer")
		return nil
	})
	if len(got) != 1 {
		t.Fatalf("warnings = %+v, want them unchanged", got)
	}
}

func TestHeadDriftUncheckedLineGivesTheCount(t *testing.T) {
	got := string(appendWarningLines(nil, []sem.ProviderWarning{sem.HeadDriftUncheckedWarning(3)}))
	want := "- warning " + sem.HeadDriftUncheckedCode + ": 3 answered file(s) not compared with the working tree; any of them may have changed since HEAD, rerun without --head to read them\n"
	if got != want {
		t.Fatalf("line = %q, want %q", got, want)
	}
}

// Every --head command, in every output mode, carries both drift warnings:
// W_HEAD_WORKTREE_DIFFERS for an edited answer file and W_HEAD_DRIFT_UNCHECKED
// for one it could not compare. b.go is hard-linked, and a file with a second
// link is never opened for comparison (sem.openHeadKeyInput), so it is counted
// as unchecked.
func TestHeadDriftWarningsInEveryCommandAndOutputMode(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"go.mod": "module example.com/drift\n\ngo 1.22\n",
		"a.go":   "package drift\n\nfunc Alpha() int { return Beta() }\n",
		"b.go":   "package drift\n\nfunc Beta() int { return 1 }\n",
	})
	write(t, repo, "a.go", "package drift\n\nfunc Alpha() int { return Beta() + 40 }\n")
	if err := os.Link(filepath.Join(repo, "b.go"), filepath.Join(t.TempDir(), "b-link.go")); err != nil {
		t.Skipf("hard links unavailable: %v", err)
	}
	const buildOutput = "./a.go:3:1: undefined: Alpha\n./b.go:3:1: undefined: Beta\n"
	type command struct {
		name  string
		stdin string
		args  []string
		modes []string
	}
	commands := []command{
		{name: "query", args: []string{"query", "--head", "--query", "Alpha returns Beta"}, modes: []string{"text", "agent", "json"}},
		{name: "def", args: []string{"def", "--head", "Alpha", "Beta"}, modes: []string{"text", "agent", "json"}},
		{name: "explain", stdin: buildOutput, args: []string{"explain", "--head", "--no-echo"}, modes: []string{"text", "agent", "json"}},
		{name: "neighbors", args: []string{"neighbors", "--head", "--symbol", "Alpha", "--direction", "out"}, modes: []string{"text", "agent", "json"}},
		{name: "impact", args: []string{"impact", "--head", "--symbol", "Beta"}, modes: []string{"text", "json"}},
	}
	for _, cmd := range commands {
		for _, mode := range cmd.modes {
			t.Run(cmd.name+"/"+mode, func(t *testing.T) {
				out := runHeadDriftCLI(t, repo, cmd.stdin, append(append([]string{}, cmd.args...), "--format", mode)...)
				if mode == "json" {
					// def prints one JSON document per name; every one must carry its own warnings.
					seen := map[string]bool{}
					decoder := json.NewDecoder(strings.NewReader(out))
					for decoder.More() {
						var payload struct {
							Warnings []sem.ProviderWarning `json:"warnings"`
						}
						if err := decoder.Decode(&payload); err != nil {
							t.Fatalf("decode: %v\n%s", err, out)
						}
						for _, warning := range payload.Warnings {
							seen[warning.Code+":"+warning.FilePath] = true
						}
					}
					for _, want := range []string{sem.HeadWorktreeDiffersCode + ":a.go", sem.HeadDriftUncheckedCode + ":"} {
						if !seen[want] {
							t.Errorf("JSON lacks %s:\n%s", want, out)
						}
					}
					return
				}
				for _, want := range []string{headDriftLine("a.go"), "- warning " + sem.HeadDriftUncheckedCode + ": 1 answered file(s) not compared"} {
					if !strings.Contains(out, want) {
						t.Errorf("%s output lacks %q:\n%s", mode, want, out)
					}
				}
			})
		}
	}
}

func TestCheckoutHeadDriftUsesSelectedCommits(t *testing.T) {
	repo, pin, named := checkoutFixture(t)
	for _, part := range []struct {
		name, file, selection, commit string
	}{
		{"pinned", "dep/lib.ts", "--submodules", pin},
		{"named", "parts/first/lib.ts", "--nested-repo", named},
	} {
		t.Run(part.name, func(t *testing.T) {
			flags := []string{"--head", "--format", "json", "--cache-dir", t.TempDir(), part.selection}
			dir := strings.TrimSuffix(part.file, "/lib.ts")
			if part.selection == "--nested-repo" {
				flags = append(flags, dir)
			}
			for _, args := range [][]string{
				{"def", part.name},
				{"query", "--query", part.name, "--profile", "full"},
				{"neighbors", "--symbol", part.name, "--direction", "in"},
				{"impact", "--symbol", part.name},
				{"explain", "--no-echo"},
				{"file", part.file},
			} {
				text := runHeadDriftCLI(t, repo, part.file+":1: Cannot find name '"+part.name+"'.\n", append(args, flags...)...)
				if got := headDriftJSONPaths(t, text); !slices.Equal(got, []string{part.file}) {
					t.Errorf("%s drift paths %v, want %s", args[0], got, part.file)
				}
			}
			checkDef := func(want ...string) {
				t.Helper()
				got := headDriftJSONPaths(t, runHeadDriftCLI(t, repo, "", append([]string{"def", part.name}, flags...)...))
				if !slices.Equal(got, want) {
					t.Errorf("drift paths %v, want %v", got, want)
				}
			}
			if part.name == "pinned" {
				// A clean but advanced submodule HEAD still differs from the pin.
				child := filepath.Join(repo, dir)
				if head := strings.TrimSpace(gitOutput(t, child, "rev-parse", "HEAD")); head == pin || head == "" {
					t.Fatalf("expected a committed child HEAD beyond pin %s, got %s", pin, head)
				}
				git(t, child, "checkout", "HEAD", "--", "lib.ts", ".graphignore")
				if err := os.Remove(filepath.Join(child, "untracked.ts")); err != nil {
					t.Fatal(err)
				}
				if status := gitOutput(t, child, "status", "--porcelain"); status != "" {
					t.Fatalf("advanced submodule is dirty: %s", status)
				}
				checkDef(part.file)
			}
			write(t, repo, part.file, gitOutput(t, filepath.Join(repo, dir), "show", part.commit+":lib.ts"))
			checkDef()
		})
	}
}
