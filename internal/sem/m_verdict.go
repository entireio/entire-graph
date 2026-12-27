package sem

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"path"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// mVerdict is the language the companion decided for a .m file, MATLAB or
// Objective-C, and the tier that decided it: "repo" or "repo-content" for
// the whole repository, "folder" for its folder, "file" for its own content.
// The rules live once, in the companion (inventory/m_verdict.rs).
type mVerdict struct {
	Language string `json:"language"`
	Tier     string `json:"tier"`
}

// mLanguageFallbackCode reports that the companion could not decide .m
// languages for the repository, so every .m file was routed by its path and
// content alone, as before repository-level detection.
const mLanguageFallbackCode = "W_M_LANGUAGE_FALLBACK"

func isMPath(p string) bool { return strings.EqualFold(path.Ext(p), ".m") }

// mVerdictBatchBytes bounds the raw .m bytes one batch of the exchange
// carries; a file larger than the bound goes alone.
var mVerdictBatchBytes = 4 << 20

// mSourceLanguage is the language a file is sent to the companion with, and
// whether the verdict decided it. A file the overlay reused keeps the
// language it was read as, guard included.
func mSourceLanguage(r providerFileResult, verdicts map[string]mVerdict) (string, bool) {
	if v, ok := verdicts[r.path]; ok && !r.reused {
		return v.Language, true
	}
	return r.language, false
}

// mFallbackVerdicts is what a run uses when the companion could not decide:
// Objective-C for every .m file, as before MATLAB was read, with no content
// rule; the tier keeps those keys apart from decided ones.
func mFallbackVerdicts(paths []string) map[string]mVerdict {
	out := map[string]mVerdict{}
	for _, p := range paths {
		if isMPath(p) {
			out[p] = mVerdict{"Objective-C", "fallback"}
		}
	}
	return out
}

// mFileVerdicts asks the companion once, with the whole listing, for the
// language of every .m file. The companion names the .m files whose content
// it needs (a repository without listing evidence, or a folder with evidence
// for both); only those are read. No .m file in the listing: no call.
func mFileVerdicts(ctx context.Context, engine string, paths []string, read contentReader) (map[string]mVerdict, error) {
	wire := make([]string, 0, len(paths))
	back := make(map[string]string, len(paths))
	ms := 0
	for _, p := range paths {
		w := rustWirePath(p)
		wire = append(wire, w)
		back[w] = p
		if isMPath(p) {
			ms++
		}
	}
	if ms == 0 {
		return nil, nil
	}
	cmd := rustCommand(ctx, engine, rustMVerdictMode)
	in, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	verdicts, err := exchangeMVerdicts(in, json.NewDecoder(out), wire, back, read)
	in.Close()
	if waitErr := cmd.Wait(); err == nil && waitErr != nil {
		err = waitErr
	}
	if err != nil {
		return nil, err
	}
	for _, p := range paths {
		if _, ok := verdicts[p]; isMPath(p) && !ok {
			return nil, fmt.Errorf("no verdict for %s", p)
		}
	}
	return verdicts, nil
}

func exchangeMVerdicts(in interface{ Write([]byte) (int, error) }, dec *json.Decoder, wire []string, back map[string]string, read contentReader) (map[string]mVerdict, error) {
	enc := json.NewEncoder(in)
	if err := enc.Encode(map[string]any{"paths": wire}); err != nil {
		return nil, err
	}
	var need struct {
		Need []string `json:"need"`
	}
	if err := dec.Decode(&need); err != nil {
		return nil, fmt.Errorf("companion offers no .m verdict: %w", err)
	}
	// The contents go in batches of at most mVerdictBatchBytes raw bytes
	// (a larger file alone); the companion classifies each file as it
	// arrives and keeps only that, so neither side holds every file.
	batch, size := map[string]string{}, 0
	flush := func(done bool) error {
		err := enc.Encode(map[string]any{"batch": batch, "done": done})
		batch, size = map[string]string{}, 0
		return err
	}
	for _, w := range need.Need {
		p, ok := back[w]
		if !ok {
			return nil, fmt.Errorf("companion asked for an unlisted path %q", w)
		}
		text, ok := read(p)
		if !ok {
			continue
		}
		if size > 0 && size+len(text) > mVerdictBatchBytes {
			if err := flush(false); err != nil {
				return nil, err
			}
		}
		// Raw bytes as hex: a JSON string would lose any byte that is not
		// UTF-8, such as a UTF-16 byte-order mark.
		batch[w] = hex.EncodeToString([]byte(text))
		size += len(text)
	}
	if err := flush(true); err != nil {
		return nil, err
	}
	var reply struct {
		Verdicts map[string]mVerdict `json:"verdicts"`
	}
	if err := dec.Decode(&reply); err != nil {
		return nil, err
	}
	verdicts := make(map[string]mVerdict, len(reply.Verdicts))
	for w, v := range reply.Verdicts {
		p, ok := back[w]
		if !ok {
			return nil, fmt.Errorf("companion decided an unlisted path %q", w)
		}
		verdicts[p] = v
	}
	return verdicts, nil
}

// treeMVerdicts decides the .m languages of one committed tree from its own
// listing, as its snapshot would see it: admit, when set, is that tree's
// index policy. Only the contents the companion asks for are read.
func treeMVerdicts(ctx context.Context, engine, repo, rev string, admit func(string) bool) (map[string]mVerdict, error) {
	paths, _, err := gitutil.ListTreeFiles(ctx, repo, rev, nil)
	if err != nil {
		return nil, err
	}
	if admit != nil {
		paths = slices.DeleteFunc(paths, func(p string) bool { return !admit(p) })
	}
	reader := gitutil.NewLimitedFileReader(ctx, repo, rev, maxDiffFileBytes)
	defer reader.Close()
	read := func(p string) (string, bool) {
		res, err := reader.ReadFile(p)
		if err != nil || res.Status != gitutil.LimitedFileContent {
			return "", false
		}
		return res.Content, true
	}
	return mFileVerdicts(ctx, engine, paths, read)
}

// mLanguageFallbackWarning is the one warning a run gives when the companion
// could not decide .m languages: every .m file is then routed as before.
func mLanguageFallbackWarning(err error) ProviderWarning {
	return ProviderWarning{
		Code:                 mLanguageFallbackCode,
		Severity:             "warning",
		EffectOnCompleteness: "the companion could not decide the language of .m files for the repository; each .m file is routed by its path and content alone",
		Detail:               err.Error(),
	}
}
