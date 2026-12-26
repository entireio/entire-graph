Go composite literals such as `Point{X: 1}` now link their enclosing
declaration to the named type with `CONSTRUCTS` in fast and full snapshots.
Literals in local type declarations belong to the type or interface method.
Full snapshots include the line of the type name. These links can move a
constructed type higher in search results. Full snapshots keep calls and
interface matches from intact imports and type aliases when another
declaration has a syntax error. Go identity revision 4 rebuilds cached
Go graphs with the corrected owners and bindings.
