package agentsetup

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"slices"
	"strings"
)

// Hosts lists the named installers. Detection belongs to the CLI and never
// affects which files a named install owns.
func Hosts() []string { return []string{"codex"} }

type HostOptions struct {
	Uninstall bool
	DryRun    bool
}

type HostChange struct {
	Action string
	Path   string
}

// Keep ownership in the live pointer, so a regular setup that replaces it
// also takes over the shared guide. Store no paths or user-authored bytes.
// A pre-existing pointer may need only the annotation (e.g. adding Graph
// to a Brain guide). An empty file and a missing one need different undo.
type hostOwnership struct {
	Version     int    `json:"version"`
	Host        string `json:"host"`
	Pointer     string `json:"pointer"`
	Separator   string `json:"separator,omitempty"`
	Guide       string `json:"guide"`
	GuideSHA256 string `json:"guide_sha256,omitempty"`
	CreatedDir  bool   `json:"created_dir,omitempty"`
	RestoreCRLF bool   `json:"restore_crlf,omitempty"`
}

const (
	hostPrefix    = "\n<!-- entire-graph-setup: "
	createFile    = "create"
	appendBlock   = "append"
	annotateBlock = "annotate"
	shareGuide    = "share"
	restoreBrain  = "restore-brain"
)

func (o hostOwnership) annotation() string {
	data, _ := json.Marshal(o)
	// Detect accidental edits to the restoration data. Both the pointer and
	// the generated guide must also pass independent content checks.
	return fmt.Sprintf("%s%x %s -->", hostPrefix, sha256.Sum256(data), data)
}

func (o hostOwnership) valid() bool {
	if o.Version != 1 || o.Host == "" {
		return false
	}
	switch o.Pointer {
	case createFile, annotateBlock:
		if o.Separator != "" {
			return false
		}
	case appendBlock:
		if o.Separator != "" && o.Separator != "\n" && o.Separator != "\n\n" {
			return false
		}
	default:
		return false
	}
	switch o.Guide {
	case createFile:
		return o.GuideSHA256 != "" && !o.RestoreCRLF
	case restoreBrain:
		return o.GuideSHA256 != "" && !o.CreatedDir
	case shareGuide:
		return o.GuideSHA256 == "" && !o.CreatedDir && !o.RestoreCRLF && o.Pointer != annotateBlock
	default:
		return false
	}
}

// Only the first line after a live begin marker can confer ownership.
// Requiring our exact encoding also rejects unknown and duplicate fields.
func pointerOwner(block string) (hostOwnership, error) {
	var o hostOwnership
	// Git may have checked out the installed block with CRLF. Normalize
	// only for recognition. All edits below use the actual byte offsets.
	block = strings.ReplaceAll(block, "\r\n", "\n")
	payload, found := strings.CutPrefix(block, agentPointerBegin+hostPrefix)
	if !found {
		return o, nil
	}
	_, encoded, _ := strings.Cut(payload, " ")
	data, _, ok := strings.Cut(encoded, " -->")
	if !ok || json.Unmarshal([]byte(data), &o) != nil || !o.valid() ||
		!strings.HasPrefix(block, agentPointerBegin+o.annotation()) {
		return o, fmt.Errorf("invalid host ownership in AGENTS.md")
	}
	return o, nil
}

func (o hostOwnership) removePointer(data []byte, begin, end int) ([]byte, error) {
	at := begin + len(agentPointerBegin)
	newline := "\n"
	if bytes.HasPrefix(data[at:], []byte("\r\n")) {
		newline = "\r\n"
	}
	withEndings := func(s string) string { return strings.ReplaceAll(s, "\n", newline) }
	after := at + len(withEndings(o.annotation()))
	if o.Pointer == annotateBlock {
		// Only remove our annotation from an intact shared pointer. Keep the
		// original formatting, including CRLF and blank lines.
		if !sameManagedBlock(agentPointerBegin+string(data[after:end+len(agentPointerEnd)]), Pointer) {
			return nil, fmt.Errorf("AGENTS.md: the shared pointer changed; refusing to remove its guide")
		}
		return []byte(string(data[:at]) + string(data[after:])), nil
	}
	separator := withEndings(o.Separator)
	tail := withEndings(strings.TrimPrefix(Pointer, agentPointerBegin))
	start, stop := begin-len(separator), after+len(tail)
	if start < 0 || string(data[start:begin]) != separator || !bytes.HasPrefix(data[after:], []byte(tail)) {
		return nil, fmt.Errorf("AGENTS.md: the installed block or its separator changed; refusing to remove it")
	}
	if o.Pointer == createFile && start == 0 && stop == len(data) {
		return nil, nil
	}
	// A later append may depend on the final newline we inserted.
	before, rest := data[:start], data[stop:]
	if len(before) != 0 && len(rest) != 0 && before[len(before)-1] != '\n' &&
		rest[0] != '\n' && !bytes.HasPrefix(rest, []byte("\r\n")) {
		return []byte(string(before) + newline + string(rest)), nil
	}
	return []byte(string(before) + string(rest)), nil
}

func (o *hostOwnership) installPointer(data []byte, begin, end int) ([]byte, error) {
	original := data
	if begin >= 0 {
		if !sameManagedBlock(string(data[begin:end+len(agentPointerEnd)]), Pointer) {
			return nil, fmt.Errorf("AGENTS.md: refusing to replace a different managed block")
		}
		if o.Guide == shareGuide {
			return data, nil // Both the pointer and guide already belong to someone else.
		}
		o.Pointer = annotateBlock
	} else {
		o.Pointer = appendBlock
		if data == nil {
			o.Pointer = createFile
		}
		rendered := renderPointerBlock(data, begin, end, Pointer)
		begin = len(rendered) - len(Pointer)
		o.Separator = string(rendered[len(data):begin])
		data = rendered
	}
	at := begin + len(agentPointerBegin)
	updated := []byte(string(data[:at]) + o.annotation() + string(data[at:]))
	if err := ensureRenderedInstructionFits("AGENTS.md", original, updated); err != nil {
		return nil, err
	}
	if err := ensureRenderedBlockIsLive("AGENTS.md", updated); err != nil {
		return nil, err
	}
	return updated, nil
}

// Activation metadata alone would accept a guide whose entire body was
// removed. Never publish a pointer to it or claim it on a later install.
func hostGuide(guide []byte) (activationState, error) {
	text := strings.ReplaceAll(string(guide), "\r\n", "\n")
	active, found, err := parseActivation(text)
	if err != nil {
		return activationState{}, err
	}
	if !found || text != renderActivation(active.products, active.mode) {
		return activationState{}, fmt.Errorf("%s: expected a generated guide; save local edits and regenerate with setup", Path)
	}
	return active, nil
}

// A named install can share an active guide, create one, or add Graph to a
// reproducible Brain guide. It never backs up or overwrites hand-edited text.
func (o *hostOwnership) installGuide(repo string, guide []byte, missingDir bool) ([]byte, error) {
	o.Guide = createFile
	if guide != nil {
		active, err := hostGuide(guide)
		if err != nil {
			return nil, err
		}
		if active.products["graph"] {
			o.Guide = shareGuide
			return guide, nil
		}
		o.Guide = restoreBrain
		o.RestoreCRLF = bytes.Contains(guide, []byte("\r\n"))
		if !bytes.Equal(guide, o.brainGuide(active.mode)) {
			return nil, fmt.Errorf("%s: cannot restore this edited guide byte for byte", Path)
		}
	}
	rendered, err := Preview(repo, "graph", Options{})
	if err != nil {
		return nil, err
	}
	o.CreatedDir = missingDir
	o.GuideSHA256 = fmt.Sprintf("%x", sha256.Sum256([]byte(rendered)))
	return []byte(rendered), nil
}

func (o hostOwnership) brainGuide(mode Mode) []byte {
	text := renderActivation(map[string]bool{"brain": true}, mode)
	if o.RestoreCRLF {
		text = strings.ReplaceAll(text, "\n", "\r\n")
	}
	return []byte(text)
}

func (o hostOwnership) restoreGuide(guide []byte, uninstall bool) ([]byte, error) {
	// A borrowed guide is required for a working installation, but its
	// removal by someone else should never prevent releasing our pointer.
	if o.Guide == shareGuide && uninstall {
		return guide, nil
	}
	// The checkout supplies both the annotation and the file. A matching
	// digest alone cannot authorize removal of arbitrary content.
	active, err := hostGuide(guide)
	if err != nil {
		return nil, err
	}
	if !active.products["graph"] {
		return nil, fmt.Errorf("%s: expected an active Graph guide", Path)
	}
	if o.Guide == shareGuide {
		return guide, nil
	}
	normalized := bytes.ReplaceAll(guide, []byte("\r\n"), []byte("\n"))
	if (o.Guide == restoreBrain && !active.products["brain"]) ||
		fmt.Sprintf("%x", sha256.Sum256(normalized)) != o.GuideSHA256 {
		return nil, fmt.Errorf("%s: installed guide changed; refusing to remove it", Path)
	}
	if o.Guide == restoreBrain {
		return o.brainGuide(active.mode), nil
	}
	return nil, nil
}

// SetupHost plans both files before changing either one. Repeated installs
// validate the original ownership instead of claiming the current bytes.
func SetupHost(repo, host string, opts HostOptions) ([]HostChange, error) {
	if !slices.Contains(Hosts(), host) {
		return nil, fmt.Errorf("unknown host %q", host)
	}
	root, err := os.OpenRoot(repo)
	if err != nil {
		return nil, err
	}
	defer root.Close()
	const instructions = "AGENTS.md"
	agents, _, err := readHostFile(root, instructions)
	if err != nil {
		return nil, err
	}
	if err := ensureUTF8Text(instructions, agents); err != nil {
		return nil, err
	}
	begin, end, err := validatePointerMarkers(instructions, agents)
	if err != nil {
		return nil, err
	}
	var owner hostOwnership
	if begin >= 0 {
		owner, err = pointerOwner(string(agents[begin : end+len(agentPointerEnd)]))
		if err != nil {
			return nil, err
		}
	}
	// Only the requested, supported host can reuse or release this pointer.
	if owner.Host != "" && owner.Host != host {
		return nil, fmt.Errorf("AGENTS.md is already owned by another host")
	}
	if opts.Uninstall && owner.Host == "" {
		return nil, nil
	}
	dir, err := hostDirectory(root)
	if err != nil {
		return nil, err
	}
	guide, _, err := readHostFile(root, Path)
	if err != nil {
		return nil, err
	}
	var newAgents, newGuide []byte
	if owner.Host != "" {
		newAgents, err = owner.removePointer(agents, begin, end)
		if err != nil {
			return nil, err
		}
		newGuide, err = owner.restoreGuide(guide, opts.Uninstall)
		if err != nil {
			return nil, err
		}
		if !opts.Uninstall {
			return nil, nil
		}
	} else {
		migrated, err := migrateMarkers(agents)
		if err != nil {
			return nil, fmt.Errorf("AGENTS.md: %w", err)
		}
		if !bytes.Equal(migrated, agents) {
			return nil, fmt.Errorf("AGENTS.md: migrate legacy blocks with setup before installing a host")
		}
		owner = hostOwnership{Version: 1, Host: host}
		newGuide, err = owner.installGuide(repo, guide, dir == nil)
		if err != nil {
			return nil, err
		}
		newAgents, err = owner.installPointer(agents, begin, end)
		if err != nil {
			return nil, err
		}
	}
	return applyHostChanges(root, dir, owner.CreatedDir, opts,
		hostEdit{Path, guide, newGuide}, hostEdit{instructions, agents, newAgents})
}
