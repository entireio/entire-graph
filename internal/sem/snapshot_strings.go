package sem

// Each decoded row owns fresh strings. Reuse paths already in the selected
// inventory and keep a small vocabulary for labels across decode batches.
// Names, signatures, evidence details and external IDs never enter the pool.
type snapshotStrings struct {
	paths  map[string]string
	labels map[string]string
}

func newSnapshotStrings(files []FileRecord) snapshotStrings {
	pool := snapshotStrings{paths: make(map[string]string, len(files)), labels: make(map[string]string)}
	for i := range files {
		path := files[i].Path
		pool.paths[path] = path
	}
	return pool
}

func (pool snapshotStrings) path(value string) string {
	if path, ok := pool.paths[value]; ok {
		return path
	}
	// Evidence can name a file outside the selection.
	return value
}

func (pool snapshotStrings) label(value string) string {
	if value == "" {
		return ""
	}
	if existing, ok := pool.labels[value]; ok {
		return existing
	}
	if len(pool.labels) < 256 {
		pool.labels[value] = value
	}
	return value
}

func (pool snapshotStrings) symbol(symbol *SymbolRecord) {
	symbol.FilePath = pool.path(symbol.FilePath)
	symbol.Kind = pool.label(symbol.Kind)
	symbol.Language = pool.label(symbol.Language)
	symbol.RecordType = pool.label(symbol.RecordType)
	symbol.StableIDVersion = pool.label(symbol.StableIDVersion)
	if symbol.Name == symbol.QualifiedName {
		symbol.QualifiedName = symbol.Name
	}
}

func (pool snapshotStrings) relation(relation *RelationRecord) {
	relation.Type = pool.label(relation.Type)
	relation.TargetKind = pool.label(relation.TargetKind)
	relation.RelationScope = pool.label(relation.RelationScope)
	relation.Resolution = pool.label(relation.Resolution)
	for i := range relation.Evidence {
		evidence := &relation.Evidence[i]
		evidence.Kind = pool.label(evidence.Kind)
		evidence.FilePath = pool.path(evidence.FilePath)
	}
	relation.RecordType = pool.label(relation.RecordType)
	relation.Reason = pool.label(relation.Reason)
}

func snapshotEndpoint(id string, symbols map[string]*SymbolRecord, files map[string]*FileRecord) string {
	if symbol := symbols[id]; symbol != nil {
		return symbol.ID
	}
	if file := files[id]; file != nil {
		return file.ID
	}
	return id
}
