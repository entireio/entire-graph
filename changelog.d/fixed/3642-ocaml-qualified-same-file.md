OCaml calls now bind through the module the qualifier names, in the same
file or another: `Square.make 1` reaches the member of a module declared in
the file, including nested modules such as `Outer.Inner.make`, and
`Geo.Square.make` reaches only `make` in module `Square` of `geo.ml`, no
longer every `make` of that file. A module alias is followed to its target,
and a call into a functor application binds to the functor's body when the
functor is in the repository. `open M` and `include M` bring the bindings of
`M` into scope for bare calls with the language's own precedence: a local
name, then the latest file-level binding or open before the call.
