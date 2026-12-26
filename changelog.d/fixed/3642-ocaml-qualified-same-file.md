OCaml calls now bind through the module the qualifier names, in the same
file or another: `Square.make 1` reaches the member of a module declared in
the file, including nested modules such as `Outer.Inner.make`, and
`Geo.Square.make` reaches only `make` in module `Square` of `geo.ml`, no
longer every `make` of that file. A module alias is followed to its target,
and a call into a functor application binds to the functor's body when the
functor is in the repository. `open M` and `include M` bring the bindings of
`M` into scope for bare calls with the language's own precedence: a local
name or local open (`let open M in`, `M.( ... )`), whichever is nearer, then
the latest file-level binding or open before the call. A bare call that
reaches an open of a module outside the repository gets no edge.
A `let module`, `(module M : S)` pattern or local `let` hides a name only
in the code the language scopes it to, so a call in its initializer or
after it keeps its edge, and calls inside `(val e : S)` are now resolved.
The OCaml identity revision is raised, so cached OCaml results from an
earlier version are rebuilt with these bindings.
