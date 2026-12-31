# Source trees, scopes and call sites

[TreeReader](../lang/mod.rs) selects the family from the file or embedded
language and passes its call policy through preparation and retries. A
grammar can serve multiple languages. Rattle, for example, explicitly
[shares Rust’s rules](../lang/rattle/call_policy.rs).

## How long can a tree live?

The [parser](../extract/mod.rs) collects source positions while the tree is
alive. A worker can retain a clean original view through symbol assignment
and then project owned facts. Tree handles stay in that worker. Masked,
recovered and synthetic sources may need a separate read when a consumer
needs different bytes, offsets or grammar. See [source views](views.md).

[LocalFacts](../facts/model.rs) allocates projections on demand. A completed
empty scan is conclusive. Leave the slot unset on failure or timeout.
[Local bindings](../extract/local_bindings.rs) stores sorted use positions
and lets each consumer take its scopes, field declarations or constant
sites independently. [JavaScript](../lang/javascript/scopes.rs) and
[Python](../lang/python/scopes.rs) own their lexical rules. Retain shared
summaries through [linking](linking.md) when several consumers need them.

## Adding a call policy

Define `rules(language)` in the family’s `call_policy.rs`. The
[registry](../../../build.rs) selects the family. Use the default for
unhandled dialects. [Shared traversal](../extract/call_sites.rs) maintains
source order and binding lifetimes. Families decide which subtrees to
mask, which validation facts to collect for measured exports and how to
preserve scanner syntax. A mask must preserve byte positions and line
breaks. [Go](../lang/go/call_policy.rs) can rule out routes only after
inspecting a clean tree, including calls inside pruned interface types.
[Haskell and OCaml](../lang/functional/call_policy.rs) keep original
application offsets because their scanners can shorten comments and strings.

When at least two decoded files exceed half the parser input limit, the
[extraction scheduler](../scheduler.rs) assigns all files at least one eighth
of that limit to one worker, largest first. Other workers continue through
smaller files. The first worker joins that queue when it finishes the large
files. Only job references move, keeping results and timeout retries in
inventory order. This limits overlapping large syntax trees without imposing
a process memory limit.
