package cli

import (
	"cmp"
	"fmt"
	"io"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// riskMarkdownMaxBytes keeps a summary under GitHub's 65,536-character limit
// for a comment body, with room for a caller's own marker line.
const riskMarkdownMaxBytes = 60000

// riskMarkdownValueRunes caps one repository-derived value (a name or path)
// so a single pathological identifier cannot crowd out the rest.
const riskMarkdownValueRunes = 200

// riskMarkdownTruncationNoteBytes bounds the "Summary truncated" line.
const riskMarkdownTruncationNoteBytes = 160

// riskMarkdownTextRunes caps one sentence of prose, which can quote values.
const riskMarkdownTextRunes = 1000

// riskMarkdownTableRows and riskMarkdownListItems bound the per-section
// output; the counts of what was left out are printed instead.
const (
	riskMarkdownTableRows = 50
	riskMarkdownListItems = 20
)

// writeRiskMarkdown renders the report as GitHub-flavoured Markdown for a
// pull-request comment or a job summary. Every value read from the
// repository (names, paths, warning details) is escaped, so a symbol name
// cannot inject Markdown, HTML or an @mention. The output is built from
// self-contained chunks and stops at a chunk boundary when it would exceed
// riskMarkdownMaxBytes, so a cut never leaves an open table or <details>.
func writeRiskMarkdown(out io.Writer, report riskReport) error {
	var chunks []string
	add := func(format string, args ...any) { chunks = append(chunks, fmt.Sprintf(format, args...)) }

	add("## %s Change risk: %s\n", riskIcon(report.OverallRisk), riskLabel(report.OverallRisk))
	if gate := report.Gate; gate != nil {
		var b strings.Builder
		icon := "✅"
		if gate.Failed {
			icon = "❌"
		}
		var thresholds []string
		for _, threshold := range gate.thresholdList() {
			thresholds = append(thresholds, mdCode(threshold))
		}
		fmt.Fprintf(&b, "%s **Gate %s** (%s)\n", icon, strings.ToLower(gate.verdict()), strings.Join(thresholds, ", "))
		for i, reason := range gate.Reasons {
			if i == riskMarkdownListItems {
				fmt.Fprintf(&b, "- … and %d more reason%s\n", len(gate.Reasons)-i, plural(len(gate.Reasons)-i))
				break
			}
			fmt.Fprintf(&b, "- %s\n", mdText(reason))
		}
		for _, note := range gate.Notes {
			fmt.Fprintf(&b, "- Note: %s\n", mdText(note))
		}
		chunks = append(chunks, b.String())
	}
	var scope strings.Builder
	fmt.Fprintf(&scope, "%d entit%s changed, %d analyzed", report.EntitiesChanged, pluralY(report.EntitiesChanged), report.EntitiesAnalyzed)
	if report.EntitiesNotAssessed > 0 {
		fmt.Fprintf(&scope, ", %d not assessed", report.EntitiesNotAssessed)
	}
	if report.EntitiesSkipped > 0 {
		fmt.Fprintf(&scope, ", %d skipped by --max-entities", report.EntitiesSkipped)
	}
	if report.Checkpoint != "" {
		fmt.Fprintf(&scope, ". Checkpoint %s.", mdCode(report.Checkpoint))
	} else {
		fmt.Fprintf(&scope, ". Base %s, head %s.", mdCode(report.Base), mdCode(report.Head))
	}
	add("%s\n", scope.String())
	if report.NotAssessedReason != "" {
		add("Not assessed: %s\n", mdText(report.NotAssessedReason))
	}

	if len(report.Entries) > 0 {
		unresolved := false
		var table strings.Builder
		table.WriteString("| Risk | Entity | Change | Location | Direct callers | Used as a type by | Test callers |\n")
		table.WriteString("| --- | --- | --- | --- | ---: | ---: | ---: |\n")
		for i, entry := range report.Entries {
			if i == riskMarkdownTableRows {
				break
			}
			callers, consumers, tests := "—", "—", "—"
			if entry.GraphResolved {
				callers = strconv.Itoa(entry.Evidence.DirectCallers)
				consumers = strconv.Itoa(entry.Evidence.IncomingTypeConsumers)
				tests = strconv.Itoa(entry.Evidence.TestCallers)
			} else {
				unresolved = true
			}
			change := mdCode(entry.ChangeType)
			if entry.Generated {
				change += " (generated)"
			}
			fmt.Fprintf(&table, "| %s %s | %s | %s | %s | %s | %s | %s |\n", riskIcon(entry.Level), riskLabel(entry.Level), mdCell(entry.Name), change, mdCell(riskEntryLocation(entry)), callers, consumers, tests)
		}
		if more := len(report.Entries) - riskMarkdownTableRows; more > 0 {
			fmt.Fprintf(&table, "\n%d more entit%s not shown.\n", more, pluralY(more))
		}
		chunks = append(chunks, table.String())
		if unresolved {
			add("— means the graph did not resolve the entity in the current snapshot; see its evidence below.\n")
		}
		for i, entry := range report.Entries {
			if i == riskMarkdownTableRows {
				break
			}
			chunks = append(chunks, riskMarkdownEntryDetails(entry))
		}
	}

	if len(report.RecommendedTests) > 0 {
		var b strings.Builder
		fmt.Fprintf(&b, "### Recommended tests (%d)\n\nFrom graph caller and co-change paths; verify by running them.\n\n", len(report.RecommendedTests))
		writeMarkdownList(&b, report.RecommendedTests, mdCode)
		chunks = append(chunks, b.String())
	}

	listed, split := sem.SplitChangedNotAnalyzed(report.Warnings)
	if len(listed) > 0 {
		var b strings.Builder
		fmt.Fprintf(&b, "<details><summary>Changed, not analysed (%d)</summary>\n\n", len(listed))
		lines := make([]string, 0, len(listed))
		for _, warning := range listed {
			lines = append(lines, mdCode(warning.FilePath)+": "+mdText(sem.ChangedNotAnalyzedReason(warning)))
		}
		writeMarkdownList(&b, lines, func(s string) string { return s })
		b.WriteString("\n</details>\n")
		chunks = append(chunks, b.String())
	}
	var warnings []string
	for _, warning := range split {
		if warning.Code == sem.GeneratedFileCode {
			continue
		}
		line := mdCode(warning.Code)
		if warning.FilePath != "" {
			line += " " + mdCode(warning.FilePath)
		}
		if warning.Detail != "" {
			line += ": " + mdText(warning.Detail)
		}
		warnings = append(warnings, line)
	}
	for _, failure := range report.PartialFailures {
		line := "partial failure " + mdCode(failure.Code)
		if failure.FilePath != "" {
			line += " " + mdCode(failure.FilePath)
		}
		if detail := cmp.Or(failure.Detail, failure.EffectOnCompleteness); detail != "" {
			line += ": " + mdText(detail)
		}
		warnings = append(warnings, line)
	}
	if report.PartialFailuresOmitted > 0 {
		warnings = append(warnings, mdText(fmt.Sprintf("and %d more file%s the graph could not fully read", report.PartialFailuresOmitted, plural(report.PartialFailuresOmitted))))
	}
	if len(report.PartialFailures) > 0 && report.PartialFailureScope == "repository" {
		warnings = append(warnings, "None of these files can hold a caller or consumer of an assessed entity.")
	}
	if len(warnings) > 0 {
		var b strings.Builder
		fmt.Fprintf(&b, "<details><summary>Warnings (%d)</summary>\n\n", len(warnings))
		writeMarkdownList(&b, warnings, func(s string) string { return s })
		b.WriteString("\n</details>\n")
		chunks = append(chunks, b.String())
	}
	if len(report.Limitations) > 0 {
		var b strings.Builder
		b.WriteString("**Limitations**\n\n")
		writeMarkdownList(&b, report.Limitations, mdText)
		chunks = append(chunks, b.String())
	}
	add("<sub>Entire Graph risk report. Graph counts are static evidence and can be incomplete; the level is the tool's inference from them.</sub>\n")

	var body strings.Builder
	footer := chunks[len(chunks)-1]
	for i, chunk := range chunks {
		last := i == len(chunks)-1
		// Keep room for the truncation note and the footer after any chunk.
		if !last && body.Len()+len(chunk)+1+riskMarkdownTruncationNoteBytes+len(footer) > riskMarkdownMaxBytes {
			fmt.Fprintf(&body, "_Summary truncated: %d more section%s did not fit in one comment. Run `entire graph risk` for the full report._\n\n", len(chunks)-1-i, plural(len(chunks)-1-i))
			body.WriteString(footer)
			break
		}
		body.WriteString(chunk)
		if !last {
			body.WriteString("\n")
		}
	}
	_, err := io.WriteString(out, body.String())
	return err
}

func riskMarkdownEntryDetails(entry riskEntry) string {
	var b strings.Builder
	fmt.Fprintf(&b, "<details><summary>%s %s</summary>\n\n", riskIcon(entry.Level), mdHTML(mdValue(entry.Name)+" ["+entry.ChangeType+"]"))
	if entry.GraphResolved {
		// The inference and level count type relations in both directions
		// (the types the entity uses too); the table and the gate count only
		// the symbols that use it. Say both, so the two numbers agree.
		fmt.Fprintf(&b, "Graph evidence: %d direct caller%s; used as a type by %d symbol%s; %d type relation%s in both directions, which the inference counts as type consumers.\n\n",
			entry.Evidence.DirectCallers, plural(entry.Evidence.DirectCallers), entry.Evidence.IncomingTypeConsumers, plural(entry.Evidence.IncomingTypeConsumers), entry.Evidence.TypeConsumers, plural(entry.Evidence.TypeConsumers))
	}
	fmt.Fprintf(&b, "Inference: %s\n", mdText(entry.Inference))
	if len(entry.Evidence.TopCallers) > 0 {
		b.WriteString("\nCallers:\n\n")
		lines := make([]string, 0, len(entry.Evidence.TopCallers))
		for _, caller := range entry.Evidence.TopCallers {
			lines = append(lines, mdCode(fmt.Sprintf("%s:%d", caller.FilePath, caller.StartLine))+" "+mdCode(caller.Name))
		}
		writeMarkdownList(&b, lines, func(s string) string { return s })
	}
	if len(entry.Evidence.TopTestCallers) > 0 {
		b.WriteString("\nTest code that calls it (not counted as callers):\n\n")
		lines := make([]string, 0, len(entry.Evidence.TopTestCallers))
		for _, caller := range entry.Evidence.TopTestCallers {
			lines = append(lines, mdCode(fmt.Sprintf("%s:%d", caller.FilePath, caller.StartLine))+" "+mdCode(caller.Name))
		}
		writeMarkdownList(&b, lines, func(s string) string { return s })
	}
	for _, limitation := range entry.Limitations {
		fmt.Fprintf(&b, "\nLimitation: %s\n", mdText(limitation))
	}
	b.WriteString("\n</details>\n")
	return b.String()
}

// writeMarkdownList writes at most riskMarkdownListItems bullets and counts
// the rest.
func writeMarkdownList(b *strings.Builder, items []string, render func(string) string) {
	for i, item := range items {
		if i == riskMarkdownListItems {
			fmt.Fprintf(b, "- … and %d more\n", len(items)-i)
			return
		}
		fmt.Fprintf(b, "- %s\n", render(item))
	}
}

// mdValue makes one repository-derived value a single bounded line.
func mdValue(value string) string {
	return capRunes(termsafe.Line(value), riskMarkdownValueRunes)
}

func capRunes(value string, limit int) string {
	if utf8.RuneCountInString(value) > limit {
		value = string([]rune(value)[:limit]) + "…"
	}
	return value
}

// mdCell renders value for a table cell. GFM splits a row at every pipe a
// backslash does not escape before it parses code spans, so a pipe in a code
// span is written \| (and only cells use mdCell: elsewhere the backslash would
// show). A backslash in the value would make that \\|, an escaped backslash
// followed by a cell boundary, so such a value is written as escaped prose
// instead, where mdText escapes the backslash and the pipe alike.
func mdCell(value string) string {
	value = mdValue(value)
	if strings.Contains(value, "\\") {
		return mdText(value)
	}
	return codeSpan(strings.ReplaceAll(value, "|", "\\|"))
}

// mdCode renders value as an inline code span. Inside a code span GitHub
// does not turn @name or #1 into links.
func mdCode(value string) string {
	return codeSpan(mdValue(value))
}

// codeSpan fences value with one backtick more than its longest run.
func codeSpan(value string) string {
	if value == "" {
		return "` `"
	}
	longest, run := 0, 0
	for _, r := range value {
		if r == '`' {
			run++
			longest = max(longest, run)
		} else {
			run = 0
		}
	}
	fence := strings.Repeat("`", longest+1)
	if strings.HasPrefix(value, "`") || strings.HasSuffix(value, "`") {
		value = " " + value + " "
	}
	return fence + value + fence
}

// mdText escapes prose that can carry repository-derived values. Every ASCII
// punctuation character is backslash-escaped (CommonMark allows that for all
// of them), which neutralises emphasis, links, tables and #references; < > &
// are written as entities, since a raw tag is HTML before it is Markdown. An
// @ is followed by a zero-width space: GitHub resolves mentions in the
// rendered text, after a backslash escape is gone.
func mdText(value string) string {
	return escapeMarkdown(capRunes(termsafe.Line(value), riskMarkdownTextRunes), false)
}

// escapeMarkdown handles repository text in both reports and review prose.
// File names in report tables keep readable path separators and extensions.
// Break URL prefixes there with entities so they cannot become bare links.
func escapeMarkdown(value string, reportCell bool) string {
	var b strings.Builder
	b.Grow(len(value) + len(value)/4)
	for i, r := range value {
		switch {
		case r == '<':
			b.WriteString("&lt;")
		case r == '>':
			b.WriteString("&gt;")
		case r == '&':
			b.WriteString("&amp;")
		case r == '@':
			b.WriteString("@\u200b")
		case reportCell && r == ':':
			b.WriteString("&#58;")
		case reportCell && r == '.' && i >= 3 && strings.EqualFold(value[i-3:i], "www"):
			b.WriteString("&#46;")
		case reportCell && strings.ContainsRune("./-=", r):
			b.WriteRune(r)
		case r < 0x80 && strings.ContainsRune("!\"#$%'()*+,-./:;=?[\\]^_`{|}~", r):
			b.WriteByte('\\')
			b.WriteRune(r)
		default:
			b.WriteRune(r)
		}
	}
	return b.String()
}

// mdHTML escapes a value placed inside an HTML element such as <summary>,
// where GitHub does not parse Markdown, so a backslash would show literally.
func mdHTML(value string) string {
	value = termsafe.Line(value)
	return strings.NewReplacer("&", "&amp;", "<", "&lt;", ">", "&gt;", "\"", "&quot;", "@", "@\u200b").Replace(value)
}
