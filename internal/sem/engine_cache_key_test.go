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
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	return func(v string) { buildVersion = v }, func(d []byte) { releaseDigest = d }
}

// TestReleaseKeysOnEngineNameAlone is the rule in writeCacheEngine: a release
// host running its bundled companion keys every cache on the engine's name
// and the identity revisions, not on the companion's bytes, so a release
// whose companion differs only by another language's revision keeps the
// caches that language did not produce. A development build keys on the
// companion's bytes. The Rust and Go engines never share an entry.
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

	// The frozen Go engine never reads what a release's Rust engine wrote,
	// nor the reverse, although neither keys on a companion digest.
	setVersion("v9.0.0")
	write(t, goOnly, "engine.go", "package app\n\nfunc Delta() int { return 4 }\n")
	ancestorTestCommit(t, goOnly, "engine switch")
	if run := identityIndex(t, goOnly, cacheDir); run.hit {
		t.Fatal("release Rust engine: unexpected hit on a new commit")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	if run := identityIndex(t, goOnly, cacheDir); run.hit {
		t.Fatal("rollback to the Go engine was served a release Rust engine's snapshot")
	}
	write(t, goOnly, "engine2.go", "package app\n\nfunc Epsilon() int { return 5 }\n")
	ancestorTestCommit(t, goOnly, "engine switch back")
	if run := identityIndex(t, goOnly, cacheDir); run.hit {
		t.Fatal("Go engine: unexpected hit on a new commit")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	if run := identityIndex(t, goOnly, cacheDir); run.hit {
		t.Fatal("a release Rust engine was served the Go engine's snapshot")
	}
}

// TestReleaseHeadKeyNamesItsEngine: the status line's head key, like every
// cache key, names the engine. A release's Rust key carries no companion
// digest, so the engine term is all that separates it from the Go engine's
// key, which writes none; a development build keys on its companion too.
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
	releaseRust, releaseGo := key("rust"), key("go")
	if releaseRust == releaseGo {
		t.Fatal("a release's Rust and Go engines share a status-line head key")
	}
	if key("") != releaseRust {
		t.Fatal("the default engine's head key differs from the Rust engine's")
	}
	setVersion("dev")
	if developmentRust := key("rust"); developmentRust == releaseRust || developmentRust == releaseGo {
		t.Fatal("a development build's Rust head key equals a release's")
	}
	if key("go") != releaseGo {
		t.Fatal("the Go engine's head key depends on the build version")
	}
}

// A bundled release keeps the stable cache across companion rebuilds. An
// experimental family selection always depends on the exact companion, for
// both whole snapshots and reusable per-file frames.
func TestReleaseFamilyCacheIsolation(t *testing.T) {
	first := sha256.Sum256([]byte("first"))
	second := sha256.Sum256([]byte("second"))
	_, setDigest := releaseHostForTest(t, "v9.0.0", first[:])
	dir := t.TempDir()
	repo := identityTestRepo(t, map[string]string{"app.go": identityTestGo})
	check := func(route string, hit bool) string {
		t.Helper()
		t.Setenv(nextEnv, route)
		run := identityIndex(t, repo, dir)
		if run.hit != hit || !hit && run.reused != 0 {
			t.Fatalf("route %q hit=%v reused=%d, want hit=%v and isolated misses", route, run.hit, run.reused, hit)
		}
		key, _, ok := HeadKeyWithoutGit(repo, 0)
		if !ok {
			t.Fatalf("no head key for route %q", route)
		}
		return key
	}
	stable := check("", false)
	goKey := check("go", false)
	all := check("all", false)
	if stable == goKey || stable == all || goKey == all {
		t.Fatal("family selections shared a head key")
	}
	check("go", true)
	setDigest(second[:])
	if check("off", true) != stable {
		t.Fatal("a companion rebuild changed the default release key")
	}
	if check("go", false) == goKey || check("all", false) == all {
		t.Fatal("a companion rebuild retained a routed head key")
	}
	setDigest(first[:])
	check("go", true)
	check("all", true)
}
