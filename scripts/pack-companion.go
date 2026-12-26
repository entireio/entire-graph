//go:build ignore

// Invoked only by graph-core.py stage. The host can read the frame size
// without unpacking it. The digest always identifies the raw executable.
package main

import (
	"crypto/sha256"
	"io"
	"log"
	"os"

	"github.com/klauspost/compress/zstd"
)

func main() {
	if len(os.Args) != 3 {
		log.Fatal("usage: pack-companion <executable> <digest> > bundle.zst")
	}
	f, err := os.Open(os.Args[1])
	if err != nil {
		log.Fatal(err)
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		log.Fatal(err)
	}
	enc, err := zstd.NewWriter(nil, zstd.WithEncoderConcurrency(1), zstd.WithWindowSize(2<<20), zstd.WithEncoderLevel(zstd.SpeedBestCompression))
	if err != nil {
		log.Fatal(err)
	}
	enc.ResetContentSize(os.Stdout, info.Size())
	h := sha256.New()
	if _, err = io.Copy(io.MultiWriter(enc, h), f); err != nil {
		log.Fatal(err)
	}
	if err = enc.Close(); err != nil {
		log.Fatal(err)
	}
	if err = os.WriteFile(os.Args[2], h.Sum(nil), 0644); err != nil {
		log.Fatal(err)
	}
}
