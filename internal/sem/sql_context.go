package sem

import (
	"bufio"
	"context"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"path"
	"slices"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// sqlContext is what a snapshot of a tree knows about its SQL files and no file
// says itself: the dialect of their neighbours, and which directories are dbt
// projects, whose queries are models. Change analysis reads one file at a time
// and needs both to see what the snapshot sees. The rules live in the
// companion (sql/fallback.rs, sql/templated.rs).
type sqlContext struct {
	dialects map[string]string
	projects map[string]bool
}

// wire is the language of a file for the change worker: `SQL;dialect;dbt`, or
// plain SQL where there is nothing to add.
func (c *sqlContext) wire(file string) string {
	if c == nil {
		return "SQL"
	}
	dbt := ""
	if c.inProject(file) {
		dbt = "dbt"
	}
	if dialect := c.dialects[file]; dialect != "" || dbt != "" {
		return "SQL;" + dialect + ";" + dbt
	}
	return "SQL"
}

// focused is what the companion cannot see in a request for part of a tree. A
// request for all of it returns nothing.
func (c *sqlContext) focused(file, language string) *rustSQLSurroundings {
	if c == nil || language != "SQL" {
		return nil
	}
	return &rustSQLSurroundings{Dialect: c.dialects[file], DBT: c.inProject(file)}
}

// rustSQLSurroundings is fallback::Surroundings in the companion.
type rustSQLSurroundings struct {
	Dialect string `json:"dialect"`
	DBT     bool   `json:"dbt"`
}

func (c *sqlContext) inProject(file string) bool {
	for dir := path.Dir(file); ; dir = path.Dir(dir) {
		if c.projects[dir] {
			return true
		}
		if dir == "." || dir == "/" {
			return false
		}
	}
}

// sqlContextPath reports whether the data family reads this path as SQL.
func sqlContextPath(p string) bool {
	spec, ok := languageForPathWithEngine(p, func() bool { return true })
	return ok && spec.language == "SQL"
}

// treeSQLContext reads the SQL files of one committed tree as its snapshot
// would see it. wanted are the files to answer for; the others are only read
// if one of these leaves its dialect open.
func treeSQLContext(ctx context.Context, engine, repo, rev string, wanted []string, admit func(string) bool) (*sqlContext, error) {
	paths, _, err := gitutil.ListTreeFiles(ctx, repo, rev, nil)
	if err != nil {
		return nil, err
	}
	if admit != nil {
		paths = slices.DeleteFunc(paths, func(p string) bool { return !admit(p) })
	}
	reader := gitutil.NewLimitedFileReader(ctx, repo, rev, maxDiffFileBytes)
	defer reader.Close()
	return listedSQLContext(ctx, engine, paths, wanted, func(p string) (string, bool) {
		res, err := reader.ReadFile(p)
		return res.Content, err == nil && res.Status == gitutil.LimitedFileContent
	})
}

// listedSQLContext is treeSQLContext for a policy-filtered listing.
func listedSQLContext(ctx context.Context, engine string, paths, wanted []string, read contentReader) (*sqlContext, error) {
	asked := make(map[string]bool, len(wanted))
	for _, p := range wanted {
		asked[p] = true
	}
	out := &sqlContext{projects: map[string]bool{}}
	var ask, others []string
	for _, p := range paths {
		switch base := path.Base(p); {
		case base == "dbt_project.yml" || base == "dbt_project.yaml":
			out.projects[path.Dir(p)] = true
		case !sqlContextPath(p):
		case asked[p]:
			ask = append(ask, p)
		default:
			others = append(others, p)
		}
	}
	if len(ask) == 0 {
		return out, nil
	}
	var err error
	out.dialects, err = sqlNeighbours(ctx, engine, ask, others, func(p string) (string, bool) {
		content, ok := read(p)
		if !ok || len(content) > maxDiffFileBytes ||
			nextOracleSource(p, func() bool { return true }) && !oracleSource(p, content) {
			return "", false
		}
		return content, true
	})
	return out, err
}

func sqlNeighbours(ctx context.Context, engine string, ask, others []string, read contentReader) (dialects map[string]string, err error) {
	cmd := rustCommand(ctx, engine, rustSQLContextMode)
	in, err := cmd.Raw.StdinPipe()
	if err != nil {
		return nil, err
	}
	stdout, err := cmd.Raw.StdoutPipe()
	if err != nil {
		return nil, err
	}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	defer func() {
		_ = in.Close()
		if waitErr := cmd.Wait(); err == nil && waitErr != nil {
			dialects, err = nil, waitErr
		}
	}()
	back := make(map[string]string, len(ask))
	buf := bufio.NewWriter(in)
	send := func(p string) error {
		content, _ := read(p)
		wire := rustWirePath(p)
		back[wire] = p
		for _, field := range []string{wire, content} {
			var size [4]byte
			binary.LittleEndian.PutUint32(size[:], uint32(len(field)))
			if _, err := buf.Write(size[:]); err != nil {
				return err
			}
			if _, err := buf.WriteString(field); err != nil {
				return err
			}
		}
		return nil
	}
	if _, err := fmt.Fprintln(buf, len(ask)); err != nil {
		return nil, err
	}
	for _, p := range ask {
		if err := send(p); err != nil {
			return nil, err
		}
	}
	if err := buf.Flush(); err != nil {
		return nil, err
	}
	dec := json.NewDecoder(stdout)
	var reply struct{ Need bool }
	if err := dec.Decode(&reply); err != nil {
		return nil, fmt.Errorf("companion offers no SQL context: %w", err)
	}
	if !reply.Need {
		return nil, nil
	}
	for _, p := range others {
		if err := send(p); err != nil {
			return nil, err
		}
	}
	if err := buf.Flush(); err != nil {
		return nil, err
	}
	if err := in.Close(); err != nil {
		return nil, err
	}
	named := map[string]string{}
	if err := dec.Decode(&named); err != nil {
		return nil, err
	}
	if _, err := io.Copy(io.Discard, stdout); err != nil {
		return nil, err
	}
	dialects = make(map[string]string, len(named))
	for wire, dialect := range named {
		p, ok := back[wire]
		if !ok {
			return nil, fmt.Errorf("companion decided an unlisted path %q", wire)
		}
		dialects[p] = dialect
	}
	return dialects, nil
}

// sqlContextWarning is the one warning a run gives when it could not learn what
// surrounds the changed SQL files, which are then read on their own.
func sqlContextWarning(err error) ProviderWarning {
	return ProviderWarning{
		Code:                 "W_SQL_CONTEXT_UNAVAILABLE",
		Severity:             "warning",
		EffectOnCompleteness: "changed SQL files are read without their neighbours, so a file that does not show its dialect, or a dbt model without a tag, can differ from the snapshot",
		Detail:               err.Error(),
	}
}
