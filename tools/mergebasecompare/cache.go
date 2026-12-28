package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sync/atomic"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// Only the local driver supplies a private directory scoped to the verified
// build inputs. Also bind entries to both actual binaries, even for direct use.
type baselineCache struct {
	dir          string
	hits, misses atomic.Int64
}

func newBaselineCache(root string, base build) (*baselineCache, error) {
	h := sha256.New()
	fmt.Fprintf(h, "%q\n", filepath.Base(root))
	for _, path := range []string{base.Graph, base.Core} {
		f, err := os.Open(path)
		if err != nil {
			return nil, err
		}
		digest := sha256.New()
		_, err = io.Copy(digest, f)
		f.Close()
		if err != nil {
			return nil, err
		}
		h.Write(digest.Sum(nil))
	}
	dir := filepath.Join(root, fmt.Sprintf("%x", h.Sum(nil)))
	if err := os.MkdirAll(dir, 0700); err != nil {
		return nil, err
	}
	return &baselineCache{dir: dir}, nil
}

// Key the effective union member, including head edits and base-only inputs.
// Git snapshots can carry commit metadata, so include the actual commit too.
func fixtureKey(ctx context.Context, f fixture, dir string, plain bool) (string, error) {
	h := sha256.New()
	fmt.Fprintf(h, "snapshot-ndjson-v2 %t %q\n", plain, f.Name)
	for _, file := range f.Files {
		fmt.Fprintf(h, "%q %x\n", file.Path, sha256.Sum256(file.Data))
	}
	if !plain {
		id, err := gitutil.RevParse(ctx, dir, "HEAD")
		if err != nil {
			return "", err
		}
		io.WriteString(h, id)
	}
	return fmt.Sprintf("%x", h.Sum(nil)), nil
}

type cachedBaseline struct {
	source  snapshotter
	cache   *baselineCache
	fixture string
}

func (b cachedBaseline) snapshot(ctx context.Context, dir, profile string, plain bool, worker int) ([]byte, string, error) {
	key := sha256.Sum256([]byte(filepath.Base(b.cache.dir) + "/" + b.fixture + "/" + profile))
	path := filepath.Join(b.cache.dir, fmt.Sprintf("%x", key))
	lock, err := lockSnapshot(ctx, path+".lock")
	if err != nil {
		return nil, "", err
	}
	defer lock.Close()
	// One digest covers the key and entire stream. Never cache an error,
	// refusal or a legacy header-only stream that could be a truncated write.
	checksum := func(data []byte) []byte {
		h := sha256.New()
		h.Write(key[:])
		h.Write(data)
		return h.Sum(nil)
	}
	if info, err := os.Lstat(path); err == nil && info.Mode().IsRegular() {
		if data, err := os.ReadFile(path); err == nil && len(data) > sha256.Size {
			payload := data[sha256.Size:]
			if bytes.Equal(data[:sha256.Size], checksum(payload)) {
				b.cache.hits.Add(1)
				return payload, "", nil
			}
		}
	}
	b.cache.misses.Add(1)
	out, refusal, err := b.source.snapshot(ctx, dir, profile, plain, worker)
	if err != nil || refusal != "" {
		return out, refusal, err
	}
	if _, err := parseRecords(out); err != nil {
		return nil, "", err
	}
	if !cacheableSummary(out) {
		return out, "", nil
	}
	tmp, err := os.CreateTemp(b.cache.dir, ".snapshot-")
	if err != nil {
		return nil, "", err
	}
	defer os.Remove(tmp.Name())
	_, err = tmp.Write(checksum(out))
	if err == nil {
		_, err = tmp.Write(out)
	}
	closeErr := tmp.Close()
	if err != nil {
		return nil, "", err
	}
	if closeErr != nil {
		return nil, "", closeErr
	}
	if err := os.Rename(tmp.Name(), path); err != nil {
		return nil, "", err
	}
	return out, "", nil
}

func cacheableSummary(data []byte) bool {
	data = bytes.TrimSpace(data)
	var last struct {
		Type     string `json:"record_type"`
		Failures []struct {
			Code string `json:"code"`
		} `json:"partial_failures"`
	}
	if json.Unmarshal(data[bytes.LastIndexByte(data, '\n')+1:], &last) != nil || last.Type != "summary" {
		return false
	}
	// A successful snapshot can still be incomplete. Match the provider's
	// run-dependent and truncated snapshot exclusions, but retain deterministic
	// diagnostics that are part of the comparison.
	for _, failure := range last.Failures {
		switch failure.Code {
		case "E_PARSE_TIMEOUT", "E_ANALYSIS_BUDGET_EXCEEDED":
			return false
		}
	}
	return true
}
