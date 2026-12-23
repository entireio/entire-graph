//go:build unix

package sem

import (
	"os"
	"testing"
	"unicode/utf8"
)

// List these in Git byte order. The truncated sequences sort before the
// corresponding complete rune because the extension starts with ASCII.
var rustOpaquePathFixtures = []struct{ path, source string }{
	{"service_\x80.go", "package app\nfunc (s Service) Low() { s.Accent() }\n"},
	{"service_\xc3.go", "package app\nfunc (s Service) Short() { s.Low() }\n"},
	{"service_é.go", "package app\nfunc (s Service) Accent() { s.Run() }\n"},
	{"service_\xe2\x82.go", "package app\nfunc (s Service) Partial() { s.Short() }\n"},
	{"service_€.go", "package app\nfunc (s Service) Currency() { s.Partial() }\n"},
	{"service_\uFFFD.go", "package app\nfunc helper() {}\nfunc Serve(s Service) { s.Currency() }\n"},
	{"service_\xff.go", "package app\ntype Service struct{}\nfunc (Service) Run() { helper() }\n"},
}

func TestRustOpaquePathByteOrder(t *testing.T) {
	var prev SymbolRecord
	for i, file := range rustOpaquePathFixtures {
		id := "local/repo:Go:" + file.path + ":type:Service"
		symbol := SymbolRecord{FilePath: file.path, ID: id + ".Run", ContainerID: id}
		wire := symbol
		mapRustSymbolPaths(&wire, rustWirePath)
		if i > 0 && (prev.FilePath >= wire.FilePath || prev.ID >= wire.ID || prev.ContainerID >= wire.ContainerID) {
			t.Errorf("wire path or compound IDs reversed or equal for %q and %q", rustOpaquePathFixtures[i-1].path, file.path)
		}
		prev = wire
		mapRustSymbolPaths(&wire, rustHostPath)
		if wire.FilePath != file.path || wire.ID != symbol.ID || wire.ContainerID != id {
			t.Errorf("lost bytes in %q or its compound IDs", file.path)
		}
	}
}

func TestRustProviderOpaquePathParity(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to compare providers")
	}
	repo := t.TempDir()
	initRepo(t, repo)
	// Construct the tree in Git so even filesystems that reject invalid UTF-8
	// can exercise paths that collide under lossy decoding.
	for _, file := range rustOpaquePathFixtures {
		blob := gitInput(t, repo, file.source, "hash-object", "-w", "--stdin")
		git(t, repo, "update-index", "--add", "--cacheinfo", "100644", blob, file.path)
	}
	git(t, repo, "commit", "-qm", "distinct opaque and replacement-character paths")

	// StreamSnapshot compares the uncached NDJSON including method ownership
	// and calls crossing the paths.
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

// Adjacent byte pairs exercise every lead byte with every continuation.
// Git forbids NUL, including in the middle of a component.
func TestRustOpaqueBytePairs(t *testing.T) {
	var prev string
	for hi := 1; hi <= 255; hi++ {
		for lo := 1; lo <= 255; lo++ {
			raw := string([]byte{byte(hi), byte(lo)})
			wire := rustWirePath(raw)
			if wire <= prev || !utf8.ValidString(wire) || rustHostPath(wire) != raw {
				t.Fatalf("bad round trip or ordering at %x (wire %x, previous %x)", raw, wire, prev)
			}
			prev = wire
		}
	}
	for _, pair := range [][2]string{
		{"\ud7ff\U0010ffff", "\xed\xa0\x80"},
		{"\xed\xa0\x80", "\ue000"},
		{"\U0010ffff\U0010ffff", "\xf4\x90"},
		{"\xf4\x90", "\xff"},
	} {
		if rustWirePath(pair[0]) >= rustWirePath(pair[1]) {
			t.Errorf("wire order reversed at %x and %x", pair[0], pair[1])
		}
	}
}
