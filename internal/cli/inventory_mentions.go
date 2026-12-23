package cli

import (
	"fmt"
	"regexp"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
)

// UNPARSED FILES THAT MENTION THE SYMBOL
// ======================================
//
// Inventory-only files and component templates can call into JavaScript or
// TypeScript. A mention is a bounded text match and cannot prove a call.

// inventoryMentionDisclosureCode is the warning code. Like the value-reference
// disclosure it is query-scoped, so the completeness banners do not count it.
const inventoryMentionDisclosureCode = "W_INVENTORY_MENTIONS_UNMODELLED"

// inventoryMentionLanguages are inventory-only formats whose files hold code or
// templates that can call into JavaScript and TypeScript.
var inventoryMentionLanguages = map[string]bool{
	"Astro": true, "CoffeeScript": true, "Elm": true, "HTML": true, "Handlebars": true,
	"LiveScript": true, "Mint": true, "Pug": true, "Svelte": true,
}

// inventoryMentionFocusLanguages are the focus languages such files can call.
var inventoryMentionFocusLanguages = map[string]bool{"JavaScript": true, "TypeScript": true, "Vue": true}

// The scan bounds; variables so tests can reach the truncation path.
var (
	inventoryMentionMaxFiles = 2000
	inventoryMentionMaxLines = 400000
	inventoryMentionMaxBytes = 32 << 20
)

const inventoryMentionShown = 5

var jsIdentifierPattern = regexp.MustCompile(`^[A-Za-z_$][A-Za-z0-9_$]*$`)

// The snapshot doesn't carry script byte ranges. Suppress only unambiguous
// leading Svelte JS/TS scripts. After markup starts a script may be nested
// browser code, so leave it visible, as well as any unrecognized script type.
const (
	svelteLanguage  = `(?:js|javascript|ts|typescript)`
	svelteMIME      = `(?:module|(?:text|application)/(?:javascript|ecmascript|typescript))`
	svelteAttribute = `(?:module|generics\s*=\s*(?:"[^"]*"|'[^']*')|context\s*=\s*(?:"module"|'module'|module)` +
		`|lang\s*=\s*(?:"` + svelteLanguage + `"|'` + svelteLanguage + `'|` + svelteLanguage + `)` +
		`|type\s*=\s*(?:"` + svelteMIME + `"|'` + svelteMIME + `'|` + svelteMIME + `))`
)

var (
	svelteScript     = regexp.MustCompile(`(?s)\A\x{FEFF}?\s*<script(?:\s+` + svelteAttribute + `)*\s*>.*?</script\s*>`)
	astroFrontMatter = regexp.MustCompile(`(?ms)\A\x{FEFF}?---[ \t]*\r?\n.*?^---[ \t]*\r?$`)
)

func componentMentionText(language string, lines []string) string {
	source := strings.Join(lines, "\n")
	if language == "Svelte" {
		for {
			script := svelteScript.FindString(source)
			if script == "" {
				return source
			}
			source = source[len(script):]
		}
	}
	return astroFrontMatter.ReplaceAllString(source, "\n")
}

// inventoryMentionDisclosure returns the warning for focus, and false when no
// file that could call it outside the graph mentions it.
func inventoryMentionDisclosure(snapshot sem.ProviderSnapshot, focus neighborEndpoint, read lineReader) (sem.ProviderWarning, bool) {
	// Script symbols keep the component language. The snapshot tier decides
	// whether they can be queried, even when the current engine differs.
	componentScript := (focus.Language == "Svelte" || focus.Language == "Astro") &&
		snapshot.Header.LanguageTiers[focus.Language] == "semantic" &&
		focus.Kind != "component" && focus.Kind != "document"
	if read == nil || focus.External || !(inventoryMentionFocusLanguages[focus.Language] || componentScript) || !jsIdentifierPattern.MatchString(focus.Name) {
		return sem.ProviderWarning{}, false
	}
	var files []sem.FileRecord
	for _, file := range snapshot.Files {
		if file.Language == "Vue" || file.Language == "Svelte" || file.Language == "Astro" || inventoryMentionLanguages[file.Language] && snapshot.Header.LanguageTiers[file.Language] == "inventory-only" {
			files = append(files, file)
		}
	}
	if len(files) == 0 {
		return sem.ProviderWarning{}, false
	}
	sort.Slice(files, func(i, j int) bool { return files[i].Path < files[j].Path })
	mention := regexp.MustCompile(`(^|[^A-Za-z0-9_$])` + regexp.QuoteMeta(focus.Name) + `([^A-Za-z0-9_$]|$)`)
	// A worktree file may grow between indexing and reading. Leave room
	// for the reader's per-file ceiling before starting a mutable read.
	mutable := snapshot.Header.Commit == ""
	for _, warning := range snapshot.Header.Warnings {
		if warning.Code == "W_WORKTREE_SNAPSHOT" {
			mutable = true
		}
	}
	unsupportedScripts := map[string]bool{}
	partialFiles := map[string]bool{}
	for _, failure := range snapshot.Header.PartialFailures {
		partialFiles[failure.FilePath] = true
		if failure.Code == "E_UNSUPPORTED_LANGUAGE" {
			unsupportedScripts[failure.FilePath] = true
		}
	}
	var hits []string
	skipped := 0
	labels := map[string]bool{}
	scannedFiles, scannedLines, scannedBytes, truncated := 0, 0, 0, false
	for _, file := range files {
		// The committed source reader always refuses oversized blobs.
		if !mutable && file.Bytes > callSiteMaxFileBytes {
			skipped++
			continue
		}
		remainingBytes := inventoryMentionMaxBytes - scannedBytes
		remainingLines := inventoryMentionMaxLines - scannedLines
		readBound := file.Bytes
		if mutable {
			readBound = max(readBound, callSiteMaxFileBytes)
		}
		if scannedFiles >= inventoryMentionMaxFiles || remainingBytes <= 0 || remainingLines <= 0 ||
			readBound > remainingBytes || file.Lines > remainingLines {
			truncated = true
			break
		}
		scannedFiles++
		lines, ok := read(file.Path)
		if !ok {
			skipped++
			continue
		}
		// Charge the whole read, including scripts, styles and files with no
		// template. The worktree may have changed since the snapshot was built.
		if len(lines) > remainingLines {
			truncated = true
			break
		}
		size := max(0, len(lines)-1)
		for _, line := range lines {
			size += len(line)
		}
		scannedBytes += max(size, file.Bytes)
		scannedLines += len(lines)
		if scannedBytes > inventoryMentionMaxBytes {
			truncated = true
			break
		}
		label := file.Language
		found := false
		if file.Language == "Vue" && !unsupportedScripts[file.Path] {
			label = "Vue template"
			found = mention.MatchString(sem.VueTemplateBody(strings.Join(lines, "\n")))
		} else if (file.Language == "Svelte" || file.Language == "Astro") && snapshot.Header.LanguageTiers[file.Language] == "semantic" && !partialFiles[file.Path] {
			label += " template"
			found = mention.MatchString(componentMentionText(file.Language, lines))
		} else {
			for _, line := range lines {
				if mention.MatchString(line) {
					found = true
					break
				}
			}
		}
		if found {
			hits = append(hits, file.Path)
			labels[label] = true
		}
	}
	if len(hits) == 0 && skipped == 0 && !truncated {
		return sem.ProviderWarning{}, false
	}
	names := make([]string, 0, len(labels))
	for label := range labels {
		names = append(names, label)
	}
	sort.Strings(names)
	shown := hits
	if len(shown) > inventoryMentionShown {
		shown = shown[:inventoryMentionShown]
	}
	var details []string
	effect := "Some unmodelled files could not be checked for mentions of " + focus.Name + ". Callers and impact may be incomplete."
	if len(hits) > 0 {
		files := "files: " + strings.Join(shown, ", ")
		if more := len(hits) - len(shown); more > 0 {
			files += fmt.Sprintf(" (+%d more)", more)
		}
		details = append(details, files)
		verb := "mention"
		if len(hits) == 1 {
			verb = "mentions"
		}
		effect = fmt.Sprintf("%d file%s (%s) %s %s, but calls written there are not in the graph, so they are missing from its callers and impact",
			len(hits), pluralSuffix(len(hits)), strings.Join(names, ", "), verb, focus.Name)
	}
	if skipped > 0 {
		details = append(details, fmt.Sprintf("skipped %d oversized or unreadable file%s", skipped, pluralSuffix(skipped)))
	}
	if truncated {
		details = append(details, fmt.Sprintf("scan stopped after %d file%s, so more may exist", scannedFiles, pluralSuffix(scannedFiles)))
	}
	return sem.ProviderWarning{
		Code:                 inventoryMentionDisclosureCode,
		Severity:             "info",
		EffectScope:          sem.DiagnosticEffectScope(inventoryMentionDisclosureCode, ""),
		EffectOnCompleteness: effect,
		Detail:               strings.Join(details, "; "),
	}, true
}

// withInventoryMentionDisclosure returns warnings plus the disclosure for focus
// when it applies. The input is never mutated: it is the snapshot's own slice.
func withInventoryMentionDisclosure(warnings []sem.ProviderWarning, snapshot sem.ProviderSnapshot, focus neighborEndpoint, read lineReader) []sem.ProviderWarning {
	disclosure, ok := inventoryMentionDisclosure(snapshot, focus, read)
	if !ok {
		return warnings
	}
	return append(append(make([]sem.ProviderWarning, 0, len(warnings)+1), warnings...), disclosure)
}

// inventoryMentionNote is the one-line agent and text form, rendered from the
// warning so text and JSON cannot disagree, or "" when there is none.
func inventoryMentionNote(warnings []sem.ProviderWarning) string {
	for _, warning := range warnings {
		if warning.Code == inventoryMentionDisclosureCode {
			return "Scan for unmodelled mentions (possible missing callers): " + warning.Detail
		}
	}
	return ""
}
