package invocationlog

import (
	"crypto/rand"
	"errors"
	"os"

	"github.com/entireio/cli/cmd/entire/cli/osroot"
)

// Windows pipe discovery needs one private random value per plugin data
// directory. Publish a completed file with an exclusive link so concurrent
// first callers agree without a lock, even if a creator exits mid-write.
func writerKey(data string) (string, error) {
	if err := os.MkdirAll(data, 0700); err != nil {
		return "", err
	}
	root, err := os.OpenRoot(data)
	if err != nil {
		return "", err
	}
	defer root.Close()
	const name = ".graph-writer-key"
	readWriterKey := func() (string, error) {
		b, err := osroot.ReadFileNoFollow(root, name)
		if err != nil {
			return "", err
		}
		if len(b) != 32 {
			return "", errors.New("invalid local writer key")
		}
		return string(b), nil
	}
	existing, err := readWriterKey()
	if errors.Is(err, os.ErrNotExist) {
		tmp := name + "-" + rand.Text()
		f, err := root.OpenFile(tmp, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
		if err != nil {
			return "", err
		}
		defer root.Remove(tmp)
		var key [32]byte
		rand.Read(key[:])
		_, writeErr := f.Write(key[:])
		closeErr := f.Close()
		if err := errors.Join(writeErr, closeErr); err != nil {
			return "", err
		}
		if err := root.Link(tmp, name); err != nil && !errors.Is(err, os.ErrExist) {
			return "", err
		}
		return readWriterKey()
	}
	return existing, err
}
