package cli

import (
	"bufio"
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"regexp"
	"sort"
	"strconv"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

func writeReportFile(ctx context.Context, repo, path, report string, force bool) error {
	out, err := openOutputFile(ctx, repo, path, 0o644)
	if err != nil {
		return err
	}
	defer out.discard()
	if _, err := io.WriteString(out, report); err != nil {
		return err
	}
	var check func(io.Reader) error
	if !force {
		check = requireGraphReport
	}
	return out.publish(ctx, check)
}

// A checksum lets us preserve even edits that look exactly like count rows.
// It covers the Markdown body, excluding the fixed title and this comment.
const reportChecksum = "<!-- entire-graph report %x -->"

// Reports predating Markdown escaping have the same object IDs, provider
// metadata and numeric summaries. Headings alone also match handwritten
// templates, which must never authorize replacement.
const reportObjectID = "`[0-9a-f]{40}([0-9a-f]{24})?`"

var reportMetadata = regexp.MustCompile(
	"^- Repository: `.+`\n" +
		"- Commit: " + reportObjectID + "\n" +
		"- Tree: " + reportObjectID + "\n" +
		"- Provider: `" + regexp.QuoteMeta(sem.ProviderName) + "` .*, schema `[0-9]+[.][0-9]+`, profile `(syntax-only|fast|full)`\n" +
		`- Completeness: \*\*[^*]+\*\* \([0-9]+ of [0-9]+ files parsed, [0-9]+ partial failures\)` + "\n" +
		`- Graph: \*\*(?P<symbols>[0-9]+) symbols\*\*, \*\*[0-9]+ relations\*\*$`)

func requireGraphReport(previous io.Reader) error {
	lines := bufio.NewScanner(previous)
	refuse := func() error {
		return errors.Join(errors.New("file is not an unmodified graph report. Use --force-report to replace it"), lines.Err())
	}
	expect := func(want string) bool { return lines.Scan() && lines.Text() == want }
	if !expect("# Graph report") || !expect("") || !lines.Scan() {
		return refuse()
	}
	if strings.HasPrefix(lines.Text(), "<!--") {
		stamp := lines.Text()
		digest := sha256.New()
		for lines.Scan() {
			digest.Write(lines.Bytes())
			digest.Write([]byte{'\n'})
		}
		if lines.Err() != nil || stamp != fmt.Sprintf(reportChecksum, digest.Sum(nil)) {
			return refuse()
		}
		return nil
	}

	// Older reports have no checksum. Require the original section order,
	// column headings and row shapes, including the top-file count limit.
	var metadata [6]string
	metadata[0] = lines.Text()
	for i := 1; i < len(metadata); i++ {
		if !lines.Scan() {
			return refuse()
		}
		metadata[i] = lines.Text()
	}
	match := reportMetadata.FindStringSubmatch(strings.Join(metadata[:], "\n"))
	if match == nil ||
		!expect("") || !expect("## Languages") || !expect("") ||
		!expect("| Language | Tier | Files | Symbols |") || !expect("| --- | --- | --- | --- |") {
		return refuse()
	}
	symbols, err := strconv.Atoi(match[reportMetadata.SubexpIndex("symbols")])
	if err != nil || !legacyReportTables(lines, symbols) || lines.Err() != nil {
		return refuse()
	}
	return nil
}

var (
	languageRow = regexp.MustCompile(`^\| [^|]+ \| [^|]+ \| [0-9]+ \| [0-9]+ \|$`)
	countRow    = regexp.MustCompile(`^\| .+ \| ([0-9]+) \|$`)
	moreFiles   = regexp.MustCompile(`^[1-9][0-9]* more not shown\.$`)
)

func legacyReportTables(lines *bufio.Scanner, symbols int) bool {
	sections := []struct{ title, column string }{
		{"Symbol kinds", "Kind"}, {"Relations", "Relation"}, {"Top files by symbol count", "File"},
		{"Warnings", "Code"}, {"Partial failures", "Code"},
	}
	next := lines.Scan()
	for next && languageRow.Match(lines.Bytes()) {
		next = lines.Scan()
	}
	for _, section := range sections {
		if !next {
			return true
		}
		if lines.Text() == "" {
			if !lines.Scan() {
				return false
			}
		}
		if lines.Text() != "## "+section.title {
			continue
		}
		for _, want := range []string{"", "| " + section.column + " | Count |", "| --- | --- |"} {
			if !lines.Scan() || lines.Text() != want {
				return false
			}
		}
		rows := 0
		for next = lines.Scan(); next && lines.Text() != ""; next = lines.Scan() {
			row := countRow.FindStringSubmatch(lines.Text())
			if row == nil {
				return false
			}
			rows++
			if section.column == "File" {
				n, err := strconv.Atoi(row[1])
				if err != nil || n == 0 || n > symbols || rows > 20 {
					return false
				}
				symbols -= n
			}
		}
		if rows == 0 {
			return false
		}
		if section.column == "File" && rows == 20 && next {
			next = lines.Scan()
			if next && moreFiles.Match(lines.Bytes()) {
				next = lines.Scan()
			}
		}
	}
	return !next
}

// renderGraphReport renders a snapshot as GRAPH_REPORT.md: the thirty-second
// answer to "what did this tool find in my repository?", for a human deciding
// whether to keep it. It is a pure projection of the summary a snapshot already
// carries — no re-parsing, no second pass over source, no network — and every map
// is sorted before printing, so the same snapshot always renders the same bytes.
func renderGraphReport(header sem.SnapshotHeader, counts sem.IndexSymbolCounts) string {
	stats := header.Stats
	var out strings.Builder
	out.WriteByte('\n')
	code := func(value string) string { return codeSpan(termsafe.Line(value)) }
	fmt.Fprintf(&out, "- Repository: %s\n- Commit: %s\n- Tree: %s\n",
		code(header.RepoKey), code(header.Commit), code(header.Tree))
	fmt.Fprintf(&out, "- Provider: %s %s, schema %s, profile %s\n",
		code(header.Provider), markdownTableCell(header.ProviderVersion), code(header.SchemaVersion), code(header.Profile))
	fmt.Fprintf(&out, "- Completeness: **%s** (%d of %d files parsed, %d partial failures)\n",
		markdownTableCell(stats.CompletenessLevel), stats.ParsedFiles, stats.Files, stats.PartialFailures)
	fmt.Fprintf(&out, "- Graph: **%d symbols**, **%d relations**\n", stats.Symbols, stats.Relations)

	// Languages carry their fidelity tier, because counting an inventory-only
	// language as semantic coverage is the misreading this table exists to prevent.
	out.WriteString("\n## Languages\n\n| Language | Tier | Files | Symbols |\n| --- | --- | --- | --- |\n")
	names := make([]string, 0, len(header.Completeness.Languages))
	for name := range header.Completeness.Languages {
		names = append(names, name)
	}
	sort.Slice(names, func(i, j int) bool {
		left, right := header.Completeness.Languages[names[i]], header.Completeness.Languages[names[j]]
		if left.Symbols != right.Symbols {
			return left.Symbols > right.Symbols
		}
		return names[i] < names[j]
	})
	for _, name := range names {
		tier := header.LanguageTiers[name]
		if tier == "" {
			tier = "unknown"
		}
		completeness := header.Completeness.Languages[name]
		fmt.Fprintf(&out, "| %s | %s | %d | %d |\n", markdownTableCell(name), markdownTableCell(tier), completeness.Files, completeness.Symbols)
	}

	writeCountTable(&out, "Symbol kinds", "Kind", counts.Kinds, 0)
	writeCountTable(&out, "Relations", "Relation", header.Completeness.Relations, 0)
	writeCountTable(&out, "Top files by symbol count", "File", counts.Files, 20)
	writeCountTable(&out, "Warnings", "Code", countBy(len(header.Warnings), func(i int) string {
		return header.Warnings[i].Code
	}), 0)
	writeCountTable(&out, "Partial failures", "Code", countBy(len(header.PartialFailures), func(i int) string {
		return header.PartialFailures[i].Code
	}), 0)
	body := out.String()
	return "# Graph report\n\n" + fmt.Sprintf(reportChecksum, sha256.Sum256([]byte(body))) + "\n" + body
}

func markdownTableCell(value string) string {
	return escapeMarkdown(termsafe.Line(value), true)
}

// countBy tallies one field read from each of n records.
func countBy(n int, value func(int) string) map[string]int {
	counts := make(map[string]int)
	for i := 0; i < n; i++ {
		if key := value(i); key != "" {
			counts[key]++
		}
	}
	return counts
}

// writeCountTable prints one count table, ordered by count descending then key
// ascending so ties cannot reorder between runs. limit caps the rows (0 = all)
// and any omitted remainder is stated rather than silently dropped. An empty map
// prints nothing, so a clean repository has no empty warning sections.
func writeCountTable(out *strings.Builder, title, keyHeader string, counts map[string]int, limit int) {
	if len(counts) == 0 {
		return
	}
	keys := make([]string, 0, len(counts))
	for key := range counts {
		keys = append(keys, key)
	}
	sort.Slice(keys, func(i, j int) bool {
		if counts[keys[i]] != counts[keys[j]] {
			return counts[keys[i]] > counts[keys[j]]
		}
		return keys[i] < keys[j]
	})
	fmt.Fprintf(out, "\n## %s\n\n| %s | Count |\n| --- | --- |\n", title, keyHeader)
	shown := keys
	if limit > 0 && len(shown) > limit {
		shown = shown[:limit]
	}
	for _, key := range shown {
		// Counting stays on the raw key so escaping cannot merge two files into one row.
		fmt.Fprintf(out, "| %s | %d |\n", markdownTableCell(key), counts[key])
	}
	if len(shown) < len(keys) {
		fmt.Fprintf(out, "\n%d more not shown.\n", len(keys)-len(shown))
	}
}
