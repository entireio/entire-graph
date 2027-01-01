# Header contexts and recovery views

[Extraction](extraction.md) owns the source view. [Linking](linking.md)
consumes the ordered facts after the worker releases its trees.

## Which tree can a reader use?

[Header extraction](../lang/c_family/declarations.rs) can refine a `.h` file's
dialect after inventory. [Views](../lang/c_family/views.rs) keeps one probe
result per C or C++ dialect for that extraction attempt. Classification,
namespace detection, attribute scanning and declarations share it. An
Objective-C expression that settles the dialect passes its probe tree and
masked bytes to [objective_header](../lang/c_family/extract.rs).

For full C++ extraction, collect type-parameter scopes from the first masked
tree before macro recovery can hide a binding. `Views::finish` publishes the
selected dialect's scopes. An empty scope list is conclusive. A missing list
allows an on-demand read. [Change keys](../extract/change.rs) require the
original bytes and matching grammar. If the worker has only a projected
tree, the key reader parses the original input.

## What belongs to the translation unit?

[Files::expand](../lang/c_family/imports.rs) uses the [shared path index](../link/modules.rs)
after aliases are registered. Each file remembers resolved include targets
and misses for the request. Each root gets its own ordered expansion.
An include splits the parent's source into segments. Enter a header once
per root and resume the parent at the include. This keeps later declarations
from affecting earlier lookups, including through nested or cyclic includes.

A directive refers to its file and ordinal in the immutable
[namespace facts](../lang/c_family/namespace_sites.rs). Keep those facts
alive and ordered through binding. [Definition lookup](../lang/c_family/bindings.rs)
searches the whole workspace because an out-of-line definition outside the
include closure can change the answer.

## Adding a recovery rule

[Recovery](../extract/reparse.rs) owns bounded traversal and retries.
Kotlin and Dart supply offset-preserving masks. PHP, Python and SQL implement
`Repair` in their family’s `repairs.rs`. Collect edits against the first tree
and validate each replacement in the clean retry. A failed retry or rejected
edit leaves the original tree in use. Different dialects, source projections
and retries can each require a parse. All trees and ordinals are request-local.
