//go:build unix

package sem

import (
	"os"
	"testing"
	"unicode/utf8"
)

func TestRustProviderOpaquePathParity(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to compare providers")
	}
	repo := t.TempDir()
	initRepo(t, repo)
	// Construct the tree in Git so even filesystems that reject invalid UTF-8
	// can exercise both paths. Lossy decoding conflates their file IDs.
	for path, source := range map[string]string{
		"service_\xff.go":   "package app\ntype Service struct{}\nfunc (Service) Run() { helper() }\n",
		"service_\uFFFD.go": "package app\nfunc helper() {}\nfunc Serve(s Service) { s.Run() }\n",
	} {
		blob := gitInput(t, repo, source, "hash-object", "-w", "--stdin")
		git(t, repo, "update-index", "--add", "--cacheinfo", "100644", blob, path)
	}
	git(t, repo, "commit", "-qm", "distinct opaque and replacement-character paths")

	// StreamSnapshot compares the uncached NDJSON including method ownership
	// and calls crossing the two paths.
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			assertRustSnapshotParity(t, repo, ProviderSnapshotOptions{Profile: profile})
		})
	}
}

func TestRustOpaqueIdentifiersRoundTrip(t *testing.T) {
	for i := 0x80; i <= 0xff; i++ {
		path := "dir/\U0010ffff\uFFFD" + string([]byte{byte(i)}) + "\xfe.go"
		id := "local/repo:Go:" + path + ":type:T"
		want := SymbolRecord{FilePath: path, ID: id + ".Run", ContainerID: id}
		got := want
		mapRustSymbolPaths(&got, rustWirePath)
		if !utf8.ValidString(got.FilePath + got.ID + got.ContainerID) {
			t.Fatalf("invalid transport for %q", path)
		}
		mapRustSymbolPaths(&got, rustHostPath)
		if got.FilePath != path || got.ID != want.ID || got.ContainerID != id {
			t.Fatalf("lost bytes in %q", path)
		}
	}
}
