# Language Support

This document separates semantic extraction support from deterministic filetype
inventory support. The `engine` field of `capabilities --json` identifies
which engine (`go` or `rust`) the reported language lists describe.

- `supported_languages`: combined language/filetype names recognized by the
  provider.
- `semantic_languages`: languages with a parser-backed semantic extraction path.
- `inventory_only_languages`: filetypes recognized for stable file/document
  inventory, without claiming call/type/data-flow analysis.

Inventory-only coverage must not be counted as semantic-resolution parity in
competitive evaluations. It can count only for file discovery, document symbols,
and honest unsupported/degraded coverage reporting.

The default Rust engine supports 202 languages and filetypes, including
65 semantic and 137 inventory-only languages. With `ENTIRE_GRAPH_ENGINE=go`,
Astro, Blade, Blood, COBOL, Common Lisp, GDScript, MATLAB, Markdown,
MSBuild Project, Objective-C++, Pascal, Razor, Solidity, Svelte and
Visual Basic .NET move to inventory-only coverage.
Go lists Arduino and Metal separately, uses DM for DreamMaker inventory
and omits Apex, EJS, Fortran, Gherkin, Go Module, Liquid, PowerShell, QML,
Rattle, Robot Framework, SystemVerilog, Verilog and XAML. This leaves 37 semantic
and 149 inventory-only languages for the Go engine.

## Semantic Languages

- Apex
- Astro
- Bash
- Blade
- Blood
- C
- C#
- C++
- COBOL
- CUE
- Clojure
- ClojureScript
- Common Lisp
- Dart
- DreamMaker
- EJS
- Elixir
- Erlang
- F#
- Fortran
- GDScript
- Gherkin
- Go
- Groovy
- HCL
- Haskell
- Java
- JavaScript
- Julia
- Kotlin
- Liquid
- Lua
- MATLAB
- MSBuild Project
- Markdown
- OCaml
- Objective-C
- Objective-C++
- PHP
- Pascal
- Perl
- PowerShell
- Protocol Buffers
- Python
- QML
- R
- Rattle
- Razor
- Robot Framework
- Ruby
- Rust
- SQL
- Scala
- Solidity
- Svelte
- Swift
- SystemVerilog
- TypeScript
- Verilog
- Visual Basic .NET
- Vue
- XAML
- YAML
- Zig
- Zsh

Every language in this list has a minimal fixture under
`internal/sem/testdata/langmatrix/` and is asserted by
`TestLanguageExtractionMatrix` to extract real symbols and relations. A grammar
that loads and parses without error but yields nothing is invisible in
aggregate symbol counts, so the per-language assertion is the only thing that
catches it. `TestLanguageMatrixCoversEverySemanticLanguage` keeps that fixture
set in lockstep with the registry, and `TestDocumentedLanguageListsMatchTheRegistry`
keeps both lists on this page in lockstep with the registry.

Languages that advertise `CALLS` but extract none from their fixture's
idiomatic call site are pinned in `languageMatrix` with the reason. That list is
enforced in both directions: a language going dark fails, and so does a fix
landing without the audited gap being retired.

By default, Luau (`.luau`) uses the Lua grammar, ArkTS
(`.ets`) uses TypeScript, and CUDA (`.cu`, `.cuh`), Arduino (`.ino`) and Metal
(`.metal`) use C++. The full profile reports syntax the host grammar rejects
as a partial failure and keeps recovered symbols.

CUDA `__global__` and Metal `kernel void` functions carry a searchable
`kernel:<qualified name>` alias marking the GPU entry point. Their kind
remains `function` and the signature retains the qualifiers and Metal
parameter attributes. Consumers can identify entry points by matching
the alias against `kernel:` followed by the function’s qualified name.
For example, `gpu::sum` has the alias `kernel:gpu.sum`. The full profile
resolves `line_totals<<<grid(), block()>>>(p)` as calls from the launching
function to `line_totals`, `grid` and `block`. These rules apply only to
`.cu`, `.cuh` and `.metal` files.

Luau, also when written in a `.lua` file, and ArkTS have their own grammars,
used only to find their syntax. When the host grammar rejects such a file and
the dialect grammar accepts it, that syntax is rewritten in place first, and
every location stays that of the original file. Luau types, generic lists and
type aliases are erased; compound assignment, `continue`, `if` expressions and
interpolated strings become Lua of the same length. An ArkTS `struct` is read
as a class, ArkUI component blocks and attribute chains as statements, and
`@interface` as an interface. Attribute calls such as `.width(...)` are erased,
so they never become calls to a same-named function. `import lazy` binds as
`import` does. Relation scans read the same rewritten text, so a call inside
the braces of a Luau interpolated string is a call of its enclosing function,
while the literal text around the braces never is. A file the dialect grammar also rejects keeps
its partial failure. So does a valid file with a construct that cannot be
rewritten, and its detail says the file is valid ArkTS or Luau.

In Lua and Luau, a file-level `local Invoice = {}` becomes a `module`
symbol when the file returns `Invoice` or gives it a function member.
Both `function Invoice.total(self)` and `function Invoice:total()` keep
the qualified name `Invoice.total`. Named function literals in the table
constructor or assigned directly to the table are members too. Use
`entire graph def Invoice --repo .` to find the table and
`entire graph neighbors --repo . --symbol Invoice --relation CONTAINS --direction out`
to list its functions. Plain data tables, computed keys and returns from
inside a function do not establish module ownership.
File-level blocks can add members to a visible table. A block-local
declaration hides the outer table until the block ends. A write to the
outer name ends that binding. Even on one line, each declaration keeps
its own members.

In `.luau` files, `local Rates = require(script.Parent.Rates)` records
an import named `Rates`. From `Invoice.luau` it resolves to a neighboring
`Rates.luau` when present. A dotted path such as `script.Parent.Tax.Rates`
looks in the `Tax` directory. In `init.luau`, `init.server.luau` and
`init.client.luau`, `script` represents the containing directory. For
example, in `Invoice/init.server.luau`, `script.Rates` names a child of
`Invoice` and `script.Parent.Rates` names a sibling of `Invoice`.
Computed selectors and local bindings that shadow `script` or `require`
do not establish instance imports.

For both instance paths and literal `require` arguments, calls follow the
first return value. The resolver matches the complete member path on the
returned binding, including global tables and objects with explicitly
assigned methods.
A field such as `{ send = deliver }` links the call to the original
`deliver` function. The built-in `setmetatable` preserves the first
argument. A conditional assignment preserves a call when every path
leaves the same function declaration in the field. Two branches that
each declare `function M.fast()` define distinct functions. Both remain
members of `M`, but a caller using `require` gets no call edge to either
one. The call also stays unresolved if a path leaves the field missing,
file-level returns disagree or the target is unknown.

Protocol Buffers support covers proto3 and legacy proto2 declarations,
including files that omit the syntax declaration, proto2 field labels, and
groups. Compatibility parsing preserves original source locations, signatures,
and hashes; genuinely malformed files still surface as partial failures.

With the default Rust engine, JavaScript, TypeScript and Vue imports resolve
path aliases and `baseUrl` from the nearest `tsconfig.json` above each source
file, or `jsconfig.json` when that folder has no `tsconfig.json`. Configs are
read as JSON with comments and trailing commas, follow relative `extends`
chains, and expand a leading `${configDir}`. A solution config (`"files": []`
with no `include`, an empty one, or only invalid patterns) defers to the project in its `references` whose `files`,
`include` and `exclude` list the file, following a referenced solution config
to the projects it references. As in TypeScript, a config with no `exclude`
in its `extends` chain excludes its effective `outDir` and `declarationDir`.
A config a source depends on that
cannot be parsed produces an `E_TSCONFIG_PARSE` partial failure naming it.
That includes a referenced project in or above the file's folder, because
whether it lists the file cannot be told; its aliases are not used. A
reference to a missing file is skipped, as TypeScript builds the other
references. A config applies at most 256 `include` and 256 `exclude`
patterns, each at most 256 bytes long, and excludes an implicit `outDir` or
`declarationDir` only when it is at most 256 bytes long; the rest are
skipped. They are reported as an `E_TSCONFIG_PATTERN_LIMIT` partial failure
naming the config when that config governs a source, or when a solution
config governing a source references it.
`extends` from a package in `node_modules` is not followed. The Go fallback
reads only the repository-root config.

A top-level `const` whose initialiser is a single identifier, as in
`export const run = baseRun` or `const Store = BaseStore; export { Store }`,
is an alias of what that identifier names: a call, a `new` expression or a
class's `extends` clause that names the alias, in the same file or through
an import, leads to the aliased function or class. The alias is a value, so
an interface's `extends`, an `implements` clause and a type annotation keep
naming the type of that name. Chains of such aliases are
followed for at most eight steps; a longer chain, a cycle or an alias the
importing file cannot see (one its module does not export under the
imported name, exports only as a type, one reached through a type-only
import or re-export, or one a nested binding of the same name hides at the
call, `new` expression or `extends` clause) leads nowhere. A `const` initialised by a
call, a member access, a type assertion or any other expression is a value
of its own, not an alias.

Vue single-file components support JavaScript, JSX, TypeScript and TSX in
`<script>` and `<script setup>`. Script locations refer to the original
`.vue` file. An unsupported inline script language produces a partial failure
(`E_UNSUPPORTED_LANGUAGE`) and preserves the component and template inventory.
Imported components used as opening tags produce `CALLS` edges. The full
profile includes `render_site` evidence with the tag and source line.

In the full profile, the Rust engine reads TypeScript function and method
type references from syntax. In `function f(t: number)`, the parameter name
does not refer to a type named `t`. In `function f(x: t)`, the annotation
produces both `USES_TYPE` and `PARAM_TYPE`. Return annotations, generic
arguments, casts and constructor names can also contribute `USES_TYPE`.

With the default Rust engine, in the full profile, signature type edges
(`USES_TYPE`, `PARAM_TYPE` and `RETURNS_TYPE`) skip names bound as type parameters of the declaration or of
one enclosing it, in TypeScript, Java, C#, Go, Rust, Kotlin, Scala, C++, Swift
and Python. This covers Go receiver type arguments such as `Queue[K, V]`,
C++ `template` parameters and Python `TypeVar` names. Names hidden from a
nested declaration still resolve: a Java static member, a type declared inside
the declaration, a Python class's own member in its methods, a qualified
`module.T` and a TypeScript `typeof T`. A name is the parameter only where the
parameter is in scope: the base type of a Go receiver `Box[Box]`, a TypeScript
variable annotation before a generic initializer, and a Python annotation
before the `TypeVar` assignment name the real type. Go methods on generic
types are named after the receiver type, such as `Queue.Push`. The frozen Go
engine (`ENTIRE_GRAPH_ENGINE=go`) does neither.

## Go function values

In the full profile, the Rust engine records `X-ENTIRE:REFERENCES` from a
function or method to a named function used as a value. This includes
`apply(fn)`, `Options{Hook: fn}`, `fallback = fn` and `return fn`. The name
must resolve to one visible function in the package or an imported package.
Local bindings hide that function. Both `var g = fn` and `g := fn`
reference `fn`. Initializers use the enclosing scope, so the right side
of `fn := fn` can refer to the package function even though the new
local variable hides it in the rest of the block.

Use `entire graph neighbors --repo . --profile full --symbol fn --direction in --relation X-ENTIRE:REFERENCES`
to see those uses separately from callers. A direct `fn()` still produces
`CALLS`. Recognized Go route registrations retain their own handler call
edges and route evidence.

## Java method references

In the full profile, `Tool::clean` and `this::clean` link to a single declared
method through `X-ENTIRE:REFERENCES`. A direct call still produces `CALLS`.
The lookup follows imports, packages and nested types. A member type in
the nearest enclosing class takes precedence over a top-level type with the
same name. A field or variable hiding the receiver name prevents the link,
as does a known overload in the type or one of its bases.

If a surrounding class extends or implements a type the repository cannot
resolve, an inherited field or nested type could hide `Tool`. The lookup
then omits `Tool::clean` even in the full profile. A missing link does not
establish that the method is unused. A reference through `this` to a method
declared in the class can still link, with confidence at most 0.75 because
the unresolved base may supply an overload.

Constructors, `super::method`, variable receivers and methods declared only
in a base type are outside this lookup.

## Functions used as values in JavaScript and TypeScript

A function that is passed, stored or returned without being called gets an
`X-ENTIRE:REFERENCES` edge from the function or component that uses it, or
from the file for a use outside any function, such as a field or `static`
initializer. A call of the same function
stays a `CALLS` edge, and `run(fn())` is a call, not a value. JavaScript and
TypeScript references, including Vue and Svelte components, are recorded in
the fast and full profiles.

| Language | Recorded |
| --- | --- |
| JavaScript, TypeScript | arguments, object and array members, assignments, defaults such as `{fn = work}`, returns, JSX attributes (`onClick={save}`), the branches of `a ? f : g`, both sides of `\|\|` and `??`, the right side of `&&`, `this.method` |
| Vue | `:format="money"` and `v-bind:format="money"` for a method or setup function, also under another name from `setup() { return { handle: save } }`, and `@blur="onSave"` for a function imported by `<script setup>` |
| Svelte | `on:click={save}`, `onclick={save}` and the shorthand `{save}` |

A name must mean exactly one function of the repository. There is no edge for
a name that a parameter, a local or a loop hides, for a variable that is
assigned again, for a property or accessor, for a method a class overloads,
inherits or replaces, or for a function of an external package.

`entire graph neighbors` lists such uses with
`--relation X-ENTIRE:REFERENCES`. Its default caller answer counts them below
the callers, and `entire graph impact` lists them under `References`.

## C# calls through nested types

Nested types and their members carry the full type path, such as
`Outer.Nested` and `Outer.Nested.Ping`. Namespaces are used for resolution
and do not appear in these symbol names. Look up a nested type by its leaf
name (`Nested`) or use the full type path to distinguish it from namesakes.
For a method, `Nested.Ping` returns suggestions when no such exact path
exists. Use `Outer.Nested.Ping` for the exact match.

In the full profile, a static call through a nested type, such as
`Foo.Inner.Ping()`, gets a `CALLS` edge to the method of that nested type,
also for a namespace-qualified path (`App.Core.Outer.Nested.Ping()`), a
`global::` path and a using alias of the outer or the nested type. The first
segment is looked up as C# does: locals and parameters, then the members of
each enclosing type and of its bases, nearest level first, then each
namespace declaration, innermost out, with a namespace of that name in it,
its own types, its using alias, and together the types its usings import and
the static members and nested types its `using static` directives import.
Each later segment must be a type nested in the one before.

- `using static T` brings T's accessible static members and nested types,
  never an instance member or an extension method.
- A value named like the first segment hides the type: a local, parameter,
  field, property, method, event, constant or enum member, also one inherited
  from a base or brought in by `using static`, and the implicit `value` of a
  `set`, `init`, `add` or `remove` accessor. So does any member declared
  under `#if`, `#elif` or `#else`, which only some builds hold: no edge.
- A base is the type its full written path names (`A.Base`, not every type
  named `Base`). A library base is assumed to hide nothing; a repository base
  the lookup cannot settle gives no edge. An interface a class or a struct
  implements, and an explicit interface implementation, hide nothing in it.
- A declaration the caller cannot access (a `private` member outside its
  type, a `protected` one outside its type and the types deriving from it, a
  nested type of an inaccessible type, a `file` type of another file) neither
  binds, hides nor makes the lookup ambiguous.
- Namespace declarations and `using` directives are read from the syntax
  tree. A `using` target is rooted where its first segment is first found,
  from its namespace outward; when the whole target is no declared namespace
  or type there, such as a nested type inherited from a base, it is not
  followed.

No edge is given where the engine cannot be sure which declaration C# picks:
a type and a value, or two types, at one level; a generic namesake; two
`file` types of one path in different files; a first segment no step finds;
the compilation unit once some file holds a `global using`, cannot be
parsed, or holds a compilation-unit directive the engine cannot read (as under
`#if`); a `using static` target named like a repository type but not
resolved to one; a level holding a directive under `#if`, with a syntax
error, with a target that is no plain path, or with an `extern alias`; a
`using` target inside a namespace that an outer alias, import or `global
using` may answer; a type declared in a file the engine cannot parse or
reads two ways; and a name written verbatim (`@Foo`) in the call's path, in
a `using` directive or namespace name of the calling file, in a `global
using`, or in the declaration of a type, value or namespace the lookup
considers. A file whose parse fails is reported as a partial failure.

## Erlang direct recursion

Erlang distinguishes functions by module, name and arity (argument
count). The Rust engine records the arity of each declaration but
drops it at call sites. In the fast and full profiles, the resolver
excludes the caller from its targets. That leaves `walk(N) -> walk(N - 1).`
without a self-edge. The ordinary call in `start(N) -> walk(N).` still
produces a `CALLS` edge to `walk/1`.

When two functions share a name, excluding the caller can leave the
wrong target. In `sum(N) -> sum(N, 0).`, the edge from `sum/1` to
`sum/2` is correct. But when `sum/2` calls `sum(N - 1, Acc + N)`, the
resolver reports an `exact` edge back to `sum/1`. That edge is a false
positive. The call is recursive and takes two arguments.

## Go composite literals

In the fast and full profiles, the Rust engine links a named composite
literal to its type with `CONSTRUCTS`. For example, `&Batch[Item]{First: Item{}}`
constructs both `Batch` and `Item`. The enclosing function, method or type
declaration owns the edge. A package initializer or an alias declaration
without its own symbol uses the file as its owner.
An alias to a named type resolves to that type in the alias's declaration scope.

Repeated literals from the same owner to the same type share one edge.
When a conversion already produces that `CONSTRUCTS` edge, it retains its
evidence alongside the literal sites. A qualified conversion reported as
`CALLS` keeps its separate edge. In full, `composite_literal` evidence records
the line and spelling of the written name, up to eight items per edge.

The type must resolve to one visible declaration in lexical scope, the
package or an imported package. A type parameter hides a package type with
the same name. An empty `[]Item{}` constructs no `Item`, and an elided
element such as `{}` in `[]Item{{}}` has no written name to resolve.

## OCaml type positions

In `type t = int`, the parameter and operand in `let f t = t + 1`
create no type relation. In `let g (x : t) = x`, the annotation creates
both `USES_TYPE` and `PARAM_TYPE`. A result annotation adds `RETURNS_TYPE`.
An annotation inside a local binding or cast contributes only `USES_TYPE`
to the enclosing function. Qualified annotations follow module aliases and
includes. When both files declare the type, the implementation takes
precedence over the interface.

## OCaml local bindings

The Rust engine resolves unqualified calls within lexical scope. Function
and `fun` parameters, `match` patterns, local `let` patterns (including
tuples) and `for` variables hide outer names only within their scope.
For example, in `Some helper -> helper 3`, the call has no `CALLS` edge
to an outer `helper`. Other arms can still call the outer function.

Local `let ... in` bindings have no symbol or incoming `CALLS` edge, even
when they define functions. In a nonrecursive `let`, the right-hand side
can still call an earlier definition. For example, the call in
`let solo x = solo x` resolves to the preceding `let solo x = x`.

Within a module, including a nested module, a bare call to an earlier
sibling binding resolves to that member with `exact` resolution. For
example, in `module Invoice = struct let subtotal x = x let total x =
subtotal x end`, `Invoice.total` calls `Invoice.subtotal`. A binding in
another module with the same name does not supply the target.

In a module's `let rec ... and ...` group of simple names, each binding
has its own symbol and can call any sibling in the group, including one
declared later. The scope of a parameter or local binding still takes
precedence. Values in a packed module or a functor argument such as
`Make (struct ... end)` stay local to that structure. File-level
recursive groups retain a single symbol. In a file-level `include struct`
or `open struct`, a later member of the group hides an earlier function
of the same name until a new binding takes effect.

Inside a module, `open struct ... end` makes its values visible locally
until the surrounding structure ends. A call to `Box.step` still selects
the exported `step` even when a local open shadows it inside `Box`.
`include struct ... end` also exports its values.

## OCaml qualified calls

The Rust engine binds a module-qualified call such as `Square.make 1` to
the member of the module the qualifier names, and every name of the
qualifier counts: `Circle.make` never reaches `Square.make`, and
`Geo.Square.make` reaches only `make` in module `Square` of `geo.ml`, never
`Geo.Circle.make` or a top-level `make` of `geo.ml`. Nested modules are
followed one name at a time, as in `Outer.Inner.make`.

The first name is looked up in scope at the call. A local open that holds
the call (`let open Geo in`, `Geo.( ... )`) comes first, the innermost
first: when its module provides the name, as `Geo.(Square.make 2)` does with
`Geo.Square`, that module is meant. Otherwise the latest item before the
call that binds it decides: a module declared as an item of the file or of a
module that encloses the call (a functor's body included), or an `open` or
`include` of a module that provides that name. Such a module hides another
file of the same name. Over a module of the file, an open that may provide
the name, a module outside the repository included, leaves the call without
an edge. Without a module of the file in play, and in a file with a syntax
error, the qualifier names another file, as in `Geo.Square.make`. A module inside a
functor argument, a first-class module, a constrained module expression or a
signature declares nothing in scope. A call into a module of the same file
binds at confidence 0.92 (0.8 from top-level code such as `let () = ...`),
into another file's module at 0.90.

An alias declared in the file (`module S = Square`) is followed to its
target, in the file or in another file (`module G = Geo.Square`). A call into
a functor application declared in the file (`module Ten = Make (Arg)`, then
`Ten.scale`) binds to the member of the functor's body when the functor is in
the repository, in the file or in another file; a functor outside the
repository, such as one from a library, gives no edge. An alias or a functor
application declared in another file's module is not followed: `Geo.S.make`
gives no edge when `geo.ml` declares `module S = Square`.

A bare call binds as the language scopes it, walking from the call outward.
Local names (parameters, `let`, pattern variables) and local opens
(`let open Square in`, `Square.( ... )`) come first, whichever holds the call
nearer: `Square.(make 1)` means `Square.make`, also over a file-level
`make`, and `let make = ... in` inside the open shadows it. Then the latest of
the `let` bindings of the file or of a module that encloses the call and the
`open` or `include` items before the call decides, so `open Square` after
`let area` makes `area` mean `Square.area`, a later `open Circle` shadows
`open Square` for `make`, and a `let make` after both shadows them. An open
of a module of the file or of another file offers that module's own
bindings, so `open Geo` offers the top-level `make` of `geo.ml` but not
`Geo.Square.make`; when that module lacks the name the walk goes on outward.
Such a call binds at confidence 0.84 with resolution `import_resolved`.

Some calls get no `CALLS` edge:

- calls into a functor itself, or into an application whose member the
  functor takes from its parameter
- calls through a module name that a local open of a module outside the
  repository, a `let module`, a `(module M : S)` pattern, a functor
  parameter, or an `open` or `include` inside an anonymous structure such as
  `include struct ... end` may have rebound (a `let module`, pattern or
  parameter hides only the name it binds); a `let module`, pattern or
  parameter of that name also hides another file of the name. Each hides
  the name only in the code it covers, as the language scopes it: `let
  (module M : S) = e1 in e2` and `let module M = me in e2` in `e2`, not in
  `e1` or `me`; a parameter in its function, method or class body; a match
  or `try` case pattern in that case; a functor parameter in the functor's
  body; a `let (module M : S) = ...` of the file from the end of the item on.
  Value names (`let`, `let rec`, parameters, case patterns) are scoped the
  same way, `let rec` in its initializer as well
- calls inside a `struct ... end` (a `let module` or a first-class module)
  that is itself inside a local open, when the name reaches that open: the
  structure's own items come first and are not resolved
- calls to a member that a later `include` in its module may replace
- bare calls that reach an open, item or local, whose module may provide the
  name: a module outside the repository (`List.(map f xs)`), a functor
  parameter, a module whose own binding a later `include` may replace, or an
  open of a module expression other than a path, such as `open Make (Arg)`
- calls in code held by more than 64 nested local opens or 64 nested
  modules, and calls whose qualifier passes through more than 64 module
  paths that are each resolved inside another; the rest of the file still
  binds. A chain of `include` items, aliases or functor applications of any
  length declared one after the other is followed to its end.

A module's members are decided in item order, the latest first: a binding
after an `include` whose contents are unknown, such as `include Set.Make
(String)`, is the module's own, in the file or in another file. A module
that has no member of that name but holds a single `include` of a plain
path is followed through it. `module Square = Square` declares nothing
new.

## PHP enum cases

In the full profile, the Rust engine records a function reading
`Role::Viewer` as a reader of the field `Role.Viewer` (`READS_FIELD`) and
a user of the enum `Role` (`USES_TYPE`). Both unit and backed cases keep
their existing symbol IDs. Run `entire graph impact --repo . --symbol Viewer`
to see the readers. An unused case has no readers.

Namespace imports and aliases can identify the enum. Inside the enum,
`self::Viewer` and `static::Viewer` refer to its own case. A dynamic
receiver such as `$role::Viewer` does not identify a case. For example,
`ÉRole::Viewer` reads `ÉRole.Viewer`, while `$ÉRole::Viewer` adds no reader.

To detect support, check for `PHP` in the
[`enum_member_read_languages` list](semantic-provider-requirements.md#capability-reporting)
returned by `entire graph capabilities --json`.

## Laravel routes in PHP

The Rust engine follows literal prefixes and controllers through nested
`Route` groups, including attribute arrays and chains with `name` or
`middleware`. Parentheses around a fluent receiver preserve the chain.
The engine resolves controller arrays, `Controller@method` strings,
group actions and invokable classes to declared methods. PHP namespaces and
`use` aliases distinguish classes with the same short name. A group
`namespace` qualifies legacy string handlers unless the name is absolute
or already starts with that namespace. When groups merge, a leading
backslash resets the parent namespace before the engine trims the
separators. A top-level group keeps its namespace as written. If a provider
supplies a dynamic namespace, the mount still applies. A relative
controller name can match a unique class by its complete namespace
suffix. An ambiguous short name does not select a handler.

`resource` and `apiResource` expand into controller actions, subject to
literal `only` and `except` lists. These filters and `parameters` may
be supplied in the third argument or as chained methods. Unsupported or
dynamic option maps report `E_LARAVEL_ROUTE_NOT_DERIVED`. API resources
omit the create and edit forms. A dotted resource like `photos.comments`
produces the nested path `/photos/{photo}/comments/{comment}`. With
`shallow()` or the option `'shallow' => true`, member routes use
`/comments/{comment}` while collection routes retain the parent path.
Literal `parameter` and `parameters` overrides set the wildcard names.
Otherwise the engine uses common English singular forms, including a
limited set of `-ie` stems such as `cookie`, `movie`, `pie` and `zombie`.
Use explicit parameters for other exceptions and custom inflections.
Route IDs describe paths. For resources and `match`, the HTTP methods
appear in the relation evidence. Registrations sharing a path and handler
produce one relation with each distinct method list and its source file.

A file loaded by a group inherits each distinct mount. For example,
`Route::prefix('admin')->group(base_path('routes/shared.php'))` mounts a
`users` route at `/admin/users`. The nearest ancestor containing `artisan`
or `composer.json` supplies the application root. `__DIR__` refers to the
including directory. A plain path must match exactly one file by path
components. The engine never runs a loader. It follows up to 64 includes
per chain and 256 distinct mounts per file, using the shortest path to
each mount. Empty prefix segments are ignored. The combined prefix,
including separators between segments, is limited to 4,096 bytes.
Oversized prefixes and unresolved or excess mounts report
`E_LARAVEL_ROUTE_NOT_DERIVED` and identifiable targets do not become
standalone routes.

## Julia direct recursion

In the fast and full profiles, the Rust engine omits Julia self-edges.
For example, `start(n) = countdown(n)` gives a `CALLS` edge to
`countdown`, but `countdown(n - 1)` inside `countdown` gives no edge
back to itself.

A name match alone cannot establish recursion. In
`apply_twice(apply_twice, x) = apply_twice(apply_twice(x))`, both calls
use the parameter. The resolver for top-level functions does not track
which local binding each call uses.

Inside a module, the engine records functions as methods. To find a
method in the same module, it collects local names across the calling
method. This check does not resolve bindings at individual call sites
or determine which method Julia dispatches to. A call from another
method can still link to `descend`, but the resolver excludes the
caller itself.

For example, inside `let descend = f`, the call `descend(x)` uses the
callback. The resolver omits the `CALLS` edge to the module's `descend`.
In the full profile, passing a parameter `x` this way can still produce
an incorrect `DATA_FLOWS` edge to that method.

## Ruby SQL and HTTP dependencies

In the full profile, a Ruby method that reads a SQL table or view in a
literal query gets a `USES_TYPE` edge to that declaration. Writes use the
same relation. The enclosing class owns a literal `self.table_name` mapping.
For example, `self.table_name = "orders"` links the class to `orders`, and
a method containing `db.execute("SELECT * FROM items WHERE id = #{id}")`
links that method to `items`. The evidence distinguishes `orm_table`,
`sql_read` and `sql_write`.

The reader follows quoted strings, heredocs and concatenations. It decodes
escaped delimiters and backslashes in single-quoted strings. A value
can vary while the table stays known. A dynamic table name, a name hidden
by a common table expression or an ambiguous declaration gets no link.
Common table expressions follow the case rules for table references.
For example, `"Users"` and `users` are distinct, while `USERS` and
`users` refer to the same unquoted name.
A local table creation hides later reads of the same qualified name in
that declaration. Lazy messages from a logger or a tagged logger add
no links. Queries inside tracing blocks, error handlers and test bodies
still count. The reader distinguishes a statement from its name, bind
values and options. A wrapper such as `run_query(conn, "SELECT * FROM users")`
can take a connection or label before the statement. For calls with a
known statement position, later arguments stay data even when the statement
is dynamic. In a query template array, only the first element is
the statement. An executed query nested in a bind value still counts.
Production queries and mappings cannot use test-only declarations.

Ruby `fetch` needs a client receiver and a path or URL for `HTTP_CALLS`.
The resolver recognizes client names, constructors, local aliases and
the client a session yields to its block. A persistent client or one
initialized with `||=` can also issue requests. In fast and full profiles,
calling a client does not register a route on the enclosing class or
method. The resolver follows literal paths through local bindings,
constants, parentheses, concatenation, URI parsing and literal array joins.
For example, `HTTP.get(["/api", "users"].join("/"))` requests `/api/users`.
A dynamic array item or separator makes the joined path unknown.
For literal request paths, SQL statements and table names, `.freeze`
and `.freeze()` preserve the value. Arguments or a block prevent
the resolver from treating the call as a literal.
SQL queries also retain their table links through indentation cleanup,
trimming and copying. For substitutions, both the matched text and its
replacement must be known, nonempty whitespace. The reader applies
supported operations in order before interpreting SQL comments and
quoted names. For example, replacing a newline with a space extends a
`--` comment through the following line. Dynamic substitutions and
excessive expansion leave the dependency unresolved.
Relative paths require a known HTTP API, a client constructed from one
or an alias of that client. A receiver identified only by name needs a
path starting with `/` or an HTTP or HTTPS URL. Requests keep the verb
from the method or the explicit verb in `request(verb, url)`, including
OPTIONS and TRACE.
A client that accepts multiple URLs can link each positional target
in one call, including writes. Named body and header options stay data.

The class methods `Net::HTTP.get` and `Net::HTTP.get_response` accept a URI
or a host followed by a path. Headers, request bodies and lookup defaults
do not supply the request path.
A key passed to an environment, hash or cache lookup can itself look like
a URL. That lookup creates no request. In a request such as
`HTTP.get(ENV.fetch("HOST") + "/items")`, the path is `/items`.

A task, test or module can own its own requests and SQL dependencies.
When a file contains a syntax error, valid statements elsewhere in the
file can still provide links alongside the parse diagnostic.

## Ruby constructor calls

The Rust engine excludes method definition names from call scans, including
methods in nested classes and modules. In the full profile, a resolved
`Invoice.new` call targets the class’s `initialize` method.

## Ruby `self.class` calls

In the full profile, `self.class.limit` in an instance method declared
directly in a class body calls the class method `limit` of that class, or of
the nearest superclass that defines it. The edge is emitted only when, for
each class from the enclosing one up to the one that defines `limit`, in all
its reopenings:

- every superclass written is exactly one class in the repository;
- every module it includes, extends or prepends is one repository module
  that defines no hook, no `limit` and no `class`, keeps to the same rule for
  calls in its body, and mixes in only such modules;
- it defines no instance method `class`, no hook as a class method, and
  `limit` only as `def self.limit` or in `class << self`;
- no call on it, from its body or outside, uses metaprogramming such as
  `define_method`, `class_eval`, `send` with a computed name, or
  `class_attribute :limit`;
- its body, and its `class << self`, call on the class itself, bare or on
  `self`, as a statement or inside any expression, only the core helpers
  `private`, `protected`, `public`, `private_constant`, `public_constant`,
  `attr`, `attr_reader`,
  `attr_writer`, `attr_accessor`, `alias_method`, `include`, `extend`,
  `prepend`, `lambda`, `proc` and the conversions `Integer`, `Float`,
  `String`, `Array`, `Hash`, `Rational` and `Complex`, and none of these is
  a method that the class, its superclasses or a module it mixes in defines.
  Any other call there, such as `has_many`, `validates` or a macro the
  repository defines, leaves the call unbound; so does reading a local
  variable by a bare name, except a parameter of the enclosing block or
  lambda;
- none of its instance methods makes a metaprogramming call on `self`, such
  as `define_singleton_method(:class)`, `extend` or `class << self`, which may
  change the instance's `class`.

How receivers are read:

- `self` and `self.class` are the same receivers inside any parentheses, as
  in `(self).define_singleton_method`, `((self))` or `(self).class.limit`.
- In the class body and its methods, a metaprogramming call on any other
  receiver that is not a constant counts as one on `self`, since it may be
  `self` under another name: a local variable assigned from `self`,
  `itself`, a block parameter of `then`, or the result of `send` with a
  computed name.
- Where `self` is the class (the body, its blocks, `class << self` and
  singleton methods), handing `self` to other code counts as
  metaprogramming on the class, as `Registry.register(self)`, `ME = self`,
  `[self].each { |k| }`, `x == self`, `self || x` and `yield self` do.
  `self` hands nothing on as the receiver of a call, as the left operand of
  another operator, in `class << self`, `def self.x` and `self::NAME`, or
  as the value a method returns as its last statement.
- In the body, a call on a value with an instance, class or global variable
  in it, as in `[@me].first.has_many :items`, or on the constant that names
  the class, as `C.has_many :items` in `class C`, counts as a call on the
  class by the rule for the body. Text, symbols and numbers are values of
  their own, so a constant list such as `%w[a b].freeze` changes nothing,
  and code that only uses the class, such as `Client.new` in a spec, a
  script or another class's body, leaves it bound.

The repository's superclasses above the defining class, reopenings of
`Object`, `BasicObject`, `Kernel`, `Module` and `Class`, and top-level code
must not define `class` or a hook either, nor a method named like a core
helper the chain calls, nor make a metaprogramming call, in a top-level
method too. A module whose instance methods make a metaprogramming call on
`self` counts as one that makes it on itself, since such a method runs on
whatever extends or includes the module. A module from outside the
repository, such as `include Comparable`, leaves the call unbound.

Any Ruby file the analysis does not read in full leaves every `self.class`
call in the repository unbound, since it may reopen or change any class: a
file skipped as minified, too large or in an undecodable encoding, one that
does not parse within the time budget, one with a syntax error, and one that
is not valid UTF-8. When a file read has a `self.class` call, the run then
reports one `E_RUBY_SELF_CLASS_UNBOUND` partial failure without a file path
(effect scope `snapshot`), language `Ruby`, whose detail names the first such
file and says that `self.class` call binding is off for the repository. A
class or module whose lexical path is longer than 1,024 bytes, has more than
64 segments, or is nested in 64 or more declarations cannot be placed, which
leaves calls in every class of that name unbound.

Stated limits, which the analysis does not see:

- a superclass outside the repository above the defining class;
- a change made through a variable that holds another class, or by
  top-level code outside a method through a variable;
- a change to an instance from code outside its class, such as a method of
  another class it is passed to that calls
  `define_singleton_method(:class)` on it;
- a change to the class through its constant handed to other code as a
  value, as in `Hooks.each(C) { |k| }`;
- a method that evaluates the calling block with another `self`;
- a subclass that redefines the class method, which is not followed.

## Java enum members

The Rust engine records each Java enum constant under its enum. Ordinary
constants are fields. A constant with a class body keeps its class symbol
and the methods it owns.

In the full profile, a method that reads `Role.Viewer` has a
`READS_FIELD` edge to `Role.Viewer` and a `USES_TYPE` edge to `Role`.
A bare `Viewer` can refer to a sibling inside a constant's class body, a
member of the enclosing enum, or an explicit `import static p.Role.Viewer`.
A local binding or field can hide a sibling or imported name. A method
named `Viewer` leaves the constant visible in `return Viewer;`. A parameter
named `Role` hides the type in `Role.Viewer`.

For `case Viewer:` and `case Viewer ->`, the selector's declared enum
type identifies the member even if a local variable has the same name as
the case. The selector can be a typed parameter, a local variable, a field
of the enclosing type (including `this.role`), or `this` in an enum method.
Inside a constant's class body, `switch (this)` still uses the enclosing
enum's case names.
Reader lists can be incomplete for wildcard static imports, inherited
fields, method call selectors, and unresolved or ambiguous types.

Run `entire graph impact --repo . --symbol Viewer` to list readers.
The `enum_member_read_languages` list in `capabilities --json` names the
languages with this full-profile support.

## Java receiver calls

In the full profile, the Rust engine uses the declared type of a Java
enhanced `for` variable inside the loop and of a catch parameter inside its
handler. A multi-catch resolves a call only when all alternatives lead to
the same method. For `steps[i]` on a varargs parameter, lookup uses the
element type. An enhanced `for` with `var` can infer its element type from
an array, a varargs parameter or an explicitly imported or qualified
`java.util.List`, `java.util.Set`, `java.util.Collection` or `java.lang.Iterable`
parameter or local with one type argument.

A type pattern such as `value instanceof Task task` gives `task` its
matched type in the matching branch and in a right-hand operand that
requires the match, such as `&& task.ready()`. A `switch` pattern applies
to its guard and its own arm. After a negated `while`, `for` or `do`
condition, the match holds only if a `break` cannot exit that loop.
A same-named field remains available through `this.task` and outside
the pattern's scope.

A `super` call starts at the declared parent. A direct superinterface
call such as `Handler.super.work()` selects its default method without
dispatching to other implementations. Overload selection on a class
includes inherited abstract interface methods and defaults. A nearer
override hides the matching signature. The engine follows type arguments
in `extends` and `implements` clauses when comparing inherited signatures.
For example, in a class implementing `Handler<String>`, `handle(String)`
overrides `Handler<T>.handle(T)`. A separate `handle(Integer)` remains
an overload.
Types nested in the same top-level declaration can access each other's
private overloads. Outside the declaring package, a subclass can call a
protected instance method through `super` or a receiver typed as that
subclass or one of its subtypes. For example, if `Child` extends `Base`
in another package, a loop variable of type `Base` in `Child` can call
public `send(Object)` even when `Base` also declares protected `send(String)`.
The engine resolves type names in the file that declares them. A string
literal has type `java.lang.String` even if a local class is named `String`.

For overloads, the engine tries fixed arity with widening first, then
boxing or unboxing, then expanded varargs. A `null` literal can match any
reference type, including an array. For example, `put(null)` selects
`put(String)` over `put(Object)`. Unrelated reference types can still
tie. The engine recognizes signed numeric
arguments and common platform supertypes such as `Number` and
`CharSequence`. Reference arrays follow the hierarchy of their component
types. Primitive array components must match exactly. Dimensions on the
type and after each name add up, so `String[] rows[][]` has three
dimensions. A call with no varargs elements still compares the declared
element types.

When an external hierarchy or a type parameter leaves a conversion
unknown, the engine can select a sole remaining overload by elimination.
It leaves the call unresolved if another overload could win in the same
phase or apply in an earlier one. These rules cover only part of Java's
type system. An unresolved tie produces no inferred target. Receiver matches have
`type_inferred` resolution. An unqualified inherited call that already
has a unique same-file target keeps its `exact` resolution.

## Python object fields

A Python class has a `field` symbol for each of these names, one per class
and name:

- a name its body assigns or annotates, at any `if` or `try` depth. This
  covers dataclass, `NamedTuple`, attrs, pydantic and Django fields and enum
  members;
- a name in a literal `__slots__`;
- an attribute that a method gives its own object: `self.x = ...` in
  `__init__`, `__new__` or `__post_init__`, or in another method when those
  do not declare it. Tuple targets, `for`, `with` and annotated attributes
  count. The first parameter is the object, whatever its name.

A method, property or nested class is not a field, nor is a name bound to one
(`alias = method`, `size = property(...)`), a name imported or looped over in
the class body, or an attribute given to another object. The signature is the
name followed by the annotation, if there is one. When a base class in the
same file already declares the name, `self.x = ...` in a subclass is a write
of the base's field; a class body or an annotation declares it again. A
private name (`self.__key`) always belongs to the class whose code it is in, so
a base and a subclass each have their own.

In the full profile, a function or method that reads a field has a
`READS_FIELD` edge to it, and one that assigns, augments (`+=`) or deletes it
has a `WRITES_FIELD` edge. A call on the field's value, as in
`self.items.append(x)`, and an item assignment, as in `self.items[k] = v`,
read the field, as in the other languages. The receiver can be:

- `self`, or `cls` in a class method;
- a class of the repository, imported or not (`Color.RED`);
- a parameter or variable annotated with a class, also as `Account | None`,
  `Optional[Account]` or a quoted name;
- a variable assigned `Account(...)`, or the result of a call whose declared
  return type is a class;
- another field whose class is known, as in `order.account.balance`;
- a name checked with the built-in `isinstance(name, Account)`, provided it
  stays bound to the checked value through the rest of the condition and use;
- the result of `typing.cast(Account, value)` when an import identifies the
  cast, including an alias.

Fields of base classes are found in Python's method resolution order. A
receiver that could have two classes, is given a value of unknown type or has
no known class gives no edge. If the number of assignments exceeds the
inference limit, an unannotated field has no inferred class. A class-level
value whose class is a descriptor
(it defines `__get__`, or an unannotated one `__set_name__` or `bind`) is not
followed through an instance: `book.author` links to the field, while
`book.author.name` says nothing about the class `author` was built from. The
same holds for the value of an enum member, for an attribute that the same
function assigns on another object, and for a type parameter (`def f[T](x:
T)`). These are not followed either: elements of a list or
other container, results of functions without a return annotation, constructor
keywords (`Account(balance=1)`), `getattr` and `setattr`, and code at module
level outside a function. When a base class in another file already has the
name, as a field or a property, the attribute that `self.x = ...` declares in
the subclass keeps its own symbol, while accesses lead to the base's field,
or nowhere for a property.

`query` does not rank Python fields. It finds and orders the code around them
as it would without them, so that one-line attributes do not take the place of
the functions that use them. `def`, `neighbors` and `impact` answer for a field
by name, and `diff` and `commit` list it: a changed value in a class body is a
change of the field, not of the class.

`neighbors` follows calls by default. Pass `--relation
READS_FIELD,WRITES_FIELD` to list the code that reads or changes a field.

## Rattle contracts and proofs

The Rust engine parses `.rt` with an extension of its pinned Rust grammar.
Rust declarations and ordinary calls use the Rust extractor and resolver.
A `logic l` predicate has kind `logic`. Ghost members, fields, parameters
and names imported by a ghost block have kind `ghost`.

The fast and full profiles distinguish three relations in embedded AnTT.

| Relation | Source and target |
| --- | --- |
| `X-ENTIRE:CONTRACT_REFERENCE` | The enclosing function refers to a definition in a contract such as `requires` or `ensures`. |
| `X-ENTIRE:PROOF_REFERENCE` | A function names a definition in a `prove!` expression. |
| `X-ENTIRE:GHOST_USE` | A ghost declaration uses a definition, or a specification names a ghost binding. |

Use `neighbors --relation X-ENTIRE:GHOST_USE` for ghost uses. A contract or
proof referring to a ghost binding also keeps its contract or proof edge.
`impact` groups incoming references under Contracts, Proofs and Ghost uses.
Ordinary `CALLS` excludes the embedded terms. Resolution is lexical within
a file. Ambiguous names and unbound external definitions remain unresolved.
The engine does not expand macros, check proofs or index standalone `.antt`
files.

## Rust calls on a value built in the same expression

In the full profile, a Rust method call whose receiver is a struct literal or
an associated function's result, such as `Foo {}.bar()`, `Foo::new().bar()`
or `Item::make().only_item()`, links to the method of the receiver's type.
`Self` names the type of the enclosing `impl`, and parentheses and references
around the receiver (`(&Baz::new()).bar()`) are seen through. A type
written `r#Foo` is the type `Foo`; a raw method or function name such as
`r#type` is matched as declared.

A type written as a path resolves through the whole path from the scope where
it is written: the inline modules and blocks of the file, `self::`, `super::`,
`crate::` and the `use` declarations in scope, aliases included
(`use m::Gear as Cog`). A type declared in a block shadows one of the same
name outside it. A path into another file of the crate names a module as the
Rust import resolver places files, from the crate's `Cargo.toml` (`src/a/b.rs`
or `src/a/b/mod.rs` is the module `a::b`, a `[lib] path` moves the root, and
`tests/`, `examples/`, `benches/` and `src/bin/` files are crates of their
own). A path whose first segment names a package of this repository, by its
`[package] name` with `-` read as `_` or by its `[lib] name`, resolves inside
that crate the same way, as `use other_crate::Widget;` or
`::other_crate::Widget::new()`. When no type of that name is declared at that
module, as for a re-export, the call links only if the repository declares
one Rust type of that name outside the file (inside the named crate, for a
path into another package). A name brought in by a glob
import from another file must be declared at that module. Beside glob imports
of crates no package of the repository is, as in a test module with
`use super::*;` and another crate's prelude, the one glob import of the
repository that supplies the name names the type; of several glob imports of
the repository, the one whose module declares or re-exports the name does. A type from a crate
no package of the repository is, or one that two packages are named, a
prelude name such as `Vec`, a name no declaration or import in scope
provides, a type parameter, a type alias or a name declared twice (as under
`#[cfg]`) gives no edge, and so does any path for which more than one type
remains possible.

For the type of the value a call is made on, the syntax tree gives one of
three answers, and both the chained form (`Foo::make().bar()`) and the
let-bound form (`let x = Foo::make(); x.bar()`) act on it alike:

- **Known**: a repository type. The call links to that type's method.
- **Outside**: certainly no repository type. The call gets no edge. This is
  the answer for a path into a crate no package of the repository is (as
  `othercrate::Widget::new()`, though the repository declares a `Widget`),
  a type parameter, a declared `Result` or `Option` that is not unwrapped,
  and a function with no return type, a unit, primitive, tuple, array,
  slice, raw pointer, function or never return type, or an `async fn`.
- **Unknown**: anything else the tree cannot decide. The call is resolved as
  it was before the tree read it, by the receiver's name, so it keeps or
  lacks the edge it had then.

An associated call's result has the type its declaration names, resolved
where the function is declared, so the type may be imported there and not at
the call. Type arguments are dropped (`Wrapper` for `-> Wrapper<Item>`). A
reference, `Box<T>`, `Rc<T>`, `Arc<T>` and `Pin<P>` are seen through, nested
too (`-> Arc<Self>` and `-> Pin<Box<Self>>` are `Self`), because a method call
dereferences them. `Self::Output` is the type the enclosing `impl` declares
for `Output`. A declared `Result<T, E>` or `Option<T>`, as the prelude's or
under a path or alias of that name in another crate such as `io::Result<T>`,
has the type `T` once `?`, `.unwrap()`
or `.expect(..)` unwraps it (`Foo::open()?.bar()`,
`let x = Foo::open().unwrap();`). `impl Trait` and `dyn Trait` are the trait,
as described [below](#rust-calls-through-traits). The answer is Unknown for a
type alias, any other generic type of another crate such as
`Vec<Self>` or `Cow<Foo>` (it may dereference to a repository type), a
`Result`, `Option`, `Box`, `Rc`, `Arc` or `Pin` that the scope may resolve to
a type or alias of the repository rather than the prelude or another crate
(a declaration, an import or a glob import of the repository that supplies
the name, also a repository alias of the standard `Result`), an
associated type the `impl` does not declare, a function the type does not
declare (such as a derived `default()`), a crate that two packages of the
repository are named, a prelude name, a name declared twice (as under
`#[cfg]`), a name two glob imports may supply and one a glob the module
cannot follow may supply. `extern crate a as b;` makes `b::` a path into `a`.
A method a `Box`, `Rc`, `Arc` or `Pin` answers itself, such as `clone` on a
function returning `Arc<Self>`, is Unknown, in the chained form and on a value
bound with `let` alike, and is resolved as before; other methods on that
value stay Known, whether it is bound directly (`let x = Held::shared();`) or
through `&` or parentheses (`let x = &Held::shared();`). `Self` in a trait is
the type that implements it, and in a function item nested in a body names nothing. A call inside a nested function
item is attributed to that item only, not to the function around it.

Inside a macro invocation, the tree reads call chains only in the arguments
of the standard macros that evaluate them as expressions: the printing and
formatting family (`print!`, `println!`, `eprint!`, `eprintln!`, `format!`,
`format_args!`, `write!`, `writeln!`), the assertion family (`assert!`,
`assert_eq!`, `assert_ne!` and their `debug_` forms), `dbg!`, `vec!`, the
scrutinee and the guard of `matches!`, the messages of `panic!`, `todo!`,
`unimplemented!` and `unreachable!`, and `try!`. A bare name counts unless
the file defines or imports a macro of that name or a `macro_rules!` macro
anywhere in the repository declares it; a path through `std`, `core` or
`alloc` (`std::println!`) counts unless the file declares a module or import
of that name, and `::std::` always counts. The tokens of the standard macros
that do not evaluate them (`stringify!`, `concat!`, `env!`, `include!` and
the like), under the same conditions, of a `macro_rules!` body and of
attributes give no call-chain edge. The tokens of any other macro, a
`macro_rules!` macro of the repository, a macro of another crate or a name the
repository defines nowhere, are not known to be expressions: calls in them are
resolved as before the tree read them. Call chains outside every macro are
read as before.

## Rust calls through traits

In the full profile, a Rust method call on a value known only by a trait of
the repository links to the trait's method and to the methods that implement
it. The value can be a `&dyn Tr`, `Box<dyn Tr>`, `Arc<dyn Tr + Send>` or `impl
Tr`, or have a type parameter bounded by `T: Tr` or in a `where` clause. It
can be a parameter, `self` inside the trait, a `let` with a written type, a
field, an element of a `Vec` or slice, an unwrapped `Option`, or the result of
a call whose return type is written. `T::make()` and `Tr::load(x)` link the
same way. The latter links only to the implementation of `x` when its type is
known and the function takes `Self` first. Written `Tr::<A>::load(x)`, it links
only to those for `A`.
`Tr::load` and `Type::load` name their target, so that relation is `exact` or
`import_resolved` and a test that makes the call gets a `TESTS` relation.
The trait's method keeps the confidence of the receiver (0.77 to 0.9); each
implementation has 0.7. As for interfaces of other languages, a method with
more than eight implementations links to the trait's method alone, and
`impact` on an implementation still reports those callers as `through base`.

A call on a known type links to one method: its inherent method, else the one
of the trait it implements, else the trait's default method, marked
`(inherited from a base type)`. When several traits, or one generic trait
implemented for several arguments, give the type a method of that name, the
call is resolved as before. So is one where Rust tries the trait's method
first, such as its `&self` before the type's own `&mut self`. An associated
function without `self` is no method and does not hide the trait's. When a
type declares one method for several type arguments, as in `impl Store<u8>` and
`impl Store<u16>`, the arguments of the value pick it, and a value whose
arguments are not told gives no edge.

With several bounds, exactly one local trait among them and their supertraits
must declare the method. For `x.f()`, only methods with a receiver qualify.
If a required local trait has no implementations, the call can still reach
the declaration. Only types that implement every bound qualify. When both
type arguments are plain names, `&dyn Handler<A>` excludes
`impl Handler<B> for Y`. If a bound requires both specializations and the
method takes the trait parameter directly after `self`, a first argument
with a known type can select one. The receiver must still implement both.
For `trait Child<T>: Handler<T>`, a `dyn Child<A>` uses
`Handler<A>`. An inherent method on `dyn Tr + Send` belongs only to objects
with that set of bounds.

A bound or supertrait of another crate may supply the method instead. The
common standard traits block only the names they supply, such as `clone` beside
`Clone` and `fmt` beside `Debug`. Any other trait blocks the names of common
standard methods, such as `next` or `len`. Neither blocks a call on `self` in
the trait that declares the method. A bound on a trait of another crate alone
gives no edge.

`Box`, `Rc`, `Arc` and `Pin` are read through to the type they hold, unless an
`impl` for the pointer, such as `impl Tr for Arc<Foo>` or `impl<T: Tr> Tr for
Arc<T>`, gives the method. Rust takes that one first, also where a trait bound
or `dyn` is all that is known of the value: `impl<T: Tr> Tr for Arc<T>` leaves
out `Arc<dyn Tr>`, and one with `T: Tr + ?Sized` takes it. Only a bound on
the wrapped parameter counts, whether inline or in a `where` clause.
Graph treats references like the values they point to. With such an `impl`,
an explicit dereference like `(*x).go()` gives no edge for a struct or an
enum and the edges of the bound otherwise.

An `impl` belongs to the type its path names, through `use`, glob imports and
re-exports of types and modules, so a type of the same name elsewhere neither
takes its methods nor hides its calls on `self`. A glob import does not follow
another module's private `use`.

A function links to each block-local function it calls or passes as an
argument, including siblings in the same block. Calls in a nested function
belong to that function alone. A variable, parameter, pattern, constant or
`use` that hides the inner function at the call site prevents a link to it.
Outside the block, the name can refer to an enclosing declaration. Graph
cannot tell when a glob import in a block hides a function.

Graph does not read associated types (`T::Item`), traits and implementations
that a macro writes, or a blanket `impl<T: X> Tr for T` as an implementation of
`Tr` for a particular type. A method in an `impl` or `impl` body that an item
macro wraps, such as `cfg_x! { impl Foo { .. } }`, is found by its type.
Closure parameters count only with a written type. A name that the tokens of a
macro such as `assert!` bind anywhere gives no edge in that macro. A macro that
rebinds a name given to it, such as `rebind!(x)`, is not seen.

Three limits keep the work bounded, and a call past one of them gives no edge
and no warning: 256 traits followed from the bounds of one call, 64 modules
followed for one name, and 256 parts in one type with its arguments.

## Elixir local calls and recursion

The [direct recursion rules](semantic-provider-requirements.md#relations)
exclude methods from the self-edge check. The full profile records Elixir
module functions as methods. Here that label describes module membership
and does not imply inheritance or overrides.

The Elixir resolver records no local binding that proves a bare call with
the caller's name targets the caller itself. The ordinary call scan skips
that name because it also occurs in the declaration. The arity checks for
module-qualified calls do not apply to bare calls.

In the
[Elixir recursion fixture](../internal/corpus/testdata/cases/elixir-recursion.fixture),
`run/1` gets an exact `CALLS` edge to `down/1`. The recursive call
`down(n - 1)` inside `down/1` gets no self-edge. The scan also misses the
ordinary call `scale(n, 2)` from `scale/1` to `scale/2`.

A call through a variable has distinct syntax. In
`def invoke(invoke), do: invoke.(:ok)`, the dot calls the function held in
the parameter. The resolver does not track its value.

## Overrides and interface calls

In the full profile, a method that redefines a method of a supertype gets an
`OVERRIDES` edge to the nearest declaration up the hierarchy, even when an
intermediate class does not redeclare it (confidence 0.8, against 0.85 for a
direct supertype). A call through a receiver typed as an interface links to
the interface method and also, at confidence 0.7 or less, to each implementing
method. This applies in Java, Kotlin, C# and Python, where a class based on
`Protocol`, `ABC` or `metaclass=ABCMeta` counts as an interface, and in
TypeScript, which records no method for an interface member, so the call links
only to the implementations. Go already did this. Above eight implementations
no implementation edge is emitted. A call through a concrete base class links
only to the base method. In Java and Kotlin, a call on a class that inherits an
interface default method links to that method when exactly one supertype
supplies it.

In the full profile, Go resolves method calls on the second variable of a
`range` over a slice, array or map and on the single variable of a channel
`range`. Indexing a collection or receiving from a channel also gives the
declared element type. This includes named collections, variadic arguments
and pointers to arrays. An index or map key alone supplies no element type.
A map lookup or channel receive yields a nonaddressable value. A method
declared on `*Item` therefore works directly on a `*Item` element. For an
`Item` element, storing the value in a variable makes it addressable.
When a method returns a collection of a receiver type parameter, the
resolver uses the explicit argument on the root receiver when known.
An unknown argument supplies no target.

## C# calls on locals and loop variables

In the full profile, an explicit `foreach` type supplies the receiver type.
Iteration variables are in scope only in the loop body. For example, in
`foreach (Order item in item.Load()) item.Run();`, the collection reads
the enclosing `item` and the body calls `Order.Run`. The same scope applies
to each variable in a deconstruction. An element with an unknown type
hides a field of the same name without supplying a call target.

For `var`, the graph reads the element type of an array or a known generic
collection such as `List<Order>`. A repository declaration of `List<T>`
blocks that inference because its enumerator can yield a different type.

A straight-line assignment in the declaring block takes effect after its
right-hand side. For example, after `Base x = new Base(); x = new Fast();`,
`x.Run()` uses `Fast`. Earlier calls keep their earlier receiver. Conflicting
conditional writes fall back to the declared type. Inside a loop this
includes values from earlier iterations, except for locals declared anew
on each pass. Tuple writes take effect after the right-hand side and
`ref` or `out` writes after all arguments have been evaluated.

Declaring a lambda, anonymous method or local function, or copying it
to another local, leaves the outer receiver unchanged. Calls through
either local apply captured writes after argument evaluation. A callback
stored in a field, property, event or collection may run at any later
point. If a captured value can change before or between calls, the
receiver falls back to its declared type. A nested callback sees the
receiver at each invocation, including assignments in its caller. A
straight-line assignment replaces the earlier value, but a stored writer
can still change it. Delegate copies can reach the next loop iteration
unless replaced or declared anew. A jump can skip a replacement. Testing
a delegate for equality or null leaves the receiver unchanged. When a
standalone call has one known target and that callback writes the local
on every return path, the caller sees the new value. For an unawaited
call, only writes before the first possible suspension are guaranteed.
A known completed task can continue immediately. `CompletedTask` and
`FromResult` provide that guarantee only when their owner resolves to
`System.Threading.Tasks.Task` or `System.Threading.Tasks.ValueTask`.
Local and global aliases participate in that lookup. An unknown task can
either complete immediately or resume later, including after a reassignment.
A direct await includes the callback's completion through `ConfigureAwait`
and `AsTask`. Parentheses and postfix `!` preserve a constructed receiver.
Calling an iterator and discarding the result leaves the receiver unchanged.
Locals created inside a callback start fresh on each call.

For `var x = (Job)value;`, the cast supplies the local's static type,
`Job`. Parentheses and postfix `!` preserve that type. In a nested cast
the outer cast determines the type. An explicit declaration such as
`Job x = (Special)value;` keeps its declared type. A cast alone does
not establish which override runs at runtime. The graph uses the static
type for member lookup and leaves the call unlinked when the type cannot
be resolved, even if a field has the same name as the local. For an
interface cast, the interface method is the primary target. Implementing
methods can also appear as lower-confidence candidates.

For `var r = create();`, methods on the enclosing type in the same file
that accept the argument count must agree on the return type. A local
that hides the method blocks this inference. An unknown local still
hides a field of the same name.
Top-level locals stay within the file's top-level statements.

For `var b = new Builder().Step.Add(1);`, the graph follows the field and
method on their respective owners. It keeps `Builder` only if the chain
returns that type. An unrelated `Add` cannot supply the return type.

Lookup distinguishes `Policy` from `Policy<T>`, including inherited members.
When only one overload accepts the number of arguments at a call site, the
graph selects it. Optional parameters and `params` arrays count toward the
accepted range. For interface dispatch the implementation must match
the selected declaration's parameter count, including omitted arguments
with defaults. Ties fall back to the first overload. This rule does not
compare argument types.

## C# calls without a receiver

For a plain invocation such as `Fetch()`, the fast and full profiles check
that a candidate method belongs to the caller’s class, an enclosing class,
or a base of either. They consider all parts of a partial type together.
A closer unrelated method cannot hide a reachable method in the same file.
When every local match is unrelated, the full profile can replace that
match with one reachable method in another file. A competing declaration
or an unreadable candidate prevents replacement. If the original lookup
found no match, the result stays empty in both profiles.
Namesakes still count toward ambiguity, so this check never raises confidence.

The check needs a clean syntax tree, a recorded owner and a complete base
chain. It reads the type in `class Child(int x) : Base(x)` from the syntax
tree. It recognizes a limited set of .NET framework bases by namespace,
type name and arity. A missing declaration alone does not identify an
external base. When a base is unclear, a line comment interrupts the header, or
Razor or XAML could supply another part, the original match stays. Static
imports, including global directives and project-wide imports from a
project file, `Directory.Build.props` or `Directory.Build.targets`, can also
preserve a match. Explicit MSBuild imports, computed aliases and nested
using metadata leave the caller unjudged. The engine never evaluates the
build. Calls with receivers or explicit type arguments, constructors and
attributes keep their previous behavior.

## F# local bindings and recursion

In F#, `let rec` makes a function visible in its own body. A local binding
can still hide it. In the
[F# recursion fixture](../internal/corpus/testdata/cases/fsharp-recursion.fixture),
`down (n - 1)` calls the enclosing function, but `rebound n` calls the local
value introduced by `let rebound = id`.

The full profile filters some shadowed names. For calls written as
`down n`, the scanner collects parameters and local value names across the
block. In `apply`, the parameter `down` hides the module function. In
`viaLocal`, the local value `let down = id` hides it. Neither caller gets
an edge to the module function. The scanner does not record which
binding is visible at each use, so it cannot prove a same-name call targets
the caller. The F# resolver skips the caller's name and excludes the
caller itself from its targets.

As a result, `start` gets an exact `CALLS` edge to `down`, but `down` gets
no self-edge. The [direct recursion rules](semantic-provider-requirements.md#relations)
also exclude methods. The call to `this.Count(n - 1)` inside `Counter.Count`
gets no self-edge either.

## Astro and Svelte

The [Rust engine](rust-engine.md) parses Astro's leading `---` front matter as TypeScript and
Svelte's top-level instance and module scripts as JavaScript or TypeScript
(`lang="ts"`). Svelte instance scripts can use module imports and shadow
them locally. Nested browser scripts and data blocks such as JSON-LD are
skipped. Symbols and calls retain the component path and source lines.
A template tag bound to an imported component produces a `CALLS` edge with
the same resolution and evidence rules as JSX. Use the explicit `.astro` or
`.svelte` extension when importing a component. Astro component tags inside
expressions also count as renders. Other template expressions, style blocks
and browser-side script tags in Astro are outside this analysis.

## Shell scripts

In Bash and Zsh, `source` and `.` create an `IMPORTS` edge to a script in
the same language. A literal path resolves beside the calling script first,
then from the repository root. For example, after `source ./lib.zsh` or
`. "./lib.zsh"`, a call to a function defined in that file resolves through
the import. Both edges have resolution `import_resolved` and confidence
`0.9`. This also works in an extensionless script with a Zsh shebang.
Calls to functions defined in the same file have resolution `exact` and
confidence `0.92` whether or not the script sources another file.

In Zsh, after `here=$(dirname "$0")`, both `source "$here/sub"/lib.zsh`
and `. "$here/sub/lib.zsh"` use the library in `sub`. The assignment must
reach the command. A function can use a directory captured at the top
level. Inside a function, Zsh sets `$0` to the function name by default,
so evaluating `dirname "$0"` there cannot establish the script directory.
The same applies when the script has already reassigned `$0`. A directory
captured before that write remains usable. Assigning `here` after the
source command or using `$BASH_SOURCE` cannot establish the directory.

Zsh records the file import in `( . ./lib.zsh; helper )` and resolves
`helper` inside the subshell. The imported function goes out of scope
when the subshell exits. This also applies to command and process
substitutions. In `source <(emit)` the generated input has no static
filename. Quoting the same characters, as in `source '<(emit)'`, names
a literal file.

For missing or dynamic source paths the shells intentionally differ.
Zsh suppresses name-only matches for commands in the affected scope.
Local definitions and resolved imports can still identify the target.
A missing literal path can still appear as an external import. Bash
keeps its generic command lookup, which can produce a `name_only`
match in the full profile.

In Bash, a command that names a script file (`./b.sh`, `bash b.sh`) is a
`CALLS` edge from the caller to that file.

A path built from the script's own directory resolves beside the script and
nowhere else: `"$(dirname "$0")/b.sh"`, or `"$here/b.sh"` and
`"${SCRIPT_DIR}/b.sh"` after `here=$(dirname "$0")` or
`SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"`. This holds for
commands, `source` and `.`, and interpreter arguments. The edge's evidence
shows the path as the script spells it. A path to a file that does not exist
there gives no edge. The engine gives such an edge only when the file alone
shows the path holds the directory, and none when it cannot tell:

- No path in a file has such an edge when the file anywhere runs `eval` or,
  in this shell, a command whose name is computed (a name with a literal `/`,
  such as `"$here/b.sh"`, runs a file and is not computed unless an unquoted
  expansion comes first, as in `$here/b.sh`, which may split; `exec`, `env`,
  `nohup`, `sudo` and `xargs` run another process), assigns `CDPATH` or
  `BASH_ARGV0` (a prefix such as `CDPATH= cd` is fine), sources a here-document
  or a here-string, writes a variable whose name it computes (also through a computed
  option of `printf` or `wait` followed by more words) or a destination
  with a subscript (`printf -v 'arr[i]'`), uses a nameref or an integer variable (`declare -i`), sets
  `trap` code that is computed or does not parse, defines an `alias` or a
  function named `dirname`, `pwd` or `cd`, or runs `bind`, `complete`,
  `compgen` or `mapfile -C`. `command -v`, `command -V`, `type`, `hash` and `which` only look
  a name up. An unquoted path such as `bash $here/b.sh` gives no edge: it
  splits on a space in the directory or on any `IFS`; so does a bare
  `dirname $0` or `cd $(dirname "$0")`.
- A variable holds the directory only when every mention of its name in the
  file is an assignment of the directory or a read. Any other assignment,
  `unset`, a name in arithmetic (`(( ))`, `$(( ))`, `let`, a subscript,
  `${x:off:len}`, `[[ a -lt b ]]`), a name argument of a builtin that takes
  variable names (`read`, `printf -v`, `getopts`, `mapfile`, `wait -p`,
  `declare` and the like), and a `readonly here` or `declare -r here`
  without a value count as writes. A bare word argument of any other
  command is no mention: `echo here` changes nothing. A name the shell
  assigns itself (`REPLY`, `OPTARG`, `PWD`, `BASH_*`, ...) never holds it.
- The assignment reaches the read: earlier at the top level, or earlier in
  the read's own function. One in a child shell (a subshell, a pipeline
  stage, a command substitution or a background job) is a write; a `local`
  one stays in its function, where a `local here` without a value hides the
  directory from every other function; one in a branch of `if`, `case`,
  `&&` or `||`, or in a loop, reaches only that branch; a prefix such as
  `here=... cmd` sets nothing.
- A function body may run at any point from its definition on, whether and
  wherever it is called; literal `trap` code may run at any point from its
  `trap` on. Code for `EXIT` alone that is computed runs after every
  top-level path, so it changes no earlier top-level read:
  `trap "rm -f $tmp" EXIT` keeps the edge, but a path in a function, which
  it may call, gets none.
- `$(dirname "$0")` is relative to the working directory where it runs. A
  form evaluated after a `cd`, `pushd` or `popd` that may have run, in a
  child shell or not, or later in a loop around it, gives no edge; an
  absolute value (`$(cd "$(dirname "$0")" && pwd)`) assigned before any move
  keeps its directory, and a relative one holds only for reads before any
  move.
- A path after a `source` or `.` holds the directory only when the file
  resolves to a shell script in the repository that, with the files it
  sources in turn, leaves alone the variable and, for a relative directory,
  the working directory, and defines no `dirname`, `pwd` or `cd`. In a file
  that is itself sourced, `$0` names the script that sourced it, so
  `BASH_SOURCE` is the exact form there.

`python`, `python2`, `python3`, `node`, `nodejs`, `ruby`, `bash` and `sh`
followed by a script path as their first argument are a `CALLS` edge to that
file when it exists in the interpreter's language (Python, JavaScript, Ruby
or Bash). An option before the path, as in `python3 -u tool.py`, gives no
edge. A function or alias of the command's name anywhere in the script or in
a file it sources may run instead: `python3() { ...; }` and `python3 tool.py`
give no edge to the file, in either order, and the same holds for `bash`,
`sh`, `source` and `.`.

### CI workflow steps

A GitHub Actions workflow job whose step runs a repository script by a
literal path in its `run:` text has a `CALLS` edge from the job to that file,
resolution `exact`, with `github_actions_run` evidence on the line of the
command. The text is parsed as Bash and read like a Bash file: a script run
directly by a path with a `/` (`./scripts/build.sh`), or as the first
argument of `bash`, `sh`, `python`, `node` or `ruby` (`bash scripts/lint.sh`,
`python tools/report.py`), on any line of a literal `run: |` block. The path
resolves from the repository root, or under a literal `working-directory` of
the step, of the job's `defaults: run:` or of the workflow's, and the file
must exist there (in the interpreter's language, if one runs it). A step
with no `shell` set links only on a literal `ubuntu-` or `macos-` runner
label (a self-hosted or custom label, a Windows runner, a matrix or an
expression gives none), and no step of a job whose checkout sets `path:` or
`repository:` links. A path
built from a variable, a `${{ }}` expression, a command substitution or a
glob gives no edge, nor does a path in a comment, a here-document or an
argument of another command (`echo ./scripts/x.sh`), nor a bare name such as
`build.sh`, which the shell looks up on the search path. A step gives none
when its working directory is computed, when its `shell` is not `bash` or
`sh`, when its text is folded (`>`) or quoted with escapes, does not parse,
runs code the engine does not follow (`eval`, a computed command name), or
changes its own context anywhere in its text: it changes directory (`cd`,
`pushd`, `popd`), sources a file (`source`, `.`), assigns `PATH`, `PWD` or
`CDPATH`, or defines a function or an alias; each is read after `builtin`,
`command` and `time` are unwrapped.
Then the whole step gives no script edge, whatever the order of its lines;
shell options (`set -e`) do not count.

## Verilog and SystemVerilog

The default Rust engine advertises `optional_local_only_features.rust_verilog`
in `capabilities --json` and includes both languages in its semantic tier and
relation matrix. The legacy Go engine omits this flag and both languages.

Files ending in `.sv` or `.svh` select SystemVerilog and `.vh` selects Verilog.
The shared `.v` extension retains the V inventory unless the source contains
HDL syntax such as a module header with a port list or semicolon. The legacy
Go engine inventories `.v` files as V.

The structural parser recognizes modules, interfaces, packages, classes,
functions and tasks. `symbols` lists ports and named instances under their
enclosing module or interface. Port signatures include the declared direction,
including when several names share one declaration or the direction appears
in the module body. Verilog permits `ref` as a port name. SystemVerilog
uses it as a direction. Named non-ANSI ports such as `.A(a)`, `.P(a[0])`
and `.Low(a[3:0])` keep their external names and the direction declared
for `a`. A concatenation has no single signal to supply that direction.

In fast and full profiles, `CONSTRUCTS` links a module to the module or
interface it instantiates. For `adder32 u_add (...);` inside `top`, the
instance is `top.u_add` and `impact --symbol adder32` lists `top`.
An instance uses the nearest visible module declaration. If `Outer` defines
a nested `Leaf`, its `Leaf child()` resolves to `Outer.Leaf`. A module
outside `Outer` can still instantiate a global `Leaf`.

SystemVerilog properties and sequences retain calls in their expressions.
For example, `not valid()` in a property calls the local function `valid`,
while `not inv(y, x);` in the module declares a gate instance named `inv`.

In the full profile, a SystemVerilog port declared as `data_bus source` or
`data_bus.sink source` has a `USES_TYPE` edge to the `data_bus` interface.
Port attributes do not change the binding. A direction keyword marks a
data port. Type parameters, typedefs and visible classes, including those
imported through a package wildcard, shadow a same-named interface. An
explicit import also shadows that name. A non-ANSI port uses the types
visible at its body declaration. A declaration can follow a completed
block, task, function or nested module, including a closing label.
Local declarations inside the block leave the outer port pending.
Missing or ambiguous definitions leave the member visible without a binding.

`IMPORTS` links includes to repository files and package imports to packages.
`CALLS` covers functions and tasks, including package-qualified calls.
`EXTENDS` links a class to its base.
The parser checks declaration boundaries and delimiters without expanding
macros, evaluating parameters or elaborating generate blocks.

## Apex

The default Rust engine recognizes Salesforce Apex in `.cls` and `.trigger`
files. A `.cls` file must start with an Apex class, interface or enum
declaration after comments, annotations and modifiers. This skips LaTeX and
Visual Basic class files in mixed repositories. The legacy Go engine does
not support Apex.

The structural parser indexes classes, interfaces, enums, methods, properties
and triggers. The fast and full profiles follow direct calls, static class
calls and calls on explicitly typed receivers across files. Full analysis
also follows inheritance and interface implementation, including qualified
nested types. Apex has no import declarations. The resolver narrows
overloaded calls by argument count and leaves ambiguous calls unresolved.

In the full profile, a trigger uses `USES_TYPE` to point to its Salesforce object
(for example, `external:type:Account`) and `CALLS` for resolved handlers.
SOQL and metadata XML are outside the Apex analysis.

## Rust tests

Rust tests often live in the file they test. In the full and fast profiles,
the Rust engine finds items under `#[cfg(test)]` or `#[cfg(all(test, ...))]`, and the
module or block an inner `#![cfg(test)]` sits in (the whole file when it sits at
the root). Every function declared in those items is test
code, whatever it calls, and gets one `TESTS` edge to its own file. The edge's
first evidence item spans the test item and has kind `test_scope` when the
function carries a test attribute (`#[test]`, a runner's `#[tokio::test]`-style
attribute, `#[rstest]` or `#[test_case]`), and `test_support` otherwise, as for
a setup helper. Each resolved call from a test to code outside those items
also gets a `TESTS` edge with `test_scope` evidence; name-only calls do not,
and helpers get none. `neighbors`, `impact` and `risk` use the evidence to
treat the function as test code: a test reached only through a helper is a
test caller, and the helper is listed as a test helper, not a test to run.
The fast profile keeps these test-scope `TESTS` edges, each with only its
first evidence item, and emits no other `TESTS` edge or evidence, so its
callers, tests and `--exclude-tests` match the full profile's for the calls it
resolves. Its header still lists `TESTS` among the skipped families, because
the family itself is not computed. The syntax-only profile resolves no calls
and emits no `TESTS` edges. In every profile, files named `tests.rs`,
`test.rs`, `*_tests.rs` or `*_test.rs` are tests by path.

## Markdown sections

The default Rust engine provides semantic Markdown coverage. Check
`optional_local_only_features.rust_markdown_section_identities` in
`capabilities --json` before comparing section IDs across engines.
Store this flag with the snapshot identity revision. Rebuild stored section
references when either value changes. The revision is shared by both engines
and cannot by itself detect a switch between their heading rules.
The Go inventory emits ASCII heading names with one-line spans. The Rust
engine retains Unicode and dots, follows CommonMark fence boundaries,
and includes the full section and nested headings in each span. These
differences can change Markdown `compound-v1` IDs, body hashes and `def`
output for the same source. Rust also accepts `.mdx` and Quarto's `.qmd`
alongside `.md` and `.markdown`.

The full profile emits `X-ENTIRE:REFERENCES` from
the innermost section to a linked heading or, for a link without a fragment,
the first heading in the destination. An inline code span must match exactly
one code symbol by name or qualified name. External links, unknown anchors
and ambiguous names produce no edge. MDX support covers Markdown syntax only.

To find sections that mention a function, run
`entire graph neighbors --repo . --profile full --symbol LedgerAdd --direction in --relation X-ENTIRE:REFERENCES`.
Use `entire graph def --repo . --file guide.md Ledger` to read a section.

## PowerShell

The [Rust engine](rust-engine.md) recognizes `.ps1`, `.psm1` and `.psd1`
files by default. The Go fallback skips these files.

The Rust engine indexes functions (including filters), classes, methods
and enums. A scope modifier (`script:`, `global:`, `local:` or
`private:`, in any case) is not part of a function's name:
`function script:Write-Log` is indexed as `Write-Log`, the signature keeps
the modifier as written, and a call such as `script:Write-Log` resolves
to it. The modifier still decides where the function is visible. On a
call, `script:` and `global:` look the name up at file scope (`global:`
only finds a function declared `global:`), and `local:` and `private:`
look only in the current scope.
Drive-qualified names such as `function:` keep their written name.

The fast and full profiles record `Import-Module ./Rates.psm1`, a leading
`using module ./Rates.psm1` directive and dot-sourcing (`. ./helpers.ps1`)
as `IMPORTS` edges to repository files. A call to a visible function in
an imported file gets a `CALLS` edge with `import_resolved` resolution.
If a literal module name or path has no unique repository target, Graph
records a `name_only` import without binding any calls to that module.
Bare names share a lowercase ID such as `external:import:absentrates`.
For a relative path, the ID uses the same base as file lookup. For example,
in `a/run.ps1`, both `using module ./Util.psm1` and
`Import-Module "$PSScriptRoot/Util.psm1"` refer to
`external:import:./a/util.psm1` when the file is missing.
`Import-Module ./Util.psm1` refers to `external:import:./util.psm1` at the
repository root. The full profile keeps the original spelling in the
import evidence.

Relative paths in `using module` use the declaring script's directory.
Use `./Rates.psm1` or `.\Rates.psd1` to select a file beside the script.
A bare specifier such as `Rates` or `Rates.psm1` names a module. Graph
looks up the whole name, including any suffix, and requires a unique
module location in the repository.

For example, `Import-Module Contoso.Tools` and `using module Contoso.Tools`
look up a module by name. Graph uses the repository index for this lookup.
At runtime the module must be discoverable on the module search path.
With only a sibling `Contoso.Tools.psm1`, the relative path `./Contoso.Tools`
produces a `name_only` import and no call to the sibling's functions.
Use `./Contoso.Tools.psm1` to select the file. If `./Contoso.Tools` is a
directory, both commands look inside it first.

Only `Import-Module` infers an extension for a relative path, and only
when the final component has no dot. For example, `Import-Module ./v1.2/Rates`
can load `v1.2/Rates.psm1`. The corresponding `using module` directive
requires the filename or a module directory.

Both `using module` and `Import-Module` honor an explicit filename.
If `./Rates.psm1` is missing, `Rates.psm1.psm1` cannot supply its functions.
A directory path such as `./Rates/` selects `Rates/Rates.psd1` or
`Rates/Rates.psm1`, even when `Rates.psm1` sits beside the directory.
Any indexed file under `Rates/` identifies the directory, including
`Rates/Readme.md`. In that case `Import-Module ./Rates` also looks inside
the directory and stays unbound if neither module file exists there.
In a double-quoted path, a backtick before a dollar sign makes it literal.
For example, ``"./One`$Coin.psm1"`` selects the same file as `'./One$Coin.psm1'`.

For `Import-Module` and dot-sourcing, Graph assumes the working directory
is the repository root, even inside a dot-sourced script. In those two
forms, `$PSScriptRoot` uses the directory of the script containing the
reference. Graph skips variable expressions in `using module` and does
not model runtime directory changes.

For a manifest import, the import edge targets the `.psd1` file. Graph
follows a literal `RootModule` or `ModuleToProcess` to find functions.
Without either key, Graph records the import without inferring a script.
It follows top-level dot-sources transitively and applies static
`Export-ModuleMember -Function` and `FunctionsToExport` restrictions to
module imports. Dot-sourced scripts share their caller's scope. Lookup
walks enclosing functions before file scope and compares command names
case-insensitively. The call operator `&` and dot-sourcing `.` call a
literal command name: a bare name, or a quoted string with no variable,
subexpression or escape, with its quotes removed before a scope modifier
is read. A name with `/` or `\`, or one ending in `.ps1` or `.psm1`, is a
path: `.` sources the file and `&` gives no edge. Graph skips other
dynamic invocations (`& $cmd`, `& (Get-Command x)`, `& "$dir\tool.ps1"`),
module-qualified names behind `&`, external cmdlets and ambiguous call
targets. Two declarations of one name in one scope are ambiguous, except a
`global:` declaration beside one plain declaration: a `global:` call
reaches the first and any other call the second, unless an import or a dot-sourced script
declares the name too. It never runs PowerShell or loads installed
modules.

## Templates

With `ENTIRE_GRAPH_ENGINE=go`, Blade and `.razor` remain inventory-only.
Go skips `.cshtml` and `.liquid`. Rust keeps the existing document IDs
for Blade and Razor. The short name of a Blade view excludes `.blade.php`.

Razor (`.razor`, `.cshtml`) parses `@code` and `@functions` declarations
as C# with original source positions. The full profile resolves
`@inject` and `@model` types, calls on those receivers, and uniquely named
Razor component tags. Namespace imports from `@using` follow C# rules.

Blade resolves literal `@extends`, `@include` and `@component` view names,
including dot-separated directories. An `<x-name>` tag looks for a class
under `View/Components` and then a view under `views/components`.

Liquid (`.liquid`) resolves literal `render` and `include` tags to
snippets and `section` tags to sections. Dynamic template
names, ambiguous targets and expressions inside markup are outside this scope.

## Blood

The default Rust engine parses `.blood` files with the vendored ABI-14 grammar
from `anomalyco/blood` (`editors/tree-sitter`) and recognizes namespaces,
functions, methods (including companion methods such as `Type.method` and
`std.Ordering.then`), structs, fields, enums, variants, traits, impl blocks,
type aliases, constants, services, layers, bundles, tests and manifest
`package.blood` / `workspace.blood` dependencies. Raw identifiers (`r#name`)
strip `r#` from stored symbol names while preserving the written signature.

Cross-file resolution follows Blood's package and namespace rules:

- Packages are keyed by normalized directory path (supporting multiple
  packages sharing a `name`), with `workspace.blood` member globs and
  `package.blood` `deps` / `test_deps` emitting `IMPORTS`.
- Direct lookup sees the owning package, its direct `deps` (`test_deps` in
  test files and `test` blocks), and `std` (`std` sees only `std`).
  Multi-segment `std.*` paths resolve absolutely; qualified `pub` items beat
  same-file qualified `priv` items; sibling-file `priv` items never match
  qualified paths.
- Dot-method calls peel `view`, keep `Box<T>` nominal, map `[u8]` to
  `std.bytes` and other `[T]` to `std.slice`, check the receiver type's home
  package transitively for `T.m` and `impl Trait for T`, skip intrinsic
  `.copy`/`.clone`/`.to_owned`, disable UFCS, and fail closed on ambiguous ties
  or parenthesized field calls `(s.run)(x)`.
- Effects and services reuse existing core relation kinds: `needs { S | B }`
  emits `RESOURCE_DEPENDS_ON` (evidence `needs_clause`, expanding `bundle` and
  legacy layer-bundle entries through their member layers to services);
  `fails { E }` emits `USES_TYPE` (evidence `fails_clause`); `layer L: S` and
  `service S default L` emit `IMPLEMENTS` (evidence `layer` / `default_layer`);
  `provide { L | S = L | L(args) }` emits `CONFIGURES` (evidence `provide`,
  with `S = L` exposing only `S`). `std.mem.Arena` is preserved as a real
  service. `impact` on a `service` symbol surfaces incoming `Needers` and
  `Providers` sections.
- `fast` emits `CALLS`, `IMPORTS`, `RESOURCE_DEPENDS_ON`, `CONFIGURES`, and
  self-file `TESTS` (`test_scope`) markers; `full` adds `IMPLEMENTS`,
  `OVERRIDES`, `PARAM_TYPE`, `RETURNS_TYPE`, `USES_TYPE` (including explicit
  and contextual implicit enum variants), `CONSTRUCTS`, and symbol-to-symbol
  covering `TESTS` edges.

External `.Blood` / `.Git` dependencies not present locally, full
generic-type unification, overload disambiguation by argument type, and runtime
effect dispatch are outside this scope.

## Solidity

The default Rust engine recognizes contracts, interfaces, libraries, structs,
enums, events, custom errors, modifiers, functions, methods and state fields.

The fast and full profiles resolve file imports, including named and aliased
imports and bindings exposed through plain imports. They emit `CALLS` for
function and modifier invocations. Inherited methods and `super` follow
Solidity's C3 order and match overloads by argument count. Typed receivers
can use library extensions declared at file or contract scope. Full analysis
adds `INHERITS` for `is`, `USES_TYPE` for `using Library for Type`, and
`EMITS` for emitted events. Resolution uses source declarations and repository
paths. External remappings, bytecode and ABI analysis are outside its scope.

## Protocol Buffers imports and types

With the default Rust engine, Protocol Buffers reads imports and type
references from each file's syntax tree. An `import` reports its
`external:import:` target and, when the path names exactly one workspace
file, relative to the importing file or as an include path, `IMPORTS` to that
file too. In the full profile, field types give `USES_TYPE`, and rpc request
and response types `PARAM_TYPE` and `RETURNS_TYPE`, resolved through package
and nested-message scopes in the file, its imports and their public imports.
A reference becomes an edge only when exactly one declaration in exactly one
file is reachable that way. When the file has an import that names no single
workspace file, or reaches a public import that does not, only a fully
qualified name with a leading dot gets an edge: the import could declare any
other. Type names are read from their identifiers, leaving comments out; a
name that is not a clean dotted name gets no edge. A limit acts on the one
name: a declaration, scope or reference over 1024 bytes, or a reference
nested more than 32 scopes deep, gets no edge and counts as skipped, and the
rest of the file resolves as before. A file whose package is not a clean dotted name offers
no targets and binds only leading-dot names. A file whose references times
symbols are over 50 million, or whose import walk visits more than 4096
files, gets no type edges. A file where a name was skipped for size, or a
work budget ran out, reports one `E_PROTO_TYPE_BUDGET_EXCEEDED` partial
failure; its imports still resolve.

Clojure, F#, Haskell and R keep the ordinary scans and gain no import or
cross-file reference resolution here; that is left to follow-up work.

## EJS, Gherkin and QML

The Rust engine indexes declarations in these files. It reports their source
language and containment without claiming call or import resolution.

- EJS (`.ejs`) uses the JavaScript parser for default-delimiter scriptlets
  and output expressions. Inline JavaScript in HTML `<script>` elements is
  parsed separately. EJS comments and escaped opening tags are literal text.
- Gherkin (`.feature`) indexes features and scenarios, including scenarios
  inside rules. Each scenario outline has one symbol across its example rows.
  A language directive selects localized keywords.
- QML (`.qml`) names the root component after the file and indexes inline
  components, declared properties and JavaScript functions. For example,
  `Panel.ui.qml` defines `Panel`. Members declared on child instances and
  bindings to existing properties are excluded.

## Script languages

The [Rust engine](rust-engine.md) provides semantic support for Common Lisp,
DreamMaker, GDScript and Robot Framework. The Go fallback has 186 languages,
37 semantic and 149 inventory-only. It keeps Common Lisp, GDScript and DM
in inventory and omits Robot Framework.

Common Lisp (`.lisp`, `.cl`, `.lsp`, `.asd`) indexes functions, macros,
generics, methods, classes, structs and packages. ASDF systems import their
file components. The scanner reads forms without evaluating macros.
Because OpenCL also uses `.cl`, Rust checks for an opening Lisp form,
block comment or reader conditional after blank lines and line comments.

DreamMaker (`.dm`, `.dme`) indexes type paths, procs and verbs and follows
`#include`, parent paths and `parent_type`. Maps and interface files are
outside this parser's scope.

GDScript (`.gd`) indexes script classes, functions and signals. It follows
`extends` and literal script paths in `preload` and `load`, including
repository-root `res://` paths. A call on a receiver of known class binds to
that class's method. A parameter, local, loop variable, constant or member of
the calling class holds a class when it is declared with one (`e: Class`,
also with `@onready` or any initializer): the annotation fixes the class for
its whole scope, whatever is assigned. Anything else is inferred from an
initializer, and holds only for a name written once, by its declaration: no
other assignment, compound assignment, loop or pattern variable of that name
anywhere in the scope where it is in effect, before or after the call, in a
nested block or in a lambda. That covers the class of `var e = Class.new()`
or `var e := Class.new()`, the script of `var S = preload("x.gd")` and the
class built through it (`var e = S.new()`, which needs both `S` and `e`
written once); a name written twice holds none of them. A built-in or unknown
declared type gives no edge. The same rule holds for locals and members; a
member is written once only when no method of its class writes it, bare or
through `self`. A `const` is never written. A member of another script, such
as a parent's, names no script through a `var`, since writes in other scripts
are not read, while its `const` does. A constant that preloads a script names
that script's class, also inside a function, and `Class.new().name()` binds
as well. A receiver `e` is the innermost variable
of that name, from its statement onward in its block, also after a `;` or in
a one-line body; an untyped one, or an inferred one written twice, gives no
edge rather than reaching an outer one. `self.e` is always the member; one
that holds no class binds by its name as the bare member does, so a member
that preloads a script names that script. A receiver in a node
path (`$e`, `%e`, `$A/e`) or read from another value (`other.e`) binds to
nothing by its name, while a division or remainder (`x / e.hurt()`) is no
node path. `super.name()`
starts at the parent script, and a method the class does not declare is
looked up in its parents. Classes are found as inner classes of the same
script, by `class_name` or by script path; a script without `class_name`
cannot be named, and an untyped receiver gives no edge. A class written `A`
or `A.B` names a class only where no parameter, local, loop, lambda or
pattern variable, nor a member, named `A` is in effect where it is written;
otherwise its constructor, static call or typed or inferred receiver gives no
edge, since `A` may hold any value. Inline headers
(`if a: if b: ...`) are read to any depth; past 64 lambdas nested on one
line, the rest of that line gives no edge and the file reports an
`E_PARSE_ERROR` partial failure, while its other lines keep their relations.
A body written on the signature line is read like the same statements on the
following lines, preloads into its variables included.

The full profile records a connected signal as `LISTENS_ON` from the handler
method to the signal declaration: `hit.connect(on_hit)`,
`connect("hit", on_hit)`, the older `connect("hit", self, "on_hit")`, and
`Callable(self, "on_hit")` as the handler, also in a one-line function body
and with arguments spread over several lines. The signal is declared by the
script or a parent, by the class of a typed receiver or member
(`enemy.hit.connect`, `enemy.connect("hit", on_hit)`, with `self.enemy` always
the member), or by an autoload singleton; the handler is a method of
the connecting script or a parent. A local of the same name hides a bare
signal or handler name but not `self.hit` or `self.on_hit`. A lambda, a bound
or computed callable, or a signal or method name that is not a literal gives
no edge.

An autoload singleton resolves to its script: `GameState.save()` binds to
`save` of the script that `[autoload]` in the nearest `project.godot` above the
calling script declares as `GameState="*res://game_state.gd"`, with the path
relative to that project file. Each project file applies to its own subtree.
Only enabled entries (`*`) are global names. A scene entry, a missing
script, a local, parameter or loop variable of the same name, a member the
calling class declares or inherits from a parent script, or a class that code
can name the same way gives no edge. Editing `project.godot` re-resolves the
scripts. Godot scene files are outside this parser's scope.

Robot Framework (`.robot`, `.resource`) indexes tests and keywords. Resource
and Library settings create imports. Calls can match keywords in imported
resources, ignoring case, spaces and underscores. For `.resource`, the
Rust engine requires a recognized Robot Framework section header.

All four parsers resolve direct calls in fast and full profiles. Dynamic
dispatch, generated names and runtime path expressions can remain unresolved.

## COBOL and Fortran

The default Rust engine indexes both languages. The legacy Go engine
inventories `.cob` files and reports `.f90` as unsupported.

COBOL (`.cbl`, `.cob`, `.cobol`, `.cpy`) indexes programs, procedure sections,
paragraphs and copybooks. `COPY` imports a matching copybook file. A literal
`CALL` resolves by program ID, and `PERFORM` by section or paragraph in the
current program. These statements can span multiple lines. Calls through data
names, preprocessor dialects and embedded SQL are outside the scanner's scope.

Fortran supports fixed form (`.f`) and free form (`.f90`, `.f95`, `.f03`, `.f08`),
including uppercase extensions. Symbols include programs, modules, submodules,
subroutines, functions, separate module procedures, block data units, derived
types and interfaces. An unnamed main program or block data unit appears as
`anonymous`. Generic interface names like `operator(.plus.)` appear as
`operator(plus)` so the dots do not split a qualified name. The signature
preserves the original spelling. `use` imports a module symbol. Procedure calls
respect enclosing scopes, `only` lists, renames and public re-exports through
other modules. Both scanners match names without regard to case and leave
ambiguous calls unresolved.

## Visual Basic .NET, XAML and MSBuild

The default Rust engine analyzes these .NET formats. The host selects
the [Rust companion](rust-engine.md) and `capabilities --json` advertises
semantic coverage for the selected engine. The legacy Go
engine inventories `.vb` and `.csproj` and does not route the other extensions.

VB.NET declarations include modules, classes, structures, interfaces, enums,
methods and properties. The structural scanner follows Imports, Inherits,
Implements and calls to VB.NET and C# declarations in the repository.
For VB.NET files, the scanner uses a literal, unconditional `RootNamespace`
from the nearest directory with a single `.vbproj`. An explicit
`Namespace Global.X` bypasses that prefix. The prefix affects lookups only,
so public symbol names and IDs stay stable. The scanner leaves ambiguous
overloads unresolved. Use the full profile for inheritance and type edges.

XAML links `x:Class` and local element types to classes with `USES_TYPE`.
Event attributes produce `CALLS` when their values name unique methods
on the code-behind class. This heuristic excludes directives and common
literal properties. Compatible partial classes share one type target.

MSBuild Project covers `.csproj`, `.vbproj`, `.fsproj` and Visual Studio
solutions (`.sln`, `.slnx`). Project symbols link to referenced projects
with `IMPORTS`. Solution symbols also use `IMPORTS` for member projects
so that `CONTAINS` remains scoped to a single file.
Only literal paths in the indexed repository resolve. The parser does
not execute builds, evaluate MSBuild expressions or resolve NuGet packages.

## Pascal

The default Rust engine extracts units, programs, packages, classes, records,
interfaces, procedures, functions and methods from `.pas`, `.dpr`, `.dpk`,
`.lpr` and `.inc`. It uses declaration syntax to distinguish Free Pascal
`.pp` files from Puppet manifests and leaves unrelated `.inc` files
unclassified. The legacy Go engine inventories `.pas` as Pascal and `.pp`
as Puppet.

Rust follows `uses` in both sections, including qualified unit names, and
resolves calls by scope and receiver type. Implementation-only routines stay
local to their unit. Nested routines and generic methods keep their qualified
names. The full profile also links classes to bases and interfaces. Text
Delphi and Lazarus forms (`.dfm`, `.lfm`) reference their class via
`USES_TYPE` and name their event handlers via `CALLS`. Binary forms are
reported as partial failures. The scanner assumes no conditional symbols
are defined and does not expand include files or evaluate compiler expressions.

## Objective-C++ source files

The default Rust engine indexes `.mm` files at the semantic tier. Snapshots
and health reports label them Objective-C++. The index includes C and C++
functions, C++ classes and members, and Objective-C interfaces,
implementations and methods. A syntax error adds a file-level partial
failure. Declarations the parsers recovered remain available.

The syntax-only profile emits no calls. Fast and full report direct calls
to file-scope functions defined in the same file. Only full follows
Objective-C messages and C++ calls with a known receiver or qualified
owner, including static calls. Full can also link a declared function to
a unique external definition in another `.mm` file when the parsed
parameter types match. Ambiguous overloads and unknown receivers get no
call edge.

For a bare call or a receiver such as `meter` in `meter.read()`, lookup
checks visible declarations and `using namespace` directives at each
scope. A nearer binding wins. If a namespace is declared only in a header,
the index cannot tell which names it contributes. For example, after a
file-scope `using namespace std;` with no parsed declaration of `std`,
the index omits the edge for `helper()` even when the file defines
`helper`. An explicit `::helper()` can still reach that definition.

## Objective-C methods and messages

A `.m` file is read as Objective-C when strong Objective-C evidence (Xcode
projects, interface files, Objective-C++ sources, pods) or its content
decides its repository or folder, or by its own content; a `.h` file is
neutral. See the shared extensions below.

The default Rust engine qualifies an Objective-C method by its class and full
selector: `Cache.refresh` for a unary method and
`Cache.moveLayout:intoGroupType:` for one with keyword parameters. The symbol's
`name` is the selector's first part, so a lookup by `moveLayout` lists every
selector that starts with it, while the qualified name picks one. The signature
keeps the leading `+` of a class method or `-` of an instance method. A class
method and an instance method with the same selector are separate symbols.

Interfaces and protocols expose their method declarations and properties.
For example, `- (int)value NS_SWIFT_NAME(value());` in `@interface Thing`
declares `Thing.value`. Properties are fields. The parser recognizes annotation
calls before an interface or protocol and after a method or property, and bare
region markers around declarations. It uses their position and syntax without
expanding macros. An unreadable declaration produces a partial failure.

In the full profile a message send binds by its receiver and full selector. A
send to a class name, as in `[Cache refresh]`, binds to the class method. A send
to a parameter or variable declared as a pointer to a class, as in
`[cache refresh]` with `Cache *cache`, binds to that class's instance method. A
send to `self` binds on the side of the enclosing method. Superclasses declared
in the repository are searched when the class does not declare the selector.
Parameters, locals, `@catch` parameters and fast-enumeration variables hide an
outer name only where C scopes them. A method of a Swift class that
Objective-C can see answers only its full selector, read from the Swift syntax tree: an explicit `@objc(name:parts:)`, or
Swift's rule for an `@objc` method (`load(x:)` is `loadWithX:`, `run(_:other:)`
is `run:other:`, `init(x:)` is `initWithX:`), on the side its `static` or `class`
modifier gives. A member of an `@objcMembers` class counts as `@objc` unless it
is private or `@nonobjc`, and a `throws` method gains an `error:` part, before
a trailing closure or at the end (`AndReturnError:` without parameters). A
Swift method without exposure, an `async` one without an explicit selector,
and one with a first label that is, or follows a base name ending in, a
preposition (where Swift's rule changes) get no edge.
Any other receiver, such as `super`, an `id`, a nested message or a call, gets
no edge, and so does a selector that several methods answer unless exactly one
of them is in the caller's file. The legacy Go engine
keeps its own naming.

## MATLAB

The Rust engine reads `.m` files its repository, folder or content decides
are MATLAB (see the shared extensions below), and `.matlab` files, as MATLAB. A function file records its primary function, its local
functions and its nested functions (`outer.inner`); a function without `end`
closes where the next one starts. A `classdef` file records the class, its
properties, its methods (`Class.method`, accessors as `Class.get.Name`, all
with the class as container) and the local functions after it; a method signature without a body (abstract, or
defined in its own file of the class folder) is a bodyless method. A script
records one `script` symbol named after the file, and its local functions.

A call binds only where MATLAB's own lookup leaves one answer, in this order:
a nested function the caller can see, a local function of the file, a
function file in the caller's `private/` folder, a method of the caller's own
object (`obj.m(...)` or `m(obj, ...)` in a method that never reassigns
`obj`, when no read class that extends the caller's class, directly or
through other read classes, defines `m`, and no class whose parents were not
all read does), and the one function or class file of that name in the repository
outside package, class and private folders. Only `.m` files answer a name;
a `.matlab` file records its own declarations. `pkg.f(...)` binds to
`+pkg/f.m`, `pkg.C(...)` to the class in `+pkg/C.m`, and `C.m(...)` to a
method of a class that was read. A class name binds as `CONSTRUCTS`. The
parents of `classdef A < B & C` that were read give `EXTENDS` and
`INHERITS`; a method looked up through a parent that was not read, other
than the built-in `handle`, binds nothing.

A name the function assigns anywhere in its workspace (nested functions
share it), a loop or `catch` variable and an anonymous function's parameter
are variables and bind nothing, as does a command such as `hold on`, a
function handle `@f`, a class query `?C`, an `arguments` block's
declarations and validators, a `Name=value` option, the name of a MATLAB builtin
(a fixed list in the engine; a file of that name may be a shim off the path,
so it binds nothing even as the one path file of that name), a name two path files
define, a name that a read class defines as a method (the call can dispatch
on its argument), and every call in script code, which runs in its caller's
workspace. A
function that calls `eval`, `evalin`, `evalc`, `assignin`, `feval`, `load`
or `import` binds nothing, since any name in it may then be a variable or an
imported function. A function that may run a script anywhere in its body, as a statement or a
command, binds nothing either, since the script may assign any name in the
function's workspace: a name runs a script unless a variable, a nested or
local function, a private file or a proven call on the caller's own object
takes it first, and any `.m` file it reaches on the path, in its package or
in the private folder counts when it is a script, defines no function or
class, or is not read as MATLAB at all. Names in strings and comments (`%`, `#`, `%{ ... %}`)
are text. A file the reader is unsure of reports one `E_PARSE_ERROR` that
names the reason, keeps the declarations read, binds no call and answers no
method lookup. The reasons, in the words of that error:

- string does not close on its line (either quoting);
- double-quoted string ends at different places as dialects read it (a
  backslash before the quote escapes it in one dialect);
- string or continuation in command text ends where the reader cannot tell;
- block comment does not close (`%{` without its `%}`);
- closing bracket does not match an opening one (`helper(1]`, or `)` with
  no opener);
- opening bracket does not close;
- continuation ends the file (`...` on the last line);
- continuation after a statement's first name hides whether it is a command;
- shell escape or negation cannot be told apart (`!` opening a statement);
- character no rule reads (such as `$`, a backtick or a form feed in code);
- MATLAB blocks do not balance (closed and unclosed functions in one file
  included), unmatched end, a named closer that closes another kind of block
  (`endfunction` for an `if`), a function that is not closed by end, or a
  block open at function;
- MATLAB blocks nest deeper than 128 levels (deeper declarations are not
  read).

A quote directly after a value is a transpose. After a blank, outside `[]`
and `{}`, a quote that closes later on its line opens a string
(`disp 'hi'`), and only one that does not is a transpose (`y = x ';`).
Inside `[]` and `{}` a blank parts elements, so `[x 'a']` holds a string. The legacy Go engine keeps
MATLAB inventory-only.

## Zig nested types and qualified calls

A Zig container (`struct`, `enum`, `union`), a function body and a test body,
also a test inside a container, are scopes. In the full profile a bare type
name, as in `Inner.init()` or a parameter or return type `Inner`, binds to the
declaration in the innermost scope that encloses the use and declares that
name, then outwards to the file level. The first scope that declares the name
decides, whatever the declaration is: a container's own `Inner` hides a
file-level `const Inner = @import("helper.zig");`, which still decides outside
that container. Two declarations of the name in one scope leave it unknown.
Two structs that each declare a nested `Inner` therefore keep their
`Inner.init` calls and type relations apart. A same-file type declared only in
a scope that does not enclose the use is out of scope there: a type relation
gets no edge, and a call through it is unknown, so the general rules decide
as before. So does a call through a value, such as a parameter `x: Inner` in
`x.init()`. A container declared in a function body or
block is visible from its declaration to the end of that block, as a local
constant is: `L.m()` after `const L = struct { ... };` in the same body binds
to that `L`'s `m`, also where the file declares another `L`, and gives no edge
when that `L` lacks `m`. Before its declaration the name is looked up further
out. A call `T.m()` through a type that two
sibling blocks of one function each declare binds to the `m` of the block
that encloses the call. The declaration `fn m()` of such a container is not a
call of a file-level `m`. Where scopes cannot tell candidates apart (the file
declares the name once, or a signature names a type that equally deep scopes
declare), and for a name the file does not declare, the general lookup
decides as before.

A call or a signature type through a path binds only to what the path names,
read from the syntax tree, in every profile that resolves it:

- a member of a container declared in the file: `A.Inner.init()` and a return
  type `A.Inner` bind to the `Inner` of `A`, never to another `Inner` or to a
  file-level `init`;
- a member of a file `@import` brings in when the path leads there, also
  through a `const` alias the imported file declares: `util.eql()` after
  `const util = @import("util.zig");` binds to `util.zig`'s `eql`;
- a path through a `const` alias of a path is that path: `mem.eql()` after
  `const mem = std.mem;` is `std.mem.eql()`, and `@This()` is the container
  that encloses it, or the file at file level;
- a member a container or file brings in with `usingnamespace`: where the
  operand names a file `@import` brings in or a container of the file, also
  through an alias or a further `usingnamespace`, `T.m()` binds to the `m`
  declared there.

A prefix type operator or parentheses before a path in a signature apply to
the whole path: `?A.Inner`, `!A.Inner`, `E!A.Inner`, `*const A.Inner`,
`[*]A.Inner`, `[]const A.Inner`, `[4]A.Inner`, `(A).Inner` and any nesting of
them name `A.Inner`, as `A.Inner` does. The names an error set such as
`error{X}` lists are not types.

The lookup gives one of three answers for a path, each with one consequence:

- Known: the path names a declaration of the repository, which is bound, or
  names none, as a member no container or file declares and no
  `usingnamespace` there brings in: no edge.
- Outside: the root certainly names something outside the repository: no
  edge, never a local function or type of the same last name. That is a path
  rooted in `@import("builtin")`, or in `@import("std")` where the files read
  hold none in a directory named `std` (a standard library of the repository
  itself), so `std.mem.eql(...)` and `std.heap.ArenaAllocator.init(...)` never
  bind to a local `eql`, `init` or `ArenaAllocator`, and a parameter of type
  `std.mem.Allocator` never to a local `Allocator`; a file path that climbs
  above the repository's root; and a member a container could only bring in
  through a `usingnamespace` of such a path, as `usingnamespace std.mem;`.
- Unknown: every other path the lookup cannot resolve; the general rules
  decide as before. That is a path rooted in a value (a variable, parameter
  or field, as in `list.append()` or `self.helper()`) or in a call
  (`Gen(u8).Inner`), a member that is a variable, field or constant a
  container or file declares (`N.cache.clear()`), a file path in the
  repository that names no Zig file the inventory read (a generated file, a
  skipped one, a `.zon` file, a spelling that differs only in case), a
  committed link to a Zig file in another directory (a link beside its
  target names the target), a package or module (`@import("mylib")`), since
  the build step that maps it to a file of the repository may be anywhere,
  `@import("root")`, the build's root source file, two equally near
  declarations of the name, and a path past a walk limit, also in a file the
  walk limit cut off.

A bare call such as `eql(...)` still binds to the local `eql`.

## Source encodings

The default Rust engine parses UTF-8. Before parsing, it decodes two kinds of
source file:

- a file that starts with a UTF-16 or UTF-32 byte-order mark;
- a file that is not UTF-8 and contains no NUL bytes, decoded as
  Windows-1252.

Either yields the symbols of its UTF-8 twin. Line numbers are unchanged, and
the file record keeps the size and digest of the bytes on disk. A file whose
well-formed multi-byte UTF-8 characters outnumber its invalid bytes is
damaged UTF-8 and is parsed as UTF-8.

A file whose byte-order mark its bytes contradict, such as UTF-16 with an odd
length, produces an `E_UNSUPPORTED_ENCODING` partial failure naming the file,
with a file record and no symbols. Other text that is neither UTF-8 nor
decodable is parsed as it is, with a `W_UNDECODED_SOURCE` warning naming the
file. That covers Shift-JIS, GBK, a byte Windows-1252 leaves unassigned, and
UTF-16 without a byte-order mark. Its ASCII identifiers survive; other text
may be lost.

Source quoted by `query`, `def`, `neighbors` and `impact` is decoded by the
same rule, and `query` ranks the decoded text. `ENTIRE_GRAPH_ENGINE=go` does
not decode for parsing.

## Inventory-Only Languages

The Rust engine records the module declaration in each `go.mod` file as
a Go Module symbol, and each `require` as a `dependency` symbol. The Go
engine uses these files only to resolve imports.

`package.json`, `Cargo.toml`, `pyproject.toml` and `pom.xml` stay
inventory-only, but the Rust engine records each declared dependency in them
as a `dependency` symbol. It links imports to those records, as described in
[Package dependencies](commands.md#package-dependencies).

The Rust engine also reads `Jenkinsfile` (and `*.jenkinsfile`) as Groovy,
Google Apps Script `.gs` as JavaScript, `.phtml` as PHP, extensionless files
with an `Rscript` shebang as R, and inventories `.vhd` as VHDL, `.lhs` as
Literate Haskell, `.pks` and `.pkb` as PLSQL and `.bb` as BitBake. The legacy
Go engine keeps its own routing for these names and shebangs.

The Rust engine reads the source of shared extensions before choosing the
language.

A `.m` file is MATLAB or Objective-C by its repository first, then its
folder, then its own content. Strong evidence comes from the listing alone:
for Objective-C `.mm`, `.xib`, `.storyboard`, Xcode projects, workspaces
and asset catalogs (`.xcodeproj`, `.xcworkspace`, `.pbxproj`, `.xcassets`),
`.podspec`, `Podfile` and `.pch`; for MATLAB `.mat`, `.mlx`, `.slx`,
`.mlapp` and `.m` files in `+package` or `@class` folders. A `.h` file, a
`private` folder, `.fig` and `.prj` are neutral. Strong evidence for one
language decides the repository. Strong content evidence is a line-start
form only: for Objective-C `#import` or `#include` with `<` or `"`, an
`@interface`, `@implementation`, `@protocol`, `@end`, `@import`, `@class`,
`@property` or `@synthesize` line, a line opening with `//` or `/*`, or a C
function header whose body brace ends the line or stands alone on the next;
for MATLAB a line opening with `function` and a blank, a `classdef` line, a line opening with `%`,
or a block keyword line without braces closed by a later `end` line.
Anything else never acts. A file with strong evidence for one
language only keeps it, whatever its repository or folder says.
Every other file takes its scope: strong listing evidence of the
repository, else of its folder or nearest parent, else the majority of
strong files in its folder, then in the repository, else Objective-C. If
the companion cannot decide, every `.m` file is Objective-C. The
verdict comes from the whole listing, before any selection, and with the
tier that decided it is part of a `.m` file's cache key.

By its own content, a `.m` file is MATLAB when it has MATLAB markers, such as a
`function` or `classdef` line or a `%` comment, and no C preprocessor line,
Objective-C directive or C comment. Without either, its statements decide: a
script with an assignment, a control line or `end` and no C code (a brace
opening or closing a body, a method or typed declaration, an Objective-C
literal or message) is MATLAB; calls alone decide nothing. Otherwise, an
empty file or one of calls alone for example, it is
Objective-C. A `.fs` file
is GLSL when it has a `#version` line. Without one, any F# declaration keeps
it F#, and only GLSL markers or Forth colon definitions, backslash comments or
stack comments select GLSL or Forth. A `.gs` file is GLSL with a `#version`
line or GLSL declarations, Genie with an `[indent=N]` line or an `init` block,
Gosu with a `uses` or `package` line, and JavaScript otherwise. A `.bb` file
is a Babashka script, read as Clojure, when its shebang names `bb` or its first
line opens a form (including a `#_` discard or `#?` reader conditional);
otherwise it is BitBake. A `.vhd` file holding a NUL byte in
its first 8,000 bytes is a Virtual Hard Disk image: it is listed under skipped
paths, not as VHDL. MATLAB files selected this way are parsed as MATLAB (see
[MATLAB](#matlab)); GLSL, Forth, Genie and Gosu files are inventoried without
parse failures. The legacy Go engine keeps the
extension's language.

- ABAP
- ANTLR
- ActionScript
- Agda
- AppleScript
- Assembly
- Augeas
- AutoHotkey
- Awk
- BASIC
- BNF
- Babel Config
- Ballerina
- BibTeX
- Bicep
- BitBake
- Boo
- Brainfuck
- Bundler
- CMake
- CSS
- Cabal
- Ceylon
- CoffeeScript
- ColdFusion
- Coq
- Crystal
- D
- DTD
- Dhall
- Diff
- Dockerfile
- Dotenv
- Dylan
- ECL
- ERB
- EditorConfig
- Eiffel
- Elm
- Factor
- Fantom
- Fish
- Forth
- GDB
- GLSL
- GameMaker Language
- Genie
- Git Ignore
- Gnuplot
- Gosu
- Go Module
- GraphQL
- HTML
- Hack
- Haml
- Handlebars
- Homebrew Bundle
- INI
- Idris
- Io
- JSON
- JSON5
- JSP
- Jinja
- Just
- Kustomize
- LLVM
- Lean
- Less
- Lisp
- Literate Haskell
- LiveScript
- M4
- MCFunction
- Make
- Mermaid
- Mint
- MoonScript
- Mustache
- NPM Config
- Nim
- Nix
- Nu
- OpenSCAD
- PLSQL
- Patch
- Pico-8
- Pip Requirements
- Pony
- Processing
- Property List
- Pug
- Puppet
- PureScript
- RON
- Racket
- Rake
- Raku
- ReScript
- Reason
- Rego
- RubyGems
- SAS
- SCSS
- SPARQL
- SQF
- SRecode Template
- Sass
- Scheme
- ShaderLab
- Slim
- Stan
- Starlark
- Stylus
- TOML
- Tcl
- TeX
- Textile
- Thrift
- Twig
- V
- VCL
- VHDL
- Vala
- Vim Script
- VuePress
- WebAssembly
- Wolfram Language
- Wren
- XML
- XQuery
- XSLT
- Xtend
- Zimpl
- jq
- reStructuredText
- sed
