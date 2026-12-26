package agentsetup

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
)

// Named installers own directory entries, never aliases. In particular,
// uninstall must not remove a link or change a shared target through it.
func hostDirectory(root *os.Root) (os.FileInfo, error) {
	dir, err := root.Lstat(".entire")
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	if !dir.IsDir() {
		return nil, fmt.Errorf(".entire must be a directory, not a link")
	}
	return dir, nil
}

func readHostFile(root *os.Root, name string) ([]byte, os.FileInfo, error) {
	info, err := root.Lstat(name)
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return nil, nil, err
	}
	if info != nil && !info.Mode().IsRegular() {
		return nil, nil, fmt.Errorf("%s must be a regular file, not a link", name)
	}
	if err := ensureContainedInRepo(root, name, name, false, ".entire"); err != nil {
		return nil, nil, err
	}
	if info == nil {
		return nil, nil, nil
	}
	if err := ensureNoSharedInode(root, name); err != nil {
		return nil, nil, err
	}
	limit := int64(maxInstructionFileBytes)
	if name == Path {
		limit = maxManagedLandingBytes
	}
	data, err := readContainedFile(root, name, limit)
	if err != nil {
		return nil, nil, fmt.Errorf("%s: %w", name, err)
	}
	return data, info, nil
}

// nil means absent, including when the other side is a present, empty file.
type hostEdit struct {
	name          string
	before, after []byte
}

func (e hostEdit) unchanged() bool {
	return (e.before == nil) == (e.after == nil) && bytes.Equal(e.before, e.after)
}

func (e hostEdit) check(root *os.Root, dir os.FileInfo) (os.FileInfo, error) {
	if e.name == Path {
		current, err := hostDirectory(root)
		if err != nil {
			return nil, err
		}
		if current == nil || dir == nil || !os.SameFile(current, dir) {
			return nil, fmt.Errorf(".entire changed during setup")
		}
	}
	current, info, err := readHostFile(root, e.name)
	if err != nil {
		return nil, err
	}
	if (current == nil) != (e.before == nil) || !bytes.Equal(current, e.before) {
		return nil, fmt.Errorf("%s changed during setup", e.name)
	}
	return info, nil
}

func (e hostEdit) apply(root *os.Root, dir os.FileInfo) error {
	info, err := e.check(root, dir)
	if err != nil {
		return err
	}
	if e.after == nil {
		return removeOwnedManagedTarget(root, e.name, info)
	}
	if e.before == nil {
		created, err := writeNewContainedFile(root, e.name, e.after, 0o644)
		if err != nil && created != nil {
			return errors.Join(err, removeOwnedManagedTarget(root, e.name, created))
		}
		return err
	}
	return writeContainedFile(root, e.name, e.after, 0o644)
}

// Never recurse or remove a pre-existing directory. Reading two names
// suffices to tell whether deleting our guide would leave it empty.
func onlyGuide(root *os.Root) (bool, error) {
	dir, err := root.Open(".entire")
	if err != nil {
		return false, err
	}
	defer dir.Close()
	names, err := dir.Readdirnames(2)
	if err != nil && err != io.EOF {
		return false, err
	}
	return len(names) == 1 && names[0] == "agent-guide.md", nil
}

func applyHostChanges(root *os.Root, dir os.FileInfo, ownsDir bool, opts HostOptions, guide, pointer hostEdit) ([]HostChange, error) {
	// Publish the pointer last on install, withdraw it first on removal.
	edits := []hostEdit{guide, pointer}
	if opts.Uninstall {
		edits[0], edits[1] = edits[1], edits[0]
	}
	var changes []HostChange
	if ownsDir && !opts.Uninstall {
		changes = append(changes, HostChange{"create", ".entire/"})
	}
	var pending []hostEdit
	for _, edit := range edits {
		if edit.unchanged() {
			continue
		}
		action := "update"
		if edit.before == nil {
			action = "create"
		} else if edit.after == nil {
			action = "remove"
		}
		changes = append(changes, HostChange{action, edit.name})
		pending = append(pending, edit)
	}
	removeDir := false
	if ownsDir && opts.Uninstall {
		var err error
		removeDir, err = onlyGuide(root)
		if err != nil {
			return nil, err
		}
		if removeDir {
			changes = append(changes, HostChange{"remove", ".entire/"})
		}
	}
	if opts.DryRun {
		return changes, nil
	}
	// A borrowed guide has no write of its own to recheck it. Confirm it
	// still exists unchanged before publishing the new pointer.
	if !opts.Uninstall && guide.unchanged() && !pointer.unchanged() {
		if _, err := guide.check(root, dir); err != nil {
			return nil, err
		}
	}
	if ownsDir && !opts.Uninstall {
		if err := root.Mkdir(".entire", 0o755); err != nil {
			return nil, err
		}
		var err error
		dir, err = hostDirectory(root)
		if err != nil {
			return nil, err
		}
	}
	for i, edit := range pending {
		if err := edit.apply(root, dir); err != nil {
			// Roll back only bytes we still recognize as our own.
			for j := i - 1; j >= 0; j-- {
				done := pending[j]
				undo := hostEdit{done.name, done.after, done.before}
				err = errors.Join(err, undo.apply(root, dir))
			}
			if ownsDir && !opts.Uninstall && dir != nil {
				err = errors.Join(err, removeOwnedManagedTarget(root, ".entire", dir))
			}
			return nil, err
		}
	}
	if removeDir {
		if err := removeOwnedManagedTarget(root, ".entire", dir); err != nil {
			return nil, err
		}
	}
	return changes, nil
}
