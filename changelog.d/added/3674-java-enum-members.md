Java enum constants now appear as symbols under their enum. In the full
profile, `impact` lists readers including explicit static imports and switch
cases on typed parameters, locals, fields and `this` in enum methods,
including methods defined in a constant's class body. A method can
read a sibling constant even when they share a name.
The Java identity revision increases so cached graphs include the new
symbols and read edges.
