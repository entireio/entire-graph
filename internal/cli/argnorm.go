package cli

import (
	"fmt"
	"strings"
)

// Argument conventions shared by every command, applied once in Run before a
// command's own parser sees its arguments:
//
//   - --flag=value is the same as --flag value;
//   - a flag that takes one value may be given once; a second occurrence is an
//     error rather than a silent last-one-wins (repeatable flags such as
//     --ignore-file are exempt);
//   - --format json is the JSON spelling everywhere, and --json is accepted as
//     an alias of it, in both directions: commands whose parser reads --json get
//     --format json|text translated, and commands whose parser reads --format
//     get --json translated.
//
// Each command's parser stays the authority on WHICH flags exist. The table
// below only says which of them take a value, which may repeat, and how the
// command spells JSON; TestCommandArgSpecsMatchParsers keeps it in step with
// the parsers.

type jsonSpelling int

const (
	// jsonNone: the command has no JSON switch to translate.
	jsonNone jsonSpelling = iota
	// jsonViaFormat: the parser reads --format; --json becomes --format json.
	jsonViaFormat
	// jsonViaBool: the parser reads --json; --format json becomes --json and
	// --format text is the default it already has.
	jsonViaBool
	// jsonViaBoth: the parser reads both spellings itself.
	jsonViaBoth
	// jsonAlways: the command only writes JSON; --json and --format json are
	// accepted and change nothing.
	jsonAlways
)

type commandArgSpec struct {
	values     []string
	repeatable []string
	json       jsonSpelling
}

var (
	policyFlags       = []string{"--ignore-file", "--include-file"}
	providerArgValues = []string{"--repo", "--output", "--format", "--profile", "--ignore-file", "--include-file", "--cache-dir", "--to", "--from", "--relation"}
	analyzeArgValues  = []string{"--max-seconds", "--repo", "--base", "--head"}
)

var commandArgSpecs = map[string]commandArgSpec{
	"query": {
		values: []string{
			"--repo", "--query", "--format", "--ranking", "--profile", "--top-k", "--context-lines",
			"--max-region-lines", "--max-snippet-lines", "--body-head-ranks", "--head-window-lines",
			"--enclosure-context-lines", "--full-unit-top", "--verify-prefix", "--verify-prefix-status",
			"--verify-block", "--max-regions-per-file", "--ignore-file", "--include-file", "--cache-dir",
			"--max-indexed-files", "--reference-blocks", "--verify-explain", "--max-context-bytes",
		},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"index": {
		values:     []string{"--repo", "--profile", "--cache-dir", "--report", "--ignore-file", "--include-file", "--format"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"health": {
		values:     []string{"--repo", "--profile", "--cache-dir", "--format", "--ignore-file", "--include-file"},
		repeatable: policyFlags,
		json:       jsonViaBoth,
	},
	"def": {
		values:     []string{"--repo", "--symbol", "--file", "--kind", "--from", "--format", "--profile", "--cache-dir", "--ignore-file", "--include-file", "--line", "--members", "--max-context-bytes"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"neighbors": {
		values:     []string{"--repo", "--symbol", "--file", "--line", "--kind", "--format", "--profile", "--relation", "--direction", "--depth", "--limit", "--max-context-bytes", "--ignore-file", "--include-file", "--cache-dir"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"impact": {
		values:     []string{"--repo", "--symbol", "--file", "--line", "--kind", "--format", "--profile", "--depth", "--max-nodes", "--max-edges", "--max-paths", "--max-path-steps", "--limit", "--max-context-bytes", "--ignore-file", "--include-file", "--cache-dir"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"explain": {
		values:     []string{"--repo", "--profile", "--cache-dir", "--format", "--max-symbols", "--max-context-bytes", "--ignore-file", "--include-file"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"context": {
		values:     []string{"--repo", "--task", "--limit", "--tests-limit", "--relations-limit", "--profile", "--cache-dir", "--allow-ancestor", "--ignore-file", "--include-file", "--format"},
		repeatable: policyFlags,
		json:       jsonAlways,
	},
	"store": {
		values:     []string{"--repo", "--profile", "--cache-dir", "--ignore-file", "--include-file", "--format"},
		repeatable: policyFlags,
		json:       jsonAlways,
	},
	"snapshot":       {values: providerArgValues, repeatable: append([]string{"--relation"}, policyFlags...), json: jsonNone},
	"symbols":        {values: providerArgValues, repeatable: append([]string{"--relation"}, policyFlags...), json: jsonNone},
	"edges":          {values: providerArgValues, repeatable: append([]string{"--relation"}, policyFlags...), json: jsonNone},
	"snapshot-query": {values: []string{"--input", "--symbol", "--from", "--relation", "--format"}},
	"diff":           {values: analyzeArgValues, json: jsonViaBool},
	"commit":         {values: analyzeArgValues, json: jsonViaBool},
	"checkpoint":     {values: analyzeArgValues, json: jsonViaBool},
	"risk": {
		values: []string{"--repo", "--base", "--head", "--checkpoint", "--format", "--profile", "--max-entities"},
		json:   jsonViaFormat,
	},
	"stats": {
		values: []string{"--repo", "--since", "--format", "--sessions-dir", "--transcript", "--cache-dir"},
		json:   jsonViaFormat,
	},
	"statusline":   {values: []string{"--cache-dir"}},
	"setup":        {values: []string{"--repo"}},
	"agent-guide":  {values: []string{"--repo"}},
	"doctor":       {values: []string{"--assert"}, repeatable: []string{"--assert"}, json: jsonViaBool},
	"capabilities": {json: jsonViaBool},
	"version":      {json: jsonViaBool},
}

// commandArgSpecFor resolves aliases to the spec of the command they run.
func commandArgSpecFor(command string) (commandArgSpec, bool) {
	switch command {
	case "search":
		command = "query"
	case "analyze":
		command = "diff"
	case "--version", "-v":
		command = "version"
	}
	spec, ok := commandArgSpecs[command]
	return spec, ok
}

func containsFlag(list []string, flag string) bool {
	for _, item := range list {
		if item == flag {
			return true
		}
	}
	return false
}

// normalizeCommandArgs applies the shared conventions to one command's
// arguments. Commands without a spec, and everything after a "--" terminator,
// pass through untouched.
func normalizeCommandArgs(command string, args []string) ([]string, error) {
	spec, ok := commandArgSpecFor(command)
	if !ok {
		return args, nil
	}
	out := make([]string, 0, len(args)+2)
	seen := make(map[string]bool)
	jsonAlias := false
	format, formatGiven := "", false
	for index := 0; index < len(args); index++ {
		arg := args[index]
		if arg == "--" {
			out = append(out, args[index:]...)
			break
		}
		if !strings.HasPrefix(arg, "--") {
			out = append(out, arg)
			continue
		}
		name, value, hasValue := strings.Cut(arg, "=")
		// --format is the translated spelling for commands whose parser has no --format of its own.
		takesValue := containsFlag(spec.values, name) || (name == "--format" && (spec.json == jsonViaBool || spec.json == jsonAlways))
		if hasValue && !takesValue && spec.isKnownBoolean(name) {
			return nil, fmt.Errorf("%s %s does not take a value (got %q)", command, name, arg)
		}
		if takesValue {
			if seen[name] && !containsFlag(spec.repeatable, name) {
				return nil, fmt.Errorf("%s %s was given more than once; pass it once", command, name)
			}
			seen[name] = true
			if !hasValue {
				if index+1 >= len(args) {
					// Leave the missing value for the command's parser to report in its own words.
					out = append(out, name)
					continue
				}
				index++
				value = args[index]
			}
			if name == "--format" {
				format, formatGiven = value, true
				switch spec.json {
				case jsonViaBool:
					// The parser reads --json; translate the canonical spelling to it.
					switch value {
					case "json":
						jsonAlias = true
					case "text":
					default:
						return nil, fmt.Errorf("%s --format must be json or text, got %q", command, value)
					}
					continue
				case jsonAlways:
					if value != "json" {
						return nil, fmt.Errorf("%s only writes JSON; --format must be json, got %q", command, value)
					}
					continue
				}
			}
			out = append(out, name, value)
			continue
		}
		if name == "--json" && !hasValue && spec.json != jsonNone {
			jsonAlias = true
			if spec.json == jsonViaBoth {
				out = append(out, arg)
			}
			continue
		}
		if hasValue {
			// Not a flag this table knows. Split it anyway so the command's own
			// parser reports the flag name, not the whole --name=value token.
			out = append(out, name, value)
			continue
		}
		out = append(out, arg)
	}
	if jsonAlias {
		if formatGiven && format != "json" {
			return nil, fmt.Errorf("%s --json conflicts with --format %s; pass one of them", command, format)
		}
		switch spec.json {
		case jsonViaFormat:
			if !formatGiven {
				out = insertBeforeTerminator(out, "--format", "json")
			}
		case jsonViaBool:
			out = insertBeforeTerminator(out, "--json")
		}
	}
	return out, nil
}

// isKnownBoolean reports flags this binary knows to be switches, so
// --head=true can be refused with a reason rather than split into a stray
// positional. Only flags that are never value-taking for this command count.
func (spec commandArgSpec) isKnownBoolean(name string) bool {
	switch name {
	case "--head", "--worktree", "--no-cache", "--no-network", "--json", "--progress", "--force",
		"--refresh", "--strict", "--internal-only", "--exclude-tests", "--index-all-files", "--deep",
		"--callee-hop", "--single-resolution", "--document-resolution", "--omit-verify", "--no-echo",
		"--verbose", "--normal", "--statusline", "--no-statusline", "--no-claude-hook":
		return true
	}
	return false
}

// insertBeforeTerminator adds flags ahead of a "--" terminator, so they are
// still read as flags.
func insertBeforeTerminator(args []string, flags ...string) []string {
	for index, arg := range args {
		if arg == "--" {
			out := make([]string, 0, len(args)+len(flags))
			out = append(out, args[:index]...)
			out = append(out, flags...)
			return append(out, args[index:]...)
		}
	}
	return append(args, flags...)
}
