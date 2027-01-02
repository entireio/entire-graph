// Package agentsetup contains the shared Graph/Brain instruction contract.
// This leaf package is mirrored byte-for-byte in both repositories so either
// binary works independently. Filesystem protections originated in Graph.
package agentsetup

import (
	"bytes"
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"syscall"
	"unicode/utf8"
)

const Path = ".entire/agent-guide.md"
const Pointer = "<!-- entire-agent:begin -->\nRead .entire/agent-guide.md for this repository's workflow, source inspection, and verification guidance.\n@.entire/agent-guide.md\n<!-- entire-agent:end -->\n"

func pathLandsInGitDir(path string) bool {
	for _, part := range strings.Split(filepath.ToSlash(path), "/") {
		if strings.EqualFold(part, ".git") {
			return true
		}
	}
	return false
}

// agentPointerBegin/End delimit the block setup manages inside AGENTS.md / CLAUDE.md,
// so re-runs update in place instead of appending duplicates.
const (
	agentPointerBegin = "<!-- entire-agent:begin -->"
	agentPointerEnd   = "<!-- entire-agent:end -->"
)

// maxInstructionFileBytes bounds AGENTS.md / CLAUDE.md, the only repository-authored files
// setup reads. Their path is fixed but their SIZE is chosen by the repository, and the
// command runs against clones the operator has not read, so the size is untrusted input like
// any other. Every sibling repository read is already bounded — source files and diffs at
// defaultMaxParseBytes, ignore files at maxIgnoreFileBytes, call-site snippets at
// callSiteMaxFileBytes — and this one was not: it read to EOF and then kept the whole file
// alive through validation, marker splitting, and the rendered replacement, so peak memory ran
// to a multiple of the file. Measured on an otherwise empty repository, a 2 GiB AGENTS.md
// drove setup to 6.5 GiB peak RSS.
//
// 4 MiB matches defaultMaxParseBytes, the ceiling the rest of the tool already applies to a
// repository-authored text file, and is orders of magnitude above any real agent instruction
// file (this repository's own is ~2 KiB).
const maxInstructionFileBytes = 4 << 20

// errContainedFileTooLarge reports that a contained read stopped at its limit. The caller owns
// the message, because only it knows which file the limit was applied to and why.
var errContainedFileTooLarge = errors.New("file is larger than the read limit")

// Install writes one guide and migrates managed entry points. Rendering is deferred
// until after filesystem preflight; it must be read-only and return the same
// bytes as Preview. No sibling initializer is invoked.
func Install(root string, render func() (string, error), out io.Writer) error {
	_, err := install(root, render, out, nil)
	return err
}

// installResult is what install did beyond the lines it prints: whether the guide it replaced
// held text this binary never writes (InstallReport.GuideEditsOverwritten).
type installResult struct {
	guideEdited bool
}

// install is Install with its result. A target whose rendered bytes equal what is already on disk
// is never rewritten, so a second run keeps every inode, mtime and alias exactly as it was.
//
// With a plan, install is setup --dry-run: every check and decision runs as written, and each
// write site records its target in plan instead of writing it (PlanInstall).
func install(root string, render func() (string, error), out io.Writer, plan *Plan) (installResult, error) {
	var result installResult
	if info, err := os.Stat(root); err != nil || !info.IsDir() {
		return result, fmt.Errorf("agent instructions: %s is not a directory", root)
	}

	// setup is the only command that writes into the repository tree, and
	// docs/trust-and-security.md scopes that to exactly three files inside it. A
	// repository-committed symlink must not redirect any of those writes elsewhere, so every
	// write below goes through this os.Root instead of an absolute path. os.Root resolves each
	// component with openat relative to the opened directory: a link that stays inside the
	// repository is still followed — which is what the documented AGENTS.md/CLAUDE.md alias
	// needs — while one that escapes, is absolute, or crosses an escaping directory is refused.
	repoRoot, err := os.OpenRoot(root)
	if err != nil {
		return result, fmt.Errorf("agent instructions: %w", err)
	}
	defer repoRoot.Close()

	guideDirName := ".entire"
	guideName := filepath.Join(guideDirName, "agent-guide.md")
	guidePath := filepath.Join(root, guideName)
	pointer := Pointer

	agentsName, claudeName := "AGENTS.md", "CLAUDE.md"
	agentsPath := filepath.Join(root, agentsName)
	claudePath := filepath.Join(root, claudeName)

	// Establish containment for all four write targets before inspecting or writing anything,
	// so a repository that redirects one of them fails with a single actionable error and no
	// partial installation, exactly like the malformed-marker preflight below.
	for _, target := range []struct {
		name, path     string
		createsParents bool
	}{
		{guideDirName, filepath.Join(root, guideDirName), true},
		{guideName, guidePath, false},
		{agentsName, agentsPath, false},
		{claudeName, claudePath, false},
	} {
		if err := ensureContainedInRepo(repoRoot, target.name, target.path, target.createsParents, guideDirName); err != nil {
			return result, fmt.Errorf("agent instructions: %w", err)
		}
	}
	if err := validateManagedTargetTopology(repoRoot, guideDirName, guideName, agentsName, claudeName); err != nil {
		return result, fmt.Errorf("agent instructions: %w", err)
	}

	// The hard-link refusal is enforced on the WRITE, because an open handle is the only thing
	// that can be asked about an inode. But the first write that can reach it is the one that
	// creates or overwrites the guide, so a refusal raised there leaves a partial installation,
	// and rollback cannot restore a guide it did not create. Ask the same question here, with the
	// rest of the preflight, so a repository holding an unaccounted hard link fails before the
	// first byte is written. The write-time guard stays: the preflight is not the enforcement, and
	// a link swapped in afterwards is still refused by the write that finds it.
	for _, name := range []string{guideName, agentsName, claudeName} {
		if err := ensureNoSharedInode(repoRoot, name, guideName, agentsName, claudeName); err != nil {
			return result, fmt.Errorf("agent instructions: %w", err)
		}
	}

	agentsInfo, err := inspectInstructionFile(repoRoot, agentsName, agentsPath)
	if err != nil {
		return result, fmt.Errorf("agent instructions: %w", err)
	}
	claudeInfo, err := inspectInstructionFile(repoRoot, claudeName, claudePath)
	if err != nil {
		return result, fmt.Errorf("agent instructions: %w", err)
	}

	sharedInstructions := agentsInfo != nil && claudeInfo != nil && os.SameFile(agentsInfo, claudeInfo)
	agentsRaw, agentsSource, agentsBegin, agentsEnd, err := readInstructionFile(repoRoot, agentsName, agentsPath)
	if err != nil {
		return result, fmt.Errorf("agent instructions: %w", err)
	}
	var claudeRaw, claudeSource []byte
	claudeBegin, claudeEnd := -1, -1
	if !sharedInstructions {
		claudeRaw, claudeSource, claudeBegin, claudeEnd, err = readInstructionFile(repoRoot, claudeName, claudePath)
		if err != nil {
			return result, fmt.Errorf("agent instructions: %w", err)
		}
	}

	// Compute every byte that depends on instruction-file reads before creating or
	// modifying anything. In particular, Claude import detection must see the same
	// validated snapshot that is rendered below.
	agentsContent := renderPointerBlock(agentsSource, agentsBegin, agentsEnd, pointer)
	// A CLAUDE.md that imports AGENTS.md already reaches the pointer, so it needs no block.
	claudeInherits := !sharedInstructions && claudeDirectlyImportsAgents(claudeSource, claudePath, agentsPath)
	var claudeContent []byte
	switch {
	case claudeInherits:
		claudeContent = removePointerBlock(claudeSource, claudeBegin, claudeEnd)
	case !sharedInstructions:
		claudeContent = renderPointerBlock(claudeSource, claudeBegin, claudeEnd, pointer)
	}

	// The next run must find the block where this one puts it, outside Markdown code.
	if err := ensureRenderedBlockIsLive(agentsPath, agentsContent); err != nil {
		return result, fmt.Errorf("agent instructions: %w", err)
	}
	if !sharedInstructions && !claudeInherits {
		if err := ensureRenderedBlockIsLive(claudePath, claudeContent); err != nil {
			return result, fmt.Errorf("agent instructions: %w", err)
		}
	}

	// The read bound accepts a file sitting exactly on the limit, but the managed
	// block is APPENDED to it, so the rendered result can land past the bound the
	// read enforces. Writing that would leave the repository holding an instruction
	// file this command itself produced and will refuse on the next run, telling
	// the user to shrink a file whose excess bytes are the block setup added.
	// The bound therefore has to hold for what is WRITTEN, not only for what was
	// read, and the refusal has to land here — every byte is computed and nothing
	// has been created or modified yet.
	if err := ensureRenderedInstructionFits(agentsPath, agentsSource, agentsContent); err != nil {
		return result, fmt.Errorf("agent instructions: %w", err)
	}
	if !sharedInstructions {
		if err := ensureRenderedInstructionFits(claudePath, claudeSource, claudeContent); err != nil {
			return result, fmt.Errorf("agent instructions: %w", err)
		}
	}

	guide, err := render()
	if err != nil {
		return result, err
	}
	legacy, err := preflightLegacy(repoRoot, root)
	if err != nil {
		return result, err
	}
	guideResolvedName, guideInfo, err := resolvedManagedTarget(repoRoot, guideName, false)
	if err != nil {
		return result, fmt.Errorf("agent instructions: %w", err)
	}
	guideWasMissing := guideInfo == nil
	guideCurrent := false
	if !guideWasMissing {
		// The guide is regenerated in full, so text someone added to it is lost on every run. Say
		// so (installResult.guideEdited) rather than overwrite it without a word, and leave a guide
		// that already holds these exact bytes alone.
		// Line endings are compared loosely: git with core.autocrlf checks a committed guide out
		// with CRLF, which is the same guide.
		existing, readErr := readContainedFile(repoRoot, guideName, maxManagedLandingBytes)
		existing = bytes.ReplaceAll(existing, []byte("\r\n"), []byte("\n"))
		guideCurrent = readErr == nil && bytes.Equal(existing, []byte(guide))
		result.guideEdited = !guideCurrent && (readErr != nil || !isGeneratedGuide(existing))
	}
	// Every write decision is settled here, before the first write, and both the run below and a
	// dry run act on these same values.
	agentsWrite := agentsRaw == nil || !bytes.Equal(agentsRaw, agentsContent)
	claudeWrite := claudeRaw == nil || !bytes.Equal(claudeRaw, claudeContent)
	if plan != nil {
		return result, planInstallWrites(plan, repoRoot, guideDirName, guideName, !guideCurrent, legacy,
			agentsName, agentsWrite, claudeName, claudeWrite && !sharedInstructions)
	}
	var createdGuideDirs []createdManagedTarget
	rollback := func(cause error, createdGuide os.FileInfo) error {
		cleanupErr := rollbackManagedTargets(repoRoot, guideResolvedName, createdGuide, createdGuideDirs)
		if cleanupErr == nil {
			return cause
		}
		return errors.Join(cause, fmt.Errorf("could not remove partial setup output: %w", cleanupErr))
	}

	createdGuideDirs, err = mkdirAllContained(repoRoot, guideDirName, 0o755)
	if err != nil {
		return result, rollback(err, nil)
	}
	// Name equality is a filesystem operation, not a portable string operation: for
	// example, APFS may identify two Unicode normalizations, and Win32 aliases trailing
	// dots and spaces. Materializing the planned directory lets the filesystem expose a
	// directory/file collision before the first file write.
	if err := validateManagedTargetTopology(repoRoot, guideDirName, guideName, agentsName, claudeName); err != nil {
		return result, fmt.Errorf("agent instructions: %w", rollback(err, nil))
	}
	var guideCreated os.FileInfo
	switch {
	case guideWasMissing:
		guideCreated, err = writeNewContainedFile(repoRoot, guideName, []byte(guide), 0o644)
	case !guideCurrent:
		err = writeContainedFile(repoRoot, guideName, []byte(guide), 0o644, guideName, agentsName, claudeName)
	}
	if err != nil {
		return result, rollback(err, guideCreated)
	}
	// A missing guide and instruction target can have distinct spellings but become the
	// same inode only once one is created. Ask the filesystem again now, before reporting
	// or writing either instruction file, and roll the new guide back on collision.
	if err := validateManagedTargetTopology(repoRoot, guideDirName, guideName, agentsName, claudeName); err != nil {
		return result, fmt.Errorf("agent instructions: %w", rollback(err, guideCreated))
	}
	if !guideCurrent {
		fmt.Fprintf(out, "wrote %s\n", guidePath)
	}
	// From here on, a write may publish a redirect or instruction pointer.
	// Keep its guide on failure: rollback only removes newly created targets,
	// so it cannot undo migration and would leave published pointers dangling.
	if err := writeLegacy(repoRoot, legacy, nil); err != nil {
		return result, fmt.Errorf("agent instructions: migrate legacy guides: %w", err)
	}

	if agentsWrite {
		if err := writeContainedFile(repoRoot, agentsName, agentsContent, 0o644, guideName, agentsName, claudeName); err != nil {
			return result, fmt.Errorf("agent instructions: AGENTS.md: %w", err)
		}
		fmt.Fprintf(out, "updated %s\n", agentsPath)
	}

	if sharedInstructions {
		// A symlink or hard link already gives Claude the AGENTS.md pointer. Updating the
		// same inode a second time could replace that pointer with an inheritance notice
		// that no longer has anything to inherit from.
		return result, nil
	}
	// Preserve the existing first-run behavior for a dangling AGENTS.md/CLAUDE.md alias:
	// writing AGENTS.md may have created the shared target that did not exist at preflight.
	agentsInfo, err = statContainedFile(repoRoot, agentsName)
	if err != nil {
		return result, fmt.Errorf("agent instructions: AGENTS.md: %w", err)
	}
	claudeInfo, err = statContainedFile(repoRoot, claudeName)
	if err != nil && !os.IsNotExist(err) {
		return result, fmt.Errorf("agent instructions: CLAUDE.md: %w", err)
	}
	if err == nil && os.SameFile(agentsInfo, claudeInfo) {
		return result, nil
	}
	if !claudeWrite {
		return result, nil
	}
	if err := writeContainedFile(repoRoot, claudeName, claudeContent, 0o644, guideName, agentsName, claudeName); err != nil {
		return result, fmt.Errorf("agent instructions: CLAUDE.md: %w", err)
	}
	fmt.Fprintf(out, "updated %s\n", claudePath)
	return result, nil
}

// isGeneratedGuide reports whether content is a guide this binary writes for some activation and
// mode. Anything else in the guide's place was edited by hand or written by another version.
func isGeneratedGuide(content []byte) bool {
	for _, mode := range []Mode{ModeNormal, ModeStrict} {
		for _, active := range []map[string]bool{{"graph": true}, {"brain": true}, {"graph": true, "brain": true}} {
			if string(content) == renderActivation(active, mode) {
				return true
			}
		}
	}
	return false
}

// ensureContainedInRepo refuses a write target whose resolution leaves the repository. It is a
// preflight only: root.Stat resolves the same way the write does but is not atomic with it, so
// writeContainedFile below remains the boundary that actually holds. Its job is to turn an
// escaping alias into one clear error before any file is created.
//
// A missing target is not an escape. setup legitimately creates all four paths, and the
// documented dangling alias (CLAUDE.md -> AGENTS.md before AGENTS.md exists) resolves to
// fs.ErrNotExist inside the root.
//
// Nor is an unreadable directory, a symlink loop, or an I/O error. Every remaining stat failure
// still aborts the install, but only the ones os.Root attributes to confinement are described as
// one; see isRootEscape.
//
// A path the walk below cannot resolve as spelled (errUnresolvableAlias) is neither. It has to be
// checked before the missing-target case because it arrives as the kernel's own ENOENT/ENOTDIR
// and would otherwise read as a file setup may create — and it is not creatable: an
// O_CREAT open of that same spelling fails exactly as the stat did.
func ensureContainedInRepo(root *os.Root, name, path string, createsParents bool, plannedDirs ...string) error {
	var err error
	if createsParents {
		var resolved string
		resolved, err = resolveContainedDirectoryName(root, name)
		if err == nil {
			_, err = statResolvedContained(root, resolved)
		}
	} else {
		_, err = statContainedFile(root, name)
	}
	switch {
	case errors.Is(err, errUnresolvableAlias):
		// Not an escape and not a target to create: the chain names its landing only
		// after a ".." the kernel could not have taken, so there is nothing to write.
		return fmt.Errorf(
			"%s: refusing to write through a link the filesystem cannot resolve (%w); "+
				"the target is not traversable as written, so repoint or remove the link, then rerun setup",
			path, err,
		)
	case err == nil:
		return nil
	case errors.Is(err, fs.ErrNotExist):
		if createsParents {
			return nil
		}
		if parentErr := ensureMissingTargetParent(root, name, plannedDirs); parentErr != nil {
			return fmt.Errorf(
				"%s: refusing to write through a link the filesystem cannot resolve (%w); "+
					"the target's parent directory will not exist when it is written, so create it or repoint the link, then rerun setup",
				path, parentErr,
			)
		}
		return nil
	case errors.Is(err, errGitDirManagedTarget):
		return fmt.Errorf(
			"%s: %w; setup installs instruction files, and none of them belongs in the "+
				"git directory, so repoint or remove the link, then rerun setup",
			path, err,
		)
	case errors.Is(err, errNonInstructionManagedTarget):
		// Named before isRootEscape for the same reason the case above is: this refusal is
		// raised by the resolver rather than by os.Root, so it carries no syscall errno and
		// would otherwise be reported as a repository escape — sending the reader to hunt a
		// link that leaves the root when the link never left it.
		return fmt.Errorf(
			"%s: %w, then rerun setup",
			path, err,
		)
	case isRootEscape(err):
		return fmt.Errorf(
			"%s: refusing to write through a link that leaves the repository (%w); "+
				"setup only writes inside the project root, so repoint or remove the link, then rerun setup",
			path, err,
		)
	default:
		// An unreadable parent directory, a symlink loop, or an I/O error is not an attack.
		// Report it as itself: naming it a repository escape would send the reader hunting a
		// link that does not exist and hide the cause that does.
		return fmt.Errorf("%s: inspect write target: %w", path, err)
	}
}

// ensureMissingTargetParent distinguishes a creatable missing leaf from a path whose parent is
// also absent. OpenFile creates only the leaf, so accepting the latter would let setup write
// the guide and an earlier instruction file before the eventual ENOENT. plannedDirs are the
// directories runInitAgents creates before any file write; an alias whose resolved parent is one
// of those remains safely creatable.
func ensureMissingTargetParent(root *os.Root, name string, plannedDirs []string) error {
	resolved, err := resolveContainedName(root, name)
	if err != nil {
		return err
	}
	parent := filepath.Dir(resolved)
	if parent == "." {
		return nil
	}
	info, err := root.Stat(parent)
	if err == nil {
		if info.IsDir() {
			return nil
		}
		return fmt.Errorf("%w: parent %q is not a directory", errUnresolvableAlias, parent)
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	for _, planned := range plannedDirs {
		resolvedPlanned, resolveErr := resolveContainedDirectoryName(root, planned)
		if resolveErr == nil {
			rel, relErr := filepath.Rel(filepath.Clean(parent), filepath.Clean(resolvedPlanned))
			if relErr == nil && filepath.IsLocal(rel) {
				// MkdirAll creates resolvedPlanned and every missing ancestor
				// between it and the root, including parent.
				return nil
			}
		}
	}
	return fmt.Errorf("%w: parent %q does not exist", errUnresolvableAlias, parent)
}

func rollbackManagedTargets(root *os.Root, guide string, createdGuide os.FileInfo, directories []createdManagedTarget) error {
	var cleanupErrs []error
	if createdGuide != nil {
		if err := removeOwnedManagedTarget(root, guide, createdGuide); err != nil {
			cleanupErrs = append(cleanupErrs, err)
		}
	}
	for i := len(directories) - 1; i >= 0; i-- {
		if err := removeOwnedManagedTarget(root, directories[i].name, directories[i].info); err != nil {
			cleanupErrs = append(cleanupErrs, err)
		}
	}
	return errors.Join(cleanupErrs...)
}

func removeOwnedManagedTarget(root *os.Root, name string, owned os.FileInfo) error {
	current, err := root.Lstat(name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("inspect %s before rollback: %w", name, err)
	}
	if !os.SameFile(owned, current) {
		return fmt.Errorf("refusing to remove %s during rollback because it was replaced concurrently", name)
	}
	if err := root.Remove(name); err != nil && !errors.Is(err, fs.ErrNotExist) {
		return fmt.Errorf("remove %s: %w", name, err)
	}
	return nil
}

// validateManagedTargetTopology ensures the directory and three file writes cannot become one
// another after alias resolution. AGENTS.md and CLAUDE.md may intentionally share a file, but the
// guide must stay distinct, and no file target may be an ancestor that MkdirAll will turn into a
// directory. Checking before reads and writes preserves the all-target preflight guarantee.
func validateManagedTargetTopology(root *os.Root, guideDir, guide, agents, claude string) error {
	dirName, dirInfo, err := resolvedManagedTarget(root, guideDir, true)
	if err != nil {
		return err
	}
	if dirInfo != nil && !dirInfo.IsDir() {
		return fmt.Errorf("%s: expected a directory, found %s", guideDir, fileTypeName(dirInfo.Mode()))
	}
	guideName, guideInfo, err := resolvedManagedTarget(root, guide, false)
	if err != nil {
		return err
	}
	if guideInfo != nil && !guideInfo.Mode().IsRegular() {
		return fmt.Errorf("%s: expected a regular file, found %s", guide, fileTypeName(guideInfo.Mode()))
	}
	if pathIsAncestorOrSame(guideName, dirName) {
		return fmt.Errorf("%s: managed guide collides with directory target %s", guide, guideDir)
	}

	for _, instruction := range []string{agents, claude} {
		instructionName, instructionInfo, resolveErr := resolvedManagedTarget(root, instruction, false)
		if resolveErr != nil {
			return resolveErr
		}
		if instructionInfo != nil && !instructionInfo.Mode().IsRegular() {
			return fmt.Errorf("%s: expected a regular file, found %s", instruction, fileTypeName(instructionInfo.Mode()))
		}
		if pathIsAncestorOrSame(instructionName, dirName) {
			return fmt.Errorf("%s: instruction target will be created as a directory by %s", instruction, guideDir)
		}
		if sameResolvedName(guideName, instructionName) ||
			(guideInfo != nil && instructionInfo != nil && os.SameFile(guideInfo, instructionInfo)) {
			return fmt.Errorf("%s and %s resolve to the same managed file", guide, instruction)
		}
	}
	return nil
}

func resolvedManagedTarget(root *os.Root, name string, directory bool) (string, os.FileInfo, error) {
	var (
		resolved string
		err      error
	)
	if directory {
		resolved, err = resolveContainedDirectoryName(root, name)
	} else {
		resolved, err = resolveContainedName(root, name)
	}
	if err != nil {
		return "", nil, err
	}
	info, err := statResolvedContained(root, resolved)
	if errors.Is(err, fs.ErrNotExist) {
		return resolved, nil, nil
	}
	return resolved, info, err
}

// statResolvedContained distinguishes a genuinely absent landing from an existing object the
// host cannot follow. The distinction matters on Windows, where an unknown name-surrogate
// reparse point can make Stat report ENOENT even though Lstat sees an entry; treating that as a
// creatable leaf would defer failure until after another managed file had been written.
func statResolvedContained(root *os.Root, resolved string) (os.FileInfo, error) {
	info, err := root.Stat(resolved)
	if !errors.Is(err, fs.ErrNotExist) {
		return info, err
	}
	if _, lstatErr := root.Lstat(resolved); lstatErr == nil {
		return nil, fmt.Errorf("%w: %s exists but cannot be followed", errUnresolvableAlias, resolved)
	} else if !errors.Is(lstatErr, fs.ErrNotExist) {
		return nil, lstatErr
	}
	return nil, err
}

func sameResolvedName(left, right string) bool {
	return filepath.Clean(left) == filepath.Clean(right)
}

func pathIsAncestorOrSame(ancestor, path string) bool {
	ancestor = filepath.Clean(ancestor)
	path = filepath.Clean(path)
	if ancestor == "." {
		return true
	}
	ancestorParts := splitPathComponents(ancestor)
	pathParts := splitPathComponents(path)
	if len(ancestorParts) > len(pathParts) {
		return false
	}
	for i := range ancestorParts {
		if ancestorParts[i] != pathParts[i] {
			return false
		}
	}
	return true
}

// isRootEscape reports whether err is os.Root refusing to resolve a path outside its root.
//
// os.Root signals that with an unexported sentinel (os.errPathEscapes, a plain errors.New), so
// there is nothing to match with errors.Is. What separates it from every other failure is
// provenance: an operational failure is the kernel's answer relayed verbatim and therefore wraps
// a syscall.Errno, while the escape refusal is produced by os.Root itself before it issues the
// syscall. os.ErrClosed and os.ErrInvalid are the only other refusals os.Root raises without a
// syscall and neither is about containment, so they are excluded here rather than left to fall
// through to the security wording.
//
// This classification is advisory, not the security boundary. writeContainedFile refuses the
// same escapes on its own, which is what lets the ambiguous case above be reported as an
// ordinary error instead of being assumed hostile.
func isRootEscape(err error) bool {
	var errno syscall.Errno
	if errors.As(err, &errno) {
		return false
	}
	// errUnresolvableAlias is raised by the walk above, not by os.Root, and reports the
	// kernel's answer as text rather than as a wrapped errno — so it reaches here looking
	// syscall-free. It is a broken path, not an escape; saying otherwise would send the
	// reader hunting a link that leaves when none does.
	// errGitDirManagedTarget is likewise not an escape: it is raised for a link that stays
	// comfortably inside the root and lands in `.git`. Classifying it as an escape would tell
	// the reader the link leaves the repository when the whole point is that it does not.
	return !errors.Is(err, errUnresolvableAlias) && !errors.Is(err, errGitDirManagedTarget) &&
		!errors.Is(err, os.ErrClosed) && !errors.Is(err, os.ErrInvalid)
}

// containedLinkHopLimit bounds the manual expansion at the host family's kernel limit. A single
// cross-platform value is unsafe: Darwin and the BSDs reject a chain before Linux does, and
// stripping the links before handing the result to os.Root must not turn their ELOOP into a write.
func containedLinkHopLimit(fullyQualifiedTarget bool) int {
	return linkHopLimitFor(runtime.GOOS, fullyQualifiedTarget)
}

// linkHopLimitFor is containedLinkHopLimit with the host family passed in, so every platform's
// limit can be asserted from one machine. The limit is the number of links this walk will follow
// before it returns ELOOP, and it must never EXCEED what the host's own pathname resolution
// allows: the links are stripped before the result is handed to os.Root, so a chain the kernel
// would have refused becomes a write if it is allowed here.
//
// AIX belongs with the System V family, not with the BSDs. Its pathname resolution stops at
// MAXSYMLINKS = 20, the same limit illumos and Solaris carry, while Darwin and the BSDs allow 32;
// grouping it at 31 authorised a 20-to-31-link AGENTS.md alias that AIX itself rejects, and the
// resolver would then have translated it into a direct in-repository name and written there.
//
// Where a family's limit is uncertain the SMALLER value is the safe one — it can only refuse a
// chain the kernel might have allowed, never allow one it would have refused — which is why every
// entry here sits at or below the host's own count rather than at the most permissive value that
// still passes a test.
func linkHopLimitFor(goos string, fullyQualifiedTarget bool) int {
	switch goos {
	case "windows":
		if fullyQualifiedTarget {
			return 31
		}
		return 63
	case "aix", "illumos", "solaris":
		return 19
	case "darwin", "dragonfly", "freebsd", "netbsd", "openbsd":
		return 31
	default:
		return 40
	}
}

// mkdirAllContained is os.Root.MkdirAll with the same alias handling the confined writes get, so a
// project whose .entire is an in-repository alias spelled as an absolute path installs instead of
// failing preflight. It creates one component at a time and returns only directories this call
// successfully created; callers can therefore roll them back without deleting a pre-existing
// entry that merely looked missing through Stat or appeared concurrently.
type createdManagedTarget struct {
	name string
	info os.FileInfo
}

func mkdirAllContained(root *os.Root, name string, perm os.FileMode) ([]createdManagedTarget, error) {
	resolved, err := resolveContainedDirectoryName(root, name)
	if err != nil {
		return nil, err
	}
	for len(resolved) > 1 && os.IsPathSeparator(resolved[len(resolved)-1]) {
		resolved = resolved[:len(resolved)-1]
	}
	if resolved == "." {
		return nil, nil
	}

	var created []createdManagedTarget
	current := ""
	for _, component := range splitPathComponents(resolved) {
		if component == "" || component == "." {
			continue
		}
		current = filepath.Join(current, component)
		mkdirErr := root.Mkdir(current, perm)
		if mkdirErr == nil {
			info, statErr := root.Lstat(current)
			if statErr != nil {
				return created, statErr
			}
			created = append(created, createdManagedTarget{name: current, info: info})
			continue
		}
		if !errors.Is(mkdirErr, fs.ErrExist) {
			return created, mkdirErr
		}
		info, statErr := root.Stat(current)
		if statErr != nil {
			return created, statErr
		}
		if !info.IsDir() {
			return created, fmt.Errorf("%s: expected a directory, found %s", current, fileTypeName(info.Mode()))
		}
	}
	return created, nil
}

// resolveContainedName rewrites name into the equivalent os.Root can resolve. It is the single
// place confinement understands an alias, and every sink plus the preflight above goes through it,
// so no call site can be the one that forgets.
//
// os.Root resolves each component with openat relative to the opened directory, which is exactly
// what makes it a boundary — and also means it has no starting point for a symlink whose target is
// spelled as an absolute path. It refuses such a link as an escape even when that path names a
// file inside the very repository being written to, which is a legitimate and previously working
// shape of the documented AGENTS.md/CLAUDE.md alias. Confinement must judge where a link LANDS,
// not how it is spelled — and where it lands is only visible once the WHOLE chain is followed, so
// an absolute hop reached through a relative one has to be resolved too.
//
// So this walks the chain the way the kernel does. resolved holds the prefix already stripped of
// symlinks, which is half of what makes ".." correct: popping its last element is what the kernel
// does after following a link, whereas trimming the name as text would ignore the link. The other
// half is that the kernel must have been able to take that step at all — see
// ensureParentTraversable, which asks it before anything is popped. A relative
// target is pushed back as components so its own links are expanded in turn; an absolute target
// that lands inside the repository restarts the walk from the root under its repository-relative
// name. containedLinkHopLimit bounds the expansion at the host family's kernel limit.
//
// Any chain that leaves the root — an absolute target outside it, or a ".." above it — returns the
// ORIGINAL name so os.Root walks the real links itself and refuses them. That is the whole safety
// argument: this function only ever hands os.Root a name, never a file, so it is a translation and
// never a permission, and a rewrite that is wrong can only fail closed.
func resolveContainedName(root *os.Root, name string) (string, error) {
	return resolveContainedNameWithOptions(root, name, false)
}

// resolveContainedDirectoryName permits a terminal directory requirement to name a missing
// landing because its caller is MkdirAll (or the preflight for that exact operation). File sinks
// use resolveContainedName and still reject the same spelling before any write.
func resolveContainedDirectoryName(root *os.Root, name string) (string, error) {
	return resolveContainedNameWithOptions(root, name, true)
}

// resolveContainedNameWithOptions is resolveContainedLanding plus the one landing that
// containment alone cannot refuse: a managed target that resolves INSIDE the repository's git
// directory.
//
// os.Root keeps the write in the project root, and until now that was the whole argument — see
// the os.OpenRoot comment in runInitAgents, which reasons that a link staying inside the
// repository is safe to follow because the repository is where setup writes anyway. That
// is true of repository CONTENT and false of `.git`, which is inside the root and is not content.
// A hostile checkout that commits `CLAUDE.md -> .git/config` gets the managed block appended to
// git's own config, and git then refuses to operate on the repository at all ("fatal: bad config
// line N"); `.git/hooks/*` is the same primitive aimed somewhere worse. Nothing about the
// documented alias needs it: docs/agents.md offers symlinks so AGENTS.md and CLAUDE.md can share
// ONE INSTRUCTION FILE, and no instruction file lives in `.git`.
//
// It is also the boundary the rest of the tool already holds from the other side. The indexer
// refuses to READ inside a git directory whatever its name or depth (hasGitDirComponent, which
// this asks through pathLandsInGitDir rather than restating); a writer that will not read
// there must not write there either.
//
// This sits on the resolver rather than on the preflight because the preflight is not the
// enforcement: ensureContainedInRepo is explicitly not atomic with the write, so a link swapped
// in afterwards would pass a preflight-only check. Every stat, read and write of a managed target
// resolves through here, so each one re-asks, and a link swapped between them is refused by the
// operation that finds it.
func resolveContainedNameWithOptions(root *os.Root, name string, allowMissingDirectory bool) (string, error) {
	resolved, err := resolveContainedLanding(root, name, allowMissingDirectory)
	if err != nil {
		return "", err
	}
	if pathLandsInGitDir(resolved) && gitDirSpellingReachesTheGitDir(root, resolved) {
		return "", fmt.Errorf(
			"%w: %s resolves to %s, inside the repository's git directory, where setup must never write",
			errGitDirManagedTarget, name, filepath.ToSlash(resolved),
		)
	}
	if administrative, inside := landsInGitAdministrativeDirectory(root, resolved); inside {
		return "", fmt.Errorf(
			"%w: %s resolves to %s, inside %s, which is this repository's git directory whatever it is named",
			errGitDirManagedTarget, name, filepath.ToSlash(resolved), filepath.ToSlash(administrative),
		)
	}
	// Directory resolutions are excluded because the landing they name is a directory, and the
	// question below is about the FILE a managed instruction target is written into. The guide
	// directory's own containment is settled by the refusals above.
	if !allowMissingDirectory {
		if err := refuseNonInstructionLanding(root, name, resolved); err != nil {
			return "", err
		}
	}
	return resolved, nil
}

// errGitDirManagedTarget marks a managed target whose resolution lands in the git directory.
var errGitDirManagedTarget = errors.New("refusing to write into the git directory")

// gitDirSpellingReachesTheGitDir confirms with THIS filesystem the question pathLandsInGitDir
// answers from the name alone.
//
// The fold is there because macOS and Windows resolve a repository-chosen link target
// case-insensitively, so a committed `CLAUDE.md -> .GIT/config` opens `.git/config` and an exact
// comparison would be a bypass on exactly the two platforms most development happens on. Where the
// kernel does NOT fold, that reasoning describes nothing: `.GIT` is then an ordinary directory no
// git command has ever used, and refusing a contained markdown landing inside it rejects a
// legitimate alias — `AGENTS.md -> .GIT/rules.md` — for a spelling alone.
//
// So the fold is kept and then CHECKED. An exact `.git` component is the git directory whatever
// the filesystem does. A case variant is one only when the two spellings open the same directory,
// which is a question for the filesystem rather than for the text. Anything unanswerable keeps the
// fold's answer, so this can only ever confirm a refusal the name rule already raised, never
// withdraw one it could not decide.
func gitDirSpellingReachesTheGitDir(root *os.Root, resolved string) bool {
	components := splitPathComponents(resolved)
	for i, component := range components {
		if component == ".git" {
			return true
		}
		if !strings.EqualFold(component, ".git") {
			continue
		}
		spelled, spelledErr := root.Stat(filepath.Join(components[:i+1]...))
		if spelledErr != nil {
			// The variant names nothing that can be compared. On a folding filesystem it
			// would name `.git` whenever `.git` exists, so this is either a case-sensitive
			// filesystem with nothing there yet or an unreadable ancestry; neither is
			// evidence, and the fold stands.
			return true
		}
		exact, exactErr := root.Stat(filepath.Join(append(components[:i:i], ".git")...))
		if exactErr != nil {
			// There is no `.git` beside it for the variant to be an alias OF.
			continue
		}
		if os.SameFile(spelled, exact) {
			return true
		}
	}
	return false
}

// landsInGitAdministrativeDirectory reports the git administrative directory a resolved landing is
// inside, whatever that directory is NAMED, and whether it found one.
//
// pathLandsInGitDir above answers a question about a NAME: it refuses a landing that spells a
// `.git` component. That is the only shape it can see, and git does not require that shape. A
// repository created with `git init --separate-git-dir=admin` keeps a `.git` POINTER FILE holding
// `gitdir: <path>` and its real administrative directory somewhere else; a repository initialised
// under GIT_DIR has no `.git` entry at all. In both, `git rev-parse --absolute-git-dir` names a
// directory whose components spell nothing the name rule recognises, so every route the name rule
// closes reopens. Measured on this branch before this check, in a `--separate-git-dir` repository
// whose administrative directory is `admin/`: a committed `CLAUDE.md -> admin/config` exited 0 with
// the managed block appended to git's real config, after which every git command failed with
// "fatal: bad config line 9"; `.entire -> admin/refs/heads` wrote the guide into the real ref store
// and git reported "ignoring broken ref refs/heads/graph-agent.md"; and `AGENTS.md ->
// admin/hooks/pre-commit` appended to an executable hook.
//
// The question is put to the FILESYSTEM rather than to `git rev-parse`, and re-asked at every
// resolution rather than answered once at startup. Both follow from the rule the rest of this file
// already holds itself to: the preflight is not the enforcement, so a directory that becomes a git
// directory between two operations must be refused by the operation that finds it, which a value
// cached at startup cannot do. Asking git would also make the answer depend on a binary being
// installed, on $GIT_DIR in this process's environment, and on the current working directory —
// none of which describe the repository named by --repo.
//
// What is asked is git's own is_git_directory(): a HEAD, plus objects/ and refs/. The
// commondir/gitdir alternative admits a linked worktree's administrative directory, which keeps
// those two pointer files in place of its own object and ref stores.
//
// The `.git` pointer file's TEXT is deliberately not consulted. sem's gitDirExcluder — the READ
// side of this same boundary, which already resolves separate-git-dir pointers — records why: the
// pointer is attacker-controlled input, so git resolves it and then asks is_git_directory() of the
// target anyway, and a `gitdir:` naming an ordinary directory is "fatal: not a git repository" to
// git rather than a git directory. Once that structure test is applied, the pointer says nothing
// this walk has not already asked: a landing inside the target has the target among its own
// ancestors, and a target outside the repository is refused by os.Root before it gets here. Reading
// the text without the structure test would only add a way for a repository to make an ordinary
// directory of its own unwritable.
func landsInGitAdministrativeDirectory(root *os.Root, resolved string) (string, bool) {
	components := splitPathComponents(resolved)
	for i := 1; i <= len(components); i++ {
		prefix := filepath.Join(components[:i]...)
		if prefix == "" || prefix == "." {
			continue
		}
		if isGitAdministrativeDirectory(root, prefix) {
			return prefix, true
		}
	}
	return "", false
}

// isGitAdministrativeDirectory applies git's own is_git_directory() test to a repo-relative
// directory: a HEAD, plus either the object and ref stores or the commondir/gitdir pointers a
// linked worktree keeps instead of them.
func isGitAdministrativeDirectory(root *os.Root, dir string) bool {
	if info, err := root.Stat(filepath.Join(dir, "HEAD")); err != nil || info.IsDir() {
		return false
	}
	objects, objectsErr := root.Stat(filepath.Join(dir, "objects"))
	refs, refsErr := root.Stat(filepath.Join(dir, "refs"))
	if objectsErr == nil && refsErr == nil && objects.IsDir() && refs.IsDir() {
		return true
	}
	for _, pointer := range []string{"commondir", "gitdir"} {
		if info, err := root.Stat(filepath.Join(dir, pointer)); err == nil && !info.IsDir() {
			return true
		}
	}
	return false
}

// errNonInstructionManagedTarget marks a managed target whose resolved landing is not an
// agent-instruction file.
var errNonInstructionManagedTarget = errors.New("refusing to write outside an agent-instruction file")

// maxManagedLandingBytes bounds how much of a landing is read to recognise it. It bounds the READ,
// not the file: an instruction file larger than this is recognised by its name like any other, and
// only a landing whose name is unrecognised is read at all.
const maxManagedLandingBytes = 4 << 20

// agentInstructionFileNames are agent-instruction files that carry no markdown extension. Every
// entry only ever ADMITS a landing, so the list being incomplete costs a refusal a user can work
// around by renaming, never a corrupted file — which is the whole reason this is a list of what
// may be written rather than a list of what may not.
var agentInstructionFileNames = map[string]struct{}{
	".cursorrules":   {},
	".clinerules":    {},
	".windsurfrules": {},
	".goosehints":    {},
}

// agentGuideHeading is the guide's own first line, which is what identifies a file this command
// previously wrote the guide into. Deriving it from the guide keeps the two from drifting apart.
var agentGuideHeading = "# Entire repository agent guide"

// isInstructionFileName reports whether a landing's base name is an agent-instruction file.
//
// Markdown is the test because markdown is what setup writes. The comparison folds case for
// the same reason PathLandsInGitDir folds: macOS and Windows resolve these names
// case-insensitively, so `README.MD` and `readme.md` are one file there.
func isInstructionFileName(base string) bool {
	switch strings.ToLower(filepath.Ext(base)) {
	case ".md", ".markdown", ".mdown", ".mkd":
		return true
	}
	_, known := agentInstructionFileNames[strings.ToLower(base)]
	return known
}

// refuseNonInstructionLanding refuses a managed target that resolves onto an EXISTING file which is
// not an agent-instruction file.
//
// The git-directory refusals above name one destination each. That is a denylist, and a denylist of
// destinations cannot be finished: `CLAUDE.md -> Makefile`, `-> .github/workflows/ci.yml` and
// `-> .envrc` were all measured on this branch appending the managed block to the victim's real
// build, CI and environment files, exit 0 — and every build system, task runner and shell
// initialisation file yet to be invented is another entry someone has to remember to add. The list
// that CAN be finished is the list of things setup is for: docs/agents.md offers the alias so
// that AGENTS.md and CLAUDE.md may share ONE INSTRUCTION FILE, so an alias that lands anywhere else
// is not a use of the feature, and refusing it costs the documented case nothing.
//
// Three landings are deliberately not refused, and each is a case where there is nothing to
// protect:
//
//   - A landing that DOES NOT EXIST. setup creates all of its targets, and the documented
//     dangling alias (CLAUDE.md -> AGENTS.md before AGENTS.md exists) depends on it. Nothing is
//     destroyed: the file this command creates holds this command's own markdown, mode 0644, and
//     shows up untracked in `git status` — the harm this refusal exists for is the SILENT rewrite
//     of a file that was already doing a job.
//   - A landing that already carries this command's own output. A file setup wrote once must
//     stay writable on the next run whatever it is named, or a first run would succeed and every
//     later one fail.
//   - A landing that is not a regular file, or cannot be stat'ed. Those are not this refusal's
//     question; the operation that follows reports them for what they are.
func refuseNonInstructionLanding(root *os.Root, name, resolved string) error {
	if isInstructionFileName(filepath.Base(resolved)) {
		return nil
	}
	info, err := root.Stat(resolved)
	if err != nil || !info.Mode().IsRegular() {
		return nil
	}
	if landingCarriesManagedContent(root, resolved) {
		return nil
	}
	return fmt.Errorf(
		"%w: %s resolves to %s, which is not an agent-instruction file; setup installs its managed block only into instruction files, so alias it to one",
		errNonInstructionManagedTarget, name, filepath.ToSlash(resolved),
	)
}

// landingCarriesManagedContent reports whether a landing already holds output this command wrote:
// the managed pointer block, or the guide's own heading.
func landingCarriesManagedContent(root *os.Root, resolved string) bool {
	file, err := root.Open(resolved)
	if err != nil {
		return false
	}
	defer file.Close()
	content, err := io.ReadAll(io.LimitReader(file, maxManagedLandingBytes))
	if err != nil {
		return false
	}
	// Recognize the exact redirect emitted by migration, including redirects
	// from earlier versions, so non-Markdown aliases remain regenerable.
	if bytes.Equal(content, []byte(legacyRedirect)) {
		return true
	}
	for _, marker := range []string{agentPointerBegin, agentGuideHeading,
		"<!-- entire-graph:begin -->", "<!-- entire-brain:begin -->",
		"# entire-graph — instructions for coding agents (follow directly)", "# Entire Brain coding-agent guide"} {
		if bytes.Contains(content, []byte(marker)) {
			return true
		}
	}
	return false
}

func resolveContainedLanding(root *os.Root, name string, allowMissingDirectory bool) (string, error) {
	pending := splitPathComponents(name)
	var resolved []string
	requiresDirectory := false
	fullyQualifiedTarget := false
	var windowsFinalDirectory *bool
	for hops := 0; len(pending) > 0; {
		component := pending[0]
		pending = pending[1:]
		switch component {
		case "":
			// A trailing separator requires the landing to be a directory. Preserve that
			// requirement in the name handed to os.Root; an empty component in the middle
			// is just a repeated separator.
			if len(pending) == 0 {
				requiresDirectory = true
			}
			continue
		case ".":
			// A terminal "/." carries the same directory requirement as a trailing
			// separator. Interior dots may be dropped because the following component
			// still forces the prefix to be traversed as a directory.
			if len(pending) == 0 {
				requiresDirectory = true
			}
			continue
		case "..":
			if len(resolved) == 0 {
				// Above the root. Let os.Root refuse the real chain.
				return name, nil
			}
			if err := ensureParentTraversable(root, resolved); err != nil {
				return "", err
			}
			resolved = resolved[:len(resolved)-1]
			continue
		}
		candidate := filepath.Join(append(slices.Clone(resolved), component)...)
		info, err := root.Lstat(candidate)
		if err != nil {
			if errors.Is(err, fs.ErrNotExist) {
				resolved = append(resolved, component)
				continue
			}
			return "", err
		}
		isSymlink := info.Mode()&os.ModeSymlink != 0
		isWindowsReparsePoint := runtime.GOOS == "windows" && info.Mode()&os.ModeIrregular != 0
		if !isSymlink && !isWindowsReparsePoint {
			resolved = append(resolved, component)
			continue
		}
		var target string
		if runtime.GOOS == "windows" {
			rawTarget, kind, rawErr := windowsRawReparseTarget(root.Name(), candidate, info)
			if rawErr != nil {
				return "", fmt.Errorf("%w: cannot inspect raw Windows reparse target: %v", errUnresolvableAlias, rawErr)
			}
			switch kind {
			case windowsReparseOpaqueAlias:
				// A NAME SURROGATE whose tag this code cannot decode. Windows follows it
				// while resolving the path, so calling it an ordinary component would
				// leave its own chain neither expanded nor counted, and an alias the
				// kernel refuses could be translated into a repository-relative name and
				// written to. There is nothing to resolve and nothing safe to assume.
				return "", fmt.Errorf(
					"%w: %s is a Windows reparse point of an unsupported kind that the kernel follows",
					errUnresolvableAlias, candidate)
			case windowsReparseInert:
				// Since Go 1.23, Windows reports every reparse point as
				// ModeIrregular. Preserve tags that do not participate in path
				// resolution for the ordinary file-type check below.
				if isWindowsReparsePoint && !isSymlink {
					resolved = append(resolved, component)
					continue
				}
				return "", fmt.Errorf("%w: cannot inspect raw Windows reparse target", errUnresolvableAlias)
			}
			// Resolve the raw target from the same reparse-buffer snapshot that was
			// screened, so malformed offsets never reach Readlink's unsafe parser and
			// an in-place update cannot pair an unchecked target with this walk.
			target = rawTarget
		} else {
			var readErr error
			target, readErr = root.Readlink(candidate)
			if readErr != nil {
				return "", readErr
			}
		}
		if runtime.GOOS == "windows" {
			linkDirectory, ok := windowsLinkRequiresDirectory(info)
			if !ok {
				return "", fmt.Errorf("%w: cannot determine Windows link type for %s", errUnresolvableAlias, candidate)
			}
			if len(pending) > 0 {
				if !linkDirectory {
					return "", fmt.Errorf("%w: Windows file symlink %s cannot be traversed as a directory", errUnresolvableAlias, candidate)
				}
			} else {
				if windowsFinalDirectory != nil && *windowsFinalDirectory != linkDirectory {
					return "", fmt.Errorf("%w: Windows link chain changes its required target type", errUnresolvableAlias)
				}
				required := linkDirectory
				windowsFinalDirectory = &required
			}
		}
		hops++
		if filepath.IsAbs(target) || filepath.VolumeName(target) != "" ||
			(len(target) > 0 && os.IsPathSeparator(target[0])) {
			fullyQualifiedTarget = true
		}
		if hops > containedLinkHopLimit(fullyQualifiedTarget) {
			return "", &fs.PathError{Op: "resolve", Path: name, Err: syscall.ELOOP}
		}
		if !filepath.IsAbs(target) {
			// Windows drive-relative (C:foo) and drive-rooted (\foo) targets are not
			// link-relative even though filepath.IsAbs reports false. A drive-relative
			// target has process-global semantics and is left for os.Root to reject.
			if filepath.VolumeName(target) != "" {
				return name, nil
			}
			if len(target) > 0 && os.IsPathSeparator(target[0]) {
				// A Windows drive-rooted target (\foo) is anchored at the link's
				// volume. Expand that volume without cleaning the suffix so a legitimate
				// in-repository target can be judged by filesystem identity.
				target = filepath.VolumeName(root.Name()) + target
			} else {
				if runtime.GOOS == "windows" {
					// Windows applies lexical cleaning to the entire path before it
					// opens any component, including after substituting a relative
					// reparse target. Rebuild that whole path here so a/../b has the
					// same meaning as b even when a is missing or not a directory.
					combined := strings.Join(resolved, string(filepath.Separator))
					if combined != "" {
						combined += string(filepath.Separator)
					}
					combined += target
					if len(pending) > 0 {
						combined += string(filepath.Separator) + strings.Join(pending, string(filepath.Separator))
					}
					resolved = resolved[:0]
					pending = splitPathComponents(cleanWindowsPathPreservingDirectory(combined))
					continue
				}
				pending = append(splitPathComponents(target), pending...)
				continue
			}
		}
		if runtime.GOOS == "windows" {
			if windowsPathDisablesCleaning(target) {
				// Extended/device paths disable parts of Win32 parsing that the
				// confined relative operations below necessarily apply (including
				// separator and trailing-dot handling). There is no generally safe
				// spelling-preserving translation, so fail before any write.
				return "", fmt.Errorf("%w: unsupported Windows extended or device path", errUnresolvableAlias)
			}
			target = cleanWindowsPathPreservingDirectory(target)
		}
		rel, prefixHops, ok := repoRelativeName(root.Name(), target)
		if !ok {
			// Lands outside. Let os.Root refuse the real chain.
			return name, nil
		}
		hops += prefixHops
		if hops > containedLinkHopLimit(fullyQualifiedTarget) {
			return "", &fs.PathError{Op: "resolve", Path: name, Err: syscall.ELOOP}
		}
		// An absolute target is anchored at the root, so the walk restarts there.
		resolved = resolved[:0]
		pending = append(splitPathComponents(rel), pending...)
	}
	result := "."
	if len(resolved) > 0 {
		result = filepath.Join(resolved...)
	}
	if windowsFinalDirectory != nil {
		info, err := statResolvedContained(root, result)
		switch {
		case err == nil && info.IsDir() != *windowsFinalDirectory:
			return "", fmt.Errorf("%w: Windows link target type does not match the link", errUnresolvableAlias)
		case errors.Is(err, fs.ErrNotExist) && *windowsFinalDirectory != allowMissingDirectory:
			return "", fmt.Errorf("%w: dangling Windows link type does not match the managed target", errUnresolvableAlias)
		case err != nil && !errors.Is(err, fs.ErrNotExist):
			return "", err
		}
	}
	if requiresDirectory {
		result += string(filepath.Separator)
		if _, err := root.Lstat(result); err != nil {
			if allowMissingDirectory && errors.Is(err, fs.ErrNotExist) {
				return result, nil
			}
			return "", fmt.Errorf("%w: %v", errUnresolvableAlias, err)
		}
	}
	if len(resolved) == 0 {
		// The chain resolved to the repository root itself.
		return result, nil
	}
	return result, nil
}

// splitPathComponents preserves empty and terminal components while accepting every separator
// the host accepts. In particular, Windows treats both '\\' and '/' as separators; leaving '/'
// embedded in a component would let filepath.Join clean a raw "missing/../victim" before the
// component walker can ask the filesystem whether "missing" is traversable.
func splitPathComponents(path string) []string {
	components := make([]string, 0, strings.Count(path, string(filepath.Separator))+1)
	start := 0
	for i := 0; i < len(path); i++ {
		if os.IsPathSeparator(path[i]) {
			components = append(components, path[start:i])
			start = i + 1
		}
	}
	return append(components, path[start:])
}

func cleanWindowsPathPreservingDirectory(path string) string {
	requiresDirectory := len(path) > 0 && os.IsPathSeparator(path[len(path)-1])
	if !requiresDirectory {
		components := splitPathComponents(path)
		requiresDirectory = len(components) > 0 && components[len(components)-1] == "."
	}
	cleaned := filepath.Clean(path)
	if requiresDirectory && (len(cleaned) == 0 || !os.IsPathSeparator(cleaned[len(cleaned)-1])) {
		cleaned += string(filepath.Separator)
	}
	return cleaned
}

func windowsPathDisablesCleaning(path string) bool {
	upper := strings.ToUpper(strings.ReplaceAll(path, "/", `\`))
	return strings.HasPrefix(upper, `\\?\`) || strings.HasPrefix(upper, `\\.\`) ||
		strings.HasPrefix(upper, `\??\`)
}

// errUnresolvableAlias marks an alias spelling that does not name a creatable managed target.
// This includes a ".." over a component the kernel cannot traverse and a file target ending in
// "/" or "/.". Folding the kernel's answer in as text rather than wrapping it keeps
// os.IsNotExist from reading either shape as the ordinary creatable-file case.
var errUnresolvableAlias = errors.New("link target is not traversable as written")

// ensureParentTraversable asks the kernel whether ".." may be taken out of the last component of
// resolved, and is what makes collapsing it equivalent to the walk the kernel would perform.
//
// filepath.Abs, filepath.Join and filepath.Clean collapse ".." LEXICALLY — before a single
// component is opened — so text alone cannot tell a legal traversal from one that never happens.
// A prefix that does not exist, is not a directory, or cannot be searched stops the kernel with
// ENOENT/ENOTDIR/EACCES; erasing it as text instead leaves the remaining elements naming a file
// the kernel would never have reached, and setup would write there.
//
// os.Root is the oracle rather than a rule reconstructed here: it resolves each component with
// openat, ".." included, so handing it the prefix with the ".." still attached returns exactly
// the kernel's own verdict — including reasons this code does not enumerate, such as a directory
// without search permission. The probe path is assembled with strings.Join, not filepath.Join,
// because Join cleans: it would delete the ".." this probe exists to send to the kernel.
//
// The pop itself stays lexical, and is correct once the probe passes: resolved holds only
// components already stripped of symlinks, so its parent is its textual parent.
func ensureParentTraversable(root *os.Root, resolved []string) error {
	probe := strings.Join(append(slices.Clone(resolved), ".."), string(filepath.Separator))
	if _, err := root.Lstat(probe); err != nil {
		return fmt.Errorf("%w: %v", errUnresolvableAlias, err)
	}
	return nil
}

// repoRelativeName reports whether target lands inside the repository rooted at rootPath, and
// under what name. It deliberately preserves the raw suffix after the repository root: cleaning
// an absolute target such as /repo/missing/../victim before the component walk would erase the
// missing directory the kernel stops at and redirect the write to victim.
//
// Each raw prefix is compared with the root by filesystem identity. That supports roots reached
// through a symlinked parent and case-only spelling differences without collapsing any remaining
// components. A prefix that lands in a repository subdirectory through an external directory
// alias is mapped separately, only after that prefix resolved successfully; its untouched suffix
// is then appended for the confined component walk to validate. The returned name is still
// resolved by os.Root, so this translation never grants access outside the root.
func repoRelativeName(rootPath, target string) (string, int, bool) {
	rootInfo, err := os.Stat(rootPath)
	if err != nil {
		return "", 0, false
	}

	// Do not probe a different UNC share when the repository root has another spelling;
	// os.Root will reject that absolute link without contacting the remote filesystem.
	// Local device and volume-GUID spellings are left to the identity check because they
	// can name the same directory as an ordinary drive path.
	if runtime.GOOS == "windows" {
		targetVolume := filepath.VolumeName(target)
		if targetShare, remote := uncShareName(target); remote {
			rootShare, rootRemote := uncShareName(rootPath)
			if !rootRemote || !strings.EqualFold(rootShare, targetShare) {
				return "", 0, false
			}
		} else if isUNCVolume(targetVolume) {
			return "", 0, false
		}
	}

	if rel, hops, ok := repoRelativeRawName(rootInfo, target); ok {
		return rel, hops, true
	}
	return "", 0, false
}

func isUNCVolume(volume string) bool {
	normalized := strings.ReplaceAll(volume, "/", `\`)
	upper := strings.ToUpper(normalized)
	if upper == `\\?\UNC` || upper == `\??\UNC` ||
		strings.HasPrefix(upper, `\\?\UNC\`) || strings.HasPrefix(upper, `\\.\UNC\`) ||
		strings.HasPrefix(upper, `\??\UNC\`) {
		return true
	}
	for _, prefix := range []string{`\\?\`, `\\.\`, `\??\`} {
		if !strings.HasPrefix(upper, prefix) {
			continue
		}
		device := strings.TrimSuffix(strings.TrimPrefix(upper, prefix), `\`)
		if len(device) == 2 && device[1] == ':' {
			return false
		}
		if strings.HasPrefix(device, `VOLUME{`) && strings.HasSuffix(device, `}`) {
			return false
		}
		// Unknown device namespaces include GLOBALROOT and named-pipe/network
		// providers. Refuse them before any filesystem probe; only known local
		// drive and volume-GUID spellings are safe to identity-check.
		return true
	}
	return strings.HasPrefix(normalized, `\\`)
}

// uncShareName returns a namespace-independent server/share key for every UNC spelling Windows'
// path parser accepts. filepath.VolumeName is insufficient here: for an extended UNC path it
// returns only "\\?\UNC", which would make two different remote shares look like one volume.
func uncShareName(path string) (string, bool) {
	normalized := strings.ReplaceAll(path, "/", `\`)
	upper := strings.ToUpper(normalized)
	var rest string
	switch {
	case strings.HasPrefix(upper, `\\?\UNC\`):
		rest = normalized[len(`\\?\UNC\`):]
	case strings.HasPrefix(upper, `\\.\UNC\`):
		rest = normalized[len(`\\.\UNC\`):]
	case strings.HasPrefix(upper, `\??\UNC\`):
		rest = normalized[len(`\??\UNC\`):]
	case strings.HasPrefix(normalized, `\\`) &&
		!strings.HasPrefix(upper, `\\?\`) && !strings.HasPrefix(upper, `\\.\`):
		rest = normalized[2:]
	default:
		return "", false
	}
	parts := strings.Split(rest, `\`)
	if len(parts) < 2 || parts[0] == "" || parts[1] == "" {
		return strings.ToUpper(rest), true
	}
	return strings.ToUpper(parts[0] + `\` + parts[1]), true
}

// repoRelativeRawName first looks for a raw prefix that names the root directly. If none does, it
// resolves each successfully traversed prefix independently and checks whether that prefix lands
// in a root subdirectory. It never resolves the whole target and then appends a cleaned result:
// the remaining raw suffix may contain a ".." whose preceding component the kernel cannot enter.
func repoRelativeRawName(rootInfo os.FileInfo, target string) (string, int, bool) {
	if rel, hops, ok := repoRelativeDirectName(rootInfo, target); ok {
		return rel, hops, true
	}

	volumeLen := len(filepath.VolumeName(target))
	end := volumeLen
	for end < len(target) && os.IsPathSeparator(target[end]) {
		end++
	}
	for end < len(target) {
		for end < len(target) && os.IsPathSeparator(target[end]) {
			end++
		}
		if end == len(target) {
			break
		}
		for end < len(target) && !os.IsPathSeparator(target[end]) {
			end++
		}
		prefix := target[:end]
		if _, err := os.Stat(prefix); err != nil {
			continue
		}
		resolvedPrefix, hops, err := resolvePathAndCountLinks(prefix)
		if err != nil {
			continue
		}
		base, _, ok := repoRelativeDirectName(rootInfo, resolvedPrefix)
		if !ok {
			continue
		}
		return appendRawRelativeSuffix(base, target[end:]), hops, true
	}
	return "", 0, false
}

// repoRelativeDirectName finds the first raw prefix that names the repository root and returns
// the untouched suffix after it. Prefixes are passed to os.Stat exactly as spelled, so a symlink
// or ".." is resolved by the kernel before identity is compared; the suffix is not cleaned.
func repoRelativeDirectName(rootInfo os.FileInfo, target string) (string, int, bool) {
	volumeLen := len(filepath.VolumeName(target))
	end := volumeLen
	for end < len(target) && os.IsPathSeparator(target[end]) {
		end++
	}
	if end > 0 {
		if rel, ok := relativeSuffixIfRoot(rootInfo, target, end); ok {
			_, hops, err := resolvePathAndCountLinks(target[:end])
			return rel, hops, err == nil
		}
	}
	for end < len(target) {
		for end < len(target) && os.IsPathSeparator(target[end]) {
			end++
		}
		if end == len(target) {
			break
		}
		for end < len(target) && !os.IsPathSeparator(target[end]) {
			end++
		}
		if rel, ok := relativeSuffixIfRoot(rootInfo, target, end); ok {
			_, hops, err := resolvePathAndCountLinks(target[:end])
			return rel, hops, err == nil
		}
	}
	return "", 0, false
}

// resolvePathAndCountLinks resolves path while counting every link the host follows, including
// links in an absolute target's directory prefix. Those prefix links are invisible after the
// target is translated to a repository-relative name, but the kernel counts them toward the same
// ELOOP limit as the link whose target contained them. Counting only the links opened through
// os.Root would therefore authorize chains the host rejects (for example, each /tmp component on
// macOS also follows /tmp -> /private/tmp).
//
// The walk mirrors filepath.EvalSymlinks' component semantics but returns the count rather than a
// cleaned name. Callers first prove the prefix resolves and lands inside the repository; any race
// or unexpected spelling encountered here is an error, so this helper can only make translation
// fail closed.
func resolvePathAndCountLinks(path string) (string, int, error) {
	original := path
	volumeLen := len(filepath.VolumeName(path))
	if volumeLen < len(path) && os.IsPathSeparator(path[volumeLen]) {
		volumeLen++
	}
	volume := path[:volumeLen]
	dest := volume
	hops := 0

	for start, end := volumeLen, volumeLen; start < len(path); start = end {
		for start < len(path) && os.IsPathSeparator(path[start]) {
			start++
		}
		end = start
		for end < len(path) && !os.IsPathSeparator(path[end]) {
			end++
		}

		isWindowsDot := runtime.GOOS == "windows" && path[len(filepath.VolumeName(path)):] == "."
		if end == start {
			break
		}
		component := path[start:end]
		if component == "." && !isWindowsDot {
			continue
		}
		if component == ".." {
			lastSeparator := len(dest) - 1
			for ; lastSeparator >= volumeLen; lastSeparator-- {
				if os.IsPathSeparator(dest[lastSeparator]) {
					break
				}
			}
			if lastSeparator < volumeLen || dest[lastSeparator+1:] == ".." {
				if len(dest) > volumeLen {
					dest += string(filepath.Separator)
				}
				dest += ".."
			} else {
				dest = dest[:lastSeparator]
			}
			continue
		}

		if len(dest) > len(filepath.VolumeName(dest)) && !os.IsPathSeparator(dest[len(dest)-1]) {
			dest += string(filepath.Separator)
		}
		dest += component

		info, err := os.Lstat(dest)
		if err != nil {
			return "", 0, err
		}
		isSymlink := info.Mode()&os.ModeSymlink != 0
		isWindowsReparsePoint := runtime.GOOS == "windows" && info.Mode()&os.ModeIrregular != 0
		if !isSymlink && !isWindowsReparsePoint {
			if !info.IsDir() && end < len(path) {
				return "", 0, &fs.PathError{Op: "resolve", Path: original, Err: syscall.ENOTDIR}
			}
			continue
		}

		var link string
		if runtime.GOOS == "windows" {
			rawTarget, kind, rawErr := windowsRawReparseTargetAtPath(dest, info)
			if rawErr != nil {
				return "", 0, rawErr
			}
			switch kind {
			case windowsReparseOpaqueAlias:
				// The prefix of an absolute target is where this matters most: a name
				// surrogate here is FOLLOWED by Windows and its hops belong to the same
				// ELOOP budget as the link that named the prefix. Skipping it counted
				// nothing and resolved nothing, so a chain Windows refuses could still be
				// translated into a direct in-repository name.
				return "", 0, fmt.Errorf(
					"%w: %s is a Windows reparse point of an unsupported kind that the kernel follows",
					errUnresolvableAlias, dest)
			case windowsReparseInert:
				if isWindowsReparsePoint && !isSymlink {
					if !info.IsDir() && end < len(path) {
						return "", 0, &fs.PathError{Op: "resolve", Path: original, Err: syscall.ENOTDIR}
					}
					continue
				}
				return "", 0, fmt.Errorf("cannot inspect raw Windows reparse target")
			}
			link = rawTarget
		} else {
			var readErr error
			link, readErr = os.Readlink(dest)
			if readErr != nil {
				return "", 0, readErr
			}
		}
		hops++
		if hops > 255 {
			return "", 0, &fs.PathError{Op: "resolve", Path: original, Err: syscall.ELOOP}
		}
		if isWindowsDot && !filepath.IsAbs(link) {
			break
		}

		// A rooted Windows target without its own volume stays on the volume of the
		// link being followed. Make that implicit anchor explicit before restarting.
		if runtime.GOOS == "windows" && filepath.VolumeName(link) == "" &&
			len(link) > 0 && os.IsPathSeparator(link[0]) {
			link = filepath.VolumeName(volume) + link
		}
		path = link + path[end:]
		linkVolumeLen := len(filepath.VolumeName(link))
		if linkVolumeLen > 0 {
			if linkVolumeLen < len(link) && os.IsPathSeparator(link[linkVolumeLen]) {
				linkVolumeLen++
			}
			volume = link[:linkVolumeLen]
			volumeLen = linkVolumeLen
			dest = volume
			end = volumeLen
		} else if len(link) > 0 && os.IsPathSeparator(link[0]) {
			volume = link[:1]
			volumeLen = 1
			dest = volume
			end = volumeLen
		} else {
			lastSeparator := len(dest) - 1
			for ; lastSeparator >= volumeLen; lastSeparator-- {
				if os.IsPathSeparator(dest[lastSeparator]) {
					break
				}
			}
			if lastSeparator < volumeLen {
				dest = volume
			} else {
				dest = dest[:lastSeparator]
			}
			end = 0
		}
	}
	return filepath.Clean(dest), hops, nil
}

func appendRawRelativeSuffix(base, suffix string) string {
	hadSeparator := len(suffix) > 0 && os.IsPathSeparator(suffix[0])
	for len(suffix) > 0 && os.IsPathSeparator(suffix[0]) {
		suffix = suffix[1:]
	}
	if suffix == "" {
		if hadSeparator {
			return base + string(filepath.Separator)
		}
		return base
	}
	if base == "." {
		return suffix
	}
	return base + string(filepath.Separator) + suffix
}

func relativeSuffixIfRoot(rootInfo os.FileInfo, target string, prefixEnd int) (string, bool) {
	info, err := os.Stat(target[:prefixEnd])
	if err != nil || !os.SameFile(rootInfo, info) {
		return "", false
	}
	suffix := target[prefixEnd:]
	for len(suffix) > 0 && os.IsPathSeparator(suffix[0]) {
		suffix = suffix[1:]
	}
	if suffix == "" {
		return ".", true
	}
	return suffix, true
}

// statContainedFile is os.Stat confined to root. It follows a link that stays inside the
// repository — os.Root does the following, so the boundary is enforced by the same openat walk the
// writes use — and the FileInfo it returns describes the TARGET inode, which is what os.SameFile
// needs to recognize the documented AGENTS.md/CLAUDE.md alias.
func statContainedFile(root *os.Root, name string) (os.FileInfo, error) {
	resolved, err := resolveContainedName(root, name)
	if err != nil {
		return nil, err
	}
	return statResolvedContained(root, resolved)
}

// readContainedFile is os.ReadFile confined to root and bounded by limit bytes.
//
// Reading through the root rather than through the absolute path is not redundant with the
// preflight. ensureContainedInRepo is explicitly not atomic with what follows, so a link swapped
// to an outside file after the preflight and restored before the write would otherwise have that
// file's contents read in and then written back into the repository under the managed block. The
// escape has to be refused at the read too, not only at the preflight and the write.
//
// The limit is enforced on the read itself rather than on a preceding Stat, for the same
// non-atomicity reason: a file that grows between the check and the read would defeat a
// Stat-based gate, and a growing file is exactly the case the limit exists for. One byte past
// the limit is requested so a file sitting exactly on it is still accepted, and anything larger
// is refused rather than truncated — a truncated instruction file would be written back over the
// user's own text, which is a far worse outcome than a refusal.
func readContainedFile(root *os.Root, name string, limit int64) ([]byte, error) {
	resolved, err := resolveContainedName(root, name)
	if err != nil {
		return nil, err
	}
	file, err := root.Open(resolved)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	content, err := io.ReadAll(io.LimitReader(file, limit+1))
	if err != nil {
		return nil, err
	}
	if int64(len(content)) > limit {
		return nil, errContainedFileTooLarge
	}
	return content, nil
}

// writeContainedFile replaces a contained target only after the complete new
// content has been written, synced, and closed. Existing modes and symlink
// aliases are preserved; managed hard-link aliases are relinked to the new inode.
func writeContainedFile(root *os.Root, name string, content []byte, perm os.FileMode, managed ...string) error {
	return replaceContainedFile(root, name, perm, func(file *os.File) error {
		_, err := file.Write(content)
		return err
	}, managed...)
}

func replaceContainedFile(root *os.Root, name string, perm os.FileMode, write func(*os.File) error, managed ...string) error {
	resolved, err := resolveContainedName(root, name)
	if err != nil {
		return err
	}
	var original os.FileInfo
	// Check write permission and hard-link ownership without creating or truncating.
	file, err := root.OpenFile(resolved, os.O_WRONLY, 0)
	if err == nil {
		guardErr := refuseSharedInode(root, file, name, resolved, managed)
		original, err = file.Stat()
		closeErr := file.Close()
		if guardErr != nil {
			return guardErr
		}
		if err != nil {
			return err
		}
		if closeErr != nil {
			return closeErr
		}
		if !original.Mode().IsRegular() {
			return fmt.Errorf("%s is not a regular file", name)
		}
		perm = original.Mode().Perm()
	} else if !os.IsNotExist(err) {
		return err
	}

	// Snapshot the other real directory entries before replacing the old inode.
	var aliases []string
	if original != nil {
		for _, candidate := range managed {
			info, err := root.Lstat(candidate)
			if err != nil || !info.Mode().IsRegular() || !os.SameFile(original, info) {
				continue
			}
			target, err := resolveContainedName(root, candidate)
			if err != nil {
				return err
			}
			if target != resolved && !slices.Contains(aliases, target) {
				aliases = append(aliases, target)
			}
		}
	}
	parent, err := root.OpenRoot(filepath.Dir(resolved))
	if err != nil {
		return err
	}
	defer parent.Close()
	temp := ".entire-agent-" + rand.Text()
	staged, err := parent.OpenFile(temp, os.O_WRONLY|os.O_CREATE|os.O_EXCL, perm)
	if err != nil {
		return err
	}
	defer parent.Remove(temp)
	writeErr := write(staged)
	if writeErr == nil && original != nil {
		writeErr = staged.Chmod(perm)
	}
	if writeErr == nil {
		writeErr = staged.Sync()
	}
	closeErr := staged.Close()
	if writeErr != nil {
		return writeErr
	}
	if closeErr != nil {
		return closeErr
	}
	// Rename replaces a directory entry rather than following a newly swapped link.
	if err := parent.Rename(temp, filepath.Base(resolved)); err != nil {
		return err
	}
	for _, alias := range aliases {
		link := filepath.Join(filepath.Dir(alias), ".entire-agent-"+rand.Text())
		if err := root.Link(resolved, link); err != nil {
			return err
		}
		err := root.Rename(link, alias)
		_ = root.Remove(link)
		if err != nil {
			return err
		}
	}
	return nil
}

// refuseSharedInode rejects an open managed target that is a HARD link.
//
// Every other guard here reasons about a path, and a hard link has no path to
// reason about. `ln .git/config CLAUDE.md` gives git's config a second name in
// the working tree: it resolves to "CLAUDE.md", carries no `.git` component, and
// Lstat reports an ordinary regular file, so PathLandsInGitDir cannot see it.
// Writing the managed block through that name appends to git's own config —
// exactly the corruption the git-directory refusal exists to prevent, reached by
// a route it does not cover. Measured before this guard: `setup` exited 0
// and `.git/config` was rewritten.
//
// The rule is link count rather than "is it inside .git", because the handle
// cannot be asked where else its inode is named. That means it also refuses a
// hard link to a harmless file. An instruction file with a second name is
// vanishingly rare, sharing one is what the DOCUMENTED alias (a symlink) is for,
// and the failure mode on the other side is silent corruption of the repository
// — so this fails closed, on the same reasoning as the case-folded `.GIT`
// refusal above.
func refuseSharedInode(root *os.Root, file *os.File, name, resolved string, managed []string) error {
	links, device, inode, identified := openFileIdentity(file)
	if !identified || links <= 1 {
		return nil
	}
	// Only the two instruction entry points may share an inode. In particular,
	// being managed does not make the guide interchangeable with either one.
	// Enforce this on the open handle as well as in topology preflight.
	if name != "AGENTS.md" && name != "CLAUDE.md" {
		managed = nil
	}
	// A shared inode is only dangerous if one of its OTHER names is somewhere
	// this command must not write. Hard-linking two managed instruction files
	// together is documented and supported, so the question is not "is this
	// file linked" but "is every one of its names a managed target".
	//
	// Counting is what answers that without being able to enumerate an inode's
	// names: if as many managed targets share this inode as the inode has
	// names, then all of its names are accounted for and all of them are ours.
	// One unaccounted name means some other path — `.git/config`, a hook —
	// reaches the same bytes, and the write must be refused.
	accounted := uint64(0)
	for _, candidate := range managed {
		if candidate != "AGENTS.md" && candidate != "CLAUDE.md" {
			continue
		}
		// The entry must be a HARD LINK to count, and a symlink is not one.
		//
		// Only real directory entries contribute to an inode's link count, so
		// counting a symlink alias inflates `accounted` without inflating
		// `links` and hands back exactly the permission this guard exists to
		// withhold. Measured before this check: CLAUDE.md hard-linked to
		// .git/config (2 names) plus AGENTS.md symlinked to CLAUDE.md counted 2
		// managed names against 2 links, so setup exited 0 and rewrote
		// git's config. Sharing one instruction file through a SYMLINK is the
		// documented alias and stays supported; it simply is not evidence about
		// who else holds a hard link.
		linkInfo, lstatErr := root.Lstat(candidate)
		if lstatErr != nil || linkInfo.Mode()&fs.ModeSymlink != 0 {
			continue
		}
		candidateResolved, resolveErr := resolveContainedName(root, candidate)
		if resolveErr != nil {
			continue
		}
		// Opened rather than stat'd because identity is a handle question on
		// Windows. The symlink check above already ran, so this opens a real
		// directory entry.
		candidateFile, openErr := root.Open(candidateResolved)
		if openErr != nil {
			continue
		}
		_, candidateDevice, candidateInode, candidateIdentified := openFileIdentity(candidateFile)
		_ = candidateFile.Close()
		if candidateIdentified && candidateDevice == device && candidateInode == inode {
			accounted++
		}
	}
	if accounted >= links {
		return nil
	}
	return fmt.Errorf(
		"%w: %s resolves to %s, which has %d names but only %d of them are managed instruction files; an unaccounted name may reach a file this command must never write, such as one in the git directory",
		errSharedInodeManagedTarget, name, filepath.ToSlash(resolved), links, accounted,
	)
}

// errSharedInodeManagedTarget marks a managed target that shares its inode with
// another directory entry.
var errSharedInodeManagedTarget = errors.New("refusing to write through a hard link")

// ensureNoSharedInode is refuseSharedInode asked of a target that is not being written yet, so
// that the refusal lands in the preflight rather than after the guide has already been created or
// overwritten. It opens read-only, so an unchanged read-only target that setup will not write
// passes, and falls back to write-only for a target that cannot be read: a pre-existing guide may
// deliberately be owner-write-only, and regeneration needs only that permission. Neither open
// creates or truncates, so it is non-mutating; the write-time guard remains the race-safe
// enforcement point. A missing target has no inode to share and is left for the write to create.
func ensureNoSharedInode(root *os.Root, name string, managed ...string) error {
	resolved, err := resolveContainedName(root, name)
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return nil
		}
		return err
	}
	// Any handle can be asked about the inode. A read handle comes first: opening for writing made
	// setup fail on a read-only target it had nothing to write to. A write-only target (mode 0200)
	// falls back to the write handle. The write itself still opens for writing and repeats this
	// check on that handle.
	file, err := root.Open(resolved)
	if errors.Is(err, fs.ErrPermission) {
		file, err = root.OpenFile(resolved, os.O_WRONLY, 0)
	}
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return nil
		}
		return err
	}
	defer file.Close()
	return refuseSharedInode(root, file, name, resolved, managed)
}

// writeNewContainedFile is the create-only counterpart to writeContainedFile. The returned
// FileInfo identifies the entry this call acquired even if writing or closing it subsequently
// failed, so rollback can refuse to remove a concurrent replacement.
func writeNewContainedFile(root *os.Root, name string, content []byte, perm os.FileMode) (os.FileInfo, error) {
	resolved, err := resolveContainedName(root, name)
	if err != nil {
		return nil, err
	}
	file, err := root.OpenFile(resolved, os.O_WRONLY|os.O_CREATE|os.O_EXCL, perm)
	if err != nil {
		return nil, err
	}
	createdInfo, statErr := file.Stat()
	if statErr != nil {
		_ = file.Close()
		return nil, statErr
	}
	_, writeErr := file.Write(content)
	closeErr := file.Close()
	if writeErr != nil {
		return createdInfo, writeErr
	}
	return createdInfo, closeErr
}

// inspectInstructionFile identifies existing aliases and rejects targets that cannot be safely
// read as instruction files. A missing target—including a dangling alias—is preserved as the
// empty-file case supported by setup.
//
// A stat that follows the link, not an Lstat, is deliberate and load-bearing: AGENTS.md and
// CLAUDE.md are documented as permitted to be the same file, and os.SameFile in runInitAgents can
// only see that when both FileInfos describe the TARGET inode. Following it is safe because the
// following is done by os.Root, which refuses a link that leaves the repository; containment, not
// link rejection, is what keeps the write in the project root. path is carried alongside name only
// so the error names the file the caller asked about.
func inspectInstructionFile(root *os.Root, name, path string) (os.FileInfo, error) {
	info, err := statContainedFile(root, name)
	if err != nil {
		if os.IsNotExist(err) {
			return nil, nil
		}
		return nil, fmt.Errorf("%s: inspect target: %w", path, err)
	}
	if !info.Mode().IsRegular() {
		return nil, fmt.Errorf("%s: expected a regular file, found %s", path, fileTypeName(info.Mode()))
	}
	return info, nil
}

// fileTypeName names what was found in place of a regular file. FileMode.Type()
// formats as permission bits ("d---------"), which tells whoever hit this nothing
// about what to remove or move aside.
func fileTypeName(mode os.FileMode) string {
	switch {
	case mode.IsDir():
		return "directory"
	case mode&os.ModeSymlink != 0:
		return "symlink"
	case mode&os.ModeNamedPipe != 0:
		return "named pipe"
	case mode&os.ModeSocket != 0:
		return "socket"
	case mode&os.ModeCharDevice != 0:
		return "character device"
	case mode&os.ModeDevice != 0:
		return "device"
	case mode&os.ModeIrregular != 0:
		return "irregular file"
	default:
		return mode.Type().String()
	}
}

func readAndValidateInstructionFile(root *os.Root, name, path string) ([]byte, int, int, error) {
	_, content, begin, end, err := readInstructionFile(root, name, path)
	return content, begin, end, err
}

// readInstructionFile is readAndValidateInstructionFile that also returns the bytes as read, before
// legacy markers are migrated, so install can tell a rendering identical to the file from one that
// needs writing. raw is nil when the file does not exist.
func readInstructionFile(root *os.Root, name, path string) (raw, content []byte, begin, end int, err error) {
	raw, err = readContainedFile(root, name, maxInstructionFileBytes)
	if err != nil {
		if os.IsNotExist(err) {
			return nil, nil, -1, -1, nil
		}
		if errors.Is(err, errContainedFileTooLarge) {
			return nil, nil, -1, -1, fmt.Errorf(
				"%s: file is larger than the %d-byte limit setup will read; "+
					"an instruction file this size is not one this command can safely rewrite, "+
					"so reduce it (or move its bulk into a file it imports) and rerun setup",
				path, maxInstructionFileBytes,
			)
		}
		return nil, nil, -1, -1, fmt.Errorf("%s: read file: %w", path, err)
	}
	if err := ensureUTF8Text(path, raw); err != nil {
		return nil, nil, -1, -1, err
	}
	content, err = migrateMarkers(raw)
	if err != nil {
		return nil, nil, -1, -1, fmt.Errorf("%s: %w", path, err)
	}
	begin, end, err = validatePointerMarkers(path, content)
	if err != nil {
		return nil, nil, -1, -1, err
	}
	return raw, content, begin, end, nil
}

// ensureUTF8Text refuses an instruction file setup cannot append to without corrupting it. The
// managed block is UTF-8, so appending it to a UTF-16 CLAUDE.md (which Windows editors write)
// leaves a file that is neither encoding. A NUL byte is refused too: UTF-16 text without a
// byte-order mark is valid UTF-8 byte for byte (ASCII interleaved with NULs), and no Markdown
// instruction file holds one. A UTF-8 byte-order mark is valid UTF-8 and kept.
func ensureUTF8Text(path string, content []byte) error {
	var found string
	switch {
	case bytes.HasPrefix(content, []byte{0xff, 0xfe}) || bytes.HasPrefix(content, []byte{0xfe, 0xff}):
		found = "a UTF-16 byte-order mark"
	case bytes.IndexByte(content, 0) >= 0:
		found = "a NUL byte (UTF-16 or binary content)"
	case !utf8.Valid(content):
		found = "bytes that are not valid UTF-8"
	default:
		return nil
	}
	return fmt.Errorf("%s: not UTF-8 text (found %s); setup only edits UTF-8 instruction files, so convert it to UTF-8 and rerun setup", path, found)
}

// ensureRenderedInstructionFits keeps setup from writing an instruction file
// it would refuse to read. It reports the source and rendered sizes because the
// difference between them is the block this command adds, which is the part the
// user cannot shrink.
func ensureRenderedInstructionFits(path string, source, rendered []byte) error {
	if len(rendered) <= maxInstructionFileBytes {
		return nil
	}
	return fmt.Errorf(
		"%s: the file is %d bytes and the Entire agent managed block would take it to %d, "+
			"past the %d-byte limit setup will read back on its next run; "+
			"reduce it (or move its bulk into a file it imports) and rerun setup",
		path, len(source), len(rendered), maxInstructionFileBytes,
	)
}

// validatePointerMarkers finds the managed block among the marker tokens that lie outside
// Markdown code. A marker shown in a fenced or indented code sample documents the block; it is
// user text, so it neither counts toward the pair nor gets replaced, and with only samples
// present the block is appended outside them. Every marker outside code still counts, inline
// code spans included, so an unbalanced or repeated pair stays refused rather than guessed at.
// A fence that is never closed cannot be told apart from one closed by mistake, so a marker
// inside it is refused too; ensureRenderedBlockIsLive refuses a block appended inside one.
func validatePointerMarkers(path string, content []byte) (int, int, error) {
	lines := scanMarkdownCode(content)
	begins, openBegin := liveTokens(content, lines, agentPointerBegin)
	ends, openEnd := liveTokens(content, lines, agentPointerEnd)
	if markerLine := minPositive(openBegin, openEnd); markerLine > 0 {
		return -1, -1, fmt.Errorf(
			"%s: the Entire agent managed marker on line %d is inside the code fence opened on line %d, which is never closed, so setup cannot tell whether it is the managed block or a sample of it; nothing was changed. Close the fence (or remove the marker), then rerun setup",
			path, markerLine, lines[markerLine-1].fence+1,
		)
	}
	beginCount, endCount := len(begins), len(ends)

	if beginCount == 0 && endCount == 0 {
		return -1, -1, nil
	}
	if beginCount == 1 && endCount == 1 && begins[0] < ends[0] {
		return begins[0], ends[0], nil
	}

	reason := fmt.Sprintf("found %d begin marker(s) and %d end marker(s) outside code blocks", beginCount, endCount)
	if beginCount == 1 && endCount == 1 {
		reason = "the end marker appears before the begin marker"
	}
	return -1, -1, fmt.Errorf(
		"%s: malformed Entire agent managed markers (%s); back up the file, preserve user-owned text, reduce it to zero markers or exactly one complete %q / %q pair with begin before end, then rerun setup",
		path, reason, agentPointerBegin, agentPointerEnd,
	)
}

// ensureRenderedBlockIsLive rereads the rendered file the way the next run will. A block that
// would land inside Markdown code, such as one appended after a fence that is never closed,
// would not be found again: the next run would refuse it or add another, and agents would read
// it as a code sample. The refusal lands before anything is written.
func ensureRenderedBlockIsLive(path string, rendered []byte) error {
	if begin, _, err := validatePointerMarkers(path, rendered); err == nil && begin >= 0 {
		return nil
	}
	if fenceLine := endsInOpenFence(scanMarkdownCode(rendered)); fenceLine > 0 {
		return fmt.Errorf(
			"%s: the code fence opened on line %d is never closed, so the Entire agent managed block appended at the end of the file would be read as code; nothing was changed. Close the fence, then rerun setup",
			path, fenceLine,
		)
	}
	return fmt.Errorf(
		"%s: the Entire agent managed block would be read as Markdown code where setup places it; nothing was changed. Move or close the surrounding code block, then rerun setup",
		path,
	)
}

func minPositive(a, b int) int {
	if a <= 0 || (b > 0 && b < a) {
		return b
	}
	return a
}

// claudeDirectlyImportsAgents recognizes a standalone @path directive outside the Markdown
// regions where Claude suppresses imports. Ambiguous syntax returns false so the direct pointer
// remains in place.
func claudeDirectlyImportsAgents(content []byte, claudePath, agentsPath string) bool {
	var found bool
	var until string
	var codeTicks int
	for _, md := range scanMarkdownCode(content) {
		if md.kind == mdOpenFence {
			return false
		}
		raw := string(bytes.TrimSuffix(content[md.start:md.end], []byte("\r")))
		indent := markdownIndent(raw)
		line := strings.TrimSpace(raw)
		if until != "" {
			if strings.Contains(line, until) {
				until = ""
			}
			continue
		}
		if md.kind == mdCode {
			continue
		}
		if strings.Contains(line, agentPointerBegin) {
			if !strings.Contains(line, agentPointerEnd) {
				until = agentPointerEnd
			}
			continue
		}
		if strings.Contains(line, agentPointerEnd) {
			return false
		}
		if strings.Contains(line, "<!--") {
			if !strings.Contains(line, "-->") {
				until = "-->"
			}
			continue
		}
		if strings.Contains(line, "-->") {
			return false
		}
		if codeTicks != 0 || strings.Contains(line, "`") {
			codeTicks = nextCodeSpanWidth(line, codeTicks)
			continue
		}
		// Preserve raw indentation: trimming must not turn an indented Markdown code
		// example into a live import and suppress Claude's direct guide pointer.
		if indent >= 4 {
			continue
		}
		if !strings.HasPrefix(line, "@") {
			continue
		}
		imported := strings.TrimPrefix(line, "@")
		if imported == "" || len(strings.Fields(imported)) != 1 {
			continue
		}
		candidate := imported
		if !filepath.IsAbs(candidate) {
			candidate = filepath.Join(filepath.Dir(claudePath), candidate)
		}
		if namesAgentsFile(filepath.Clean(candidate), filepath.Clean(agentsPath)) {
			found = true
		}
	}
	return found && until == ""
}

// namesAgentsFile reports whether an import path reaches AGENTS.md. A spelling that differs
// only in case, such as @agents.md, counts when the filesystem opens the same file for both.
func namesAgentsFile(candidate, agentsPath string) bool {
	if candidate == agentsPath {
		return true
	}
	if !strings.EqualFold(candidate, agentsPath) {
		return false
	}
	imported, err := os.Stat(candidate)
	if err != nil {
		return false
	}
	agents, err := os.Stat(agentsPath)
	return err == nil && os.SameFile(imported, agents)
}

func markdownIndent(line string) int {
	indent := 0
	for i := 0; i < len(line); i++ {
		switch line[i] {
		case ' ':
			indent++
		case '\t':
			return 4
		default:
			return indent
		}
	}
	return indent
}

func nextCodeSpanWidth(line string, open int) int {
	for cursor := 0; cursor < len(line); {
		if line[cursor] != '`' {
			cursor++
			continue
		}
		width := len(line[cursor:]) - len(strings.TrimLeft(line[cursor:], "`"))
		if open == 0 {
			open = width
		} else if open == width {
			open = 0
		}
		cursor += width
	}
	return open
}

// removePointerBlock drops the lines of an already validated managed block, and the blank line
// setup put before it unless that line now separates the user's own text.
func removePointerBlock(existing []byte, begin, end int) []byte {
	if begin < 0 || end <= begin {
		return existing
	}
	before, after := string(existing[:begin]), string(existing[end+len(agentPointerEnd):])
	after = strings.TrimPrefix(strings.TrimPrefix(after, "\r"), "\n")
	if after == "" || after[0] == '\r' || after[0] == '\n' {
		for _, newline := range []string{"\r\n", "\n"} {
			if strings.HasSuffix(before, newline+newline) {
				before = strings.TrimSuffix(before, newline)
				break
			}
		}
	}
	return []byte(before + after)
}

// renderPointerBlock appends the block to an empty/unmanaged snapshot, or replaces its already
// validated marker-delimited block in place. It performs no I/O so callers can render all output
// before the first write.
func renderPointerBlock(existing []byte, begin, end int, block string) []byte {
	content := string(existing)
	switch {
	case begin >= 0 && end > begin && sameManagedBlock(content[begin:end+len(agentPointerEnd)], block):
		// A Markdown formatter may pad the block with blank lines or convert its line endings.
		// Rewriting it back would fight the formatter on every run, so an equal block is kept.
	case begin >= 0 && end > begin:
		content = content[:begin] + strings.TrimSuffix(block, "\n") + content[end+len(agentPointerEnd):]
	case len(content) == 0:
		content = block
	default:
		if !strings.HasSuffix(content, "\n") {
			content += "\n"
		}
		content += "\n" + block
	}
	return []byte(content)
}

// sameManagedBlock reports whether the existing managed block (begin marker through end marker)
// carries the same lines as block, ignoring blank lines at its edges and a carriage return at the
// end of each line. Lines inside the block are compared exactly.
func sameManagedBlock(existing, block string) bool {
	lines := func(text string) []string {
		text = strings.TrimSuffix(strings.TrimPrefix(text, agentPointerBegin), "\n")
		text = strings.TrimSuffix(text, agentPointerEnd)
		var out []string
		for _, line := range strings.Split(text, "\n") {
			out = append(out, strings.TrimSuffix(line, "\r"))
		}
		for len(out) > 0 && strings.TrimSpace(out[0]) == "" {
			out = out[1:]
		}
		for len(out) > 0 && strings.TrimSpace(out[len(out)-1]) == "" {
			out = out[:len(out)-1]
		}
		return out
	}
	return slices.Equal(lines(existing), lines(block))
}

// AgentsWired reports whether the agent instructions have been installed in
// this repository, and names what is missing when they have not.
//
// A brain nothing reads is the product's worst failure mode, and it is SILENT:
// setup succeeds, status reports every source healthy, and no agent ever
// consults the brain because nothing told it the brain exists.
//
// The check is deliberately cheap and read-only: the guide file must exist, and
// at least one of AGENTS.md / CLAUDE.md must carry the managed pointer at it.
// One pointer is enough -- the two are documented aliases and a repository may
// legitimately keep only the one its agent reads.
//
// Absence is reported, never repaired. Writing into someone's repository
// because they ran a read-only status command would be a worse surprise than
// the one this diagnoses.
func AgentsWired(root string) (bool, []string) {
	if strings.TrimSpace(root) == "" {
		return false, nil
	}
	repoRoot, err := os.OpenRoot(root)
	if err != nil {
		return false, nil
	}
	defer repoRoot.Close()

	var missing []string
	guide := filepath.Join(".entire", "agent-guide.md")
	if !regularFileExists(repoRoot, guide) {
		missing = append(missing, guide)
	}
	pointed := false
	for _, name := range []string{"AGENTS.md", "CLAUDE.md"} {
		if fileCarriesLiveMarker(repoRoot, name, agentPointerBegin) {
			pointed = true
			break
		}
	}
	if !pointed {
		missing = append(missing, "AGENTS.md or CLAUDE.md (neither carries the managed block)")
	}
	return len(missing) == 0, missing
}

func regularFileExists(root *os.Root, name string) bool {
	info, err := root.Stat(name)
	return err == nil && info.Mode().IsRegular()
}

// fileCarriesLiveMarker uses the same contained read bound as setup. Existing
// instructions can place the managed pointer anywhere within that bound, but a marker
// shown in a Markdown code sample is not the managed block.
func fileCarriesLiveMarker(root *os.Root, name, marker string) bool {
	content, err := readContainedFile(root, name, maxInstructionFileBytes)
	return err == nil && hasLiveToken(content, marker)
}
