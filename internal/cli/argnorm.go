package cli

import (
	"fmt"
	"slices"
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
// below describes which take a value, which may repeat, and the command's
// output conventions. TestCommandArgSpecsMatchParsers checks the flag sets.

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
	// Let writers report EPIPE when an incomplete answer needs a distinct exit code.
	reportBrokenPipe bool
}

var (
	policyFlags       = []string{"--ignore-file", "--include-file"}
	importValueFlags  = []string{"--repo", "--format", "--profile", "--cache-dir", "--ignore-file", "--include-file"}
	providerArgValues = []string{"--repo", "--output", "--format", "--profile", "--workers", "--ignore-file", "--include-file", "--cache-dir", "--to", "--from", "--relation", "--min-confidence", "--confidence-below", "--resolution", "--provenance"}
	analyzeArgValues  = []string{"--max-seconds", "--repo", "--base", "--head", "--ignore-file", "--include-file"}
)

var commandArgSpecs = map[string]commandArgSpec{
	"query": {
		values: []string{
			"--repo", "--query", "--query-file", "--in", "--format", "--ranking", "--profile", "--top-k", "--context-lines",
			"--max-region-lines", "--max-snippet-lines", "--body-head-ranks", "--head-window-lines",
			"--enclosure-context-lines", "--full-unit-top", "--verify-prefix", "--verify-prefix-status",
			"--verify-block", "--max-regions-per-file", "--ignore-file", "--include-file", "--cache-dir",
			"--max-indexed-files", "--reference-blocks", "--verify-explain", "--max-context-bytes",
		},
		// --reference-blocks only ever turns blocks on, so repeating it combines them.
		repeatable: append([]string{"--reference-blocks"}, policyFlags...),
		json:       jsonViaFormat,
	},
	"index": {
		values:     []string{"--repo", "--profile", "--workers", "--cache-dir", "--report", "--ignore-file", "--include-file", "--format"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"health": {
		values:     []string{"--repo", "--profile", "--workers", "--cache-dir", "--format", "--ignore-file", "--include-file"},
		repeatable: policyFlags,
		json:       jsonViaBoth,
	},
	"def": {
		values:     []string{"--repo", "--symbol", "--file", "--kind", "--from", "--format", "--profile", "--cache-dir", "--ignore-file", "--include-file", "--line", "--members", "--max-context-bytes"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"neighbors": {
		values: []string{"--repo", "--symbol", "--in", "--file", "--line", "--kind", "--format", "--profile", "--relation", "--direction", "--depth", "--limit", "--max-context-bytes", "--ignore-file", "--include-file", "--cache-dir"},
		// Each --symbol is answered as its own lookup (runPerSymbol); each
		// --relation adds to the relation list, as for path and edges.
		repeatable: append([]string{"--symbol", "--relation"}, policyFlags...),
		json:       jsonViaFormat,
	},
	"impact": {
		values:     []string{"--repo", "--symbol", "--file", "--line", "--kind", "--format", "--profile", "--depth", "--max-nodes", "--max-edges", "--max-paths", "--max-path-steps", "--limit", "--max-context-bytes", "--ignore-file", "--include-file", "--cache-dir"},
		repeatable: append([]string{"--symbol"}, policyFlags...),
		json:       jsonViaFormat,
	},
	"file": {
		values:     append([]string{"--path"}, graphLookupValueFlags...),
		repeatable: append([]string{"--path"}, policyFlags...),
		json:       jsonViaFormat,
	},
	"path": {
		values:     []string{"--from", "--to", "--relation", "--max-depth", "--repo", "--format", "--profile", "--cache-dir", "--ignore-file", "--include-file"},
		repeatable: append([]string{"--relation"}, policyFlags...),
		json:       jsonViaFormat,
	},
	"entry-points": {
		values:     append([]string{"--kind"}, graphLookupValueFlags...),
		repeatable: append([]string{"--kind"}, policyFlags...),
		json:       jsonViaFormat,
	},
	"cycles": {
		values:     importValueFlags,
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"check-imports": {
		values:           append([]string{"--from", "--forbid-import"}, importValueFlags...),
		repeatable:       policyFlags,
		json:             jsonViaFormat,
		reportBrokenPipe: true,
	},
	"relation-diff": {
		values:     append([]string{"--base", "--head", "--relation", "--file"}, graphLookupValueFlags...),
		repeatable: append([]string{"--relation", "--file"}, policyFlags...),
		json:       jsonViaFormat,
	},
	"explain": {
		values:     []string{"--repo", "--input-file", "--profile", "--cache-dir", "--format", "--max-symbols", "--max-context-bytes", "--ignore-file", "--include-file"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"context": {
		values:     []string{"--repo", "--task", "--task-file", "--limit", "--tests-limit", "--relations-limit", "--profile", "--cache-dir", "--allow-ancestor", "--ignore-file", "--include-file", "--format"},
		repeatable: policyFlags,
		json:       jsonAlways,
	},
	"store": {
		values:     []string{"--repo", "--profile", "--cache-dir", "--ignore-file", "--include-file", "--format"},
		repeatable: policyFlags,
		json:       jsonAlways,
	},
	"snapshot":       {values: providerArgValues, repeatable: append([]string{"--relation", "--resolution", "--provenance"}, policyFlags...), json: jsonNone},
	"symbols":        {values: providerArgValues, repeatable: append([]string{"--relation", "--resolution", "--provenance"}, policyFlags...), json: jsonNone},
	"edges":          {values: providerArgValues, repeatable: append([]string{"--relation", "--resolution", "--provenance"}, policyFlags...), json: jsonNone},
	"snapshot-query": {values: []string{"--input", "--symbol", "--from", "--relation", "--format"}, repeatable: []string{"--relation"}},
	"diff":           {values: analyzeArgValues, repeatable: policyFlags, json: jsonViaBool},
	"commit":         {values: analyzeArgValues, repeatable: policyFlags, json: jsonViaBool},
	"checkpoint":     {values: analyzeArgValues, repeatable: policyFlags, json: jsonViaBool},
	"risk": {
		values:     []string{"--repo", "--base", "--head", "--checkpoint", "--format", "--profile", "--max-entities", "--fail-on", "--max-dependents", "--ignore-file", "--include-file"},
		repeatable: policyFlags,
		json:       jsonViaFormat,
	},
	"stats": {
		values: []string{"--repo", "--since", "--format", "--sessions-dir", "--transcript", "--cache-dir"},
		json:   jsonViaFormat,
	},
	"statusline":   {values: []string{"--cache-dir"}},
	"setup":        {values: []string{"--repo"}},
	"agent-guide":  {values: []string{"--repo"}},
	"doctor":       {values: []string{"--assert", "--cache-dir", "--repo"}, repeatable: []string{"--assert"}, json: jsonViaBool},
	"cache":        {values: []string{"--repo", "--cache-dir", "--older-than", "--format"}, json: jsonViaFormat},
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
	if supportsCheckouts(command) {
		spec.values = append(slices.Clone(spec.values), "--nested-repo")
		spec.repeatable = append(slices.Clone(spec.repeatable), "--nested-repo")
	}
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
	// tail is the "--" terminator and everything after it, kept verbatim.
	var tail []string
	seen := make(map[string]bool)
	jsonAlias := false
	format, formatGiven := "", false
	for index := 0; index < len(args); index++ {
		arg := args[index]
		if arg == "--" {
			tail = args[index:]
			break
		}
		if !strings.HasPrefix(arg, "--") {
			out = append(out, arg)
			continue
		}
		name, value, hasValue := strings.Cut(arg, "=")
		// --format is the translated spelling for commands whose parser has no --format of its own.
		takesValue := containsFlag(spec.values, name) || (name == "--format" && (spec.json == jsonViaBool || spec.json == jsonAlways))
		if hasValue && !takesValue {
			// Not a value flag of this command: pass the token through whole, so the command's
			// own parser refuses it in its own words. Splitting it would turn the value into a
			// stray positional, which query would read as its search text.
			out = append(out, arg)
			continue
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
		if name == "--json" && spec.json != jsonNone {
			jsonAlias = true
			if spec.json == jsonViaBoth {
				out = append(out, arg)
			}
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
				out = append(out, "--format", "json")
			}
		case jsonViaBool:
			out = append(out, "--json")
		}
	}
	// Added flags go before the terminator, so they are still read as flags.
	return append(out, tail...), nil
}
