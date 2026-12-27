OCaml modules now record each named function in a `let rec ... and ...`
group separately. Calls between them resolve to the exact sibling in the
same module, including in nested modules. An inline `open` shadows names
locally while `include` exports them. File-level includes preserve recursive
shadowing. Values inside packed modules and anonymous functor
arguments stay private. The OCaml identity revision increases so cached
graphs pick up the corrected owners and calls.
