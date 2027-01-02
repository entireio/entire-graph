# Rust graph engine

Rust is the default and the only maintained parser and relation resolver.
Make engine changes in `rust/graph-core`. The Go CLI still selects the
repository view, enforces input policy, reads Git history, handles the
public formats, and manages search, storage and caching.

The CLI runs `standalone-graph` beside `entire-graph` (both with `.exe` on
Windows). Keep both executables from the same build together. Graph does
not search PATH or the repository for a worker. The CLI supplies source
through private local pipes. No runtime downloads are needed.

The Entire index installer extracts only the CLI from the archive.
Release builds and `scripts/install-local.sh` embed a Zstandard-compressed copy
of the companion and the SHA-256 digest of the uncompressed executable.
The status line and cache lookups never extract the worker: a release keys
them on the engine's name, and a local install stamped with a development
version on that digest. Before execution, the CLI verifies the
worker against it. If a sibling is absent or stale, the CLI writes a
private `standalone-graph-<digest>` executable beside the installed CLI.
It decompresses only on installation or repair, limits the decoder window
and output length, and verifies the byte count and digest before publication.
Each subsequent launch verifies the installed executable without unpacking it.
It repairs corrupt private copies and leaves unrelated siblings intact.
First installation of the private copy requires a writable directory with
hard link support. For a read-only installation, unpack the full archive.
After an upgrade, older digest-named copies can be removed when those
versions are no longer running.

## Intentional call and import differences

Rust recognizes `.mjs`, `.cjs`, `.mts`, `.cts` and `.pyi` files and
follows import aliases and package exports. These files and some
`IMPORTS` and `CALLS` targets can differ under the Go fallback.
The Rust snapshot fixtures pin these targets and their evidence.

For families selected with `ENTIRE_GRAPH_NEXT`, the direct call scanner
keeps built-in spellings until name resolution. A user declaration, import
or visible package member can supply a target. A built-in alone supplies
no workspace symbol. For example, Go resolves a package's own `close`,
while ordinary `len(s)` produces no call edge. Python can import `copy`
and Java, Kotlin and Swift can construct their own `Map` classes.

The compatibility lists live in
[`next/link/relations.rs`](../rust/graph-core/src/next/link/relations.rs).
`go_builtin` covers `append cap close complex copy delete imag len make new
panic print println real recover`. `script_global` covers the JavaScript
and TypeScript global names `Array Boolean Date Error Map Math Number
Object Promise RegExp Request Response Set String URL URLSearchParams`,
including globals supplied by the execution environment. These lists
describe the previous exclusions.
The Java constructor check in `next/link/type_imports.rs` covers the
intersection of the former exclusions and implicit `java.lang` types,
`Boolean Error Math Number Object String`. A workspace namesake needs
a visible declaration or import. This compatibility set deliberately
leaves lookup for other names such as `Integer` and `Thread` unchanged.
Dart checks `print Error Map Object RegExp Set String` from `dart:core`
in `next/lang/dart/bindings.rs` before considering unimported files.
Kotlin checks package and import visibility for the two former exclusion
lists in `next/link/full_calls/direct.rs`. Membership does not imply a
Kotlin built-in. Swift and Kotlin rank bare calls to these names in
`next/link/full_calls/implicit.rs`. A visible member on the implicit
receiver takes precedence over a free function, even in another file.
Full mode checks nearer declarations before more distant supertypes.
Fast mode can use a direct Kotlin superclass declared in the same file.
It withholds the fallback when a base could supply the member.
An extension body can use its receiver in Kotlin. Calls and flows use
the same visibility check. A generated data-class `copy` has no symbol
and blocks fallback to a free function. Overloads on one owner remain
available for argument matching. Repeated paths to one ancestor are
valid, while cycles, ambiguous owners and unresolved receivers withhold
the target.
Lua's `print` also requires a visible declaration.

For C, `next/lang/c_family/views.rs` records internal linkage
from static declarations. Cross-file calls can reach external definitions
and static functions through transitive literal includes in full mode.
A visible static prototype permits a later include of the definition in
the same translation unit. An included function body can see declarations
before the include. Quoted paths resolve relative to the including
file first. The resolver then checks the conventional include directory
and unique paths under other roots. Conditional includes are possible
paths unless a literal condition disables them. Calls through a function-pointer
parameter or local variable do not resolve to a hidden function. A macro
runs in the translation unit that expands it. C# uses
the same member lookup for `Map` as for other method names.
For Rust and projected Rattle files, parsed names and associated paths
supplement the compatibility scan. Local value bindings hide module
functions within their lexical scope. A raw call such as `r#load::<u8>()`
can resolve to `load` while keeping the source position of the identifier.
A qualified generic call keeps the resolved module target and its own
identifier range. The module lookup checks that the declaration has
generic parameters before accepting explicit generic arguments.
Macro operands use token trees to distinguish bare
generic calls from qualified paths. C++ uses parsed
invocations to distinguish calls from prototypes and hidden names.
Each family uses its
own declaration and import rules under `next/lang/`. The scanner handles
control syntax such as `if`, `for` and `return` separately in `keyword`.
Unselected families retain the previous scan in mixed requests.

Rust takes TypeScript and JavaScript path aliases from the nearest
`tsconfig.json` or `jsconfig.json`, reads them as JSON with comments,
follows solution-config `references` and reports an unparseable config as
`E_TSCONFIG_PARSE`. The Go fallback still uses only the repository-root
config.

The Rust engine uses the importing TypeScript file's project to select
`customConditions` for workspace package `exports` and private `#` imports.
An explicit list, even an empty one, replaces the list inherited through
`extends`. A source outside nested projects uses the root config.
The nearest `package.json` supplies the private `imports` map and the base
directory for its relative targets. This package boundary can differ from
the project boundary. Active conditions follow the order in `package.json`.
An inactive condition or missing target file lets the next active branch
of that key resolve. An active `null` target blocks later conditions.
An existing target ends selection even when it is the importing file.
The engine omits the self-edge without trying another branch. This also
applies when a private alias points to a package.
An exhausted export map never falls through to an unrelated package
index or subpath. An explicit filename cannot select a directory.
A top-level `"exports": null` leaves ordinary package lookup available.

When every active target file is absent, a matching TypeScript export
can still use the ordinary package entry. A self-import at the repository
root can retain `index.ts` for a missing `dist/index.js`. A nested package
checks its own root before `src/`. For example, an omitted `dist/main.js`
can keep that package's `index.ts` or `src/index.ts`. It cannot redirect an
import to `src/main.ts`. A subpath must match the requested entry. Competing
source extensions at the selected location leave the entry unresolved.

The exporting package's inherited or explicit `outDir` and `rootDir` can
rule out a conflicting entry. They never supply a new target. For example,
setting `rootDir` to `code` cannot turn an absent `generated/index.js` into
an import of `code/index.ts`.

An explicit TypeScript `paths` match with a local target takes precedence
over either package map. Scoped and global import maps take precedence
over both `paths` and workspace packages, even without a matching path.
If no map or path target exists, package lookup continues. These mappings
apply once to the original specifier. When a private import such as
`#via` names a workspace package, its exports use the importing file's
conditions directly, even if a path alias shadows the package name.

Static imports in `.cts` select `require` and those in `.mts` select
`import`. In Node16 and NodeNext projects, `.ts` and `.tsx` use the nearest
`package.json`. Its `"type": "module"` selects `import`, otherwise they
select `require`. Legacy CommonJS projects keep the `import` branch for
static `.ts` and `.tsx` imports. Explicit `require` and dynamic `import()` use their own
conditions. A local namespace loader can shadow a static import without
changing which implementation callers outside its scope reach. A
destructured constructor selects its class at the `new` expression.
The first parameter of a direct `import().then()` fulfillment callback
receives the imported namespace. Type assertions, `satisfies` and non-null
assertions preserve the loader's value. A type query alone cannot create
a binding, and asserting an unawaited promise does not unwrap it.
When no runtime branch matches, `types` can supply a target. Projects
without `customConditions` keep the `module` and `browser` fallbacks.
JavaScript keeps using the root config and root private imports map.

Rust filters call-like text in SQL comments and literals, C
prototypes and unreachable statements, Clojure quoted and discarded forms,
and PHP first-class callable references. TypeScript dynamic imports in text
or comments produce no import edge. Rust also separates C# declarations on
one line and respects Kotlin lambda parameters and Python import rebinding.

In Scala, direct calls use the parsed callee and each method's byte range.
A method sharing the line with a class header cannot inherit its parameter
defaults. An extractor pattern such as `case Box(n)` produces no construction.
Both `new Service(r)` and a case class application such as `Box(n)` retain
their `CONSTRUCTS` edges. This includes explicit type arguments such as
`new Box[Int](n)` and `Box[Int](n)`. Both `this save(1)` and
`this save(1).toInt` call the infix method `save`. An infix operator
cannot construct a class of the same name. A recovered subtree can still
supply calls while the file reports `E_PARSE_ERROR`. Restoring cached Scala
call sites shares the bounded parse retry. The cache keeps parsed parent
types, method declarations and imports separate from call sites. After a
persistent timeout, children in other files can still use those declarations.
If only symbols were cached, the diagnostic also flags missing inheritance
and dependent calls.

The full profile checks Scala calls on `this` in linearization order.
In `class Both extends Root with Left with Right`, an override in `Right`
wins over one in `Left`. If both traits extend `Root` and only `Left`
overrides `go`, the shared `Root` comes after `Left`. The same order
applies to `this.go()`, `(this).go()`, `this go ()` and an unshadowed
call to an inherited `go()`. An infix operator ending in a colon takes
its receiver on the right. For example, `x :: this` calls `this.::(x)`,
while `this :: xs` has `xs` as its receiver.

In a nested class, `Outer.this.go()` uses the method order of the nearest
enclosing class, trait or object named `Outer`. The call still belongs to
the method that contains it. If no enclosing template matches, the call
stays unresolved.

Only parsed parent types participate.
The inheritance edges and method lookup use the same parent declarations.
For a nested class, each enclosing template supplies its own types first,
then visible types inherited from its parents. If `P` declares a trait
`T` and `C extends P`, a class `D extends T` inside `C` inherits the
methods of `P`'s `T`. Multiple paths to that same declaration agree.
Distinct inherited candidates or a cycle leave the parent unresolved.
An unresolved base of the enclosing template alone does not hide a visible
type. For example, inside `object Main extends App`, both `extends Helper`
and `extends app.Helper` can still name the trait in package `app`.
A competing inherited member on an incomplete branch remains uncertain.
A type declared in the current template takes precedence over an import.
Inside a block, a local object can qualify both a parent such as `O.T`
and an imported helper such as `O.help`. Neither the object nor its
members are visible by that path in a sibling block.
An explicit import can name a qualifier, and a wildcard respects renamed
or excluded types. A path starting with `_root_.` starts at the root package,
including in an import. A Scala 2 early initializer contributes no parent of
its own. An unreadable parent keeps its position without erasing the other
inheritance edges. A known JVM base can supply an inherited method.

Parameters, local functions, member values and pattern bindings shadow
bare calls only where the binding is visible. A bare helper can refer to a
visible import or enclosing method even when a parent is unknown. If
`go` is inherited, an inner block that imports a different `go` makes
a bare `go()` ambiguous. The resolver emits no call for that occurrence.
This applies to method bodies and initializer blocks, including indented
blocks. A function declared inside a field initializer can serve a bare
call in that block. Only declarations in the template body enter the
member overload set, so `this.go()` and calls outside the block keep
their targets. Missing parents and cycles cannot redirect a call to an
unrelated method.

For `this.go(1)`, an applicable method such as `def go(n: Int)` takes
priority. A literal can be discarded for a built-in `Unit` parameter
when no ordinary conversion applies. An overload accepting a widened
integer takes precedence over discarding it.

Scala 2 can adapt several positional arguments to a single tuple parameter.
For example, `this.go(1, 2)` can call `def go(p: (Int, Int))` if no direct
overload applies. A tie between direct overloads stays unresolved. An
unresolved type that might denote another tuple also blocks adaptation.
If neither form applies, the resolver checks the function returned by a
unique parameterless method. For
example, `def go: Int => Int = x => x` receives a call edge for
`this.go(1)`. With `def go(): Int => Int`, the caller must first invoke
the method, as in `this.go()(1)`. In Scala 2, a parameterless override
of `def go()` still handles `this.go()` through the inherited empty clause.
An ambiguous overload or an unknown callable result leaves the application
unresolved.

An override inherits defaults by parameter position from a matching base
signature. For example, an override of `Root[A].go(x: A = initial)` in
a child of `Root[Int]` can rename the parameter to `value: Int`. If an
unindexed mixin blocks lookup of `Root.go`, a visible override can still
inherit the default through a known ancestor path. The hidden method
stays out of dispatch, and an unrelated sibling cannot supply that default.

A concrete implementation wins over an abstract declaration of the same
signature. With no such implementation, a unique abstract declaration
remains a call target.
Named arguments, literal types and explicit type arguments can rule out
overloads. For example, `this.go[String](1)` selects `go[A](x: Any)` over
`go(x: Int)`. Method type parameters match by position, so `go[B](x: B)`
can override `go[A](x: A)`. This also applies to nested types and
inherited defaults. Lookup binds each part of a composite type where it
was declared. If two traits import different classes named `Item`, their
`Array[Item]` parameters describe distinct overloads. An unshadowed method
parameter of type `Array[a.Item]` can identify the matching overload.
An abstract type member, inherited alias or enclosing type parameter can
still identify a unique method. For example, if `Types` declares an
alias `Id`, a class extending `Types` with an unresolved second parent
can still call its own `find(id: Id)` through `find(x)` or `this.find(x)`.
Conflicting bindings leave the call unresolved. The caller's scope
determines explicit type arguments.
Lookup checks visible declarations and imports before treating a simple
name as a built-in. If a class named `Int` is in scope, `this.go(1)`
selects `go(x: Any)` over `go(x: Int)`. Writing `go(x: scala.Int)` gives
the literal an exact match. Conflicting imports leave the choice unresolved.
A block-local alias uses the imports visible at its definition.
For upper and lower bounds, lookup checks the parsed type hierarchy.
Context bounds distinguish signatures. A unique applicable method can
win even with a bound. If competing bounds or an unknown conversion
prevent a unique choice, the call stays unresolved. Explicit type
arguments also preserve a unique method on a known JVM parent.

An integer literal can narrow to `Byte`, `Short` or `Char` only if its
value fits the parameter type. With `go(x: Byte)` and `go(x: Any, y: Int = 0)`,
`this.go(127)` selects the first method and `this.go(128)` selects the second.
An applicable method that needs no defaults takes priority over one
that needs a default. For example, `go(xs: Int*)` wins over
`go(x: Int, y: Int = 0)` for `this.go(1)`. With two integer arguments
the fixed method wins, since both can accept the call without defaults.

For equivalent direct matches, fixed arity wins. Given `go(x: Int)` and
`go(xs: Int*)`, `this.go(1)` selects the fixed parameter. Zero or two
arguments select the repeated parameter. If the fixed parameter is
`x: Any`, only the repeated match is exact for `this.go(1)`. The resolver
leaves that call unresolved. A target must win against every applicable
alternative.

Given a declared class `Item`, `this.go(1)` matches `go(x: Any)` directly
even if an implicit conversion to `Item` exists for `go(x: Item)`.
The resolver checks type arguments where they are written and respects
type parameters and template aliases. Ties and calls that would require
assuming an implicit conversion stay unresolved.

A missing final mixin blocks lookup through it, but an external ancestor
above a known winner does not hide that winner. A cycle prevents inherited
lookup. An unambiguous local override still wins.

In the multilang-relations fixture, the Kotlin declaration
`class Session(val token: String)` does not instantiate `Session`.
The Rust fixture includes the constructor declaration and omits the
`CONSTRUCTS` edge from `Session.token` to `Session`. The separate Go
reference retains that edge. The fixture quality report counts the
reference files under `internal/sem/testdata/fixtures/`.

In Python, Rust assigns nested calls to the function that executes them.
Decorators and default arguments execute in the enclosing scope.
`TestRustMixedLanguageWorkerOrder` checks the Rust output for those cases
against pinned snapshots in all three profiles.

## Rust declaration coverage

Rust indexes Go package variables, Swift protocol requirements, Kotlin
constructors and TypeScript mixin classes. The Go fallback retains its
previous extraction. `TestRustMixedLanguageWorkerOrder` verifies these
records in the Rust stream.

For file-based TypeScript routes, Rust derives a `route` from the path and
keeps the handler's source span and ID when available. A path alone does
not declare a `workflow`. Workflow declarations in YAML files are independent
of route names.

Both engines read the same identity revisions: one per language and one
core revision in `internal/identity/revisions`, which `build.rs` turns into
constants for the companion. Before they were split, global revision 23
changed method ownership and revision 24 qualified Perl subroutines by
package and Dart methods by owner; each invalidated every snapshot and search
cache. Now a bump invalidates only the caches of the language it names.
The selected engine also forms part of the cache key. A released engine's
output for a language may change only together with that language's
revision or the core revision, because a release does not key its caches
on the companion's bytes (see `writeCacheEngine` and AGENTS.md).

### C and C++ headers

All profiles check `.h` headers for Objective-C and C++ syntax outside
comments and literals. A guarded `extern "C"` block can expose a C interface
to C++ callers. It does not by itself make the header C++.

When the C grammar reports errors or reads a method declaration as a field,
the reader also tries C++. It chooses that tree only if it has no more errors
and contains a method, access specifier, reference or template. A pointer to
a function remains a data field. All profiles use the grammar to extract
methods from a `.h` header classified as C++.

### PHP and C++ namespaces

The Rust parser emits named namespaces in all three profiles. A PHP
semicolon declaration owns the statements up to the next namespace.
A braced declaration owns its body, and `namespace { ... }` selects the
global scope. C++ nesting and `namespace shop::billing` both yield
`shop` and `shop.billing`. Reopening a namespace creates a separate
source range. Each member belongs to the block that declared it.

In `fast` and `syntax-only`, C++ files with a named namespace use
the grammar for declaration ranges and ownership. These files can
therefore list methods, overloads and aliases that the line scanner
omits in plain files. A `using namespace` directive alone does not
switch readers. If the namespace probe times out, the scanner or the
original C header reader still supplies declarations.

`Invoice` in `shop.billing` has the qualified name `shop.billing.Invoice`.
The class owns its inline methods. An out-of-line definition written in
that namespace keeps the class path, as in `shop.billing.Invoice.~Invoice`,
and belongs to the block where it appears.

The full profile follows PHP `use` and C++ `using` declarations when
selecting a type for a signature, a construction or a receiver. A PHP
import takes effect after its declaration in that section. A C++ import
at namespace scope remains visible when the namespace reopens in the
same file. A literal file-level include also makes the included
header's namespace-scope imports visible after the include, including
imports from nested headers. A block-local import ends with its block.
An out-of-line definition uses its written scope for lookup, and an
inline namespace can be omitted when calling its functions. The namespace
participates in the compound ID. Files without namespaces keep their
existing IDs.

## Syntax recovery

Rust accepts unnamed C bitfields, Kotlin one-line members and Dart extension
types. The Go fallback can report syntax errors for these inputs.

## Full-profile receiver calls

Rust infers receiver types in the full profile. Calls through declared fields, constructors, parameters, imports and
returned values can have different targets and evidence. Rust marks those
edges `type_inferred` and omits a Rust method call when the returned receiver
is unknown and the only evidence is a unique method name. The Go engine keeps
its existing behavior. Inspect differences against the
[receiver fixtures](../rust/graph-core/src/edges/full_calls/receivers/declared_tests.rs)
and the host tests `TestTypeScriptAbstractBaseMethodNeighborhood` and
`TestRustTokioStyleBlockingSpawnEdges`. Worker-order tests compare complete Rust streams against the checked-in fixtures.

## Build and verify

Use Go 1.27.5 or newer with CGO, stable Rust and Cargo, Python 3.9 or
newer, Git, and native C and C++ compilers. On Windows amd64 install
MinGW and the `stable-x86_64-pc-windows-gnu` Rust toolchain. The build
uses vendored grammars and the Tree-sitter module pinned in `go.mod`.
Cargo also compiles the PowerShell parser and scanner from
`tree-sitter-powershell` 0.25.9 (ABI 14). The release includes its
[upstream license](../rust/graph-core/licenses/tree-sitter-powershell-0.25.9.LICENSE).
It also compiles the Blood parser and scanner vendored under
`internal/sem/grammars/blood/` (ABI 14, regenerated from
`github.com/anomalyco/blood` commit `e9ec084ace7ea0442ae6fa4fbd5e281c27aa6a51`;
see [license note](../rust/graph-core/licenses/tree-sitter-blood-e9ec084a.md)).
It also compiles the ArkTS and Luau grammars from `tree-sitter-arkts` 0.3.0
and `tree-sitter-luau` 1.2.0 (ABI 14), which only locate dialect syntax
before it is rewritten for the TypeScript and Lua grammars. The release
includes the Luau grammar's
[upstream license](../rust/graph-core/licenses/tree-sitter-luau-1.2.0.LICENSE).
`TestPowerShellEngineProfiles` checks PowerShell extraction in Rust and
the Go fallback's exclusion of these files.

```sh
mise run build
./entire-graph symbols --repo . --worktree
```

Both `check` and `check:full` in [mise.toml](../mise.toml) run formatting,
vet, builds, Rust tests and lints, and script tests. They differ in Go coverage.

- `check` selects `test:local` for language behavior, golden output, the
  engine boundary, CLI commands, corpus replay and the small packages.
- `check:full` runs the plain Go suite once across both tiers, plus the
  sidecar and full-load equivalence guard under the race detector
  (`test:race:guard`) and the cache encoder with `GOEXPERIMENT=nojsonv2`
  (`test:nojsonv2`). CI runs both tiers through its existing native shards
  and package jobs, plus those two steps. The whole race suite (`test:race`)
  remains opt-in.

For a change in a CI-tier area, use the matching task to exercise it separately.

| Affected behavior | Task |
| --- | --- |
| Search, including exact-name sweeps | `mise run test:search` |
| Repository and worktree access, including Git operations | `mise run test:repo` |
| Caches, records, stores and indexes | `mise run test:cache` |
| Diff, risk and comparison tooling | `mise run test:diff-risk` |
| Robustness, resource limits and the benchmark command | `mise run test:robustness` |

Each Go test file has one entry in the [tier list](../scripts/go-test-tiers.txt).
Use `local` or the area name following `test:` in the table. Update the list
when a file is added, moved or removed. `mise run test:tiers` validates it on
every host, including files excluded by build tags. To inspect the selected
commands without running tests, use `python3 -B scripts/go_test_tiers.py -plan`.
The selection follows the target's Go build constraints and includes all
subtests of a selected root.

For a local edit, run a named regression, for example
`mise run test:focus -- ./internal/sem TestCacheEngineTracksCompanionContents`.
Go is the host for both engines. Many Go tests run the default Rust
companion through real searches or corpus fixtures. Tests that exercise the
frozen parser directly include `TestGoDeclarationsLostAgreesWithCleanParses`
and the subprocess crash check `TestRAssignmentChainIsBoundedNotFatal`.
Both stay in the full suite.

On macOS and Linux the full mise Go tasks give the CLI and semantic test
binaries a private, read-only copy of the companion. Each binary hashes its
copy once during setup and removes it on exit. Explicit replacement paths
still use content hashing. The setting `ENTIRE_GRAPH_TEST_PIN` is consumed
only by test setup. On macOS the Git-heavy test packages also shorten the
default system temporary path to reduce repeated filesystem checks. A custom
`TMPDIR` is preserved.

Engine code must not gain new `unwrap` or `expect` calls outside tests.
`scripts/unwrap-allowlist.py check` compares the calls in
`rust/graph-core/src` with `rust/graph-core/unwrap-allowlist.txt`, a count
per file, and fails when a file has more calls than its entry or fewer.
Handle the missing case in new code. After removing calls, run
`python3 scripts/unwrap-allowlist.py update` so the list only shrinks.
`mise run lint:rust` (part of `check`) and the security workflow run the
check. The security workflow also runs `cargo deny` against
`rust/graph-core/deny.toml` for advisories, licences and sources, and
`scripts/cargo-deny-canary.py` proves the policy fails on a seeded
advisory and a seeded licence.

Without mise, build the companion and CLI in the repository root. Test
binaries live in temporary directories, so pass an absolute path to the
trusted companion for direct Go tests. On Windows append `.exe`.

```sh
python3 scripts/graph-core.py build
go build -o entire-graph ./cmd/entire-graph
python3 scripts/graph-core.py smoke
python3 scripts/graph-core.py test
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test -timeout 30m ./...
```

The provider fixtures in `internal/sem/testdata/fixtures` and the change
parser fixture in `internal/sem/testdata/rust-change-parser.golden` record
Rust output. Every worker-order case records its stream in its own file,
`internal/sem/testdata/streams/<test name>/<profile>.ndjson`, where the test
name is the full subtest path: the header, then every record sorted, one per
line. The provider, mixed-language and Vue helpdesk examples keep their
full-profile streams in record order in `testdata/rust-*.ndjson.golden`.
Neither form keeps the header fields that describe the provider build or the
temporary checkout rather than the fixture: the identity revision, schema
and provider versions, capabilities, schema features, grammar pins, the
relation set, and the repository root and key. The commit and tree stay, with
a non-empty value replaced by `<git-id>`, so a committed-tree stream still
differs from a working-tree stream. A revision bump therefore changes no
expectation, and a change to one language's output changes only the files of
fixtures with that language.

These checks include diagnostics and relation evidence. A mismatch names the
fixture and its file, prints the command that records it, and lists the
records only the expectation has (`-`) and only the stream has (`+`).
After a passing run, every stream expectation of a top-level test that ran
with all its subtests must be a file that test read or wrote: a file left by
a renamed or deleted subtest or profile fails the run and is named. This
holds for the whole package and for a run narrowed to whole tests, such as
`-run '^TestX$'`; a run that selects subtests or uses `-skip` does not check
it. A test the platform does not build leaves its expectations to the
platforms that build it. `TestStreamExpectationsHaveTests` fails on an
expectation whose top-level test no test file declares, on any platform.
Review the output before accepting a change. `-update-streams` rewrites the
stream expectations of the tests that run, both the files under
`testdata/streams` and the three representative streams, and no other golden
file; it also deletes the leftovers of the tests that ran completely.
`mise run update:streams` builds the companion and runs the whole package
with it, so it records every fixture a change touches, rewrites the rest
byte for byte and deletes the leftovers; arguments after `--` reach
`go test`, so the printed `-run` pattern records one fixture. The
first command below is the same without mise. `-update` also rewrites the
stream expectations, together with the other golden files, as in the second
command.

```sh
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test ./internal/sem -update-streams
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test ./internal/sem \
  -run '^(TestProviderGoldenSnapshots|TestRustChangeParserGolden)$' -update
git diff -- internal/sem/testdata
```

Goldens record what the engine does, not what is right. The ground-truth
checks in `internal/cli/groundtruth_test.go` score the engine against answers
that `internal/groundtruth` derives from its own generated fixtures: a seeded
layered TypeScript and Python module graph in which every module reuses the
same function names, and a fixed list of call shapes with the CALLS edges that
must and must not exist. They compare import edges, call edges and
`impact --depth all` dependents exactly. A known wrong answer is listed in
`internal/groundtruth/gaps.txt`; when a change fixes it, the test fails until
the entry is removed. Record a gap only for a wrong answer `main` already
gives, never for a regression a change introduces.

The fixture corpus in `internal/corpus/testdata` holds about 1,800 small
fixtures, each exercising one behaviour, with a golden rendering of the
committed-tree snapshot beside each and a `.gap` note where the recorded
output is known to be wrong. `TestCorpus00` to `TestCorpus15` run it in
`go test`, one top-level test per CI shard. A parser or resolver change that
moves a fixture's output fails it until the golden is regenerated and
reviewed; see that directory's README.

A regenerated golden passes whatever it removed. On draft and ready pull requests,
CI replays the corpus through builds of the merge base and head
in all three profiles. The `merge-base compare` check fails when a symbol or
relation recorded at the merge base is absent at the head and not listed, with
a reason, as an intended removal. Wait for it to pass before marking a parser
or resolver change ready. Run `mise run compare:merge-base` locally only to
reproduce a CI failure. See `tools/mergebasecompare/README.md`.

```sh
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test ./internal/corpus \
  -run 'TestCorpus[0-9]+/corpus/case-0239$' -update
```

## Component support

Rust indexes Svelte scripts and Astro front matter by default. The Go
fallback retains their inventory. Both engines parse Vue scripts.
`TestComponentScriptEngines` checks both engines across analysis profiles.

Rust preserves the Svelte component and Astro document IDs. It adds an
Astro component symbol, script declarations and relations, including links
from template tags to imported components. Script imports and direct calls
in these two formats include line numbers in the full profile. Existing
JavaScript, TypeScript and Vue import records retain file-level evidence
for compatibility. Mixed default and named imports bind in all five formats.

For JavaScript and TypeScript symbols, `neighbors` and `impact` also check
component text for possible missing callers. This scan keeps nested browser
scripts and non-JavaScript blocks visible. It skips recognized leading
Svelte scripts and Astro front matter in successfully parsed files. A
Svelte script after markup can still trigger a warning even if its calls
appear in the graph.

## Script language coverage

The default Rust engine adds semantic support for Common Lisp, DreamMaker,
Robot Framework and GDScript. The Go fallback keeps `.lisp`, `.dm` and
`.gd` in inventory and labels `.dm` as DM. Rust uses DreamMaker for
both `.dm` and `.dme`. See [language support](language-support.md) for
shared extension handling and extraction details.

Native release checks run `TestScriptLanguageEngines`,
`TestScriptSharedExtensions` and `TestScriptNativePaths` to cover both
engine profiles, shared file extensions, CRLF and platform paths.

## Rollback and caches

With `ENTIRE_GRAPH_ENGINE` unset, empty or set to `rust`, analysis requires
a working companion. An explicit `ENTIRE_GRAPH_RUST_BINARY` takes
precedence over sibling discovery and the embedded copy. Set `ENTIRE_GRAPH_ENGINE=go`
to select the frozen Go implementation explicitly. It works without a
companion and receives no new graph features. Unset the variable to return
to Rust.

The engines use separate cache keys, including for SQLite stores: every
key names the engine that wrote it. A release running the companion it
bundles keys on that name and the identity revisions alone, so upgrading
keeps the caches no moved revision covers. Development builds and an
`ENTIRE_GRAPH_RUST_BINARY` companion also key on a digest of the
executable, so replacing it with different bytes causes a cold lookup.
Changing engines always does. Rebuild the
selected engine's committed index before using `store` or `context`.
Switching back requires no deletion or migration.

Record the selected engine alongside the identity revision when comparing
snapshots from different builds. The revision is shared by both engines.
For example, Rust qualifies a Perl subroutine as `Org::Tools.ping`, while
the Go fallback retains `ping`. Rebuild references when switching engines.

## Release targets

Native release archives contain both executables for Linux and macOS
on amd64 and arm64, and Windows on amd64. Windows arm64 releases end
with this change because there is no supported native Rust companion
for that target. See [Operations](operations.md) for packaging details.
