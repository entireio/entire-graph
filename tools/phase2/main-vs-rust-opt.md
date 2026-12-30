# Main vs. codex/ashtom-rust-opt across 66 repositories

Measured on December 30, 2026, with `origin/main` at `d41e0f0c9` and `codex/ashtom-rust-opt` at `a720bd07c`. The baseline is the fetched main branch. The candidate enables the new Rust engine for every language family. Both commits are pinned in the CSV.

[Raw measurements](main-vs-rust-opt.csv) · [Full profile](#full-profile) · [Fast profile](#fast-profile) · [MATLAB](#matlab-follow-up) · [Method](#method)

## Performance

The branch finished faster on 65 full and 52 fast runs. Linux and Kubernetes together account for 74.22 of the 94.23 seconds saved in fast mode. They were also faster in full mode. Across the suite, wall time fell in both profiles while aggregate CPU time rose. Peak memory fell on 37 repositories in full mode and 12 in fast mode.

| Profile | Metric | Lower | Equal | Higher | Median change | Sum across repos |
|---|---|---:|---:|---:|---:|---:|
| Full | Wall seconds | 65 | 0 | 1 | -38.3% | 1,180.56 → 680.23 (-42.4%) |
| Full | CPU seconds | 47 | 0 | 19 | -7.3% | 2,294.52 → 2,326.75 (+1.4%) |
| Full | Peak RSS | 37 | 0 | 29 | -2.1% | — |
| Fast | Wall seconds | 52 | 3 | 11 | -8.9% | 387.35 → 293.12 (-24.3%) |
| Fast | CPU seconds | 7 | 2 | 57 | +8.6% | 998.51 → 1,150.50 (+15.2%) |
| Fast | Peak RSS | 12 | 0 | 54 | +8.1% | — |

Negative changes indicate faster execution or lower memory use. The median weights each repository equally. Totals give larger jobs more influence. CPU time adds user and system time across threads. Wall time is elapsed real time. Each count includes even a one-tick change.

## Graph output

| Profile | Records | Main | Branch | Added | Removed | Changed with same key |
|---|---|---:|---:|---:|---:|---:|
| Full | Symbols | 6,864,008 | 6,865,951 | 4,008 | 2,065 | 887 |
| Full | Relations | 19,403,980 | 19,501,462 | 118,943 | 21,461 | 17,159 |
| Full | Partial failures | 29,853 | 29,792 | — | — | — |
| Fast | Symbols | 3,796,906 | 3,798,849 | 4,008 | 2,065 | 887 |
| Fast | Relations | 8,433,936 | 8,474,759 | 49,039 | 8,216 | 1,005 |
| Fast | Partial failures | 4,336 | 4,275 | — | — | — |

Additions and removals compare whole-repository symbol IDs and typed relation endpoints. Matched keys with different serialized records are counted separately. Net counts can hide simultaneous additions and removals. A change in counts alone does not establish greater or lower accuracy. The CSV includes partial failures, completeness labels and target-language counts for each build.

### Diagnostics and coverage

Both builds reported matching profiles, evidence limits, call resolution settings and skipped relation families on every pair. Fast mode reports shallow call resolution and skips 22 relation families. Full mode reports full call resolution and no skipped families.

**Full** had 2 new and 63 removed partial failure records when matched by file path and code within each project.

- kubernetes/kubernetes · cluster/gce/windows/testonly/user-profile.psm1 · E_PARSE_ERROR

- TextureGroup/Texture · Source/ASConfiguration.mm · E_PARSE_ERROR

**Fast** had 2 new and 63 removed partial failure records when matched by file path and code within each project.

- kubernetes/kubernetes · cluster/gce/windows/testonly/user-profile.psm1 · E_PARSE_ERROR

- TextureGroup/Texture · Source/ASConfiguration.mm · E_PARSE_ERROR

Cowboy emitted 151 fewer Erlang symbols in both profiles. In full mode, all 201 removed function IDs have a same-named function in the same file in the branch. For example, two signature-specific IDs for ensure_dynamic_buffer become one ID. Cowboy also reported 2,342 fewer calls in full mode and 2,344 fewer in fast mode. Correctness of individual changes requires separate review.

On cue-lang/cue, 1,581 CUE field IDs were removed and 1,865 added in full mode. Each removed ID still has a symbol at the same file and starting line. For example, version becomes language.version in cue.mod/module.cue. This illustrates how IDs can change even if definitions are still present.

## MATLAB follow-up

MATPOWER includes 1,780 .m files. Of 83.4 MB in those files, 77.1 MB are under data/. FieldTrip and SPM contain 5,341 and 4,931 .m files respectively. They have more MATLAB files, though fewer raw .m bytes. The table uses the actual MATLAB file and symbol counts reported by each engine. Durations and peak memory cover the entire repository.

The branch finished faster in both profiles on FieldTrip and SPM. It was slower in both full runs on MATPOWER, which had a larger peak memory reduction than either additional project. Both builds reported the same MATLAB file and symbol counts on each project.

The MATPOWER full-profile repeat reversed the order. The repeat and both additional repositories are separate from the 66-repository statistics. The [MATLAB measurements](main-vs-rust-opt-matlab.csv) include exact Git revisions and graph deltas.

| Project | Profile | MATLAB files | MATLAB symbols | Seconds | Time Δ | Peak MiB | RSS Δ |
|---|---|---:|---:|---:|---:|---:|---:|
| [MATPOWER/matpower](https://github.com/MATPOWER/matpower/tree/244995c665425097404df6e929fade55d53b7b3c) | full | 990 | 2,906 | 4.78 → 4.91 | +2.7% | 450.2 → 355.4 | -21.1% |
| [MATPOWER/matpower](https://github.com/MATPOWER/matpower/tree/244995c665425097404df6e929fade55d53b7b3c) | full repeat | 990 | 2,906 | 4.87 → 5.12 | +5.1% | 440.2 → 374.6 | -14.9% |
| [MATPOWER/matpower](https://github.com/MATPOWER/matpower/tree/244995c665425097404df6e929fade55d53b7b3c) | fast | 990 | 2,906 | 3.51 → 3.89 | +10.8% | 457.7 → 355.3 | -22.4% |
| [fieldtrip/fieldtrip](https://github.com/fieldtrip/fieldtrip/tree/1dc3bf1d56f7641564e4dc2e9427fd2fd3140c80) | full | 5,341 | 8,900 | 11.13 → 8.33 | -25.2% | 820.3 → 807.8 | -1.5% |
| [fieldtrip/fieldtrip](https://github.com/fieldtrip/fieldtrip/tree/1dc3bf1d56f7641564e4dc2e9427fd2fd3140c80) | fast | 5,341 | 8,900 | 7.27 → 7.14 | -1.8% | 824.6 → 816.8 | -1.0% |
| [spm/spm](https://github.com/spm/spm/tree/5c3c4ce854be266fd817e303c65aa7ef784abe84) | full | 4,931 | 9,753 | 9.68 → 8.11 | -16.2% | 507.0 → 489.8 | -3.4% |
| [spm/spm](https://github.com/spm/spm/tree/5c3c4ce854be266fd817e303c65aa7ef784abe84) | fast | 4,931 | 9,753 | 4.67 → 4.46 | -4.5% | 281.9 → 289.2 | +2.6% |

## Full profile

All pairs read main → branch. Time and RSS changes are relative to main. The last three columns show branch minus main.

| Language | Repository | Seconds | Time Δ | Peak MiB | RSS Δ | Symbols Δ | Relations Δ | Failures Δ |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Rust | [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep/tree/496a9db8afade4e21334133af92fabff15f7cf4e) | 2.89 → 1.27 | -56.1% | 109.7 → 115.4 | +5.2% | +1 | +640 | 0 |
| Rattle | [anthropics/rattle](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56) | 164.60 → 105.70 | -35.8% | 843.9 → 867.3 | +2.8% | +9 | +13,850 | 0 |
| Go | [kubernetes/kubernetes](https://github.com/kubernetes/kubernetes) | 171.99 → 52.69 | -69.4% | 1,112.0 → 1,052.2 | -5.4% | +13 | +5,430 | +1 |
| Python | [pallets/flask](https://github.com/pallets/flask/tree/49943b5a94413a530761350f04e896f76e8d620e) | 1.80 → 0.57 | -68.3% | 97.1 → 101.1 | +4.1% | 0 | +5 | 0 |
| JavaScript | [axios/axios](https://github.com/axios/axios/tree/e9c14fc86c19d0ae803f6b4f0cb318e6c94b1787) | 3.70 → 1.84 | -50.3% | 125.8 → 139.8 | +11.1% | 0 | +153 | 0 |
| TypeScript | [angular/angular](https://github.com/angular/angular/tree/e7566c3c475560616f97de2ab3c8f8d6f83be015) | 48.07 → 19.57 | -59.3% | 381.8 → 449.4 | +17.7% | +7 | +1,324 | 0 |
| Vue | [vuejs/vitepress](https://github.com/vuejs/vitepress/tree/82705dd4c47e349ca05fab497283b5fa618f43b7) | 1.91 → 1.15 | -39.8% | 117.0 → 140.0 | +19.7% | +2 | +70 | 0 |
| Astro | [withastro/docs](https://github.com/withastro/docs/tree/99848a79de4c68f570b424022dd2d7d6a69adab7) | 2.59 → 1.95 | -24.7% | 148.6 → 177.7 | +19.6% | +5 | +22 | 0 |
| Svelte | [sveltejs/svelte](https://github.com/sveltejs/svelte/tree/1ead99a38e67055c944c0eef58c4d2a7d51223e3) | 10.59 → 7.13 | -32.7% | 240.9 → 235.3 | -2.4% | +3 | +250 | 0 |
| EJS | [mde/ejs](https://github.com/mde/ejs/tree/f40249b8a853cf52d39f7183bda8b494002f83d8) | 0.50 → 0.36 | -28.0% | 66.0 → 61.6 | -6.6% | 0 | +20 | -9 |
| Java | [google/gson](https://github.com/google/gson/tree/e44a74aa314719656369f5f6773fe0d358f8a8cd) | 3.00 → 0.98 | -67.3% | 100.0 → 89.6 | -10.4% | +8 | -184 | 0 |
| Kotlin | [lysine-dev/okhttp](https://github.com/lysine-dev/okhttp/tree/4a67f2b6ccdd6679ebaf5a3d081322f2298ab543) | 8.88 → 5.56 | -37.4% | 174.3 → 168.0 | -3.6% | 0 | -22 | 0 |
| Groovy | [spockframework/spock](https://github.com/spockframework/spock/tree/16fda0ec990aded53f8462ad17f657af496183f3) | 2.73 → 1.22 | -55.3% | 128.4 → 115.9 | -9.7% | +97 | +482 | 0 |
| Scala | [typelevel/cats](https://github.com/typelevel/cats/tree/6b9072cae7d0a72d02b70f6203468d23eea82255) | 6.85 → 1.86 | -72.8% | 155.6 → 158.1 | +1.6% | 0 | +326 | 0 |
| C# | [DapperLib/Dapper](https://github.com/DapperLib/Dapper/tree/27e7a3df142f93eac625e71368897be814e06823) | 2.90 → 2.25 | -22.4% | 100.4 → 89.2 | -11.1% | 0 | +13 | 0 |
| F# | [fsprojects/Paket](https://github.com/fsprojects/Paket/tree/81b2e1ebb977f9083c2422f65daabedf2027ad19) | 2.14 → 1.81 | -15.4% | 110.7 → 134.6 | +21.6% | +39 | +181 | -2 |
| Visual Basic .NET | [dotnet/samples](https://github.com/dotnet/samples/tree/0548526c92d9ade7f272bf53fbd9c04fc2618688) | 27.61 → 17.00 | -38.4% | 377.3 → 417.3 | +10.6% | +2 | +3,950 | 0 |
| XAML | [MaterialDesignInXAML/MaterialDesignInXamlToolkit](https://github.com/MaterialDesignInXAML/MaterialDesignInXamlToolkit/tree/b003e94d61239b5e417aebdac7e48f5211cdd072) | 6.41 → 4.07 | -36.5% | 187.7 → 181.5 | -3.3% | +1 | +267 | 0 |
| MSBuild Project | [dotnet/extensions](https://github.com/dotnet/extensions/tree/69efda2f99b0b085b1c9581a638cf03d577bc386) | 22.68 → 14.44 | -36.3% | 339.0 → 361.3 | +6.6% | +29 | +315 | -1 |
| Razor | [MudBlazor/MudBlazor](https://github.com/MudBlazor/MudBlazor/tree/36b820e91a5ae887b768ce4b17a18922310c4a5e) | 29.50 → 25.73 | -12.8% | 290.3 → 351.5 | +21.1% | +3 | +64 | -1 |
| Swift | [Alamofire/Alamofire](https://github.com/Alamofire/Alamofire/tree/e2b7fd322870326a017e5612c99d66862e4256d2) | 4.27 → 1.67 | -60.9% | 139.6 → 144.0 | +3.2% | +2 | +92 | 0 |
| C | [torvalds/linux](https://github.com/torvalds/linux/tree/adc218676eef25575469234709c2d87185ca223a) | 321.96 → 195.52 | -39.3% | 5,210.9 → 4,801.7 | -7.9% | +17 | +9,838 | 0 |
| C++ | [fmtlib/fmt](https://github.com/fmtlib/fmt/tree/a2d597b3260d4073e9714aca7bc02bedce138701) | 3.09 → 1.40 | -54.7% | 140.9 → 135.4 | -3.9% | 0 | +28 | 0 |
| Objective-C | [AFNetworking/AFNetworking](https://github.com/AFNetworking/AFNetworking/tree/d9f589cc2c1fe9d55eb5eea00558010afea7a41e) | 0.66 → 0.39 | -40.9% | 69.2 → 60.0 | -13.4% | 0 | +129 | 0 |
| Objective-C++ | [TextureGroup/Texture](https://github.com/TextureGroup/Texture/tree/d8aa8c796dd7770ea177989253ef1cf8878cd50a) | 6.62 → 5.71 | -13.7% | 208.9 → 202.3 | -3.2% | +17 | +1,151 | -17 |
| PHP | [laravel/framework](https://github.com/laravel/framework/tree/9b9675c0172db37e0f5471649f5933d39cac9e15) | 19.27 → 7.71 | -60.0% | 337.8 → 321.8 | -4.7% | +3 | +58 | -1 |
| Blade | [laravel/breeze](https://github.com/laravel/breeze/tree/5d77b78aef4f1cf2243bbab9d7bb088d86a9b7ce) | 0.68 → 0.46 | -32.4% | 88.1 → 84.2 | -4.5% | +1 | +3 | 0 |
| Ruby | [jekyll/jekyll](https://github.com/jekyll/jekyll/tree/97c3bdc822df9d5bea4c269b29a28de5a5e29d70) | 1.23 → 0.66 | -46.3% | 98.6 → 98.1 | -0.5% | -1 | +21 | 0 |
| Liquid | [Shopify/dawn](https://github.com/Shopify/dawn/tree/ff017e5e8e628baecea4dd43fc94b6c1116fee3e) | 0.91 → 0.56 | -38.5% | 80.1 → 72.6 | -9.4% | 0 | +6 | 0 |
| Dart | [felangel/bloc](https://github.com/felangel/bloc/tree/57a02264a155b6146deffbce7c0f19a4d8b2bbb5) | 2.01 → 1.23 | -38.8% | 163.5 → 164.1 | +0.3% | +54 | +93 | 0 |
| Blood | [anomalyco/blood](https://github.com/anomalyco/blood/tree/87748da10a04711d69f280fc6ceac0c49da1ff9b) | 111.34 → 97.48 | -12.4% | 7,616.0 → 7,619.9 | +0.1% | +9 | +53,114 | -2 |
| Bash | [ohmybash/oh-my-bash](https://github.com/ohmybash/oh-my-bash/tree/94c2977eda06f230aafa9628fcd869123f01896b) | 0.47 → 0.34 | -27.7% | 55.4 → 54.2 | -2.2% | 0 | 0 | 0 |
| Zsh | [ohmyzsh/ohmyzsh](https://github.com/ohmyzsh/ohmyzsh/tree/fb8eb6ccb610ea99351a3c8bb76d147f2571fd02) | 1.11 → 0.74 | -33.3% | 91.3 → 88.5 | -3.0% | -3 | -43 | 0 |
| PowerShell | [pester/Pester](https://github.com/pester/Pester/tree/3c2bdb56b5f2af72b65d6d6b694aa0a9c1a5e7f6) | 0.97 → 0.60 | -38.1% | 103.4 → 124.0 | +19.9% | +4 | +17 | -5 |
| Common Lisp | [lem-project/lem](https://github.com/lem-project/lem/tree/c6d16dbc06b37dd12e263ef4d9cb148de5979cf7) | 4.31 → 3.84 | -10.9% | 196.9 → 195.6 | -0.7% | +18 | +206 | 0 |
| Clojure | [clojure/clojure](https://github.com/clojure/clojure/tree/fa861c4ea728b99cdd8daee82de3ae7bb8dfea77) | 4.14 → 1.34 | -67.6% | 112.8 → 118.2 | +4.8% | -45 | +763 | 0 |
| ClojureScript | [reagent-project/reagent](https://github.com/reagent-project/reagent/tree/9843fc71889b379393584a10237b68f59d46dd75) | 0.45 → 0.30 | -33.3% | 68.4 → 64.9 | -5.0% | -2 | -10 | 0 |
| Elixir | [phoenixframework/phoenix](https://github.com/phoenixframework/phoenix/tree/867ca8d352be0dd9c2c9cc4e91892ac8a6fa2a62) | 1.72 → 0.99 | -42.4% | 99.7 → 108.4 | +8.7% | 0 | +279 | 0 |
| Erlang | [ninenines/cowboy](https://github.com/ninenines/cowboy/tree/58363252df392d3b24fd680c01fd2994828a599f) | 0.78 → 0.59 | -24.4% | 74.1 → 77.9 | +5.2% | -151 | -2,688 | 0 |
| COBOL | [openmainframeproject/cobol-programming-course](https://github.com/openmainframeproject/cobol-programming-course/tree/780b1c9624e066b9d784a738896e493282c5fbf4) | 0.35 → 0.32 | -8.6% | 56.0 → 54.6 | -2.6% | +2 | +2 | 0 |
| Fortran | [fortran-lang/stdlib](https://github.com/fortran-lang/stdlib/tree/bdbdac690b50703fad74c665b7804b8a7e61a3e6) | 0.75 → 0.54 | -28.0% | 124.0 → 110.1 | -11.2% | +2 | +2 | 0 |
| Verilog | [YosysHQ/picorv32](https://github.com/YosysHQ/picorv32/tree/ef203c2b0a3fb793280f5114941416c425c5b461) | 0.35 → 0.24 | -31.4% | 64.1 → 52.1 | -18.8% | 0 | 0 | 0 |
| SystemVerilog | [lowRISC/ibex](https://github.com/lowRISC/ibex/tree/8dab66b514ab57f9705cfbaaf70d272fa27c58cc) | 1.28 → 0.64 | -50.0% | 123.8 → 119.6 | -3.4% | +1 | +25 | 0 |
| HCL | [terraform-aws-modules/terraform-aws-vpc](https://github.com/terraform-aws-modules/terraform-aws-vpc/tree/de96717ffa9ef9315ea14687055c0d53f85db5c6) | 0.52 → 0.21 | -59.6% | 46.5 → 44.0 | -5.3% | 0 | +111 | 0 |
| YAML | [actions/starter-workflows](https://github.com/actions/starter-workflows/tree/e3c451d60f119b71caebf13c98ac45da6e15b4b7) | 0.34 → 0.29 | -14.7% | 56.9 → 52.9 | -7.0% | +345 | +546 | 0 |
| XML | [google/flexbox-layout](https://github.com/google/flexbox-layout/tree/366b461fd0425bfaa9872b1d9af9da3055d3bc74) | 2.51 → 1.67 | -33.5% | 121.5 → 112.2 | -7.7% | +1 | +5 | 0 |
| Markdown | [EbookFoundation/free-programming-books](https://github.com/EbookFoundation/free-programming-books/tree/b56d127896f32764a2b457d4045691b575d0aaea) | 0.40 → 0.30 | -25.0% | 60.5 → 49.6 | -18.1% | +1 | +2 | 0 |
| SQL | [timescale/timescaledb](https://github.com/timescale/timescaledb/tree/dc8715d7935b10f9dd552bc48757a0d93b2113e6) | 5.45 → 3.88 | -28.8% | 179.1 → 192.0 | +7.2% | +3 | +7 | -2 |
| Protocol Buffers | [protocolbuffers/protobuf](https://github.com/protocolbuffers/protobuf/tree/acd37a186f2decd7c4a06a5becc364b974a06efd) | 73.27 → 37.92 | -48.2% | 690.6 → 715.2 | +3.6% | +6 | +591 | -8 |
| CUE | [cue-lang/cue](https://github.com/cue-lang/cue/tree/2d6a81649d78778b14649e39afa5976c4671877e) | 15.18 → 3.68 | -75.8% | 191.1 → 230.4 | +20.6% | +284 | +1,691 | -1 |
| MATLAB | [MATPOWER/matpower](https://github.com/MATPOWER/matpower/tree/244995c665425097404df6e929fade55d53b7b3c) | 4.78 → 4.91 | +2.7% | 450.2 → 355.4 | -21.1% | +8 | +12 | 0 |
| Julia | [JuliaData/DataFrames.jl](https://github.com/JuliaData/DataFrames.jl/tree/f995e957e0b999693ddae529f55fb019010dcf38) | 2.70 → 1.40 | -48.1% | 100.4 → 153.7 | +53.0% | 0 | 0 | 0 |
| R | [tidyverse/dplyr](https://github.com/tidyverse/dplyr/tree/819c99f7284b3a413b391c60bea49ae7bfb8bafc) | 0.55 → 0.33 | -40.0% | 76.0 → 62.9 | -17.3% | 0 | -596 | 0 |
| Lua | [nvim-lua/plenary.nvim](https://github.com/nvim-lua/plenary.nvim/tree/74b06c6c75e4eeb3108ec01852001636d85a932b) | 0.55 → 0.40 | -27.3% | 61.6 → 46.9 | -23.9% | +138 | +543 | -13 |
| Perl | [mojolicious/mojo](https://github.com/mojolicious/mojo/tree/02a89b7fe7b87861a2f621878f15b680b5770a9b) | 0.55 → 0.43 | -21.8% | 70.2 → 71.6 | +2.0% | +2 | +19 | 0 |
| GDScript | [godotengine/godot-demo-projects](https://github.com/godotengine/godot-demo-projects/tree/64e8cd6dd1495acf1dfa1461d632b9b18abeab0e) | 2.54 → 2.42 | -4.7% | 375.7 → 389.4 | +3.7% | 0 | 0 | 0 |
| DreamMaker | [tgstation/tgstation](https://github.com/tgstation/tgstation/tree/1301d98b1efae362bea9dbf5e0c4704c398edb2f) | 14.83 → 10.53 | -29.0% | 403.6 → 416.5 | +3.2% | +4 | +277 | 0 |
| Haskell | [jgm/pandoc](https://github.com/jgm/pandoc/tree/8c4589f5cb9399fa37b357ffeba9113d6933829e) | 3.47 → 2.08 | -40.1% | 160.7 → 192.5 | +19.8% | +734 | +1,699 | 0 |
| OCaml | [ocaml/dune](https://github.com/ocaml/dune/tree/1b1a5a171a8fca3bc4f9f26fde97982c98b7508a) | 15.76 → 6.48 | -58.9% | 218.5 → 216.3 | -1.0% | +142 | +1,025 | 0 |
| Gherkin | [cucumber/cucumber-ruby](https://github.com/cucumber/cucumber-ruby/tree/7dc38455348d85fdafbfdc744f927d1e77b9cf1d) | 1.17 → 0.61 | -47.9% | 81.1 → 70.3 | -13.3% | +53 | +133 | 0 |
| Robot Framework | [robotframework/robotframework](https://github.com/robotframework/robotframework/tree/29ebd9accbaa8cf637c7dd250eb0c1f11b61270d) | 10.76 → 2.50 | -76.8% | 189.2 → 205.6 | +8.7% | +3 | +235 | 0 |
| Zig | [zigtools/zls](https://github.com/zigtools/zls/tree/ceb8d3f6a070cfd7b596406f799fbb693c3c92ff) | 2.11 → 0.73 | -65.4% | 94.8 → 92.9 | -2.0% | +1 | +1 | 0 |
| Solidity | [OpenZeppelin/openzeppelin-contracts](https://github.com/OpenZeppelin/openzeppelin-contracts/tree/b720083a30d8acf1f5aff337f2e1c085866db8eb) | 3.66 → 1.87 | -48.9% | 118.3 → 123.8 | +4.6% | +4 | +446 | 0 |
| Apex | [trailheadapps/apex-recipes](https://github.com/trailheadapps/apex-recipes/tree/40e9e72def61f4c29d12448a16769aff3c3e48a7) | 0.55 → 0.44 | -20.0% | 75.3 → 64.6 | -14.2% | +2 | +29 | 0 |
| Pascal | [synopse/mORMot2](https://github.com/synopse/mORMot2/tree/814f8b3d4133fd7b1819925ff97a23ace66b20f2) | 7.50 → 5.92 | -21.1% | 316.6 → 307.6 | -2.8% | -5 | +182 | 0 |
| QML | [caelestia-dots/shell](https://github.com/caelestia-dots/shell/tree/d4880a2b7a95968ff5797bb2846e501e5335f730) | 1.35 → 0.81 | -40.0% | 107.6 → 93.6 | -13.0% | +70 | +282 | 0 |

## Fast profile

All pairs read main → branch. Time and RSS changes are relative to main. The last three columns show branch minus main.

| Language | Repository | Seconds | Time Δ | Peak MiB | RSS Δ | Symbols Δ | Relations Δ | Failures Δ |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Rust | [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep/tree/496a9db8afade4e21334133af92fabff15f7cf4e) | 1.88 → 2.12 | +12.8% | 50.3 → 65.2 | +29.4% | +1 | +1 | 0 |
| Rattle | [anthropics/rattle](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56) | 33.26 → 35.75 | +7.5% | 490.7 → 530.7 | +8.2% | +9 | +40 | 0 |
| Go | [kubernetes/kubernetes](https://github.com/kubernetes/kubernetes) | 48.87 → 23.52 | -51.9% | 622.8 → 665.2 | +6.8% | +13 | +22 | +1 |
| Python | [pallets/flask](https://github.com/pallets/flask/tree/49943b5a94413a530761350f04e896f76e8d620e) | 0.47 → 0.47 | 0.0% | 47.7 → 54.0 | +13.3% | 0 | 0 | 0 |
| JavaScript | [axios/axios](https://github.com/axios/axios/tree/e9c14fc86c19d0ae803f6b4f0cb318e6c94b1787) | 1.88 → 1.71 | -9.0% | 72.1 → 76.3 | +5.8% | 0 | +146 | 0 |
| TypeScript | [angular/angular](https://github.com/angular/angular/tree/e7566c3c475560616f97de2ab3c8f8d6f83be015) | 21.67 → 18.79 | -13.3% | 276.8 → 265.4 | -4.1% | +7 | +1,134 | 0 |
| Vue | [vuejs/vitepress](https://github.com/vuejs/vitepress/tree/82705dd4c47e349ca05fab497283b5fa618f43b7) | 0.87 → 0.81 | -6.9% | 60.1 → 59.9 | -0.4% | +2 | +69 | 0 |
| Astro | [withastro/docs](https://github.com/withastro/docs/tree/99848a79de4c68f570b424022dd2d7d6a69adab7) | 1.30 → 1.25 | -3.8% | 103.5 → 115.0 | +11.1% | +5 | +22 | 0 |
| Svelte | [sveltejs/svelte](https://github.com/sveltejs/svelte/tree/1ead99a38e67055c944c0eef58c4d2a7d51223e3) | 6.15 → 6.21 | +1.0% | 169.1 → 158.5 | -6.3% | +3 | +249 | 0 |
| EJS | [mde/ejs](https://github.com/mde/ejs/tree/f40249b8a853cf52d39f7183bda8b494002f83d8) | 0.27 → 0.27 | 0.0% | 31.8 → 36.8 | +15.9% | 0 | +20 | -9 |
| Java | [google/gson](https://github.com/google/gson/tree/e44a74aa314719656369f5f6773fe0d358f8a8cd) | 0.35 → 0.30 | -14.3% | 37.3 → 42.0 | +12.7% | +8 | -108 | 0 |
| Kotlin | [lysine-dev/okhttp](https://github.com/lysine-dev/okhttp/tree/4a67f2b6ccdd6679ebaf5a3d081322f2298ab543) | 1.09 → 0.66 | -39.4% | 69.2 → 96.5 | +39.3% | 0 | -10 | 0 |
| Groovy | [spockframework/spock](https://github.com/spockframework/spock/tree/16fda0ec990aded53f8462ad17f657af496183f3) | 0.48 → 0.44 | -8.3% | 53.9 → 56.3 | +4.4% | +97 | +213 | 0 |
| Scala | [typelevel/cats](https://github.com/typelevel/cats/tree/6b9072cae7d0a72d02b70f6203468d23eea82255) | 0.69 → 0.57 | -17.4% | 92.0 → 97.9 | +6.4% | 0 | 0 | 0 |
| C# | [DapperLib/Dapper](https://github.com/DapperLib/Dapper/tree/27e7a3df142f93eac625e71368897be814e06823) | 0.54 → 0.46 | -14.8% | 42.1 → 50.3 | +19.6% | 0 | +2 | 0 |
| F# | [fsprojects/Paket](https://github.com/fsprojects/Paket/tree/81b2e1ebb977f9083c2422f65daabedf2027ad19) | 1.37 → 1.16 | -15.3% | 73.4 → 101.7 | +38.7% | +39 | +129 | -2 |
| Visual Basic .NET | [dotnet/samples](https://github.com/dotnet/samples/tree/0548526c92d9ade7f272bf53fbd9c04fc2618688) | 8.22 → 7.50 | -8.8% | 283.9 → 316.0 | +11.3% | +2 | +2,848 | 0 |
| XAML | [MaterialDesignInXAML/MaterialDesignInXamlToolkit](https://github.com/MaterialDesignInXAML/MaterialDesignInXamlToolkit/tree/b003e94d61239b5e417aebdac7e48f5211cdd072) | 1.74 → 1.54 | -11.5% | 118.0 → 132.0 | +11.9% | +1 | +176 | 0 |
| MSBuild Project | [dotnet/extensions](https://github.com/dotnet/extensions/tree/69efda2f99b0b085b1c9581a638cf03d577bc386) | 3.57 → 3.08 | -13.7% | 189.9 → 194.6 | +2.5% | +29 | +208 | -1 |
| Razor | [MudBlazor/MudBlazor](https://github.com/MudBlazor/MudBlazor/tree/36b820e91a5ae887b768ce4b17a18922310c4a5e) | 3.61 → 3.31 | -8.3% | 171.7 → 269.6 | +57.1% | +3 | +27 | -1 |
| Swift | [Alamofire/Alamofire](https://github.com/Alamofire/Alamofire/tree/e2b7fd322870326a017e5612c99d66862e4256d2) | 0.59 → 0.56 | -5.1% | 77.0 → 89.5 | +16.2% | +2 | +78 | 0 |
| C | [torvalds/linux](https://github.com/torvalds/linux/tree/adc218676eef25575469234709c2d87185ca223a) | 103.56 → 54.69 | -47.2% | 2,708.8 → 2,565.3 | -5.3% | +17 | +16 | 0 |
| C++ | [fmtlib/fmt](https://github.com/fmtlib/fmt/tree/a2d597b3260d4073e9714aca7bc02bedce138701) | 0.92 → 0.73 | -20.7% | 78.4 → 80.5 | +2.7% | 0 | 0 | 0 |
| Objective-C | [AFNetworking/AFNetworking](https://github.com/AFNetworking/AFNetworking/tree/d9f589cc2c1fe9d55eb5eea00558010afea7a41e) | 0.19 → 0.18 | -5.3% | 25.1 → 26.3 | +5.0% | 0 | 0 | 0 |
| Objective-C++ | [TextureGroup/Texture](https://github.com/TextureGroup/Texture/tree/d8aa8c796dd7770ea177989253ef1cf8878cd50a) | 5.38 → 5.01 | -6.9% | 206.9 → 196.6 | -5.0% | +17 | +54 | -17 |
| PHP | [laravel/framework](https://github.com/laravel/framework/tree/9b9675c0172db37e0f5471649f5933d39cac9e15) | 4.06 → 2.72 | -33.0% | 177.5 → 227.1 | +27.9% | +3 | +3 | -1 |
| Blade | [laravel/breeze](https://github.com/laravel/breeze/tree/5d77b78aef4f1cf2243bbab9d7bb088d86a9b7ce) | 0.30 → 0.29 | -3.3% | 39.3 → 40.7 | +3.6% | +1 | +3 | 0 |
| Ruby | [jekyll/jekyll](https://github.com/jekyll/jekyll/tree/97c3bdc822df9d5bea4c269b29a28de5a5e29d70) | 0.34 → 0.29 | -14.7% | 50.5 → 54.5 | +7.8% | -1 | -7 | 0 |
| Liquid | [Shopify/dawn](https://github.com/Shopify/dawn/tree/ff017e5e8e628baecea4dd43fc94b6c1116fee3e) | 0.40 → 0.43 | +7.5% | 41.7 → 47.1 | +13.0% | 0 | +5 | 0 |
| Dart | [felangel/bloc](https://github.com/felangel/bloc/tree/57a02264a155b6146deffbce7c0f19a4d8b2bbb5) | 0.85 → 0.71 | -16.5% | 95.0 → 97.9 | +3.0% | +54 | +73 | 0 |
| Blood | [anomalyco/blood](https://github.com/anomalyco/blood/tree/87748da10a04711d69f280fc6ceac0c49da1ff9b) | 69.23 → 63.00 | -9.0% | 5,698.6 → 5,696.3 | 0.0% | +9 | +31,542 | -2 |
| Bash | [ohmybash/oh-my-bash](https://github.com/ohmybash/oh-my-bash/tree/94c2977eda06f230aafa9628fcd869123f01896b) | 0.30 → 0.19 | -36.7% | 27.5 → 30.4 | +10.8% | 0 | 0 | 0 |
| Zsh | [ohmyzsh/ohmyzsh](https://github.com/ohmyzsh/ohmyzsh/tree/fb8eb6ccb610ea99351a3c8bb76d147f2571fd02) | 0.68 → 0.53 | -22.1% | 50.0 → 50.2 | +0.4% | -3 | -8 | 0 |
| PowerShell | [pester/Pester](https://github.com/pester/Pester/tree/3c2bdb56b5f2af72b65d6d6b694aa0a9c1a5e7f6) | 0.42 → 0.27 | -35.7% | 60.6 → 78.9 | +30.3% | +4 | +11 | -5 |
| Common Lisp | [lem-project/lem](https://github.com/lem-project/lem/tree/c6d16dbc06b37dd12e263ef4d9cb148de5979cf7) | 3.47 → 3.34 | -3.7% | 146.8 → 151.6 | +3.3% | +18 | +80 | 0 |
| Clojure | [clojure/clojure](https://github.com/clojure/clojure/tree/fa861c4ea728b99cdd8daee82de3ae7bb8dfea77) | 0.73 → 0.48 | -34.2% | 47.3 → 78.9 | +67.0% | -45 | +491 | 0 |
| ClojureScript | [reagent-project/reagent](https://github.com/reagent-project/reagent/tree/9843fc71889b379393584a10237b68f59d46dd75) | 0.21 → 0.19 | -9.5% | 32.8 → 38.4 | +17.2% | -2 | +80 | 0 |
| Elixir | [phoenixframework/phoenix](https://github.com/phoenixframework/phoenix/tree/867ca8d352be0dd9c2c9cc4e91892ac8a6fa2a62) | 0.72 → 0.68 | -5.6% | 57.0 → 65.0 | +14.0% | 0 | +500 | 0 |
| Erlang | [ninenines/cowboy](https://github.com/ninenines/cowboy/tree/58363252df392d3b24fd680c01fd2994828a599f) | 0.33 → 0.35 | +6.1% | 45.5 → 58.1 | +27.8% | -151 | -2,495 | 0 |
| COBOL | [openmainframeproject/cobol-programming-course](https://github.com/openmainframeproject/cobol-programming-course/tree/780b1c9624e066b9d784a738896e493282c5fbf4) | 0.26 → 0.25 | -3.8% | 54.0 → 53.4 | -1.0% | +2 | +2 | 0 |
| Fortran | [fortran-lang/stdlib](https://github.com/fortran-lang/stdlib/tree/bdbdac690b50703fad74c665b7804b8a7e61a3e6) | 0.36 → 0.34 | -5.6% | 77.7 → 79.5 | +2.3% | +2 | +2 | 0 |
| Verilog | [YosysHQ/picorv32](https://github.com/YosysHQ/picorv32/tree/ef203c2b0a3fb793280f5114941416c425c5b461) | 0.12 → 0.12 | 0.0% | 19.8 → 21.5 | +8.6% | 0 | 0 | 0 |
| SystemVerilog | [lowRISC/ibex](https://github.com/lowRISC/ibex/tree/8dab66b514ab57f9705cfbaaf70d272fa27c58cc) | 0.41 → 0.36 | -12.2% | 58.0 → 61.8 | +6.6% | +1 | +20 | 0 |
| HCL | [terraform-aws-modules/terraform-aws-vpc](https://github.com/terraform-aws-modules/terraform-aws-vpc/tree/de96717ffa9ef9315ea14687055c0d53f85db5c6) | 0.40 → 0.18 | -55.0% | 30.8 → 41.4 | +34.4% | 0 | +111 | 0 |
| YAML | [actions/starter-workflows](https://github.com/actions/starter-workflows/tree/e3c451d60f119b71caebf13c98ac45da6e15b4b7) | 0.14 → 0.15 | +7.1% | 23.6 → 23.2 | -1.6% | +345 | +546 | 0 |
| XML | [google/flexbox-layout](https://github.com/google/flexbox-layout/tree/366b461fd0425bfaa9872b1d9af9da3055d3bc74) | 0.70 → 0.57 | -18.6% | 92.2 → 96.1 | +4.3% | +1 | +2 | 0 |
| Markdown | [EbookFoundation/free-programming-books](https://github.com/EbookFoundation/free-programming-books/tree/b56d127896f32764a2b457d4045691b575d0aaea) | 0.16 → 0.15 | -6.2% | 27.8 → 29.9 | +7.6% | +1 | +1 | 0 |
| SQL | [timescale/timescaledb](https://github.com/timescale/timescaledb/tree/dc8715d7935b10f9dd552bc48757a0d93b2113e6) | 1.32 → 0.83 | -37.1% | 117.9 → 125.4 | +6.4% | +3 | +3 | -2 |
| Protocol Buffers | [protocolbuffers/protobuf](https://github.com/protocolbuffers/protobuf/tree/acd37a186f2decd7c4a06a5becc364b974a06efd) | 13.28 → 9.23 | -30.5% | 343.5 → 523.5 | +52.4% | +6 | -64 | -8 |
| CUE | [cue-lang/cue](https://github.com/cue-lang/cue/tree/2d6a81649d78778b14649e39afa5976c4671877e) | 3.14 → 1.51 | -51.9% | 94.6 → 154.7 | +63.6% | +284 | +611 | -1 |
| MATLAB | [MATPOWER/matpower](https://github.com/MATPOWER/matpower/tree/244995c665425097404df6e929fade55d53b7b3c) | 3.51 → 3.89 | +10.8% | 457.7 → 355.3 | -22.4% | +8 | +12 | 0 |
| Julia | [JuliaData/DataFrames.jl](https://github.com/JuliaData/DataFrames.jl/tree/f995e957e0b999693ddae529f55fb019010dcf38) | 0.50 → 0.45 | -10.0% | 67.3 → 77.0 | +14.4% | 0 | 0 | 0 |
| R | [tidyverse/dplyr](https://github.com/tidyverse/dplyr/tree/819c99f7284b3a413b391c60bea49ae7bfb8bafc) | 0.19 → 0.17 | -10.5% | 35.9 → 38.9 | +8.5% | 0 | -220 | 0 |
| Lua | [nvim-lua/plenary.nvim](https://github.com/nvim-lua/plenary.nvim/tree/74b06c6c75e4eeb3108ec01852001636d85a932b) | 0.32 → 0.28 | -12.5% | 27.2 → 22.7 | -16.6% | +138 | +363 | -13 |
| Perl | [mojolicious/mojo](https://github.com/mojolicious/mojo/tree/02a89b7fe7b87861a2f621878f15b680b5770a9b) | 0.21 → 0.20 | -4.8% | 35.2 → 40.0 | +13.6% | +2 | -1 | 0 |
| GDScript | [godotengine/godot-demo-projects](https://github.com/godotengine/godot-demo-projects/tree/64e8cd6dd1495acf1dfa1461d632b9b18abeab0e) | 2.11 → 2.12 | +0.5% | 369.6 → 375.5 | +1.6% | 0 | 0 | 0 |
| DreamMaker | [tgstation/tgstation](https://github.com/tgstation/tgstation/tree/1301d98b1efae362bea9dbf5e0c4704c398edb2f) | 9.00 → 9.03 | +0.3% | 307.1 → 291.4 | -5.1% | +4 | +266 | 0 |
| Haskell | [jgm/pandoc](https://github.com/jgm/pandoc/tree/8c4589f5cb9399fa37b357ffeba9113d6933829e) | 1.28 → 1.06 | -17.2% | 100.2 → 125.2 | +24.9% | +734 | +1,607 | 0 |
| OCaml | [ocaml/dune](https://github.com/ocaml/dune/tree/1b1a5a171a8fca3bc4f9f26fde97982c98b7508a) | 7.52 → 6.87 | -8.6% | 134.3 → 143.4 | +6.8% | +142 | +748 | 0 |
| Gherkin | [cucumber/cucumber-ruby](https://github.com/cucumber/cucumber-ruby/tree/7dc38455348d85fdafbfdc744f927d1e77b9cf1d) | 0.26 → 0.21 | -19.2% | 28.4 → 31.0 | +9.1% | +53 | +105 | 0 |
| Robot Framework | [robotframework/robotframework](https://github.com/robotframework/robotframework/tree/29ebd9accbaa8cf637c7dd250eb0c1f11b61270d) | 2.77 → 2.67 | -3.6% | 106.8 → 114.8 | +7.5% | +3 | +180 | 0 |
| Zig | [zigtools/zls](https://github.com/zigtools/zls/tree/ceb8d3f6a070cfd7b596406f799fbb693c3c92ff) | 0.90 → 0.91 | +1.1% | 50.2 → 60.1 | +19.8% | +1 | +1 | 0 |
| Solidity | [OpenZeppelin/openzeppelin-contracts](https://github.com/OpenZeppelin/openzeppelin-contracts/tree/b720083a30d8acf1f5aff337f2e1c085866db8eb) | 2.00 → 1.84 | -8.0% | 68.3 → 73.8 | +8.0% | +4 | +445 | 0 |
| Apex | [trailheadapps/apex-recipes](https://github.com/trailheadapps/apex-recipes/tree/40e9e72def61f4c29d12448a16769aff3c3e48a7) | 0.27 → 0.28 | +3.7% | 34.7 → 40.1 | +15.5% | +2 | +25 | 0 |
| Pascal | [synopse/mORMot2](https://github.com/synopse/mORMot2/tree/814f8b3d4133fd7b1819925ff97a23ace66b20f2) | 4.74 → 4.47 | -5.7% | 261.4 → 304.9 | +16.7% | -5 | +181 | 0 |
| QML | [caelestia-dots/shell](https://github.com/caelestia-dots/shell/tree/d4880a2b7a95968ff5797bb2846e501e5335f730) | 0.52 → 0.42 | -19.2% | 57.7 → 56.8 | -1.6% | +70 | +263 | 0 |

## Method

Both engines indexed the same 66 pinned Git trees used for the [memory comparison](cpu-languages.md). Each result covers the entire repository, including other languages. Kubernetes uses a normalized local archive, so its link points to the upstream project. A target language can contribute little to a mixed workload. The XML tier is inventory-only.

The machine was an Intel Xeon W-3245 Mac. Both binaries were built with Cargo in locked, offline release mode. Each process ran `standalone-graph --profile fast|full <repo>` with all inherited `ENTIRE_GRAPH_*` variables removed. Only the branch had `ENTIRE_GRAPH_NEXT=all`. The runs used no persistent graph cache, sidecar or stage tracing. Both binaries wrote complete NDJSON snapshots to regular files.

Timed runs were serial. Each repository had one adjacent pair per profile, alternating first build by registry position and reversing the order for full mode. The OS file cache remained enabled. macOS `/usr/bin/time -l` measured wall time to 0.01 seconds and peak resident memory in bytes, converted to MiB. Small differences are inconclusive. Fetching, compiling and comparing results were outside the timed runs.

Each pair was checked against its pinned commit and tree. Output comparison uses multisets keyed by symbol ID or by source ID, destination ID and relation type. Exact records match first, regardless of order. Metadata, evidence, line numbers and field order can change a matched record. Graph identity revisions differ between the builds, so raw stream equality includes a header difference. The output comparison checks preservation, without using a compiler oracle.
