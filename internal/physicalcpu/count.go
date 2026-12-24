// Package physicalcpu reports the physical cores available for file parsing.
package physicalcpu

// unsigned graph_physical_cores(void);
import "C"

// Count returns zero when the platform cannot report CPU topology.
func Count() int { return int(C.graph_physical_cores()) }
