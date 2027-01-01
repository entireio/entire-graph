Python classes now have `field` symbols, as classes in Go, Java and
TypeScript do: the names a class body assigns or annotates (dataclass,
`NamedTuple`, attrs, pydantic and enum members included), the names in
`__slots__`, and the attributes that methods give `self`. In the full
profile, `READS_FIELD` and `WRITES_FIELD` link the code that reads or changes
a field through `self`, a class, an annotated parameter or a variable with a
known class. Constructor calls follow the return type of a custom
`__new__`, including one inherited from a base. When the allocator returns
the object it allocated for `cls`, field links keep the constructed class.
If a metaclass can intercept construction, a call alone does not establish
the field owner. If a decorator can replace a class, the class keeps its field
declarations but accesses through the decorated name have no field link.
When a class or instance reads a descriptor, field links stop at the
descriptor if its getter can return a different object.
An unknown method decorator leaves the receiver and result uncertain.
Explicit parameter types use the scope where the function is defined,
even when a local variable reuses a type name. A generic class named
`Optional` keeps its own fields. Imported typing wrappers also work
under aliases and through fallback imports that agree on how to interpret
the annotation. A replacement property getter supplies the new return
type, which setters and deleters preserve.
An annotation without a value declares a type without writing the field.
Assignments, updates and deletions count as writes. The objects and indices
used to reach a target count as reads.
A read of `Color.RED.name` links to the enum member `RED` even when its
assigned value has a type annotation. Wildcard imports respect
literal `__all__` lists. A later wildcard import replaces an explicit
binding when it exports the name. An uncertain export leaves the field
unlinked. Inherited fields follow the base class visible at the class
header, even if a later wildcard import rebinds its name.
When a subclass assigns a different or unknown type to an inherited field,
links through the old inferred type stop for that subclass and its
descendants. This includes updates with `+=`. The base class and its other
subclasses keep their links.
`entire graph impact --symbol Account.balance` lists the readers. No other
symbol or relation changes, and `query` ranks as before. A changed class-level
value or annotation now shows in `diff` and `commit` as a change of the
field instead of the class. An edit to a shared value in a chained
assignment appears on each affected field. Chained aliases of methods
and descriptors stay out of the field list. This includes potential
descriptors whose factory a wildcard import could have replaced.
A name that one function, method or class shares with fields still selects
that definition in `def`, `neighbors`, `impact` and `path`. A `<file>:<line>`
address inside a method still selects the method.
The answer names the fields, in JSON as `other_fields` and `other_fields_total`
(`from_other_fields` and `to_other_fields` in `path`).
Cached Python indexes are rebuilt.
