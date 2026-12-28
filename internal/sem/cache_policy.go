package sem

import (
	"bytes"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sync"
)

// capturedIgnoreFile is one immutable input to the ignore policy used by a
// cache transaction. present distinguishes an absent optional ignore file
// from a present empty file; explicit files are always present.
type capturedIgnoreFile struct {
	checkoutPrefix string // only for a checkout file above the selected root
	path           string
	content        []byte
	present        bool
}

// capturedIgnorePolicy owns every working-tree policy byte that can shape a
// committed snapshot. A cache transaction captures it once, then uses this
// same value for key derivation and matcher construction even if the files on
// disk change while Git is listing or reading the committed tree.
type capturedIgnorePolicy struct {
	absRepo      string
	graphIgnore  capturedIgnoreFile
	privateFiles privateIgnores
	ignoreFiles  []capturedIgnoreFile
	includeFiles []capturedIgnoreFile
}

const (
	// Capturing cache policy retains raw input bytes until keying and snapshot
	// construction finish. Bound both dimensions so repeated comment-only files
	// cannot consume memory without reaching the matcher's parsed-rule ceiling.
	maxCapturedIgnoreInputs = 128
	maxCapturedIgnoreBytes  = 4 << 20
)

type ignorePolicyCaptureBudget struct {
	inputs int
	bytes  int
}

func (budget *ignorePolicyCaptureBudget) add(path string, content []byte) error {
	if budget.inputs >= maxCapturedIgnoreInputs {
		return fmt.Errorf("ignore policy exceeds %d captured inputs (at %q)", maxCapturedIgnoreInputs, path)
	}
	if len(content) > maxCapturedIgnoreBytes-budget.bytes {
		return fmt.Errorf("ignore policy exceeds %d captured bytes (at %q)", maxCapturedIgnoreBytes, path)
	}
	budget.inputs++
	budget.bytes += len(content)
	return nil
}

// CaptureProviderCachePolicy freezes the bounded external ignore inputs in
// options for one cache transaction. Carry the returned options through cache
// lookup, snapshot construction, and cache storage; its policy bytes are not
// read from disk again during that transaction.
func CaptureProviderCachePolicy(repo string, options ProviderSnapshotOptions) (ProviderSnapshotOptions, error) {
	if err := validateCapturedIgnoreInputCount(options.IgnoreFiles, options.IncludeFiles); err != nil {
		return ProviderSnapshotOptions{}, err
	}
	options = cloneProviderSnapshotOptions(options)
	if options.Profile == "" {
		options.Profile = ProfileFull
	}
	// Freeze the resolved file limit alongside policy bytes. MaxFiles=0
	// consults ENTIRE_GRAPH_MAX_FILES; resolving it once prevents an environment
	// change from shaping the build differently from the already-derived key.
	options.MaxFiles = resolveMaxSourceFiles(options.MaxFiles)
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return ProviderSnapshotOptions{}, err
	}
	policy, err := captureIgnorePolicy(absRepo, options.IgnoreFiles, options.IncludeFiles)
	if err != nil {
		return ProviderSnapshotOptions{}, err
	}
	options.cachePolicy = policy
	// Compute on first use only. Each new transaction must detect executable
	// replacements, so the digest never outlives the captured options.
	options.engineDigest = sync.OnceValues(cacheEngineDigest)
	return options, nil
}

func validateCapturedIgnoreInputCount(ignoreFiles, includeFiles []string) error {
	if len(ignoreFiles) > maxCapturedIgnoreInputs || len(includeFiles) > maxCapturedIgnoreInputs-len(ignoreFiles) {
		return fmt.Errorf("ignore policy exceeds %d captured inputs", maxCapturedIgnoreInputs)
	}
	return nil
}

func cloneProviderSnapshotOptions(options ProviderSnapshotOptions) ProviderSnapshotOptions {
	options.IgnoreFiles = append([]string(nil), options.IgnoreFiles...)
	options.IncludeFiles = append([]string(nil), options.IncludeFiles...)
	options.OnlyFiles = append([]string(nil), options.OnlyFiles...)
	return options
}

func ensureProviderCachePolicy(repo string, options ProviderSnapshotOptions) (ProviderSnapshotOptions, error) {
	if options.cachePolicy == nil {
		return CaptureProviderCachePolicy(repo, options)
	}
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return ProviderSnapshotOptions{}, err
	}
	if err := options.cachePolicy.validate(absRepo, options.IgnoreFiles, options.IncludeFiles); err != nil {
		return ProviderSnapshotOptions{}, err
	}
	return options, nil
}

func captureIgnorePolicy(absRepo string, ignoreFiles, includeFiles []string) (*capturedIgnorePolicy, error) {
	policy := &capturedIgnorePolicy{absRepo: filepath.Clean(absRepo)}
	budget := &ignorePolicyCaptureBudget{}
	var err error
	policy.ignoreFiles, err = captureExplicitIgnoreFiles(absRepo, ignoreFiles, false, budget)
	if err != nil {
		return nil, err
	}
	policy.includeFiles, err = captureExplicitIgnoreFiles(absRepo, includeFiles, true, budget)
	if err != nil {
		return nil, err
	}
	graphIgnorePath := filepath.Join(absRepo, graphIgnoreFileName)
	// The same no-follow reader loadPath uses for a repository-controlled ignore
	// file. Without it a cache-enabled search follows a symlinked .graphignore
	// that an uncached search refuses, so the two enforce different policies and
	// the cached one echoes an outside file's lines through
	// repo_ignored.sample[].rule as though the repository had written them. It is
	// one call rather than a gate plus a separate read because two resolutions of
	// the path are two different objects under a concurrent rename.
	content, present, err := readRepoIgnoreFile(graphIgnorePath, ignoreFileLabel(false), false)
	if err != nil {
		return nil, err
	}
	if present {
		if err := budget.add(graphIgnorePath, content); err != nil {
			return nil, err
		}
	}
	policy.graphIgnore = capturedIgnoreFile{
		path:    graphIgnorePath,
		content: content,
		present: present,
	}
	exclude, err := gitInfoExcludePath(absRepo)
	if err != nil {
		return nil, err
	}
	policy.privateFiles, err = capturePrivateIgnores(absRepo, exclude)
	if err != nil {
		return nil, err
	}
	for _, input := range policy.privateFiles {
		if input.present {
			if err := budget.add(input.path, input.content); err != nil {
				return nil, err
			}
		}
	}
	return policy, nil
}

// Order matters: checkout rules can override user rules. The two fixed
// positions let the cache distinguish sources without keying on an absolute
// checkout path or changing keys when neither file exists.
type privateIgnores [2]capturedIgnoreFile

func userGraphIgnoreDir() string {
	config := os.Getenv("XDG_CONFIG_HOME")
	if !filepath.IsAbs(config) {
		home, _ := os.UserHomeDir()
		if filepath.IsAbs(home) {
			config = filepath.Join(home, ".config")
		}
	}
	// Never interpret a relative config directory against the repository.
	if !filepath.IsAbs(config) {
		return ""
	}
	return filepath.Join(config, "entire")
}

// The user owns this file, including links managed outside the checkout.
// Capture and the statusline must read the same bounded regular file.
func captureUserIgnore() (capturedIgnoreFile, error) {
	dir := userGraphIgnoreDir()
	if dir == "" {
		return capturedIgnoreFile{}, nil
	}
	path := filepath.Join(dir, "graphignore")
	data, present, err := readBoundedRegularFile(path, ignoreFileLabel(false), false, maxIgnoreFileBytes)
	return capturedIgnoreFile{path: path, content: data, present: present}, err
}

func capturePrivateIgnores(repo, exclude string) (privateIgnores, error) {
	var files privateIgnores
	user, err := captureUserIgnore()
	if err != nil {
		return files, err
	}
	files[0] = user
	// Reuse the guarded common-directory resolution for linked worktrees.
	// Unlike info/exclude, these Graph rules also apply to tracked files.
	var prefix string
	if exclude == "" {
		root, subdir, _ := discoverGitCheckout(repo)
		if subdir == "" {
			return files, nil
		}
		exclude, err = gitInfoExcludePath(root)
		if err != nil {
			return files, err
		}
		prefix = subdir
	}
	if exclude != "" {
		path := filepath.Join(filepath.Dir(exclude), "graphignore")
		data, present, err := readOptionalSameVolumeIgnore(repo, path, ignoreFileLabel(false))
		if err != nil {
			return files, err
		}
		files[1] = capturedIgnoreFile{path: path, content: data, present: present, checkoutPrefix: prefix}
	}
	return files, nil
}

func (m *ignoreMatcher) loadPrivateIgnores(files privateIgnores) error {
	for _, input := range files {
		if input.present {
			start := len(m.rules)
			if err := m.loadCaptured(input, false, callerIgnoreOrigin(input.path)); err != nil {
				return err
			}
			if input.checkoutPrefix != "" {
				m.scopeCheckoutRules(m.rules[start:], input.checkoutPrefix)
			}
		}
	}
	return nil
}

func captureExplicitIgnoreFiles(absRepo string, paths []string, includeMode bool, budget *ignorePolicyCaptureBudget) ([]capturedIgnoreFile, error) {
	if len(paths) > maxCapturedIgnoreInputs-budget.inputs {
		return nil, fmt.Errorf("ignore policy exceeds %d captured inputs", maxCapturedIgnoreInputs)
	}
	captured := make([]capturedIgnoreFile, 0, len(paths))
	for _, rulePath := range paths {
		resolved := resolveIgnorePath(absRepo, rulePath)
		content, _, err := readBoundedRegularFile(
			resolved,
			ignoreFileLabel(includeMode),
			true,
			maxIgnoreFileBytes,
		)
		if err != nil {
			return nil, err
		}
		if err := budget.add(resolved, content); err != nil {
			return nil, err
		}
		captured = append(captured, capturedIgnoreFile{
			path:    resolved,
			content: content,
			present: true,
		})
	}
	return captured, nil
}

func resolveIgnorePath(absRepo, rulePath string) string {
	if !filepath.IsAbs(rulePath) {
		rulePath = filepath.Join(absRepo, rulePath)
	}
	return filepath.Clean(rulePath)
}

func (policy *capturedIgnorePolicy) validate(absRepo string, ignoreFiles, includeFiles []string) error {
	if policy == nil {
		return fmt.Errorf("captured ignore policy is nil")
	}
	if filepath.Clean(absRepo) != policy.absRepo {
		return fmt.Errorf("captured ignore policy belongs to repository %q, not %q", policy.absRepo, absRepo)
	}
	if !capturedIgnorePathsMatch(policy.ignoreFiles, absRepo, ignoreFiles) ||
		!capturedIgnorePathsMatch(policy.includeFiles, absRepo, includeFiles) {
		return fmt.Errorf("provider ignore/include paths changed after cache policy capture")
	}
	return nil
}

func capturedIgnorePathsMatch(captured []capturedIgnoreFile, absRepo string, paths []string) bool {
	if len(captured) != len(paths) {
		return false
	}
	for index, rulePath := range paths {
		if captured[index].path != resolveIgnorePath(absRepo, rulePath) {
			return false
		}
	}
	return true
}

func cachePolicyForOptions(absRepo string, options ProviderSnapshotOptions) (*capturedIgnorePolicy, error) {
	if options.cachePolicy != nil {
		if err := options.cachePolicy.validate(absRepo, options.IgnoreFiles, options.IncludeFiles); err != nil {
			return nil, err
		}
		return options.cachePolicy, nil
	}
	return captureIgnorePolicy(absRepo, options.IgnoreFiles, options.IncludeFiles)
}

func (policy *capturedIgnorePolicy) matcher() (ignoreMatcher, error) {
	var matcher ignoreMatcher
	if policy.graphIgnore.present {
		if err := matcher.loadCaptured(policy.graphIgnore, false, graphIgnoreOrigin()); err != nil {
			return ignoreMatcher{}, err
		}
	}
	if err := matcher.loadPrivateIgnores(policy.privateFiles); err != nil {
		return ignoreMatcher{}, err
	}
	matcher.loadBuiltinSecretRules()
	for _, input := range policy.ignoreFiles {
		if err := matcher.loadCaptured(input, false, callerIgnoreOrigin(input.path)); err != nil {
			return ignoreMatcher{}, err
		}
	}
	for _, input := range policy.includeFiles {
		if err := matcher.loadCaptured(input, true, callerIgnoreOrigin(input.path)); err != nil {
			return ignoreMatcher{}, err
		}
	}
	return matcher, nil
}

func (matcher *ignoreMatcher) loadCaptured(input capturedIgnoreFile, includeMode bool, origin ignoreOrigin) error {
	if err := matcher.loadReader(bytes.NewReader(input.content), includeMode, origin); err != nil {
		return fmt.Errorf("read %s %q: %w", ignoreFileLabel(includeMode), input.path, err)
	}
	return nil
}

// writeCacheKey binds automatic and explicit files to a cache key
// without consulting the filesystem.
func (policy *capturedIgnorePolicy) writeCacheKey(writer io.Writer) {
	// v3: a negation can no longer re-include a path below an excluded
	// directory, and a basename rule names the file before its directories.
	writeCacheKeyString(writer, "ignore-semantics", "nested-graphignore-v3")
	for i, input := range policy.privateFiles {
		if input.present {
			if input.checkoutPrefix != "" {
				writeCacheKeyString(writer, "checkout-ignore-prefix", input.checkoutPrefix)
			}
			writeCacheKeyField(writer, fmt.Sprintf("private-ignore-%d", i), input.content)
		}
	}
	for groupIndex, group := range [][]capturedIgnoreFile{policy.ignoreFiles, policy.includeFiles} {
		writeCacheKeyString(writer, "path-group", fmt.Sprintf("%d", groupIndex))
		for _, input := range group {
			writeCacheKeyString(writer, "rule-path", input.path)
			writeCacheKeyField(writer, "rule-content", input.content)
		}
	}
	if policy.graphIgnore.present {
		writeCacheKeyField(writer, "graphignore-content", policy.graphIgnore.content)
	} else {
		writeCacheKeyField(writer, "graphignore-missing", nil)
	}
}
