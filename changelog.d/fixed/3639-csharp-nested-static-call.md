C# static calls through a nested type, such as `Foo.Inner.Ping()`, now get a
`CALLS` edge to the method of that nested type. The first segment is looked
up as C# does (locals and parameters, then members of each enclosing type and
of its bases, nearest level first, then each namespace declaration with a
namespace of that name in it, its own types, its using alias, and together
the types its usings import and the static members and nested types its
`using static` directives import) and
each later segment must be a type nested in the one before, also for a
namespace-qualified path (`App.Core.Outer.Nested.Ping()`), a `global::` path
and a using alias of the outer or the nested type. `using static` now also
brings the nested types of the imported type, and only its static members:
an instance member or an extension method it declares hides nothing. A type
and a value, or two types, imported at one level make the name ambiguous and
give no edge. Same-named nested types under different outer types each get
their own callers, and a value named like the outer type still hides it: a
local, parameter, field, property, method, event, constant or enum member,
also one inherited from a base or brought in by `using static`, as does the
implicit `value` of a `set`, `init`, `add` or `remove` accessor. A base is the type its full written path
names (`A.Base`, not every type named `Base`); a library base is assumed to
hide nothing, while a repository base the lookup cannot settle gives no
edge; an interface a class or a struct implements, and an explicit interface
implementation, hide nothing in it. A generic namesake, two `file` types
of one path in different files, a first segment no step finds, a `global
using` in some file once the lookup reaches the compilation unit, and a
`using static` target named like a repository type but not resolved to one
give no edge. A declaration the caller cannot
access (a `private` member outside its type, a `protected` one outside its
type and the types deriving from it, a nested type of an inaccessible type, or
a `file` type of another file, also in the global namespace) neither binds,
hides nor makes the lookup ambiguous, also among the nested types a `using
static` brings. Namespace declarations and `using` directives are read from
the syntax tree; a level holding a directive under `#if`, with a syntax error
or with a target that is no plain path, or with an `extern alias`, gives no
edge, as does a `using` target inside a namespace that an outer alias,
import or `global using` may answer, and a type declared in a namespace the
engine reads two ways. A lookup that meets a
name written verbatim (`@Foo`) in the call's path, in a `using` directive or
namespace name of the calling file, in a `global using`, or in the
declaration of a type, value or namespace it considers gives no edge.
The C# identity revision rises from 1 to 2, since C# files now yield
different relations, so cached C# extractions and the snapshots of
repositories holding C# (Razor views included) are rebuilt once.
