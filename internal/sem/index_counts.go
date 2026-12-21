package sem

// IndexSymbolCounts collects the two symbol distributions used by index
// reports. The zero value is ready for use. A nil receiver disables reporting.
type IndexSymbolCounts struct {
	Kinds map[string]int
	Files map[string]int
}

// Add counts one symbol. Empty keys are omitted from the corresponding table.
func (counts *IndexSymbolCounts) Add(kind, path string) {
	if counts == nil {
		return
	}
	if kind != "" {
		if counts.Kinds == nil {
			counts.Kinds = make(map[string]int)
		}
		counts.Kinds[kind]++
	}
	if path != "" {
		if counts.Files == nil {
			counts.Files = make(map[string]int)
		}
		counts.Files[path]++
	}
}
