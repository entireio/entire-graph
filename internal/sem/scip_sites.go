package sem

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strconv"

	scippb "github.com/scip-code/scip/bindings/go/scip"
)

// ConfigureSnapshot connects the complete SCIP export to the snapshot's
// validated manifest reader and, in the full Rust profile only, site stream.
// The public record stream and its caches never carry this private data.
func (encoder *SCIPSnapshotEncoder) ConfigureSnapshot(options *ProviderSnapshotOptions) {
	options.ProjectVersion = encoder.SetProjectVersion
	options.scip = encoder
}

// scipEdge uses the same identity as the native deduplication pass. More
// than one producer can supply locations for the same retained relation.
type scipEdge struct {
	from, to, kind string
}

type scipSites struct {
	path             string
	ranges           []scippb.Range
	dropped, omitted int
}

const maxSitesPerEdge = 4096 // private protocol limit, independent of native evidence

type scipWireSite [4]int32
type scipWireSites []scipWireSite

func (sites *scipWireSites) UnmarshalJSON(data []byte) error {
	// The decoder has already checked JSON syntax. Each coordinate tuple
	// starts with '['. Bound the slice before allocating decoded sites.
	if bytes.Count(data, []byte{'['}) > maxSitesPerEdge+1 {
		return errors.New("oversized Rust SCIP site batch")
	}
	return json.Unmarshal(data, (*[]scipWireSite)(sites))
}

func (site *scipWireSite) UnmarshalJSON(data []byte) error {
	// encoding/json silently pads or truncates arrays and accepts null as
	// zero. Require exactly four integers without allocating per coordinate.
	if len(data) < 2 || data[0] != '[' {
		return errors.New("expected Rust SCIP site coordinates")
	}
	data = data[1 : len(data)-1]
	for i := range site {
		field, rest, more := bytes.Cut(data, []byte{','})
		n, err := strconv.ParseUint(string(bytes.TrimSpace(field)), 10, 31)
		if err != nil || more != (i < len(site)-1) {
			return errors.New("invalid Rust SCIP site coordinates")
		}
		site[i] = int32(n)
		data = rest
	}
	return nil
}

// Decode the extra fields only on the SCIP path. A companion may report
// sites on either side of their native relation. Keep them separate from
// evidence, whose enclosing span is still useful to interactive commands.
func (p *rustProvider) decodeSCIPRelation(ctx context.Context, row *rustRelationRow) error {
	for {
		var frame struct {
			rustRelationRow
			FilePath string        `json:"file_path"`
			Sites    scipWireSites `json:"sites"`
			Dropped  uint32        `json:"sites_dropped"`
			Omitted  uint32        `json:"sites_omitted"`
		}
		if err := p.decode(ctx, &frame); err != nil {
			return err
		}
		if frame.RecordType != "scip_site" {
			*row = frame.rustRelationRow
			return nil
		}
		key := scipEdge{rustHostPath(frame.FromID), rustHostPath(frame.ToID), frame.Type}
		path := rustHostPath(frame.FilePath)
		file, ok := p.scip.files[path]
		// The projection defines which relation families can carry measured
		// sites. External targets arrive later in the stream.
		if !ok || path == "" || key.from == "" || key.to == "" || !scipReferenceRelation(key.kind) ||
			(len(frame.Sites) == 0 && frame.Dropped == 0 && frame.Omitted == 0) {
			return errors.New("invalid Rust SCIP site frame")
		}
		if key.from != file.ID && p.scip.symbols[key.from].FilePath != path {
			return errors.New("Rust SCIP site does not belong to the source document")
		}
		batch := p.scip.sites[key]
		if batch == nil {
			batch = &scipSites{path: path}
			p.scip.sites[key] = batch
		}
		if path != batch.path || len(frame.Sites) > maxSitesPerEdge-len(batch.ranges) {
			return errors.New("invalid Rust SCIP site batch")
		}
		for _, site := range frame.Sites {
			line, start, end := site[0], site[1], site[3]
			if line != site[2] || end <= start ||
				(file.Lines > 0 && int(line) >= file.Lines) || int64(line)+int64(end) > int64(file.Bytes) {
				return fmt.Errorf("invalid Rust SCIP site range in %q", path)
			}
			batch.ranges = append(batch.ranges, scippb.Range{
				Start: scippb.Position{Line: line, Character: start},
				End:   scippb.Position{Line: line, Character: end},
			})
		}
		batch.dropped += int(frame.Dropped)
		batch.omitted += int(frame.Omitted)
	}
}

// SCIPSiteReport records only known site counts. No site count can be
// inferred from a relation without a measured range.
type SCIPSiteReport struct {
	DuplicateSites int                                          `json:"duplicate_sites"`
	OmittedSites   int                                          `json:"omitted_sites"`
	TruncatedSites int                                          `json:"truncated_sites"`
	ByLanguage     map[string]map[string]*SCIPReferenceCoverage `json:"by_language"`
}

// SCIPReferenceCoverage describes one source language and reference family.
type SCIPReferenceCoverage struct {
	Relations       int `json:"relations"`
	MissingTarget   int `json:"missing_target_relations,omitempty"`
	MissingEvidence int `json:"missing_evidence_relations,omitempty"`
	Emitted         int `json:"emitted_references"`
}

type scipReference struct {
	doc    *scippb.Document
	site   scippb.Range
	target string
	roles  int32
}

type scipProjection struct {
	seen          map[scipReference]struct{}
	fileLanguages map[string]string
	matched       int
}

func (encoder *SCIPSnapshotEncoder) newSCIPProjection() *scipProjection {
	encoder.note.ReferenceSites = &SCIPSiteReport{ByLanguage: make(map[string]map[string]*SCIPReferenceCoverage)}
	p := &scipProjection{seen: make(map[scipReference]struct{}), fileLanguages: make(map[string]string, len(encoder.files))}
	for _, file := range encoder.files {
		p.fileLanguages[file.ID] = file.Language
	}
	return p
}

func (p *scipProjection) project(encoder *SCIPSnapshotEncoder, relation RelationRecord, target string, documents map[string]*scippb.Document) {
	note := &encoder.note
	report := note.ReferenceSites
	lang := encoder.symbols[relation.FromID].Language
	if lang == "" {
		lang = p.fileLanguages[relation.FromID]
	}
	if lang == "" {
		lang = "unknown"
	}
	families := report.ByLanguage[lang]
	if families == nil {
		families = make(map[string]*SCIPReferenceCoverage)
		report.ByLanguage[lang] = families
	}
	coverage := families[relation.Type]
	if coverage == nil {
		coverage = &SCIPReferenceCoverage{}
		families[relation.Type] = coverage
	}
	coverage.Relations++
	sites := encoder.sites[scipEdge{relation.FromID, relation.ToID, relation.Type}]
	if sites != nil {
		p.matched++
		report.TruncatedSites += sites.dropped
		report.OmittedSites += sites.omitted
	}
	if target == "" {
		coverage.MissingTarget++
		if sites != nil {
			report.OmittedSites += len(sites.ranges)
		}
		return
	}
	if sites == nil || len(sites.ranges) == 0 {
		coverage.MissingEvidence++
		note.MissingEvidenceRelations++
		return
	}

	doc := documents[sites.path]
	roles := scipRoles(relation.Type)
	for _, site := range sites.ranges {
		key := scipReference{doc, site, target, roles}
		if _, ok := p.seen[key]; ok {
			// An async call is also a CALLS edge. Both have evidence,
			// but navigation needs only one occurrence at this location.
			report.DuplicateSites++
			continue
		}
		p.seen[key] = struct{}{}
		occ := &scippb.Occurrence{Symbol: target, SymbolRoles: roles}
		occ.SetSourceRange(site)
		doc.Occurrences = append(doc.Occurrences, occ)
		coverage.Emitted++
		note.EmittedReferences++
	}
}
