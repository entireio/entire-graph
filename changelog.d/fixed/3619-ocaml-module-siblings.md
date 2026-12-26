OCaml modules now record each named function in a `let rec ... and ...`
group separately. Calls between them resolve to the exact sibling in the
same module, including in nested modules. Bindings inside a packed
anonymous module stay private to its structure. The OCaml identity
revision increases so cached graphs pick up the corrected owners and calls.
