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
}
