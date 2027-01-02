package sem

import "testing"

func writeGoInterfaceIdentityFixture(t *testing.T, repo string) {
	t.Helper()
	writeFile(t, repo, "go.mod", "module example.com/evidence\n\ngo 1.21\n")
	writeFile(t, repo, "contract/api.go", `package contract
 type Request struct{}
 type Runner interface { Run(Request) error; Stop() error }
 type Local struct{}
 func (Local) Run(Request) error { return nil }
 func (Local) Stop() error { return nil }
 func call(r Runner) error { return r.Stop() }
 `)
	writeFile(t, repo, "wrong/impl.go", `package wrong
 type Request struct{}
 type Wrong struct{}
 func (Wrong) Run(Request) error { return nil }
 func (Wrong) Stop() error { return nil }
 `)
	writeFile(t, repo, "good/alias.go", `package good
 import "example.com/evidence/contract"
 type Request = contract.Request
 `)
	writeFile(t, repo, "good/impl.go", `package good
 type Good struct{}
 func (Good) Run(Request) error { return nil }
 func (Good) Stop() error { return nil }
 `)
}

func TestGoInterfaceHopRequiresPackageTypeIdentity(t *testing.T) {
	repo := t.TempDir()
	writeGoInterfaceIdentityFixture(t, repo)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test")
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := callsFromTo(snapshot, "call", "Wrong.Stop"); ok {
		t.Error("invented implementation hop between different packages' Request types")
	}
	for _, name := range []string{"Local.Stop", "Good.Stop"} {
		if _, ok := callsFromTo(snapshot, "call", name); !ok {
			t.Errorf("lost valid implementation hop to %s", name)
		}
	}
}
