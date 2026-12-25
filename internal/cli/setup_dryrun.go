package cli

import (
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"slices"

	"github.com/entireio/entire-graph/internal/agentsetup"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// setupPlan is what setup --dry-run reports: every path a real run would create or change, as an
// absolute path in write order, each once. A directory ends in a path separator. The steps of
// graphAgentCommand fill it in place of writing.
type setupPlan struct {
	writes []agentsetup.PlannedWrite
	notes  []string
}

func (p *setupPlan) add(path string, create bool) {
	if slices.ContainsFunc(p.writes, func(write agentsetup.PlannedWrite) bool { return write.Path == path }) {
		return
	}
	p.writes = append(p.writes, agentsetup.PlannedWrite{Path: path, Create: create})
}

// addFrom takes an installer's repository-relative plan for the checkout at root.
func (p *setupPlan) addFrom(root string, plan agentsetup.Plan) {
	for _, write := range plan.Writes() {
		path := filepath.Join(root, filepath.FromSlash(write.Path))
		if write.Path != "" && write.Path[len(write.Path)-1] == '/' {
			path += string(filepath.Separator)
		}
		p.add(path, write.Create)
	}
}

// addFile records a write of path outside the installers, such as the clone's info/exclude.
func (p *setupPlan) addFile(path string) {
	_, err := os.Lstat(path)
	p.add(path, errors.Is(err, fs.ErrNotExist))
}

// addMkdirAll records the directories os.MkdirAll(dir) would create, outermost first.
func (p *setupPlan) addMkdirAll(dir string) {
	var missing []string
	for dir = filepath.Clean(dir); ; {
		if _, err := os.Lstat(dir); !errors.Is(err, fs.ErrNotExist) {
			break
		}
		missing = append(missing, dir)
		parent := filepath.Dir(dir)
		if parent == dir {
			break
		}
		dir = parent
	}
	for index := len(missing) - 1; index >= 0; index-- {
		p.add(missing[index]+string(filepath.Separator), true)
	}
}

// has reports whether the plan writes path. A nil plan writes nothing.
func (p *setupPlan) has(path string) bool {
	return p != nil && slices.ContainsFunc(p.writes, func(write agentsetup.PlannedWrite) bool { return write.Path == path })
}

// report prints the plan. A nil plan (a real run) prints nothing.
func (p *setupPlan) report(out io.Writer, statusLine statusLinePlan) error {
	if p == nil {
		return nil
	}
	if len(p.writes) == 0 {
		if _, err := fmt.Fprintln(out, "setup --dry-run: nothing written; a real run would change nothing"); err != nil {
			return err
		}
	} else if _, err := fmt.Fprintln(out, "setup --dry-run: nothing written; a real run would:"); err != nil {
		return err
	}
	for _, write := range p.writes {
		verb := "update"
		if write.Create {
			verb = "create"
		}
		// A path can carry a symlink's landing name from the repository; escape it as setup's
		// rows do.
		if _, err := fmt.Fprintf(out, "  %s %s\n", verb, termsafe.Line(write.Path)); err != nil {
			return err
		}
	}
	notes := p.notes
	if statusLine.undecided {
		notes = append(notes, "status line: not listed; setup asks about it at a terminal, and only a yes writes "+
			agentsetup.ClaudeLocalSettings+" (pass --statusline or --no-statusline to decide here)")
	}
	for _, note := range notes {
		if _, err := fmt.Fprintln(out, termsafe.Line(note)); err != nil {
			return err
		}
	}
	return nil
}
