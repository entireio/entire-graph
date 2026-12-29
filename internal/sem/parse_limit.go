package sem

import (
	"fmt"
	"os"
	"strconv"
	"strings"
)

// ConfiguredMaxParseBytes selects the existing snapshot option for the CLI
// and the status line. Keep zero for the default so an explicit 4 MiB and
// an unset variable address the same existing records and search indexes.
func ConfiguredMaxParseBytes() (int, error) {
	const name = "ENTIRE_GRAPH_MAX_PARSE_BYTES"
	raw := strings.TrimSpace(os.Getenv(name))
	if raw == "" {
		return 0, nil
	}
	// Keep the byte count representable on 32-bit hosts too. Never expose
	// the internal negative sentinel that switches off bounded reads.
	n, err := strconv.ParseUint(raw, 10, 31)
	if err != nil || n == 0 {
		return 0, fmt.Errorf("%s must be a decimal byte count from 1 to 2147483647", name)
	}
	if n == defaultMaxParseBytes {
		return 0, nil
	}
	return int(n), nil
}
