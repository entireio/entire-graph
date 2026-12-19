# End-to-end source experiment

Source mode builds a compact graph directly from Git HEAD. It does not read
an exported graph, precomputed syntax facts, or a cache. Rust runs without
a Go process.

## Build and run

Use a 64-bit macOS or Linux machine with the repository's Go toolchain,
CGO, a C compiler and archiver, Rust 1.88+ and Python 3.9+. The pinned
`github.com/smacker/go-tree-sitter` Go module must already be in the local
module cache. The build script compiles its C sources offline. No grammar
downloads or dependency on the installed Entire CLI are required.

From the repository root, run these commands in the same shell.

```sh
set -eu
work=$(mktemp -d)
spike=bench/rust-core
bash "$spike/native/build.sh"
cargo build --manifest-path "$spike/Cargo.toml" --features source \
    --locked --offline --release --target-dir "$work/target"
rust="$work/target/release/rust-core"

repo=.
"$rust" --source "$repo" 8 query StreamSnapshot BuildProviderSnapshotWithOptions
```

Set `repo` to a trusted local Git repository. The positional worker count is
1–64. The executable supports the same count, `query`, `neighbors` and
`dump` operations as the [projection experiment](README.md). Every source
invocation rebuilds the graph. The original EGR1 input mode still works
without compiling the optional native adapter.

## What runs

1. List HEAD with `git ls-tree -rz`. Read all regular blobs with lowercase
   `.c`, `.h`, `.go`, `.ts` or `.tsx` extensions, including tests and vendored
   code. Each worker reads its own `git cat-file --batch` stream with lazy
   fetch disabled. Untracked files, symlinks, submodules, other extensions
   and working-tree edits are outside the experiment. There is no file
   count limit. Paths must be UTF-8. Tree-sitter offsets are 32-bit.
2. Each worker owns a native parser. The [C adapter](native/bridge.c)
   selects syntax nodes in preorder and returns their byte spans. It
   frees each syntax tree after walking it. The Rust executable calls it
   through a [small binding](parser/src/lib.rs). It uses the raw, unpreprocessed sources.
3. The [resolver](src/source.rs) copies retained names, infers lexical ownership, sorts by repository path, and
   builds the declaration and call indexes. The graph includes named
   functions, methods, types, and TypeScript variables holding functions.
   A file defines a declaration. Nested declarations get containment
   edges. Imports reference the written module or header string with
   delimiters removed. These module IDs do not identify resolved files.
4. Calls within named functions and methods look up a unique target by
   language and name, preferring the file, then its directory, then the
   whole project. Ambiguous names in the nearest populated scope remain
   unresolved. Bare calls target functions. Member calls target methods
   using only the final identifier. This misses package-qualified Go
   functions and can misidentify methods on different receiver types.
   Each resolved site contributes one edge. Recursion is preserved.
5. The existing compact graph stores both directions and supports
   deterministic two-hop traversal. IDs include byte offsets and are
   private to the spike. They are unsuitable for tracking edits.

The engine prints a `SYNTAX` line on stderr for every file whose tree contains
error or missing nodes. It still uses recoverable spans. The `INPUT` line
reports inventory, parsed file and byte counts and the number of affected
files. The `FACTS` line reports emitted relations and unresolved candidate
calls. Unresolved excludes indirect or top-level calls without an eligible
caller and names that are empty or invalid UTF-8. An unreadable Git object
or failed parser stops the command. The engine does not preprocess
kernel macros, load package configurations or type-check calls. Lexical
nesting is approximate, particularly for C typedefs with multiple aliases.
The public Go provider's schema, symbol identity, metadata, diagnostics and
broader relation set remain separate.

## Tests

```sh
cargo test --manifest-path "$spike/Cargo.toml" --locked --offline --features source
python3 "$spike/test_source.py" "$rust"
```
