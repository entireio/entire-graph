# C and C++ declaration extraction on Metal

The [C consumer](../../rust/graph-core/src/next/gpu/frontend/c.rs) uses Metal
token boundaries, declaration tags and delimiter mates. In fast mode Rust
maps tagged functions, typedefs and named aggregates onto the existing line
scanner's positions and signature rules. This preserves its treatment of
one-line functions and type tags in function bodies. The inventory publishes
a complete accepted file directly. The CPU declaration scanner runs only on
fallback. Import and relation processing still run downstream.

Ambiguous .h files, complex C++ scopes, attribute recovery, continued
directives, opaque directive bodies with braces or semicolons and invalid
token streams go through the usual CPU path. The C scanner and native
consumer share the predicate for grammar-based attribute recovery. Fallback
keeps the existing per-dialect tree reuse in
[Views](../../rust/graph-core/src/next/lang/c_family/views.rs).

Full mode accepts a narrower grammar for comments, whitespace and plain
literal includes. The [header consumer](../../rust/graph-core/src/next/gpu/frontend/header.rs)
also handles simple object macros. Files requiring a grammar tree for
declarations or diagnostics retain the CPU backend. A successful fast
projection alone never authorizes full mode.

## Fast scanner check on Linux

A local standalone probe used the production Metal kernels and Rust token
consumer on Linux tree `ac4266ccaf1cf79e8fb22ad3e0d86deac358ffb9`. It read
.c, .h, .cpp, .hpp and .cc blobs directly from Git, assigned C to .c and .h,
and applied the frontend size gate. Test-only code compared every accepted
file to the [CPU scanner](../../rust/graph-core/src/next/lang/c_family/headers.rs)
for ordered kind, name, first and last line, and signature.

| Step | Files |
| --- | ---: |
| Submitted | 59,196 |
| Structurally tokenized | 45,573 |
| Accepted in fast mode | 30,619 |
| Accepted .c / .h / .cpp | 18,830 / 11,785 / 4 |
| Files with a scanner difference | 0 |

The accepted input contained 288,774,136 bytes and produced 623,794 entities.
For the 30,597 accepted paths also present in the CPU fast snapshot,
language and per-file symbol counts matched. The probe considered 22 extra
paths absent from that snapshot. This experiment measures the declaration
stage. It does not check relation accuracy or benchmark end-to-end speed.

## Repeating the focused checks

Run on a Mac with Metal and the native build enabled. The device tests
return early without an available GPU. Verify the reported test names.

```sh
cargo test --manifest-path rust/graph-core/Cargo.toml --locked --offline \
  next::gpu::frontend::c::tests
```

Use the same built companion and immutable checkout for both modes. For
each profile compare the complete emitted streams, including diagnostics.
Verify the Metal trace has positive accepted counts for the language of
interest. Language 1 is C and 2 is C++.

```sh
export ENTIRE_GRAPH_NEXT=all ENTIRE_GRAPH_GPU_TRACE=1
for profile in fast full
do
  for mode in cpu metal
  do
    ENTIRE_GRAPH_GPU="$mode" "$GRAPH" --profile "$profile" "$REPO" \
      >"$OUTPUT/$profile.$mode" 2>"$OUTPUT/$profile.$mode.log"
  done
  cmp "$OUTPUT/$profile.cpu" "$OUTPUT/$profile.metal"
  grep graph-frontend "$OUTPUT/$profile.metal.log"
done
```
