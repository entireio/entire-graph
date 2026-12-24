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

// HeadDriftPaths returns, sorted, those of paths whose working-tree content
// under root differs from the regular file of that path in tree. It is how a
// `--head` answer learns which of the files it quotes the agent has edited
// since (HeadWorktreeDiffersCode).
//
// The comparison is ADR 0005's: the raw bytes are hashed with Git's object
// header in the repository's object format, so it runs no Git status and no
// conversion filter, and no index timestamp can hide an edit. A file deleted
// or replaced by a non-regular file differs. A difference in line endings only
// (a CRLF checkout of an LF blob) does not, since the lines an answer quotes
// are the same. A file that is not a regular file in tree, that cannot be
// read, or that lies past the path or byte bound is left out: the result names
// only differences it established. Paths are relative to root, which may be a
// subdirectory of the checkout, as in an answer for `--repo <subdir>`.
func HeadDriftPaths(ctx context.Context, root, tree string, paths []string) []string {
	if tree == "" || root == "" || len(paths) == 0 || EnsureGitMetadataSafeForSubprocess(root) != nil {
		return nil
	}
	unique := make([]string, 0, len(paths))
	seen := make(map[string]struct{}, len(paths))
	for _, path := range paths {
		if _, ok := seen[path]; ok || path == "" {
			continue
		}
		seen[path] = struct{}{}
		unique = append(unique, path)
	}
	sort.Strings(unique)
	if len(unique) > maxHeadDriftPaths {
		unique = unique[:maxHeadDriftPaths]
	}
	if len(unique) == 0 {
		return nil
	}
	blobs, err := gitutil.RegularBlobsAt(ctx, root, tree, unique)
	if err != nil || len(blobs) == 0 {
		return nil
	}
	dir, err := os.OpenRoot(root)
	if err != nil {
		return nil
	}
	defer dir.Close()
	budget := int64(maxHeadDriftBytes)
	var changed []string
	for _, path := range unique {
		blob, ok := blobs[path]
		if !ok || ctx.Err() != nil {
			continue
		}
		if headFileDiffers(dir, path, blob, &budget) {
			changed = append(changed, path)
		}
	}
	return changed
}

// headFileDiffers reports whether the working-tree file at path is
// established to differ from blob, charging what it reads to budget.
func headFileDiffers(root *os.Root, path string, blob gitutil.RegularBlob, budget *int64) bool {
	name := filepath.FromSlash(path)
	info, err := root.Lstat(name)
	if isMissingPathError(err) {
		return true
	}
	if err != nil {
		return false
	}
	if !info.Mode().IsRegular() {
		return true
	}
	// LF to CRLF at most doubles a file. Anything larger differs unread.
	if info.Size() > 2*blob.Size {
		return true
	}
	limit := min(*budget, max(blob.Size, info.Size()))
	file, ok := openHeadKeyInput(root, name, limit)
	if !ok {
		return false
	}
	if file == nil {
		return true
	}
	defer file.Close()
	content, err := io.ReadAll(io.LimitReader(file, limit+1))
	if err != nil || int64(len(content)) > limit {
		return false
	}
	*budget -= int64(len(content))
	if gitBlobID(blob.ID, content) == blob.ID {
		return false
	}
	if bytes.Contains(content, []byte("\r\n")) {
		return gitBlobID(blob.ID, bytes.ReplaceAll(content, []byte("\r\n"), []byte("\n"))) != blob.ID
	}
	return true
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
