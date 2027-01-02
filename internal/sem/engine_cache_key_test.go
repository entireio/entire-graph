package sem

import (
	"crypto/sha256"
	"os"
	"testing"

	"github.com/entireio/entire-graph/internal/identity"
)

func TestIsReleaseVersion(t *testing.T) {
	for version, want := range map[string]bool{
		"v0.6.1":                                true,
		"v1.0.0":                                true,
		"v2.3.4-rc.1":                           true,
		"":                                      false,
		"dev":                                   false,
		"v0.0.0-ci":                             false,
		"0.6.1":                                 false,
		"v0.6":                                  false,
		"v0.6.1.2":                              false,
		"v01.6.1":                               false,
		"v0.6.1-":                               false,
		"v0.6.1-rc..1":                          false,
		"v0.6.1+build":                          false,
		"v0.6.1-dirty":                          false,
		"v0.6.1-3-gc10e1c5c7":                   false,
		"v0.6.1-nightly.202612250610.6b8702750": false,
		"v0.6.1-nightly.202612250610.6b8702750-423-gc10e1c5c7":       false,
		"v0.6.1-nightly.202612250610.6b8702750-423-gc10e1c5c7-dirty": false,
		"c10e1c5c7": false,
	} {
		if got := isReleaseVersion(version); got != want {
			t.Errorf("isReleaseVersion(%q) = %v, want %v", version, got, want)
		}
	}
}

// releaseHostForTest makes this test binary behave as a release host stamped
// with version, whose bundled companion is the test companion and whose
// carried digest is digest. It returns a setter for the stamped version.
func releaseHostForTest(t *testing.T, version string, digest []byte) (setVersion func(string), setDigest func([]byte)) {
	t.Helper()
	binary := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if binary == "" {
		t.Skip("needs the test companion (ENTIRE_GRAPH_RUST_BINARY)")
	}
	oldDigest, oldCompanion, oldVersion := releaseDigest, releaseCompanion, buildVersion
	t.Cleanup(func() { releaseDigest, releaseCompanion, buildVersion = oldDigest, oldCompanion, oldVersion })
	releaseDigest = digest
	releaseCompanion = func() (string, error) { return binary, nil }
	buildVersion = version
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", "")

	return func(v string) { buildVersion = v }, func(d []byte) { releaseDigest = d }
}

// TestReleaseKeysOnEngineNameAlone is the rule in writeCacheEngine: a release
// host running its bundled companion keys every cache on the engine's name
// and the identity revisions, not on the companion's bytes, so a release
// whose companion differs only by another language's revision keeps the
// caches that language did not produce. A development build keys on the
// companion's bytes. Retired selectors cannot affect the key.
func TestReleaseKeysOnEngineNameAlone(t *testing.T) {
	first := sha256.Sum256([]byte("release companion A"))
	second := sha256.Sum256([]byte("release companion B"))
	setVersion, setDigest := releaseHostForTest(t, "v9.0.0", first[:])
	cacheDir := t.TempDir()
	mixed := identityTestRepo(t, map[string]string{"app.go": identityTestGo, "app.py": identityTestPython})
	goOnly := identityTestRepo(t, map[string]string{"app.go": identityTestGo, "README.md": "# Notes\n"})
	for _, repo := range []string{mixed, goOnly} {
		if run := identityIndex(t, repo, cacheDir); run.hit {
			t.Fatal("first index hit")
		}
		if run := identityIndex(t, repo, cacheDir); !run.hit {
			t.Fatal("control: a release missed its own snapshot")
		}
	}

	// Another release companion, Python bumped: its bytes differ too.
	setDigest(second[:])
	restore := identity.SetForTest(bumped("Python"))
	if run := identityIndex(t, goOnly, cacheDir); !run.hit {
		t.Fatal("a release with only Python bumped discarded the snapshot of a repository without Python")
	}
	run := identityIndex(t, mixed, cacheDir)
	if run.hit || run.reused != 1 || len(run.misses) != 1 || run.misses["app.py"] != "language identity revision changed" {
		t.Fatalf("a release with only Python bumped, mixed repository: hit=%v reused=%d misses=%v, want app.go reused and app.py re-extracted", run.hit, run.reused, run.misses)
	}
	restore()

	// A development build of the same source keys on the companion's bytes:
	// it shares nothing with the release, nor with another development build.
	setVersion("dev")
	setDigest(first[:])
	if run := identityIndex(t, goOnly, cacheDir); run.hit || run.reused != 0 {
		t.Fatalf("a development build with a release's companion bytes was served the release's cache: hit=%v reused=%d", run.hit, run.reused)
	}
	for _, version := range []string{"dev", "v0.0.0-ci", "v9.0.0-3-gc10e1c5c7", "v9.0.0-dirty"} {
		setVersion(version)
		own := sha256.Sum256([]byte("development companion " + version))
		setDigest(own[:])
		if run := identityIndex(t, goOnly, cacheDir); run.hit || run.reused != 0 {
			t.Fatalf("development build %s was served another build's cache: hit=%v reused=%d", version, run.hit, run.reused)
		}
		if run := identityIndex(t, goOnly, cacheDir); !run.hit {
			t.Fatalf("control: development build %s missed its own snapshot", version)
		}
	}
	setDigest(second[:])

	// A release upgrade with unchanged revisions keeps every file's frames.
	// The snapshot records the provider version (the host's), so it is rebuilt.
	setVersion("v9.0.1")
	if run := identityIndexAs(t, goOnly, cacheDir, "v9.0.1"); run.hit || run.reused != 2 || len(run.misses) != 0 {
		t.Fatalf("release upgrade with unchanged revisions: hit=%v reused=%d misses=%v, want every file reused", run.hit, run.reused, run.misses)
	}

}

func TestReleaseHeadKeyNamesItsEngine(t *testing.T) {
	digest := sha256.Sum256([]byte("release companion"))
	setVersion, _ := releaseHostForTest(t, "v9.0.0", digest[:])
	repo := identityTestRepo(t, map[string]string{"app.go": identityTestGo})
	key := func(engine string) string {
		t.Helper()
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		value, _, ok := HeadKeyWithoutGit(repo, 0)
		if !ok {
			t.Fatalf("engine %s: no head key", engine)
		}
		return value
	}
	releaseRust := key("rust")
	if key("go") != releaseRust || key("") != releaseRust {
		t.Fatal("retired selection changed cache key")
	}
	setVersion("dev")
	if key("rust") == releaseRust {
		t.Fatal("development key did not include the companion")
	}
}
