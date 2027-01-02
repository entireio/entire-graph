# Phase 1 difference ledger

The [original comparison](comparison.md) and supplemental replays recorded 282 decisions.
At `f3673bdfb`, 36 no longer match a difference between the two Rust routes. Splitting
[direct](#jvm-direct-construction) and [helper](#jvm-helper-construction) construction
evidence left 247 active decisions. The Go range change resolved two more,
leaving 245 active decisions. The SQL dialects added 15, which makes 260. The
[section on SQL](#sql-dialects) has what the replayed fixtures do not show, two open
regressions and the known limits.
**Equivalent** means the same records occur in a different, repeatable order allowed by
[the snapshot contract](../../../../../docs/snapshot-format.md#streaming-ndjson).
**Resolved** preserves the original judgment for a difference that no longer occurs.
Agreement alone does not establish correctness.

| Family | New core right | Equivalent | Resolved (old engine right) | Resolved (both wrong) |
|---|---:|---:|---:|---:|
| [automation](#family-automation) | 1 | 0 | 0 | 0 |
| [beam](#family-beam) | 7 | 0 | 0 | 0 |
| [c_family](#family-c_family) | 19 | 0 | 2 | 1 |
| [dart](#family-dart) | 3 | 0 | 0 | 0 |
| [data](#family-data) | 18 | 0 | 0 | 0 |
| [dotnet](#family-dotnet) | 6 | 0 | 0 | 0 |
| [functional](#family-functional) | 1 | 0 | 0 | 0 |
| [go](#family-go) | 16 | 0 | 2 | 0 |
| [hcl](#family-hcl) | 1 | 0 | 0 | 0 |
| [javascript](#family-javascript) | 26 | 0 | 7 | 3 |
| [jvm](#family-jvm) | 34 | 0 | 3 | 3 |
| [markup](#family-markup) | 10 | 0 | 1 | 1 |
| [php](#family-php) | 12 | 0 | 0 | 0 |
| [python](#family-python) | 19 | 0 | 1 | 1 |
| [qml](#family-qml) | 1 | 0 | 0 | 0 |
| [rattle](#family-rattle) | 1 | 0 | 0 | 0 |
| [ruby](#family-ruby) | 10 | 0 | 0 | 0 |
| [rust](#family-rust) | 25 | 0 | 7 | 1 |
| [scala](#family-scala) | 3 | 0 | 0 | 0 |
| [scientific](#family-scientific) | 5 | 0 | 0 | 0 |
| [shared](#family-shared) | 22 | 6 | 3 | 0 |
| [swift](#family-swift) | 10 | 0 | 0 | 0 |
| [yaml](#family-yaml) | 4 | 0 | 0 | 0 |
| **Total** | 254 | 6 | 26 | 10 |

The two resolved columns count the original Old engine right and Both wrong
judgments. The two later resolutions were New core right and Equivalent.

Active totals are 254 New core right, 6 Equivalent, 0 Old engine right, 0 Both wrong and 0 Excluded.
The two [open regressions](#open-regressions) have no key and are not counted.
The event counts below are historical. Each counts a changed record occurrence in one direction,
profile and stage. The 15 supplemental entries count only the fresh stage. Shared entries cover
derived records, ordering and diagnostics separately.

The [public fixture keys](differences.jsonl) and [repository witnesses](repository-witnesses.json)
cover every active decision. See the [replay instructions](../../../../../tools/phase1/README.md).
Run `entire-graph snapshot --worktree --repo . --no-cache --profile full --format ndjson`
with `ENTIRE_GRAPH_NEXT` unset and then set to `all`, preserving the example's file names and line
breaks. Use the initial build for resolved entries. Probe and corpus IDs refer to
`tools/phase1/fixtures.py` and `internal/corpus/testdata`. Test paths are relative to
`rust/graph-core/src/next/` unless otherwise indicated.

## Family automation

### automation-rule-outline

**New core right** · 112 events

A Gherkin Rule contains its Scenario Outline, while an earlier Scenario stays under the Feature.

**Fixture** `langmatrix/gherkin`

- **Old** Feature CONTAINS Show a total, no Rule symbol.
- **New** Rule declaration and DEFINES, Feature CONTAINS Rule, Rule CONTAINS Show a total, updated scenario container, exact 1.0.
- **Reference** Cucumber gherkin-official 43.1.2 Parser.parse places Show a total under the Rule. Compiler.compile returned Post an entry and Show a total.
- **Decision** The Rule is a distinct lexical scope. Expansion of the example table preserves the scenario definition.
- **Test** `lang/automation/gherkin.rs::cucumber_rule_owns_the_scenario_outline_but_not_a_prior_scenario`

## Family beam

### beam-elixir-arity

**New core right** · 8 events

An Elixir wrapper calls a different arity of the same function name.

**Fixture** `next/lang/beam/phase1_beam.rs::elixir_punctuation_current_module_and_overloads — cases/elixir-recursion, scale(n) calls scale(n,2)`

- **Old** No edge.
- **New** scale/1 to scale/2 exact 0.92.
- **Reference** Elixir 1.14 with OTP 25, :beam_disasm: The scale/1 code ends in call_only to Steps.scale/2.
- **Decision** These are distinct module functions.
- **Test** `lang/beam/phase1_beam.rs::elixir_punctuation_current_module_and_overloads`

### beam-elixir-lines

**New core right** · 160 events

A local invocation is inside a multiline function, including guarded clauses.

**Fixture** `next/lang/beam/phase1_beam.rs::elixir_sibling_modules_and_precise_local_lines — langmatrix/elixir, Fixtures.Ledger.double calls add on line 9`

- **Old** Same target exact 0.92 with evidence spanning the full definition, lines 8–10.
- **New** Same target and confidence with evidence at the invocation, line 9.
- **Reference** Elixir 1.14 with OTP 25, :beam_disasm: The compiled call names Fixtures.Ledger.add/2 and the quoted call node begins on line 9.
- **Decision** A call-site record should identify the invocation rather than the enclosing definition.
- **Test** `lang/beam/phase1_beam.rs::elixir_sibling_modules_and_precise_local_lines`

### beam-elixir-module

**New core right** · 16 events

A current-module remote call names a public function.

**Fixture** `next/lang/beam/phase1_beam.rs::elixir_punctuation_current_module_and_overloads — corpus/case-0629, Svc.d invokes __MODULE__.insert(x)`

- **Old** No edge.
- **New** Svc.insert exact 0.92.
- **Reference** Elixir 1.14 with OTP 25, :beam_disasm: The call_ext_only instruction names Svc.insert/1. In cases/elixir-alias the compiler rejects an unrelated undefined helper/1. The isolated a/1 and b/1 pair emits the current-module call.
- **Decision** The explicit current-module receiver selects the public function independent of similarly named modules.
- **Test** `lang/beam/phase1_beam.rs::elixir_punctuation_current_module_and_overloads`

### beam-elixir-modules

**New core right** · 24 events

Two Elixir modules define a function of the same name and arity.

**Fixture** `next/lang/beam/phase1_beam.rs::elixir_sibling_modules_and_precise_local_lines — corpus/case-0635, ModuleA.go and ModuleB.run call process/1`

- **Old** name_only 0.62 from the whole function in full, absent in fast.
- **New** exact 0.92 to the function in the calling module, with line 3 or 17 in full.
- **Reference** Elixir 1.14 with OTP 25, :beam_disasm: The two call_only instructions name ModuleA.process/1 and ModuleB.process/1 respectively.
- **Decision** A second module in the file does not introduce ambiguity.
- **Test** `lang/beam/phase1_beam.rs::elixir_sibling_modules_and_precise_local_lines`

### beam-elixir-punctuation

**New core right** · 16 events

An Elixir function has a question mark or exclamation point suffix.

**Fixture** `next/lang/beam/phase1_beam.rs::elixir_punctuation_current_module_and_overloads — corpus/case-0636, Foo.caller invokes get! and valid?`

- **Old** No calls.
- **New** Both exact 0.92 in full and fast.
- **Reference** Elixir 1.14 with OTP 25, :beam_disasm: The call and call_last instructions name Foo.get!/1 and Foo.valid?/1, distinct from get/1 and valid/1.
- **Decision** Retain the punctuation in function identifiers.
- **Test** `lang/beam/phase1_beam.rs::elixir_punctuation_current_module_and_overloads`

### beam-erlang-remote

**New core right** · 8 events

A remote call and a capture name the same Erlang function.

**Fixture** `next/lang/beam/phase1_beam.rs::erlang_remote_capture_and_recursion_observe_arity — corpus/case-0757, util:fmt(?MAX) and fun util:fmt/1`

- **Old** Extra util:fmt/2 exact 0.90.
- **New** Only the util:fmt/1 target.
- **Reference** Elixir 1.14 with OTP 25, :beam_disasm: The start/0 BEAM code contains call_ext to util:fmt/1 and a literal fun util:fmt/1. The macro expands to one integer.
- **Decision** The qualifier and arity exclude fmt/2.
- **Test** `lang/beam/phase1_beam.rs::erlang_remote_capture_and_recursion_observe_arity`

### beam-erlang-self

**New core right** · 8 events

A recursive clause calls itself with the same arity.

**Fixture** `next/lang/beam/phase1_beam.rs::erlang_remote_capture_and_recursion_observe_arity — cases/erlang-recursion, sum/2 calls sum(N - 1, Acc + N)`

- **Old** Spurious sum/2 to sum/1 exact 0.92.
- **New** No reverse edge. The forward sum/1 to sum/2 remains.
- **Reference** Elixir 1.14 with OTP 25, :beam_disasm: Both functions compile a call_only to steps:sum/2. Neither calls steps:sum/1.
- **Decision** A recursive invocation cannot be assigned to the unary wrapper.
- **Test** `lang/beam/phase1_beam.rs::erlang_remote_capture_and_recursion_observe_arity`

## Family c_family

### c_family-alias-flow

**New core right** · 32 events

Return flow after expanding an object-like alias.

**Fixture** `phase1_c_family_macro — int y = ALIAS(x) followed by return y`

- **Old** No helper return flow.
- **New** DATA_FLOWS helper → other import_resolved 0.75.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c17 binds the initializer to helper(x) and the return to y.
- **Decision** The returned local is initialized by the expanded call.
- **Test** `lang/c_family/phase1.rs phase1_c_family_macro`

### c_family-arity

**New core right** · 120 events

C++ namespace call with fixed arity excludes a competing overload.

**Fixture** `phase1_c_family_invoke — read(2) with read(int) and read(int,int)`

- **Old** CALLS both overloads name_only 0.62.
- **New** Only read(int) remains.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 binds the call to read of type int(int).
- **Decision** The two-parameter candidate requires a second argument.
- **Test** `lang/c_family/phase1.rs phase1_c_family_invoke`

### c_family-duplicate-header

**Resolved** · originally **Both wrong** · 84 events

Qualified C++ base competes with a second, unused header declaring the same type.

**Fixture** `phase1_c_family_abi — Client includes lib/wire.h defining lib::Target by a wrapper while old.h independently declares lib::Target`

- **Old** No inheritance or override to the actual included type.
- **New** EXTENDS and INHERITS name_only 0.85 and OVERRIDES exact 0.85 to unused old.h.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 resolves Target&lt;int> and its overridden read to lib/wire.h.
- **Decision** The compiler sees only the included header. Neither engine selects that declaration.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

### c_family-external

**New core right** · 16 events

A class has the same leaf name as its external qualified C++ base.

**Fixture** `phase1_c_family_stdsame — struct string : std::string {}`

- **Old** No base.
- **New** EXTENDS and INHERITS external string name_only 0.80.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 identifies the std::string base.
- **Decision** A qualified external name need not denote the class being defined.
- **Test** `lang/c_family/phase1.rs phase1_c_family_stdsame`

### c_family-flow

**New core right** · 52 events

C++ discarded overloads supplying return flow.

**Fixture** `phase1_c_family_invoke — return read(2) with read(int,int) also visible`

- **Old** DATA_FLOWS from competing overloads name_only 0.62.
- **New** No flow from the discarded source.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 shows the return expression referencing read(int).
- **Decision** A same-name declaration alone cannot supply a returned value.
- **Test** `lang/c_family/phase1.rs phase1_c_family_invoke`

### c_family-inherited-call

**New core right** · 160 events

Receiver reaches methods of a qualified C++ base class.

**Fixture** `phase1_c_family_inherit — Item.call invokes this->read() and run invokes item.read()`

- **Old** Missing inherited method call.
- **New** CALLS Base.read through the typed receiver, type_inferred 0.80–0.82.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 MemberExpr resolves both calls to Base.read.
- **Decision** The receiver inherits its member from the named base.
- **Test** `lang/c_family/phase1.rs phase1_c_family_inherit`

### c_family-macro-alias

**New core right** · 160 events

Included C helper through object-like replacement.

**Fixture** `phase1_c_family_macro — ALIAS(x) with ALIAS defined as helper`

- **Old** No caller-to-helper edge.
- **New** CALLS helper import_resolved 0.90.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c17 reports a DeclRefExpr to helper inside the caller after preprocessing.
- **Decision** The expanded invocation binds to the visible helper definition.
- **Test** `lang/c_family/phase1.rs phase1_c_family_macro`

### c_family-macro-forwarding

**New core right** · 472 events

Included C helper through function-like replacement lists.

**Fixture** `phase1_c_family_macro — DISPATCH(x) expands through API(x)`

- **Old** No caller-to-helper edge.
- **New** CALLS helper import_resolved 0.90.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c17 reports a DeclRefExpr to helper inside the caller after preprocessing.
- **Decision** The expanded invocation binds to the visible helper definition.
- **Test** `lang/c_family/phase1.rs phase1_c_family_macro`

### c_family-macro-statement

**New core right** · 48 events

Included C helper through statement macro expansion.

**Fixture** `phase1_c_family_macro — CALL(x) expands inside do-while`

- **Old** No caller-to-helper edge.
- **New** CALLS helper import_resolved 0.90.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c17 reports a DeclRefExpr to helper inside the caller after preprocessing.
- **Decision** The expanded invocation binds to the visible helper definition.
- **Test** `lang/c_family/phase1.rs phase1_c_family_macro`

### c_family-mismatched-arity

**Resolved** · originally **Old engine right** · 4 events

Different parameter counts on members of a qualified C++ base and derived type.

**Fixture** `phase1_c_family_virtual — Buffer.append(R&) beside Box.append(U*,U*)`

- **Old** No override.
- **New** OVERRIDES Buffer.append → Box.append exact 0.85.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 lists only the size override, not append.
- **Decision** The method templates have incompatible parameter lists.
- **Test** `lang/c_family/phase1.rs phase1_c_family_virtual`

### c_family-objc-allocation

**New core right** · 8 events

Objective-C allocation followed by an initializer.

**Fixture** `phase1_c_family_objc — [[Store alloc] initWithValue:2]`

- **Old** No initializer call.
- **New** CALLS Store.initWithValue: type_inferred 0.90.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -x objective-c reports alloc returning Store * then initWithValue:.
- **Decision** The named class supplies the allocated instance type.
- **Test** `lang/c_family/phase1.rs phase1_c_family_objc`

### c_family-objc-factory

**New core right** · 4 events

Objective-C class factory returns an instance used as the next receiver.

**Fixture** `phase1_c_family_objc — [[Store open] reload]`

- **Old** No instance call.
- **New** CALLS Store.reload type_inferred 0.90.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -x objective-c reports open returning Store * and instance selector reload.
- **Decision** The inner class message establishes the outer receiver.
- **Test** `lang/c_family/phase1.rs phase1_c_family_objc`

### c_family-override

**New core right** · 4 events

Virtual override through the qualified C++ base.

**Fixture** `phase1_c_family_inherit — Item.get() override and virtual Base.get()`

- **Old** No override.
- **New** OVERRIDES Item.get → Base.get exact 0.85.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 emits Overrides for Base::get.
- **Decision** The derived declaration overrides the virtual base member.
- **Test** `lang/c_family/phase1.rs phase1_c_family_inherit`

### c_family-qualified-base

**New core right** · 144 events

Qualified C++ base name retained through template or global qualification.

**Fixture** `phase1_c_family_inherit — Item : lib::Base<int>`

- **Old** No resolved qualified base.
- **New** EXTENDS and INHERITS to the named declaration, exact 0.90 locally or name_only 0.85 across files.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 reports the direct public base lib::Base&lt;int>.
- **Decision** The qualifier supplies the declaring namespace.
- **Test** `lang/c_family/phase1.rs phase1_c_family_inherit`

### c_family-template-argument

**New core right** · 24 events

C++ explicit integer template argument excludes ordinary overloads.

**Fixture** `phase1_c_family_invoke — count<4>(5) with a function template and count(unsigned)`

- **Old** CALLS template plus ordinary overloads name_only 0.62.
- **New** Only the template remains.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 identifies the FunctionTemplate count specialization.
- **Decision** An explicit template-id cannot select an ordinary overload.
- **Test** `lang/c_family/phase1.rs phase1_c_family_invoke`

### c_family-unrelated-base

**New core right** · 60 events

An unrelated local class shares a name with the external C++ base.

**Fixture** `phase1_c_family_std — Local string and Value : std::string both define replace`

- **Old** Local EXTENDS and INHERITS exact 0.90 and OVERRIDES exact 0.85.
- **New** No local base or override.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 binds Value to std::string with no override of local string.replace.
- **Decision** The explicit namespace excludes the local namesake.
- **Test** `lang/c_family/phase1.rs phase1_c_family_std`

### c_family-warning-attribute

**New core right** · 80 events

C++ diagnostic macro precedes a constructor or field.

**Fixture** `phase1_c_family_warning — FMT_MSC_WARNING(suppress : 4) then Packet(Handler fn, int n)`

- **Old** Spurious suppress field and methods for initializer names with DEFINES and CONTAINS.
- **New** Constructor and actual field symbols with membership and Handler signature type edges.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 reports Packet(Handler,int) and field flag, without suppress.
- **Decision** The empty replacement list is absent from the declarations seen by the compiler.
- **Test** `lang/c_family/phase1.rs phase1_c_family_warning`

### c_family-warning-derived

**New core right** · 20 events

Calls and similarity derived from phantom C++ initializer declarations.

**Fixture** `phase1_c_family_warning — Packet initializes n_(n), fn_(fn) after a diagnostic macro`

- **Old** CONSTRUCTS, CALLS exact 0.92 or SIMILAR_TO pattern 1.00 involving phantom declarations.
- **New** No derived edge to those nonexistent symbols.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 reports initializer fields rather than method declarations.
- **Decision** No such constructor caller or method endpoint exists.
- **Test** `lang/c_family/phase1.rs phase1_c_family_warning`

### c_family-warning-field

**New core right** · 8 events

Restored C++ field declaration makes receiver calls resolvable.

**Fixture** `phase1_c_family_warning_field — FMT_MSC_WARNING then Device device and a call to device.read()`

- **Old** No receiver edge.
- **New** CALLS declared field type member type_inferred 0.80.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 reports field device and resolves device.read() to Device.read.
- **Decision** The receiver has the declared field type.
- **Test** `lang/c_family/phase1.rs phase1_c_family_warning_field`

### c_family-wrapped

**Resolved** · originally **Old engine right** · 32 events

C++ qualified base declaration behind a namespace-opening macro.

**Fixture** `phase1_c_family_wrapped — LIB_BEGIN_NAMESPACE defines namespace lib around Arg. Client inherits lib::Arg<int>`

- **Old** EXTENDS and INHERITS Client → Arg name_only 0.85.
- **New** No base edge.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 identifies the public base lib::Arg&lt;int>. Compiled real headers also confirm namespace-wrapped base identities.
- **Decision** The namespace macro supplies the qualifier missing from the short symbol name.
- **Test** `lang/c_family/phase1.rs phase1_c_family_wrapped`

**Supplemental c_family decisions**

2 additional c_family decisions after the first replay. These are outside the initial event totals.

### c_family-post-homonym-wrapped

**New core right** · 3 events

Derived type shares a name with a wrapped base.

**Fixture** `phase1_c_family_homonym_wrapped — Handler : api::Handler<int> overrides process(int)`

- **Old** No base or override edges.
- **New** EXTENDS and INHERITS to api::Handler plus OVERRIDES process.
- **Reference** Apple Clang 21 clang++ -std=c++17 -fsyntax-only -Xclang -ast-dump use.cpp reports public api::Handler&lt;int> and an Overrides entry for process(int).
- **Decision** The qualified base identifies the template in the wrapper and the override names the corresponding specialization.
- **Test** `lang/c_family/phase1.rs phase1_c_family_homonym_wrapped`

### c_family-post-local-wrapped

**New core right** · 4 events

Local derived class uses wrapped nested namespace.

**Fixture** `phase1_c_family_local_wrapped — Local final : api::inner::Entry<int>`

- **Old** No base edges.
- **New** EXTENDS and INHERITS to Entry.
- **Reference** Apple Clang 21 clang++ -std=c++17 -fsyntax-only -Xclang -ast-dump use.cpp reports public api::inner::Entry&lt;int>.
- **Decision** Restoring the wrapper namespace allows the nested declaration to match the fully qualified base.
- **Test** `lang/c_family/phase1.rs phase1_c_family_local_wrapped`

## Family dart

### dart-field

**New core right** · 8 events

Typed field calls a method with the same name as the caller.

**Fixture** `phase1_dart_field — LoadingView.dispose invokes _controller.dispose()`

- **Old** No CALLS.
- **New** LoadingView.dispose → Controller.dispose exact 0.92.
- **Reference** Dart 3.14.5 dart compile kernel and dart --print-flow-graph shows InstanceCall dispose followed by Controller.dispose.
- **Decision** The field holds the Controller constructed in the same file.
- **Test** `lang/dart/phase1.rs phase1_dart_field`

### dart-initializer

**New core right** · 48 events

Semicolon-terminated named constructors with initializer lists.

**Fixture** `phase1_dart_constructor — Painter.red() : color = 1 and Painter._internal() : color = 0`

- **Old** body_hash 48459c7d02d4801a and 77a58f724b9becf2.
- **New** body_hash f30c53b9d748d85c and 4f3f80f74e951b7a.
- **Reference** Dart 3.14.5 dart compile kernel and dart --print-flow-graph shows StoreField(color) for both constructors and the getters yield 1 and 0.
- **Decision** Initializers execute as part of construction and belong in the hash. The signature stays unchanged.
- **Test** `lang/dart/phase1.rs phase1_dart_constructor`

### dart-part

**New core right** · 8 events

Typed field refers to a class in the owning Dart library.

**Fixture** `phase1_dart_part — Service.run in a part invokes repo.load()`

- **Old** No CALLS to load.
- **New** Service.run → Repo.load import_resolved 0.90.
- **Reference** Dart 3.14.5 dart compile kernel and dart --print-flow-graph shows InstanceCall load followed by Repo.load and helperInPart.
- **Decision** The part shares the library namespace and the field has the declared type Repo.
- **Test** `lang/dart/phase1.rs phase1_dart_part`

## Family data

### data-cue-conjunction

**New core right** · 624 events

An instance refines the fields of a definition by conjunction.

**Fixture** `next/lang/data/nodes.rs::phase1_data_cue_definition_and_conjunction_have_distinct_paths — langmatrix/cue, ledger: #Ledger & {total: 0}`

- **Old** Bare total in qualified names and definition or containment endpoints.
- **New** ledger.total with the same parent and qualified symbol identity.
- **Reference**  CUE v0.14.2, cue eval -e ledger.total yields 0 while #Ledger.total is the separate int constraint.
- **Decision** Keep the enclosing field path on the symbol and all its references. A signature suffix cannot substitute for a field path.
- **Test** `lang/data/nodes.rs::phase1_data_cue_definition_and_conjunction_have_distinct_paths`

### data-cue-definition

**New core right** · 1,248 events

Definition members belong to the defining CUE field.

**Fixture** `next/lang/data/nodes.rs::phase1_data_cue_definition_and_conjunction_have_distinct_paths — langmatrix/cue, #Ledger: {total: int}`

- **Old** Bare total in qualified names and definition or containment endpoints.
- **New** #Ledger.total with the same parent and qualified symbol identity.
- **Reference**  CUE v0.14.2, cue eval -e "#Ledger.total" yields int. Evaluating total at package scope reports reference not found.
- **Decision** Keep the enclosing field path on the symbol and all its references. A signature suffix cannot substitute for a field path.
- **Test** `lang/data/nodes.rs::phase1_data_cue_definition_and_conjunction_have_distinct_paths`

### data-cue-optional

**New core right** · 48 events

An optional declaration retains its enclosing definition.

**Fixture** `next/lang/data/nodes.rs::phase1_data_cue_definition_and_conjunction_have_distinct_paths — tags?: [...string] in #Ledger`

- **Old** Bare tags? in qualified names and definition or containment endpoints.
- **New** #Ledger.tags? with the same parent and qualified symbol identity.
- **Reference**  CUE v0.14.2, cue eval -a -e "#Ledger" places the optional tags? constraint inside the definition. The question mark denotes optionality in a declaration.
- **Decision** Keep the enclosing field path on the symbol and all its references. A signature suffix cannot substitute for a field path.
- **Test** `lang/data/nodes.rs::phase1_data_cue_definition_and_conjunction_have_distinct_paths`

### data-cue-plain

**New core right** · 48 events

A literal struct scopes its nested declarations.

**Fixture** `next/lang/data/nodes.rs::phase1_data_cue_definition_and_conjunction_have_distinct_paths — limits: {max: 3}`

- **Old** Bare max in qualified names and definition or containment endpoints.
- **New** limits.max with the same parent and qualified symbol identity.
- **Reference**  CUE v0.14.2, cue eval -e limits.max yields 3.
- **Decision** Keep the enclosing field path on the symbol and all its references. A signature suffix cannot substitute for a field path.
- **Test** `lang/data/nodes.rs::phase1_data_cue_definition_and_conjunction_have_distinct_paths`

### data-sql-default-schema

**New core right** · 8 events

A foreign key writes the default schema in front of a table that the script declares without one.

**Fixture** `corpus/case-0112 and corpus/case-0412, REFERENCES "public"."users" ("id")`

- **Old** No USES_TYPE from orders or posts to users.
- **New** USES_TYPE name_only 0.80 from the altered table to users. The archive.users of case-0412 is no candidate.
- **Reference** PostgreSQL documentation, ddl.sgml, "The Schema Search Path": a table created without a schema goes to public unless the path says otherwise.
- **Decision** The file leaves its dialect open, so the schema of the declaration is unknown and the edge stays name_only.
- **Test** `lang/data/sql/bindings_tests.rs::both_profiles_find_the_default_schema`

### data-sql-dialect

**New core right** · 912 events

A SQL file shows its dialect.

**Fixture** `langmatrix/sql, corpus/case-0432, corpus/case-0438 and 27 more`

- **Old** File record without a dialect.
- **New** The same record with the optional field dialect: postgresql, sqlserver or oracle from the text, and a list that ends in :trial in corpus/case-0984 and corpus/case-0985.
- **Reference** The grammars listed in sql-dialect-detection.md, which were read for each phrase.
- **Decision** The field is additive and optional. A file that leaves its dialect open has none.
- **Test** `lang/data/sql/detect_tests.rs::every_dialect_by_content`

### data-sql-effects

**New core right** · 8 events

The SQL trigger references its subject and writes a second table.

**Fixture** `next/lang/data/nodes.rs::phase1_data_sql_trigger_body_and_next_statement — corpus/case-1109, ON users and UPDATE stats`

- **Old** No trigger table relations.
- **New** USES_TYPE name_only 0.80 to users and stats in full mode.
- **Reference**  SQLite 3.51.0 reports tbl_name users. INSERT INTO stats VALUES(0) followed by INSERT INTO users VALUES(1) changes stats.cnt to 1.
- **Decision** Both dependencies are active when the trigger fires.
- **Test** `lang/data/nodes.rs::phase1_data_sql_trigger_body_and_next_statement`

### data-sql-following

**New core right** · 24 events

A table follows the end of the trigger.

**Fixture** `next/lang/data/nodes.rs::phase1_data_sql_trigger_body_and_next_statement — corpus/case-1109, CREATE TABLE after_t after END`

- **Old** No following table.
- **New** after_t line 8 with DEFINES.
- **Reference**  SQLite 3.51.0 sqlite_schema includes after_t after executing the entire script.
- **Decision** The parser must resume at the next statement.
- **Test** `lang/data/nodes.rs::phase1_data_sql_trigger_body_and_next_statement`

### data-sql-oracle-package

**New core right** · 256 events

A package body holds its routines.

**Fixture** `corpus/case-0431 and corpus/case-1130, billing.log_it, billing.total, hr_pkg.load_emp and hr_pkg.cnt`

- **Old** One unqualified function for the whole file, without a module. In case-0431 the file calls it.
- **New** A module, each routine as package.name with CONTAINS exact 1.0, and CALLS billing.total to billing.log_it exact 0.92.
- **Reference** Oracle PL/SQL Language Reference, CREATE PACKAGE BODY, and create_package_body in PlSqlParser.g4. No Oracle database was available.
- **Decision** A routine in a body belongs to its package and ends at its own END.
- **Test** `lang/data/sql/oracle.rs::packages_own_their_routines`

### data-sql-oracle-routine

**New core right** · 96 events

A standalone routine follows another that ends in a slash.

**Fixture** `corpus/case-1127 and corpus/case-1128, hr_p and hr_f`

- **Old** hr_p with a part of its body in the signature. No hr_f.
- **New** hr_p and hr_f, each with its header as the signature, and DEFINES for both.
- **Reference** Oracle PL/SQL Language Reference, CREATE PROCEDURE and CREATE FUNCTION with EDITIONABLE and NONEDITIONABLE, and SQL*Plus User's Guide 4.4.1.2 for the slash. No Oracle database was available.
- **Decision** IS starts a PL/SQL body, and the slash ends the unit.
- **Test** `lang/data/sql/oracle.rs::bodies_may_declare_branch_and_nest`

### data-sql-oracle-suffix

**New core right** · 204 events

Oracle's script suffixes are read as SQL.

**Fixture** `corpus/case-0074, emp_body.pkb, emp_spec.pks and util.pls`

- **Old** .pks and .pkb are PLSQL inventory. .pls has no file record.
- **New** Three SQL files of the dialect oracle with their tables, functions, DEFINES and the SIMILAR_TO edges between equal functions.
- **Reference** Linguist gives these suffixes to PL/SQL. sql-dialect-detection.md lists the suffixes and the check of the first 1,024 bytes.
- **Decision** The statements are in the files. The fixture holds PostgreSQL text under Oracle names, which also causes the errors in [shared-sql-diagnostic-found](#shared-sql-diagnostic-found).
- **Test** `internal/sem/sql_dialect_test.go::TestOracleSuffixRouting`

### data-sql-postgresql-dynamic

**New core right** · 48 events

A DO block executes a dollar-quoted CREATE statement.

**Fixture** `corpus/case-1138, api.t and api.f`

- **Old** Only api.g.
- **New** api.t and api.f with DEFINES, beside api.g.
- **Reference** PostgreSQL 13.2 loads the script, and pg_proc then lists api.f() and api.g().
- **Decision** The block runs when the script does and its text is fixed.
- **Test** `lang/data/sql/postgresql.rs::do_blocks_project_static_plpgsql_declarations`

### data-sql-postgresql-table-use

**New core right** · 24 events

Triggers, policies and COPY name a table.

**Fixture** `corpus/case-0070, corpus/case-0132, corpus/case-0411, corpus/case-1108 and corpus/case-1118`

- **Old** No USES_TYPE for the table after ON, or for the target of COPY.
- **New** USES_TYPE name_only 0.80 from each trigger and policy to its table, and exact 0.95 from the file to public.users for COPY public.users FROM stdin.
- **Reference** PostgreSQL gram.y, CreateTrigStmt, CreatePolicyStmt and CopyStmt. PostgreSQL 13.2 loads case-0132, case-0411 and case-1108 without an error.
- **Decision** Each statement fails without its table.
- **Test** `lang/data/sql/postgresql.rs::postgresql_sites_of_copies_types_policies_and_indexes`

### data-sql-signature-line

**New core right** · 24 events

A routine has its body on the line of its header.

**Fixture** `corpus/case-1302, dbo.calc`

- **Old** Signature CREATE FUNCTION dbo.calc() RETURNS INT.
- **New** The whole line, with its body.
- **Reference** The signatures of other dialects in the same test.
- **Decision** Every dialect reader keeps a body on the first line. The symbol ID does not change.
- **Test** `lang/data/sql/fallback_tests.rs::a_signature_keeps_the_body_on_its_line`

### data-sql-sqlserver-brackets

**New core right** · 12 events

References name their table in brackets.

**Fixture** `corpus/case-0407 and corpus/case-1260, REFERENCES [dbo].[Customer] ([Id]) and FROM [dbo].[Alpha]`

- **Old** No USES_TYPE.
- **New** USES_TYPE exact 0.95 to dbo.Customer and dbo.Alpha.
- **Reference** SQL Server documentation, database-identifiers: brackets delimit a name.
- **Decision** Both spellings are the same name.
- **Test** `lang/data/sql/sqlserver.rs::relations_bind_through_the_shared_linker`

### data-sql-sqlserver-exec

**New core right** · 8 events

A procedure executes another.

**Fixture** `corpus/case-0432, EXEC dbo.usp_Load @BatchId = @x`

- **Old** No CALLS and a syntax error at EXEC.
- **New** CALLS dbo.usp_Run to dbo.usp_Load exact 0.92.
- **Reference** executeStatement in Microsoft's TSql170.g.
- **Decision** EXEC with a fixed name is a call.
- **Test** `lang/data/sql/sqlserver.rs::execute_and_schema_functions_are_calls`

### data-sql-trial

**New core right** · 140 events

A file that shows no dialect has valid SQL that the shared rules reject.

**Fixture** `corpus/case-0984 and corpus/case-0985, nested joins in parentheses`

- **Old** Views big and small and table t2 are missing, or a view ends before its last parenthesis.
- **New** All declarations, whole signatures, and USES_TYPE name_only 0.80 from each view to its table.
- **Reference** corpus/case-0984.gap records the loss as a known gap. SelectStmt and table_ref in PostgreSQL's gram.y accept the text.
- **Decision** Every reader that accepts the file sees the same facts, so the choice among them does not matter.
- **Test** `lang/data/sql/fallback_tests.rs::a_trial_decides_where_every_reader_that_accepts_agrees`

### data-sql-trigger

**New core right** · 24 events

A SQL trigger body contains a statement terminator.

**Fixture** `next/lang/data/nodes.rs::phase1_data_sql_trigger_body_and_next_statement — corpus/case-1109, AFTER INSERT ON users with a BEGIN … END body`

- **Old** No trigger or definition.
- **New** trg_after lines 3–7 with DEFINES.
- **Reference**  SQLite 3.51.0 executes the fixture in memory and sqlite_schema reports trigger trg_after on users.
- **Decision** A semicolon inside the trigger does not end its definition.
- **Test** `lang/data/nodes.rs::phase1_data_sql_trigger_body_and_next_statement`

## Family dotnet

### dotnet-banner-int

**New core right** · 8 events

C# single numeric literal competes with a nearer two-parameter overload.

**Fixture** `phase1_dotnet_banner — corpus/case-0555, P.OneArg calls Banner(1)`

- **Old** CALLS Banner(int,string) name_only 0.62.
- **New** CALLS Banner(int) type_inferred 0.83.
- **Reference** Roslyn 4.11.0.0 CSharpCompilation.GetSemanticModel().GetSymbolInfo(invocation) — binds P.Banner(int).
- **Decision** Only the one-parameter method accepts this argument list.
- **Test** `lang/dotnet/phase1.rs phase1_dotnet_banner`

### dotnet-banner-mixed

**New core right** · 8 events

C# numeric and string literals settle a two-parameter call.

**Fixture** `phase1_dotnet_banner — corpus/case-0555, P.TwoArgs calls Banner(1,"x")`

- **Old** CALLS Banner(int,string) name_only 0.62.
- **New** Same target type_inferred 0.83.
- **Reference** Roslyn 4.11.0.0 CSharpCompilation.GetSemanticModel().GetSymbolInfo(invocation) — binds P.Banner(int,string).
- **Decision** The declared parameter types match both literals, eliminating proximity ambiguity.
- **Test** `lang/dotnet/phase1.rs phase1_dotnet_banner`

### dotnet-nested

**New core right** · 8 events

C# nested class method does not enter the enclosing type’s unqualified lookup.

**Fixture** `phase1_dotnet_nested — corpus/case-0706, OuterCs.A calls B()`

- **Old** CALLS OuterCs.B name_only 0.62.
- **New** Same target type_inferred 0.83.
- **Reference** Roslyn 4.11.0.0 CSharpCompilation.GetSemanticModel().GetSymbolInfo(invocation) — binds OuterCs.B rather than Inner.B.
- **Decision** The containing type already declares the applicable method.
- **Test** `lang/dotnet/phase1.rs phase1_dotnet_nested`

### dotnet-run-integers

**New core right** · 8 events

C# numeric literals settle an overloaded method call.

**Fixture** `phase1_dotnet_literal — corpus/case-0740, OverC.C2 calls Run(1,2)`

- **Old** CALLS Run(int,int) name_only 0.62.
- **New** Same target type_inferred 0.83.
- **Reference** Roslyn 4.11.0.0 CSharpCompilation.GetSemanticModel().GetSymbolInfo(invocation) — binds OverC.Run(int,int).
- **Decision** The number and types of arguments select the method independently of proximity.
- **Test** `lang/dotnet/phase1.rs phase1_dotnet_literal`

### dotnet-run-string

**New core right** · 8 events

C# string literal competes with a nearby pair of integer parameters.

**Fixture** `phase1_dotnet_literal — corpus/case-0740, OverC.C1 calls Run("x")`

- **Old** CALLS Run(int,int) name_only 0.62.
- **New** CALLS Run(string) type_inferred 0.83.
- **Reference** Roslyn 4.11.0.0 CSharpCompilation.GetSemanticModel().GetSymbolInfo(invocation) — binds OverC.Run(string).
- **Decision** The two-integer overload cannot receive the string argument.
- **Test** `lang/dotnet/phase1.rs phase1_dotnet_literal`

### dotnet-sibling

**New core right** · 8 events

C# same-file declarations in sibling classes do not compete with the current method owner.

**Fixture** `phase1_dotnet_sibling — corpus/case-0539, Own.Go calls Pause()`

- **Old** CALLS Own.Pause name_only 0.62.
- **New** Same target type_inferred 0.83.
- **Reference** Roslyn 4.11.0.0 CSharpCompilation.GetSemanticModel().GetSymbolInfo(invocation) — binds Own.Go to Own.Pause while V.Go separately reports CS0103.
- **Decision** The sibling declaration does not enter the same-class candidate set.
- **Test** `lang/dotnet/phase1.rs phase1_dotnet_sibling`

## Family functional

### functional-mutual-ocaml

**New core right** · 128 events

Each binder in a recursive OCaml group has its own body and can call its peer.

**Fixture** `corpus/case-1573 and the opening recursive group in corpus/case-1572`

- **Old** One even signature spans both lines. No separate odd declaration or calls between peers.
- **New** Distinct even and odd symbols, DEFINES and reciprocal CALLS exact 0.92.
- **Reference** OCaml 4.13.1 ocamlc -c -dtypedtree shows two Tpat_var bindings with reciprocal Texp_ident in one Tstr_value Rec. Case 1572 also has a later unrelated bool/int error at line 10, so its opening four lines were typechecked separately.
- **Decision** A simultaneous recursive binding group shares scope while each function owns its declaration and calls.
- **Test** `lang/functional/ocaml.rs::ocamlc_recursive_group_calls_cross_distinct_binding_spans`

## Family go

### go-first-site

**New core right** · 224 events

Earlier typed element call precedes another call to the same endpoint.

**Fixture** `range_index_and_interface_candidates — first calls v.Owner() inside a range, then x.Owner() on another Book`

- **Old** The representative site is the later x.Owner, type_inferred 0.85.
- **New** The first site v.Owner supplies evidence, type_inferred 0.77.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Selections on both receivers designate (*Book).Owner. AST order places the range call first.
- **Decision** The first resolved invocation supplies the representative site for a coalesced edge.
- **Test** `lang/go/phase1_go.rs::range_index_and_interface_candidates`

### go-generic-import

**New core right** · 880 events

Explicit generic instantiation in the imported package.

**Fixture** `generic_instantiation_in_package_and_test — use calls other.New[int]()`

- **Old** No call to the instantiated function.
- **New** CALLS to New, import_resolved 0.84.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses names the declared New function behind the indexed type argument. For corpus/case-1690 the selected declaration is NewStack.
- **Decision** The indexed expression instantiates the visible function. Scope determines the declaration.
- **Test** `lang/go/phase1_go.rs::generic_instantiation_in_package_and_test`

### go-generic-local

**New core right** · 372 events

Explicit generic instantiation in the same file.

**Fixture** `generic_instantiation_in_package_and_test — use calls New[int]()`

- **Old** No call to the instantiated function.
- **New** CALLS to New, exact 0.92.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses names the declared New function behind the indexed type argument. For corpus/case-1690 the selected declaration is NewStack.
- **Decision** The indexed expression instantiates the visible function. Scope determines the declaration.
- **Test** `lang/go/phase1_go.rs::generic_instantiation_in_package_and_test`

### go-generic-peer

**New core right** · 288 events

Explicit generic instantiation in the sibling file.

**Fixture** `generic_instantiation_in_package_and_test — peer invokes New[bool]() from other.go`

- **Old** No call to the instantiated function.
- **New** CALLS to New, package 0.80.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses names the declared New function behind the indexed type argument. For corpus/case-1690 the selected declaration is NewStack.
- **Decision** The indexed expression instantiates the visible function. Scope determines the declaration.
- **Test** `lang/go/phase1_go.rs::generic_instantiation_in_package_and_test`

### go-generic-receiver

**New core right** · 508 events

An instantiated factory returns a type with a stable method set.

**Fixture** `go_generic_factories_preserve_receiver_and_callable_bindings — explicit calls New[int](1).Add() where New returns Set[T]`

- **Old** Missing method call.
- **New** explicit → Set.Add CALLS type_inferred 0.77.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. The instantiated result type is Set[int]. Selections names the Add method declared on Set[T].
- **Decision** Instantiation changes the type argument without removing this method.
- **Test** `lang/go/dispatch.rs::go_generic_factories_preserve_receiver_and_callable_bindings`

### go-generic-site

**New core right** · 16 events

An explicit instantiation precedes an inferred call to the same generic function.

**Fixture** `earliest_binding_and_generic_test_site_supply_evidence — TestBoth uses other.Echo[int](1) before other.Echo(2)`

- **Old** CALLS and TESTS use a caller-wide other.Echo span.
- **New** CALLS and TESTS name Echo on the explicit call line. Confidence stays 0.84 and 0.80.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Both selectors target other.Echo. token.FileSet orders the explicit instantiation first.
- **Decision** The earlier resolved invocation supplies an exact token range.
- **Test** `lang/go/phase1_go.rs::earliest_binding_and_generic_test_site_supply_evidence`

### go-implementation

**New core right** · 2,140 events

An interface element dispatches to compatible concrete implementations.

**Fixture** `range_index_and_interface_candidates — fan(items []Item) invokes v.Owner(), with Item declaring Owner and *Book implementing it`

- **Old** Missing implementation candidate.
- **New** fan → Book.Owner CALLS type_inferred 0.70.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. The selector resolves to Item.Owner. types.Implements(*Book, Item) holds.
- **Decision** The implementation is a possible dynamic target, so it receives lower confidence than the interface method.
- **Test** `lang/go/phase1_go.rs::range_index_and_interface_candidates`

### go-indexed

**New core right** · 1,920 events

Indexing a slice recovers the element method set.

**Fixture** `range_index_and_interface_candidates — indexed(items []*Book) calls items[0].Owner()`

- **Old** Missing receiver call.
- **New** indexed → Book.Owner CALLS type_inferred 0.77.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. The IndexExpr has type *Book and Owner selects its method.
- **Decision** Indexes and aliases preserve the element type.
- **Test** `lang/go/phase1_go.rs::range_index_and_interface_candidates`

### go-make

**New core right** · 340 events

make creates a defined collection with its own methods.

**Fixture** `go_generic_factories_preserve_receiver_and_callable_bindings — create uses make(Set[int],8) and calls x.Add()`

- **Old** Missing method call.
- **New** create → Set.Add CALLS type_inferred 0.77.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. The expression make(Set[int],8) has the defined map type Set[int] and its method set includes Add.
- **Decision** Creating a defined collection preserves its methods.
- **Test** `lang/go/dispatch.rs::go_generic_factories_preserve_receiver_and_callable_bindings`

### go-method-namesake

**New core right** · 96 events

A Go method invokes an unqualified same-named package function.

**Fixture** `generic_instantiation_in_package_and_test — func (Book) Wrap(){Wrap()} with a package function Wrap`

- **Old** Missing package function call.
- **New** Book.Wrap → Wrap CALLS exact 0.92.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses resolves the bare identifier to the package-level *types.Func Wrap.
- **Decision** An unqualified identifier does not select a receiver method.
- **Test** `lang/go/phase1_go.rs::generic_instantiation_in_package_and_test`

### go-range

**Resolved** · originally **New core right** · 5,452 events

Both engines now resolve the second range variable in `corpus/case-1686` to the slice element and link `s.Stop()`.

Range values and values derived from them retain element method sets.

**Fixture** `range_index_and_interface_candidates — each(items []*Book) ranges over items and calls v.Owner()`

- **Old** Missing element call.
- **New** each → Book.Owner CALLS type_inferred 0.77.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. The second range variable has type *Book. The method selection names (*Book).Owner. The same check resolves s.Stop to (*Server).Stop in corpus/case-1686.
- **Decision** An element binding has the method set of the declared slice element, including pointer methods for pointer elements.
- **Test** `lang/go/phase1_go.rs::range_index_and_interface_candidates`

### go-range-import

**Resolved** · originally **Old engine right** · 8 events

Range variable shadows a package alias after a multi-result initializer.

**Fixture** `range_element_shadows_package_after_multiple_results — consume calls module.Owner() inside for _,module := range group.All. A control calls the imported package.`

- **Old** No external call in consume.
- **New** consume → example.org/module.Owner CALLS import_external 0.78.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses binds module to *types.Var at the range clause. Owner resolves on Item, not the imported package.
- **Decision** Only the control outside the loop can call the package function.
- **Test** `lang/go/phase1_go.rs::range_element_shadows_package_after_multiple_results`

### go-range-inferred

**New core right** · 8 events

A range value shadows a named result of the same method set.

**Fixture** `earliest_binding_and_generic_test_site_supply_evidence — inferred() (book *Book,err error) ranges over []Book with for _,book := range books`

- **Old** Missing method call.
- **New** inferred → Book.Owner CALLS type_inferred 0.85.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. The range variable is an addressable Book. Its method selection obtains (*Book).Owner.
- **Decision** The local element may call the pointer method despite the shadowed result name.
- **Test** `lang/go/phase1_go.rs::earliest_binding_and_generic_test_site_supply_evidence`

### go-range-package

**Resolved** · originally **Old engine right** · 20 events

A ranged os.FileInfo collides with an unrelated package method set.

**Fixture** `unrelated_multi_result_cannot_supply_range_element_type — consume calls fi.Name() on f.Readdir(-1) results, with an unimported decoy declaring FileInfo.Name and Metadata.Name`

- **Old** No decoy targets.
- **New** CALLS to unrelated interface at 0.77 and implementation at 0.70, both type_inferred.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. With the standard library importer, fi has type os.FileInfo and Name selects io/fs.FileInfo.Name. The decoy package is absent from imports.
- **Decision** A same-named Stat in another package cannot supply the returned element type.
- **Test** `lang/go/phase1_go.rs::unrelated_multi_result_cannot_supply_range_element_type`

### go-range-reason

**New core right** · 8 events

Range selector and assigned-return selector have identical receiver spelling.

**Fixture** `earliest_binding_and_generic_test_site_supply_evidence — Library.inspect calls book.Owner() in a range before book,err := fetch()`

- **Old** Assigned-return reason, type_inferred 0.77.
- **New** Go receiver reason, type_inferred 0.77.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses binds the earlier book to the range declaration. Both calls name the same Book method.
- **Decision** A later declaration cannot supply the earlier receiver.
- **Test** `lang/go/phase1_go.rs::earliest_binding_and_generic_test_site_supply_evidence`

### go-range-returned

**New core right** · 8 events

An earlier declaration and a ranged variable share a concrete method set.

**Fixture** `earliest_binding_and_generic_test_site_supply_evidence — returned ranges over books from List() ([]Book,error) after a book from fetch()`

- **Old** Missing method call.
- **New** returned → Book.Owner CALLS type_inferred 0.77.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. List returns []Book as its first result. The loop book is its addressable element and selects (*Book).Owner.
- **Decision** The collection element has the same concrete type as the earlier receiver.
- **Test** `lang/go/phase1_go.rs::earliest_binding_and_generic_test_site_supply_evidence`

### go-string

**New core right** · 8 events

An ordinary Go function is named String.

**Fixture** `generic_instantiation_in_package_and_test — func String(){} and func useString(){String()}`

- **Old** Missing call.
- **New** useString → String CALLS exact 0.92.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses gives *types.Func for String. The predeclared string type is lower case.
- **Decision** A function declaration determines the meaning of the capitalized identifier.
- **Test** `lang/go/phase1_go.rs::generic_instantiation_in_package_and_test`

### go-test-import

**New core right** · 240 events

A generic import resolved call from a Go test.

**Fixture** `generic_instantiation_in_package_and_test — TestImported in pkg_test.go instantiates New[int]()`

- **Old** No TESTS relation.
- **New** TestImported → New TESTS import_resolved 0.80.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses identifies the declared function invoked inside TestImported. The go test compiler accepts the matching test signature.
- **Decision** The explicit invocation establishes a direct test dependency.
- **Test** `lang/go/phase1_go.rs::generic_instantiation_in_package_and_test`

### go-test-local

**New core right** · 88 events

A generic package call from a Go test.

**Fixture** `generic_instantiation_in_package_and_test — TestLocal in pkg_test.go instantiates New[int]()`

- **Old** No TESTS relation.
- **New** TestLocal → New TESTS package 0.80.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses identifies the declared function invoked inside TestLocal. The go test compiler accepts the matching test signature.
- **Decision** The explicit invocation establishes a direct test dependency.
- **Test** `lang/go/phase1_go.rs::generic_instantiation_in_package_and_test`

## Family hcl

### hcl-condition-operand

**New core right** · 44 events

A second traversal on the right of a Terraform comparison in a nested condition.

**Fixture** `hcl_phase1_condition_operand_is_read_by_each_enclosing_block in next/lang/hcl/resources.rs`

- **Old** Missing dependencies on var.minimum and var.input on the right of >= and !=.
- **New** RESOURCE_DEPENDS_ON exact 0.85 to variable.minimum from resource, lifecycle and postcondition and to variable.input from check and assert.
- **Reference** HashiCorp HCL v2.23.0 hclsyntax.ParseConfig and Expr.Variables on the witness and five original files return the right operand variable traversal in every condition.
- **Decision** Each condition reads the variable inside the source span of its own block and each enclosing block. A different left operand does not hide that dependency.
- **Test** `lang/hcl/resources.rs::hcl_phase1_condition_operand_is_read_by_each_enclosing_block`

## Family javascript

### javascript-ambiguous-assignment

**Resolved** · originally **Both wrong** · 48 events

A nested local assignment appears to supply the return of its enclosing wrapper.

`case.js`

```js
function outer(){
 function step(){}
 function child(){
  let val=step();
  return val;
 }
}
function step(){}
```

- **Old** step → outer DATA_FLOWS name_only 0.62 via val.
- **New** The same return path marked exact 0.75.
- **Reference** TypeScript 5.9.3 resolves step to the function declared directly in outer, but the return statement reads val inside child only. Neither outer nor a constructor containing an equivalent assignment returns that result.
- **Decision** Restore the old confidence on the wrapper, retain the precise child return and avoid synthesizing a wrapper call. Pinned by ambiguous_direct_declaration_preserves_flow_without_call The method homonym control is flow_ambiguity_counts_method_homonyms.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

### javascript-ambiguous-wrapper

**Resolved** · originally **Both wrong** · 104 events

A nested invocation is assigned to its wrapper at conflicting confidence levels.

`case.js`

```js
function outer(){
 function child(){
  function step(){}
  return step()
 }
}
function step(){}
```

- **Old** outer → step CALLS and step → outer DATA_FLOWS, both name_only 0.62.
- **New** The same wrapper edges marked exact 0.92 and 0.75 respectively.
- **Reference** TypeScript 5.9.3 getSymbolAtLocation resolves step() to the definition in child. The call and return are inside child alone.
- **Decision** Restore the old wrapper records while preserving the exact child edges. Pinned by nested_ambiguous_wrapper_keeps_legacy_confidence The sibling-block variant is two_nested_peers_retain_ambiguous_wrapper_only.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

### javascript-await

**New core right** · 344 events

Async lexical invocation has a matching declared callee.

`case.ts`

```ts
(function(){
 async function run(input){return await go(input)}
 async function go(v){return v}
})()
```

- **Old** Missing ASYNC_CALLS.
- **New** run → go ASYNC_CALLS exact 0.85.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The awaited call selects the local async declaration and has type Promise&lt;any>.
- **Decision** Suspension occurs at the same resolved callee as the direct call.
- **Test** `lang/javascript/phase1_calls.rs::local_async_and_argument_flow`

### javascript-block

**Resolved** · originally **Old engine right** · 796 events

Functions declared in the same block may invoke one another.

`case.js`

```js
export {}; {function foo(){return bar()} function bar(){return 1}}
```

- **Old** foo → bar CALLS exact 0.92 in this example.
- **New** Lost call.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. bar() resolves to the function declaration in the same statement block. The declaration is visible throughout that block.
- **Decision** Being file-owned in the index does not prevent the block from binding its own accessible declarations.
- **Test** `lang/javascript/phase1_calls.rs::block_and_generator_siblings`

### javascript-block-return

**Resolved** · originally **Both wrong** · 16 events

A nested return references a sibling block function outside its scope.

`case.ts`

```ts
class A{m(){if(true){function f(){return true}} function g(){return f()} return g()}}
```

- **Old** f → m DATA_FLOWS exact 0.75.
- **New** f → m DATA_FLOWS name_only 0.68.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. TS2304 at f() in g. The return inside m calls g().
- **Decision** Both legacy and new records posit an impossible return path. Preserve the legacy record for phase 1.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

### javascript-call-precision

**New core right** · 64 events

Multiple declarations share a spelling but one is selected lexically.

`case.js`

```js
function caller(){function f(){return 1} return f()} function other(){function f(){return 2}}
```

- **Old** CALLS name_only 0.62 to a nearest namesake.
- **New** CALLS exact 0.92 to the lexical declaration.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The selected f declaration is inside caller. The same-named definition inside other is a distinct inaccessible symbol.
- **Decision** An exact lexical binding supersedes declaration proximity for the observed call.
- **Test** `lang/javascript/phase1_calls.rs::ambiguous_homonym_uses_lexical_target`

### javascript-callback

**Resolved** · originally **Old engine right** · 4 events

A React callback binding wraps a same-named function expression.

`case.js`

```js
import {useCallback} from "react"; function Container(){const refresh=useCallback(function refresh(){return 1},[]); function visible(){return refresh()}}
```

- **Old** visible → refresh CALLS exact 0.92.
- **New** No edge to refresh.
- **Reference** TypeScript 5.9.3 getResolvedSignature with @types/react 19.2.15 resolves useCallback&lt;T extends Function>(callback: T, deps: DependencyList): T. Its result is () => 1 and refresh() resolves to the named function expression returning 1.
- **Decision** The returned callback represents the supplied callable when the hook import is unshadowed.
- **Test** `lang/javascript/phase1_calls.rs::react_named_callback`

### javascript-declaration

**New core right** · 1,868 events

A nested declaration has no call in its outer function.

**Fixture** `probe/javascript/three-level`

- **Old** outer → inner CALLS exact 0.92 in this example.
- **New** No declaration call.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. Three FunctionDeclaration nodes and zero CallExpression nodes. Calls with the same spelling in other owners do not supply a site here.
- **Decision** A function header creates a binding without invoking it.
- **Test** `lang/javascript/phase1_calls.rs::declarations_are_not_invocations`

### javascript-flow-evidence

**New core right** · 272 events

The forwarding evidence changes when only actual invocation arguments are counted.

`case.ts`

```ts
export function run(arg){
 function go(arg){return arg}
 return go(arg.text)
}
```

- **Old** run → go DATA_FLOWS exact 0.70 with both arg and arg.text evidence.
- **New** The same flow with arg.text evidence only.
- **Reference** TypeScript 5.9.3 AST traversal sees arg.text as the sole argument. The bare arg at the function header is a parameter declaration.
- **Decision** Only arguments at bound calls provide evidence for forwarding. In four paired rows the initial new output also retained evidence from a nested body that was shared with the old output. The ownership correction removes that additional evidence, as shown in javascript-post-declaration.
- **Test** `lang/javascript/phase1_calls.rs::declaration_parameter_is_not_a_forwarded_argument`

### javascript-flow-header

**New core right** · 92 events

Parameter text in a local declaration is not an invocation argument.

`case.ts`

```ts
function run(arg){function go(arg){return arg} return go("other")}
```

- **Old** run → go DATA_FLOWS exact 0.70 through the parameter spelling.
- **New** No parameter forward.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The argument is a string literal, while the declaration binds its own parameter.
- **Decision** The declaration alone does not pass the caller parameter.
- **Test** `lang/javascript/phase1_calls.rs::declaration_parameter_is_not_a_forwarded_argument`

### javascript-flow-owner

**New core right** · 152 events

An inner function’s argument or return is attributed to its outer declaration.

`case.js`

```js
function outer(x){
function child(x){return go(0)}
function go(x){return x}
}
```

- **Old** outer → go DATA_FLOWS exact 0.70 in this example.
- **New** No wrapper flow.
- **Reference** TypeScript 5.9.3 AST traversal finds a literal 0 in the only invocation. The x identifier in go(x) is a declaration parameter.
- **Decision** The wrapper passes no parameter to go.
- **Test** `lang/javascript/phase1_calls.rs::parameter_flow_stays_inside_child`

### javascript-flow-parent

**Resolved** · originally **Old engine right** · 452 events

A direct parameter flow accompanies a duplicate outer call to a nested target.

`case.js`

```js
function outer(x){
function child(x){return go(x)}
function go(v){return v}
}
function go(){}
```

- **Old** No outer → go argument flow.
- **New** Additional outer → go DATA_FLOWS exact 0.70 for arguments, or 0.75 on return-value paths.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The lexical target is go but the call site is inside child, which owns the parameter and return statement.
- **Decision** Resolving the binding does not move the invocation to the ancestor.
- **Test** `lang/javascript/phase1_calls.rs::parameter_flow_stays_inside_child`

### javascript-flow-precision

**New core right** · 72 events

A bare call to a nested function beats a method or peer with the same name.

`case.ts`

```ts
class C{work(){} execute(input){function work(v){return v} return work(input)}}
```

- **Old** DATA_FLOWS name_only 0.62.
- **New** C.execute.work → C.execute DATA_FLOWS exact 0.75.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The bare call binds FunctionDeclaration in execute. There is no this.work property expression.
- **Decision** Lexical resolution identifies a single flow endpoint.
- **Test** `lang/javascript/phase1_calls.rs::lexical_function_beats_unqualified_method_flow`

### javascript-flow-shadow

**New core right** · 176 events

A hidden method or outer namesake is not the target of an unqualified lexical call.

`case.ts`

```ts
class C{work(){} execute(input){
 function work(v){return v}
 return work(input)
}}
```

- **Old** C.work → C.execute DATA_FLOWS name_only 0.62 in this example.
- **New** No flow to the hidden endpoint.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The unqualified call selects the inner function, not the class method. Parameter and variable shadows likewise change the selected symbol.
- **Decision** Only the selected lexical target can receive or return the value at that call.
- **Test** `lang/javascript/phase1_calls.rs::lexical_function_beats_unqualified_method_flow`

### javascript-forward

**New core right** · 6,644 events

A lexical invocation forwards a caller parameter or its property.

`case.ts`

```ts
(function(){
 function run(input){return go(input)}
 function go(v){return v}
})()
```

- **Old** Missing forwarded argument.
- **New** run → go DATA_FLOWS exact 0.70.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The argument expression references the caller parameter. The callee expression selects the local declaration.
- **Decision** The argument is passed at an actual call with a resolved endpoint.
- **Test** `lang/javascript/phase1_calls.rs::forwarded_value_and_result_use_the_same_target`

### javascript-generator

**Resolved** · originally **Old engine right** · 36 events

Arrow siblings close over a generator body.

`case.js`

```js
async function* stream(){const wake=()=>{}; const push=()=>{wake()}}
```

- **Old** push → wake CALLS exact 0.92.
- **New** Dropped sibling call.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The nested wake() selects the VariableDeclaration in the generator scope.
- **Decision** The caller and callable close over the same generator environment.
- **Test** `lang/javascript/phase1_calls.rs::block_and_generator_siblings`

### javascript-invoked

**New core right** · 33,140 events

An actual invocation resolves to a function in a lexical scope.

`case.js`

```js
export function outer(){
 function helper(x){return x}
 return helper(1)
}
```

- **Old** No outer → helper CALLS.
- **New** CALLS exact 0.92 to the lexical function.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. helper(1) selects the local FunctionDeclaration rather than the file scope. The invocation has outer as its owning function.
- **Decision** The structure contains both a matching call and a declared local target.
- **Test** `lang/javascript/phase1_calls.rs::local_lexical_call`

### javascript-owner

**New core right** · 72 events

Assignment wrapper and named recursive function expression share a body.

`case.ts`

```ts
module.exports = function go(input){
 if(input) return go(false)
}
```

- **Old** module.exports → go CALLS exact 0.92.
- **New** No duplicate wrapper edge.
- **Reference** TypeScript 5.9.3 getSymbolAtLocation on go(false) selects the named function expression itself. Its module.exports assignment is an additional index owner.
- **Decision** Only the body containing the invocation can provide the direct source.
- **Test** `lang/javascript/phase1_calls.rs::assigned_function_owns_its_recursive_reference`

### javascript-parameter-redeclared

**New core right** · 8 events

JavaScript function declaration replaces the parameter binding.

`case.js`

```js
function g(a){
 function a(){return "f"}
 return a()
}
```

- **Old** No g → a CALLS.
- **New** g → a CALLS exact 0.92.
- **Reference** Node v24.15.0 evaluated g(()=>"arg") and returned "f". TypeScript 5.9.3 reported TS2300 and recovered a parameter symbol.
- **Decision** The actual JavaScript function declaration determines the invoked value.
- **Test** `lang/javascript/phase1_calls.rs::declarations_overwrite_parameters`

### javascript-parent

**Resolved** · originally **Old engine right** · 9,684 events

An indexed nested function makes the only call to a local sibling.

`case.js`

```js
export function outer(){
 const wake=()=>{};
 const push=()=>{wake()};
 push()
}
```

- **Old** No outer → wake call.
- **New** Additional outer → wake CALLS exact 0.92, or file call at 0.80.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. wake() selects the variable initialized with an arrow. Its nearest function is push. The outer body only calls push().
- **Decision** A transitive invocation cannot supply a direct edge for the outer declaration.
- **Test** `lang/javascript/phase1_calls.rs::lexical_owner_is_innermost`

### javascript-plugin-initializer

**Resolved** · originally **Old engine right** · 4 events

A strict block binds a function initializer inside a plugin callback.

`case.ts`

```ts
'use strict';
{
 const init=function(value){return value};
 $.fn.setup=function(x){run(()=>{init(x)})}
}
```

- **Old** $.fn.setup → init CALLS exact 0.92.
- **New** Dropped call.
- **Reference** TypeScript 5.9.3 getSymbolAtLocation on init(x) selects the declaration in the strict block enclosing the anonymous callback.
- **Decision** The callback closes over the visible block binding.
- **Test** `lang/javascript/phase1_calls.rs::assignment_callback_sees_block_initializer`

### javascript-private-export

**New core right** · 4 events

A default object property does not establish a named export.

`lib.js`

```js
const test=value=>value; export default {test}
```

`app.js`

```js
import {test} from './lib'; callback(function(){test(1)})
```

- **Old** Module → private test CALLS import_resolved 0.80.
- **New** No imported call.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The two-module program reports TS2614 on the named import.
- **Decision** Only the default object is exported.
- **Test** `lang/javascript/phase1_calls.rs::no_private_named_import_from_default_object`

### javascript-receiver

**New core right** · 184 events

A property invocation has no lexical call to an unrelated same-named function.

`case.ts`

```ts
export function box(other){return {
 stop(){},
 use(){other.stop()}
}}
```

- **Old** use → stop CALLS name_only 0.64 for other.stop() in this example.
- **New** No lexical name fallback.
- **Reference** TypeScript 5.9.3 getSymbolAtLocation returns no resolved property for other.stop() on the untyped parameter. Annotating the receiver with {stop():void} selects its MethodSignature. The sibling method is never the selected binding.
- **Decision** Property lookup is tied to the receiver. A bare same-name function does not establish an endpoint.
- **Test** `lang/javascript/phase1_calls.rs::no_call_through_unrelated_receiver`

### javascript-return

**New core right** · 2,308 events

A lexical call contributes its result to the caller return.

`case.ts`

```ts
(function(){
 function run(input){return go(input)}
 function go(v){return v}
})()
```

- **Old** Missing return flow.
- **New** go → run DATA_FLOWS exact 0.75.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The ReturnStatement contains a CallExpression selecting the inner go declaration.
- **Decision** The return expression supplies the function result.
- **Test** `lang/javascript/phase1_calls.rs::forwarded_value_and_result_use_the_same_target`

### javascript-shadow

**New core right** · 312 events

A parameter, destructuring or local declaration shadows another callable.

**Fixture** `probe/javascript/shadow`

- **Old** CALLS to the other definition, exact 0.92 or 0.80 from a file.
- **New** No edge to the hidden callable.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. leaf() inside run(leaf) selects Parameter at offset 31. Other lexical shadows select their own VariableDeclaration or BindingElement.
- **Decision** The selected binding differs from the old endpoint.
- **Test** `lang/javascript/phase1_calls.rs::parameter_blocks_homonym`

### javascript-strict

**Resolved** · originally **Old engine right** · 8 events

A function declared within a conditional block is invisible outside it in a class.

`case.ts`

```ts
class A{m(){if(true){function f(){}} function g(){return f()} return g()}}
```

- **Old** No m → f call.
- **New** m → f CALLS name_only 0.68.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. TS2304 at f() with no resolved symbol. The call to g() resolves normally.
- **Decision** A same-spelled workspace declaration cannot resolve the out-of-block reference.
- **Test** `lang/javascript/phase1_calls.rs::class_body_is_strict`

### javascript-this

**New core right** · 4 events

A method calls a sibling via this within one conditional object literal.

`case.js`

```js
export default enabled ? {write(){},remove(){this.write()}} : {write(){},remove(){}}
```

- **Old** Missing remove → write call.
- **New** Same object CALLS exact 0.92.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. Checking this.write() in the first object selects its own write method declaration.
- **Decision** Methods with the same name on the other branch are not applicable.
- **Test** `lang/javascript/phase1_calls.rs::this_sibling_call`

### javascript-top

**New core right** · 17,312 events

An anonymous callback with no indexed owner invokes a block-local function.

`case.ts`

```ts
register(()=>{function log(value){return value} log(1)})
```

- **Old** No module → log call.
- **New** File → log CALLS exact 0.80.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The nested call selects the local FunctionDeclaration. The enclosing arrow has no named declaration.
- **Decision** The declared target is resolvable and the file supplies the graph owner for this callback.
- **Test** `lang/javascript/phase1_calls.rs::anonymous_callback_without_symbol_uses_file`

### javascript-typed-capture

**New core right** · 8 events

A closure calls a method on a captured typed variable.

`case.ts`

```ts
class Job{run(){}}
function invoke(){
 let job:Job
 const closure=()=>job.run()
 job=new Job()
 return closure
}
```

- **Old** Missing closure → Job.run call.
- **New** CALLS type_inferred 0.80.
- **Reference** TypeScript 5.9.3 getSymbolAtLocation on job.run selects Job.run. The variable captured by closure has type Job.
- **Decision** No inner declaration replaces the captured receiver.
- **Test** `lang/javascript/commonjs_calls.rs::typescript_captured_receiver_respects_nearest_binding`

### javascript-typed-index

**New core right** · 12 events

A typed array member selects the element method.

`case.ts`

```ts
class Job{run(){}} class Queue{jobs:Job[]=[]; index(i:number){this.jobs[i].run()}}
```

- **Old** Missing Queue.index → Job.run call.
- **New** CALLS type_inferred 0.80.
- **Reference** TypeScript 5.9.3 createProgram, getSymbolAtLocation and AST traversal. The indexed expression is a Job and run binds to Job.run.
- **Decision** The declared element type determines the method even if another class defines a namesake.
- **Test** `lang/javascript/commonjs_calls.rs::typescript_indexed_this_fields_require_unambiguous_elements`

**Supplemental javascript decisions**

6 additional javascript decisions after the first replay. These are outside the initial event totals.

### javascript-post-argument

**New core right** · 208 events

A nested argument and a direct one share a resolved target.

`case.js`

```js
function parent(x){
 function go(y){return y}
 function child(x){ return go(x.value) }
 return go(x)
}
```

- **Old** parent → go DATA_FLOWS exact 0.70 with x and x.value.
- **New** Parent supplies only x, child supplies x.value.
- **Reference** TypeScript 5.9.3 resolves x.value to the child parameter and x in the direct call to the parent parameter.
- **Decision** Remove the child-only argument from the parent evidence. Without a direct argument the parent flow disappears.
- **Test** `lang/javascript/phase1_calls.rs::mixed_owner_evidence_only_describes_direct_arguments`

### javascript-post-await

**New core right** · 91 events

A nested await contributed a duplicate asynchronous edge.

`case.js`

```js
async function parent(){
 async function leaf(){}
 async function child(){ await leaf() }
}
```

- **Old** ASYNC_CALLS parent → leaf exact 0.85.
- **New** Only the child owns the asynchronous invocation.
- **Reference** TypeScript 5.9.3 places the AwaitExpression inside child and resolves the identifier to leaf.
- **Decision** Awaiting is local to the asynchronous function that contains the expression.
- **Test** `lang/javascript/phase1_calls.rs::nested_await_is_not_an_outer_call`

### javascript-post-child

**New core right** · 803 events

The parent and child previously both claimed the same return expression.

`case.js`

```js
function outer(){
 function child(){
  function step(){}
  return step()
 }
}
```

- **Old** outer → step CALLS exact 0.92 and step → outer DATA_FLOWS exact 0.75.
- **New** Neither parent record, with the exact child call and return retained.
- **Reference** TypeScript 5.9.3 binds step() to the local declaration in child and reports child as the enclosing function for its ReturnStatement.
- **Decision** The child owns both the call and the return, including when the enclosing function is a method.
- **Test** `lang/javascript/phase1_calls.rs::child_alone_returns_its_own_local_call`

### javascript-post-declaration

**New core right** · 1 events

A shared argument flow also counted a declaration and a nested receiver.

`case.js`

```js
function parent(x){
 function go(x){return x}
 function child(x){ return go(x.value) }
 return go(x.id)
}
```

- **Old** parent → go DATA_FLOWS exact 0.70 with x, x.id and x.value.
- **New** The initial core dropped the declaration x. The corrected core retains only x.id for parent.
- **Reference** TypeScript 5.9.3 binds x.id to parent and x.value to child. The bare x is a parameter declaration of go.
- **Decision** The declaration correction and the ownership correction apply independently to this evidence list.
- **Test** `lang/javascript/phase1_calls.rs::mixed_owner_evidence_only_describes_direct_arguments`

### javascript-post-effect

**New core right** · 1 events

An effect invokes a named callback returned by useCallback.

`case.ts`

```ts
import {useCallback, useEffect} from "react";
export function Container(){
 const refresh = useCallback(async function refresh(force=false) {
    return force;
 }, []);
 useEffect(() => {
   void refresh();
 }, [refresh]);
}
```

- **Old** No resolved refresh call.
- **New** Container → refresh CALLS exact 0.92.
- **Reference** TypeScript 5.9.3 resolves the invocation to the refresh variable initialized by useCallback. The React callback hook returns the supplied function for unchanged dependencies.
- **Decision** The unindexed effect callback uses its enclosing indexed function as owner.
- **Test** `lang/javascript/phase1_calls.rs::effect_calls_the_wrapped_callback`

### javascript-post-reverse-return

**New core right** · 1 events

A return edge competes with a callback argument in the opposite direction.

`case.js`

```js
(function(){
 function wait(x){
  var done = function(){ use(x) }
 }
 function use(x){ return wait(x) }
})();
```

- **Old** No wait → use DATA_FLOWS relation.
- **New** The initial core merged x into the reverse return at 0.70. The corrected core retains only the return at exact 0.75.
- **Reference** TypeScript 5.9.3 resolves the direct return in use to wait. The only call to use occurs inside done.
- **Decision** The argument belongs to done while the result of wait actually reaches the return of use.
- **Test** `lang/javascript/phase1_calls.rs::child_argument_is_not_a_reverse_return`

## Family jvm

### jvm-annotation-bare

**Resolved** · originally **Both wrong** · 4 events

Bare enclosing constant in an annotation element default.

**Fixture** `phase1_jvm_annotation_visibility — class Config { static final int CAP=100; @interface Defaults { int limit() default CAP; } }`

- **Old** READS_FIELD Defaults → Config.CAP exact 0.85.
- **New** No READS_FIELD.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — attributes Config.CAP to the default of Defaults.limit.
- **Decision** The prior relation finds the right field under the enclosing annotation. Neither engine records the element as reader.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

### jvm-annotation-call

**New core right** · 460 events

Receiver typed as an annotation invokes an element.

**Fixture** `phase1_jvm_annotation_element — Mode read(Spec s) { return s.mode(); }`

- **Old** No element call.
- **New** CALLS Spec.mode type_inferred 0.80.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — binds s.mode() to Spec.mode.
- **Decision** The receiver exposes an actual declared method.
- **Test** `lang/jvm/phase1.rs phase1_jvm_annotation_element`

### jvm-annotation-default

**New core right** · 112 events

Enum constant in an annotation element default.

**Fixture** `phase1_jvm_nested_annotation_declarations — @interface Item { Mode mode() default Mode.A; } inside Outer`

- **Old** READS_FIELD Outer.Item → Mode.A 0.85.
- **New** READS_FIELD Outer.Item.mode → Mode.A 0.85.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — attributes Mode.A under Item.mode.
- **Decision** The default is part of the element declaration.
- **Test** `lang/jvm/phase1.rs phase1_jvm_nested_annotation_declarations`

### jvm-annotation-elements

**New core right** · 2,628 events

Java annotation elements, including defaults and arrays, are methods.

**Fixture** `phase1_jvm_annotation_element — @interface Spec { Mode mode(); int one() default 1; }`

- **Old** No element symbol or membership.
- **New** Method symbols with DEFINES and CONTAINS exact 1.00.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — reports method declarations Spec.mode and Spec.one inside Spec.
- **Decision** Each element has its own declaration and owner.
- **Test** `lang/jvm/phase1.rs phase1_jvm_annotation_element`

### jvm-annotation-nested

**Resolved** · originally **Old engine right** · 28 events

Declarations inside a nested annotation scanned as calls from the outer annotation.

**Fixture** `phase1_jvm_nested_annotation_declarations — @interface Outer { @interface Item { int count() default 2; } }`

- **Old** No call.
- **New** CALLS Outer → Outer.Item.count exact 0.92.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — reports Item.count as a method declaration, no invocation.
- **Decision** Declaring the nested member cannot invoke it.
- **Test** `lang/jvm/phase1.rs phase1_jvm_nested_annotation_declarations`

### jvm-annotation-similarity

**New core right** · 360 events

Near-duplicate patterns for separately declared annotation members.

**Fixture** `cases/java-foreach-catch, Ann.count and Ann.value`

- **Old** No member pair.
- **New** SIMILAR_TO pattern 0.86 or 1.00.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — reports both equivalent Spec.one and Spec.two declarations in the reduced annotation.
- **Decision** These distinct methods enter the same similarity pass as other methods. The estimate is a graph metric, not a compiler assertion.
- **Test** `cases/java-foreach-catch full-profile SIMILAR_TO event in differences.json`

### jvm-annotation-string

**Resolved** · originally **Old engine right** · 8 events

Annotation String and String[] signatures beside an unrelated class named String.

**Fixture** `phase1_jvm_annotation_visibility — package sample with @interface A { String value(); String[] tags(); } plus package other with class String`

- **Old** No local USES_TYPE edge.
- **New** USES_TYPE other.String name_only 0.75.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — both element types reference java.lang.String.
- **Decision** A unique workspace namesake outside the package is invisible here.
- **Test** `lang/jvm/phase1.rs phase1_jvm_annotation_visibility`

### jvm-annotation-types

**New core right** · 212 events

Signature and default type ownership of annotation elements.

**Fixture** `phase1_jvm_nested_annotation_declarations — @interface Item { Mode mode() default Mode.A; } inside Outer`

- **Old** Possible static USES_TYPE on annotation, no element signature.
- **New** USES_TYPE and RETURNS_TYPE from the element to its declared type, confidence 0.85.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — records Mode under Item.mode in its result and its default.
- **Decision** Type uses belong to the element. Generic bounds contribute type uses without changing the result type.
- **Test** `lang/jvm/phase1.rs phase1_jvm_nested_annotation_declarations`

### jvm-anonymous-override

**New core right** · 11,152 events

Anonymous override sharing a compound container with a real Java method.

**Fixture** `phase1_jvm_anonymous_field_receiver — Op.apply, Algo extends Op with final apply, and a new Op inside Algo overriding apply`

- **Old** OVERRIDES attributed to or through the anonymous declaration, exact 0.80 or 0.85.
- **New** OVERRIDES from the declared class member or no named-owner override.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — Elements.overrides binds Algo.apply to Op.apply and attributes the anonymous override to a distinct anonymous class.
- **Decision** An anonymous method cannot stand in for the named type’s member in the hierarchy index.
- **Test** `lang/jvm/phase1.rs phase1_jvm_anonymous_field_receiver`

### jvm-anonymous-target

**New core right** · 19,944 events

Receiver member lookup encounters anonymous implementations indexed under the surrounding type.

**Fixture** `phase1_jvm_anonymous_field_receiver — new Op inside Algo declares apply, Client calls Algo.target.apply()`

- **Old** CALLS a same-named anonymous implementation or treats it as an inherited member.
- **New** CALLS the declared method on the receiver or its ancestor, omitting guesses without a named member.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — binds Algo.target.apply() to the final method Algo.apply.
- **Decision** The declared receiver and its supertypes control member lookup. The anonymous class does not add a method to that scope.
- **Test** `lang/jvm/phase1.rs phase1_jvm_anonymous_field_receiver`

### jvm-callback

**Resolved** · originally **Both wrong** · 16 events

Executor factory and inherited callback type exposed by an override.

**Fixture** `phase1_jvm_inherited_callback_compatibility — ViewImpl implements View with subscribe(Executor,Callback). view.subscribe(Services.direct(),new View.Callback(){...})`

- **Old** CALLS inherited View.subscribe type_inferred 0.82.
- **New** No subscribe edge.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves ViewImpl.subscribe and Elements.overrides reports View.subscribe.
- **Decision** The override receives the call. The prior endpoint and the missing edge both miss that declaration.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

### jvm-cast

**New core right** · 6,664 events

Explicit Java cast controls the receiver type.

**Fixture** `phase1_jvm_override_and_cast — corpus/case-0841, or ((Base)x).get() with an overriding Impl.get`

- **Old** Missing CALLS or weaker evidence from a different receiver.
- **New** CALLS Base.get type_inferred 0.85 via explicit cast.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves ((Base)x).get() to Base.get.
- **Decision** The cast sets the compile-time member search type, even with a more specific implementation in scope.
- **Test** `lang/jvm/phase1.rs phase1_jvm_override_and_cast`

### jvm-chain

**New core right** · 3,120 events

Member access on the selected result of a qualified invocation.

**Fixture** `phase1_jvm_result_evidence — Pipeline.choose(Pipeline.flag()).consume() with choose(boolean) returning Reader`

- **Old** No CALLS to consume.
- **New** CALLS Reader.consume using declared return type, type_inferred 0.78.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — selects Pipeline.choose(boolean) and then Reader.consume.
- **Decision** The return declaration supplies the receiver, including for an inherited method.
- **Test** `lang/jvm/phase1.rs phase1_jvm_result_evidence`

### jvm-direct-construction

**New core right** · 16 events

A nested method constructs an imported type’s member class before the outer method constructs it.

**Fixture** `probe/jvm/qualified-construction` in full mode

- **Old** The call site on both `testActual → Container.Asset` CONSTRUCTS and TESTS is line 6, inside `Inner.go`.
- **New** Both call sites point at line 8. The separate TESTS method span stays at lines 4–9.
- **Reference** javac 17.0.17 with `-proc:none`, `JavacTask.analyze` and `Trees.getElement` attributes the line 6 constructor to `Inner.go` and line 8 to `testActual`.
- **Decision** Only the second invocation belongs to the outer method.
- **Test** `tools/phase1/fixtures.py` probe `jvm/qualified-construction`, checked by `tools/phase1/gate.py`.

The earlier example `phase1_jvm_derived_edges` uses unqualified `new Asset()`. Both builds give
the same method-wide evidence there. Its old-only calls to `Inner.go` from both test methods
are [declarations mistaken for calls](#jvm-nested-decl). The other old-only `testRun` edges
are [construction](#jvm-nested-construct), [test attribution](#jvm-nested-tests),
[the receiver call](#jvm-nested-receiver) and [the field write](#jvm-nested-field).

### jvm-direct-receiver

**New core right** · 240 events

Nested receiver evidence competes with a direct call on the same target.

**Fixture** `phase1_jvm_direct_receiver — Outer.site declares a Runnable calling call() then invokes obj.call() directly`

- **Old** CALLS Outer.call exact 0.92 using the nested call site.
- **New** CALLS retained with direct receiver evidence type_inferred 0.85.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — attributes the first call to anonymous run and obj.call to Outer.site.
- **Decision** Only evidence belonging to the calling method should supply that method’s relation.
- **Test** `lang/jvm/phase1.rs phase1_jvm_direct_receiver`

### jvm-dollar-call

**New core right** · 324 events

Dollar identifiers in receiver types, variables and method names.

**Fixture** `phase1_jvm_dollar_call — $Service.$run() and $s.work()`

- **Old** Missing or weaker same-file or chained receiver evidence.
- **New** CALLS declared receiver member, including inherited members, type_inferred 0.80 or 0.82.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves $Service.$run and $Service.work.
- **Decision** The dollar identifier survives the receiver lookup.
- **Test** `lang/jvm/phase1.rs phase1_jvm_dollar_call`

### jvm-dollar-import

**New core right** · 52 events

Java imports containing a dollar sign.

**Fixture** `phase1_jvm_dollar_import — import model.$Guard; import static model.$Guard.check;`

- **Old** No package import to $Guard.
- **New** IMPORTS $Guard.java import_resolved 0.90.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — binds $Guard to model.$Guard and check() to its static method.
- **Decision** A dollar sign is part of this identifier and the package resolves.
- **Test** `lang/jvm/phase1.rs phase1_jvm_dollar_import`

### jvm-field-receiver

**New core right** · 20 events

Declared receiver inside an anonymous implementation in a field initializer.

**Fixture** `phase1_jvm_anonymous_field_receiver — Algo.wrapper holds an Op whose apply invokes target.apply()`

- **Old** Initializer rollup lacks the declared target or uses an unrelated anonymous apply.
- **New** Initializer and method receiver edges use Algo.apply type_inferred 0.80 or 0.81.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — attributes the invocation inside the anonymous method to Algo.apply.
- **Decision** The initializer rollup now reflects the same resolved target as the invocation. The rollup does not imply the callback executes during initialization.
- **Test** `lang/jvm/phase1.rs phase1_jvm_anonymous_field_receiver`

### jvm-format

**Resolved** · originally **Old engine right** · 200 events

Nested String argument against a competing throwable prefix.

**Fixture** `java_nested_string_argument_keeps_format_varargs_overload — Sink.write("key=%s", row.key()) or row.toString() or a string conditional as second argument, competing with write(Throwable,String,Object...)`

- **Old** CALLS write(String,Object...) type_inferred 0.80 across files or 0.83 within the same file.
- **New** No write edge.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves write(java.lang.String,java.lang.Object...).
- **Decision** String cannot convert to Throwable, so the competing prefix is inapplicable.
- **Test** `lang/jvm/overloads.rs java_nested_string_argument_keeps_format_varargs_overload`

### jvm-helper-construction

**New core right** · 32 events

The test calls a helper that constructs the unit. A local method also constructs it or calls a different helper.

**Fixture** `probe/jvm/helper-construction` in full mode

- **Old** TESTS credits `testDirect` with direct construction and points `testHelper` to `alternate` on line 4.
- **New** Both TESTS records cite the helper `build` on line 5.
- **Reference** javac 17.0.17 with `-proc:none`, `JavacTask.analyze` and `Trees.getElement` binds lines 8 and 12 to `build`. The construction on line 7 and the call to `alternate` on line 11 belong to the two `Inner.go` methods.
- **Decision** Only `build` is invoked by either test. These 32 events were originally counted under [direct construction](#jvm-direct-construction).
- **Test** `tools/phase1/fixtures.py` probe `jvm/helper-construction`, checked by `tools/phase1/gate.py`.

### jvm-inherited-interface

**New core right** · 20 events

An inherited platform method shares its name with an anonymous method inside an interface.

**Fixture** `phase1_jvm_inherited_object_method — Tag.singleton returns anonymous Tag overriding toString. Label implements Tag. Use.toString calls t.toString() on a Tag field`

- **Old** CALLS Label.toString as possible implementation type_inferred 0.70.
- **New** No call to a guessed project implementation.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — binds t.toString() to java.lang.Object.toString.
- **Decision** The anonymous method is not an interface member. No declared project member supports an implementing edge.
- **Test** `lang/jvm/phase1.rs phase1_jvm_inherited_object_method`

### jvm-interface

**New core right** · 2,424 events

Interface invocation resolved from a cast or returned receiver has known implementations.

**Fixture** `phase1_jvm_cast_implementation — ((Task)raw).run() with Worker implements Task`

- **Old** Missing or differently attributed implementing call.
- **New** Possible CALLS Worker.run type_inferred 0.70.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves Task.run, Elements.overrides verifies Worker.run implements it.
- **Decision** The implementing edge represents a possible dispatch, separate from the declared target.
- **Test** `lang/jvm/phase1.rs phase1_jvm_cast_implementation`

### jvm-kotlin-arity

**New core right** · 8 events

Kotlin arity and numeric arguments settle a same-file overload.

**Fixture** `corpus/case-0740, c2 calls run(1,2)`

- **Old** CALLS run(Int,Int) name_only 0.62 ambiguous.
- **New** CALLS run(Int,Int) type_inferred 0.83.
- **Reference** kotlinc-jvm 2.0.21, javap -p -c -s — invokevirtual run:(II)V.
- **Decision** The argument count and types establish the target independently of proximity.
- **Test** `lang/jvm/phase1.rs phase1_jvm_kotlin_literals`

### jvm-kotlin-factory

**New core right** · 8 events

Kotlin overloaded factory called with a numeric literal.

**Fixture** `cases/kotlin-object-shadow-factories, val Fallback = pick(1)`

- **Old** CALLS pick(String) name_only 0.62.
- **New** CALLS pick(Int) type_inferred 0.83.
- **Reference** kotlinc-jvm 2.0.21, javap -p -c -s — invokestatic pick:(I)LOther;.
- **Decision** The numeric overload supplies the result.
- **Test** `lang/jvm/phase1.rs phase1_jvm_kotlin_literals`

### jvm-kotlin-string

**New core right** · 8 events

Kotlin string literal against a closer two-argument overload.

**Fixture** `corpus/case-0740, c1 calls run("x")`

- **Old** CALLS run(Int,Int) name_only 0.62.
- **New** CALLS run(String) type_inferred 0.83.
- **Reference** kotlinc-jvm 2.0.21, javap -p -c -s — invokevirtual run:(Ljava/lang/String;)V.
- **Decision** The emitted descriptor requires the String overload.
- **Test** `lang/jvm/phase1.rs phase1_jvm_kotlin_literals`

### jvm-nested-construct

**New core right** · 4,092 events

Constructor call in a nested method.

**Fixture** `phase1_jvm_derived_edges — AssetTest.testRun declares Inner.go with new Asset()`

- **Old** Outer CONSTRUCTS Asset exact, import_resolved or name_only.
- **New** Only the inner constructor site remains.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — attributes new Asset() to Inner.go.
- **Decision** Declaring the local class does not run its method.
- **Test** `lang/jvm/phase1.rs phase1_jvm_derived_edges`

### jvm-nested-decl

**New core right** · 66,072 events

A nested Java method declaration mistaken for an invocation.

**Fixture** `phase1_jvm_local_and_result — class Child { int apply(){return 1;} } inside an uninvoking method`

- **Old** Outer CALLS apply exact 0.92 or a same-named candidate.
- **New** No outer call.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — records Child.apply as a declaration with no invocation by Helper.nested.
- **Decision** A method header does not execute the method.
- **Test** `lang/jvm/phase1.rs phase1_jvm_local_and_result`

### jvm-nested-field

**New core right** · 1,244 events

Field read, write or access in the body of a local or anonymous method.

**Fixture** `phase1_jvm_anonymous_scope — Host.create returns Runnable whose run writes a.field`

- **Old** Outer READS_FIELD, WRITES_FIELD or ACCESSES via inferred receiver.
- **New** No field edge charged to the enclosing method.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — attributes a.field to the anonymous run method.
- **Decision** An access in a callback is not a direct field access by its creator.
- **Test** `lang/jvm/phase1.rs phase1_jvm_anonymous_scope`

### jvm-nested-helper

**New core right** · 17,696 events

Unqualified call inside a local or anonymous implementation.

**Fixture** `phase1_jvm_anonymous_scope — Host.create returns Runnable whose run calls extra()`

- **Old** Outer CALLS extra exact 0.92, or inferred by import or name.
- **New** No outer call to extra, inner run retains its call.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — attributes extra() to the anonymous run method.
- **Decision** The inner body supplies the caller even when the target is visible in the outer scope.
- **Test** `lang/jvm/phase1.rs phase1_jvm_anonymous_scope`

### jvm-nested-interface

**New core right** · 10,172 events

Dispatch candidates inferred from a nested interface call.

**Fixture** `phase1_jvm_nested_interface — Reader r = seq.result(); r.invoke() inside Runnable.run`

- **Old** Outer CALLS possible implementing methods type_inferred 0.70.
- **New** No implementation rollup on the outer method.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — binds r.invoke to Reader.invoke in the anonymous run method.
- **Decision** Possible implementations share the same lexical caller as the declared target.
- **Test** `lang/jvm/phase1.rs phase1_jvm_nested_interface`

### jvm-nested-receiver

**New core right** · 37,964 events

Receiver calls inside nested methods escape onto the enclosing method.

**Fixture** `phase1_jvm_anonymous_scope — Host.create returns Runnable whose run calls Asset.staticCall() and a.read()`

- **Old** Outer CALLS staticCall or read with inferred receiver evidence.
- **New** No corresponding outer receiver edge.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — binds Asset.staticCall and Asset.read inside run.
- **Decision** The same receiver may be in scope outside the callback, but these invocations occur only inside it.
- **Test** `lang/jvm/phase1.rs phase1_jvm_anonymous_scope`

### jvm-nested-shadow

**New core right** · 44 events

A callback-local receiver masks an outer field access.

**Fixture** `phase1_jvm_nested_shadow — Shadow.update writes obj.value. Nested run declares Pair obj and writes obj.child`

- **Old** Missing outer field target or field evidence from the nested receiver.
- **New** WRITES_FIELD Shadow.value type_inferred 0.83 or retained edge with corrected receiver evidence.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves obj.value in update and obj.child in run.
- **Decision** The local binding inside run cannot shadow the outer parameter in update.
- **Test** `lang/jvm/phase1.rs phase1_jvm_nested_shadow`

### jvm-nested-tests

**New core right** · 2,420 events

Test attribution derived from construction inside a nested method.

**Fixture** `phase1_jvm_derived_edges — AssetTest.testRun declares Inner.go with new Asset()`

- **Old** TESTS testRun → Asset import_resolved 0.80.
- **New** No TESTS edge based on the nested call.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — attributes new Asset() only to Inner.go.
- **Decision** The direct test-to-unit rule lacks a test-owned invocation.
- **Test** `lang/jvm/phase1.rs phase1_jvm_derived_edges`

### jvm-result-argument

**New core right** · 8,964 events

A qualified argument return type disambiguates the outer overload.

**Fixture** `phase1_jvm_local_and_result — task.send(other.key()) with Helper.key returning String and send(int) beside send(String)`

- **Old** No selected overload or wrong alternative.
- **New** CALLS send(String) type_inferred 0.78.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves send(java.lang.String).
- **Decision** The argument return type determines which overload is applicable.
- **Test** `lang/jvm/phase1.rs phase1_jvm_local_and_result`

### jvm-result-evidence

**New core right** · 5,848 events

A nested invocation supplies evidence for a previously selected overload.

**Fixture** `phase1_jvm_result_evidence — Pipeline.send("hello", Pipeline.flag()) with send(String,boolean) and send(int,boolean)`

- **Old** CALLS send(String,boolean) type_inferred 0.80 by argument matching.
- **New** Same CALLS target via nested argument return type type_inferred 0.78.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — selects Pipeline.flag returning boolean and Pipeline.send(String,boolean).
- **Decision** The derivation includes a separate return-type inference step even when the target agrees.
- **Test** `lang/jvm/phase1.rs phase1_jvm_result_evidence`

### jvm-result-varargs

**New core right** · 20 events

Two qualified factories select a varargs overload over a fixed list prefix.

**Fixture** `phase1_jvm_result_varargs — Query.join(Query.leaf(),Query.leaf()) with join(Query...) and join(List<Query>,Integer)`

- **Old** CALLS join(List,Integer) type_inferred 0.80.
- **New** CALLS join(Query...) type_inferred 0.78, or retains the existing varargs edge alone.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves Query.join(Query...).
- **Decision** The fixed-arity candidate cannot accept Query arguments.
- **Test** `lang/jvm/phase1.rs phase1_jvm_result_varargs`

### jvm-typed-argument

**New core right** · 2,320 events

Typed expressions settle a receiver overload, including a String-producing call.

**Fixture** `phase1_jvm_cast_implementation — take(x.toString()) with take(int) and take(String)`

- **Old** Missing overload or weaker receiver evidence.
- **New** CALLS take(String) type_inferred 0.80 with argument evidence.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — selects Object.toString and then Chain.take(String).
- **Decision** A declared argument type determines applicability independently of method proximity.
- **Test** `lang/jvm/phase1.rs phase1_jvm_cast_implementation`

### jvm-unknown-prefix

**Resolved** · originally **Both wrong** · 4 events

Unresolved concatenated format and constant before a factory result.

**Fixture** `phase1_jvm_unknown_prefix_compatibility — Dynamic.write("a"+"b", Constants.K, Dynamic.key()) with competing Throwable and String prefixes`

- **Old** CALLS write(Throwable,String,Object...) type_inferred 0.80.
- **New** No write edge.
- **Reference** javac 17.0.17 -proc:none, JavacTask.analyze + Trees.getElement — resolves write(String,Object...).
- **Decision** The concatenation supplies a String. Neither engine selects the applicable overload.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

**Supplemental jvm decisions**

2 additional jvm decisions after the first replay. These are outside the initial event totals.

### jvm-post-annotation-classes

**New core right** · 7 events

Nested class or enum members inside a Java annotation.

**Fixture** `phase1_jvm_annotation_classes — Flag contains Validator.init and Processor.run which calls use(Mode.A.nameOf())`

- **Old** Annotation CALLS nested methods exact 0.92.
- **New** Only the real method body emits calls.
- **Reference** javac 17.0.17 -proc:none JavacTask.analyze and Trees.getElement attributes the calls to Processor.run and lists the methods as declarations.
- **Decision** An annotation type declaration does not execute the methods nested inside it.
- **Test** `lang/jvm/phase1.rs phase1_jvm_annotation_classes`

### jvm-post-annotation-import

**New core right** · 1 events

Static import invoked by a class nested in a Java annotation.

**Fixture** `phase1_jvm_annotation_static_import — Flag.Processor.process calls statically imported requireNonNull(value)`

- **Old** Extra annotation CALLS external requireNonNull import_external 0.78.
- **New** Only Processor.process calls requireNonNull.
- **Reference** javac 17.0.17 -proc:none JavacTask.analyze and Trees.getElement places the requireNonNull invocation in Processor.process.
- **Decision** The enclosing annotation owns a nested class declaration, not that method body.
- **Test** `lang/jvm/phase1.rs phase1_jvm_annotation_static_import`

## Family markup

### markup-event-position

**New core right** · 408 events

The first real opening tag sets the source line and hash.

**Fixture** `corpus/case-0270 and cases/xml-interface-statements`

- **Old** Artifact element at line 4 or commented select at line 3, corresponding CONFIGURES 0.65 evidence.
- **New** Artifact element at line 3 and actual select at line 5, corresponding config locations.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. The first artifactId opens at line 3 and the mapped select opens at line 5.
- **Decision** The event stream identifies the first real occurrence even when a line contains multiple tags.
- **Test** `lang/markup/extract.rs::element_inventory_tracks_opening_events_only`

### markup-incomplete

**New core right** · 72 events

An unclosed child precedes a mismatched end tag.

**Fixture** `probe/markup/broken`

- **Old** Only root.
- **New** Also leaf and run with DEFINES and CONFIGURES 0.65.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. The events root, leaf and run precede the mismatched-tag exception.
- **Decision** Opening tags remain observable even though the closing tag is invalid.
- **Test** `lang/markup/extract.rs::xml_event_inventory_keeps_qualified_names_and_valid_prefixes`

### markup-markdown-collision

**New core right** · 16 events

An inline XML element introduces a second candidate for a Markdown mention.

**Fixture** `xml_events_govern_markdown_name_uniqueness`

- **Old** REFERENCES second exact 1.0.
- **New** No reference for ambiguous second.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. The second element is present after first on the same line.
- **Decision** The Markdown unique-name rule excludes both the XML element and the function.
- **Test** `lang/markup/extract.rs::xml_events_govern_markdown_name_uniqueness`

### markup-markdown-nontarget

**New core right** · 20 events

A Markdown mention loses a phantom XML target.

**Fixture** `xml_events_govern_markdown_name_uniqueness`

- **Old** REFERENCES apparent element exact 1.0.
- **New** No reference to the phantom element.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. No element is opened for CDATA text.
- **Decision** A non-element cannot be the unique target of a code span.
- **Test** `lang/markup/extract.rs::xml_events_govern_markdown_name_uniqueness`

### markup-markdown-unique

**New core right** · 112 events

An apparent element in text or template data previously hid a Markdown target.

**Fixture** `xml_events_govern_markdown_name_uniqueness`

- **Old** No unique reference to h1.
- **New** REFERENCES h1 exact 1.0.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. The CDATA payload produces no h1 element.
- **Decision** Only the function remains under that spelling.
- **Test** `lang/markup/extract.rs::xml_events_govern_markdown_name_uniqueness`

### markup-markup-text

**New core right** · 316 events

A comment or CDATA section contains tag-like text.

**Fixture** `element_inventory_tracks_opening_events_only`

- **Old** Spurious element symbols, DEFINES, CONFIGURES 0.65 and config endpoints.
- **New** No elements for the embedded text.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. No opening event fires for fake or not_markup.
- **Decision** Only markup outside the text sections defines elements.
- **Test** `lang/markup/extract.rs::element_inventory_tracks_opening_events_only`

### markup-mybatis-select-key

**New core right** · 24 events

A mapper statement declares a direct selectKey child.

**Fixture** `cases/xml-interface-statements, entries.xml`

- **Old** Only save and its DEFINES.
- **New** Also catalog.Entries.save!selectKey and DEFINES exact 1.0.
- **Reference** MyBatis 3.5.19 XMLMapperBuilder.parse with the bundled DTD, Configuration.getMappedStatementNames returned catalog.Entries.save and catalog.Entries.save!selectKey.
- **Decision** The nested statement uses its parent ID and the generated key suffix.
- **Test** `lang/markup/extract.rs::mybatis_direct_select_key_has_the_parent_statement_id`

### markup-qualified

**New core right** · 96 events

A qualified or dotted name occurs after another tag on the line.

**Fixture** `probe/markup/shadow and corpus/case-0270`

- **Old** Qualified element absent.
- **New** Additional p:leaf or scala.binary.version, DEFINES and CONFIGURES 0.65.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. Both qualified spellings occur as opening events.
- **Decision** The inventory preserves each lexical name once.
- **Test** `lang/markup/extract.rs::xml_event_inventory_keeps_qualified_names_and_valid_prefixes`

### markup-sibling

**New core right** · 1,540 events

Several elements open on a single line.

**Fixture** `probe/markup/three-level`

- **Old** Only the first matching tag.
- **New** All distinct element symbols, DEFINES and CONFIGURES 0.65 with config endpoints.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. Root, outer, middle and inner each open on line one. libxml2 --recover also preserves Data when whitespace precedes a declaration.
- **Decision** Opening tags remain distinct even when they share the same line.
- **Test** `lang/markup/extract.rs::element_inventory_tracks_opening_events_only`

### markup-template-prefix

**New core right** · 832 events

A template directive precedes the XML document element.

**Fixture** `xml_event_inventory_keeps_qualified_names_and_valid_prefixes, template source`

- **Old** Apparent element symbols, DEFINES and CONFIGURES 0.65.
- **New** No elements after the invalid document prefix.
- **Reference** libxml2 2.9.13 xmllint --nonet --noout rejects the prefix before any opening element.
- **Decision** There is no static XML root before template expansion.
- **Test** `lang/markup/extract.rs::xml_event_inventory_keeps_qualified_names_and_valid_prefixes`

### markup-utf16-delimiters

**Resolved** · originally **Old engine right** · 72 events

UTF-16LE declaration, doctype or closing tag treated as an opening tag.

**Fixture** `utf16_bytes_do_not_create_nul_delimited_element_names`

- **Old** No declaration or closing-tag symbol.
- **New** NUL-separated pseudo-elements, DEFINES, CONFIGURES 0.65 and config endpoints.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. The UTF-16LE declaration identifies one opening tag named root.
- **Decision** No XML start event exists at the declaration, doctype or closing tag.
- **Test** `lang/markup/extract.rs::utf16_bytes_do_not_create_nul_delimited_element_names`

### markup-utf16-root

**Resolved** · originally **Both wrong** · 28 events

UTF-16LE root name consumed as alternating code units.

**Fixture** `utf16_bytes_do_not_create_nul_delimited_element_names`

- **Old** Missing root.
- **New** NUL-separated root symbol, DEFINES, CONFIGURES 0.65 and config endpoint.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. The UTF-16LE declaration identifies one opening tag named root.
- **Decision** Neither inventory spells the actual element correctly.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

## Family php

### php-constructed-case

**New core right** · 224 events

Mixed-case method on a constructed class or its subclass.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Runner::local and Runner::child`

- **Old** No CALLS.
- **New** Runner.local → Writer.renderText type_inferred 0.85 and Runner.child → Writer.renderText 0.82.
- **Reference** PHP 8.2.37 CLI invoking Runner::local and Runner::child with __METHOD__ in the called body returned Writer::renderText.
- **Decision** The subtype inherits the method. Both object calls reach the same declaration.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-long-style

**New core right** · 8 events

Blade template with a single overlong line of literal CSS.

**Fixture** `example.blade.php containing 500 repetitions of h1{color:red} in style followed by @yield('body')`

- **Old** E_MINIFIED, no document.
- **New** Blade document example.blade and DEFINES exact 1.0.
- **Reference** Illuminate View 8.83.26 BladeCompiler::compileString on the witness and the original template generated yieldContent in both cases.
- **Decision** The literal CSS does not prevent template compilation or remove the surrounding Blade document.
- **Test** `lang/php/extract.rs::phase1_blade_compiler_keeps_a_template_with_one_long_css_line`

### php-named-static-case

**New core right** · 168 events

Mixed-case method qualified by a class name.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Runner::other`

- **Old** No CALLS.
- **New** Runner.other → Writer.VALUE type_inferred 0.82.
- **Reference** PHP 8.2.37 CLI invoking Runner::other with __METHOD__ in the called body returned Writer::VALUE.
- **Decision** The named class owns the method at that spelling modulo ASCII case.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-returned-case

**New core right** · 16 events

Mixed-case method on a reader result with declared return type.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Runner::loadChild`

- **Old** No CALLS.
- **New** Runner.loadChild → Writer.renderText type_inferred 0.82.
- **Reference** PHP 8.2.37 CLI invoking Runner::loadChild with __METHOD__ in the called body returned Writer::renderText.
- **Decision** Both the reader in the original source and the witness declare the result type that owns the method.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-self-case

**New core right** · 4 events

Mixed-case self:: invocation.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Writer::nested`

- **Old** No CALLS.
- **New** Writer.nested → Writer.VALUE type_inferred 0.90.
- **Reference** PHP 8.2.37 CLI invoking Writer::nested with __METHOD__ in the called body returned Writer::VALUE.
- **Decision** self names the owner and PHP matches method names without case distinctions.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-static-first-site

**New core right** · 16 events

Repeated PHP static calls first use mixed case then declaration spelling.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Runner::repeated`

- **Old** CALLS Writer.VALUE 0.82, evidence Writer::VALUE.
- **New** Same endpoint, evidence Writer::Value.
- **Reference** PHP 8.2.37 CLI invoking Runner::repeated with __METHOD__ in the called body returned Writer::VALUE twice.
- **Decision** Both calls have the same target. The first invocation supplies the first available evidence.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-this-case

**New core right** · 152 events

A mixed-case $this call in a class or subclass.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Writer::lower and Sub::inherited`

- **Old** No CALLS.
- **New** CALLS Writer.renderText type_inferred 0.90 direct or 0.82 inherited.
- **Reference** PHP 8.2.37 CLI invoking Writer::lower and Sub::inherited with __METHOD__ in the called body returned Writer::renderText.
- **Decision** PHP finds the same declaration regardless of spelling in direct and inherited methods.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-this-interpolation

**New core right** · 132 events

An interpolated expression invokes $this on a class or subclass.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Writer::direct and Sub::inheritedMsg`

- **Old** No CALLS.
- **New** CALLS Writer.wrap type_inferred 0.90 direct or 0.82 inherited.
- **Reference** PHP 8.2.37 CLI invoking Writer::direct and Sub::inheritedMsg with __METHOD__ in the called body returned Writer::wrap.
- **Decision** Interpolation evaluates both methods, including inherited ones.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-top-level-case

**New core right** · 4 events

Mixed-case method invoked on a constructed receiver at file scope.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, the top-level $writer->renderTEXT()`

- **Old** No CALLS.
- **New** a.php → Writer.renderText type_inferred 0.80.
- **Reference** PHP 8.2.37 CLI invoking the top-level $writer->renderTEXT() with __METHOD__ in the called body returned Writer::renderText.
- **Decision** The file-level statement invokes the same method as a call in a function.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-trait-interpolation

**New core right** · 4 events

Method call inside interpolation in a trait.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Sub::aliasMsg`

- **Old** No CALLS.
- **New** Shared.aliasMsg → Shared.helper type_inferred 0.90.
- **Reference** PHP 8.2.37 CLI invoking Sub::aliasMsg with __METHOD__ in the called body returned Shared::helper.
- **Decision** Interpolation evaluates the method call in the composed trait.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-typed-argument

**New core right** · 16 events

Mixed-case method through a class-typed parameter.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Runner::typedArg`

- **Old** No CALLS.
- **New** Runner.typedArg → Writer.renderText type_inferred 0.83.
- **Reference** PHP 8.2.37 CLI invoking Runner::typedArg with __METHOD__ in the called body returned Writer::renderText.
- **Decision** The parameter type identifies the method despite case.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

### php-typed-property

**New core right** · 12 events

Mixed-case invocation on a typed property.

**Fixture** `phase1_php_method_case_and_interpolation_match_php_dispatch, Runner::typedProp`

- **Old** No CALLS.
- **New** Runner.typedProp → Writer.renderText type_inferred 0.80.
- **Reference** PHP 8.2.37 CLI invoking Runner::typedProp with __METHOD__ in the called body returned Writer::renderText.
- **Decision** The declared property type and constructed instance identify the target despite case.
- **Test** `lang/php/extract.rs::phase1_php_method_case_and_interpolation_match_php_dispatch`

## Family python

### python-child-init

**New core right** · 4 events

An outer comment repeats a method invoked in a nested class.

**Fixture** `next/lang/python/phase1_python.rs::nested_method_owns_its_example_call — example contains a Reader.read() comment and a nested Child.use calling Reader.read(self)`

- **Old** Extra edge attributed to the enclosing scope.
- **New** No edge for the comment.
- **Reference** CPython 3.14.5 AST, compile and dis: The outer function code object builds the class. The explicit initializer call belongs to a nested method code object, and the preceding comment has no Call node.
- **Decision** The nested method owns its executable call.
- **Test** `lang/python/phase1_python.rs::nested_method_owns_its_example_call`

### python-class-comment

**New core right** · 4 events

A class-qualified method call follows a comment.

**Fixture** `next/lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls — choose invokes Reader.read(reader)`

- **Old** No edge.
- **New** Reader.read type_inferred 0.82.
- **Reference** CPython 3.14.5 AST, compile and dis: The bytecode loads the imported Reader, then read, then the explicit receiver.
- **Decision** The call is present outside the comment.
- **Test** `lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls`

### python-class-interpolation

**Resolved** · originally **Both wrong** · 8 events

An interpolated expression invokes a class method on a from-import.

**Fixture** `next/lang/python/phase1_python.rs::imported_calls_in_formatted_expressions — Path.cwd() and datetime.now() inside f-string expressions`

- **Old** pathlib.cwd and datetime.now import_external 0.78.
- **New** Neither call.
- **Reference** CPython 3.14.5 AST, compile and dis: CPython loads Path and datetime from the respective from-imports. Path.cwd and datetime.datetime.now exist, whereas the modules expose neither pathlib.cwd nor datetime.now.
- **Decision** Preserve the previous module-qualified shorthand for phase 1.
- **Phase 2** [Candidate](phase2-candidates.md#phase-1-comparison)

### python-constructed

**New core right** · 16 events

An example obscures a real call on a freshly constructed instance.

**Fixture** `next/lang/python/phase1_python.rs::examples_do_not_claim_receivers — factory calls Reader().read()`

- **Old** Class-qualified exact or name-only evidence.
- **New** Reader().read type_inferred 0.80.
- **Reference** CPython 3.14.5 AST, compile and dis: The receiver of the attribute load is the result of a constructor Call.
- **Decision** The result is an instance, not the class object.
- **Test** `lang/python/phase1_python.rs::examples_do_not_claim_receivers`

### python-constructor-example

**New core right** · 12 events

Example text points to a constructor or receiver unrelated to the executable call.

**Fixture** `next/lang/python/phase1_python.rs::commented_constructor_is_not_the_executable_receiver — x = Other(), commented Reader().read(), then x.read()`

- **Old** Additional Reader.read inferred through a constructor at 0.80 or an unrelated local type at 0.85.
- **New** No edge to the decoy.
- **Reference** CPython 3.14.5 AST, compile and dis: The code loads Other and invokes read on x. In the classifier case every receiver assignment constructs a boosting estimator, never the class mentioned in a comment.
- **Decision** A prose mention cannot change the run-time receiver.
- **Test** `lang/python/phase1_python.rs::commented_constructor_is_not_the_executable_receiver`

### python-example-comment

**New core right** · 176 events

A receiver invocation appears only in a comment.

**Fixture** `next/lang/python/phase1_python.rs::examples_do_not_claim_receivers — Reader.process contains self.read() as prose`

- **Old** An edge to Reader.read, type_inferred 0.90 for self or a class-qualified edge for a named receiver.
- **New** No call for the example.
- **Reference** CPython 3.14.5 AST, compile and dis: The function bytecode has no receiver load or call. The spelling is a comment outside the AST.
- **Decision** Only executable calls should contribute relations.
- **Test** `lang/python/phase1_python.rs::examples_do_not_claim_receivers`

### python-example-doc

**New core right** · 108 events

A receiver invocation appears only in a docstring.

**Fixture** `next/lang/python/phase1_python.rs::examples_do_not_claim_receivers — Reader.doc contains self.read() as prose`

- **Old** An edge to Reader.read, type_inferred 0.90 for self or a class-qualified edge for a named receiver.
- **New** No call for the example.
- **Reference** CPython 3.14.5 AST, compile and dis: The function bytecode has no receiver load or call. The spelling is a string constant.
- **Decision** Only executable calls should contribute relations.
- **Test** `lang/python/phase1_python.rs::examples_do_not_claim_receivers`

### python-example-other-file

**New core right** · 184 events

A class example finds a name in an unrelated file.

**Fixture** `next/lang/python/phase1_python.rs::unrelated_examples_are_not_invocations — Reader.read() in a comment or docstring, class in lib.py`

- **Old** Reader.read name_only 0.66.
- **New** No edge.
- **Reference** CPython 3.14.5 AST, compile and dis: The code objects for comment and doc contain neither a Reader global load nor a CALL.
- **Decision** There is no invocation to resolve across files.
- **Test** `lang/python/phase1_python.rs::unrelated_examples_are_not_invocations`

### python-inherited-evidence

**New core right** · 48 events

An inherited invocation follows a class-qualified example.

**Fixture** `next/lang/python/phase1_python.rs::local_receiver_beats_comment_spelling — Child.invoke calls self.read() inherited from Reader`

- **Old** Class-qualified spelling.
- **New** Inherited type_inferred 0.82 using the actual receiver.
- **Reference** CPython 3.14.5 AST, compile and dis: The Child method loads read on self and the first defining class on its MRO is Reader.
- **Decision** An inherited dispatch is not a direct base class call.
- **Test** `lang/python/phase1_python.rs::local_receiver_beats_comment_spelling`

### python-instance

**New core right** · 72 events

A class-qualified example competes with a real local instance call.

**Fixture** `next/lang/python/phase1_python.rs::examples_do_not_claim_receivers — Reader.read() in a comment, then instance = Reader() and instance.read()`

- **Old** Class-qualified evidence.
- **New** instance.read type_inferred 0.85.
- **Reference** CPython 3.14.5 AST, compile and dis: The compiled call loads instance, not Reader, for its receiver.
- **Decision** The constructor assignment establishes the local instance type.
- **Test** `lang/python/phase1_python.rs::examples_do_not_claim_receivers`

### python-module-alias

**New core right** · 36 events

A module call through an import survives misleading punctuation in comments.

**Fixture** `next/lang/python/phase1_python.rs::import_alias_after_python_comment — test_it invokes det.test_it() imported from lib`

- **Old** No imported call or corresponding test relation.
- **New** CALLS import_resolved 0.84 and TESTS import_resolved 0.80 in a test.
- **Reference** CPython 3.14.5 AST, compile and dis: LOAD_GLOBAL det followed by LOAD_ATTR test_it selects the imported module function, not the same-named test.
- **Decision** Keep the executable import reference and its derived test relation.
- **Test** `lang/python/phase1_python.rs::import_alias_after_python_comment`

### python-module-comment

**New core right** · 212 events

Python text containing a foreign comment delimiter masks executable module calls.

**Fixture** `next/lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls — shell quotes x after a comment containing text/*`

- **Old** No module call.
- **New** shlex.quote import_external 0.78.
- **Reference** CPython 3.14.5 AST, compile and dis: The comment has no AST node. The next statement loads shlex.quote and calls it.
- **Decision** A Python line comment ends at the newline.
- **Test** `lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls`

### python-module-interpolation

**Resolved** · originally **Old engine right** · 4 events

An interpolated expression calls a function on an imported module.

**Fixture** `next/lang/python/phase1_python.rs::imported_calls_in_formatted_expressions — shlex.quote(str(path)) inside an f-string`

- **Old** shlex.quote import_external 0.78.
- **New** No edge.
- **Reference** CPython 3.14.5 AST, compile and dis: FormattedValue contains a Call to the quote attribute of the imported shlex module. Bytecode loads shlex and quote before the call.
- **Decision** Restore the import only for an actual interpolation call. Escaped braces and a parameter hiding the import stay masked.
- **Test** `lang/python/phase1_python.rs::imported_calls_in_formatted_expressions`

### python-receiver-comment

**New core right** · 8 events

An imported instance follows misleading punctuation in prose.

**Fixture** `next/lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls — fetch calls reader.read() after a comment`

- **Old** No edge.
- **New** Reader.read type_inferred 0.81.
- **Reference** CPython 3.14.5 AST, compile and dis: The receiver is the imported reader binding assigned Reader() in lib.py.
- **Decision** Use the imported instance for lookup.
- **Test** `lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls`

### python-self-comment

**New core right** · 4 events

A real instance method follows prose containing text/*.

**Fixture** `next/lang/python/phase1_python.rs::nested_method_owns_its_example_call — Reader.outer calls self.read() after a text/* comment`

- **Old** No edge.
- **New** Reader.read type_inferred 0.90.
- **Reference** CPython 3.14.5 AST, compile and dis: The AST contains an ordinary call on self after the text, and the emitted bytecode invokes read.
- **Decision** A MIME wildcard does not start a block comment.
- **Test** `lang/python/phase1_python.rs::nested_method_owns_its_example_call`

### python-self-evidence

**New core right** · 16 events

A comment claims a class-qualified call before a real method call.

**Fixture** `next/lang/python/phase1_python.rs::local_receiver_beats_comment_spelling — Reader.caller mentions Reader.read() before self.read()`

- **Old** Reader.read exact 0.82.
- **New** self.read type_inferred 0.90.
- **Reference** CPython 3.14.5 AST, compile and dis: Only the self receiver appears in the compiled attribute load.
- **Decision** Use the actual receiver for evidence and confidence.
- **Test** `lang/python/phase1_python.rs::local_receiver_beats_comment_spelling`

### python-self-interpolation

**New core right** · 44 events

A method is evaluated inside an f-string.

**Fixture** `next/lang/python/phase1_python.rs::examples_do_not_claim_receivers — Reader.safe interpolates self.read()`

- **Old** No edge.
- **New** Reader.read type_inferred 0.90.
- **Reference** CPython 3.14.5 AST, compile and dis: FormattedValue contains Call(Attribute(self, read)) and bytecode invokes read.
- **Decision** Formatting evaluates the expression before converting its value.
- **Test** `lang/python/phase1_python.rs::examples_do_not_claim_receivers`

**Supplemental python decisions**

4 additional python decisions after the first replay. These are outside the initial event totals.

### python-post-external

**New core right** · 143 events

An ordinary formatted string invokes an imported external module.

**Fixture** `lang/python/phase1_python.rs::single_line_formatted_imports, current`

- **Old** No call edge.
- **New** current → os.getuid CALLS import_external 0.78.
- **Reference** CPython disassembly of current loads the global os and the getuid attribute and calls it before formatting the result.
- **Decision** Replacement fields execute the same calls in short and triple-quoted strings.
- **Test** `lang/python/phase1_python.rs::single_line_formatted_imports`

### python-post-file

**New core right** · 3 events

A top-level imported alias collides with an unrelated filename.

**Fixture** `lang/python/phase1_python.rs::top_level_alias_skips_a_partial_module_suffix`

- **Old** case.py → graph_statistics.mean import_resolved 0.80.
- **New** case.py → statistics.mean import_external 0.78 instead of an internal relation.
- **Reference** CPython disassembly loads st from import statistics as st. No import of graph_statistics occurs.
- **Decision** The replacement expression and the ordinary call reference the same module. A filename suffix cannot substitute a different provider.
- **Test** `lang/python/phase1_python.rs::top_level_alias_skips_a_partial_module_suffix`

### python-post-local

**New core right** · 6 events

A formatted expression calls a module in the same source directory.

**Fixture** `lang/python/phase1_python.rs::single_line_formatted_imports, case.py and lib.py`

- **Old** No call edge.
- **New** run → resolve CALLS import_resolved 0.84, with targets.resolve evidence.
- **Reference** CPython loads lib under targets and compiles targets.resolve(x) into an attribute load followed by a call. The sibling lib.py defines resolve.
- **Decision** The imported alias remains bound while evaluating the replacement field.
- **Test** `lang/python/phase1_python.rs::single_line_formatted_imports`

### python-post-suffix

**New core right** · 1 events

An imported module name is also the tail of an unrelated filename.

**Fixture** `lang/python/phase1_python.rs::interpolation_rejects_partial_module_suffix`

- **Old** No call edge.
- **New** run → statistics.mean CALLS import_external 0.78.
- **Reference** CPython resolves import statistics to the standard library module and calls mean. The file other/graph_statistics.py has a different module name.
- **Decision** The local filename provides no matching import. The restored call must remain external.
- **Test** `lang/python/phase1_python.rs::interpolation_rejects_partial_module_suffix`

## Family qml

### qml-sibling

**New core right** · 432 events

A bare call resolves to a method of the same QML Item, even if declared later or present in a second component.

**Fixture** `probe/qml/triangle, probe/qml/cycle and their peer cases`

- **Old** No CALLS between component methods.
- **New** CALLS exact 0.92 to local methods in fast and full.
- **Reference** Qt 6.12.1 QQmlComponent created all 30 original components. Each of 54 caller-target dispatches returned its local sentinel in isolated runs that avoid unrelated missing methods or recursion.
- **Decision** Each direct invocation resolves inside its Item. Peer components do not introduce a competing receiver.
- **Test** `lang/qml/declarations.rs::qt6_sibling_calls_bind_in_source_order_across_forward_and_cyclic_methods`

## Family rattle

### rattle-local-alias

**New core right** · 28 events

Rattle call through an alias of a public function in a declared local module.

**Fixture** `probe/rattle/alias`

- **Old** IMPORTS external name_only 0.80 and full CALLS external import_external 0.78 to leaf.pick. Fast omits the call.
- **New** IMPORTS dep.rt import_resolved 0.88 and CALLS dep::leaf import_resolved 0.86 in full and fast.
- **Reference** AnTT 0.0.0 src-84206f3683e9863f, antt nf evaluating RattleReference.Names.Crates.add_crate then Scopes.lookup_here on the value pick. The single item returned is leaf in dep.
- **Decision** The declared module supplies the only imported item. The local spelling pick denotes its public function.
- **Test** `lang/rattle/reference_calls.rs::rattle_project_alias_resolves_both_the_module_and_its_function`

## Family ruby

### ruby-argument

**New core right** · 8 events

Hash rocket elsewhere in the method does not bind a local.

**Fixture** `phase1_ruby_argument — Report.check passes source to File.directory? and :key => source`

- **Old** No local CALLS.
- **New** CALLS source type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to source on self.
- **Decision** Both occurrences send to self. The hash association does not declare a variable.
- **Test** `lang/ruby/phase1.rs phase1_ruby_argument`

### ruby-assoc

**New core right** · 116 events

Method reference as explicit hash value.

**Fixture** `phase1_ruby_hash — Report.state evaluates {item: item, :label => text}`

- **Old** No local CALLS.
- **New** CALLS item and text type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to item and text on self.
- **Decision** Hash keys are symbols. Each value is a distinct call on the enclosing receiver.
- **Test** `lang/ruby/phase1.rs phase1_ruby_hash`

### ruby-backtick

**New core right** · 8 events

Method reference in an interpolated shell command.

**Fixture** `phase1_ruby_interpolate — Report.command embeds #{item} in a backtick string`

- **Old** No local CALLS.
- **New** CALLS item type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to item on self.
- **Decision** The bytecode computes the interpolated value before invoking the command.
- **Test** `lang/ruby/phase1.rs phase1_ruby_interpolate`

### ruby-chain

**New core right** · 16 events

Method result used as another receiver inside interpolation.

**Fixture** `phase1_ruby_interpolate — Report.chained evaluates #{item.upcase} and #{number(1).to_s}`

- **Old** No local CALLS.
- **New** CALLS item and number type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to item and number on self.
- **Decision** The inner sends load the receivers for the next calls.
- **Test** `lang/ruby/phase1.rs phase1_ruby_interpolate`

### ruby-command

**New core right** · 28 events

Receiverless puts resolves to a local method.

**Fixture** `phase1_ruby_command — Report.status invokes puts with an array join`

- **Old** No local CALLS.
- **New** CALLS puts type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to puts on self.
- **Decision** The class declares puts, which wins lookup before Kernel.
- **Test** `lang/ruby/phase1.rs phase1_ruby_command`

### ruby-explicit

**New core right** · 44 events

Argument-bearing call inside interpolation.

**Fixture** `phase1_ruby_interpolate — Report.line interpolates #{number(1)} and #{pair(1,2)}`

- **Old** No local CALLS.
- **New** CALLS number and pair type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to number and pair on self.
- **Decision** Interpolation evaluates each embedded expression, including the arguments.
- **Test** `lang/ruby/phase1.rs phase1_ruby_interpolate`

### ruby-indexed

**New core right** · 12 events

Indexing a local method result in a hash value.

**Fixture** `phase1_ruby_hash — Report.nested evaluates {label: text[0]}`

- **Old** No local CALLS.
- **New** CALLS text type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to text on self.
- **Decision** The method supplies the indexed value and receives no arguments.
- **Test** `lang/ruby/phase1.rs phase1_ruby_hash`

### ruby-interpolation

**New core right** · 168 events

Bare method reference inside string interpolation.

**Fixture** `phase1_ruby_interpolate — Report.line interpolates #{item}`

- **Old** No local CALLS.
- **New** CALLS item type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to item on self.
- **Decision** No local variable shadows the method on the current receiver.
- **Test** `lang/ruby/phase1.rs phase1_ruby_interpolate`

### ruby-keyword

**New core right** · 52 events

Method reference as a keyword or hash argument.

**Fixture** `phase1_ruby_hash — Report.send_to passes item: item and :label => text`

- **Old** No local CALLS.
- **New** CALLS item and text type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to item and text on self.
- **Decision** The sends occur before dispatch to the output receiver.
- **Test** `lang/ruby/phase1.rs phase1_ruby_hash`

### ruby-self

**New core right** · 16 events

Explicit self receiver inside interpolation.

**Fixture** `phase1_ruby_interpolate — Report.explicit interpolates #{self.item}`

- **Old** No local CALLS.
- **New** CALLS item type_inferred 0.85.
- **Reference** MRI Ruby 4.0.3 Prism.parse_file and RubyVM::InstructionSequence.compile_file(...).disasm emits a send to item on self.
- **Decision** The call names self explicitly and resolves to its declared method.
- **Test** `lang/ruby/phase1.rs phase1_ruby_interpolate`

## Family rust

**Incremental index decisions for block-local macros** (outside the fresh
corpus counts above). The fixture in
`internal/sem/index_extraction_test.go::TestRoutedIndexRustLocalMacroRename`
calls `dbg!(Cup::make().sip())` in one module and declares `macro_rules! dbg`
inside a sibling function. Both decisions use the fixture's compiler output
with `rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir src/lib.rs`.

| Call from `test_it` | Old full index | New full index | Independent reference and decision |
|---|---|---|---|
| `Cup.make` | Absent even before the rename | One CALLS, import_resolved 0.86 | MIR calls `Cup::make()` to evaluate the operand. The associated function runs before the method. |
| `Cup.sip` | Absent on a fresh build with the sibling `dbg`. Reuse can retain the previous answer in either direction. | One CALLS, type_inferred 0.81, with either spelling and after both deletions | MIR calls `Cup::sip` on the borrowed result. The compiler warns that the sibling macro is unused. The sibling block does not include the invocation. |

### rust-associated-filter

**New core right** · 1,712 events

A qualified owner rules out unrelated functions or methods with the same spelling.

**Fixture** `Count::from("1") with Strategy::from`

- **Old** Extra CALLS 0.62, 0.68 or 0.92 and derived TESTS.
- **New** No unrelated call or test.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR invokes only Count::from.
- **Decision** The other declaration does not belong to the selected type.
- **Test** `lang/rust/direct_lookup.rs::macro_factories_and_variants_exclude_only_their_own_fallback_sites`

### rust-bound-associated

**New core right** · 280 events

The generic owner has a unique matching trait declaration.

**Fixture** `rust_generic_associated_calls_require_one_trait_bound — T::create() with one matching trait`

- **Old** Bare CALLS exact 0.92 or name_only 0.68.
- **New** Trait CALLS type_inferred 0.81 with qualified detail.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR invokes &lt;T as Factory>::create.
- **Decision** The type parameter selects the bound declaration.
- **Test** `lang/rust/member_lookup.rs::rust_generic_associated_calls_require_one_trait_bound`

### rust-crate-facade

**Resolved** · originally **Old engine right** · 28 events

A public extern crate alias exposes an impl across a transitive package edge.

**Fixture** `rustc_associated_function_through_public_extern_crate — pub extern crate matcher as matches; use facade::matches::End; End::byte(0)`

- **Old** CALLS End.byte name_only 0.68.
- **New** No call to End.byte.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. After building the two rlibs and passing --extern facade, MIR calls facade::matcher::End::byte.
- **Decision** The importing crate can reach an explicitly re-exported package.
- **Test** `lang/rust/direct_lookup.rs::rustc_associated_function_through_public_extern_crate`

### rust-external-function

**New core right** · 1,496 events

A standard or external module path is not a bare workspace call.

**Fixture** `corpus/case-1071`

- **Old** Workspace CALLS or CONSTRUCTS 0.68, 0.86 or 0.92.
- **New** No unrelated workspace target.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR invokes std::fs::read::&lt;&str> in ext.
- **Decision** A qualified path names a function or constructor in the selected module.
- **Test** `lang/rust/direct_lookup.rs::parameter_calls_and_standard_paths_do_not_use_bare_namesakes`

### rust-field-declaration

**New core right** · 44 events

The receiver is a field whose type has a namesake elsewhere.

**Fixture** `struct Receiver { inner: a::Holder } with self.inner.hold()`

- **Old** CALLS method on namesake 0.81 or returned value 0.78.
- **New** CALLS declared field type 0.81.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. Receiver::hold calls a::Holder::hold on the inner field.
- **Decision** Use the declared field path to disambiguate impls.
- **Test** `lang/rust/field_paths.rs::nested_receiver_paths_require_an_unshadowed_local_declaration`

### rust-generated-function

**New core right** · 172 events

A macro expands to a named function that callers and tests use.

**Fixture** `macro_rules_functions_use_invocation_locations_and_concrete_types — typed numeric item invocation`

- **Old** No generated declaration or inbound calls.
- **New** Function symbol, DEFINES, CALLS 0.92 or 0.68 and derived flows and tests.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR includes le16 and made invokes le16.
- **Decision** Expansion creates an ordinary callable item.
- **Test** `lang/rust/generated.rs::macro_rules_functions_use_invocation_locations_and_concrete_types`

### rust-generic-module

**New core right** · 180 events

A bound module supplies a free function with explicit type arguments.

**Fixture** `bound_module_calls_keep_turbofish_and_bare_sites_distinct — a::measure::<[T; 1]>()`

- **Old** Absent or bare name_only 0.68.
- **New** CALLS worker.channel import_resolved 0.84 and TESTS 0.80 or 0.84.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. The call resolves to worker::channel::&lt;u8>.
- **Decision** The type argument list does not displace the module binding.
- **Test** `lang/rust/path_calls.rs::bound_module_calls_keep_turbofish_and_bare_sites_distinct`

### rust-generic-shadow

**Resolved** · Both engines now resolve the trait bound.

A type parameter hides a local named type with a same-named impl method.

**Fixture** `cases/rust-same-expression-receiver, param`

- **Both** Link `T::create` to the method of the bound, excluding the concrete namesake.
- **Reference** The compiler resolves the associated call through the type parameter's trait.
- **Decision** Retire the four public events for the incorrect concrete target.
- **Test** `lang/rust/member_lookup.rs::rust_generic_associated_calls_require_one_trait_bound`

### rust-generic-type

**New core right** · 536 events

A turbofish specializes the type before an associated call.

**Fixture** `corpus/case-1350, use_wrap`

- **Old** No resolved CALLS.
- **New** CALLS Wrapper.make type_inferred 0.81.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR invokes Wrapper::&lt;u32>::make.
- **Decision** Explicit type arguments specialize the named impl.
- **Test** `lang/rust/path_calls.rs::rustc_associated_paths_and_nested_functions`

### rust-included-field

**Resolved** · originally **Old engine right** · 16 events

Binary field type uses an included path module with a same-named library module.

**Fixture** `rustc_included_binary_field_uses_path_module_over_library_namesake — include!("next/engine.rs") with #[path="link/data.rs"] mod data`

- **Old** CALLS binary Links.check 0.81.
- **New** CALLS library Links.check 0.81.
- **Reference** rustc 1.100.1 --edition=2021 --emit=mir src/main.rs. Binary Worker::run uses the included u16 impl, not the u8 library impl.
- **Decision** The binary entry point includes declarations relative to the included file.
- **Test** `lang/rust/member_lookup.rs::rustc_included_binary_field_uses_path_module_over_library_namesake`

### rust-iterator-call

**Resolved** · originally **Old engine right** · 440 events

An iterator method shares a spelling with two workspace free functions.

**Fixture** `rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls — (0..3).collect::<Vec<_>>()`

- **Old** No free function call.
- **New** CALLS free collect name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR calls &lt;Range&lt;u8> as Iterator>::collect.
- **Decision** A method call does not select a free function through a glob.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

### rust-local-alias

**New core right** · 28 events

A file-root module supplies a function under an alias.

**Fixture** `probe/rust/alias`

- **Old** External IMPORTS 0.80 and CALLS leaf.pick 0.78.
- **New** Local IMPORTS dep.rs 0.88 and CALLS leaf 0.86.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. run invokes dep::leaf().
- **Decision** The renamed item remains in the local module.
- **Test** `lang/rust/path_calls.rs::rustc_module_alias_and_parameter_choose_different_leaves`

### rust-method-filter

**New core right** · 756 events

A receiver method has the same spelling as an unrelated workspace symbol.

**Fixture** `(0..3).collect::<Vec<_>>()`

- **Old** CALLS or ASYNC_CALLS workspace namesake 0.68.
- **New** No unrelated call.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR invokes Iterator::collect and not a workspace function.
- **Decision** The receiver type is required for method lookup.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

### rust-module-owner

**Resolved** · originally **Old engine right** · 18,024 events

A module path establishes the owner of an associated call before a weaker receiver fallback.

**Fixture** `corpus/case-0268 and corpus/case-0269`

- **Old** CALLS Foo.build import_resolved 0.86 with qualified path, TESTS 0.80 or 0.86 for test callers.
- **New** CALLS type_inferred 0.81, name_only 0.68 or bare exact 0.92, missing or changed TESTS.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. Each run calls build on the Foo selected by the explicit import, even with a second Foo.
- **Decision** The path establishes the same target more precisely than an inferred receiver or bare spelling.
- **Test** `lang/rust/path_calls.rs::rustc_imported_factory_retains_module_provenance`

### rust-nested-field

**New core right** · 2,760 events

A nested field chain reaches a method declared by the final field type.

**Fixture** `struct Receiver { inner: a::Holder } with self.inner.hold()`

- **Old** No resolved call to final field owner.
- **New** CALLS final field method type_inferred 0.81.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. Receiver::hold invokes a::Holder::hold on the field.
- **Decision** Each declared field selects the next receiver in the chain.
- **Test** `lang/rust/field_paths.rs::nested_receiver_paths_require_an_unshadowed_local_declaration`

### rust-nested-owner

**New core right** · 20 events

A nested function owns the only associated call.

**Fixture** `app/src/lib.rs  mod data;\nuse crate::data::Item;\npub fn run(){ fn nested(){Item::make();} }\napp/src/data.rs  pub struct Item;\nimpl Item {pub fn make() -> Self { Self } }`

- **Old** Outer CALLS make 0.86.
- **New** No call from outer.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir app/src/lib.rs. Only nested invokes Item::make.
- **Decision** A nested item does not run when declared.
- **Test** `lang/rust/path_calls.rs::rustc_associated_paths_and_nested_functions`

### rust-nested-unique

**Resolved** · originally **Both wrong** · 16 events

Both routes now attribute a uniquely named associated call only to the nested function that evaluates it.

**Fixture** `rustc_nested_unique_preserves_old_path_evidence_and_alias_is_local, Item::make_unique inside nested`

- **Old** Outer CALLS Item.make_unique import_resolved 0.86.
- **New** Outer CALLS Item.make_unique name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. Only nested calls Item::make_unique, and run has no call to that method.
- **Decision** Both engines exclude nested items from the enclosing function's scan and keep the nested call's module evidence.
- **Test** `lang/rust/path_calls.rs::rustc_nested_unique_preserves_old_path_evidence_and_alias_is_local`

### rust-noncalls

**Resolved** · originally **Old engine right** · 120 events

A declaration, attribute or unrelated associated path is mistaken for a top-level call after package filtering.

**Fixture** `#[derive(Default)] struct Parser(u32); fn run()->Parser { Parser::default() } with two packages declaring Float::default() and Digit::default()`

- **Old** No CALLS to an unrelated symbol.
- **New** Top-level or direct CALLS name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. Only &lt;Parser as Default>::default is called in run. The declaration makes no call.
- **Decision** A reduced candidate set cannot turn declaration tokens into an invocation.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

### rust-qualified-associated

**New core right** · 25,428 events

The qualified type selects an associated function despite namesakes.

**Fixture** `cases/rust-same-expression-receiver, alias_chain and qualified_chain`

- **Old** No CALLS to the selected associated function.
- **New** CALLS b::Holder.make type_inferred 0.81.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR invokes b::Holder::make even when module a has a Holder::make.
- **Decision** The type path or alias selects the impl.
- **Test** `lang/rust/path_calls.rs::rustc_associated_paths_and_nested_functions`

### rust-raw-type

**New core right** · 12 events

A raw identifier qualifies an associated call.

**Fixture** `cases/rust-same-expression-receiver, raw_type`

- **Old** CALLS Holder.make 0.86 with stripped spelling.
- **New** CALLS Holder.make 0.81 with raw path.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. Raw and ordinary Holder spellings reach the same impl.
- **Decision** The qualifier is a raw type name, with no imported module demonstrated.
- **Test** `lang/rust/path_calls.rs::rustc_associated_paths_and_nested_functions`

### rust-self

**New core right** · 572 events

Self selects an associated function in its own impl.

**Fixture** `corpus/case-1065, B.run with Self::make()`

- **Old** Missing associated CALLS.
- **New** CALLS Wrapper.make type_inferred 0.81.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR invokes Wrapper::&lt;T>::make.
- **Decision** Self denotes the enclosing impl type.
- **Test** `lang/rust/path_calls.rs::rustc_associated_paths_and_nested_functions`

### rust-shadowed-parameter

**New core right** · 828 events

A callable parameter or local binding hides a same-named declaration.

**Fixture** `probe/rust/shadow`

- **Old** CALLS or derived flow to namesake at 0.68 or 0.92.
- **New** No call or flow to namesake.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR calls copy _1() or &lt;F as Fn&lt;()>>::call.
- **Decision** The operand comes from the local binding.
- **Test** `lang/rust/direct_lookup.rs::parameter_calls_and_standard_paths_do_not_use_bare_namesakes`

### rust-spurious-variant

**Resolved** · originally **Old engine right** · 948 events

A reachable tuple struct shares a variant spelling after package filtering.

**Fixture** `rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls — Expr::FString(1) with a local struct FString(u32)`

- **Old** No CONSTRUCTS to tuple struct.
- **New** CONSTRUCTS FString name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR constructs Expr::FString and reads the discriminant in a match.
- **Decision** The enum owner rules out a same-named struct.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

### rust-unreachable-target

**New core right** · 104 events

A name-only fallback selected a declaration in an unrelated package.

**Fixture** `corpus/case-1070`

- **Old** Name-only 0.68 to an unreachable workspace declaration, including derived async and return-flow links.
- **New** No relation to the other package.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. A second Cargo package exposes f and read. The caller invokes a local parameter and std::fs::read instead.
- **Decision** The unrelated workspace crate is not a source of visible names.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

### rust-unread

**New core right** · 8 events

Top-level declarations, literal data or unexecuted macro tokens resemble invocations.

**Fixture** `cases/rust-same-expression-receiver, stringify_make and custom_ignored`

- **Old** Spurious workspace calls or return flows 0.68.
- **New** No relation for unexecuted text.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR for dropped returns without a call.
- **Decision** Literal output text does not invoke a namesake.
- **Test** `lang/rust/receivers.rs::local_empty_macro_suppresses_receiver_fallback`

### rust-unused-macro

**New core right** · 4 events

A token tree discarded by a local macro contains a call.

**Fixture** `cases/rust-same-expression-receiver, custom_ignored`

- **Old** CALLS Holder.hold 0.78.
- **New** No CALLS.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. The expanded enclosing function returns without a call.
- **Decision** The discarded operand is never evaluated.
- **Test** `lang/rust/receivers.rs::local_empty_macro_suppresses_receiver_fallback`

### rust-variant

**New core right** · 1,636 events

A variant expression or pattern shares an unrelated type name.

**Fixture** `Count::Lines(1) with a struct Lines(u64)`

- **Old** CONSTRUCTS namesake 0.68, 0.86 or 0.92, sometimes TESTS.
- **New** No unrelated CONSTRUCTS or TESTS.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR keeps the named enum variant distinct from a tuple struct.
- **Decision** The enclosing enum owns the variant, including inside evaluated macro operands.
- **Test** `lang/rust/direct_lookup.rs::macro_factories_and_variants_exclude_only_their_own_fallback_sites`

### rust-visible-alias

**New core right** · 16 events

An explicitly renamed re-exported Rust type owns the only reachable associated method.

**Fixture** `rustc_nested_unique_preserves_old_path_evidence_and_alias_is_local, use api::Value as Named`

- **Old** No CALLS to Value.binary.
- **New** CALLS Value.binary name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. Named::binary invokes Value::binary. The original imports likewise rename Value and call binary, float and bool.
- **Decision** An unrelated namesake has no visible declaration. The alias refers to the method owner.
- **Test** `lang/rust/path_calls.rs::rustc_nested_unique_preserves_old_path_evidence_and_alias_is_local`

### rust-visible-owner

**New core right** · 1,340 events

A method owner is named explicitly and an unreachable duplicate is removed.

**Fixture** `rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls — visible() calls Tree::root() with use local::*`

- **Old** No CALLS.
- **New** CALLS Tree.root name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR calls local::Tree::root.
- **Decision** The owner and the visible package identify the method.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

### rust-visible-tuple

**New core right** · 24 events

An imported tuple constructor has a namesake outside the reachable package.

**Fixture** `rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls — use local::*; fn wrap()->FString {FString(1)}`

- **Old** Missing CONSTRUCTS.
- **New** CONSTRUCTS visible tuple struct name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR constructs the tuple struct Json(3) for a bare constructor.
- **Decision** A reachable tuple item can be constructed directly.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

### rust-workspace-function

**New core right** · 648 events

A visible package supplies a bare or module-qualified function despite an unreachable duplicate.

**Fixture** `rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls — use local::*; fn bare(){collect()}`

- **Old** No CALLS.
- **New** CALLS visible free function name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR calls the free collect function.
- **Decision** Bare function lookup differs from iterator method dispatch.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

### rust-wrong-owner

**Resolved** · originally **Old engine right** · 596 events

Filtering an unrelated package leaves a method on the wrong type.

**Fixture** `rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls — Parser::default() with a local Float::default()`

- **Old** No CALLS to unrelated method.
- **New** CALLS Float.default name_only 0.68.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. MIR calls &lt;Parser as Default>::default and std::mem::drop, never Float methods.
- **Decision** The remaining method is outside the named owner or the call is a bare function.
- **Test** `lang/rust/direct_lookup.rs::rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls`

**Supplemental rust decisions**

1 additional rust decisions after the first replay. These are outside the initial event totals.

### rust-post-facade-pair

**New core right** · 1 events

Public extern crate alias exposes a method despite a namesake in an unrelated workspace package.

**Fixture** `rustc_associated_function_through_public_extern_crate with End::pair and unrelated Other::pair`

- **Old** No CALLS to End.pair.
- **New** CALLS End.pair name_only 0.68 after the facade correction.
- **Reference** rustc 1.100.1 --edition=2021 with --extern facade and --emit=mir calls facade::matcher::End::pair. The paired release replay contains the edge only in the new core.
- **Decision** The public crate alias makes the owner reachable. The other package is outside this dependency graph.
- **Test** `lang/rust/direct_lookup.rs::rustc_associated_function_through_public_extern_crate`

## Family scala

### scala-constructor

**New core right** · 16 events

Receiver supplied by a primary constructor.

**Fixture** `phase1_scala_constructor_parameter — Service(repo: Repo) delegates save(i) to repo.save(i)`

- **Old** No CALLS.
- **New** Service.save → Repo.save (0.85).
- **Reference** Scala 2.11.12 scalac -Xprint:typer and javap -c Service invokes interface Repo.save:(I)I.
- **Decision** The receiver is the typed constructor parameter and targets the trait declaration.
- **Test** `lang/scala/phase1.rs phase1_scala_constructor_parameter`

### scala-default

**New core right** · 16 events

Receiver supplied by a defaulted primary constructor.

**Fixture** `phase1_scala_constructor_parameter — Service(repo: Repo = new Repo()) delegates save(i) to repo.save(i)`

- **Old** No CALLS.
- **New** Service.save → Repo.save (0.85).
- **Reference** Scala 2.11.12 scalac -Xprint:typer and javap -c Service invokes virtual Repo.save:(I)I.
- **Decision** The default expression does not change the parameter type or the target declaration.
- **Test** `lang/scala/phase1.rs phase1_scala_constructor_parameter`

### scala-parameterless

**New core right** · 4 events

Parameterless selection on a typed parameter.

**Fixture** `phase1_scala_parameterless — corpus/case-1090 Use.run(p: Point) evaluates p.norm`

- **Old** No CALLS.
- **New** Use.run → Point.norm (0.90).
- **Reference** Scala 2.11.12 scalac -Xprint:typer and javap -c demo.Use$ invokes demo/Point.norm:()I.
- **Decision** The parameterless def is a method invocation even without parentheses.
- **Test** `lang/scala/phase1.rs phase1_scala_parameterless`

## Family scientific

### scientific-comment

**New core right** · 8 events

Top-level R call inside a comment with a dotted argument name.

**Fixture** `phase1_scientific_comment — ##print(wrap(convert(1)), include.rownames = FALSE) followed by convert2(2)`

- **Old** Top-level CALLS to convert and convert2 exact 0.80.
- **New** Only convert2 receives a call.
- **Reference** R 4.2.2 Rscript --vanilla getParseData(parse(...,keep.source=TRUE)) reports COMMENT and only convert2 as a function call.
- **Decision** The commented expression has no invocation in the syntax tree.
- **Test** `lang/scientific/phase1.rs phase1_scientific_comment`

### scientific-dotted-name

**New core right** · 48 events

R dotted function names.

**Fixture** `phase1_scientific_dotted — print.Animal <- function(x, ...) and read.thing <- function(p)`

- **Old** name Animal and thing.
- **New** name print.Animal and read.thing.
- **Reference** R 4.2.2 Rscript --vanilla ls() after evaluating both definitions lists the complete names.
- **Decision** A dot belongs to the identifier. The declaration name includes both sides.
- **Test** `lang/scientific/phase1.rs phase1_scientific_dotted`

### scientific-nested-file

**New core right** · 16 events

Nested R closure calls another same-file function.

**Fixture** `phase1_scientific_nested — outer_fn defines inner_fn with body leaf(q), then invokes inner_fn(v)`

- **Old** outer_fn → leaf exact 0.92.
- **New** outer_fn → inner_fn exact 0.92.
- **Reference** R 4.2.2 Rscript --vanilla compiler::disassemble(compiler::cmpfun(outer_fn)) identifies the callee as inner_fn.
- **Decision** Only the inner closure calls leaf.
- **Test** `lang/scientific/phase1.rs phase1_scientific_nested`

### scientific-nested-source

**New core right** · 12 events

Nested R closure calls a helper from another file.

**Fixture** `phase1_scientific_nested — outer_fn defines inner_fn, whose body calls sourced helper_fn`

- **Old** outer_fn → helper_fn name_only 0.68 in full, no inner_fn target.
- **New** outer_fn → inner_fn exact 0.92.
- **Reference** R 4.2.2 Rscript --vanilla compiler::disassemble(compiler::cmpfun(outer_fn)) emits MAKECLOSURE followed by GETFUN for inner_fn.
- **Decision** The helper executes in the inner closure. The outer function calls the closure directly.
- **Test** `lang/scientific/phase1.rs phase1_scientific_nested`

### scientific-s3-class

**New core right** · 4 events

A dotted S3 method names the class it dispatches on.

**Fixture** `phase1_scientific_dotted — print.Animal with a declared Animal class`

- **Old** No USES_TYPE.
- **New** print.Animal → Animal USES_TYPE exact 0.85.
- **Reference** R 4.2.2 Rscript --vanilla getS3method("print","Animal") returns print.Animal and print(structure(list(),class="Animal")) invokes it.
- **Decision** The generic selects the method by this class name.
- **Test** `lang/scientific/phase1.rs phase1_scientific_dotted`

## Family shared

### shared-c_family-external-type

**New core right** · 8 events

External base type when a class has the same leaf name as its external qualified C++ base.

**Fixture** `phase1_c_family_stdsame — struct string : std::string {}`

- **Old** No endpoint.
- **New** External type endpoint present.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 identifies the std::string base.
- **Decision** The linked [c_family-external](#c_family-external) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/c_family/phase1.rs phase1_c_family_stdsame`

### shared-diagnostic-blade-style

**New core right** · 8 events

Blade templates with a long style line.

**Fixture** `phase1_blade_compiler_keeps_a_template_with_one_long_css_line`

- **Old** E_MINIFIED and a skipped document.
- **New** One more parsed document and one fewer intentional skip.
- **Reference** Illuminate View 8.83.26 BladeCompiler::compileString on the witness and the original template generated yieldContent in both cases.
- **Decision** The diagnostic and summary track the syntax established by [php-long-style](#php-long-style). The source-file counts and health fields follow the same change.
- **Test** `lang/php/extract.rs::phase1_blade_compiler_keeps_a_template_with_one_long_css_line`

### shared-diagnostic-cpp-pragmas

**New core right** · 8 events

C++ warning macros and syntax diagnostics.

**Fixture** `phase1_c_family_warning_diagnostics`

- **Old** Three errors include compiler warning annotations.
- **New** One warning clears and two diagnostics now identify later syntax issues.
- **Reference** Apple Clang 21.0.0 -fsyntax-only -Xclang -ast-dump -std=c++17 reports Packet(Handler,int) and field flag, without suppress.
- **Decision** The diagnostic and summary track the syntax established by [c_family-warning-attribute](#c_family-warning-attribute). The source-file counts and health fields follow the same change.
- **Test** `lang/c_family/phase1.rs::phase1_c_family_warning_diagnostics`

### shared-diagnostic-trigger

**New core right** · 36 events

SQLite trigger parse and health.

**Fixture** `corpus/case-1109`

- **Old** E_PARSE_ERROR, two symbols and an unsafe-source warning.
- **New** No syntax error, four symbols and no unsafe-source warning.
- **Reference**  SQLite 3.51.0 executes the fixture in memory and sqlite_schema reports trigger trg_after on users.
- **Decision** The diagnostic and summary track the syntax established by [data-sql-trigger](#data-sql-trigger). The source-file counts and health fields follow the same change.
- **Test** `lang/data/nodes.rs::phase1_data_sql_trigger_body_and_next_statement`

### shared-go-range-import-symbol

**Resolved** · originally **Old engine right** · 8 events

External call target when range variable shadows a package alias after a multi-result initializer.

**Fixture** `range_element_shadows_package_after_multiple_results — consume calls module.Owner() inside for _,module := range group.All. A control calls the imported package.`

- **Old** No endpoint.
- **New** External symbol endpoint present.
- **Reference** Go 1.27.5, go/types.Config.Check and types.Info. Uses binds module to *types.Var at the range clause. Owner resolves on Item, not the imported package.
- **Decision** The linked [go-range-import](#go-range-import) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/go/phase1_go.rs::range_element_shadows_package_after_multiple_results`

### shared-markup-incomplete-config

**New core right** · 8 events

XML configuration reference when an unclosed child precedes a mismatched end tag.

**Fixture** `probe/markup/broken`

- **Old** No endpoint.
- **New** External config endpoint present.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. The events root, leaf and run precede the mismatched-tag exception.
- **Decision** The linked [markup-incomplete](#markup-incomplete) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/markup/extract.rs::xml_event_inventory_keeps_qualified_names_and_valid_prefixes`

### shared-markup-qualified-config

**New core right** · 8 events

XML configuration reference when a qualified or dotted name occurs after another tag on the line.

**Fixture** `probe/markup/shadow and corpus/case-0270`

- **Old** No endpoint.
- **New** External config endpoint present.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. Both qualified spellings occur as opening events.
- **Decision** The linked [markup-qualified](#markup-qualified) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/markup/extract.rs::xml_event_inventory_keeps_qualified_names_and_valid_prefixes`

### shared-markup-sibling-config

**New core right** · 76 events

XML configuration reference when several elements open on a single line.

**Fixture** `probe/markup/three-level`

- **Old** No endpoint.
- **New** External config endpoint present.
- **Reference** Expat 2.6.3 ParserCreate with StartElementHandler and entity substitution disabled. Root, outer, middle and inner each open on line one. libxml2 --recover also preserves Data when whitespace precedes a declaration.
- **Decision** The linked [markup-sibling](#markup-sibling) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/markup/extract.rs::element_inventory_tracks_opening_events_only`

### shared-order-elixir-local

**Equivalent** · 80 events

Elixir component-local and imported invocations in one source file.

**Fixture** `corpus/case-1196 in fast`

- **Old** Sample.create → Other.Repo.insert before Sample.validate.
- **New** The same calls with Sample.validate first in fast mode.
- **Reference** docs/snapshot-format.md, Ordering and Streaming NDJSON, and docs/resolution.md require repeatable streaming phases and file order. There is no global sort within these records. The 17 affected inputs had 20 identical independent old-engine repeat streams and 124 byte-identical replay comparisons across the two engines.
- **Decision** 80 exact order events stay within one file and one resolution phase. Fresh and replayed streams were byte-identical per route before and after the edit. The relation targets covered by [beam-elixir-lines](#beam-elixir-lines) retain their identity.
- **Test** `lang/beam/phase1_beam.rs::elixir_sibling_modules_and_precise_local_lines`

### shared-order-go-chain

**Resolved** · originally **Equivalent** · 8 events

Both engines now find the range call first, so `Reader.Read` precedes `Factory.First` in both streams.

Go calls on the original receiver and an inferred receiver.

**Fixture** `probe/go/relation-order` in full mode

- **Old** Factory.First then Reader.Read.
- **New** Reader.Read then Factory.First.
- **Reference** docs/snapshot-format.md, Ordering and Streaming NDJSON, and docs/resolution.md require repeatable streaming phases and file order. There is no global sort within these records. The 17 affected inputs had 20 identical independent old-engine repeat streams and 124 byte-identical replay comparisons across the two engines.
- **Decision** 8 exact order events stay within one file and one resolution phase. Fresh and replayed streams were byte-identical per route before and after the edit. The relation targets covered by [go-range](#go-range) retain their identity.
- **Test** `lang/go/phase1_go.rs::range_index_and_interface_candidates`

### shared-order-jvm-calls

**Equivalent** · 696 events

JVM call candidates of one method from different receiver passes.

**Fixture** `probe/jvm/relation-order` in full mode

- **Old** Entry.value before Entry.length under CALLS.
- **New** Entry.length before Entry.value.
- **Reference** docs/snapshot-format.md, Ordering and Streaming NDJSON, and docs/resolution.md require repeatable streaming phases and file order. There is no global sort within these records. The 17 affected inputs had 20 identical independent old-engine repeat streams and 124 byte-identical replay comparisons across the two engines.
- **Decision** 696 exact order events stay within one file and one resolution phase. Fresh and replayed streams were byte-identical per route before and after the edit. The relation targets covered by [jvm-chain](#jvm-chain) retain their identity.
- **Test** `lang/jvm/phase1.rs phase1_jvm_result_evidence`

### shared-order-jvm-fields

**Equivalent** · 136 events

JVM field reads and accesses in one method.

**Fixture** `probe/jvm/relation-order` in full mode

- **Old** Entry.min before Entry.count under READS_FIELD.
- **New** Entry.count before Entry.min. Reads and accesses move together when both are present.
- **Reference** docs/snapshot-format.md, Ordering and Streaming NDJSON, and docs/resolution.md require repeatable streaming phases and file order. There is no global sort within these records. The 17 affected inputs had 20 identical independent old-engine repeat streams and 124 byte-identical replay comparisons across the two engines.
- **Decision** 136 exact order events stay within one file and one resolution phase. Fresh and replayed streams were byte-identical per route before and after the edit. The relation targets covered by [jvm-field-receiver](#jvm-field-receiver) retain their identity.
- **Test** `lang/jvm/phase1.rs phase1_jvm_anonymous_field_receiver`

### shared-order-python-imports

**Equivalent** · 56 events

Imported Python calls in one function.

**Fixture** `probe/python/relation-order` in full mode

- **Old** json.loads before json.dumps.
- **New** json.dumps before json.loads.
- **Reference** docs/snapshot-format.md, Ordering and Streaming NDJSON, and docs/resolution.md require repeatable streaming phases and file order. There is no global sort within these records. The 17 affected inputs had 20 identical independent old-engine repeat streams and 124 byte-identical replay comparisons across the two engines.
- **Decision** 56 exact order events stay within one file and one resolution phase. Fresh and replayed streams were byte-identical per route before and after the edit. The relation targets covered by [python-module-comment](#python-module-comment) retain their identity.
- **Test** `lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls`

### shared-order-xml-config

**Equivalent** · 8 events

Matching XML configuration records within one file.

**Fixture** `cases/xml-interface-statements in fast`

- **Old** CONFIGURES xml/select before xml/sql.
- **New** CONFIGURES xml/sql before xml/select.
- **Reference** docs/snapshot-format.md, Ordering and Streaming NDJSON, and docs/resolution.md require repeatable streaming phases and file order. There is no global sort within these records. The 17 affected inputs had 20 identical independent old-engine repeat streams and 124 byte-identical replay comparisons across the two engines.
- **Decision** 8 exact order events stay within one file and one resolution phase. Fresh and replayed streams were byte-identical per route before and after the edit. The relation targets covered by [markup-sibling](#markup-sibling) retain their identity.
- **Test** `lang/markup/extract.rs::element_inventory_tracks_opening_events_only`

### shared-order-xml-elements

**Equivalent** · 208 events

XML element declarations in one document.

**Fixture** `cases/xml-interface-statements`

- **Old** DEFINES select before sql.
- **New** DEFINES sql before select.
- **Reference** docs/snapshot-format.md, Ordering and Streaming NDJSON, and docs/resolution.md require repeatable streaming phases and file order. There is no global sort within these records. The 17 affected inputs had 20 identical independent old-engine repeat streams and 124 byte-identical replay comparisons across the two engines.
- **Decision** 208 exact order events stay within one file and one resolution phase. Fresh and replayed streams were byte-identical per route before and after the edit. The relation targets covered by [markup-sibling](#markup-sibling) retain their identity.
- **Test** `lang/markup/extract.rs::element_inventory_tracks_opening_events_only`

### shared-python-class-interpolation-symbol

**Resolved** · originally **Old engine right** · 4 events

External call target when an interpolated expression invokes a class method on a from-import.

**Fixture** `next/lang/python/phase1_python.rs::imported_calls_in_formatted_expressions — Path.cwd() and datetime.now() inside f-string expressions`

- **Old** The external symbol endpoint for pathlib.cwd is present.
- **New** No endpoint for pathlib.cwd.
- **Reference** CPython 3.14.5 AST, compile and dis: CPython loads Path and datetime from the respective from-imports. Path.cwd and datetime.datetime.now exist, whereas the modules expose neither pathlib.cwd nor datetime.now.
- **Decision** The linked [python-class-interpolation](#python-class-interpolation) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON. The compatibility target is the old relation, so the paired endpoint must also remain.
- **Test** `lang/python/phase1_python.rs::imported_calls_in_formatted_expressions`

### shared-python-module-comment-symbol

**New core right** · 20 events

External call target when python text containing a foreign comment delimiter masks executable module calls.

**Fixture** `next/lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls — shell quotes x after a comment containing text/*`

- **Old** No endpoint.
- **New** External symbol endpoint present.
- **Reference** CPython 3.14.5 AST, compile and dis: The comment has no AST node. The next statement loads shlex.quote and calls it.
- **Decision** The linked [python-module-comment](#python-module-comment) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/python/phase1_python.rs::comment_delimiters_do_not_hide_real_calls`

### shared-python-module-interpolation-symbol

**Resolved** · originally **Old engine right** · 4 events

External call target when an interpolated expression calls a function on an imported module.

**Fixture** `next/lang/python/phase1_python.rs::imported_calls_in_formatted_expressions — shlex.quote(str(path)) inside an f-string`

- **Old** External symbol endpoint present.
- **New** No endpoint.
- **Reference** CPython 3.14.5 AST, compile and dis: FormattedValue contains a Call to the quote attribute of the imported shlex module. Bytecode loads shlex and quote before the call.
- **Decision** The linked [python-module-interpolation](#python-module-interpolation) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/python/phase1_python.rs::imported_calls_in_formatted_expressions`

### shared-rattle-local-alias-import

**New core right** · 8 events

External import name when rattle call through an alias of a public function in a declared local module.

**Fixture** `probe/rattle/alias`

- **Old** External import endpoint present.
- **New** No endpoint.
- **Reference** AnTT 0.0.0 src-84206f3683e9863f, antt nf evaluating RattleReference.Names.Crates.add_crate then Scopes.lookup_here on the value pick. The single item returned is leaf in dep.
- **Decision** The linked [rattle-local-alias](#rattle-local-alias) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/rattle/reference_calls.rs::rattle_project_alias_resolves_both_the_module_and_its_function`

### shared-rattle-local-alias-symbol

**New core right** · 4 events

External call target when rattle call through an alias of a public function in a declared local module.

**Fixture** `probe/rattle/alias`

- **Old** External symbol endpoint present.
- **New** No endpoint.
- **Reference** AnTT 0.0.0 src-84206f3683e9863f, antt nf evaluating RattleReference.Names.Crates.add_crate then Scopes.lookup_here on the value pick. The single item returned is leaf in dep.
- **Decision** The linked [rattle-local-alias](#rattle-local-alias) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/rattle/reference_calls.rs::rattle_project_alias_resolves_both_the_module_and_its_function`

### shared-rust-local-alias-import

**New core right** · 8 events

External import name when a file-root module supplies a function under an alias.

**Fixture** `probe/rust/alias`

- **Old** External import endpoint present.
- **New** No endpoint.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. run invokes dep::leaf().
- **Decision** The linked [rust-local-alias](#rust-local-alias) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/rust/path_calls.rs::rustc_module_alias_and_parameter_choose_different_leaves`

### shared-rust-local-alias-symbol

**New core right** · 4 events

External call target when a file-root module supplies a function under an alias.

**Fixture** `probe/rust/alias`

- **Old** External symbol endpoint present.
- **New** No endpoint.
- **Reference** rustc 1.100.1 --edition=2021 --crate-type=lib --emit=mir. run invokes dep::leaf().
- **Decision** The linked [rust-local-alias](#rust-local-alias) decision determines whether the relation has an external target. Each endpoint was matched by its exact ID to that relation under docs/snapshot-format.md, Streaming NDJSON.
- **Test** `lang/rust/path_calls.rs::rustc_module_alias_and_parameter_choose_different_leaves`

### shared-sql-counts

**New core right** · 88 events

Summary totals follow new relations and symbols.

**Fixture** `corpus/case-0070, 0112, 0132, 0407, 0411, 0412, 1108, 1118 and 1138`

- **Old** Totals of the old records.
- **New** Totals of the new records, without a diagnostic on either route.
- **Reference** docs/snapshot-format.md, Streaming NDJSON.
- **Decision** Each total inherits the judgment of the data-sql entry for its fixture.
- **Test** `lang/data/sql/bindings_tests.rs::table_references_bind_by_their_whole_name`

### shared-sql-diagnostic-cleared

**New core right** · 360 events

Valid SQL of a dialect no longer reports a syntax error.

**Fixture** `corpus/case-0431, 0432, 0438, 0440, 0984, 0985, 1120, 1127, 1128 and 1130`

- **Old** E_PARSE_ERROR and an unsafe-source warning.
- **New** Neither, and totals that follow the records.
- **Reference** The constructs are in sql-sqlserver.md (EXEC, GO without semicolons) and sql-oracle.md (packages, EDITIONABLE, FORCE VIEW).
- **Decision** The statements are valid in the dialect of the file.
- **Test** `lang/data/sql/sqlserver.rs::statements_need_no_terminator`

### shared-sql-diagnostic-found

**New core right** · 180 events

A dialect reader reports SQL that its system rejects.

**Fixture** `corpus/case-0074, 0437, 0944, 1121, 1260 and 1302`

- **Old** No error in case-0074, 0437 and 1260. In the others an error at another place.
- **New** E_PARSE_ERROR at the statement that the system rejects, with the health that follows from it.
- **Reference** PostgreSQL 13.2 reports a syntax error for CREATE FUNCTION none() in case-0437 and for the unclosed parenthesis in case-0944. SQL Server documentation, create-view and create-procedure: these must be first in their batch, and case-1121, 1260 and 1302 have no GO. Dollar quotes in case-0074 are not Oracle's.
- **Decision** The diagnostic is right. In small repositories it makes the graph unsafe.
- **Test** `lang/data/sql/postgresql.rs::postgresql_keeps_the_diagnostics_of_broken_statements`

### shared-sql-inventory

**New core right** · 72 events

PLSQL inventory records give way to SQL records.

**Fixture** `corpus/case-0074, emp_body.pkb and emp_spec.pks`

- **Old** PLSQL file records, a document symbol for each file and its DEFINES.
- **New** None of them. See [data-sql-oracle-suffix](#data-sql-oracle-suffix).
- **Reference** As for data-sql-oracle-suffix.
- **Decision** A file has one language. The document held no facts of the file.
- **Test** `internal/sem/sql_dialect_test.go::TestOracleSuffixRouting`

### shared-stderr-degraded

**New core right** · 32 events

Counts in the degraded warning after declaration or edge changes.

**Fixture** `phase1_c_family_warning_diagnostics with a remaining syntax error`

- **Old** Degraded warning includes the original symbol and relation counts.
- **New** The same severity and file-count fields reflect the updated relation or declaration totals.
- **Reference** docs/snapshot-format.md, Streaming NDJSON and health. Every displayed number was checked against its matching profile, stage and engine summary.
- **Decision** Each message reflects its own emitted snapshot. Completeness severity and non-count text remain stable, including the cache progress prefix on replay. See [c_family-warning-attribute](#c_family-warning-attribute).
- **Test** `lang/c_family/phase1.rs phase1_c_family_warning`

### shared-stderr-unsafe

**New core right** · 12 events

Counts in the unsafe warning after declaration or edge changes.

**Fixture** `corpus/case-0079 in full`

- **Old** Unsafe warning reports 16 symbols and 38 relations.
- **New** The same warning reports 17 symbols and 39 relations.
- **Reference** docs/snapshot-format.md, Streaming NDJSON and health. Every displayed number was checked against its matching profile, stage and engine summary.
- **Decision** Each message reflects its own emitted snapshot. Completeness severity and non-count text remain stable, including the cache progress prefix on replay. See [yaml-mapping-sections](#yaml-mapping-sections).
- **Test** `lang/yaml/extract.rs::yaml_multi_doc_mapping_keys_and_sequence_jobs_retain_sections`

### shared-summary-mixed-relations

**New core right** · 48 events

Several families change relation totals only.

**Fixture** `In one snapshot, the go-range example each calls v.Owner() and the javascript-invoked example outer calls helper(1)`

- **Old** 5 symbols and 11 relations.
- **New** 5 symbols and 13 relations, including both calls.
- **Reference** docs/snapshot-format.md, Streaming NDJSON. Recounted the ordered symbol and relation deltas by language and relation type, then checked the totals and completeness breakdown in every summary.
- **Decision** Every count equals the emitted records on its own route. Individual semantic corrections inherit the judgments in [c_family](#family-c_family), [go](#family-go), [javascript](#family-javascript), [python](#family-python), [rust](#family-rust).
- **Test** `lang/go/phase1_go.rs::range_index_and_interface_candidates and rust/graph-core/src/next/lang/javascript/phase1_calls.rs::local_lexical_call`

### shared-summary-mixed-symbols

**New core right** · 384 events

Several families change symbol and relation totals.

**Fixture** `corpus/case-0045 in full`

- **Old** 9 symbols and 19 relations.
- **New** 10 symbols and 21 relations, including a YAML section and a Dart call.
- **Reference** docs/snapshot-format.md, Streaming NDJSON. Recounted the ordered symbol and relation deltas by language and relation type, then checked the totals and completeness breakdown in every summary.
- **Decision** Every count equals the emitted records on its own route. Individual semantic corrections inherit the judgments in [automation](#family-automation), [c_family](#family-c_family), [dart](#family-dart), [go](#family-go), [hcl](#family-hcl), [javascript](#family-javascript), [jvm](#family-jvm), [markup](#family-markup), [php](#family-php), [python](#family-python), [ruby](#family-ruby), [rust](#family-rust), [scala](#family-scala), [scientific](#family-scientific), [swift](#family-swift), [yaml](#family-yaml).
- **Test** `lang/dart/phase1.rs phase1_dart_part and next/lang/yaml/extract.rs::yaml_multi_doc_mapping_keys_and_sequence_jobs_retain_sections`

### shared-summary-single-relations

**New core right** · 1,280 events

One family change relation totals only.

**Fixture** `probe/qml/triangle in full`

- **Old** 4 symbols and 7 relations.
- **New** 4 symbols and 10 relations.
- **Reference** docs/snapshot-format.md, Streaming NDJSON. Recounted the ordered symbol and relation deltas by language and relation type, then checked the totals and completeness breakdown in every summary.
- **Decision** Every count equals the emitted records on its own route. Individual semantic corrections inherit the judgments in [beam](#family-beam), [c_family](#family-c_family), [dart](#family-dart), [go](#family-go), [javascript](#family-javascript), [jvm](#family-jvm), [python](#family-python), [qml](#family-qml), [rattle](#family-rattle), [ruby](#family-ruby), [rust](#family-rust), [scala](#family-scala), [scientific](#family-scientific).
- **Test** `lang/qml/declarations.rs::qt6_sibling_calls_bind_in_source_order_across_forward_and_cyclic_methods`

### shared-summary-single-symbols

**New core right** · 808 events

One family change symbol and relation totals.

**Fixture** `corpus/case-1573 in full`

- **Old** 8 symbols and 13 relations.
- **New** 9 symbols and 16 relations.
- **Reference** docs/snapshot-format.md, Streaming NDJSON. Recounted the ordered symbol and relation deltas by language and relation type, then checked the totals and completeness breakdown in every summary.
- **Decision** Every count equals the emitted records on its own route. Individual semantic corrections inherit the judgments in [automation](#family-automation), [functional](#family-functional), [jvm](#family-jvm), [markup](#family-markup), [yaml](#family-yaml).
- **Test** `lang/functional/ocaml.rs::ocamlc_recursive_group_calls_cross_distinct_binding_spans`

## Family swift

### swift-async

**New core right** · 8 events

Async overload with optional leading parameters.

**Fixture** `phase1_swift_defaults — Reader.fetch supplies query:id:limit:start:`

- **Old** Nearest id:limit:start: (0.62).
- **New** query:id:limit:start: (0.83).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects line 2.
- **Decision** Only the four-argument declaration accepts query:.
- **Test** `lang/swift/phase1.rs phase1_swift_defaults`

### swift-async-default

**New core right** · 8 events

Async overload with omitted trailing default.

**Fixture** `phase1_swift_defaults — Reader.load supplies for:limit:`

- **Old** Nearest match (0.62).
- **New** Resolved label match (0.83).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects line 7.
- **Decision** Only this declaration accepts for: and start: is optional.
- **Test** `lang/swift/phase1.rs phase1_swift_defaults`

### swift-instance

**New core right** · 16 events

Instance call and same-name static method.

**Fixture** `phase1_swift_kind — Handle.read and Handle.store omit or spell create:`

- **Old** Nearest static access (0.62).
- **New** Instance access (0.83).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects line 2.
- **Decision** The instance method accepts either form. The static method also requires a path.
- **Test** `lang/swift/phase1.rs phase1_swift_kind`

### swift-label

**New core right** · 24 events

First label distinguishes same-arity methods.

**Fixture** `phase1_swift_labels — Queue.report calls submit(message:) and Queue.one calls save(name:)`

- **Old** Nearest text: and value: (0.62).
- **New** message: and name: (0.83).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects lines 2 and 8.
- **Decision** The declaration closest to the call has the wrong external label.
- **Test** `lang/swift/phase1.rs phase1_swift_labels`

### swift-label-inference

**New core right** · 24 events

Nearest candidate also matches the label.

**Fixture** `phase1_swift_labels — Queue.two calls save(value:)`

- **Old** Nearest ambiguous candidate (0.62).
- **New** Resolved label match (0.83).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects line 10.
- **Decision** Exactly one same-arity method accepts value:.
- **Test** `lang/swift/phase1.rs phase1_swift_labels`

### swift-literal

**New core right** · 8 events

Dictionary as single unlabeled argument.

**Fixture** `phase1_swift_literal — Service.clear passes one key-value dictionary`

- **Old** Nearest three-argument issue (0.62).
- **New** Single-argument issue (0.83).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects line 3.
- **Decision** The colon separates dictionary key and value. The overload requiring two more arguments cannot apply.
- **Test** `lang/swift/phase1.rs phase1_swift_literal`

### swift-second-label

**New core right** · 8 events

Overloads distinguished by a later label.

**Fixture** `phase1_swift_labels — Queue.fail calls resume(_:throwing:)`

- **Old** Nearest returning: (0.62).
- **New** throwing: (0.83).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects line 5.
- **Decision** The second label is part of the function name.
- **Test** `lang/swift/phase1.rs phase1_swift_labels`

### swift-self

**New core right** · 12 events

Static Self call without a complete explicit label list.

**Fixture** `phase1_swift_static_self — Negated Self.ready(1) and Self.list(1, [1]) in an extension`

- **Old** No CALLS.
- **New** Unique static methods on Option (0.92).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects lines 2 and 8.
- **Decision** Self refers to the enclosing type even in an extension. A trailing default can be omitted.
- **Test** `lang/swift/phase1.rs phase1_swift_static_self`

### swift-self-inference

**New core right** · 16 events

Self call with explicit labels in an extension.

**Fixture** `phase1_swift_static_self — Negated Self.check(from:to:) and Self.list(_:_:limit:)`

- **Old** Label match (0.66).
- **New** Static receiver inference (0.92).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects lines 4 and 8.
- **Decision** The metatype identifies a unique static method. Argument labels alone understate the evidence.
- **Test** `lang/swift/phase1.rs phase1_swift_static_self`

### swift-static

**New core right** · 16 events

Type-qualified call and same-name instance method.

**Fixture** `phase1_swift_kind — Reader.load invokes Handle.access(_:create:)`

- **Old** Instance method (0.82).
- **New** Static method (0.83).
- **Reference** Apple Swift 6.3.3 swiftc -typecheck -dump-ast Probe.swift declref_expr selects line 3.
- **Decision** Only the static declaration accepts the path and flag on the named type.
- **Test** `lang/swift/phase1.rs phase1_swift_kind`

## Family yaml

### yaml-mapping-parent

**New core right** · 1,776 events

Named nested job keys belong to the jobs section.

**Fixture** `corpus/case-0612`

- **Old** Standalone jobs.build, no container.
- **New** jobs.build container_id points to jobs and CONTAINS exact 1.0.
- **Reference** PyYAML 6.0.3 compose_all and Psych 5.3.1 parse_file place the build entry inside the jobs mapping.
- **Decision** The explicit parent follows the YAML tree.
- **Test** `lang/yaml/extract.rs::yaml_workflow_keys_are_also_ordinary_mapping_keys_outside_workflows`

### yaml-mapping-sections

**New core right** · 6,128 events

A non-Actions file declares top-level name or jobs mapping keys.

**Fixture** `corpus/case-0003 and corpus/case-0612`

- **Old** No section or DEFINES for name and jobs.
- **New** Section per document and DEFINES exact 1.0.
- **Reference** PyYAML 6.0.3 compose_all and Psych 5.3.1 parse_file identify the root mapping keys, including a repeated-anchor document.
- **Decision** A reserved workflow spelling remains an ordinary YAML key outside the workflow directory.
- **Test** `lang/yaml/extract.rs::yaml_multi_doc_mapping_keys_and_sequence_jobs_retain_sections`

### yaml-multiline-needs

**New core right** · 124 events

A GitHub Actions needs list starts on the following line.

**Fixture** `yaml_multiline_needs_edges_name_each_prerequisite`

- **Old** No dependency for the indented list.
- **New** RESOURCE_DEPENDS_ON report to core and other exact 1.0.
- **Reference** @actions/workflow-parser 0.3.62 parseWorkflow and convertWorkflowTemplate. All 31 changed job and prerequisite pairs occur in the parsed needs lists with no schema errors.
- **Decision** The list belongs to the needs key regardless of the opening bracket’s line.
- **Test** `lang/yaml/workflows.rs::yaml_multiline_needs_edges_name_each_prerequisite`

### yaml-sequence-parent

**New core right** · 192 events

An existing nested entry is contained by a jobs sequence.

**Fixture** `yaml_multi_doc_mapping_keys_and_sequence_jobs_retain_sections`

- **Old** No container on jobs.parameters.
- **New** jobs.parameters records container jobs and CONTAINS exact 1.0.
- **Reference** PyYAML 6.0.3 compose_all places parameters in a sequence item below jobs.
- **Decision** The changed container link reflects the enclosing jobs key. Both engines use the same existing label for the nested entry.
- **Test** `lang/yaml/extract.rs::yaml_multi_doc_mapping_keys_and_sequence_jobs_retain_sections`

## SQL dialects

Measured at `13a29f455`, with `ENTIRE_GRAPH_NEXT=data` against the production route. The
entries above cover the SQL in the replayed fixtures, which show PostgreSQL, SQL Server and
Oracle. What follows has no key in [differences.jsonl](differences.jsonl), and no gate checks it.

#### Open regressions

In both, the old engine is right. Their 396 events have no approved decision, so `gate.py`
rejects `corpus/case-0407`, `0408`, `0409`, `0438`, `1260` and `1261` until the readers change.

#### data-sql-signature-cut

**Old engine right** · open

A table or view spans several lines.

**Fixture** `corpus/case-0407, CREATE TABLE [dbo].[Customer] (`

- **Old** The signature holds the whole declaration on one line, with its columns or query.
- **New** The signature ends with the first line, `CREATE TABLE [dbo].[Customer] (`.
- **Reference** One table and one view per dialect, each in a directory with the dialect's name. Tables and views are cut for SQL Server, BigQuery, Snowflake, Redshift, Databricks, Hive, Trino, ClickHouse, DuckDB, Db2 and Teradata, and views for MySQL and MariaDB. PostgreSQL, SQLite, Oracle, CockroachDB and undetermined files keep the whole text. In Oracle, `FORCE EDITIONABLE VIEW` is cut (`corpus/case-0438`).
- **Decision** The columns are lost. After a column is added, `diff` reports `body_changed` in the eleven dialects and `signature_changed` on the production route. Symbol IDs do not change.
- **Test** None.

#### data-sql-sqlserver-batch

**Old engine right** · open

A view or function is followed by a table without `GO`.

**Fixture** `corpus/case-1261, ctl.sql`

- **Old** View dbo.CtlView and table dbo.CtlTable, no error.
- **New** dbo.CtlView alone, and `E_PARSE_ERROR` at the table.
- **Reference** SQL Server documentation, create-view: the view must be the only statement in its batch. So the error is right.
- **Decision** The table is lost. The reader takes it for one that is created inside the module, which is right only after a procedure. [sql-sqlserver.md](sql-sqlserver.md) says that an error removes no symbol.
- **Test** None.

#### Differences by dialect

All are **New core right** unless the entry says otherwise. A fixture is a folder in
[sql-dialects](../../../../../tools/phase2/families/data/sql-dialects), replayed with
[sql_dialects.py](../../../../../tools/phase2/families/data/sql_dialects.py). Of its 96 folders, 81
have a syntax error on the production route and none has one with the new core. The report
differs in all but `qualified-names-clickhouse`.

#### data-sql-names

A call or table use names a schema.

**Fixture** `qualified-* (23 folders)`

- **Old** The last definition of that bare name in the file, whatever the schema: `hr.fn()` calls `other.fn` at exact 0.92 or name_only 0.62.
- **New** The definition with the same qualifier, exact 0.92 in a file and 0.86 across files, or no edge.
- **Reference** PostgreSQL 18.4 and CockroachDB 26.2.3 ran their fixtures. The others follow the documentation in [sql-qualified-names.md](sql-qualified-names.md).
- **Test** `lang/data/sql/bindings_tests.rs::qualified_calls_bind_alike_in_both_profiles`

#### data-sql-postgresql

psql commands, extension scripts and newer statements.

**Fixture** `postgresql, postgresql-*`

- **Old** An error in six of seven folders. `@extschema@.t` is a table named `@extschema`.
- **New** No error. The placeholder stays a part of the name. Signatures in `DROP`, `GRANT` and `COMMENT` are no calls.
- **Reference** `gram.y`, `pl_gram.y` and `psqlscan.l`. PostgreSQL 18.4 as in [sql-postgresql-sqlite.md](sql-postgresql-sqlite.md).
- **Test** `lang/data/sql/postgresql.rs::postgresql_leaves_client_text_to_psql`

#### data-sql-sqlite

Triggers, virtual tables, table options and shell commands.

**Fixture** `sqlite, sqlite-*`

- **Old** Triggers and what follows them are lost. `STRICT` and `WITHOUT ROWID` are errors.
- **New** All are read, and a trigger uses every table in its body.
- **Reference** `parse.y` and SQLite 3.53.2 as in sql-postgresql-sqlite.md.
- **Test** `lang/data/sql/sqlite.rs::sqlite_reads_its_own_statements`

#### data-sql-sqlserver

`GO`, modules without semicolons, `EXEC`, brackets, `MERGE` and `OUTPUT INTO`.

**Fixture** `sqlserver, sqlserver-*`

- **Old** No symbol in sqlserver-batches, `EXEC` is an error, and aliases such as `n` and `scratch` are tables.
- **New** Modules end with their batch, `EXEC` is a call, and temporary tables are no symbols.
- **Reference** `TSql170.g` in microsoft/SqlScriptDOM and the T-SQL documentation. No server was available.
- **Test** `lang/data/sql/sqlserver.rs::modules_keep_their_headers_out_of_the_grammar`

#### data-sql-mysql

`DELIMITER`, versioned comments, dumps, triggers and events.

**Fixture** `mysql, mysql-delimiters, mysql-dump, mysql-literals, mysql-queries, mysql-routines, mysql-tables, mysql-triggers-events`

- **Old** Routines after `DELIMITER` are lost or run together, and their uses belong to the file.
- **New** Every routine, trigger and event with its own calls and tables.
- **Reference** `sql_yacc.yy`, `sql_lex.cc` and `mysql.cc` of mysql-server. No server ran.
- **Test** `lang/data/sql/mysql_tests.rs::mysql_delimiters`

#### data-sql-mariadb

`CREATE OR REPLACE TABLE`, `RETURNING`, packages and the Oracle mode.

**Fixture** `mariadb, mysql-mariadb, mysql-mariadb-oracle`

- **Old** No symbol in mariadb.
- **New** Tables, routines and packages, with a package as a module.
- **Reference** `sql_yacc.yy` of MariaDB/server. No server ran.
- **Test** `lang/data/sql/mysql_tests.rs::mariadb_additions`

#### data-sql-oracle

Package bodies, local routines, triggers, types and SQL*Plus.

**Fixture** `oracle-*`

- **Old** Bodies are lost or cut, and calls start at the file.
- **New** Members as `package.name`, `IMPLEMENTS` from a body to its specification, and calls without parentheses.
- **Reference** PL/SQL and SQL Language Reference, `PlSqlParser.g4`. No database was available.
- **Test** `lang/data/sql/oracle.rs::a_specification_and_its_body_are_tied_across_files`

#### data-sql-bigquery

Backticks around a path, `STRUCT` types, table functions and scripts.

**Fixture** `bigquery, warehouse-cloud-bigquery`

- **Old** One view.
- **New** Tables, views, functions and procedures, with their uses and calls.
- **Reference** `googlesql.tm` and its documentation.
- **Test** `lang/data/sql/bigquery.rs::bigquery_tables_and_views`

#### data-sql-snowflake

Streams, tasks, `$$` blocks and stages.

**Fixture** `snowflake, warehouse-cloud-snowflake`

- **Old** Table, stream and task are lost, and the call of the task belongs to the file.
- **New** Symbols of the kinds `stream` and `task`, which own their calls and uses.
- **Reference** `SnowflakeParser.g4`, written by volunteers, and docs.snowflake.com. Snowflake publishes no grammar.
- **Test** `lang/data/sql/snowflake.rs::snowflake_routines_tasks_and_streams`

#### data-sql-redshift

`DISTKEY`, `ENCODE`, late binding views and `COPY`.

**Fixture** `redshift, warehouse-cloud-redshift`

- **Old** An error, and no edge from the view to its table.
- **New** No error. The view uses its table.
- **Reference** The developer guide, archived. Redshift publishes no grammar.
- **Test** `lang/data/sql/redshift.rs::redshift_tables_and_views`

#### data-sql-databricks

`STRUCT<...>`, `USING DELTA`, `LATERAL VIEW` and streaming tables.

**Fixture** `databricks, warehouse-cloud-databricks`

- **Old** An error, and 6 of 13 symbols in the larger folder.
- **New** No error and every declaration.
- **Reference** `SqlBaseParser.g4` of Apache Spark. Databricks publishes no grammar, so its additions rest on sqlfluff's test files.
- **Test** `lang/data/sql/databricks.rs::databricks_tables_and_views`

#### data-sql-hive

`INSERT OVERWRITE`, several inserts after one `FROM`, and HPL/SQL.

**Fixture** `hive, warehouse-cloud-hive, warehouse-cloud-hive-hplsql`

- **Old** An error, and no use of the table that is overwritten.
- **New** No error. HPL/SQL packages are modules.
- **Reference** `HiveParser.g` and `Hplsql.g4`.
- **Test** `lang/data/sql/hive.rs::hive_procedural_sql`

#### data-sql-trino

`array(...)`, `MATCH_RECOGNIZE`, `WITH FUNCTION` and Presto.

**Fixture** `trino, warehouse-cloud-trino`

- **Old** An error, and 5 of 9 symbols in the larger folder.
- **New** No error and every declaration.
- **Reference** `SqlBase.g4` of Trino and Presto.
- **Test** `lang/data/sql/trino.rs::trino_tables_and_views`

#### data-sql-clickhouse

`ENGINE`, materialized views with `TO`, dictionaries and lambda functions.

**Fixture** `clickhouse, warehouse-engines-clickhouse`

- **Old** The function is lost, and the view does not use its target.
- **New** Both are read. A dictionary is a `table`.
- **Reference** `src/Parsers` of ClickHouse.
- **Test** `lang/data/sql/clickhouse.rs::tables_views_and_functions_are_declared`

#### data-sql-duckdb

Macros, `FROM` first and `CREATE OR REPLACE TABLE ... AS`.

**Fixture** `duckdb, warehouse-engines-duckdb`

- **Old** One view, which starts three lines too early and takes in the macros.
- **New** Macros are `function` symbols with callers.
- **Reference** DuckDB's own PEG grammar.
- **Test** `lang/data/sql/duckdb.rs::macros_tables_and_views_are_declared`

#### data-sql-db2

Alternate terminators, SQL PL, modules and nicknames.

**Fixture** `db2, warehouse-engines-db2`

- **Old** Procedures after the first `@` are lost.
- **New** Every routine, with `CALL`. A nickname is a `table`.
- **Reference** `Db2Parser.g4`, IBM's samples and manual pages. Some pages could not be read.
- **Test** `lang/data/sql/db2.rs::routines_read_through_an_alternate_terminator`

#### data-sql-teradata

`MULTISET` tables, macros, `REPLACE VIEW` and BTEQ.

**Fixture** `teradata, warehouse-engines-teradata`

- **Old** One table.
- **New** Tables, views, macros, routines and a trigger. `EXEC` calls a macro.
- **Reference** `sql/teradata` in grammars-v4 and pages of the manual. Teradata publishes no grammar.
- **Test** `lang/data/sql/teradata.rs::tables_views_macros_and_routines_are_declared`

#### data-sql-cockroachdb

Inline indexes, `USING HASH`, families and `UPSERT`.

**Fixture** `cockroachdb, warehouse-engines-cockroachdb`

- **Old** An error, and no use by `UPSERT`.
- **New** No error, and the use is there.
- **Reference** `sql.y`. CockroachDB 26.2.3 loaded the larger fixture, and its catalog gave the answers.
- **Test** `lang/data/sql/cockroachdb.rs::clauses_beyond_postgresql_are_hidden`

#### data-sql-templates

dbt models and other Jinja.

**Fixture** `templated, templated-*`

- **Old** Tags are errors, and a model or macro has no symbol.
- **New** A model or snapshot is a `table`, a macro a `function`, `ref` and `source` are `USES_TYPE`, and a macro call is `CALLS`.
- **Reference** Jinja's `lexer.py` and `parser.py`, and dbt-core 1.13. dbt was not run.
- **Test** `lang/data/sql/templated.rs::a_query_file_is_a_model`

#### shared-sql-unsupported

A file is in a dialect that has a name here and no reader, such as Informix.

**Fixture** `internal/cli/sql_dialect_test.go`

- **Old** `E_PARSE_ERROR`, and the file counts as flagged.
- **New** `E_UNSUPPORTED_DIALECT`, an intentional skip. The records are those of the shared rules.
- **Reference** `FOREIGN` and `FOREIGN_NAMES` in `lang/data/sql/detect_cues.rs`.
- **Test** `internal/cli/sql_dialect_test.go::TestHealthNamesADialectWithoutAReader`

#### Known limits

- **Damage that passes.** In five samples that were not used for tuning, 180 of 48,100 damaged edits give no
  diagnostic. 142 of them are valid SQL, and 38 are unexplained: Hive 10, Redshift 8, trials 7,
  Databricks 4, Oracle 3, Snowflake 3, and one each in MySQL, DuckDB and the shared rules. The last
  change to the Hive reader came later, and the samples were not run again.
- **Wrong detections.** Of 32,580 files under their real paths, 48 are taken for another dialect on
  their own evidence and 4 after a trial. 1,515 stay undetermined.
- **HPL/SQL.** Its cues may be incomplete outside a directory named `hplsql`. Some of SQL Server,
  Db2 and Oracle do not list Hive, although its grammar may accept them.
- **No public grammar.** Snowflake, Databricks, Redshift and Teradata publish none. Their rules rest on
  documentation, on grammars and tests by others, and for Databricks on Spark's grammar.
- **Answers from a catalog.** Only PostgreSQL, SQLite and CockroachDB ran their fixtures. For every
  other dialect the expected answers come from grammars and manuals.
- **Unit tests on the data route.** 118 tests fail when the whole suite runs with
  `ENTIRE_GRAPH_NEXT=data`. The same 118 fail at the merge base `891f55f7d`. This was last compared
  at `a841ca450`, before the final detection change.
