# Ordered linking and member resolution

[The link coordinator](../link/mod.rs) builds one module graph per request.
Registration runs before binding so every file sees the same route masks.
Observers see each contribution before the writer can collapse duplicates.
Keep the module graph alive through signatures and member reads. Release link
inputs only after observers and configuration edges finish.

## Where parallelism is safe

- [Binding workers](../link/bind.rs) resolve ordinary imports and prepare
  [source views](views.md). A rendezvous channel holds each worker to one unpublished
  file. [The workspace owner](../link/workspace.rs) emits import evidence,
  advances flow boundaries and joins paired Svelte views in inventory order.
  Files already prepared for namespaces or inheritance use those bindings.
- [Signature resolution](../link/signature.rs) visits uses, parameter and
  return types, then test conventions. Preserve pass order and path order
  within each pass. SCIP type sites stay on the writer thread beside their
  relations so worker queues never accumulate vectors of sites.
- [Ordered workers](../link/ordered.rs) have separate bounded queues. Each
  file ends with a marker, even when it emits nothing. Use `with_owner` for
  stateful lookups. Go member reads run on that owner because a package
  timeout belongs to its first consumer. Diagnostics follow file order.

## Adding member rules

[The registry generator](../../../build.rs) discovers optional
`lang/<family>/member_policy.rs` files. Return `Rules::default()` for
unsupported dialects in the family. [The shared pass](../link/members.rs)
owns traversal, candidate uniqueness, shadow checks and publication.
Families select field sources, payload spans, annotation syntax, constant
visibility and import callbacks. See [JVM](../lang/jvm/member_policy.rs)
and [PHP](../lang/php/member_policy.rs).

An import callback returning `None` permits ordinary lookup. `Some(None)`
means the import decided there is no target. Preserving that distinction
prevents accidental links to unrelated declarations with the same name.

[Java projection](../lang/jvm/scopes.rs) gathers lexical method modifiers
during the receiver walk. The [receiver index](../lang/jvm/java_receivers.rs)
takes ownership on first lookup, which can happen before the file's own
turn. After that turn it releases parameters and call sites while keeping
the declarations needed by later callers. Files with switch labels share
only their field and label maps with constant lookup.
