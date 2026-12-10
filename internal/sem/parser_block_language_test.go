package sem

import "testing"

// TestOnlyHCLBlocksAreSymbols pins the `block` node type to HCL. Rust, Scala
// and Elixir have `block` nodes too, and when one holds a bare identifier
// (`{ n }`, `(x)`) the HCL block namer took the identifier as the block's
// label. That produced a symbol named after a local variable.
func TestOnlyHCLBlocksAreSymbols(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		path   string
		source string
		want   string // the declaration the file must still yield
	}{
		{
			path:   "Tail.scala",
			source: "object O {\n  def f(n: Int): Int = {\n    n\n  }\n}\n",
			want:   "O.f",
		},
		{
			path:   "tail.ex",
			source: "defmodule M do\n  def target(x), do: (x)\nend\n",
			want:   "M.target",
		},
	} {
		t.Run(tc.path, func(t *testing.T) {
			entities, _ := TreeSitterParser{}.Parse(tc.path, tc.source)
			found := false
			for _, entity := range entities {
				if entity.Kind == "block" {
					t.Errorf("non-HCL body emitted a block symbol %q at lines %d-%d", entity.Name, entity.StartLine, entity.EndLine)
				}
				if entity.Name == tc.want {
					found = true
				}
			}
			if !found {
				t.Errorf("declaration %q missing from %v", tc.want, entityNames(entities))
			}
		})
	}

	entities, language := TreeSitterParser{}.Parse("main.tf", "resource \"aws_s3_bucket\" \"logs\" {\n  bucket = \"logs\"\n}\n")
	if language != "HCL" {
		t.Fatalf("language = %q, want HCL", language)
	}
	found := false
	for _, entity := range entities {
		if entity.Kind == "block" && entity.Name == "resource.aws_s3_bucket.logs" {
			found = true
		}
	}
	if !found {
		t.Errorf("HCL resource block missing: %v", entityNames(entities))
	}
}

// TestTailIdentifierIsNotACaller is the user-visible half. The phantom block's
// range started on the signature line, so the call scan read `target(` there
// as a call and the local became a caller of its own function. The `n + 0`
// body is the control: it never produced the phantom, and a real caller must
// resolve in both.
func TestTailIdentifierIsNotACaller(t *testing.T) {
	for _, body := range []string{"n", "n + 0"} {
		t.Run(body, func(t *testing.T) {
			repo := t.TempDir()
			writeFile(t, repo, "src/lib.rs", "pub fn target(n: u32) -> u32 {\n    "+body+"\n}\n\npub fn caller() -> u32 {\n    target(1)\n}\n")
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true})
			if err != nil {
				t.Fatal(err)
			}
			if !hasRelationByLastSegment(snapshot.Relations, "CALLS", "caller", "target") {
				t.Fatalf("real caller missing: %#v", snapshot.Relations)
			}
			for _, relation := range snapshot.Relations {
				if relation.Type == "CALLS" && lastSegment(relation.ToID) == "target" && lastSegment(relation.FromID) != "caller" {
					t.Errorf("phantom caller of target: %s", relation.FromID)
				}
			}
		})
	}
}
