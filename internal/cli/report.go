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
	if out.stream {
		return errors.New("a graph report requires a regular file")
	}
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
const reportObjectID = "[0-9a-f]{40}([0-9a-f]{24})?"

var reportMetadata = regexp.MustCompile(
	"^- Repository: `.+`\n" +
		"- Commit: `(?P<commit>" + reportObjectID + ")`\n" +
		"- Tree: `(?P<tree>" + reportObjectID + ")`\n" +
		"- Provider: `" + regexp.QuoteMeta(sem.ProviderName) + "` .*, schema `[0-9]+[.][0-9]+`, profile `(syntax-only|fast|full)`\n" +
		`- Completeness: \*\*(ok|degraded|unsafe)\*\* \((?P<parsed>[0-9]+) of (?P<files>[0-9]+) files parsed, (?P<failures>[0-9]+) partial failures\)` + "\n" +
		`- Graph: \*\*(?P<symbols>[0-9]+) symbols\*\*, \*\*(?P<relations>[0-9]+) relations\*\*$`)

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
	if !legacyReportTables(lines, match) || lines.Err() != nil {
		return refuse()
	}
	return nil
}

var (
	languageRow = regexp.MustCompile(`^\| ([^|]+) \| (semantic|inventory-only|unknown) \| ([1-9][0-9]*) \| ([0-9]+) \|$`)
	countRow    = regexp.MustCompile(`^\| ((?:[^|\\]|\\[|\\])+) \| ([1-9][0-9]*) \|$`)
	moreFiles   = regexp.MustCompile(`^([1-9][0-9]*) more not shown\.$`)
	symbolKind  = regexp.MustCompile(`^[a-z][a-z0-9_]*$`)
	relationKey = regexp.MustCompile(`^[A-Z][A-Z0-9_]*$`)
	warningCode = regexp.MustCompile(`^W_[A-Z0-9_]+$`)
	failureCode = regexp.MustCompile(`^E_[A-Z0-9_]+$`)
)

// Invalid and overflowing numbers cannot be report counts.
func legacyCount(s string) int {
	n, err := strconv.Atoi(s)
	if err != nil || strconv.Itoa(n) != s {
		return -1
	}
	return n
}

func legacyReportTables(lines *bufio.Scanner, metadata []string) bool {
	field := func(name string) string { return metadata[reportMetadata.SubexpIndex(name)] }
	commit, tree := field("commit"), field("tree")
	if len(commit) != len(tree) || strings.Trim(commit, "0") == "" || strings.Trim(tree, "0") == "" {
		return false
	}
	files, parsed := legacyCount(field("files")), legacyCount(field("parsed"))
	symbols, relations := legacyCount(field("symbols")), legacyCount(field("relations"))
	failures := legacyCount(field("failures"))
	if parsed < 0 || parsed > files || symbols < 0 || relations < 0 || failures < 0 {
		return false
	}

	// Every file and symbol belongs to a language. Subtract so overflow
	// cannot make an extra row look consistent with the header.
	leftFiles, leftSymbols := files, symbols
	seen := make(map[string]bool)
	last := symbols
	next := lines.Scan()
	for next && lines.Text() != "" {
		row := languageRow.FindStringSubmatch(lines.Text())
		if row == nil || seen[row[1]] {
			return false
		}
		seen[row[1]] = true
		n, m := legacyCount(row[3]), legacyCount(row[4])
		if n <= 0 || n > leftFiles || m < 0 || m > leftSymbols || m > last {
			return false
		}
		last = m
		leftFiles -= n
		leftSymbols -= m
		next = lines.Scan()
	}
	if leftFiles != 0 || leftSymbols != 0 {
		return false
	}

	heading, ok := legacyNextBlock(lines, next)
	if !ok {
		return false
	}
	sections := []legacyTable{
		{"Symbol kinds", "Kind", symbols, symbolKind},
		{"Relations", "Relation", relations, relationKey},
		{"Top files by symbol count", "File", symbols, nil},
		{"Warnings", "Code", -1, warningCode}, // No warning total in the header.
		{"Partial failures", "Code", failures, failureCode},
	}
	// Accept the compact format that went straight to the file ranking.
	// Otherwise each positive total requires its own complete table.
	if heading == "## Top files by symbol count" {
		sections = sections[2:]
	}
	for _, section := range sections {
		if heading != "## "+section.title {
			if section.total > 0 {
				return false
			}
			continue
		}
		heading, ok = section.read(lines, files)
		if !ok {
			return false
		}
	}
	return heading == ""
}

// After a table, accept EOF or exactly one blank line and another block.
func legacyNextBlock(lines *bufio.Scanner, next bool) (string, bool) {
	if !next {
		return "", lines.Err() == nil
	}
	if lines.Text() != "" || !lines.Scan() || lines.Text() == "" {
		return "", false
	}
	return lines.Text(), true
}

type legacyTable struct {
	title, column string
	total         int
	key           *regexp.Regexp
}

func (table legacyTable) read(lines *bufio.Scanner, files int) (string, bool) {
	for _, want := range []string{"", "| " + table.column + " | Count |", "| --- | --- |"} {
		if !lines.Scan() || lines.Text() != want {
			return "", false
		}
	}
	seen := make(map[string]bool)
	remaining, last := table.total, 0
	next := lines.Scan()
	for next && lines.Text() != "" {
		row := countRow.FindStringSubmatch(lines.Text())
		if row == nil || seen[row[1]] || table.key != nil && !table.key.MatchString(row[1]) {
			return "", false
		}
		n := legacyCount(row[2])
		if n <= 0 || last > 0 && n > last {
			return "", false
		}
		if table.total >= 0 {
			if n > remaining {
				return "", false
			}
			remaining -= n
		}
		seen[row[1]] = true
		last = n
		next = lines.Scan()
	}
	if len(seen) == 0 || table.column == "File" && (len(seen) > 20 || len(seen) > files) {
		return "", false
	}
	block, ok := legacyNextBlock(lines, next)
	if !ok || remaining <= 0 {
		return block, ok
	}
	// Only a full file ranking may omit rows. Each hidden file accounts
	// for at least one symbol and at most as many as the last shown file.
	more := moreFiles.FindStringSubmatch(block)
	if table.column != "File" || len(seen) != 20 || more == nil {
		return "", false
	}
	n := legacyCount(more[1])
	if n <= 0 || n > files-20 || n > remaining || (remaining-1)/n >= last {
		return "", false
	}
	return legacyNextBlock(lines, lines.Scan())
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
