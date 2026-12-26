Go composite literals such as `Point{X: 1}` now produce `CONSTRUCTS` edges
to their named types in fast and full snapshots. The full profile includes
the line of the type name.
