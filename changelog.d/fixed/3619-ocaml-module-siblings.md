OCaml modules now record each named function in a `let rec ... and ...`
group separately. Calls between them resolve to the exact sibling in the
same module, including in nested modules. The OCaml identity revision
increases so cached graphs pick up the new symbols and calls.
