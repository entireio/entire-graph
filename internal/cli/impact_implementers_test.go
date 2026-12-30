package cli

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// An interface nobody calls through still has a blast radius: the classes that
// implement it. A gRPC service and its rpcs are the same across languages.
func TestImpactListsImplementers(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("gRPC links use the Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "a.ts", "export interface Greeter { hello(): void }\nexport class A implements Greeter { hello(): void {} }\nexport class B implements Greeter { hello(): void {} }\nexport interface Alone { x(): void }\n")
	write(t, repo, "proto/user.proto", "syntax = \"proto3\";\npackage acme;\nservice User { rpc GetUser (Req) returns (Res); }\nmessage Req {}\nmessage Res {}\n")
	write(t, repo, "srv.py", "import user_pb2_grpc\n\n\nclass Impl(user_pb2_grpc.UserServicer):\n    def GetUser(self, request, context):\n        return None\n")
	run := func(symbol, format string, args ...string) string {
		t.Helper()
		var out bytes.Buffer
		args = append([]string{"impact", "--repo", repo, "--symbol", symbol, "--format", format}, args...)
		if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, args); err != nil {
			t.Fatal(err)
		}
		return out.String()
	}
	for _, test := range []struct {
		symbol string
		want   []string
	}{
		{"Greeter", []string{"A", "B"}},
		{"User", []string{"Impl"}},
		{"User.GetUser", []string{"GetUser"}},
	} {
		var got impactResponse
		if err := json.Unmarshal([]byte(run(test.symbol, "json")), &got); err != nil {
			t.Fatal(err)
		}
		if got.Implementers == nil || got.Implementers.Total != len(test.want) || got.Degenerate {
			t.Fatalf("%s: implementers = %+v, degenerate = %t", test.symbol, got.Implementers, got.Degenerate)
		}
		for i, entry := range got.Implementers.Entries {
			if entry.Endpoint.Name != test.want[i] {
				t.Errorf("%s: implementer %d is %s, want %s", test.symbol, i, entry.Endpoint.Name, test.want[i])
			}
		}
		if text := run(test.symbol, "text"); !strings.Contains(text, "Implementers (") {
			t.Errorf("%s: no implementers in\n%s", test.symbol, text)
		}
	}
	if out := run("Alone", "json"); strings.Contains(out, "\"implementers\"") {
		t.Errorf("an interface without implementers has a section:\n%s", out)
	}
}
