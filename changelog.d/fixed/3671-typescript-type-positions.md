`impact` no longer lists a TypeScript function just because a
parameter, local variable, property key or type parameter shares a
type's name. This includes type parameters on multiline generic arrows
and names bound by `infer` in the true branch of a conditional type.
The full profile also reports previously missed parameter and return
annotations, plus type uses in local annotations, casts, generic
arguments and constructions. Qualified type names resolve relative to
the enclosing namespace. A query such as `typeof Service.handle` refers
to the class that owns the member. Inline imports follow the exported
namespace path in the specified module. Type queries and inline imports
recognize ambient declarations, local export lists and default exports.
Constructions and type queries respect module-level value bindings
and retain links to classes assigned to variables.
Relative imports and type references now agree on declaration files,
including directory indexes and JavaScript extension substitutions.
The TypeScript identity revision advances to refresh cached graphs.
