package gitutil

import "context"

// CommitFixture records a snapshot in an isolated fixture directory. With
// an empty path it initializes the repository and commits its initial tree.
// Otherwise it commits just the edited file, treating its name literally.
// The replay harness supplies fixed author, committer and timestamp values.
func CommitFixture(ctx context.Context, dir, edit string) error {
	if edit != "" {
		_, err := run(ctx, dir, "git", "--literal-pathspecs", "commit", "-qm", "edit", "--", edit)
		return err
	}
	if _, err := run(ctx, dir, "git", "init", "--template=", "-q", "-b", "main", "."); err != nil {
		return err
	}
	if _, err := run(ctx, dir, "git", "add", "-A"); err != nil {
		return err
	}
	_, err := run(ctx, dir, "git", "commit", "-q", "--allow-empty", "-m", "fixture")
	return err
}
