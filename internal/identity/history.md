# Identity revisions before the split

Until core revision 61, Graph had one global identity revision for every
language, `IdentityRevision` in `internal/sem/provider.go`. Its last value was
60. Since then each language has its own revision under `revisions/languages`
and shared changes bump `revisions/core`, which continues the global counter.
The notes below record why each global revision was bumped.

Revision 60 (trail #3480): an OCaml `let () = ...` or `let _ = ...`
binds no name and is no longer a function named after the first value
in its body, so a real `main` beside `let () = main ()` keeps its plain
ID. Rake tasks, declarative Ruby tests, Zig tests and class static
blocks become symbols, and top-level calls leave from the file. On the
Rust engine a Rakefile is Ruby rather than inventory-only Rake, so its
document symbol gives way to Ruby symbols, and *.rake files are read.
Revision 57 is held by another trail.

Revision 59: Objective-C methods are qualified by their full selector,
`Cache.moveLayout:intoGroupType:` instead of `Cache.moveLayout`, so
methods with keyword parameters re-key and lose their `#sig:` suffix.

Revision 58: ArkTS (.ets) and Luau files the TypeScript or Lua grammar
rejects are read through their dialect grammars, so their declarations
are recovered whole: an ArkTS struct is a class with its members, and a
Luau local function is `helper` rather than `helper<T>`. A Lua local
function takes its name from its identifier node.

Revision 56: Gradle task registrations use the declared task name and
task kind instead of a synthetic register function.

Revision 55: Python, JavaScript, TypeScript, Kotlin and PHP signatures (defaults,
decorator arguments, recovered declarations) show a redaction marker in
place of credential values: literals under a credential-named binding,
key, pair or read fallback, or with a credential's shape. HCL settings
with a URL password containing `/`, a scheme-less DSN, a computed key or
a credential line in a heredoc are redacted too. IDs are unchanged (the
ID digest uses the signature as written), but cached snapshots of the
same tree must not keep serving the credential values the old
signatures carried. Development builds of this change wrote caches under
revisions 39, 48 and 53, which are therefore not reused.

Revision 54: identifiers outside ASCII are read whole. The Rust engine
masks non-ASCII identifier characters before parsing, so grammars that
accept only ASCII or Latin-1 names (SQL, Elixir, Haskell, OCaml,
Kotlin, Scala, Ruby constants) no longer drop or mangle declarations
such as `CREATE TABLE 订单` or `let café_total`, and phantom symbols
left by those parse errors disappear. ASCII and already-correct
non-ASCII IDs are unchanged, and letters of scripts without case read
as capitalised wherever case tells types from values. Development
builds of this change wrote caches under revisions 45 and 51, which
are therefore not reused.

Revision 52 (trail #3580): a PowerShell function's scope modifier
(`script:`, `global:`, `local:`, `private:`, in any case) is no longer
part of its name. `function script:Write-Log` is the function
`Write-Log`, so its symbol ID and qualified name drop the modifier,
and so do the names of functions nested in it. The modifier stays in
the symbol's signature as written. Calls written with a modifier
(`script:Write-Log`) resolve to the bare name.

Revision 47 (trail #3459): the Rust engine no longer turns attributes
or locals into symbols, and no longer drops a declaration behind an
attribute. An Objective-C class, implementation or protocol after
`__attribute__((...))` is named by its own identifier instead of the
attribute's argument; a C or C++ attribute (`__attribute__`,
`__declspec`, `alignas`, `[[...]]`) no longer yields a symbol or hides
the declaration it decorates; a Swift `let`/`var` inside a function,
accessor or closure is no longer a field. Relations change with them:
unbound bare calls resolve only to names in scope (Python star imports
honour __all__ and private names; Go builtins, parameters and locals
never bind elsewhere) and one-line members do not call each other.
Development builds of this change wrote caches under revision 41,
which is therefore not reused.

Revision 46: the Rust engine decodes UTF-16 and UTF-32 sources with a
byte-order mark, and Windows-1252 sources, before parsing. Such files
gain the symbols of their UTF-8 twin, Windows-1252 identifiers keep
their accented letters (re-keying their IDs), and a source whose mark
its bytes contradict reports E_UNSUPPORTED_ENCODING instead of a parse
error. Search caches also record which files carry a byte-order mark.
Development builds of this change wrote caches under revision 40, which
is therefore not reused.

Revision 42: Kotlin declarations that the grammar read as annotated
expressions (stacked annotations, or one annotation in some contexts)
are recovered, so their classes reappear and their former free
functions become methods. PHP enums that declare a constant parse,
keeping the enum's later members and publishing the constant as a
variable. Unchanged source yields different symbols and IDs, so cached
snapshots and records must not be served.

Revision 38 invalidates cached Rust snapshots that list a MATLAB .m file
as Objective-C or a GLSL or Forth .fs file as F#, with a parse failure.
The Rust engine now reads the source of these shared extensions.

Revision 37: HCL block signatures stop at the block header and
secret-shaped top-level settings show a redaction marker. IDs are
unchanged, but cached snapshots of the same tree must not keep serving
the credential values the old signatures carried.

Revision 36: the Rust engine names Go methods on generic receivers
after the receiver type, so `func (q *Queue[K, V]) Push` is `Queue.Push`
rather than `V.Push`, and `Box[T]` methods are `Box.Get` rather than
`Box[T.Get`. The frozen Go engine keeps the old names.

Revision 35 invalidates cached snapshots that record a C++ header's
`typedef Array(void) Array;` (a function-like macro in type position)
as a parse failure. The Rust engine now parses it as C does.

Revision 34 adds symbols for Pascal and Delphi files.

Revision 33 invalidates cached Rust snapshots that list .cob files
as inventory only or report Fortran as unsupported. The Rust engine
extracts COBOL and Fortran symbols and relations from unchanged source.

Revision 32: VB overload identities include continued parameter lists.
Earlier preview builds indexed both Save(Integer) and Save(String) as
"Sub Save(" when the list began on the next line. Existing snapshots
of that same tree must not serve those IDs. Parallel preview branches
use distinct revisions to avoid sharing incompatible records.

Revision 30: Rust script declarations replace inventory and change
package-qualified Lisp IDs. Parallel language branches reserve
distinct revisions because the same source tree can be indexed
by different Rust builds. This key is shared by both engines.

Revision 28: Rust hardware declarations replace Verilog inventory
records. The shared cache epoch matches the standalone writer.
Values 20–27 identify other independently distributed parser changes,
so reusing one would permit stale snapshots across builds.

Revision 26: Rust Solidity declarations replace generic inventory symbols.

Revision 24: Qualify Rust Perl subs by their package and Dart methods by their owner.

Revision 23: Rust now scopes methods under Kotlin objects, JavaScript objects and TypeScript mixins.

Revision 22: Dart methods now use the enclosing extension type in their Rust IDs.

Revision 21: Arduino and Metal documents now yield C++ symbols,
and Verilog modules in .v files no longer have V document IDs.

Revision 20: the Rust preview retains Unicode in Markdown section IDs,
suppresses headings in comments and metadata, and indexes whole sections.

Revision 19: the Rust preview now uses the same quoted and unnamed
SQL index IDs as Go. Rebuild snapshots with CockroachDB syntax support.

Revision 18: drop phantom HTML and Vue elements from bound and data
attributes. Vue snapshots gain script symbols, imports, calls, types,
inheritance, events and Vuex relations.

Revision 17: libc++ headers and Python template strings can now
yield declarations and relations missing from older snapshots.

Revision 16: a decorated Python function or class starts at its first
decorator, and a C++ template at its outermost `template<...>` head,
instead of at the `def`/`class` line or the declaration after the head.
Start lines, body hashes and fingerprints change for unchanged source, so
revision-15 records must not be served.

Revision 15: Markdown extraction tracks fences, so a `# comment` inside a
code fence is no longer a phantom `section`, and a closing fence is no
longer a second `code_fence_N_text`. Removing those renumbers every later
`code_fence_N` in the file.

Revision 14: Go GraphQL request literals add service relations to
snapshots of unchanged source. Invalidate cached graphs missing them.

Revision 13: PostgreSQL implicit table aliases named qualify now parse
without an error (#439). Invalidate cached failures for unchanged SQL.

Revision 12: SQL is parsed by tree-sitter-sql v0.3.13 (internal/sem/grammars/sql)
instead of a March 2025 snapshot. Schema-qualified ALTER TYPE and DROP
INDEX and EXTRACT(field FROM ...) now parse, so migrations flagged before
yield their declarations, and recovery in files that still have syntax
errors changes which declarations survive.

Revision 11: a bare `&` in JSX text ("Terms & Privacy") or in a JSX
attribute string (`href="/s?q=1&page=2"`) no longer fails the parse of a
.tsx, .jsx or .js file (issue #409). Those files parsed with an ERROR node
before; they now parse cleanly and may yield declarations and relations the
recovered tree lost. The caches are keyed on the source tree, so revision-10
records would keep serving the E_PARSE_ERROR.

Revision 10: Rust is parsed by the vendored tree-sitter-rust v0.24.2
grammar, regenerated at ABI 14, instead of the older one bundled with
go-tree-sitter.

Revision 9: only HCL `block` nodes become symbols. A Rust, Scala or Elixir
block holding a bare identifier (`{ n }`, `(x)`) was emitted as a block
symbol named after that identifier, which then showed up as a caller of
the enclosing function. Snapshots cached under revision 8 still hold them.

Revision 8: recover PostgreSQL identity columns, named CHECK constraints,
and DO blocks with LANGUAGE clauses while preserving static declarations.
Stop treating identifier prefixes as constraints. Invalidate cached partial
snapshots so previously excluded migrations are indexed for unchanged trees.

Revision 7: repair Swift 0.7.4 conditional attributes, ownership switches,
multiline constraints, type-body and switch-prefix diagnostics, comment
lookahead, compilation conditions and directive-prefixed macros. Recovered
declarations and relations must invalidate snapshots built by the unpatched
grammar.

Revision 6: Swift is parsed by the vendored tree-sitter-swift v0.7.4
grammar instead of go-tree-sitter's 0.5.0 one. Files that failed to parse
before (freestanding macros such as `#expect`, newer syntax) now yield
different declarations, and the caches are keyed on the source tree, so
revision-5 records must not be served for them.

Revision 5: Julia declaration headers replace body-laden signatures.
Same-name overload IDs hash the signature, so their #sig: suffixes change
even for unchanged source. Consumers must refresh snapshots and recompute
persisted entity deltas under the corrected parser rules.

Revision 4: the same correction for Swift, Kotlin, Rust and PHP, whose
nested callables are local functions / block-scoped items / namespace
functions rather than members of the enclosing type. Revision 3 shipped
the Python half; a build carrying only that half wrote records under the
revision-3 namespace, so these four need their own bump to stop those
records being served for the languages they do not cover.

Revision 3: Python nested callables are qualified by the enclosing
CALLABLE rather than the enclosing class, so a helper defined inside a
method is `C.m.helper` (kind "function") instead of the phantom member
`C.helper` (kind "method"). This re-keys every Python nested-callable
symbol, and it un-keys the `#sig:` suffixes that the phantom forced onto
real same-named members.
