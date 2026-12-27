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
	freeText, nonEmpty []string
	singleDash         bool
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
	"cycles":         {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"check-imports":  {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file"}},
	"relation-diff":  {nonEmpty: []string{"--file", "--repo", "--cache-dir", "--ignore-file", "--include-file"}},
	"explain":        {nonEmpty: []string{"--repo", "--input-file", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}},
	"context":        {freeText: []string{"--task"}, nonEmpty: []string{"--repo", "--task-file", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}, singleDash: true},
	"store":          {nonEmpty: []string{"--repo", "--cache-dir", "--ignore-file", "--include-file", "--nested-repo"}, singleDash: true},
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
	"setup":          {nonEmpty: []string{"--repo"}, singleDash: true},
	"agent-guide":    {nonEmpty: []string{"--repo"}, singleDash: true},
	"doctor":         {nonEmpty: []string{"--cache-dir", "--repo"}},
	"cache":          {nonEmpty: []string{"--repo", "--cache-dir", "--older-than"}, singleDash: true},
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
		if spec.singleDash != rules.singleDash {
			t.Errorf("%s: singleDash is %v, want %v", command, spec.singleDash, rules.singleDash)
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
				got, err := normalizeCommandArgs(command, []string{flag, "--other"})
				if containsFlag(rules.freeText, name) {
					if err != nil || !slices.Equal(got, []string{flag, "--other"}) {
						t.Errorf("%s %s --other: got %q, %v; free text takes the next token", command, flag, got, err)
					}
				} else if err == nil || err.Error() != requires {
					t.Errorf("%s %s --other: err %v, want %q", command, flag, err, requires)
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
	// --assert takes a command line, which starts with a command word, so a flag is not its value.
	if _, err := normalizeCommandArgs("doctor", []string{"--assert", "--json"}); err == nil || !strings.Contains(err.Error(), "--assert requires a value") {
		t.Fatalf("doctor --assert --json: %v", err)
	}
}

// TestValueFlagTakingAFlagFailsBeforeWork runs the reported command lines: each
// exits 1 and leaves the cache and the working directory as they were.
func TestValueFlagTakingAFlagFailsBeforeWork(t *testing.T) {
	cache := t.TempDir()
	stale := filepath.Join(cache, "old.tmp")
	if err := os.WriteFile(stale, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	old := time.Now().Add(-48 * time.Hour)
	if err := os.Chtimes(stale, old, old); err != nil {
		t.Fatal(err)
	}
	work := t.TempDir()
	t.Chdir(work)
	for _, args := range [][]string{
		{"cache", "prune", "--cache-dir", cache, "--older-than", "1d", "--repo", "--dry-run"},
		{"cache", "prune", "-cache-dir", cache, "-older-than", "1d", "-repo", "--dry-run"},
		{"cache", "prune", "--cache-dir", cache, "--older-than=", "--dry-run"},
		{"index", "--repo", work, "--report", "--force"},
		{"symbols", "--repo", work, "--output", "--no-cache"},
		{"diff", "--repo", work, "--base", "--output=" + filepath.Join(work, "x"), "--head", "HEAD"},
		{"def", "--symbol", "--repo", "."},
		{"neighbors", "--symbol", "--repo", "."},
		{"impact", "--symbol", "--repo", "."},
		{"store", "-repo", "--profile", "full"},
		{"context", "--task", "x", "-cache-dir", "--repo", "."},
		{"setup", "-repo", "--dry-run"},
		{"agent-guide", "-repo", "--strict"},
		{"setup", "install", "codex", "-repo", "--dry-run"},
	} {
		var stdout, stderr bytes.Buffer
		err := Run(t.Context(), Options{Stdout: &stdout, Stderr: &stderr, Env: EntireEnv{PluginDataDir: cache}}, args)
		if ExitCode(err) != ExitError || err == nil || !strings.Contains(err.Error(), "requires a") || stdout.Len() != 0 {
			t.Errorf("%q: exit %d, err %v, stdout %q", args, ExitCode(err), err, stdout.String())
		}
	}
	if _, err := os.Stat(stale); err != nil {
		t.Fatalf("the cache file was removed: %v", err)
	}
	if entries, err := os.ReadDir(work); err != nil || len(entries) != 0 {
		t.Fatalf("the working directory gained %v (%v)", entries, err)
	}
}
