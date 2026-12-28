package cli

import (
	"context"
	"errors"
	"fmt"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/membudget"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// Exit codes. A command that answered prints its answer on stdout in every
// format and then reports the outcome through the exit status, so a script or
// an agent can branch on "found nothing" without parsing the output:
//
//	0    the command succeeded and found what it was asked for
//	1    error: bad arguments, no repository, a failed build, and so on
//	2    no match: the name or query matched nothing exactly (fuzzy
//	     candidates, if any, are still printed)
//	3    ambiguous: the name matched more than one definition (all of
//	     them are still printed, with the selector that narrows to one)
//	4    incomplete: a strict graph check found a structural failure or
//	     an import boundary could not be checked completely
//	5    threshold exceeded: a risk threshold or an import boundary was
//	     violated (the whole report is still written)
//	6    memory limit exceeded: output may be incomplete
//	130  interrupted (128 + signal number for other signals)
const (
	ExitError       = 1
	ExitNoMatch     = 2
	ExitAmbiguous   = 3
	ExitIncomplete  = 4
	ExitThreshold   = 5
	ExitMemoryLimit = 6
)

// ResultError is returned AFTER a command has written its whole answer, to
// carry a non-zero exit status and a one-line reason. The reason goes to
// stderr, so it reaches the caller in every --format without changing the
// bytes on stdout.
type ResultError struct {
	Code   int
	Reason string
}

func (e *ResultError) Error() string { return e.Reason }

// ExitCode maps a Run result to the process exit status. Signal errors get
// 128+signal; that mapping lives in the entry point, which owns the syscall
// dependency.
func ExitCode(err error) int {
	if err == nil {
		return 0
	}
	if errors.Is(err, membudget.ErrExhausted) {
		return ExitMemoryLimit
	}
	var result *ResultError
	if errors.As(err, &result) && result.Code != 0 {
		return result.Code
	}
	return ExitError
}

func noMatchError(command, format string, args ...any) error {
	return &ResultError{Code: ExitNoMatch, Reason: command + ": " + termsafe.Line(fmt.Sprintf(format, args...))}
}

func ambiguousError(command, format string, args ...any) error {
	return &ResultError{Code: ExitAmbiguous, Reason: command + ": " + termsafe.Line(fmt.Sprintf(format, args...))}
}

// symbolLookupOutcome turns one resolved symbol lookup into its exit status.
// total is the number of definitions the name resolved to; fuzzy reports that
// none matched exactly and the answer holds fuzzy candidates instead.
func symbolLookupOutcome(command, query string, total int, fuzzy bool) error {
	switch {
	case fuzzy:
		return noMatchError(command, "no symbol named %q; closest candidates shown", query)
	case total == 0:
		return noMatchError(command, "no symbol named %q", query)
	case total > 1:
		return ambiguousError(command, "%q matches %d definitions; narrow with --file, --line or --kind", query, total)
	}
	return nil
}

// repoHint is the advice every repository-discovery failure ends with.
const repoHint = "run inside a Git checkout or pass --repo <path>"

// explainNotARepository rewrites the failure of a repository-discovery Git call
// (rev-parse --show-toplevel or --show-prefix) that means "this is not a
// repository" into a sentence that says so, names the directory when the caller
// gave one, and names --repo. It is applied only at those discovery calls, so a
// later Git failure inside a real repository keeps its own message. Other
// errors pass through unchanged.
func explainNotARepository(repo string, err error) error {
	if err == nil || !strings.Contains(err.Error(), "not a git repository") {
		return err
	}
	subject := "not a Git repository"
	if repo != "" && repo != "." {
		subject = repo + " is not a Git repository"
	}
	return &repositoryError{message: subject + ": " + repoHint, err: err}
}

// repositoryError keeps the underlying Git failure reachable for errors.Is and
// errors.As while printing only the actionable sentence.
type repositoryError struct {
	message string
	err     error
}

func (e *repositoryError) Error() string { return e.message }
func (e *repositoryError) Unwrap() error { return e.err }

// explainMissingHead rewrites a failure of a command that needs committed HEAD
// when the cause is that there is no HEAD to read: the directory is not a
// repository, or the repository has no commits yet. Any other failure, or a
// HEAD that does resolve, passes the original error through.
//
// It runs Git only where the provider itself would: repository metadata the
// provider refuses to hand to a Git subprocess keeps the original error.
func explainMissingHead(ctx context.Context, repo string, err error) error {
	if err == nil || ctx.Err() != nil {
		return err
	}
	if sem.EnsureGitMetadataSafeForSubprocess(repo) != nil {
		return err
	}
	if _, headErr := gitutil.RevParse(ctx, repo, "HEAD^{commit}"); headErr == nil {
		return err
	}
	if _, rootErr := gitutil.RepoRoot(ctx, repo); rootErr != nil {
		return explainNotARepository(repo, rootErr)
	}
	return &repositoryError{
		message: "HEAD has no commit yet (an empty repository or an unborn branch), and this command reads committed HEAD: commit first, or pass --repo <path> to a repository with commits",
		err:     err,
	}
}
