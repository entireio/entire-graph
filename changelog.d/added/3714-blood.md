Added semantic Blood (`.blood`) support in the Rust engine using the vendored
official tree-sitter grammar from `anomalyco/blood` (`editors/tree-sitter` at
`e9ec084ace7ea0442ae6fa4fbd5e281c27aa6a51`, ABI 14), with its own identity
revision (`blood: 1`). Extracts namespaces, functions, methods (including
namespace-qualified companions), structs/fields, enums/variants, traits, impls,
type aliases, constants, services, layers, bundles, `test`/`prop` blocks, and
`package.blood` dependencies; resolves intra- and cross-file calls, receiver-typed
method calls, `IMPLEMENTS`/`OVERRIDES`, type uses, constructions, explicit and
implicit enum variants, `package.blood`/`workspace.blood` links, `needs`/`fails`/
`layer`/`provide` effect and service edges (with `impact` needers/providers for
services), and covering `TESTS` edges.
