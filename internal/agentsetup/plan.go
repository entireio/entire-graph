package agentsetup

import (
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
)

// PlannedWrite is one repository path a setup step would create or change.
type PlannedWrite struct {
	// Path is repository-relative and slash-separated. A directory ends in "/". A target reached
	// through an in-repository symlink is named by where it lands, because that is the entry
	// the write creates or replaces.
	Path   string
	Create bool
}

// Plan collects what setup --dry-run reports. The installers take one in place of writing: each
// write site records its target instead, after every check and decision the real run makes, so a
// plan cannot list a path the run would leave alone or miss one it would write.
type Plan struct {
	writes []PlannedWrite
}

// Writes returns the planned paths in write order, each once.
func (p *Plan) Writes() []PlannedWrite {
	return append([]PlannedWrite(nil), p.writes...)
}

func (p *Plan) add(path string, create bool) {
	path = filepath.ToSlash(path)
	for _, write := range p.writes {
		if write.Path == path {
			return
		}
	}
	p.writes = append(p.writes, PlannedWrite{Path: path, Create: create})
}

// addFile records the write a writeContainedFile or writeNewContainedFile of name would make: it
// resolves name the way they do, and the landing's absence makes it a create.
func (p *Plan) addFile(root *os.Root, name string) error {
	resolved, err := resolveContainedName(root, name)
	if err != nil {
		return err
	}
	_, err = statResolvedContained(root, resolved)
	switch {
	case errors.Is(err, fs.ErrNotExist):
		p.add(resolved, true)
	case err != nil:
		return err
	default:
		p.add(resolved, false)
	}
	return nil
}

// addDirectories records the directories mkdirAllContained(root, name) would create, and fails
// where it would: on a component that exists and is not a directory.
func (p *Plan) addDirectories(root *os.Root, name string) error {
	resolved, err := resolveContainedDirectoryName(root, name)
	if err != nil {
		return err
	}
	current, missing := "", false
	for _, component := range splitPathComponents(strings.TrimRight(resolved, `/\`)) {
		if component == "" || component == "." {
			continue
		}
		current = filepath.Join(current, component)
		if !missing {
			info, err := root.Stat(current)
			if errors.Is(err, fs.ErrNotExist) {
				missing = true
			} else if err != nil {
				return err
			} else if !info.IsDir() {
				return fmt.Errorf("%s: expected a directory, found %s", current, fileTypeName(info.Mode()))
			} else {
				continue
			}
		}
		p.add(current+"/", true)
	}
	return nil
}

// PlanInstall records in plan what Install would write, and writes nothing. It runs Install's
// whole preflight, so a repository Install refuses is refused here with the same error.
func PlanInstall(root string, render func() (string, error), plan *Plan) error {
	_, err := install(root, render, io.Discard, plan)
	return err
}

// PlanClaudeSubagentHook records in plan what InstallClaudeSubagentHookChanged would write.
func PlanClaudeSubagentHook(root string, plan *Plan) error {
	_, _, _, err := installClaudeSubagentHook(root, plan)
	return err
}

// PlanClaudeStatusLine records in plan what InstallClaudeStatusLineChanged would write. foreign
// reports a status line of someone else's in settings.local.json, which is kept and so plans
// nothing.
func PlanClaudeStatusLine(root string, plan *Plan) (foreign bool, err error) {
	_, _, _, foreign, err = installClaudeStatusLine(root, plan)
	return foreign, err
}

// planClaudeSettings records the write writeClaudeSettings would make for state.
func planClaudeSettings(plan *Plan, state claudeSettingsState) {
	if state.dir == nil {
		plan.add(".claude/", true)
	}
	plan.add(ClaudeLocalSettings, state.file == nil)
}

// planInstallWrites is install's write phase for a dry run: the same targets in the same order,
// recorded instead of written, from the decisions install settled before writing.
//
// One step of the real run asks the filesystem after a write: a missing AGENTS.md and a CLAUDE.md
// that is a dangling link to it (or the reverse) become one file once AGENTS.md is written, and
// CLAUDE.md is then left alone. A plan names each write by where it lands, so the two collapse
// into the one entry here too.
func planInstallWrites(plan *Plan, root *os.Root, guideDir, guide string, guideWrite bool, legacy []string,
	agents string, agentsWrite bool, claude string, claudeWrite bool) error {
	if err := plan.addDirectories(root, guideDir); err != nil {
		return err
	}
	if guideWrite {
		if err := plan.addFile(root, guide); err != nil {
			return err
		}
	}
	if err := writeLegacy(root, legacy, plan); err != nil {
		return fmt.Errorf("agent instructions: migrate legacy guides: %w", err)
	}
	if agentsWrite {
		if err := plan.addFile(root, agents); err != nil {
			return fmt.Errorf("agent instructions: AGENTS.md: %w", err)
		}
	}
	if claudeWrite {
		if err := plan.addFile(root, claude); err != nil {
			return fmt.Errorf("agent instructions: CLAUDE.md: %w", err)
		}
	}
	return nil
}
