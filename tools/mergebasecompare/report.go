package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"os"
	"sort"
	"strings"
)

// maxListed caps each listing of the summary; counts are always complete.
const maxListed = 200

// merged is every shard of one comparison.
type merged struct {
	Base, Head  string
	Fixtures    int
	Shards      int
	BaseRecords int
	HeadRecords int
	Seconds     float64 // the slowest shard
	Changes     []change
}

// mergeShards requires exactly one result per shard of one split, all of one
// comparison, that together replayed every fixture.
func mergeShards(results []shardResult) (merged, error) {
	if len(results) == 0 {
		return merged{}, fmt.Errorf("no shard results")
	}
	first := results[0]
	m := merged{Base: first.Base, Head: first.Head, Fixtures: first.Total, Shards: first.Shards}
	seen := map[int]bool{}
	replayed := 0
	for _, r := range results {
		if r.Version != resultVersion {
			return merged{}, fmt.Errorf("shard %d: result version %d, want %d", r.Shard, r.Version, resultVersion)
		}
		if r.Shards != first.Shards || r.Total != first.Total || r.Base != first.Base || r.Head != first.Head {
			return merged{}, fmt.Errorf("shard %d/%d (%s..%s, %d fixtures) is not part of shard %d/%d (%s..%s, %d fixtures)",
				r.Shard, r.Shards, r.Base, r.Head, r.Total, first.Shard, first.Shards, first.Base, first.Head, first.Total)
		}
		if seen[r.Shard] {
			return merged{}, fmt.Errorf("shard %d/%d appears twice", r.Shard, r.Shards)
		}
		seen[r.Shard] = true
		replayed += r.Fixtures
		m.BaseRecords += r.BaseRecords
		m.HeadRecords += r.HeadRecords
		if r.Seconds > m.Seconds {
			m.Seconds = r.Seconds
		}
		m.Changes = append(m.Changes, r.Changes...)
	}
	for i := 0; i < first.Shards; i++ {
		if !seen[i] {
			return merged{}, fmt.Errorf("shard %d/%d is missing", i, first.Shards)
		}
	}
	if replayed != first.Total {
		return merged{}, fmt.Errorf("the shards replayed %d fixtures, want all %d", replayed, first.Total)
	}
	sortChanges(m.Changes)
	return m, nil
}

// outcome is the verdict over a merged comparison.
type outcome struct {
	Blocking []removal // unlisted symbol and relation removals
	Accepted []removal // removals an entry of the change lists
	Other    []change  // removals that do not block and no entry lists
	Unused   []entry   // entries of the change that accept nothing
}

// removal is one record removed from one fixture, in one or more profiles.
type removal struct {
	Fixture  string
	Profiles []string
	Record   string
	Reasons  []string
}

func (r removal) line() string {
	return quoteToken(r.Fixture) + " " + strings.Join(r.Profiles, ",") + " " + r.Record
}

func judge(changes []change, entries []entry) outcome {
	var out outcome
	used := make([]bool, len(entries))
	type key struct{ fixture, record string }
	blocking := map[key]*removal{}
	accepted := map[key]*removal{}
	var blockOrder, acceptOrder []key
	for _, c := range changes {
		if c.Change != "removed" {
			continue
		}
		var reasons []string
		for i, e := range entries {
			if e.covers(c) {
				used[i] = true
				reasons = append(reasons, e.Reason)
			}
		}
		k := key{c.Fixture, c.Record}
		switch {
		case len(reasons) > 0:
			r := accepted[k]
			if r == nil {
				r = &removal{Fixture: c.Fixture, Record: c.Record}
				accepted[k] = r
				acceptOrder = append(acceptOrder, k)
			}
			r.Profiles = append(r.Profiles, c.Profile)
			for _, reason := range reasons {
				if !contains(r.Reasons, reason) {
					r.Reasons = append(r.Reasons, reason)
				}
			}
		case c.blocking():
			r := blocking[k]
			if r == nil {
				r = &removal{Fixture: c.Fixture, Record: c.Record}
				blocking[k] = r
				blockOrder = append(blockOrder, k)
			}
			r.Profiles = append(r.Profiles, c.Profile)
		default:
			out.Other = append(out.Other, c)
		}
	}
	for _, k := range blockOrder {
		out.Blocking = append(out.Blocking, *blocking[k])
	}
	for _, k := range acceptOrder {
		out.Accepted = append(out.Accepted, *accepted[k])
	}
	for i, e := range entries {
		if !used[i] {
			out.Unused = append(out.Unused, e)
		}
	}
	return out
}

func contains(list []string, s string) bool {
	for _, v := range list {
		if v == s {
			return true
		}
	}
	return false
}

// tally counts changes per language and type.
type tally struct{ added, removed, changed int }

func render(w io.Writer, m merged, o outcome) {
	fmt.Fprintf(w, "## Merge-base comparison on the fixture corpus\n\n")
	fmt.Fprintf(w, "Merge base `%s`, head `%s`: %d fixtures in %d profiles (%s); %d records at the merge base, %d at the head. Slowest shard of %d: %.0fs.\n\n",
		m.Base, m.Head, m.Fixtures, len(profiles), strings.Join(profiles, ", "), m.BaseRecords, m.HeadRecords, m.Shards, m.Seconds)
	if len(o.Blocking) == 0 {
		fmt.Fprintf(w, "**Passed.** Every symbol and relation the merge base records is present at the head")
		if len(o.Accepted) > 0 {
			fmt.Fprintf(w, ", apart from %d listed as intended", len(o.Accepted))
		}
		fmt.Fprintf(w, ".\n\n")
	} else {
		fmt.Fprintf(w, "**Failed.** %d symbol or relation records the merge base records are absent at the head and not listed as intended.\n\n", len(o.Blocking))
	}

	counts := map[[2]string]*tally{}
	for _, c := range m.Changes {
		k := [2]string{c.Language, c.Type}
		t := counts[k]
		if t == nil {
			t = &tally{}
			counts[k] = t
		}
		n := c.Count
		if n == 0 {
			n = 1
		}
		switch c.Change {
		case "added":
			t.added += n
		case "removed":
			t.removed += n
		case "changed":
			t.changed += n
		}
	}
	if len(counts) == 0 {
		fmt.Fprintf(w, "No record differs.\n")
	} else {
		keys := make([][2]string, 0, len(counts))
		for k := range counts {
			keys = append(keys, k)
		}
		sort.Slice(keys, func(i, j int) bool {
			if keys[i][0] != keys[j][0] {
				return keys[i][0] < keys[j][0]
			}
			return keys[i][1] < keys[j][1]
		})
		fmt.Fprintf(w, "### Records by language and type\n\nCounted per fixture and profile.\n\n| Language | Type | Added | Removed | Changed |\n|---|---|---:|---:|---:|\n")
		for _, k := range keys {
			t := counts[k]
			fmt.Fprintf(w, "| %s | %s | %d | %d | %d |\n", k[0], k[1], t.added, t.removed, t.changed)
		}
		fmt.Fprintln(w)
	}

	if len(o.Blocking) > 0 {
		fmt.Fprintf(w, "### Removed and not listed as intended\n\n")
		fmt.Fprintf(w, "Each line is `<fixture> <profiles> <record>`. If a removal is intended, add its line, followed by `# <reason>`, to a new file `%s/<trail or pull request number>-<name>.txt` in this change.\n\n```\n", intendedDir)
		for i, r := range o.Blocking {
			if i == maxListed {
				fmt.Fprintf(w, "... and %d more\n", len(o.Blocking)-maxListed)
				break
			}
			fmt.Fprintln(w, r.line())
		}
		fmt.Fprintf(w, "```\n\n")
	}
	if len(o.Accepted) > 0 {
		fmt.Fprintf(w, "### Removed as intended\n\n")
		for i, r := range o.Accepted {
			if i == maxListed {
				fmt.Fprintf(w, "- ... and %d more\n", len(o.Accepted)-maxListed)
				break
			}
			fmt.Fprintf(w, "- `%s`: %s\n", r.line(), strings.Join(r.Reasons, "; "))
		}
		fmt.Fprintln(w)
	}
	if len(o.Unused) > 0 {
		fmt.Fprintf(w, "### Listed as intended but not removed\n\nThese entries of this change match no removed record; check the fixture, profiles and record spelling.\n\n")
		for _, e := range o.Unused {
			fmt.Fprintf(w, "- %s:%d: `%s`\n", e.File, e.Line, e.Text)
		}
		fmt.Fprintln(w)
	}
	// Each change is listed in exactly one place: removals that block or
	// are accepted above, the other removals, changed and added records here.
	other := func(title string, changes []change) {
		var lines []string
		for _, c := range changes {
			line := quoteToken(c.Fixture) + " " + c.Profile + " " + c.Record
			if c.Count > 1 {
				line += fmt.Sprintf(" (x%d)", c.Count)
			}
			if len(c.Fields) > 0 {
				line += " [" + strings.Join(c.Fields, ", ") + "]"
			}
			lines = append(lines, line)
		}
		if len(lines) == 0 {
			return
		}
		fmt.Fprintf(w, "<details><summary>%s (%d)</summary>\n\n```\n", title, len(lines))
		for i, l := range lines {
			if i == maxListed {
				fmt.Fprintf(w, "... and %d more\n", len(lines)-maxListed)
				break
			}
			fmt.Fprintln(w, l)
		}
		fmt.Fprintf(w, "```\n\n</details>\n\n")
	}
	of := func(what string) []change {
		var out []change
		for _, c := range m.Changes {
			if c.Change == what {
				out = append(out, c)
			}
		}
		return out
	}
	other("Other removed records (files, externals, diagnostics, refused builds)", o.Other)
	other("Changed records, with the fields that differ", of("changed"))
	other("Added records", of("added"))
}

// reportFlags are shared by report and run.
type reportFlags struct {
	intendedBase, intendedHead, summary *string
}

func addReportFlags(fs *flag.FlagSet) reportFlags {
	return reportFlags{
		intendedBase: fs.String("intended-base", "", "the merge base's intended removals, a list or a directory of lists such as "+intendedDir+" (entries it holds accept nothing)"),
		intendedHead: fs.String("intended-head", "", "the head's intended removals, a list or a directory of lists"),
		summary:      fs.String("summary", "", "also append the Markdown summary to this file (for example $GITHUB_STEP_SUMMARY)"),
	}
}

func (r reportFlags) report(m merged) (int, error) {
	base, err := readEntries(*r.intendedBase)
	if err != nil {
		return 0, err
	}
	head, err := readEntries(*r.intendedHead)
	if err != nil {
		return 0, err
	}
	o := judge(m.Changes, changeEntries(base, head))
	var b strings.Builder
	render(&b, m, o)
	fmt.Print(b.String())
	if *r.summary != "" {
		f, err := os.OpenFile(*r.summary, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
		if err != nil {
			return 0, err
		}
		_, werr := f.WriteString(b.String())
		if cerr := f.Close(); werr == nil {
			werr = cerr
		}
		if werr != nil {
			return 0, werr
		}
	}
	if len(o.Blocking) > 0 {
		return 1, nil
	}
	return 0, nil
}

func reportCommand(args []string) (int, error) {
	fs := flag.NewFlagSet("report", flag.ContinueOnError)
	r := addReportFlags(fs)
	if err := fs.Parse(args); err != nil {
		return 0, err
	}
	var results []shardResult
	for _, path := range fs.Args() {
		data, err := os.ReadFile(path)
		if err != nil {
			return 0, err
		}
		var res shardResult
		if err := json.Unmarshal(data, &res); err != nil {
			return 0, fmt.Errorf("%s: %w", path, err)
		}
		results = append(results, res)
	}
	m, err := mergeShards(results)
	if err != nil {
		return 0, err
	}
	return r.report(m)
}

func runCommand(args []string) (int, error) {
	fs := flag.NewFlagSet("run", flag.ContinueOnError)
	c := addCollectFlags(fs)
	r := addReportFlags(fs)
	if err := fs.Parse(args); err != nil {
		return 0, err
	}
	res, err := c.collect(context.Background(), 0, 1)
	if err != nil {
		return 0, err
	}
	m, err := mergeShards([]shardResult{res})
	if err != nil {
		return 0, err
	}
	return r.report(m)
}
