# Native reference probes

These local checks create small synthetic Git repositories. They use independent compilers and language tools to read the references in each fixture. They do not load projects from disk or install dependencies.

From the repository root, with a matched pair of binaries in the current directory, run

```sh
python3 tools/phase2/oracles/check.py --bin-dir . --language Rust
python3 tools/phase2/oracles/dotnet.py --bin-dir . --language 'F#'
```

Omit `--language` to run every case in a script. Repeat it to select several languages. Both scripts write one NDJSON record per language. Each check records the Git tree, selected references and ordered snapshot digests. A nonzero exit requires inspection of the results, including missing tools, unstable old output, compiler disagreements and changes to public output.

## What is compared

Every case requires two identical cold, uncached full-profile public snapshots with routing off. The case then compares their raw bytes to a third snapshot with all families routed. The compiler chooses the target independently. Its traversal order can differ from the graph order, so only the selected references use order-independent comparison. Multiplicity and unresolved target IDs remain significant. Read `old_correct`, `next_correct` and `ordered_match` independently. A corrected target can change the ordered graph.

The examples use uniquely named definitions, two callers and two different targets where applicable. They are bounded probes. They do not prove language-wide correctness, performance or update parity. In particular, the Rust macro cases test whether a macro defined inside a sibling function can change either method call in a client.

## Reference tools

- Go uses the standard type checker. Rust uses compiler MIR. C and C++ use Clang declaration references. Objective-C and Objective-C++ use class selectors. Swift uses the typed AST.
- JavaScript and TypeScript use the TypeScript compiler's resolved signatures. Set `TYPESCRIPT_JS` to a local `typescript.js`, or use an installed VS Code, Cursor or `tsc`.
- Java, Kotlin and Groovy use static invocation targets from JVM bytecode. The pre-existing local `gradle:8.14.3-jdk17` image supplies the compilers and `javap`.
- Python, Ruby, Perl and Lua inspect named bytecode calls or operation trees in controlled examples. They do not determine behavior under dynamic rebinding. Protocol Buffers uses the message types of compiled descriptor fields.
- C#, Visual Basic, F# and Razor use CLR method tokens. MSBuild reads evaluated project references. XAML checks delegate binding to compiled CLR events for a custom class. This is partial evidence limited to those event signatures and handlers. It does not evaluate WPF rendering or loading. PowerShell resolves function calls through its command resolver.
- The latter script uses pre-existing local `mcr.microsoft.com/dotnet/sdk:8.0` and `mcr.microsoft.com/powershell:latest` images. The Docker runs use `--pull=never --network none` and only synthetic fixture data. Use a local Docker daemon.

## Template and related probes

```sh
python3 tools/phase2/oracles/templates.py --bin-dir . --image LOCAL_IMAGE
```

Use a local Docker image with Node, PHP and Ruby. The tool requires Vue's SFC compiler, Astro's compiler, Svelte, EJS, solc, ClojureScript and @apexdevtools/apex-parser under `/opt/templates/node_modules`. It uses TypeScript's compiler API (5.9) and @apexdevtools/apex-ls under `/opt/reference/node_modules`, the Ruby Liquid gem and Debian's Illuminate View package.

The Vue, Astro and Svelte checks use the TypeScript checker on each compiler's script output or TSX projection. They cover named functions in embedded scripts. EJS returns actual function names from its rendered template. Blade and Liquid exercise local template loaders and observe selected include paths. Solidity uses declaration IDs in the solc output. The Apex probe looks up class definition files using Apex LS. ClojureScript checks call targets in the emitted JavaScript. Only generated fixtures are provided to the containers.

## Selection among declarations

Run the supplemental cases with matching binaries and local toolchains.

```sh
python3 tools/phase2/oracles/bindings.py --bin-dir . --differences /tmp/graph-bindings
python3 tools/phase2/oracles/xaml.py --bin-dir . --image LOCAL_WPF_IMAGE
```

The binding cases use the declaration path and line to distinguish targets
with identical names. They include Go receiver types, Rust and TypeScript
imports, and numeric overloads in C++, Swift, Java, Kotlin and C#. The
optional output directory keeps generated inputs, compiler evidence and
all three raw snapshots on disagreement. Use a fresh location for each
build. Corrected compiler targets still return a nonzero exit when public
records change.

The XAML case requires a local .NET SDK image with its Windows Desktop
targeting pack installed. It builds a WPF project and reads event bindings
from the generated connector. It never launches the app.

Run `python3 tools/phase2/oracles/binding_updates.py --bin-dir .` to swap
the destinations of both callers in one edit. It asks the same compilers
for the targets on each tree, checks persisted snapshots against routed
rebuilds byte for byte and checks extraction reuse for unchanged files.
