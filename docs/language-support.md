# Language Support

This document separates semantic extraction support from deterministic filetype
inventory support. The `capabilities --json` output exposes both tiers:

- `supported_languages`: combined language/filetype names recognized by the
  provider.
- `semantic_languages`: languages with a parser-backed semantic extraction path.
- `inventory_only_languages`: filetypes recognized for stable file/document
  inventory, without claiming call/type/data-flow analysis.

Inventory-only coverage must not be counted as semantic-resolution parity in
competitive evaluations. It can count only for file discovery, document symbols,
and honest unsupported/degraded coverage reporting.

Default Go engine counts:

- Supported language/filetype names: 185
- Semantic languages: 37
- Inventory-only languages: 148

## Semantic Languages

- Bash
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
- Lua
- OCaml
- Objective-C
- PHP
- Perl
- Protocol Buffers
- Python
- R
- Ruby
- Rust
- SQL
- Scala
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

## Additional Semantic Languages in the Rust Preview

- Common Lisp
- DreamMaker
- GDScript
- Robot Framework

With the [Rust companion](rust-preview.md) selected, these four languages
join the semantic list above. The preview promotes Common Lisp and GDScript
from inventory, replaces the DM inventory label with DreamMaker and adds
Robot Framework. Run `capabilities --json` with the selected engine for its
current lists of languages and relations.

Common Lisp (`.lisp`, `.cl`, `.lsp`, `.asd`) indexes functions, macros,
generics, methods, classes, structs and packages. ASDF systems import their
file components. The scanner reads forms without evaluating macros.
Because OpenCL also uses `.cl`, the preview checks for an opening Lisp form,
block comment or reader conditional after blank lines and line comments.

DreamMaker (`.dm`, `.dme`) indexes type paths, procs and verbs and follows
`#include`, parent paths and `parent_type`. Maps and interface files are
outside this parser's scope.

GDScript (`.gd`) indexes script classes, functions and signals. It follows
`extends` and literal script paths in `preload` and `load`, including
repository-root `res://` paths. Godot scene files are outside this parser's scope.

Robot Framework (`.robot`, `.resource`) indexes tests and keywords. Resource
and Library settings create imports. Calls can match keywords in imported
resources, ignoring case, spaces and underscores. For `.resource`, the
preview requires a recognized Robot Framework section header.

All four parsers resolve direct calls in fast and full profiles. Dynamic
dispatch, generated names and runtime path expressions can remain unresolved.

## Inventory-Only Languages

- ABAP
- ANTLR
- ActionScript
- Agda
- AppleScript
- Arduino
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
- Blade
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
- Markdown
- Mermaid
- Metal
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
- Razor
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
- Solidity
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
