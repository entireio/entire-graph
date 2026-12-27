The full profile now follows Java enhanced `for` variables, caught
exceptions, indexed varargs elements and `super` calls. It distinguishes
overloads using argument types, imports, access within nested classes,
boxing, array component types and empty varargs. A `null` argument can
select the most specific reference type. Classes inherit abstract interface
overloads alongside default methods. An implementation of a generic
interface keeps calls to its override even when the argument is `null`
or its type is unknown. The resolver counts all array dimensions after
each name, including fields declared together. Missing type information
can still leave one possible overload. When it could change the winner,
the engine leaves the call unresolved.
Pattern variables hide same-named fields on paths that
require a match, including after a loop that exits only on a match.
Across packages, the receiver type determines which protected instance
methods a subclass can call.
Java identity revision 9 refreshes cached calls for these targets.
