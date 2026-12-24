package sem

import (
	"bytes"
	"context"
	"crypto/sha1"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"

	"github.com/entireio/entire-graph/internal/gitutil"
)

const (
	// maxHeadDriftPaths bounds how many answer files one drift check compares.
	// An answer is already bounded; this keeps a pathological one bounded too.
	maxHeadDriftPaths = 512
	// maxHeadDriftBytes bounds the working-tree bytes one drift check reads.
	maxHeadDriftBytes = 64 << 20
)

// HeadDrift is what a drift check established about the files of a `--head`
// answer: Changed, sorted, differ in the working tree; Unchecked counts the
// files it could not compare (past a bound, unreadable, or every file when Git
// could not be asked), any of which may differ too.
type HeadDrift struct {
	Changed   []string
	Unchecked int
}

// HeadDriftPaths reports which of paths have working-tree content under root
// that differs from the regular file of that path in tree. It is how a
// `--head` answer learns which of the files it quotes the agent has edited
// since (HeadWorktreeDiffersCode, HeadDriftUncheckedCode).
//
// The comparison is ADR 0005's: the raw bytes are hashed with Git's object
// header in the repository's object format, so it runs no Git status and no
// conversion filter, and no index timestamp can hide an edit. A file deleted
// or replaced by a non-regular file differs. A difference in line endings only
// (a CRLF checkout of an LF blob) does not, since the lines an answer quotes
// are the same. A path that is not a regular file in tree is neither changed
// nor unchecked. Paths are relative to root, which may be a subdirectory of
// the checkout, as in an answer for `--repo <subdir>`.
func HeadDriftPaths(ctx context.Context, root, tree string, paths []string) HeadDrift {
	return headDriftPaths(ctx, root, tree, paths, maxHeadDriftPaths, maxHeadDriftBytes)
}

func headDriftPaths(ctx context.Context, root, tree string, paths []string, maxPaths int, maxBytes int64) HeadDrift {
	unique := make([]string, 0, len(paths))
	seen := make(map[string]struct{}, len(paths))
	for _, path := range paths {
		if _, ok := seen[path]; ok || path == "" {
			continue
		}
		seen[path] = struct{}{}
		unique = append(unique, path)
	}
	if tree == "" || root == "" || len(unique) == 0 {
		return HeadDrift{}
	}
	if EnsureGitMetadataSafeForSubprocess(root) != nil {
		return HeadDrift{Unchecked: len(unique)}
	}
	sort.Strings(unique)
	var drift HeadDrift
	if len(unique) > maxPaths {
		drift.Unchecked = len(unique) - maxPaths
		unique = unique[:maxPaths]
	}
	blobs, err := gitutil.RegularBlobsAt(ctx, root, tree, unique)
	if err != nil {
		return HeadDrift{Unchecked: drift.Unchecked + len(unique)}
	}
	dir, err := os.OpenRoot(root)
	if err != nil {
		return HeadDrift{Unchecked: drift.Unchecked + len(blobs)}
	}
	defer dir.Close()
	budget := maxBytes
	for _, path := range unique {
		blob, ok := blobs[path]
		if !ok {
			continue
		}
		if ctx.Err() != nil {
			drift.Unchecked++
			continue
		}
		switch differs, known := headFileDiffers(dir, path, blob, &budget); {
		case !known:
			drift.Unchecked++
		case differs:
			drift.Changed = append(drift.Changed, path)
		}
	}
	return drift
}

// headFileDiffers reports whether the working-tree file at path differs from
// blob, and whether that was established at all, charging what it reads to
// budget.
func headFileDiffers(root *os.Root, path string, blob gitutil.RegularBlob, budget *int64) (differs, known bool) {
	name := filepath.FromSlash(path)
	info, err := root.Lstat(name)
	if isMissingPathError(err) {
		return true, true
	}
	if err != nil {
		return false, false
	}
	if !info.Mode().IsRegular() {
		return true, true
	}
	// LF to CRLF at most doubles a file. Anything larger differs unread.
	if info.Size() > 2*blob.Size {
		return true, true
	}
	limit := min(*budget, max(blob.Size, info.Size()))
	file, ok := openHeadKeyInput(root, name, limit)
	if !ok {
		return false, false
	}
	if file == nil {
		return true, true
	}
	defer file.Close()
	content, err := io.ReadAll(io.LimitReader(file, limit+1))
	if err != nil || int64(len(content)) > limit {
		return false, false
	}
	*budget -= int64(len(content))
	if gitBlobID(blob.ID, content) == blob.ID {
		return false, true
	}
	if bytes.Contains(content, []byte("\r\n")) {
		return gitBlobID(blob.ID, bytes.ReplaceAll(content, []byte("\r\n"), []byte("\n"))) != blob.ID, true
	}
	return true, true
}

// gitBlobID is the object ID of content as a blob, in the object format of
// like: SHA-256 for a 64-digit ID, SHA-1 otherwise.
func gitBlobID(like string, content []byte) string {
	h := sha1.New()
	if len(like) == sha256.Size*2 {
		h = sha256.New()
	}
	fmt.Fprintf(h, "blob %d\x00", len(content))
	h.Write(content)
	return hex.EncodeToString(h.Sum(nil))
}

// HeadWorktreeDiffersWarning is the HeadWorktreeDiffersCode warning for path.
func HeadWorktreeDiffersWarning(path string) ProviderWarning {
	return ProviderWarning{
		Code:                 HeadWorktreeDiffersCode,
		Severity:             "warning",
		FilePath:             path,
		EffectOnCompleteness: "none for the committed tree this answer read: the file differs in the working tree, so the lines and code shown for it are the committed version; rerun without --head to read the working tree",
		EffectScope:          DiagnosticEffectScope(HeadWorktreeDiffersCode, path),
	}
}

// HeadDriftUncheckedWarning is the HeadDriftUncheckedCode warning for count
// answer files a drift check could not compare.
func HeadDriftUncheckedWarning(count int) ProviderWarning {
	return ProviderWarning{
		Code:                 HeadDriftUncheckedCode,
		Severity:             "warning",
		EffectOnCompleteness: "none for the committed tree this answer read: some files it located or quoted were not compared with the working tree, so any of them may have changed since; rerun without --head to read the working tree",
		EffectScope:          DiagnosticEffectScope(HeadDriftUncheckedCode, ""),
		Detail:               fmt.Sprintf("%d answered file(s) not compared with the working tree", count),
	}
}
