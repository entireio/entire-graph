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

The default Rust engine supports 188 languages and filetypes, including
44 semantic and 144 inventory-only languages. With `ENTIRE_GRAPH_ENGINE=go`,
Blade, Markdown, Razor and Solidity move to inventory-only coverage. Go lists
Arduino and Metal separately and omits Apex, Go Module, Liquid, PowerShell
and Verilog. This leaves 37 semantic and 148 inventory-only languages for
the Go engine.

## Semantic Languages

- Apex
- Bash
- Blade
- C
- C#
- C++
- CUE
- Clojure
- ClojureScript
- Dart
- Elixir
- Erlang
- F#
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
- Markdown
- OCaml
- Objective-C
- PHP
- Perl
- PowerShell
- Protocol Buffers
- Python
- R
- Razor
- Ruby
- Rust
- SQL
- Scala
- Solidity
- Swift
- TypeScript
- Vue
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
as a partial failure and keeps recovered symbols. Rust inventories Verilog
headers (`.vh`) and recognizes paired Verilog module or primitive declarations
in `.v` files. Other `.v` files retain the V classification.

Protocol Buffers support covers proto3 and legacy proto2 declarations,
including files that omit the syntax declaration, proto2 field labels, and
groups. Compatibility parsing preserves original source locations, signatures,
and hashes; genuinely malformed files still surface as partial failures.

Vue single-file components support JavaScript, JSX, TypeScript and TSX in
`<script>` and `<script setup>`. Script locations refer to the original
`.vue` file. An unsupported inline script language produces a partial failure
(`E_UNSUPPORTED_LANGUAGE`) and preserves the component and template inventory.
Template mentions can trigger a warning in `impact` and `neighbors`. They
do not count as calls.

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

Rust tests often live in the file they test. In the full profile, the Rust
engine finds items under `#[cfg(test)]` or `#[cfg(all(test, ...))]`, and the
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
test caller, and the helper is listed as a test helper, not a test to run. Files named `tests.rs`, `test.rs`, `*_tests.rs`
or `*_test.rs` are tests by path. The fast and syntax-only profiles emit no
`TESTS` edges, so they rely on file paths alone.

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
output for the same source. Rust also accepts `.mdx` alongside `.md` and
`.markdown`.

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
and enums. Fast and full profiles resolve static dot-sourcing and
`Import-Module` within the repository, including `$PSScriptRoot` paths.
Graph assumes the working directory is the repository root throughout
execution. Relative paths such as `./helpers.ps1` use this directory even
inside a dot-sourced script. `$PSScriptRoot` uses the directory of the
script containing the reference. Runtime directory changes are not modeled.
For a manifest import, the import edge targets the `.psd1` file. Graph
follows a literal `RootModule` or `ModuleToProcess` to find functions.
Without either key, Graph records the import without inferring a script.
It follows top-level dot-sources transitively and applies static
`Export-ModuleMember -Function` and `FunctionsToExport` restrictions to
module imports. Dot-sourced scripts share their caller's scope. Lookup
walks enclosing functions before file scope and compares command names
case-insensitively. Graph skips external
cmdlets, dynamic invocations and ambiguous targets. It never runs
PowerShell or loads installed modules.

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

## Inventory-Only Languages

The Rust engine records the module declaration in each `go.mod` file as
a Go Module symbol. It does not extract dependencies from the manifest.
The Go engine uses these files only to resolve imports.

- ABAP
- ANTLR
- ActionScript
- Agda
- AppleScript
- Assembly
- Astro
- Augeas
- AutoHotkey
- Awk
- BASIC
- BNF
- Babel Config
- Ballerina
- BibTeX
- Bicep
- Boo
- Brainfuck
- Bundler
- CMake
- COBOL
- CSS
- Cabal
- Ceylon
- CoffeeScript
- ColdFusion
- Common Lisp
- Coq
- Crystal
- D
- DM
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
- GDScript
- GLSL
- GameMaker Language
- Git Ignore
- Gnuplot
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
- LiveScript
- M4
- MATLAB
- MCFunction
- MSBuild Project
- Make
- Mermaid
- Mint
- MoonScript
- Mustache
- NPM Config
- Nim
- Nix
- Nu
- Objective-C++
- OpenSCAD
- Pascal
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
- Svelte
- TOML
- Tcl
- TeX
- Textile
- Thrift
- Twig
- V
- Verilog
- VCL
- VHDL
- Vala
- Vim Script
- Visual Basic .NET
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
