package cli

import (
	"context"
	"flag"
	"slices"

	"github.com/entireio/entire-graph/internal/sem"
)

// These commands operate on one checkout. Historical comparisons have
// independent revisions and do not inherit the current checkout selection.
func supportsCheckouts(command string) bool {
	switch command {
	case "index", "health", "snapshot", "symbols", "edges", "query", "def", "neighbors", "impact", "explain", "file", "path", "entry-points", "unused", "cycles", "context", "store":
		return true
	}
	return false
}

type checkoutFlags struct {
	submodules bool
	nested     storeStringList
}

func (f *checkoutFlags) parseCheckout(args []string, index int) (int, error) {
	if args[index] == "--submodules" {
		f.submodules = true
		return index, nil
	}
	value, next, err := searchFlagValue(args, index)
	if err == nil {
		f.nested = append(f.nested, value)
	}
	return next, err
}

func (f *checkoutFlags) register(set *flag.FlagSet) {
	set.BoolVar(&f.submodules, "submodules", false, "include initialized submodules at their pinned commits")
	set.Var(&f.nested, "nested-repo", "include this nested checkout at its committed HEAD")
}

func (f checkoutFlags) resolveCheckout(ctx context.Context, env EntireEnv, explicit string) (context.Context, string, error) {
	repo, err := resolveRepo(ctx, env, explicit)
	if err != nil {
		return ctx, "", err
	}
	ctx, err = sem.WithCheckouts(ctx, repo, f.submodules, f.nested)
	return ctx, repo, err
}

func checkoutFlagDocs(flags []flagDoc) []flagDoc {
	return append(slices.Clone(flags),
		flagDoc{name: "--submodules", desc: "Index initialized submodules at the parent commit's pins (local graph.submodules)"},
		flagDoc{name: "--nested-repo", arg: "path", desc: "Index a named nested checkout at its committed HEAD (repeatable, local graph.nestedRepo)"},
	)
}
