`impact` no longer lists a TypeScript function just because a
parameter, local variable, property key or type parameter shares a
type's name. This includes type parameters on multiline generic arrows.
The full profile also reports previously missed parameter and return
annotations, plus type uses in local annotations, casts, generic
arguments and constructions. Qualified type names resolve relative to
the enclosing namespace. Inline imports use the specified module even
when another module exports the same type name. The TypeScript identity
revision advances to refresh cached graphs.
