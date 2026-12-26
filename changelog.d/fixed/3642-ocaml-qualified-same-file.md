OCaml module-qualified calls such as `Square.make 1` now bind to the
member of a module declared in the same file, including nested modules such
as `Outer.Inner.make`. The qualifier decides between same-named members of
different modules. A module of the file hides another file of the same name.
