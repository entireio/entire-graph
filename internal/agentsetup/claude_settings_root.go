package agentsetup

import (
	"bytes"
	"io"
	"os"
	"path/filepath"
	"strings"
)

// ClaudeLocalSettingsRoot is the directory whose .claude/settings.local.json Claude Code reads for
// a session in root. That is root itself, except in a linked worktree (`git worktree add`): there
// Claude Code uses the file at the main checkout's root, unless it runs on Windows or the main
// checkout's root, its .git or its .claude entry is not owned by the user
// (https://code.claude.com/docs/en/settings). Writing the hook or the status line into the linked
// worktree's own file would report success for a file Claude Code never reads, and a hook already
// in the main checkout's file would go unseen.
//
// A main checkout that is the home folder (a dotfiles repository with linked worktrees) is the one
// exception: setup never writes into the home folder unless --repo names it (ResolveRoot), so the
// worktree's own file is used.
func ClaudeLocalSettingsRoot(root string) string {
	main, ok := linkedWorktreeMain(root)
	if !ok || !claudeReadsMainCheckout(main) || isHomeFolder(main) {
		return root
	}
	return main
}

// maxGitPointerBytes bounds the read of a .git file and of a worktree's commondir file. Each holds
// one path.
const maxGitPointerBytes = 4096

// linkedWorktreeMain returns the main checkout of the linked worktree at root, found the way git
// lays it out and without invoking git: root/.git is a file naming the worktree's git directory,
// whose commondir file names the repository's common directory, which is the main checkout's .git.
// A submodule's .git file names a git directory without a commondir, and a bare repository's
// common directory is not a checkout's .git; neither is a linked worktree with a main checkout.
func linkedWorktreeMain(root string) (string, bool) {
	gitFile := filepath.Join(root, ".git")
	if info, err := os.Lstat(gitFile); err != nil || !info.Mode().IsRegular() {
		return "", false
	}
	pointer, ok := readGitPointer(gitFile)
	if !ok {
		return "", false
	}
	gitDir, ok := strings.CutPrefix(pointer, "gitdir: ")
	if !ok {
		return "", false
	}
	if !filepath.IsAbs(gitDir) {
		gitDir = filepath.Join(root, gitDir)
	}
	commonDir, ok := readGitPointer(filepath.Join(gitDir, "commondir"))
	if !ok {
		return "", false
	}
	if !filepath.IsAbs(commonDir) {
		commonDir = filepath.Join(gitDir, commonDir)
	}
	commonDir = filepath.Clean(commonDir)
	if filepath.Base(commonDir) != ".git" {
		return "", false
	}
	main := filepath.Dir(commonDir)
	mainGit, err := os.Lstat(filepath.Join(main, ".git"))
	if err != nil || !mainGit.IsDir() {
		return "", false
	}
	common, err := os.Stat(commonDir)
	if err != nil || !os.SameFile(mainGit, common) {
		return "", false
	}
	if rootInfo, err := os.Stat(root); err != nil {
		return "", false
	} else if mainInfo, err := os.Stat(main); err != nil || os.SameFile(rootInfo, mainInfo) {
		return "", false
	}
	return main, true
}

// readGitPointer reads the first line of a small git metadata file, without its line ending.
func readGitPointer(path string) (string, bool) {
	file, err := os.Open(path)
	if err != nil {
		return "", false
	}
	defer file.Close()
	content, err := io.ReadAll(io.LimitReader(file, maxGitPointerBytes+1))
	if err != nil || len(content) > maxGitPointerBytes {
		return "", false
	}
	line, _, _ := bytes.Cut(content, []byte("\n"))
	line = bytes.TrimSuffix(line, []byte("\r"))
	if len(line) == 0 {
		return "", false
	}
	return string(line), true
}
