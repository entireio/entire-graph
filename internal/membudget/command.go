package membudget

import (
	"context"
	"os/exec"
)

// NewCommand tracks cmd in the budget of its command context.
func NewCommand(ctx context.Context, cmd *exec.Cmd) *Command {
	return &Command{Raw: cmd, ctx: ctx}
}

// Command pairs registration with the lifetime of a worker, including
// early exits where the host kills and waits for a failed exchange.
type Command struct {
	// Name the field so Output and CombinedOutput cannot bypass Start and Wait
	// through method promotion. Use Raw only to configure or inspect the child.
	Raw     *exec.Cmd
	Stop    context.CancelFunc
	ctx     context.Context
	untrack func()
}

func (c *Command) Start() error {
	if err := c.Raw.Start(); err != nil {
		if c.Stop != nil {
			c.Stop()
		}
		return err
	}
	c.untrack = Track(c.ctx, c.Raw.Process.Pid)
	return nil
}

func (c *Command) Wait() error {
	err := c.Raw.Wait()
	if c.Stop != nil {
		c.Stop()
	}
	if c.untrack != nil {
		c.untrack()
		c.untrack = nil
	}
	return err
}

func (c *Command) Run() error {
	if err := c.Start(); err != nil {
		return err
	}
	return c.Wait()
}
