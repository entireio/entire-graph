package cli

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

type importScope string

func parseImportScope(value string) (importScope, error) {
	value = strings.TrimPrefix(strings.TrimSuffix(value, "/"), "./")
	// Reject drive prefixes on every host, but allow colons in filenames.
	drive := len(value) >= 2 && value[1] == ':' &&
		('A' <= value[0] && value[0] <= 'Z' || 'a' <= value[0] && value[0] <= 'z')
	if !fs.ValidPath(value) || strings.Contains(value, "\\") || drive {
		return "", errors.New("expected a repository-relative file or directory using /")
	}
	return importScope(value), nil
}

func (s importScope) contains(path string) bool {
	return s == "." || path == string(s) || strings.HasPrefix(path, string(s)+"/")
}

type importCheckFlags struct {
	graphLookupFlags
	from, forbidden importScope
}

func parseCheckImportsFlags(args []string) (importCheckFlags, error) {
	flags := importCheckFlags{graphLookupFlags: newGraphLookupFlags(0)}
	err := flags.parseImportOptions("check-imports", args, func(i int) (int, bool, error) {
		switch args[i] {
		case "--repo":
			if i+1 < len(args) && args[i+1] == "" {
				return i, true, errors.New("check-imports --repo needs a directory")
			}
			return i, false, nil
		case "--from", "--forbid-import":
			value, next, err := searchFlagValue(args, i)
			if err != nil {
				return i, true, err
			}
			scope, err := parseImportScope(value)
			if err != nil {
				return i, true, fmt.Errorf("check-imports %s: %w", args[i], err)
			}
			if args[i] == "--from" {
				flags.from = scope
			} else {
				flags.forbidden = scope
			}
			return next, true, nil
		case "--head", "--worktree", "--no-cache":
			return i, false, nil
		default:
			// Keep the check on its declared single-tree inputs even when
			// other lookups gain options that expand the indexed files.
			if !containsFlag(importValueFlags, args[i]) {
				return i, true, fmt.Errorf("check-imports received unexpected argument %q", args[i])
			}
			return i, false, nil
		}
	})
	if err != nil {
		return flags, err
	}
	if flags.from == "" || flags.forbidden == "" {
		return flags, errors.New("check-imports requires --from and --forbid-import")
	}
	return flags, flags.validateImportOptions("check-imports")
}

type importViolation struct {
	From string `json:"from"`
	To   string `json:"to"`
}

type importCheckResponse struct {
	From            importScope             `json:"from"`
	ForbidImport    importScope             `json:"forbid_import"`
	Violations      []importViolation       `json:"violations"`
	Missing         []importScope           `json:"missing,omitempty"`
	Incomplete      bool                    `json:"incomplete"`
	PartialFailures []sem.PartialFailure    `json:"partial_failures"`
	Completeness    *sem.CompletenessReport `json:"completeness,omitempty"`
	Warnings        []sem.ProviderWarning   `json:"warnings,omitempty"`
	NextSteps       []nextStep              `json:"next_steps,omitempty"`
}

func runCheckImports(ctx context.Context, opts Options, args []string) error {
	flags, err := parseCheckImportsFlags(args)
	if err != nil {
		return err
	}
	// A rule covers one tree. Resolve the repository without opting into
	// child checkouts through local configuration.
	repo, err := resolveRepo(ctx, opts.Env, flags.Repo)
	if err != nil {
		return err
	}
	snapshot, _, err := loadRepoLookupSnapshot(ctx, opts, repo, flags.graphLookupFlags)
	if err != nil {
		return err
	}
	response := buildImportCheck(ctx, snapshot, flags)
	return response.write(opts, flags.Format)
}

func buildImportCheck(ctx context.Context, snapshot sem.ProviderSnapshot, flags importCheckFlags) importCheckResponse {
	paths, edges := fileImports(snapshot)
	r := importCheckResponse{Completeness: walkCompleteness(snapshot),
		From: flags.from, ForbidImport: flags.forbidden,
		Violations: []importViolation{}, PartialFailures: []sem.PartialFailure{},
	}
	for _, edge := range edges {
		if r.From.contains(edge.From) && r.ForbidImport.contains(edge.To) {
			r.Violations = append(r.Violations, importViolation{From: edge.From, To: edge.To})
		}
	}
	if len(r.Violations) > 0 {
		args := append([]string{"file", "--path", r.Violations[0].From}, flags.view().args()...)
		r.NextSteps = []nextStep{newNextStep("inspect the importing file", args...)}
	}
	inScope := func(path string) bool { return r.From.contains(path) || r.ForbidImport.contains(path) }
	r.Warnings = withHeadDriftWarnings(ctx, snapshot.Header.RepoRoot, committedTree(snapshot), lookupWarnings(snapshot), func() []string {
		var relevant []string
		for _, path := range paths {
			if inScope(path) {
				relevant = append(relevant, path)
			}
		}
		return relevant
	})
	for _, f := range snapshot.Header.PartialFailures {
		if f.EffectScope != sem.EffectScopeFile || inScope(f.FilePath) {
			r.PartialFailures = append(r.PartialFailures, f)
		}
	}
	// Only a complete inventory can establish that a scope is absent. A
	// parse failure can affect the imports without hiding the file itself.
	inventoryIncomplete := slices.ContainsFunc(r.Warnings, sem.ProviderWarning.MayOmitFiles)
	r.Incomplete = inventoryIncomplete || len(r.PartialFailures) > 0
	if !inventoryIncomplete {
		for _, scope := range []importScope{r.From, r.ForbidImport} {
			if !slices.ContainsFunc(paths, scope.contains) {
				r.Missing = append(r.Missing, scope)
			}
		}
	}
	return r
}

func (r importCheckResponse) write(opts Options, format string) error {
	if format == "json" {
		if err := writeLookupJSON(opts.Stdout, r); err != nil {
			return err
		}
	} else if err := r.writeText(opts); err != nil {
		return err
	}
	switch {
	case len(r.Violations) > 0:
		return &ResultError{Code: ExitThreshold, Reason: "check-imports: forbidden imports found"}
	case len(r.Missing) > 0:
		return noMatchError("check-imports", "unmatched rule path")
	case r.Incomplete:
		return &ResultError{Code: ExitIncomplete, Reason: "check-imports: incomplete import coverage"}
	}
	return nil
}

func (r importCheckResponse) writeText(opts Options) error {
	diagnostics := &errCapturingWriter{w: opts.Stderr}
	for _, f := range r.PartialFailures {
		fmt.Fprintf(diagnostics, "Incomplete: %s %q\n", termsafe.Line(f.Code), f.FilePath)
	}
	for _, w := range r.Warnings {
		label := "Warning"
		if w.MayOmitFiles() {
			label = "Incomplete"
		}
		fmt.Fprintf(diagnostics, "%s: %s", label, termsafe.Line(w.Code))
		if w.FilePath != "" {
			fmt.Fprintf(diagnostics, " %q", w.FilePath)
		}
		if w.Detail != "" {
			fmt.Fprintf(diagnostics, " (%s)", termsafe.Line(w.Detail))
		}
		fmt.Fprintln(diagnostics)
	}
	for _, scope := range r.Missing {
		fmt.Fprintf(diagnostics, "No indexed files at %q\n", scope)
	}
	if diagnostics.err != nil {
		return diagnostics.err
	}
	for _, pair := range r.Violations {
		if _, err := fmt.Fprintf(opts.Stdout, "%q -> %q\n", pair.From, pair.To); err != nil {
			return err
		}
	}
	return nil
}
