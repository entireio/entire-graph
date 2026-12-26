package cli

import (
	"context"
	"flag"
	"fmt"
	"io"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/agentsetup"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// Discovery is advisory. Explicit installs also work when preparing a checkout
// for another machine, and removing a host never needs its executable.
func runHostSetup(ctx context.Context, opts Options, args []string) error {
	action := args[0]
	if action == "detect" {
		if len(args) != 1 {
			return fmt.Errorf("usage: entire graph setup detect")
		}
		for _, host := range agentsetup.Hosts() {
			status := "not found on PATH"
			if _, err := exec.LookPath(host); err == nil {
				status = "found on PATH"
			}
			if _, err := fmt.Fprintf(opts.Stdout, "%s: %s\n", host, status); err != nil {
				return err
			}
		}
		return nil
	}
	if len(args) < 2 || !slices.Contains(agentsetup.Hosts(), args[1]) {
		return fmt.Errorf("usage: entire graph setup %s <host> [--repo path] [--dry-run] (list hosts with 'entire graph setup detect')", action)
	}
	host := args[1]
	fs := flag.NewFlagSet("setup "+action, flag.ContinueOnError)
	fs.SetOutput(opts.Stderr)
	var repo string
	fs.Func("repo", "Project root", func(value string) error {
		if strings.TrimSpace(value) == "" {
			return fmt.Errorf("expected a non-empty project root")
		}
		if repo != "" {
			return fmt.Errorf("supply --repo only once")
		}
		repo = value
		return nil
	})
	dryRun := fs.Bool("dry-run", false, "List changes without writing")
	if err := fs.Parse(args[2:]); err != nil {
		return err
	}
	if fs.NArg() != 0 {
		return fmt.Errorf("unexpected arguments")
	}
	root, skippedHome, err := agentsetup.ResolveRoot(repo, opts.Env.RepoRoot)
	if err != nil {
		return err
	}
	if root == "" {
		if skippedHome != "" {
			return fmt.Errorf("setup never selects your home folder implicitly; supply --repo")
		}
		return fmt.Errorf("outside a repository; supply --repo")
	}
	label := action + " " + host
	if *dryRun {
		label += " --dry-run"
	}
	if repo == "" {
		if outer := agentsetup.OuterRepo(root); outer != "" && !isHomeDir(outer) {
			if err := warnNestedHostRepo(opts.Stderr, root, outer, label); err != nil {
				return err
			}
		}
	}
	// The warning write can finish at the same time as cancellation.
	if err := ctx.Err(); err != nil {
		return err
	}
	changes, err := agentsetup.SetupHost(root, host, agentsetup.HostOptions{Uninstall: action == "uninstall", DryRun: *dryRun})
	if err != nil {
		return err
	}
	if len(changes) == 0 {
		_, err := fmt.Fprintf(opts.Stdout, "%s: no changes\n", label)
		return err
	}
	for _, change := range changes {
		path := filepath.Join(root, filepath.FromSlash(change.Path))
		if strings.HasSuffix(change.Path, "/") {
			path += string(filepath.Separator)
		}
		if _, err := fmt.Fprintf(opts.Stdout, "%s: %s %s\n", label, change.Action, termsafe.Line(path)); err != nil {
			return err
		}
	}
	return nil
}

func warnNestedHostRepo(w io.Writer, root, outer, label string) error {
	// A display escape in a pasted command would name a different directory.
	shown := termsafe.Line(outer)
	hint := "pass its path explicitly with --repo."
	if shown == outer {
		hint = fmt.Sprintf("run:\n    entire graph setup %s --repo %s", label, shellQuotedRepoDir(outer))
	}
	_, err := fmt.Fprintf(w, "%s %s is a git repository inside %s. To target the outer repository, %s\n",
		warnPrefix(w, "warning:"), termsafe.Line(root), shown, hint)
	return err
}
