package cli

import (
	"bytes"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

// valueFlagRules records, for every command in commandArgSpecs, which of its
// value flags take any next token (free text), which refuse an empty value
// (paths and durations), and whether its parser also reads -flag. A command
// added to the table without an entry here fails TestValueFlagShapes.
var valueFlagRules = map[string]struct {
	freeText, nonEmpty, switches []string
	singleDash                   bool
}{
	"query": {
		freeText: []string{"--query", "--verify-prefix", "--verify-prefix-status"},
		nonEmpty: []string{"--repo", "--query-file", "--in", "--ignore-file", "--include-file", "--cache-dir", "--nested-repo"},
	},
	"index":          {nonEmpty: []string{"--repo", "--cache-dir", "--report", "--ignore-file", "--include-file", "--nested-repo"}},
	"health":         {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"def":            {nonEmpty: []string{"--repo", "--file", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"neighbors":      {nonEmpty: []string{"--repo", "--in", "--file", "--ignore-file", "--include-file", "--cache-dir", "--nested-repo"}},
	"impact":         {nonEmpty: []string{"--repo", "--file", "--ignore-file", "--include-file", "--cache-dir", "--nested-repo"}},
	"file":           {nonEmpty: []string{"--path", "--repo", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"path":           {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"entry-points":   {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"unused":         {nonEmpty: []string{"--repo", "--in", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"cycles":         {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"check-imports":  {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file"}},
	"relation-diff":  {nonEmpty: []string{"--file", "--repo", "--cache-dir", "--ignore-file", "--include-file"}},
	"explain":        {nonEmpty: []string{"--repo", "--input-file", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"context":        {freeText: []string{"--task"}, nonEmpty: []string{"--repo", "--task-file", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}, switches: []string{"--submodules"}, singleDash: true},
	"store":          {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}, switches: []string{"--submodules"}, singleDash: true},
	"snapshot":       {nonEmpty: []string{"--repo", "--output", "--ignore-file", "--include-file", "--cache-dir", "--nested-repo"}},
	"symbols":        {nonEmpty: []string{"--repo", "--output", "--ignore-file", "--include-file", "--cache-dir", "--nested-repo"}},
	"edges":          {nonEmpty: []string{"--repo", "--output", "--ignore-file", "--include-file", "--cache-dir", "--nested-repo"}},
	"snapshot-query": {nonEmpty: []string{"--input"}},
	"diff":           {nonEmpty: []string{"--repo", "--ignore-file", "--include-file"}},
	"commit":         {nonEmpty: []string{"--repo", "--ignore-file", "--include-file"}},
	"checkpoint":     {nonEmpty: []string{"--repo", "--ignore-file", "--include-file"}},
	"risk":           {nonEmpty: []string{"--repo", "--ignore-file", "--include-file"}},
	"stats":          {nonEmpty: []string{"--repo", "--since", "--sessions-dir", "--transcript", "--cache-dir"}},
	"statusline":     {nonEmpty: []string{"--cache-dir"}},
	"setup":          {nonEmpty: []string{"--repo"}, switches: []string{"--strict", "--normal", "--dry-run", "--no-claude-hook", "--statusline", "--no-statusline"}, singleDash: true},
	"agent-guide":    {nonEmpty: []string{"--repo"}, switches: []string{"--strict", "--normal"}, singleDash: true},
	"configure":      {},
	"doctor":         {nonEmpty: []string{"--cache-dir", "--repo"}},
	"cache":          {nonEmpty: []string{"--repo", "--cache-dir", "--older-than"}, switches: []string{"--dry-run"}, singleDash: true},
	"capabilities":   {},
	"version":        {},
}

// TestValueFlagShapes walks every value flag of every command through the
// three malformed shapes: the flag last, the flag followed by another flag,
// and an empty "=" value.
func TestValueFlagShapes(t *testing.T) {
	for command := range valueFlagRules {
		if _, ok := commandArgSpecs[command]; !ok {
			t.Errorf("valueFlagRules names %q, which has no argument spec", command)
		}
	}
	for command := range commandArgSpecs {
		rules, ok := valueFlagRules[command]
		if !ok {
			t.Errorf("%s has no entry in valueFlagRules", command)
			continue
		}
		spec, _ := commandArgSpecFor(command)
		if spec.singleDash != rules.singleDash || !slices.Equal(spec.switches, rules.switches) {
			t.Errorf("%s: singleDash %v switches %q, want %v %q", command, spec.singleDash, spec.switches, rules.singleDash, rules.switches)
		}
		flags := slices.Clone(spec.values)
		if (spec.json == jsonViaBool || spec.json == jsonAlways) && !containsFlag(flags, "--format") {
			flags = append(flags, "--format")
		}
		for _, name := range rules.freeText {
			if !containsFlag(flags, name) {
				t.Errorf("%s: free-text flag %s is not a value flag", command, name)
			}
		}
		for _, name := range rules.nonEmpty {
			if !containsFlag(flags, name) {
				t.Errorf("%s: non-empty flag %s is not a value flag", command, name)
			}
		}
		for _, name := range flags {
			spellings := []string{name}
			if rules.singleDash {
				spellings = append(spellings, name[1:])
			}
			for _, flag := range spellings {
				requires := command + " " + flag + " requires a value; use " + flag + "=<value>"
				if _, err := normalizeCommandArgs(command, []string{flag}); err == nil || err.Error() != requires {
					t.Errorf("%s %s last: err %v, want %q", command, flag, err, requires)
				}
				// The next flag: any --name, and on a flag.FlagSet command each of its own
				// flags in the -name and -name=... spellings.
				nexts := []string{"--other"}
				if rules.singleDash {
					for _, own := range append(slices.Clone(flags), rules.switches...) {
						nexts = append(nexts, own[1:], own[1:]+"=x")
					}
				}
				for _, next := range nexts {
					got, err := normalizeCommandArgs(command, []string{flag, next})
					if containsFlag(rules.freeText, name) {
						if err != nil || !slices.Equal(got, []string{flag, next}) {
							t.Errorf("%s %s %s: got %q, %v; free text takes the next token", command, flag, next, got, err)
						}
					} else if err == nil || err.Error() != requires {
						t.Errorf("%s %s %s: err %v, want %q", command, flag, next, err, requires)
					}
				}
				empty := command + " " + flag + " requires a non-empty value"
				for _, args := range [][]string{{flag + "="}, {flag, ""}} {
					_, err := normalizeCommandArgs(command, args)
					if containsFlag(rules.nonEmpty, name) {
						if err == nil || err.Error() != empty {
							t.Errorf("%s %q: err %v, want %q", command, args, err, empty)
						}
					} else if err != nil && strings.Contains(err.Error(), "non-empty") {
						t.Errorf("%s %q: %v; only paths and durations refuse an empty value", command, args, err)
					}
				}
			}
		}
	}
}

// TestValueFlagKeptShapes pins the well-formed spellings the value rule must
// leave alone.
func TestValueFlagKeptShapes(t *testing.T) {
	for _, tc := range []struct {
		command string
		in      []string
		want    []string
	}{
		// Free text takes any next token.
		{"query", []string{"--query", "--top-k"}, []string{"--query", "--top-k"}},
		{"search", []string{"--verify-prefix", "--x", "--verify-prefix-status", "--y"}, []string{"--verify-prefix", "--x", "--verify-prefix-status", "--y"}},
		{"context", []string{"--task", "--limit"}, []string{"--task", "--limit"}},
		{"context", []string{"-task", "--limit"}, []string{"-task", "--limit"}},
		// A lone "--" is a directory name.
		{"diff", []string{"--repo", "--"}, []string{"--repo", "--"}},
		{"analyze", []string{"--repo", "--", "--base", "HEAD"}, []string{"--repo", "--", "--base", "HEAD"}},
		// A bare "-" reads standard input.
		{"explain", []string{"--input-file", "-"}, []string{"--input-file", "-"}},
		{"query", []string{"--query-file", "-"}, []string{"--query-file", "-"}},
		{"context", []string{"--task-file", "-"}, []string{"--task-file", "-"}},
		// Values that start with one dash.
		{"setup", []string{"--repo", "-project"}, []string{"--repo", "-project"}},
		{"cache", []string{"prune", "-repo", "-project"}, []string{"prune", "-repo", "-project"}},
		{"store", []string{"--repo", "-1"}, []string{"--repo", "-1"}},
		{"setup", []string{"--repo", "-h"}, []string{"--repo", "-h"}},
		{"query", []string{"--top-k", "-1"}, []string{"--top-k", "-1"}},
		{"diff", []string{"--base", "-h"}, []string{"--base", "-h"}},
		// The "=" form carries any value.
		{"cache", []string{"prune", "--repo=--dry-run"}, []string{"prune", "--repo", "--dry-run"}},
		{"store", []string{"-repo=--x", "-profile", "full"}, []string{"-repo=--x", "-profile", "full"}},
		{"index", []string{"--report=--force"}, []string{"--report", "--force"}},
		// Free text may be empty.
		{"query", []string{"--query="}, []string{"--query", ""}},
	} {
		got, err := normalizeCommandArgs(tc.command, tc.in)
		if err != nil || !slices.Equal(got, tc.want) {
			t.Errorf("%s %q: got %q, %v; want %q", tc.command, tc.in, got, err, tc.want)
		}
	}
	// On a flag.FlagSet command a one-dash spelling of its own flag is a flag, and the
	// error names the subcommand.
	for _, tc := range []struct {
		command string
		in      []string
		err     string
	}{
		{"cache", []string{"prune", "--older-than", "1d", "--repo", "-dry-run"}, "cache prune --repo requires a value; use --repo=<value>"},
		{"cache", []string{"prune", "-repo", "-dry-run"}, "cache prune -repo requires a value; use -repo=<value>"},
		{"cache", []string{"prune", "-repo", "-older-than=1d"}, "cache prune -repo requires a value; use -repo=<value>"},
		{"setup", []string{"-repo", "-dry-run"}, "setup -repo requires a value; use -repo=<value>"},
		{"setup", []string{"install", "codex", "--repo", "-dry-run"}, "setup install --repo requires a value; use --repo=<value>"},
		{"agent-guide", []string{"-repo", "-strict"}, "agent-guide -repo requires a value; use -repo=<value>"},
		{"store", []string{"-repo", "-profile", "full"}, "store -repo requires a value; use -repo=<value>"},
		{"context", []string{"--repo", "-submodules"}, "context --repo requires a value; use --repo=<value>"},
		{"cache", []string{"prune", "--repo", "--repo=a"}, "cache prune --repo requires a value; use --repo=<value>"},
	} {
		if _, err := normalizeCommandArgs(tc.command, tc.in); err == nil || err.Error() != tc.err {
			t.Errorf("%s %q: err %v, want %q", tc.command, tc.in, err, tc.err)
		}
	}
	// --assert takes a command line, which starts with a command word, so a flag is not its value.
	if _, err := normalizeCommandArgs("doctor", []string{"--assert", "--json"}); err == nil || !strings.Contains(err.Error(), "--assert requires a value") {
		t.Fatalf("doctor --assert --json: %v", err)
	}
}

// TestValueFlagTakingAFlagFailsBeforeWork runs the reported command lines: each
// exits 1 and leaves the cache and the working directory as they were. The
// control runs at the end show the same cache artifact and output files are
// removed or written once the command is well formed, so the refusals are what
// kept them.
func TestValueFlagTakingAFlagFailsBeforeWork(t *testing.T) {
	cache := t.TempDir()
	artifact := filepath.Join(cache, "search", "search-snapshot-v1-1", strings.Repeat("ab", 32)+".json.gz")
	if err := os.MkdirAll(filepath.Dir(artifact), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(artifact, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	old := time.Now().Add(-60 * 24 * time.Hour)
	if err := os.Chtimes(artifact, old, old); err != nil {
		t.Fatal(err)
	}
	repo := twoCommitRepo(t)
	work := t.TempDir()
	t.Chdir(work)
	opts := func(stdout, stderr *bytes.Buffer) Options {
		return Options{Stdout: stdout, Stderr: stderr, Version: "test", Env: EntireEnv{PluginDataDir: t.TempDir()}}
	}
	for _, args := range [][]string{
		{"cache", "prune", "--cache-dir", cache, "--older-than", "1d", "--repo", "--dry-run"},
		{"cache", "prune", "--cache-dir", cache, "--older-than", "1d", "--repo", "-dry-run"},
		{"cache", "prune", "-cache-dir", cache, "-older-than", "1d", "-repo", "-dry-run"},
		{"cache", "prune", "--cache-dir", cache, "--older-than=", "--dry-run"},
		{"index", "--repo", repo, "--report", "--force"},
		{"symbols", "--repo", repo, "--output", "--no-cache"},
		{"diff", "--repo", repo, "--base", "--output=" + filepath.Join(work, "x"), "--head", "HEAD"},
		{"def", "--symbol", "--repo", repo},
		{"neighbors", "--symbol", "--repo", repo},
		{"impact", "--symbol", "--repo", repo},
		{"store", "-repo", "--profile", "full"},
		{"store", "-repo", "-profile", "full"},
		{"context", "--task", "x", "-cache-dir", "--repo", repo},
		{"setup", "-repo", "--dry-run"},
		{"setup", "-repo", "-dry-run"},
		{"agent-guide", "-repo", "--strict"},
		{"agent-guide", "-repo", "-strict"},
		{"setup", "install", "codex", "-repo", "--dry-run"},
	} {
		var stdout, stderr bytes.Buffer
		err := Run(t.Context(), opts(&stdout, &stderr), args)
		if ExitCode(err) != ExitError || err == nil || !strings.Contains(err.Error(), "requires a") || stdout.Len() != 0 {
			t.Errorf("%q: exit %d, err %v, stdout %q", args, ExitCode(err), err, stdout.String())
		}
	}
	if _, err := os.Stat(artifact); err != nil {
		t.Fatalf("the cache artifact was removed: %v", err)
	}
	if entries, err := os.ReadDir(work); err != nil || len(entries) != 0 {
		t.Fatalf("the working directory gained %v (%v)", entries, err)
	}
	// Controls: the well-formed commands remove the artifact and write the files.
	for _, args := range [][]string{
		{"cache", "prune", "--cache-dir", cache, "--older-than", "1d"},
		{"index", "--repo", repo, "--report", "report.json"},
		{"symbols", "--repo", repo, "--output", "symbols.ndjson"},
	} {
		var stdout, stderr bytes.Buffer
		if err := Run(t.Context(), opts(&stdout, &stderr), args); err != nil {
			t.Fatalf("control %q: %v\n%s", args, err, stderr.String())
		}
	}
	if _, err := os.Stat(artifact); !os.IsNotExist(err) {
		t.Fatalf("the control prune kept the artifact: %v", err)
	}
	for _, name := range []string{"report.json", "symbols.ndjson"} {
		if _, err := os.Stat(filepath.Join(work, name)); err != nil {
			t.Fatalf("the control run wrote no %s: %v", name, err)
		}
	}
}
