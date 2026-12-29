// Command grammar-refresh vendors a tree-sitter grammar into
// internal/sem/grammars/<lang> from its upstream git repository and records
// where it came from in internal/sem/grammars/grammars.json. It is a
// maintainer tool: it needs the network, and its output is committed, so
// building entire-graph never downloads anything.
//
// Usage:
//
//	go run ./cmd/grammar-refresh -lang rattle
//	go run ./cmd/grammar-refresh -lang zig -ref v1.1.2
//	go run ./cmd/grammar-refresh -lang fsharp -ref <commit> -path fsharp
//	go run ./cmd/grammar-refresh -lang newlang -ref v1.0.0 -url https://github.com/o/tree-sitter-newlang
//	go run ./cmd/grammar-refresh -lang rust -ref v0.24.2 -url https://github.com/tree-sitter/tree-sitter-rust -generate
//	go run ./cmd/grammar-refresh -lang csharp -ref v0.24.0 -tree-sitter-cli 0.26.7
//
// The vendored src/parser.c must be within the ABI range the go-tree-sitter
// runtime loads (minABI-maxABI). A manifest entry's local_build block, or
// -generate, builds it instead of copying it: the entry's copy list places
// upstream files kept outside the grammar directory (read from the checkout,
// so a new revision brings its own), the entry's patch is applied to the
// checkout, then `npx tree-sitter-cli@<version> generate <args>` runs
// (default --abi maxABI), which needs Node.js. The recorded revision
// regenerates with the recorded version; a new revision uses @latest and
// records the version it ran. -tree-sitter-cli pins one, which is the fix if
// a future tree-sitter release stops generating maxABI. binding.go is never
// touched, so a new language still needs one. A grammar that changes parse
// results needs a bump of its language's identity revision
// (internal/identity/revisions/languages) in the same commit. An entry's note survives every refresh.
package main

import (
	"errors"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
)

func main() {
	var (
		lang         = flag.String("lang", "", "grammar directory name under -dir (required)")
		ref          = flag.String("ref", "", "tag, branch or full commit to vendor (required)")
		url          = flag.String("url", "", "git URL; defaults to the manifest entry")
		subdir       = flag.String("path", "", "grammar subdirectory within the repository; defaults to the manifest entry")
		manifestPath = flag.String("manifest", "internal/sem/grammars/grammars.json", "path to the grammar manifest")
		grammarsDir  = flag.String("dir", "internal/sem/grammars", "directory holding vendored grammars")
		generateFlag = flag.Bool("generate", false, "regenerate the parser with tree-sitter-cli (via npx) even if the manifest entry records no local build")
		cliFlag      = flag.String("tree-sitter-cli", "", "tree-sitter-cli version to generate with; implies -generate")
	)
	flag.Parse()
	if *lang == "" || (*ref == "" && *lang != "rattle") {
		flag.Usage()
		os.Exit(2)
	}
	o := options{
		Lang:          *lang,
		Ref:           *ref,
		URL:           *url,
		Subdir:        *subdir,
		ManifestPath:  *manifestPath,
		GrammarsDir:   *grammarsDir,
		Generate:      *generateFlag,
		TreeSitterCLI: *cliFlag,
	}
	if err := refresh(o); err != nil {
		fmt.Fprintln(os.Stderr, "grammar-refresh:", err)
		os.Exit(1)
	}
}

var languageNamePattern = regexp.MustCompile(`^[a-z0-9_]+$`)

// options holds one run's settings. An empty URL or Subdir falls back to the
// manifest entry.
type options struct {
	Lang, Ref, URL, Subdir    string
	ManifestPath, GrammarsDir string
	// Generate regenerates the parser even when the entry records no
	// tree-sitter-cli; TreeSitterCLI overrides the version chosen.
	Generate      bool
	TreeSitterCLI string
}

func refresh(o options) error {
	lang, ref, url, subdir := o.Lang, o.Ref, o.URL, o.Subdir
	manifestPath, grammarsDir := o.ManifestPath, o.GrammarsDir
	if !languageNamePattern.MatchString(lang) {
		return fmt.Errorf("invalid -lang %q: use the lower-case directory name under %s", lang, grammarsDir)
	}
	if subdir != "" && !filepath.IsLocal(subdir) {
		return fmt.Errorf("invalid -path %q: must be a relative path inside the repository", subdir)
	}
	grammars, err := loadManifest(manifestPath)
	if err != nil {
		return err
	}
	if lang == "rattle" {
		if ref != "" || url != "" || subdir != "" || o.TreeSitterCLI != "" {
			return errors.New("Rattle is generated from local sources; use -lang rattle alone")
		}
		return refreshRattle(grammarsDir, grammars)
	}
	var existing Grammar
	for _, g := range grammars {
		if g.Language == lang {
			existing = g
		}
	}
	if url == "" {
		url = existing.URL
	}
	if url == "" {
		return fmt.Errorf("%s is not in %s; pass -url", lang, manifestPath)
	}
	if subdir == "" {
		subdir = existing.Path
	}
	if subdir != "" && !filepath.IsLocal(subdir) {
		return fmt.Errorf("invalid path %q for %s in %s: must be a relative path inside the repository", subdir, lang, manifestPath)
	}
	build := existing.LocalBuild
	var patchFile string
	if build != nil && build.Patch != "" {
		if !filepath.IsLocal(build.Patch) {
			return fmt.Errorf("invalid patch %q for %s in %s: must be a relative path inside %s", build.Patch, lang, manifestPath, grammarsDir)
		}
		if patchFile, err = filepath.Abs(filepath.Join(grammarsDir, build.Patch)); err != nil {
			return err
		}
	}
	generating := wantsGeneration(existing, o)
	if build != nil {
		for _, c := range build.Copy {
			if !filepath.IsLocal(c.From) || !filepath.IsLocal(c.To) {
				return fmt.Errorf("invalid copy %q -> %q for %s in %s: both must be relative paths inside the repository", c.From, c.To, lang, manifestPath)
			}
			if !generating && !vendoredDirectly(filepath.ToSlash(filepath.Clean(c.To))) {
				return fmt.Errorf("copy to %s reaches the vendored grammar only through a regenerated parser; set local_build.tree_sitter_cli for %s in %s, or pass -generate", c.To, lang, manifestPath)
			}
		}
	}
	if patchFile != "" && !generating {
		// #357 vendored a Swift parser built from a hand-applied grammar.js
		// patch, and nothing in the tree said the two were connected. The tool
		// now applies that patch itself, which is only half the job: applying
		// it to grammar.js and then copying upstream's committed parser.c
		// discards it silently and reports success.
		orphaned, err := patchPathsNeedingGeneration(patchFile)
		if err != nil {
			return err
		}
		if len(orphaned) > 0 {
			return fmt.Errorf("%s patches %s, which reaches the vendored grammar only through a regenerated parser; set local_build.tree_sitter_cli for %s in %s, or pass -generate",
				build.Patch, strings.Join(orphaned, ", "), lang, manifestPath)
		}
	}
	if generating {
		if err := findNPX(); err != nil {
			return err
		}
	}

	tmp, err := os.MkdirTemp("", "grammar-refresh-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(tmp)
	if err := git(tmp, "init", "-q"); err != nil {
		return err
	}
	if err := git(tmp, "fetch", "-q", "--depth", "1", "--", url, ref); err != nil {
		return fmt.Errorf("fetch %s %s: %w", url, ref, err)
	}
	if err := git(tmp, "checkout", "-q", "FETCH_HEAD"); err != nil {
		return err
	}
	revision, err := gitOutput(tmp, "rev-parse", "HEAD")
	if err != nil {
		return err
	}
	if build != nil {
		for _, c := range build.Copy {
			if err := copyUpstreamFile(tmp, subdir, c); err != nil {
				return fmt.Errorf("%s at %s: %w", url, ref, err)
			}
		}
	}
	if patchFile != "" {
		if err := applyPatch(tmp, subdir, patchFile); err != nil {
			return fmt.Errorf("%s at %s: %w", url, ref, err)
		}
	}
	var version string
	if generating {
		grammarRoot := filepath.Join(tmp, subdir)
		if version, err = resolveCLI(grammarRoot, cliVersion(existing, revision, o)); err != nil {
			return err
		}
		args := generateArgs(build)
		if err := generate(grammarRoot, version, args); err != nil {
			return err
		}
		build = recordedLocalBuild(build, version)
	}

	files, abi, err := vendor(tmp, subdir, filepath.Join(grammarsDir, lang))
	var unsupported abiError
	if generating && errors.As(err, &unsupported) {
		return fmt.Errorf("%s at %s: %w; tree-sitter-cli %s may no longer generate ABI %d, so pass -tree-sitter-cli <older version>", url, ref, err, version, maxABI)
	}
	if err != nil {
		return fmt.Errorf("%s at %s: %w", url, ref, err)
	}
	grammars = upsert(grammars, Grammar{
		Language:  lang,
		URL:       url,
		Reference: ref,
		Revision:  revision,
		Path:      subdir,
		Files:     files,
		ABI:       abi,
		// Kept across a revision change; a note the new revision makes
		// obsolete is removed by hand.
		Note:       existing.Note,
		LocalBuild: build,
	})
	if err := saveManifest(manifestPath, grammars); err != nil {
		return err
	}
	fmt.Printf("vendored %s %s (%s, ABI %d) into %s\n", lang, ref, revision[:7], abi, filepath.Join(grammarsDir, lang))
	if existing.Note != "" {
		fmt.Printf("note: %s\n", existing.Note)
	}
	fmt.Println("next: if parse results change, bump the revision of each affected language in internal/identity/revisions/languages (core when shared), as AGENTS.md says, and run scripts/gen-notices.sh")
	return nil
}

func git(dir string, args ...string) error {
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Stderr = os.Stderr
	return cmd.Run()
}

// copyUpstreamFile copies c.From (relative to the checkout) to c.To (relative
// to the grammar at subdir). It fails rather than guess when the revision no
// longer has the source, or already ships a file at the destination: either
// way the manifest entry no longer describes this upstream.
func copyUpstreamFile(checkout, subdir string, c FileCopy) error {
	// A lexical path check cannot constrain symlinks in parent directories.
	repo, err := os.OpenRoot(checkout)
	if err != nil {
		return err
	}
	defer repo.Close()
	src := filepath.Clean(c.From)
	if info, err := repo.Lstat(src); err != nil || !info.Mode().IsRegular() {
		return fmt.Errorf("copy %s: not a regular file at this revision; update local_build.copy", c.From)
	}
	data, err := repo.ReadFile(src)
	if err != nil {
		return err
	}

	grammar, err := repo.OpenRoot(filepath.Clean(subdir))
	if err != nil {
		return err
	}
	defer grammar.Close()
	dst := filepath.Clean(c.To)
	if err := grammar.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
		return err
	}
	file, err := grammar.OpenFile(dst, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o644)
	if errors.Is(err, os.ErrExist) {
		return fmt.Errorf("copy %s: this revision already has %s; update local_build.copy", c.From, filepath.ToSlash(filepath.Join(subdir, dst)))
	}
	if err != nil {
		return err
	}
	_, err = file.Write(data)
	return errors.Join(err, file.Close())
}

// applyPatch applies patchFile to the grammar at subdir inside checkout; the
// patch's paths are relative to the grammar directory.
func applyPatch(checkout, subdir, patchFile string) error {
	args := []string{"apply"}
	if subdir != "" {
		args = append(args, "--directory="+filepath.ToSlash(subdir))
	}
	args = append(args, "--", patchFile)
	cmd := exec.Command("git", args...)
	cmd.Dir = checkout
	if out, err := cmd.CombinedOutput(); err != nil {
		return fmt.Errorf("apply %s: %w\n%s", patchFile, err, strings.TrimSpace(string(out)))
	}
	return nil
}

var errNoNPX = errors.New("tree-sitter generation needs Node.js; npx was not found on PATH")

// npx and findNPX are variables so tests can stand in for Node.
var (
	npx     = runNPX
	findNPX = func() error {
		if _, err := exec.LookPath("npx"); err != nil {
			return errNoNPX
		}
		return nil
	}
)

func runNPX(dir string, args ...string) (string, error) {
	cmd := exec.Command("npx", append([]string{"--yes"}, args...)...)
	cmd.Dir = dir
	cmd.Stderr = os.Stderr
	out, err := cmd.Output()
	if errors.Is(err, exec.ErrNotFound) {
		err = errNoNPX
	}
	return strings.TrimSpace(string(out)), err
}

func gitOutput(dir string, args ...string) (string, error) {
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Stderr = os.Stderr
	out, err := cmd.Output()
	return strings.TrimSpace(string(out)), err
}
