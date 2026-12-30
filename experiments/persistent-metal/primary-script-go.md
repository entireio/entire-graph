# Structural parsing for Go and JavaScript families

The cooperative Metal lexer returns declaration tags, exact UTF-8 byte spans,
and paired delimiters. The device eligibility filter now passes simple
functions and methods through. The Rust adapters check a complete file before
publishing its rows. They reject unsupported tokens or ambiguous syntax and
let the ordinary grammar handle that file. No CPU grammar tree is needed to
extract an accepted file.

## Go

The adapter accepts imports and aliases, repeated constants in groups, named
slice and map types, qualified embedded fields, tagged fields, and a bounded
set of functions and methods. Function bodies can be empty or return one
literal. Calls, control flow, selectors, composite literals and shadowing
remain on the grammar path. The device checks for common unsupported body
patterns early, with indentation for control words so the Apache license's
“for the specific language” does not cause a false rejection.

During extraction the adapter records field types, embedding, slice elements,
pointer receivers and result types by source byte offset. Once the ordinary
declaration writer assigns final symbol IDs, the adapter publishes the same
dispatch representation as a tree walk. Package route analysis still requests
a tree when an active sibling needs it. Measured-site exports bypass native
parsing as before.

## JavaScript and TypeScript

The adapter supports static imports, re-exports, primitive and string union
type aliases, class fields, simple functions and methods, and exported
Angular classes with literal decorator metadata. The metadata reader accepts
bounded literal arrays and objects with static keys. It rejects interpolation,
calls, spreads, computed keys and closures. Decorators do not become part
of the exported class signature. Function arguments, returned types and
qualified method names use the ordinary entity representation. Measured-site
exports, flow-sensitive code and unsupported syntax take the existing route.

## Reproduction

On a Metal-enabled macOS build with the parser dependencies configured, run
these filters from `rust/graph-core`.

```sh
cargo test --bin standalone-graph next::gpu::frontend::go::
cargo test --bin standalone-graph next::gpu::frontend::script::
cargo test --bin standalone-graph next::gpu::frontend::kernel_tests::
```

Use the end-to-end benchmark for whole-graph equivalence and wall time.
A structural pass by itself does not count as accepted extraction.

The opt-in `native_projection_directory_parity` test takes a flat source
directory in `ENTIRE_GRAPH_GPU_SCRIPT_FIXTURE`. Give each `.go`, `.ts`
or `.js` blob a unique basename and retain the extension. Run once per
corpus. This bypasses the early byte filter and checks every complete
projection against the CPU grammar, including private declaration metadata,
import sites, call masks, and the Go dispatch table after ID assignment.

```sh
ENTIRE_GRAPH_GPU_SCRIPT_FIXTURE="$fixture" ENTIRE_GRAPH_NEXT=all ENTIRE_GRAPH_GPU=metal \
  cargo test --bin standalone-graph native_projection_directory_parity -- --ignored --nocapture
```

A first sweep found ten Go bodies where a period inside a comment or string
caused the CPU to install an empty selector plan. The adapter now records
this distinction and a focused test covers a string-returning version method.

### Local direct parity results

Both directory runs passed after the selector-plan fix. The source sets include
vendor and test files. The fixture stores one uniquely numbered file per
nonempty blob up to 128 KiB and skips the production eligibility filter.
These are extraction counts before production file policy and repository
linking. The ordinary CPU parser handles the remaining files.

| Tree | Input files | Native projections | Declarations | Mismatches |
| --- | ---: | ---: | ---: | ---: |
| Kubernetes `10a71e9e0e09`, Go | 15,105 | 1,549 | 18,913 | 0 |
| Angular `e7566c3c4755`, JS and TS | 6,182 | 906 | 1,403 | 0 |
