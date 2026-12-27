package agentsetup

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"syscall"
)

// Existing names remain redirects for clients with explicit legacy imports.
// There is exactly one workflow body, in Path; generated files are not setup state.
const legacyRedirect = "Read the repository-root .entire/agent-guide.md for the current agent workflow.\n"

// migrateMarkers removes a legacy per-product managed block. Like the current block, a legacy
// marker shown in a Markdown code sample is user text and is left in place.
func migrateMarkers(content []byte) ([]byte, error) {
	for _, product := range []string{"graph", "brain"} {
		begin, end := "<!-- entire-"+product+":begin -->", "<!-- entire-"+product+":end -->"
		lines := scanMarkdownCode(content)
		begins, openBegin := liveTokens(content, lines, begin)
		ends, openEnd := liveTokens(content, lines, end)
		if len(begins) == 0 && len(ends) == 0 && openBegin == 0 && openEnd == 0 {
			continue
		}
		if len(begins) != 1 || len(ends) != 1 || openBegin != 0 || openEnd != 0 || begins[0] >= ends[0] {
			return nil, fmt.Errorf("malformed Entire %s managed markers; repair before regenerating", product)
		}
		a, b := begins[0], ends[0]
		content = append(append([]byte{}, content[:a]...), content[b+len(end):]...)
	}
	return content, nil
}

func preflightLegacy(root *os.Root, abs string) ([]string, error) {
	var names []string
	for _, name := range []string{".entire/graph-agent.md", ".entire/brain-agent.md"} {
		if err := ensureContainedInRepo(root, name, filepath.Join(abs, name), false, ".entire"); err != nil {
			return nil, err
		}
		info, err := statContainedFile(root, name)
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			return nil, err
		}
		if !info.Mode().IsRegular() {
			return nil, fmt.Errorf("%s is not a regular guide", name)
		}
		if err := ensureNoSharedInode(root, name); err != nil {
			return nil, err
		}
		for _, other := range []string{"AGENTS.md", "CLAUDE.md"} {
			target, err := statContainedFile(root, other)
			if err == nil && os.SameFile(info, target) {
				return nil, fmt.Errorf("legacy guide %s aliases instruction file %s", name, other)
			}
		}
		// The canonical guide may already be the target of a legacy symlink.
		target, err := statContainedFile(root, Path)
		if err == nil && os.SameFile(info, target) {
			continue
		}
		resolved, err := resolveContainedName(root, name)
		if err != nil {
			return nil, err
		}
		canonical, err := resolveContainedName(root, Path)
		if err != nil {
			return nil, err
		}
		if sameResolvedName(resolved, canonical) {
			continue
		}
		names = append(names, name)
	}
	return names, nil
}

// writeLegacy replaces each legacy guide in names with the redirect. With a plan it records the
// replacements instead (PlanInstall).
func writeLegacy(root *os.Root, names []string, plan *Plan) error {
	for _, name := range names {
		// Recheck identity after materializing the canonical guide and before writes.
		a, ea := statContainedFile(root, name)
		b, eb := statContainedFile(root, Path)
		if ea == nil && eb == nil && os.SameFile(a, b) {
			continue
		}
		// A redirect already in place (CRLF included) is not rewritten: a second setup keeps its
		// inode.
		if current, err := readContainedFile(root, name, int64(len(legacyRedirect))+1); err == nil && strings.ReplaceAll(string(current), "\r\n", "\n") == legacyRedirect {
			continue
		}
		if plan != nil {
			if err := plan.addFile(root, name); err != nil {
				return err
			}
			continue
		}
		if err := writeContainedFile(root, name, []byte(legacyRedirect), 0644); err != nil {
			return err
		}
	}
	return nil
}

// Context gives explicit roots precedence over the host root; otherwise it finds
// the nearest Git root without invoking Git. Explicit roots can be non-Git projects.
// The home folder is never taken as the root unless passed explicitly; see ResolveRoot.
func Context(explicit, host string) (string, error) {
	root, _, err := ResolveRoot(explicit, host)
	return root, err
}

// ResolveRoot is Context that also reports the home folder it refused: skippedHome is that folder
// when the host root or the nearest Git root was the user's home, which then yields root "". A home
// folder under version control (dotfiles) is not a project: taking it would write the guides and
// the Claude settings into the home folder whenever setup ran in a subfolder that is not a
// repository itself. Only an explicit root (--repo) may name it.
func ResolveRoot(explicit, host string) (root, skippedHome string, err error) {
	if explicit != "" {
		root, err := statRoot(explicit)
		return root, "", err
	}
	if host != "" {
		root, err := statRoot(host)
		if err != nil {
			return "", "", err
		}
		if isHomeFolder(root) {
			return "", root, nil
		}
		return root, "", nil
	}
	p, err := os.Getwd()
	if err != nil {
		return "", "", err
	}
	ceilings := gitCeilingDirectories()
	for {
		_, err := os.Lstat(filepath.Join(p, ".git"))
		if err == nil {
			if isHomeFolder(p) {
				return "", p, nil
			}
			return p, "", nil
		}
		if !os.IsNotExist(err) {
			return "", "", err
		}
		// The starting directory is examined even when it is itself a
		// ceiling, as git does; the walk never steps UP into one.
		parent := filepath.Dir(p)
		if parent == p || isGitCeiling(parent, ceilings) {
			return "", "", nil
		}
		p = parent
	}
}

func statRoot(p string) (string, error) {
	abs, err := filepath.Abs(p)
	if err != nil {
		return "", err
	}
	if err := RequireDirectory(p); err != nil {
		return "", err
	}
	return abs, nil
}

// ErrNoSuchDirectory marks a chosen repository path that does not name a
// directory.
var ErrNoSuchDirectory = errors.New("no such directory")

// RequireDirectory checks a repository path the caller chose, by --repo or
// ENTIRE_REPO_ROOT: it must exist and be a directory, and need not be a Git
// checkout. A missing path and a path that names a file both fail as
// "<path>: no such directory", wrapping ErrNoSuchDirectory, in every command.
// Any other failure to stat the path (a permission denial, say) is returned as
// it is, since the path may well exist.
func RequireDirectory(p string) error {
	info, err := os.Stat(p)
	if err == nil && info.IsDir() {
		return nil
	}
	if err == nil || errors.Is(err, fs.ErrNotExist) || errors.Is(err, syscall.ENOTDIR) {
		return fmt.Errorf("%s: %w", p, ErrNoSuchDirectory)
	}
	return err
}

// isHomeFolder reports whether dir is the user's home folder, compared as files so a home reached
// through a symlink (or spelled with different case on a case-insensitive volume) still matches.
func isHomeFolder(dir string) bool {
	home, err := os.UserHomeDir()
	if err != nil || home == "" {
		return false
	}
	homeInfo, err := os.Stat(home)
	if err != nil {
		return false
	}
	dirInfo, err := os.Stat(dir)
	return err == nil && os.SameFile(homeInfo, dirInfo)
}

// safeKey permits only Brain's normalized repository-key components.
func safeKey(key string) bool {
	if key == "" || strings.Contains(key, "\\") {
		return false
	}
	parts := strings.Split(key, "/")
	if parts[0] == "workspaces" {
		return false
	}
	for _, p := range parts {
		if p == "" || p == "." || p == ".." || cleanComponent(p) != p {
			return false
		}
	}
	return true
}

var unsafeComponent = regexp.MustCompile(`[^a-zA-Z0-9._-]+`)

func cleanComponent(s string) string {
	return strings.Trim(unsafeComponent.ReplaceAllString(s, "-"), "-._")
}
