// Command graph-check rejects direct imports across a repository boundary.
package main

import (
	"bufio"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"maps"
	"os"
	"os/signal"
	"slices"
	"strings"
	"syscall"

	"github.com/entireio/entire-graph/internal/cli"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// Set with -ldflags "-X main.version=..." like the graph CLI.
var version = "dev"

func main() {
	sem.SetBuildVersion(version)
	// A closed stdout or stderr pipe must reach the write error path.
	signal.Ignore(syscall.SIGPIPE)
	os.Exit(run(context.Background(), os.Args[1:], os.Stdout, os.Stderr))
}

// A scope matches a whole file or directory, never a partial path component.
type scope struct {
	path  string
	files map[string]bool
}

func (s *scope) set(value string) error {
	if s.path != "" {
		return errors.New("specify only once")
	}
	value = strings.TrimPrefix(strings.TrimSuffix(value, "/"), "./")
	// Reject drive prefixes on every host, but allow colons in filenames.
	drive := len(value) >= 2 && value[1] == ':' &&
		('A' <= value[0] && value[0] <= 'Z' || 'a' <= value[0] && value[0] <= 'z')
	if !fs.ValidPath(value) || strings.Contains(value, "\\") || drive {
		return errors.New("expected a repository-relative file or directory using /")
	}
	s.path, s.files = value, make(map[string]bool)
	return nil
}

func (s scope) contains(path string) bool {
	return s.path == "." || path == s.path || strings.HasPrefix(path, s.path+"/")
}

type rule struct {
	from, forbidden scope
	paths           map[string]string
	violations      map[string]bool
	summary         sem.SnapshotSummary
}

func newRule() *rule {
	return &rule{paths: make(map[string]string), violations: make(map[string]bool)}
}

// StreamSnapshot emits files and symbols before relations. Keep only local
// endpoints in the two scopes. External IDs and unresolved names never match.
func (r *rule) observe(record any) error {
	switch v := record.(type) {
	case sem.FileRecord:
		for _, s := range []scope{r.from, r.forbidden} {
			if s.contains(v.Path) {
				s.files[v.Path] = true
				r.paths[v.ID] = v.Path
			}
		}
	case sem.SymbolRecord:
		if r.from.files[v.FilePath] || r.forbidden.files[v.FilePath] {
			r.paths[v.ID] = v.FilePath
		}
	case sem.RelationRecord:
		if v.Type == "IMPORTS" {
			from, to := r.paths[v.FromID], r.paths[v.ToID]
			if r.from.files[from] && r.forbidden.files[to] {
				r.violations[fmt.Sprintf("%q -> %q", from, to)] = true
			}
		}
	case sem.SnapshotSummary:
		r.summary = v
	}
	return nil
}

func run(ctx context.Context, args []string, out, stderr io.Writer) (code int) {
	// flag.PrintDefaults and Usage cannot return errors. Flush the shared
	// diagnostic writer on every exit, including successful --help.
	errOut := bufio.NewWriter(stderr)
	defer func() {
		if errOut.Flush() != nil {
			code = cli.ExitError
		}
	}()
	flags := flag.NewFlagSet("graph-check", flag.ContinueOnError)
	flags.SetOutput(errOut)
	flags.Usage = func() {
		fmt.Fprintln(errOut, "Usage: graph-check [--repo DIR] --from PATH --forbid-import PATH")
		fmt.Fprintln(errOut, "List direct imports across this working-tree boundary, one file pair per line.")
		fmt.Fprintf(errOut, "Exit 0 for no violations, %d for violations, %d for incomplete coverage (always strict), %d for no match, %d for errors.\n",
			cli.ExitThreshold, cli.ExitIncomplete, cli.ExitNoMatch, cli.ExitError)
		flags.PrintDefaults()
	}
	var repo string
	flags.Func("repo", "repository to check (default .)", func(value string) error {
		if repo != "" || value == "" {
			return errors.New("expected a single nonempty directory")
		}
		repo = value
		return nil
	})
	r := newRule()
	flags.Func("from", "importing file or directory relative to the repository", r.from.set)
	flags.Func("forbid-import", "forbidden file or directory relative to the repository", r.forbidden.set)
	if err := flags.Parse(args); err != nil {
		if errors.Is(err, flag.ErrHelp) {
			return 0
		}
		return cli.ExitError
	}
	if flags.NArg() != 0 || r.from.path == "" || r.forbidden.path == "" {
		flags.Usage()
		return cli.ExitError
	}
	if repo == "" {
		repo = "."
	}
	opts := sem.ProviderSnapshotOptions{Profile: sem.ProfileFull, Worktree: true, NoNetwork: true}
	if err := sem.StreamSnapshot(ctx, repo, version, opts, r.observe); err != nil {
		fmt.Fprintln(errOut, termsafe.Line(err.Error()))
		return cli.ExitError
	}
	return r.report(out, errOut)
}

// These snapshot-wide warnings can hide files in either scope. Their detail
// is for display, not a structured list of the paths that might be missing.
func incompleteInventory(code string) bool {
	switch code {
	case "W_FILE_LIMIT", "W_WALK_UNREADABLE_DIRECTORY", "W_WALK_UNREADABLE_IGNORE_POLICY", "W_WALK_MOUNT_SKIPPED",
		"W_GITDIR_POINTER_READ_BUDGET", "W_GITDIR_POINTER_UNREADABLE", "W_GITDIR_SWEEP_BUDGET",
		"W_GITDIR_SWEEP_CANCELLED", "W_GITDIR_SWEEP_UNREADABLE_DIRECTORY":
		return true
	}
	return false
}

func (r *rule) report(out, errOut io.Writer) int {
	incomplete := false
	for _, f := range r.summary.PartialFailures {
		if f.EffectScope != sem.EffectScopeFile || r.from.contains(f.FilePath) || r.forbidden.contains(f.FilePath) {
			fmt.Fprintf(errOut, "Incomplete: %s %q\n", f.Code, f.FilePath)
			incomplete = true
		}
	}
	inventoryIncomplete := false
	for _, w := range r.summary.Warnings {
		label := "Warning"
		if incompleteInventory(w.Code) {
			label = "Incomplete"
			inventoryIncomplete = true
		}
		fmt.Fprintf(errOut, "%s: %s", label, termsafe.Line(w.Code))
		if w.FilePath != "" {
			fmt.Fprintf(errOut, " %q", w.FilePath)
		}
		if w.Detail != "" {
			fmt.Fprintf(errOut, " (%s)", termsafe.Line(w.Detail))
		}
		fmt.Fprintln(errOut)
	}
	for _, pair := range slices.Sorted(maps.Keys(r.violations)) {
		if _, err := fmt.Fprintln(out, pair); err != nil {
			fmt.Fprintln(errOut, err)
			return cli.ExitError
		}
	}
	if len(r.violations) > 0 {
		return cli.ExitThreshold
	}
	// An incomplete inventory cannot establish that a scope is absent.
	if inventoryIncomplete {
		return cli.ExitIncomplete
	}
	missing := false
	for _, s := range []scope{r.from, r.forbidden} {
		if len(s.files) == 0 {
			fmt.Fprintf(errOut, "No indexed files at %q\n", s.path)
			missing = true
		}
	}
	if missing {
		return cli.ExitNoMatch
	}
	if incomplete {
		return cli.ExitIncomplete
	}
	return 0
}
