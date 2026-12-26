Go composite literals such as `Point{X: 1}` now produce `CONSTRUCTS` edges
to their named types in fast and full snapshots. The full profile includes
the line of the type name. The Go identity revision rises from 1 to 2 so
upgrades rebuild cached Go graphs with these edges.
