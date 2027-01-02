package sem

import (
	"strings"
	"testing"
)

// The end-to-end shape of the same defect: the interface and its implementations
// live in different packages, so they import the same types under different
// aliases. `GoodWorker` implements `Runner` — Go accepts it — and must receive
// the implementation hop; `BadWorker` takes one argument where the interface
// requires two and must not.
func TestGoInterfaceCallReachesAnAliasImportedImplementation(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "go.mod", "module example.com/aliased\n\ngo 1.21\n")
	writeFile(t, repo, "iface/iface.go", `package iface

import (
	"context"
	"io"
)

type Runner interface {
	Run(ctx context.Context, payload []byte) error
	Stop(w io.Writer) error
}
`)
	// Same types as the interface, spelled through import aliases, through the
	// byte/uint8 alias, and with one parameter name elided entirely.
	writeFile(t, repo, "good/good.go", `package good

import (
	gocontext "context"
	stdio "io"
)

type GoodWorker struct{}

func (w *GoodWorker) Run(c gocontext.Context, payload []uint8) error { return nil }

func (w *GoodWorker) Stop(stdio.Writer) error { return nil }
`)
	// BadWorker.Run drops a parameter, so BadWorker does not implement Runner.
	writeFile(t, repo, "bad/bad.go", `package bad

import (
	"context"
	"io"
)

type BadWorker struct{}

func (w *BadWorker) Run(ctx context.Context) error { return nil }

func (w *BadWorker) Stop(out io.Writer) error { return nil }
`)
	writeFile(t, repo, "consumer/consumer.go", `package consumer

import (
	"context"
	"os"

	"example.com/aliased/iface"
)

func drive(ctx context.Context, r iface.Runner) error {
	if err := r.Run(ctx, nil); err != nil {
		return err
	}
	return r.Stop(os.Stdout)
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	byID := map[string]SymbolRecord{}
	for _, symbol := range snapshot.Symbols {
		byID[symbol.ID] = symbol
	}
	implFiles := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.Type != "CALLS" || relation.Reason != "interface method call carried to the implementing method" {
			continue
		}
		implFiles[byID[relation.ToID].FilePath] = true
	}
	if !implFiles["good/good.go"] {
		t.Fatalf("an implementation Go accepts lost its hop because the interface "+
			"and the implementation spell the same types differently: %v", implFiles)
	}
	if implFiles["bad/bad.go"] {
		t.Fatalf("interface call carried to a method that cannot implement Runner: %v", implFiles)
	}
	for file := range implFiles {
		if !strings.HasPrefix(file, "good/") {
			t.Fatalf("implementation hop landed outside the implementing package: %s", file)
		}
	}
}
