# Static and template target checks

Run from the repository root with an existing binary directory, locally installed Go, Python, Ruby, and preloaded tool images. See the [offline oracle inventory](../../oracles/README.md) for the JVM, .NET, WPF and JS template images. The reference image contains the Vue, Svelte, Astro, EJS, Blade, Liquid and TypeScript tools.

```sh
python3 -B tools/phase2/families/web/check.py --bin-dir "$bin" --image "$tag" --out "$work/fixtures" > "$work/fixtures.ndjson"
python3 -B tools/phase2/families/web/check.py --instance --bin-dir "$bin" --image "$tag" --out "$work/instance" > "$work/instance.ndjson"
python3 -B tools/phase2/families/web/stdlib.py --bin-dir "$bin" --out "$work/stdlib" > "$work/stdlib.ndjson"
python3 -B tools/phase2/families/web/cpython.py --bin-dir "$bin" --out "$work/python-stdlib" > "$work/python-stdlib.json"
```

The first command checks two same-named members on different classes, receivers or modules. XAML uses WPF-generated handlers with a second code-behind class as a decoy. MSBuild uses project references with identical basenames. Blade and Liquid use competing template locations. Python, Ruby, PHP and EJS execute only the tiny generated fixtures. The reference column identifies the particular compiler, runtime or loader. Use repeated `--language` flags to select a subset. The command exits nonzero for disagreements and tool errors.

The second command switches the 16 class or value receiver fixtures to locally constructed instances. Both callers use the local name `receiver` with distinct concrete types. The same reference tools determine the actual method declarations.

The third command uses the local Go toolchain's source importer to type-check selected complete standard library packages. It compares distinct call pairs whose declarations have bodies in the package. Repeated calls count once, closures belong to their surrounding declaration, and a generic method is represented by its origin. Interface declarations without bodies are excluded. A static implementation candidate can therefore appear as an extra relative to this criterion.

The fourth command uses CPython 3.11+ with instruction positions enabled. It compiles source bytes from the local standard library without loading the target modules as a reference. The measured population is same-file bare calls between module-level, undecorated functions with a single apparent binding. Each reference needs a matching global load and call opcode in the caller’s code object at the exact AST positions. Nested functions, lambdas, generators, dynamic changes to global bindings and cross-file resolution are outside this comparison. A nested call attributed to the enclosing declaration may therefore appear as an extra.

Each run writes independent graph snapshots to a private output directory. All four commands use fresh full worktree snapshots, two with routing off and one with routing set to all. They never run code from the standard library inputs or a user repository under test. Record the binary and image identities alongside the output for each comparison. These small probes cannot certify a language's full semantics.
