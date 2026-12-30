# Signature type binding on Metal

The full-profile [signature pass](../../rust/graph-core/src/next/link/signature.rs) uses a [Metal kernel](../../rust/graph-core/src/next/gpu/bind.metal) to find type declarations and select workspace targets for `USES_TYPE`, `PARAM_TYPE` and `RETURNS_TYPE`. The original Rust pass still owns grammar-specific type positions, import precedence, generic shadowing, diagnostics, confidence, evidence, incremental capture and output order. Fast indexing does not run the full signature pass.

## Data and semantics

[The adapter](../../rust/graph-core/src/next/gpu/bind.rs) copies a spelling once for each distinct workspace type name. Each spelling points to its declarations in workspace order. A candidate carries a file, language and directory ordinal. Spare bits encode the language and TypeScript ambiguity rule. A request-local open-addressed table supports device lookups. A hash match alone never chooses a target. The kernel compares the actual bytes.

Each lane scans a bounded ASCII signature, parameter or return fragment with the shared identifier convention. It looks up each word, removes duplicates and returns the following decisions.

* A declaration in the source file wins. The first local declaration in workspace order wins a tie under the ordinary policy.
* A unique workspace declaration gives a name-only target.
* Several declarations with a unique sibling in the same directory give a package target. The remaining cases are ambiguous.
* TypeScript keeps syntax-derived positions. A bare name with multiple declarations needs exactly one in the source file. Only the choices for actual syntax sites are consumed. An explicit type path keeps its normal module resolution.
* A cross-language bucket or a bucket over 256 declarations retains its spelling for CPU resolution. A qualified name, binding, generic or language-specific precedence rule still goes through the normal resolver.

The host sorts the at-most-eight matching names per fragment to preserve the original ordered traversal. The selected ordinals directly identify the existing symbol records. An accepted empty row is a definitive negative lookup for the plain signature scanner. Unsupported syntax and lexical rules are handled by the original pass. A fragment over 512 bytes, a non-ASCII fragment, a ninth distinct matching name or more than 64 hash probes falls back without publishing a partial result.

## Bounds and validation

Automatic selection starts at 32,768 fragments. A device submission carries at most 262,144 fragments or 16 MiB of fragment bytes. The shared ordinal space across chunks allows compact result storage. The dictionary has at most 1,048,576 declarations and 32 MiB of spelling bytes. The plan also caps file and symbol mappings and retains at most 16,777,216 matching ordinals. [The Metal host](../../rust/graph-core/src/next/gpu/bind.mm) checks maximum buffer lengths, one eighth of the recommended device working set and command completion. If any command fails, the entire unpublished plan is discarded. Trace counters separate accepted queries and candidate hits from scans and binding decisions used by the emitter.

The focused Metal test exercises same-file order, directory selection, ambiguous and cross-language names, duplicate words, collisions, non-ASCII input, oversized name buckets, TypeScript ambiguity and per-fragment fallback. A direct replay of an Angular CPU snapshot supplied 15,205 type declarations from a 4,798-file sample of symbols. The device and independent CPU lookup agreed on 24,767 spelling hits and their scope choices across 23,507 accepted signatures. Repeating the query inputs twelve times crossed the chunk boundary and matched all 297,204 hits. The direct replay checks lexical lookup before import and syntax overrides.

The integrated debug companion produced byte-identical CPU and forced Metal snapshots for a 13-file C, Go, TypeScript, Rust and Python fixture with imports, generic shadowing, duplicate declarations, overflow and Unicode cases. Full indexing emitted 60 symbols and 136 relations, including 32 `USES_TYPE`, 24 `PARAM_TYPE` and 10 `RETURNS_TYPE`. The device accepted 33 of 35 fragments. Fast indexing also matched. A second seeded test varied type collisions and function arity in 36 C, Go and TypeScript files. Its full-profile snapshots matched across 2,340 symbols and 6,142 relations. Of 924 submitted signature fragments, 790 were accepted and the rest used the CPU.
