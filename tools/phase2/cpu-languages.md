# CPU indexing across 66 public repositories

One project per registered language, measured on December 30, 2026. The before build is `a84395141` and the after build is `637258b41`. Both include the same language accuracy changes. The two intervening commits reduce regex scratch space, resize binding indexes and release definition keys and source buffers earlier. Both builds ran the Rust engine with all language families selected.

[Download the measurements](cpu-languages.csv) · [Full profile](#full-profile) · [Fast profile](#fast-profile) · [Method](#method)

| Profile | Measure | Lower | Equal | Higher | Median change |
|---|---|---:|---:|---:|---:|
| Full | Peak RSS | 64 | 0 | 2 | -17.7% |
| Full | Wall time | 53 | 4 | 9 | -2.5% |
| Fast | Peak RSS | 34 | 0 | 32 | -0.2% |
| Fast | Wall time | 23 | 15 | 28 | 0.0% |

**132 of 132** pairs had byte-identical streams. This includes symbol IDs, relations, ordering, diagnostics and summaries. Equality measures preservation of the existing output. It cannot establish compiler accuracy. Negative changes mean lower memory or shorter time.

File and symbol counts in the tables refer to the selected language. Durations, peak RSS, output equality and health cover the **entire repository**. Other languages and non-source files contribute to those numbers. Low symbol counts limit what the corresponding example can demonstrate. GitHub star counts and target file counts are in the CSV.

**Full** elapsed time summed across the 66 projects went from 687.05 to 700.23 seconds (+1.9%). Both builds reported 49 projects as OK, 11 degraded and 6 unsafe.

**Fast** elapsed time summed across the 66 projects went from 292.84 to 294.05 seconds (+0.4%). Both builds reported 51 projects as OK, 11 degraded and 4 unsafe.

The full-profile run of protocolbuffers/protobuf accounted for 22.44 extra seconds, of which 20.90 seconds were in relation processing. The other 65 projects together took 648.75 → 639.49 seconds. This breakdown explains why the total time rose while the median fell.

XML is marked inventory-only even though the summary counts XML symbols. The EJS project contributed just two target symbols in each profile. Neither row offers strong evidence about semantic coverage.

## Reversing the run order

For new pairs we repeated elapsed time changes exceeding both 10% and one second, and peak RSS increases exceeding 10 MiB. The repeat runs reversed the order of the two builds and are excluded from all first-pass statistics.

The Protobuf slowdown did not repeat. In the second pair, relation processing took 27.88 → 27.50 seconds. Fast-mode peak memory rose by about 50 MiB on MATPOWER in both pairs and by 11–19 MiB on the XAML project. The increases on Pascal and GDScript shrank to 3 MiB or less in the repeat. These observations cover whole projects, so they cannot isolate the cause to any particular parser.

| Workload | Initial seconds | Repeat seconds | Initial peak MiB | Repeat peak MiB | Repeat output |
|---|---:|---:|---:|---:|---|
| XAML (fast) | 1.61 → 1.54 | 1.54 → 1.51 | 125.5 → 144.1 | 120.1 → 131.2 | Match |
| Protocol Buffers (full) | 38.30 → 60.74 | 38.50 → 37.85 | 861.3 → 737.8 | 861.2 → 722.4 | Match |
| MATLAB (fast) | 3.85 → 3.90 | 3.83 → 3.85 | 304.9 → 357.8 | 340.4 → 390.8 | Match |
| GDScript (full) | 2.38 → 2.35 | 2.38 → 2.30 | 363.2 → 373.9 | 366.1 → 368.6 | Match |
| Pascal (fast) | 4.44 → 4.49 | 4.36 → 4.37 | 284.2 → 303.5 | 273.4 → 276.4 | Match |

## Full profile

| Language | Project | Files | Symbols | Peak MiB before → after | RSS change | Seconds before → after | Time change | Health | Bytes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|
| Rust | [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep/tree/496a9db8afade4e21334133af92fabff15f7cf4e) | 105 | 4,178 | 141.3 → 118.0 | -16.5% | 1.32 → 1.28 | -3.0% | ok | Match |
| Rattle | [anthropics/rattle](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56) | 7,626 | 149,529 | 959.6 → 872.9 | -9.0% | 104.64 → 104.89 | +0.2% | ok | Match |
| Go | [kubernetes/kubernetes](https://github.com/kubernetes/kubernetes) | 10,731 | 170,526 | 1,141.8 → 1,046.3 | -8.4% | 55.00 → 50.98 | -7.3% | ok | Match |
| Python | [pallets/flask](https://github.com/pallets/flask/tree/49943b5a94413a530761350f04e896f76e8d620e) | 83 | 1,606 | 125.5 → 99.0 | -21.1% | 0.62 → 0.57 | -8.1% | ok | Match |
| JavaScript | [axios/axios](https://github.com/axios/axios/tree/e9c14fc86c19d0ae803f6b4f0cb318e6c94b1787) | 266 | 1,508 | 176.7 → 143.3 | -18.9% | 1.93 → 1.92 | -0.5% | ok | Match |
| TypeScript | [angular/angular](https://github.com/angular/angular/tree/e7566c3c475560616f97de2ab3c8f8d6f83be015) | 5,384 | 54,297 | 491.7 → 444.5 | -9.6% | 21.55 → 21.22 | -1.5% | ok | Match |
| Vue | [vuejs/vitepress](https://github.com/vuejs/vitepress/tree/82705dd4c47e349ca05fab497283b5fa618f43b7) | 76 | 272 | 165.5 → 140.0 | -15.4% | 1.19 → 1.19 | 0.0% | ok | Match |
| Astro | [withastro/docs](https://github.com/withastro/docs/tree/99848a79de4c68f570b424022dd2d7d6a69adab7) | 81 | 254 | 192.6 → 178.6 | -7.3% | 1.92 → 1.96 | +2.1% | ok | Match |
| Svelte | [sveltejs/svelte](https://github.com/sveltejs/svelte/tree/1ead99a38e67055c944c0eef58c4d2a7d51223e3) | 5,509 | 9,977 | 282.4 → 236.8 | -16.2% | 6.98 → 7.08 | +1.4% | ok | Match |
| EJS | [mde/ejs](https://github.com/mde/ejs/tree/f40249b8a853cf52d39f7183bda8b494002f83d8) | 55 | 2 | 86.6 → 62.3 | -28.1% | 0.40 → 0.35 | -12.5% | ok | Match |
| Java | [google/gson](https://github.com/google/gson/tree/e44a74aa314719656369f5f6773fe0d358f8a8cd) | 271 | 5,640 | 123.2 → 91.5 | -25.7% | 1.04 → 0.95 | -8.7% | ok | Match |
| Kotlin | [lysine-dev/okhttp](https://github.com/lysine-dev/okhttp/tree/4a67f2b6ccdd6679ebaf5a3d081322f2298ab543) | 618 | 12,209 | 203.4 → 165.2 | -18.8% | 5.66 → 5.56 | -1.8% | degraded | Match |
| Groovy | [spockframework/spock](https://github.com/spockframework/spock/tree/16fda0ec990aded53f8462ad17f657af496183f3) | 638 | 5,986 | 159.5 → 115.9 | -27.3% | 1.26 → 1.23 | -2.4% | ok | Match |
| Scala | [typelevel/cats](https://github.com/typelevel/cats/tree/6b9072cae7d0a72d02b70f6203468d23eea82255) | 840 | 13,227 | 172.7 → 154.7 | -10.5% | 1.81 → 1.79 | -1.1% | ok | Match |
| C# | [DapperLib/Dapper](https://github.com/DapperLib/Dapper/tree/27e7a3df142f93eac625e71368897be814e06823) | 177 | 3,882 | 120.7 → 89.2 | -26.1% | 2.28 → 2.26 | -0.9% | ok | Match |
| F# | [fsprojects/Paket](https://github.com/fsprojects/Paket/tree/81b2e1ebb977f9083c2422f65daabedf2027ad19) | 297 | 5,751 | 169.3 → 132.3 | -21.9% | 1.87 → 1.80 | -3.7% | degraded | Match |
| Visual Basic .NET | [dotnet/samples](https://github.com/dotnet/samples/tree/0548526c92d9ade7f272bf53fbd9c04fc2618688) | 469 | 3,429 | 451.1 → 411.9 | -8.7% | 17.12 → 17.01 | -0.6% | ok | Match |
| XAML | [MaterialDesignInXAML/MaterialDesignInXamlToolkit](https://github.com/MaterialDesignInXAML/MaterialDesignInXamlToolkit/tree/b003e94d61239b5e417aebdac7e48f5211cdd072) | 384 | 384 | 209.6 → 186.6 | -11.0% | 4.13 → 4.05 | -1.9% | ok | Match |
| MSBuild Project | [dotnet/extensions](https://github.com/dotnet/extensions/tree/69efda2f99b0b085b1c9581a638cf03d577bc386) | 154 | 308 | 376.1 → 358.9 | -4.6% | 14.61 → 14.41 | -1.4% | ok | Match |
| Razor | [MudBlazor/MudBlazor](https://github.com/MudBlazor/MudBlazor/tree/36b820e91a5ae887b768ce4b17a18922310c4a5e) | 2,164 | 8,961 | 385.1 → 358.6 | -6.9% | 25.53 → 25.38 | -0.6% | ok | Match |
| Swift | [Alamofire/Alamofire](https://github.com/Alamofire/Alamofire/tree/e2b7fd322870326a017e5612c99d66862e4256d2) | 102 | 3,894 | 169.8 → 145.7 | -14.2% | 1.77 → 1.64 | -7.3% | ok | Match |
| C | [torvalds/linux](https://github.com/torvalds/linux/tree/adc218676eef25575469234709c2d87185ca223a) | 59,833 | 4,869,197 | 5,136.3 → 4,795.9 | -6.6% | 194.62 → 192.34 | -1.2% | unsafe | Match |
| C++ | [fmtlib/fmt](https://github.com/fmtlib/fmt/tree/a2d597b3260d4073e9714aca7bc02bedce138701) | 73 | 8,821 | 178.1 → 132.8 | -25.4% | 1.47 → 1.39 | -5.4% | degraded | Match |
| Objective-C | [AFNetworking/AFNetworking](https://github.com/AFNetworking/AFNetworking/tree/d9f589cc2c1fe9d55eb5eea00558010afea7a41e) | 79 | 1,333 | 84.0 → 59.4 | -29.2% | 0.44 → 0.38 | -13.6% | degraded | Match |
| Objective-C++ | [TextureGroup/Texture](https://github.com/TextureGroup/Texture/tree/d8aa8c796dd7770ea177989253ef1cf8878cd50a) | 264 | 5,262 | 201.0 → 203.1 | +1.0% | 5.69 → 5.65 | -0.7% | unsafe | Match |
| PHP | [laravel/framework](https://github.com/laravel/framework/tree/9b9675c0172db37e0f5471649f5933d39cac9e15) | 3,104 | 42,227 | 373.8 → 310.3 | -17.0% | 7.68 → 7.58 | -1.3% | ok | Match |
| Blade | [laravel/breeze](https://github.com/laravel/breeze/tree/5d77b78aef4f1cf2243bbab9d7bb088d86a9b7ce) | 57 | 57 | 111.2 → 87.8 | -21.0% | 0.48 → 0.48 | 0.0% | ok | Match |
| Ruby | [jekyll/jekyll](https://github.com/jekyll/jekyll/tree/97c3bdc822df9d5bea4c269b29a28de5a5e29d70) | 184 | 1,456 | 124.9 → 92.5 | -25.9% | 0.68 → 0.64 | -5.9% | ok | Match |
| Liquid | [Shopify/dawn](https://github.com/Shopify/dawn/tree/ff017e5e8e628baecea4dd43fc94b6c1116fee3e) | 90 | 90 | 101.2 → 74.3 | -26.6% | 0.60 → 0.55 | -8.3% | ok | Match |
| Dart | [felangel/bloc](https://github.com/felangel/bloc/tree/57a02264a155b6146deffbce7c0f19a4d8b2bbb5) | 581 | 2,661 | 188.2 → 162.3 | -13.8% | 1.30 → 1.20 | -7.7% | degraded | Match |
| Blood | [anomalyco/blood](https://github.com/anomalyco/blood/tree/87748da10a04711d69f280fc6ceac0c49da1ff9b) | 6,869 | 354,057 | 7,617.9 → 7,583.1 | -0.5% | 99.92 → 100.10 | +0.2% | ok | Match |
| Bash | [ohmybash/oh-my-bash](https://github.com/ohmybash/oh-my-bash/tree/94c2977eda06f230aafa9628fcd869123f01896b) | 234 | 1,223 | 66.7 → 52.1 | -22.0% | 0.34 → 0.33 | -2.9% | ok | Match |
| Zsh | [ohmyzsh/ohmyzsh](https://github.com/ohmyzsh/ohmyzsh/tree/fb8eb6ccb610ea99351a3c8bb76d147f2571fd02) | 424 | 1,079 | 111.2 → 86.6 | -22.1% | 0.79 → 0.75 | -5.1% | unsafe | Match |
| PowerShell | [pester/Pester](https://github.com/pester/Pester/tree/3c2bdb56b5f2af72b65d6d6b694aa0a9c1a5e7f6) | 273 | 844 | 140.9 → 119.5 | -15.2% | 0.58 → 0.59 | +1.7% | degraded | Match |
| Common Lisp | [lem-project/lem](https://github.com/lem-project/lem/tree/c6d16dbc06b37dd12e263ef4d9cb148de5979cf7) | 919 | 9,280 | 214.0 → 197.1 | -7.9% | 3.87 → 3.80 | -1.8% | ok | Match |
| Clojure | [clojure/clojure](https://github.com/clojure/clojure/tree/fa861c4ea728b99cdd8daee82de3ae7bb8dfea77) | 143 | 2,446 | 162.5 → 121.5 | -25.2% | 1.38 → 1.35 | -2.2% | ok | Match |
| ClojureScript | [reagent-project/reagent](https://github.com/reagent-project/reagent/tree/9843fc71889b379393584a10237b68f59d46dd75) | 67 | 745 | 80.4 → 65.2 | -19.0% | 0.33 → 0.30 | -9.1% | ok | Match |
| Elixir | [phoenixframework/phoenix](https://github.com/phoenixframework/phoenix/tree/867ca8d352be0dd9c2c9cc4e91892ac8a6fa2a62) | 209 | 2,839 | 138.4 → 104.6 | -24.4% | 0.99 → 0.94 | -5.1% | ok | Match |
| Erlang | [ninenines/cowboy](https://github.com/ninenines/cowboy/tree/58363252df392d3b24fd680c01fd2994828a599f) | 196 | 3,668 | 99.7 → 80.5 | -19.3% | 0.63 → 0.57 | -9.5% | ok | Match |
| COBOL | [openmainframeproject/cobol-programming-course](https://github.com/openmainframeproject/cobol-programming-course/tree/780b1c9624e066b9d784a738896e493282c5fbf4) | 32 | 207 | 54.4 → 52.5 | -3.5% | 0.31 → 0.31 | 0.0% | ok | Match |
| Fortran | [fortran-lang/stdlib](https://github.com/fortran-lang/stdlib/tree/bdbdac690b50703fad74c665b7804b8a7e61a3e6) | 425 | 1,582 | 137.8 → 109.2 | -20.7% | 0.61 → 0.52 | -14.8% | ok | Match |
| Verilog | [YosysHQ/picorv32](https://github.com/YosysHQ/picorv32/tree/ef203c2b0a3fb793280f5114941416c425c5b461) | 41 | 857 | 66.9 → 51.6 | -23.0% | 0.27 → 0.24 | -11.1% | degraded | Match |
| SystemVerilog | [lowRISC/ibex](https://github.com/lowRISC/ibex/tree/8dab66b514ab57f9705cfbaaf70d272fa27c58cc) | 196 | 2,702 | 143.0 → 113.8 | -20.5% | 0.66 → 0.60 | -9.1% | ok | Match |
| HCL | [terraform-aws-modules/terraform-aws-vpc](https://github.com/terraform-aws-modules/terraform-aws-vpc/tree/de96717ffa9ef9315ea14687055c0d53f85db5c6) | 77 | 1,928 | 50.0 → 44.0 | -12.0% | 0.24 → 0.21 | -12.5% | ok | Match |
| YAML | [actions/starter-workflows](https://github.com/actions/starter-workflows/tree/e3c451d60f119b71caebf13c98ac45da6e15b4b7) | 186 | 892 | 68.7 → 51.3 | -25.3% | 0.32 → 0.28 | -12.5% | ok | Match |
| XML | [google/flexbox-layout](https://github.com/google/flexbox-layout/tree/366b461fd0425bfaa9872b1d9af9da3055d3bc74) | 108 | 266 | 142.5 → 120.7 | -15.3% | 1.67 → 1.63 | -2.4% | ok | Match |
| Markdown | [EbookFoundation/free-programming-books](https://github.com/EbookFoundation/free-programming-books/tree/b56d127896f32764a2b457d4045691b575d0aaea) | 219 | 3,260 | 62.3 → 49.1 | -21.3% | 0.35 → 0.29 | -17.1% | ok | Match |
| SQL | [timescale/timescaledb](https://github.com/timescale/timescaledb/tree/dc8715d7935b10f9dd552bc48757a0d93b2113e6) | 694 | 4,824 | 223.4 → 182.1 | -18.5% | 3.88 → 3.73 | -3.9% | unsafe | Match |
| Protocol Buffers | [protocolbuffers/protobuf](https://github.com/protocolbuffers/protobuf/tree/acd37a186f2decd7c4a06a5becc364b974a06efd) | 484 | 3,637 | 861.3 → 737.8 | -14.3% | 38.30 → 60.74 | +58.6% | unsafe | Match |
| CUE | [cue-lang/cue](https://github.com/cue-lang/cue/tree/2d6a81649d78778b14649e39afa5976c4671877e) | 300 | 3,014 | 268.9 → 234.9 | -12.7% | 3.75 → 3.79 | +1.1% | ok | Match |
| MATLAB | [MATPOWER/matpower](https://github.com/MATPOWER/matpower/tree/244995c665425097404df6e929fade55d53b7b3c) | 990 | 2,906 | 524.8 → 439.1 | -16.3% | 4.84 → 4.90 | +1.2% | ok | Match |
| Julia | [JuliaData/DataFrames.jl](https://github.com/JuliaData/DataFrames.jl/tree/f995e957e0b999693ddae529f55fb019010dcf38) | 73 | 1,470 | 167.3 → 149.1 | -10.9% | 1.44 → 1.40 | -2.8% | ok | Match |
| R | [tidyverse/dplyr](https://github.com/tidyverse/dplyr/tree/819c99f7284b3a413b391c60bea49ae7bfb8bafc) | 195 | 954 | 96.9 → 65.1 | -32.8% | 0.39 → 0.34 | -12.8% | ok | Match |
| Lua | [nvim-lua/plenary.nvim](https://github.com/nvim-lua/plenary.nvim/tree/74b06c6c75e4eeb3108ec01852001636d85a932b) | 113 | 607 | 72.6 → 46.3 | -36.2% | 0.45 → 0.40 | -11.1% | ok | Match |
| Perl | [mojolicious/mojo](https://github.com/mojolicious/mojo/tree/02a89b7fe7b87861a2f621878f15b680b5770a9b) | 167 | 1,483 | 87.1 → 69.4 | -20.3% | 0.41 → 0.41 | 0.0% | degraded | Match |
| GDScript | [godotengine/godot-demo-projects](https://github.com/godotengine/godot-demo-projects/tree/64e8cd6dd1495acf1dfa1461d632b9b18abeab0e) | 462 | 2,614 | 363.2 → 373.9 | +2.9% | 2.38 → 2.35 | -1.3% | ok | Match |
| DreamMaker | [tgstation/tgstation](https://github.com/tgstation/tgstation/tree/1301d98b1efae362bea9dbf5e0c4704c398edb2f) | 7,533 | 110,940 | 448.7 → 407.8 | -9.1% | 10.48 → 10.20 | -2.7% | degraded | Match |
| Haskell | [jgm/pandoc](https://github.com/jgm/pandoc/tree/8c4589f5cb9399fa37b357ffeba9113d6933829e) | 383 | 15,537 | 222.8 → 191.4 | -14.1% | 2.03 → 2.08 | +2.5% | ok | Match |
| OCaml | [ocaml/dune](https://github.com/ocaml/dune/tree/1b1a5a171a8fca3bc4f9f26fde97982c98b7508a) | 2,675 | 30,206 | 255.8 → 224.0 | -12.4% | 6.52 → 6.50 | -0.3% | degraded | Match |
| Gherkin | [cucumber/cucumber-ruby](https://github.com/cucumber/cucumber-ruby/tree/7dc38455348d85fdafbfdc744f927d1e77b9cf1d) | 154 | 505 | 95.7 → 70.6 | -26.2% | 0.63 → 0.61 | -3.2% | ok | Match |
| Robot Framework | [robotframework/robotframework](https://github.com/robotframework/robotframework/tree/29ebd9accbaa8cf637c7dd250eb0c1f11b61270d) | 1,373 | 15,728 | 240.6 → 201.1 | -16.4% | 2.53 → 2.49 | -1.6% | ok | Match |
| Zig | [zigtools/zls](https://github.com/zigtools/zls/tree/ceb8d3f6a070cfd7b596406f799fbb693c3c92ff) | 91 | 2,100 | 127.7 → 91.7 | -28.2% | 0.79 → 0.73 | -7.6% | degraded | Match |
| Solidity | [OpenZeppelin/openzeppelin-contracts](https://github.com/OpenZeppelin/openzeppelin-contracts/tree/b720083a30d8acf1f5aff337f2e1c085866db8eb) | 458 | 5,859 | 165.5 → 121.1 | -26.8% | 1.92 → 1.86 | -3.1% | ok | Match |
| Apex | [trailheadapps/apex-recipes](https://github.com/trailheadapps/apex-recipes/tree/40e9e72def61f4c29d12448a16769aff3c3e48a7) | 142 | 1,076 | 86.0 → 65.9 | -23.4% | 0.50 → 0.43 | -14.0% | ok | Match |
| Pascal | [synopse/mORMot2](https://github.com/synopse/mORMot2/tree/814f8b3d4133fd7b1819925ff97a23ace66b20f2) | 637 | 34,868 | 362.8 → 339.4 | -6.4% | 6.05 → 5.92 | -2.1% | ok | Match |
| QML | [caelestia-dots/shell](https://github.com/caelestia-dots/shell/tree/d4880a2b7a95968ff5797bb2846e501e5335f730) | 298 | 2,394 | 133.8 → 95.7 | -28.5% | 0.91 → 0.81 | -11.0% | unsafe | Match |

## Fast profile

| Language | Project | Files | Symbols | Peak MiB before → after | RSS change | Seconds before → after | Time change | Health | Bytes |
|---|---|---:|---:|---:|---:|---:|---:|---|---|
| Rust | [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep/tree/496a9db8afade4e21334133af92fabff15f7cf4e) | 105 | 4,178 | 66.9 → 67.6 | +1.0% | 0.35 → 0.36 | +2.9% | ok | Match |
| Rattle | [anthropics/rattle](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56) | 7,626 | 149,529 | 539.7 → 536.2 | -0.6% | 35.91 → 35.96 | +0.1% | ok | Match |
| Go | [kubernetes/kubernetes](https://github.com/kubernetes/kubernetes) | 10,731 | 170,526 | 688.9 → 679.5 | -1.4% | 22.23 → 22.78 | +2.5% | ok | Match |
| Python | [pallets/flask](https://github.com/pallets/flask/tree/49943b5a94413a530761350f04e896f76e8d620e) | 83 | 1,606 | 51.7 → 49.9 | -3.6% | 0.45 → 0.45 | 0.0% | ok | Match |
| JavaScript | [axios/axios](https://github.com/axios/axios/tree/e9c14fc86c19d0ae803f6b4f0cb318e6c94b1787) | 266 | 1,508 | 75.5 → 79.0 | +4.7% | 1.70 → 1.74 | +2.4% | ok | Match |
| TypeScript | [angular/angular](https://github.com/angular/angular/tree/e7566c3c475560616f97de2ab3c8f8d6f83be015) | 5,384 | 54,297 | 267.5 → 272.9 | +2.0% | 18.95 → 19.07 | +0.6% | ok | Match |
| Vue | [vuejs/vitepress](https://github.com/vuejs/vitepress/tree/82705dd4c47e349ca05fab497283b5fa618f43b7) | 76 | 272 | 60.8 → 60.1 | -1.2% | 0.81 → 0.81 | 0.0% | ok | Match |
| Astro | [withastro/docs](https://github.com/withastro/docs/tree/99848a79de4c68f570b424022dd2d7d6a69adab7) | 81 | 254 | 115.2 → 110.9 | -3.8% | 1.23 → 1.23 | 0.0% | ok | Match |
| Svelte | [sveltejs/svelte](https://github.com/sveltejs/svelte/tree/1ead99a38e67055c944c0eef58c4d2a7d51223e3) | 5,509 | 9,977 | 160.8 → 156.3 | -2.8% | 6.15 → 6.18 | +0.5% | ok | Match |
| EJS | [mde/ejs](https://github.com/mde/ejs/tree/f40249b8a853cf52d39f7183bda8b494002f83d8) | 55 | 2 | 38.2 → 37.2 | -2.5% | 0.27 → 0.27 | 0.0% | ok | Match |
| Java | [google/gson](https://github.com/google/gson/tree/e44a74aa314719656369f5f6773fe0d358f8a8cd) | 271 | 5,640 | 43.4 → 42.8 | -1.5% | 0.32 → 0.30 | -6.2% | ok | Match |
| Kotlin | [lysine-dev/okhttp](https://github.com/lysine-dev/okhttp/tree/4a67f2b6ccdd6679ebaf5a3d081322f2298ab543) | 618 | 12,209 | 96.5 → 101.7 | +5.5% | 0.66 → 0.72 | +9.1% | degraded | Match |
| Groovy | [spockframework/spock](https://github.com/spockframework/spock/tree/16fda0ec990aded53f8462ad17f657af496183f3) | 638 | 5,986 | 58.3 → 57.3 | -1.7% | 0.44 → 0.43 | -2.3% | ok | Match |
| Scala | [typelevel/cats](https://github.com/typelevel/cats/tree/6b9072cae7d0a72d02b70f6203468d23eea82255) | 840 | 13,227 | 93.4 → 94.7 | +1.4% | 0.56 → 0.57 | +1.8% | ok | Match |
| C# | [DapperLib/Dapper](https://github.com/DapperLib/Dapper/tree/27e7a3df142f93eac625e71368897be814e06823) | 177 | 3,882 | 51.5 → 51.5 | -0.1% | 0.46 → 0.46 | 0.0% | ok | Match |
| F# | [fsprojects/Paket](https://github.com/fsprojects/Paket/tree/81b2e1ebb977f9083c2422f65daabedf2027ad19) | 297 | 5,751 | 98.1 → 101.9 | +3.9% | 1.12 → 1.13 | +0.9% | degraded | Match |
| Visual Basic .NET | [dotnet/samples](https://github.com/dotnet/samples/tree/0548526c92d9ade7f272bf53fbd9c04fc2618688) | 469 | 3,429 | 308.7 → 313.9 | +1.7% | 7.40 → 7.36 | -0.5% | ok | Match |
| XAML | [MaterialDesignInXAML/MaterialDesignInXamlToolkit](https://github.com/MaterialDesignInXAML/MaterialDesignInXamlToolkit/tree/b003e94d61239b5e417aebdac7e48f5211cdd072) | 384 | 384 | 125.5 → 144.1 | +14.8% | 1.61 → 1.54 | -4.3% | ok | Match |
| MSBuild Project | [dotnet/extensions](https://github.com/dotnet/extensions/tree/69efda2f99b0b085b1c9581a638cf03d577bc386) | 154 | 308 | 185.4 → 190.1 | +2.5% | 3.03 → 3.10 | +2.3% | ok | Match |
| Razor | [MudBlazor/MudBlazor](https://github.com/MudBlazor/MudBlazor/tree/36b820e91a5ae887b768ce4b17a18922310c4a5e) | 2,164 | 8,961 | 256.4 → 255.9 | -0.2% | 2.86 → 2.88 | +0.7% | ok | Match |
| Swift | [Alamofire/Alamofire](https://github.com/Alamofire/Alamofire/tree/e2b7fd322870326a017e5612c99d66862e4256d2) | 102 | 3,894 | 87.7 → 86.8 | -1.1% | 0.56 → 0.55 | -1.8% | ok | Match |
| C | [torvalds/linux](https://github.com/torvalds/linux/tree/adc218676eef25575469234709c2d87185ca223a) | 59,843 | 1,822,455 | 2,606.1 → 2,561.2 | -1.7% | 55.76 → 56.47 | +1.3% | ok | Match |
| C++ | [fmtlib/fmt](https://github.com/fmtlib/fmt/tree/a2d597b3260d4073e9714aca7bc02bedce138701) | 73 | 8,807 | 82.6 → 81.8 | -0.9% | 0.75 → 0.73 | -2.7% | degraded | Match |
| Objective-C | [AFNetworking/AFNetworking](https://github.com/AFNetworking/AFNetworking/tree/d9f589cc2c1fe9d55eb5eea00558010afea7a41e) | 79 | 1,333 | 24.8 → 25.8 | +4.3% | 0.20 → 0.18 | -10.0% | degraded | Match |
| Objective-C++ | [TextureGroup/Texture](https://github.com/TextureGroup/Texture/tree/d8aa8c796dd7770ea177989253ef1cf8878cd50a) | 264 | 5,262 | 207.7 → 200.4 | -3.5% | 5.15 → 5.13 | -0.4% | unsafe | Match |
| PHP | [laravel/framework](https://github.com/laravel/framework/tree/9b9675c0172db37e0f5471649f5933d39cac9e15) | 3,104 | 42,227 | 238.5 → 233.3 | -2.2% | 2.78 → 2.75 | -1.1% | ok | Match |
| Blade | [laravel/breeze](https://github.com/laravel/breeze/tree/5d77b78aef4f1cf2243bbab9d7bb088d86a9b7ce) | 57 | 57 | 41.1 → 41.8 | +1.7% | 0.29 → 0.29 | 0.0% | ok | Match |
| Ruby | [jekyll/jekyll](https://github.com/jekyll/jekyll/tree/97c3bdc822df9d5bea4c269b29a28de5a5e29d70) | 184 | 1,456 | 53.0 → 52.1 | -1.6% | 0.29 → 0.30 | +3.4% | ok | Match |
| Liquid | [Shopify/dawn](https://github.com/Shopify/dawn/tree/ff017e5e8e628baecea4dd43fc94b6c1116fee3e) | 90 | 90 | 50.5 → 47.7 | -5.6% | 0.45 → 0.43 | -4.4% | ok | Match |
| Dart | [felangel/bloc](https://github.com/felangel/bloc/tree/57a02264a155b6146deffbce7c0f19a4d8b2bbb5) | 581 | 2,661 | 100.2 → 93.5 | -6.7% | 0.72 → 0.70 | -2.8% | degraded | Match |
| Blood | [anomalyco/blood](https://github.com/anomalyco/blood/tree/87748da10a04711d69f280fc6ceac0c49da1ff9b) | 6,869 | 354,057 | 5,683.8 → 5,670.5 | -0.2% | 63.98 → 63.78 | -0.3% | ok | Match |
| Bash | [ohmybash/oh-my-bash](https://github.com/ohmybash/oh-my-bash/tree/94c2977eda06f230aafa9628fcd869123f01896b) | 234 | 1,223 | 26.9 → 28.8 | +7.0% | 0.19 → 0.19 | 0.0% | ok | Match |
| Zsh | [ohmyzsh/ohmyzsh](https://github.com/ohmyzsh/ohmyzsh/tree/fb8eb6ccb610ea99351a3c8bb76d147f2571fd02) | 424 | 1,079 | 51.3 → 50.5 | -1.6% | 0.53 → 0.53 | 0.0% | unsafe | Match |
| PowerShell | [pester/Pester](https://github.com/pester/Pester/tree/3c2bdb56b5f2af72b65d6d6b694aa0a9c1a5e7f6) | 273 | 844 | 78.0 → 78.3 | +0.4% | 0.27 → 0.27 | 0.0% | degraded | Match |
| Common Lisp | [lem-project/lem](https://github.com/lem-project/lem/tree/c6d16dbc06b37dd12e263ef4d9cb148de5979cf7) | 919 | 9,280 | 147.6 → 155.6 | +5.4% | 3.40 → 3.35 | -1.5% | ok | Match |
| Clojure | [clojure/clojure](https://github.com/clojure/clojure/tree/fa861c4ea728b99cdd8daee82de3ae7bb8dfea77) | 143 | 2,446 | 76.5 → 75.8 | -0.9% | 0.46 → 0.46 | 0.0% | ok | Match |
| ClojureScript | [reagent-project/reagent](https://github.com/reagent-project/reagent/tree/9843fc71889b379393584a10237b68f59d46dd75) | 67 | 745 | 40.4 → 40.7 | +0.8% | 0.20 → 0.21 | +5.0% | ok | Match |
| Elixir | [phoenixframework/phoenix](https://github.com/phoenixframework/phoenix/tree/867ca8d352be0dd9c2c9cc4e91892ac8a6fa2a62) | 209 | 2,839 | 67.4 → 64.8 | -3.8% | 0.69 → 0.68 | -1.4% | ok | Match |
| Erlang | [ninenines/cowboy](https://github.com/ninenines/cowboy/tree/58363252df392d3b24fd680c01fd2994828a599f) | 196 | 3,668 | 61.6 → 60.8 | -1.2% | 0.33 → 0.34 | +3.0% | ok | Match |
| COBOL | [openmainframeproject/cobol-programming-course](https://github.com/openmainframeproject/cobol-programming-course/tree/780b1c9624e066b9d784a738896e493282c5fbf4) | 32 | 207 | 58.6 → 54.4 | -7.1% | 0.25 → 0.26 | +4.0% | ok | Match |
| Fortran | [fortran-lang/stdlib](https://github.com/fortran-lang/stdlib/tree/bdbdac690b50703fad74c665b7804b8a7e61a3e6) | 425 | 1,582 | 80.0 → 80.7 | +1.0% | 0.36 → 0.34 | -5.6% | ok | Match |
| Verilog | [YosysHQ/picorv32](https://github.com/YosysHQ/picorv32/tree/ef203c2b0a3fb793280f5114941416c425c5b461) | 41 | 857 | 22.6 → 23.2 | +2.4% | 0.12 → 0.13 | +8.3% | ok | Match |
| SystemVerilog | [lowRISC/ibex](https://github.com/lowRISC/ibex/tree/8dab66b514ab57f9705cfbaaf70d272fa27c58cc) | 196 | 2,702 | 64.7 → 65.9 | +1.8% | 0.38 → 0.37 | -2.6% | ok | Match |
| HCL | [terraform-aws-modules/terraform-aws-vpc](https://github.com/terraform-aws-modules/terraform-aws-vpc/tree/de96717ffa9ef9315ea14687055c0d53f85db5c6) | 77 | 1,928 | 42.2 → 40.9 | -3.0% | 0.19 → 0.18 | -5.3% | ok | Match |
| YAML | [actions/starter-workflows](https://github.com/actions/starter-workflows/tree/e3c451d60f119b71caebf13c98ac45da6e15b4b7) | 186 | 892 | 24.7 → 24.5 | -0.8% | 0.16 → 0.15 | -6.2% | ok | Match |
| XML | [google/flexbox-layout](https://github.com/google/flexbox-layout/tree/366b461fd0425bfaa9872b1d9af9da3055d3bc74) | 108 | 266 | 95.8 → 87.2 | -8.9% | 0.59 → 0.60 | +1.7% | ok | Match |
| Markdown | [EbookFoundation/free-programming-books](https://github.com/EbookFoundation/free-programming-books/tree/b56d127896f32764a2b457d4045691b575d0aaea) | 219 | 3,260 | 29.5 → 30.4 | +2.9% | 0.15 → 0.15 | 0.0% | ok | Match |
| SQL | [timescale/timescaledb](https://github.com/timescale/timescaledb/tree/dc8715d7935b10f9dd552bc48757a0d93b2113e6) | 694 | 4,824 | 125.2 → 126.0 | +0.7% | 0.82 → 0.85 | +3.7% | unsafe | Match |
| Protocol Buffers | [protocolbuffers/protobuf](https://github.com/protocolbuffers/protobuf/tree/acd37a186f2decd7c4a06a5becc364b974a06efd) | 484 | 3,637 | 504.4 → 509.8 | +1.1% | 10.32 → 10.33 | +0.1% | degraded | Match |
| CUE | [cue-lang/cue](https://github.com/cue-lang/cue/tree/2d6a81649d78778b14649e39afa5976c4671877e) | 300 | 3,014 | 147.9 → 149.9 | +1.3% | 1.52 → 1.48 | -2.6% | ok | Match |
| MATLAB | [MATPOWER/matpower](https://github.com/MATPOWER/matpower/tree/244995c665425097404df6e929fade55d53b7b3c) | 990 | 2,906 | 304.9 → 357.8 | +17.4% | 3.85 → 3.90 | +1.3% | ok | Match |
| Julia | [JuliaData/DataFrames.jl](https://github.com/JuliaData/DataFrames.jl/tree/f995e957e0b999693ddae529f55fb019010dcf38) | 73 | 1,470 | 74.8 → 80.3 | +7.4% | 0.47 → 0.48 | +2.1% | ok | Match |
| R | [tidyverse/dplyr](https://github.com/tidyverse/dplyr/tree/819c99f7284b3a413b391c60bea49ae7bfb8bafc) | 195 | 954 | 38.5 → 42.4 | +10.0% | 0.17 → 0.18 | +5.9% | ok | Match |
| Lua | [nvim-lua/plenary.nvim](https://github.com/nvim-lua/plenary.nvim/tree/74b06c6c75e4eeb3108ec01852001636d85a932b) | 113 | 607 | 23.2 → 24.0 | +3.6% | 0.29 → 0.28 | -3.4% | ok | Match |
| Perl | [mojolicious/mojo](https://github.com/mojolicious/mojo/tree/02a89b7fe7b87861a2f621878f15b680b5770a9b) | 167 | 1,483 | 40.2 → 39.9 | -0.7% | 0.20 → 0.19 | -5.0% | degraded | Match |
| GDScript | [godotengine/godot-demo-projects](https://github.com/godotengine/godot-demo-projects/tree/64e8cd6dd1495acf1dfa1461d632b9b18abeab0e) | 462 | 2,614 | 370.3 → 369.2 | -0.3% | 2.03 → 2.01 | -1.0% | ok | Match |
| DreamMaker | [tgstation/tgstation](https://github.com/tgstation/tgstation/tree/1301d98b1efae362bea9dbf5e0c4704c398edb2f) | 7,533 | 110,940 | 307.1 → 296.5 | -3.5% | 8.98 → 9.00 | +0.2% | degraded | Match |
| Haskell | [jgm/pandoc](https://github.com/jgm/pandoc/tree/8c4589f5cb9399fa37b357ffeba9113d6933829e) | 383 | 15,537 | 126.9 → 126.5 | -0.3% | 1.02 → 1.03 | +1.0% | ok | Match |
| OCaml | [ocaml/dune](https://github.com/ocaml/dune/tree/1b1a5a171a8fca3bc4f9f26fde97982c98b7508a) | 2,675 | 30,206 | 143.9 → 145.9 | +1.4% | 6.72 → 6.73 | +0.1% | degraded | Match |
| Gherkin | [cucumber/cucumber-ruby](https://github.com/cucumber/cucumber-ruby/tree/7dc38455348d85fdafbfdc744f927d1e77b9cf1d) | 154 | 505 | 29.8 → 29.4 | -1.3% | 0.19 → 0.19 | 0.0% | ok | Match |
| Robot Framework | [robotframework/robotframework](https://github.com/robotframework/robotframework/tree/29ebd9accbaa8cf637c7dd250eb0c1f11b61270d) | 1,373 | 15,728 | 117.5 → 110.5 | -5.9% | 2.70 → 2.63 | -2.6% | ok | Match |
| Zig | [zigtools/zls](https://github.com/zigtools/zls/tree/ceb8d3f6a070cfd7b596406f799fbb693c3c92ff) | 91 | 2,100 | 61.1 → 61.3 | +0.3% | 0.88 → 0.88 | 0.0% | degraded | Match |
| Solidity | [OpenZeppelin/openzeppelin-contracts](https://github.com/OpenZeppelin/openzeppelin-contracts/tree/b720083a30d8acf1f5aff337f2e1c085866db8eb) | 458 | 5,859 | 72.3 → 72.4 | +0.1% | 1.85 → 1.85 | 0.0% | ok | Match |
| Apex | [trailheadapps/apex-recipes](https://github.com/trailheadapps/apex-recipes/tree/40e9e72def61f4c29d12448a16769aff3c3e48a7) | 142 | 1,076 | 37.7 → 38.1 | +1.1% | 0.28 → 0.28 | 0.0% | ok | Match |
| Pascal | [synopse/mORMot2](https://github.com/synopse/mORMot2/tree/814f8b3d4133fd7b1819925ff97a23ace66b20f2) | 637 | 34,868 | 284.2 → 303.5 | +6.8% | 4.44 → 4.49 | +1.1% | ok | Match |
| QML | [caelestia-dots/shell](https://github.com/caelestia-dots/shell/tree/d4880a2b7a95968ff5797bb2846e501e5335f730) | 298 | 2,394 | 54.9 → 55.6 | +1.2% | 0.40 → 0.41 | +2.5% | unsafe | Match |

## Method

The sample covers all 32 registered families. Projects were chosen for public adoption and the presence of the selected source language. The results describe the chosen projects. They do not estimate ecosystem-wide performance. GitHub star counts were recorded at selection. The Git tree and local commit for each entry are pinned in the CSV.

We used 63 shallow bare snapshots of default branches plus the [previously measured](cpu-performance.md) Linux, Kubernetes and Angular pairs on the same machine and binaries. The Kubernetes benchmark uses the existing normalized local archive at `10a71e9e0`. Its upstream link opens the project because the local commit is specific to this archive. We used the first fast pair for all three prior projects. These three projects ran in batches by build, baseline first.

Release processes ran serially on an Intel Xeon W-3245 Mac. Each measured invocation used `ENTIRE_GRAPH_NEXT=all ENTIRE_GRAPH_CPU_TRACE=1 standalone-graph --profile <full|fast> <repo>`, with the persistent cache disabled and no resident sidecar. The timer covered startup, Git input, extraction, resolution and NDJSON output to a regular file. It excluded fetching, comparing and reporting. Each pair used the same repo path and revision. No project builds or project tests were run.

The 63 new measurements per profile alternate run order by registry position and reverse it for fast mode. macOS `/usr/bin/time -l` supplied elapsed seconds and maximum RSS, converted to MiB. The first pass used one pair per repo and profile. OS caches were left intact. Variations in loading, process startup, short runs and the 0.01-second timer resolution can outweigh small differences. Each median gives every repository equal weight. Deltas use unrounded RSS readings. The CSV includes run order, stage durations and repository totals.
