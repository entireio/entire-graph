package sem

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/gob"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

// Charge the buffer for each retained flow and its variable-sized strings.
// This is a spill threshold, not an exact measurement of Go heap allocations.
// The fixed charge also bounds the number of entries, even for empty details.
const dataFlowBufferBudget = 4 << 20

type dataFlowBuffer struct {
	budget, used int
	groups       map[int]*dataFlowGroup
	dir          string
	db           *sql.DB
}

type dataFlowGroup struct {
	positions map[[2]string]int
	edges     []RelationRecord
	used      int
}

// The ordered reducer supplies one evidence item at a time. Keep the first
// producer's position and metadata, and apply one cap across both endpoints.
func appendRelationEvidence(edge *RelationRecord, item Evidence) {
	if len(edge.Evidence) == dataFlowEvidenceLimit {
		if edge.EvidenceDropped == 0 {
			edge.WarningCodes = append(edge.WarningCodes, evidenceTruncatedWarning)
		}
		edge.EvidenceDropped++
		return
	}
	edge.Evidence = append(edge.Evidence, item)
}

func (b *dataFlowBuffer) add(ctx context.Context, last int, flow RelationRecord) error {
	if b.db != nil {
		return b.addSpilled(ctx, last, flow)
	}
	group := b.groups[last]
	key := [2]string{flow.FromID, flow.ToID}
	var edge *RelationRecord
	if group != nil {
		if pos, ok := group.positions[key]; ok {
			edge = &group.edges[pos]
		}
	}
	item := flow.Evidence[0]
	if edge != nil && len(edge.Evidence) == dataFlowEvidenceLimit {
		appendRelationEvidence(edge, item)
		return nil
	}
	cost := 512 + len(flow.FromID) + len(flow.ToID) + len(item.FilePath) + len(item.Detail)
	if cost > b.budget-b.used {
		if err := b.spill(ctx); err != nil {
			return err
		}
		return b.addSpilled(ctx, last, flow)
	}
	if group == nil {
		if b.groups == nil {
			b.groups = make(map[int]*dataFlowGroup)
		}
		group = &dataFlowGroup{positions: make(map[[2]string]int)}
		b.groups[last] = group
	}
	b.used += cost
	group.used += cost
	// A callee name can be a substring of the entire source buffer.
	item.Detail = strings.Clone(item.Detail)
	if edge != nil {
		appendRelationEvidence(edge, item)
	} else {
		flow.Evidence[0] = item
		group.positions[key] = len(group.edges)
		group.edges = append(group.edges, flow)
	}
	return nil
}

func (b *dataFlowBuffer) flush(ctx context.Context, index int, stop func() bool, emit func(RelationRecord)) error {
	if b.db != nil {
		return b.flushSpilled(ctx, index, stop, emit)
	}
	if group := b.groups[index]; group != nil {
		delete(b.groups, index)
		b.used -= group.used
		for _, edge := range group.edges {
			if stopped(stop) {
				return errRelationScanStopped
			}
			emit(edge)
		}
	}
	return nil
}

// Once the budget is exhausted keep all subsequent groups on disk, so an
// edge has exactly one home. The (file, rowid) index streams first-seen order
// even if all remaining edges point at the same file. Group order during
// migration is immaterial because the reducer flushes one file at a time.
func (b *dataFlowBuffer) spill(ctx context.Context) error {
	dir, err := os.MkdirTemp("", "entire-graph-flows-*")
	if err != nil {
		return fmt.Errorf("create data flow spill directory: %w", err)
	}
	b.dir = dir
	path := filepath.Join(dir, "pending.sqlite")
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(path)+"?_pragma=journal_mode(OFF)&_pragma=synchronous(OFF)&_pragma=cache_size(-2048)")
	if err != nil {
		return err
	}
	b.db = db
	db.SetMaxOpenConns(1)
	if _, err := db.ExecContext(ctx, `
CREATE TABLE pending (file INTEGER, src TEXT, dst TEXT, record BLOB, UNIQUE(file, src, dst));
CREATE INDEX pending_file ON pending(file);`); err != nil {
		return err
	}
	for last, group := range b.groups {
		for _, edge := range group.edges {
			if err := b.put(ctx, last, edge); err != nil {
				return err
			}
		}
	}
	b.groups = nil
	b.used = 0
	return nil
}

// Gob preserves arbitrary source bytes (including non-UTF-8 paths). Restore
// the non-nil empty warning list that gob omits and the wire format requires.
func decodePendingFlow(data []byte) (RelationRecord, error) {
	edge := RelationRecord{WarningCodes: []string{}}
	err := gob.NewDecoder(bytes.NewReader(data)).Decode(&edge)
	return edge, err
}

func (b *dataFlowBuffer) put(ctx context.Context, last int, edge RelationRecord) error {
	var data bytes.Buffer
	if err := gob.NewEncoder(&data).Encode(edge); err != nil {
		return err
	}
	// Updating in place preserves rowid when the second producer arrives.
	_, err := b.db.ExecContext(ctx, `INSERT INTO pending(file,src,dst,record) VALUES(?,?,?,?)
		ON CONFLICT(file,src,dst) DO UPDATE SET record=excluded.record`, last, edge.FromID, edge.ToID, data.Bytes())
	return err
}

func (b *dataFlowBuffer) addSpilled(ctx context.Context, last int, flow RelationRecord) error {
	var data []byte
	err := b.db.QueryRowContext(ctx, "SELECT record FROM pending WHERE file=? AND src=? AND dst=?", last, flow.FromID, flow.ToID).Scan(&data)
	if errors.Is(err, sql.ErrNoRows) {
		return b.put(ctx, last, flow)
	}
	if err != nil {
		return err
	}
	edge, err := decodePendingFlow(data)
	if err != nil {
		return err
	}
	appendRelationEvidence(&edge, flow.Evidence[0])
	return b.put(ctx, last, edge)
}

func (b *dataFlowBuffer) flushSpilled(ctx context.Context, index int, stop func() bool, emit func(RelationRecord)) error {
	rows, err := b.db.QueryContext(ctx, "SELECT record FROM pending WHERE file=? ORDER BY rowid", index)
	if err != nil {
		return err
	}
	defer rows.Close()
	for rows.Next() {
		if stopped(stop) {
			return errRelationScanStopped
		}
		var data []byte
		if err := rows.Scan(&data); err != nil {
			return err
		}
		edge, err := decodePendingFlow(data)
		if err != nil {
			return err
		}
		emit(edge)
	}
	if err := rows.Err(); err != nil {
		return err
	}
	_, err = b.db.ExecContext(ctx, "DELETE FROM pending WHERE file=?", index)
	return err
}

func (b *dataFlowBuffer) close() error {
	var err error
	if b.db != nil {
		err = b.db.Close()
	}
	if b.dir != "" {
		err = errors.Join(err, os.RemoveAll(b.dir))
	}
	return err
}
