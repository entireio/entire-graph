package agentsetup

import (
	"bytes"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
)

// InstallChanged preserves the installer safety checks and reports paths whose
// contents changed, for callers exposing a machine-readable installation result.
func InstallChanged(root string, render func() (string, error)) ([]string, error) {
	report, err := InstallReported(root, render)
	return report.Changed, err
}

// InstallReport is what InstallReported did.
type InstallReport struct {
	// Changed lists the paths whose contents changed.
	Changed []string
	// GuideEditsOverwritten says the guide that was replaced held text this version of setup
	// never writes: hand edits, or a guide written by another version. The guide is regenerated
	// in full, so that text is gone and the caller should say so.
	GuideEditsOverwritten bool
}

// InstallReported is InstallChanged with the rest of the report.
func InstallReported(root string, render func() (string, error)) (InstallReport, error) {
	var report InstallReport
	snapshot := func() (map[string][]byte, error) {
		dir, err := os.OpenRoot(root)
		if err != nil {
			return nil, err
		}
		defer dir.Close()
		result := map[string][]byte{}
		for _, name := range []string{Path, "AGENTS.md", "CLAUDE.md", ".entire/graph-agent.md", ".entire/brain-agent.md"} {
			info, err := inspectInstructionFile(dir, name, filepath.Join(root, name))
			if err != nil {
				return nil, err
			}
			if info == nil {
				continue
			}
			content, err := readContainedFile(dir, name, 4<<20)
			if err != nil {
				return nil, fmt.Errorf("%s: %w", name, err)
			}
			result[name] = content
		}
		return result, nil
	}
	before, err := snapshot()
	if err != nil {
		return report, err
	}
	result, err := install(root, render, io.Discard, nil)
	if err != nil {
		return report, err
	}
	after, err := snapshot()
	if err != nil {
		return report, err
	}
	changed := []string{}
	for _, name := range []string{Path, "AGENTS.md", "CLAUDE.md", ".entire/graph-agent.md", ".entire/brain-agent.md"} {
		old, existed := before[name]
		next, exists := after[name]
		if exists && (!existed || !bytes.Equal(old, next)) {
			changed = append(changed, name)
		}
	}
	report.Changed = changed
	report.GuideEditsOverwritten = result.guideEdited && slices.Contains(changed, Path)
	return report, nil
}
