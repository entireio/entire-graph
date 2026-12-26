Go composite literals such as `Point{X: 1}` now link their enclosing
declaration to the named type with `CONSTRUCTS` in fast and full snapshots.
Literals in local type declarations belong to the type or interface method.
Full snapshots include the line of the type name. These links can move a
constructed type higher in search results. Go identity revision 3 rebuilds
cached Go graphs with the corrected owners and parsed import bindings.
