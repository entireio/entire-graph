package sem

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func TestSolidityEngineProfiles(t *testing.T) {
	repo := t.TempDir()
	for _, file := range []string{"Base.sol", "Numbers.sol", "Check.sol", "Vault.sol"} {
		data, err := os.ReadFile(filepath.Join("testdata", "langmatrix", "solidity", file))
		if err != nil {
			t.Fatal(err)
		}
		writeFile(t, repo, file, string(data))
	}
	{
		const engine = "rust"

		t.Run(engine, func(t *testing.T) {
			tier := "inventory-only"
			wantRelations := []string{"CONTAINS", "DEFINES"}
			{
				tier = "semantic"
				wantRelations = []string{"CALLS", "CONTAINS", "DEFINES", "EMITS", "IMPORTS", "INHERITS", "USES_TYPE"}
			}
			if got := Capabilities().RelationSupportByLanguage["Solidity"]; !slices.Equal(got, wantRelations) {
				t.Fatalf("Solidity capability mismatch: %v", got)
			}
			for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
				snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
				if err != nil {
					t.Fatal(err)
				}
				if snap.Header.LanguageTiers["Solidity"] != tier {
					t.Fatalf("%s: tiers %v", profile, snap.Header.LanguageTiers)
				}

				names := map[string]string{}
				for _, file := range snap.Files {
					names[file.ID] = file.Path
				}
				for _, symbol := range snap.Symbols {
					names[symbol.ID] = symbol.QualifiedName
				}
				var got, want []string
				for _, edge := range snap.Relations {
					if edge.Type == "CONTAINS" || edge.Type == "DEFINES" {
						continue
					}
					got = append(got, names[edge.FromID]+" "+edge.Type+" "+names[edge.ToID])
				}
				if profile != ProfileSyntaxOnly {
					want = []string{
						"Vault.sol IMPORTS Base.sol",
						"Vault.sol IMPORTS Check.sol",
						"Vault.sol IMPORTS Numbers.sol",
						"Vault.deposit CALLS Vault.active",
						"Vault.deposit CALLS check",
						"Vault.deposit CALLS Base.deposit",
						"Vault.deposit CALLS Vault.record",
						"Vault.deposit CALLS Numbers.twice",
						"Vault.record CALLS Sink.save",
					}
				}
				if profile == ProfileFull {
					want = append(want, "Vault INHERITS Base", "Vault USES_TYPE Numbers", "Vault.record EMITS Vault.Saved")
				}
				slices.Sort(got)
				slices.Sort(want)
				if !slices.Equal(got, want) {
					t.Errorf("%s: got %v, want %v", profile, got, want)
				}
			}
		})
	}
}

func TestSolidityCachedCaller(t *testing.T) {
	repo, cache := cacheTestRepo(t), t.TempDir()
	write(t, repo, "Caller.sol", "import {Target as T} from './Target.sol'; contract Caller { function run(T t) external { t.save(); } }\n")
	write(t, repo, "Target.sol", "contract Target { function save() external { } }\n")
	ancestorTestCommit(t, repo, "Solidity callers")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "Target.sol", "contract Target { function save() external { require(true); } }\n")
	snap, _ := overlayCompare(t, repo, cache, opts, 1)
	for _, relation := range snap.Relations {
		if relation.Type == "CALLS" && relation.Resolution == "import_resolved" {
			return
		}
	}
	t.Fatal("lost typed receiver binding in unchanged Caller.sol")
}

func TestSolidityCapabilitiesDoNotRequireRustCompanion(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing"))
	caps := Capabilities()
	if !slices.Contains(caps.SemanticLanguages, "Solidity") || slices.Contains(caps.InventoryOnlyLanguages, "Solidity") || !slices.Contains(caps.RelationSupportByLanguage["Solidity"], "CALLS") {
		t.Fatal("missing companion changed the selected engine's Solidity capabilities")
	}
	if _, err := rustEnginePath(); err == nil {
		t.Fatal("expected an error resolving the missing Rust companion")
	}
}

func TestSolidityEvidenceFollowsSnapshot(t *testing.T) {
	var empty SnapshotHeader
	if got := empty.LanguageEvidenceState("Solidity"); got != EvidenceConfirmed {
		t.Fatalf("default Solidity evidence = %q", got)
	}
	header := SnapshotHeader{LanguageTiers: languageTiers(map[string]struct{}{"Solidity": {}})}
	if got := header.LanguageEvidenceState("Solidity"); got != EvidenceConfirmed {
		t.Fatalf("current Solidity evidence = %q", got)
	}
	header.LanguageTiers["Solidity"] = "inventory-only"
	if got := header.LanguageEvidenceState("Solidity"); got != EvidenceRequiresVerification {
		t.Fatalf("historical Solidity evidence = %q", got)
	}
}
