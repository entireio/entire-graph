package sem

import (
	"fmt"
	"io"
	"os"
	"strings"

	"github.com/entireio/entire-graph/internal/termsafe"
)

func writeText(out io.Writer, result Result) {
	styles := newTextStyles(out)
	fmt.Fprintf(out, "%s %s\n\n", styles.title("Semantic changes"), styles.dim(result.Base+".."+result.Head))
	if len(result.Files) == 0 {
		fmt.Fprintln(out, styles.dim("No semantic entity changes detected."))
		if len(result.Warnings) > 0 {
			fmt.Fprintln(out)
		}
	}

	generated := GeneratedFiles(result.Warnings)
	for _, file := range result.Files {
		if file.OldPath != "" && file.OldPath != file.Path {
			fmt.Fprintf(out, "%s %s %s", styles.file(file.OldPath), styles.dim("->"), styles.file(file.Path))
		} else {
			fmt.Fprint(out, styles.file(file.Path))
		}
		switch {
		case file.Language != "" && generated[file.Path]:
			fmt.Fprintf(out, " %s", styles.dim("("+file.Language+", generated)"))
		case file.Language != "":
			fmt.Fprintf(out, " %s", styles.dim("("+file.Language+")"))
		case generated[file.Path]:
			fmt.Fprintf(out, " %s", styles.dim("(generated)"))
		}
		fmt.Fprintln(out)
		for _, change := range file.Changes {
			fmt.Fprintf(out, "  %s\n", styles.describe(change))
		}
		fmt.Fprintln(out)
	}

	listed, rest := SplitChangedNotAnalyzed(result.Warnings)
	writeTextNotAnalyzed(out, styles, listed)
	writeTextWarnings(out, styles, rest)
}

// writeTextNotAnalyzed lists the files the range changed that the diff did not analyze, each
// with the reason and the code of the warning that carries it in --json. They are not repeated
// under Warnings.
func writeTextNotAnalyzed(out io.Writer, styles textStyles, listed []ProviderWarning) {
	if len(listed) == 0 {
		return
	}
	fmt.Fprintln(out, styles.changed("Changed, not analysed"))
	for _, warning := range listed {
		fmt.Fprintf(out, "  %s%s %s\n", styles.file(warning.FilePath), styles.dim(": "+ChangedNotAnalyzedReason(warning)), styles.dim("["+warning.Code+"]"))
	}
	fmt.Fprintln(out)
}

// writeTextWarnings renders result-level warnings (parse failures, ambiguous
// moves) so a suppressed or degraded diff is visible in the default text
// output rather than only in --json. It renders even when there are no file
// changes, since a suppressed parse failure is exactly the case where the diff
// would otherwise look empty.
func writeTextWarnings(out io.Writer, styles textStyles, warnings []ProviderWarning) {
	// A generated file is labelled beside its path instead.
	var kept []ProviderWarning
	for _, warning := range warnings {
		if warning.Code != GeneratedFileCode {
			kept = append(kept, warning)
		}
	}
	warnings = kept
	if len(warnings) == 0 {
		return
	}
	fmt.Fprintln(out, styles.changed("Warnings"))
	for _, warning := range warnings {
		fmt.Fprintf(out, "  %s %s", styles.changed("!"), styles.changed(warning.Code))
		if warning.FilePath != "" {
			fmt.Fprintf(out, " %s", styles.file(warning.FilePath))
		}
		fmt.Fprintln(out)
		if warning.EffectOnCompleteness != "" {
			fmt.Fprintf(out, "    %s\n", styles.dim(warning.EffectOnCompleteness))
		}
		if warning.Detail != "" {
			fmt.Fprintf(out, "    %s\n", styles.dim(warning.Detail))
		}
	}
}

func describe(change EntityChange) string {
	dependents := dependentSuffix(change)
	switch change.Type {
	case "added":
		return fmt.Sprintf("+ %s %s added", change.Kind, change.Name)
	case "removed":
		return fmt.Sprintf("- %s %s removed%s", change.Kind, change.Name, dependents)
	case "renamed":
		return fmt.Sprintf("~ %s %s renamed from %s%s", change.Kind, change.NewName, change.OldName, dependents)
	case "moved":
		return fmt.Sprintf("~ %s %s moved from %s%s", change.Kind, movedName(change), change.OldPath, dependents)
	case "signature_changed":
		return fmt.Sprintf("~ %s %s signature changed%s", change.Kind, change.Name, dependents)
	case "body_changed":
		return fmt.Sprintf("~ %s %s body changed%s", change.Kind, change.Name, dependents)
	case "decoration_changed":
		return fmt.Sprintf("~ %s %s decoration changed%s", change.Kind, change.Name, dependents)
	default:
		return fmt.Sprintf("~ %s %s changed%s", change.Kind, change.Name, dependents)
	}
}

func movedName(change EntityChange) string {
	if change.OldName != "" && change.NewName != "" {
		return fmt.Sprintf("%s (renamed from %s)", change.NewName, change.OldName)
	}
	return change.Name
}

func dependentSuffix(change EntityChange) string {
	if change.Type == "added" {
		return ""
	}
	suffix := fmt.Sprintf(" (%d dependents)", change.DependentsCount)
	if change.DependentsCount == 1 {
		suffix = " (1 dependent)"
	}
	// The dependents scan is always a heuristic (see dependentsEvidenceState); that alone
	// stays silent here so an ordinary diff reads exactly as it always has. It only
	// speaks up when the scan itself hit a real limit -- the count may be missing
	// candidates entirely, not merely imprecise, and the reader needs to know to check.
	if change.DependentsEvidence == EvidenceRequiresVerification {
		suffix += " [requires_verification: dependents scan was incomplete; confirm with a repo-wide search or the tests covering it]"
	}
	return suffix
}

type textStyles struct {
	color bool
}

func newTextStyles(out io.Writer) textStyles {
	return textStyles{color: shouldUseColor(out)}
}

// ShouldUseColor reports whether ANSI styling is appropriate for out, applying the same
// NO_COLOR / FORCE_COLOR / TERM / character-device rules this renderer uses. Exported so other
// renderers in this binary reach the same decision instead of re-deriving it.
func ShouldUseColor(out io.Writer) bool {
	return shouldUseColor(out)
}

func shouldUseColor(out io.Writer) bool {
	if os.Getenv("NO_COLOR") != "" {
		return false
	}
	if os.Getenv("ENTIRE_GRAPH_FORCE_COLOR") != "" || os.Getenv("FORCE_COLOR") != "" {
		return true
	}
	if strings.EqualFold(os.Getenv("TERM"), "dumb") {
		return false
	}
	file, ok := out.(*os.File)
	if !ok {
		return false
	}
	info, err := file.Stat()
	if err != nil {
		return false
	}
	return info.Mode()&os.ModeCharDevice != 0
}

// The SGR codes below are the entire CLI's palette, copied from the entireio/cli
// repo: cmd/entire/cli/palette/palette.go @ bc9a821d (base16 ANSI slots with
// semantic aliases Accent=magenta, Muted=bright black, Success/Error/Warning =
// green/red/yellow). Base16 slots follow the user's terminal theme, so nothing
// needs downsampling and there are no light/dark variants; body text stays
// unstyled so it inverts with the terminal background. If these drift, re-copy
// from that file and update this commit reference.
func (s textStyles) title(value string) string {
	return s.render("1;35", value) // bold palette.Accent (magenta)
}

func (s textStyles) file(value string) string {
	return s.render("1", value)
}

func (s textStyles) dim(value string) string {
	return s.render("90", value) // palette.Muted (bright black)
}

func (s textStyles) added(value string) string {
	return s.render("32", value) // palette.Success (green)
}

func (s textStyles) removed(value string) string {
	return s.render("31", value) // palette.Error (red)
}

func (s textStyles) changed(value string) string {
	return s.render("33", value) // palette.Warning (yellow)
}

// render is the single sink of this renderer: every repository-derived value it
// prints — entity names parsed out of the scanned tree, file paths from git —
// reaches the terminal through here.
//
// Neutralizing BEFORE the color wrap rather than after is what makes the guard
// hold. With color on, the value sits between codes this function opened, so an
// embedded ESC does not merely inject a sequence of its own: it terminates the
// styling mid-string and leaves the terminal in a state the trailing reset was
// never going to close. With color off the value is returned as-is, which is the
// other half of the same hole — hence the escape ahead of both paths.
func (s textStyles) render(code, value string) string {
	value = termsafe.Line(value)
	if !s.color || value == "" {
		return value
	}
	return "\x1b[" + code + "m" + value + "\x1b[0m"
}

func (s textStyles) describe(change EntityChange) string {
	dependents := dependentSuffix(change)
	dependents = s.dim(dependents)
	switch change.Type {
	case "added":
		return fmt.Sprintf("%s %s %s %s", s.added("+"), change.Kind, s.file(change.Name), s.added("added"))
	case "removed":
		return fmt.Sprintf("%s %s %s %s%s", s.removed("-"), change.Kind, s.file(change.Name), s.removed("removed"), dependents)
	case "renamed":
		return fmt.Sprintf("%s %s %s %s %s%s", s.changed("~"), change.Kind, s.file(change.NewName), s.changed("renamed from"), s.file(change.OldName), dependents)
	case "moved":
		return fmt.Sprintf("%s %s %s %s %s%s", s.changed("~"), change.Kind, s.file(movedName(change)), s.changed("moved from"), s.file(change.OldPath), dependents)
	case "signature_changed":
		return fmt.Sprintf("%s %s %s %s%s", s.changed("~"), change.Kind, s.file(change.Name), s.changed("signature changed"), dependents)
	case "body_changed":
		return fmt.Sprintf("%s %s %s %s%s", s.changed("~"), change.Kind, s.file(change.Name), s.changed("body changed"), dependents)
	case "decoration_changed":
		return fmt.Sprintf("%s %s %s %s%s", s.changed("~"), change.Kind, s.file(change.Name), s.changed("decoration changed"), dependents)
	default:
		return fmt.Sprintf("%s %s %s %s%s", s.changed("~"), change.Kind, s.file(change.Name), s.changed("changed"), dependents)
	}
}
