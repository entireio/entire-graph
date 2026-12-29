package cli

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestImpactBloodService(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("semantic Blood requires the Rust companion")
	}
	repo := t.TempDir()
	cacheDir := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Test")
	git(t, repo, "config", "user.email", "test@example.com")
	write(t, repo, "app.blood", `
namespace app

service Store {
    fn save(v: i32) -> i32;
}

layer MemStore: Store {
    fn save(v: i32) -> i32 { v }
}

bundle Env = { MemStore }

fn direct_needer() -> i32 needs { Store } { 1 }

fn bundle_needer() -> i32 needs { Env } { 2 }

fn run_app() -> i32 {
    provide { MemStore } {
        direct_needer()
    }
}

test "covers direct_needer" {
    provide { Store = MemStore } {
        let _ = direct_needer()
    }
}
`)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "Blood service fixture")

	// Cold JSON impact on service Store.
	raw := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "Store", "--format", "json", "--cache-dir", cacheDir)
	var resp impactResponse
	if err := json.Unmarshal([]byte(raw), &resp); err != nil {
		t.Fatalf("unmarshal impact json: %v\n%s", err, raw)
	}
	if resp.Degenerate {
		t.Fatalf("expected non-degenerate service impact, got reason=%q", resp.DegenerateReason)
	}
	if resp.Needers == nil || resp.Needers.Total < 2 {
		t.Fatalf("expected >=2 needers (direct + bundle), got %+v", resp.Needers)
	}
	if resp.Providers == nil || resp.Providers.Total < 2 {
		t.Fatalf("expected >=2 providers (layer + provide site), got %+v", resp.Providers)
	}

	// Text format renders Needers and Providers.
	textOut := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "Store", "--format", "text", "--cache-dir", cacheDir)
	if !strings.Contains(textOut, "Needers (") || !strings.Contains(textOut, "Providers (") {
		t.Fatalf("expected Needers and Providers sections in text output:\n%s", textOut)
	}

	// --exclude-tests drops the test block provider.
	exclRaw := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "Store", "--format", "json", "--exclude-tests", "--cache-dir", cacheDir)
	var excl impactResponse
	if err := json.Unmarshal([]byte(exclRaw), &excl); err != nil {
		t.Fatal(err)
	}
	if excl.Providers == nil || excl.Providers.Total >= resp.Providers.Total {
		t.Fatalf("expected --exclude-tests to reduce providers: with=%d without=%+v", resp.Providers.Total, excl.Providers)
	}

	// Indexed (--head) path matches cold path.
	_ = runValueRefCommand(t, repo, "index", "--repo", repo, "--head", "--profile", "full", "--cache-dir", cacheDir)
	headRaw := runValueRefCommand(t, repo, "impact", "--repo", repo, "--head", "--symbol", "Store", "--format", "json", "--cache-dir", cacheDir)
	var headResp impactResponse
	if err := json.Unmarshal([]byte(headRaw), &headResp); err != nil {
		t.Fatal(err)
	}
	if headResp.Needers == nil || headResp.Needers.Total != resp.Needers.Total {
		t.Fatalf("indexed needers mismatch: cold=%+v head=%+v", resp.Needers, headResp.Needers)
	}
	if headResp.Providers == nil || headResp.Providers.Total != resp.Providers.Total {
		t.Fatalf("indexed providers mismatch: cold=%+v head=%+v", resp.Providers, headResp.Providers)
	}

	// Non-service symbol omits needers and providers keys entirely in JSON.
	fnRaw := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "direct_needer", "--format", "json", "--cache-dir", cacheDir)
	if strings.Contains(fnRaw, `"needers"`) || strings.Contains(fnRaw, `"providers"`) {
		t.Fatalf("non-service impact must omit needers/providers:\n%s", fnRaw)
	}

	// Deep traversal (--depth all) traverses incoming Blood service RESOURCE_DEPENDS_ON and CONFIGURES edges.
	deepRaw := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "Store", "--depth", "all", "--format", "json", "--cache-dir", cacheDir)
	if !strings.Contains(deepRaw, "direct_needer") || !strings.Contains(deepRaw, "MemStore") {
		t.Fatalf("expected deep impact on Blood service Store to include direct_needer and MemStore:\n%s", deepRaw)
	}
}

func TestImpactServiceAndDependencyScoping(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("semantic Blood requires the Rust companion")
	}
	// Protobuf service must not render Blood Needers/Providers sections.
	repo := t.TempDir()
	cacheDir := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Test")
	git(t, repo, "config", "user.email", "test@example.com")
	write(t, repo, "api.proto", `
syntax = "proto3";
package demo;
message Req {}
message Resp {}
service Greeter {
  rpc Hello(Req) returns (Resp);
}
`)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "Protobuf service fixture")

	protoRaw := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "Greeter", "--format", "json", "--cache-dir", cacheDir)
	if strings.Contains(protoRaw, `"needers"`) || strings.Contains(protoRaw, `"providers"`) {
		t.Fatalf("non-Blood service must omit needers/providers:\n%s", protoRaw)
	}

	// Non-Blood RESOURCE_DEPENDS_ON / CONFIGURES must not be indexed by indexImpactPaths.
	snap := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "hcl:db", Kind: "resource", Name: "db", QualifiedName: "db", FilePath: "main.tf", Language: "HCL"},
			{ID: "hcl:app", Kind: "resource", Name: "app", QualifiedName: "app", FilePath: "main.tf", Language: "HCL"},
			{ID: "hcl:cfg", Kind: "resource", Name: "cfg", QualifiedName: "cfg", FilePath: "main.tf", Language: "HCL"},
			{ID: "blood:svc", Kind: "service", Name: "Store", QualifiedName: "app.Store", FilePath: "app.blood", Language: "Blood"},
			{ID: "blood:fn", Kind: "function", Name: "use_store", QualifiedName: "app.use_store", FilePath: "app.blood", Language: "Blood"},
			{ID: "blood:layer", Kind: "layer", Name: "MemStore", QualifiedName: "app.MemStore", FilePath: "app.blood", Language: "Blood"},
		},
		Relations: []sem.RelationRecord{
			{Type: "RESOURCE_DEPENDS_ON", FromID: "hcl:app", ToID: "hcl:db"},
			{Type: "CONFIGURES", FromID: "hcl:cfg", ToID: "hcl:db"},
			{Type: "RESOURCE_DEPENDS_ON", FromID: "blood:fn", ToID: "blood:svc"},
			{Type: "CONFIGURES", FromID: "blood:layer", ToID: "blood:svc"},
		},
	}
	idx, err := indexImpactPaths(t.Context(), snap, false)
	if err != nil {
		t.Fatalf("indexImpactPaths: %v", err)
	}
	if len(idx.incoming["hcl:db"]) != 0 {
		t.Fatalf("expected non-Blood RESOURCE_DEPENDS_ON/CONFIGURES to be excluded, got %v", idx.incoming["hcl:db"])
	}
	if len(idx.incoming["blood:svc"]) != 2 {
		t.Fatalf("expected Blood service incoming RESOURCE_DEPENDS_ON and CONFIGURES (2), got %v", idx.incoming["blood:svc"])
	}
}
