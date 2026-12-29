//! Property receivers and bare calls sharing the same spelling.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

fn resolve_calls(sources: &[(&str, &str)], full: bool) -> BTreeMap<String, BTreeSet<String>> {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: if path.ends_with(".ts") {
                "TypeScript"
            } else {
                "JavaScript"
            }
            .into(),
            content: text.into(),
            ..Default::default()
        })
        .collect();
    let mut inv = Inventory {
        files,
        full,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s.qualified_name.as_str()))
        .collect::<HashMap<_, _>>();
    let mut by_caller: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            let from = symbols
                .get(r.from_id.as_str())
                .copied()
                .unwrap_or(r.from_id.as_str())
                .to_owned();
            let to = symbols
                .get(r.to_id.as_str())
                .copied()
                .unwrap_or(r.to_id.as_str())
                .to_owned();
            by_caller.entry(from).or_default().insert(to);
        }
    });
    by_caller
}

fn calls_full(sources: &[(&str, &str)]) -> BTreeMap<String, BTreeSet<String>> {
    resolve_calls(sources, true)
}

fn assert_calls(by_caller: &BTreeMap<String, BTreeSet<String>>, caller: &str, expected: &[&str]) {
    let actual: BTreeSet<&str> = by_caller
        .get(caller)
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let wanted: BTreeSet<&str> = expected.iter().copied().collect();
    assert_eq!(actual, wanted, "CALLS from {caller}; all={by_caller:?}");
}

const TS_ROOM: &str = r#"
export class GameRoom {
    endGame() {}
}
export class Host {
    static endGame() {}
}
"#;

#[test]
fn typescript_property_named_like_class_does_not_capture_static_call() {
    let calls = calls_full(&[
        ("room.ts", TS_ROOM),
        (
            "svc.ts",
            r#"
import { GameRoom, Host } from './room';

class Svc {
    constructor(
        private Host: GameRoom,
        private host: GameRoom,
        private Any: any,
    ) {}

    direct() {
        Host.endGame();
    }

    disconnect() {
        this.Host.endGame();
    }

    lower() {
        this.host.endGame();
    }

    anyCall() {
        this.Any.endGame();
    }

    both() {
        Host.endGame();
        this.Host.endGame();
    }
}

class CtorBare {
    constructor(private Host: GameRoom) {
        Host.endGame();
    }
}

class CtorThis {
    constructor(private Host: GameRoom) {
        this.Host.endGame();
    }
}
"#,
        ),
    ]);

    assert_calls(&calls, "Svc.direct", &["Host.endGame"]);
    assert_calls(&calls, "Svc.disconnect", &["GameRoom.endGame"]);
    assert_calls(&calls, "Svc.lower", &["GameRoom.endGame"]);
    assert_calls(&calls, "Svc.anyCall", &[]);
    assert_calls(&calls, "Svc.both", &["GameRoom.endGame", "Host.endGame"]);
    assert_calls(&calls, "CtorBare.constructor", &["GameRoom.endGame"]);
    assert_calls(&calls, "CtorThis.constructor", &["GameRoom.endGame"]);
}

#[test]
fn javascript_property_named_like_class_core_and_distinct_class_hijack() {
    let same_class = calls_full(&[
        (
            "repo.js",
            r#"
export class Repo {
    save() {}
    static staticSave() {}
}
"#,
        ),
        (
            "u.js",
            r#"
import { Repo } from './repo.js';

class U {
    constructor() {
        this.Repo = new Repo();
        this.repo = new Repo();
    }

    go() {
        this.Repo.save();
    }

    st() {
        Repo.staticSave();
    }

    lower() {
        this.repo.save();
    }
}
"#,
        ),
    ]);

    assert_calls(&same_class, "U.go", &["Repo.save"]);
    assert_calls(&same_class, "U.st", &["Repo.staticSave"]);
    assert_calls(&same_class, "U.lower", &["Repo.save"]);

    let distinct = calls_full(&[
        (
            "repo.js",
            r#"
export class Repo {
    static save() {}
}
"#,
        ),
        (
            "other.js",
            r#"
export class OtherRepo {
    save() {}
}
"#,
        ),
        (
            "u.js",
            r#"
import { Repo } from './repo.js';
import { OtherRepo } from './other.js';

class U {
    constructor() {
        this.Repo = new OtherRepo();
        Repo.save();
    }

    go() {
        this.Repo.save();
    }

    st() {
        Repo.save();
    }

    both() {
        Repo.save();
        this.Repo.save();
    }
}
"#,
        ),
    ]);

    assert_calls(&distinct, "U.constructor", &["Repo.save"]);
    assert_calls(&distinct, "U.go", &["OtherRepo.save"]);
    assert_calls(&distinct, "U.st", &["Repo.save"]);
    assert_calls(&distinct, "U.both", &["OtherRepo.save", "Repo.save"]);
}
#[test]
fn typescript_property_declaration_forms_and_modifiers() {
    let calls = calls_full(&[
        ("room.ts", TS_ROOM),
        (
            "forms.ts",
            r#"
import { GameRoom, Host } from './room';

class PlainField {
    Host: GameRoom;
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}

class OptionalField {
    Host?: GameRoom;
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}

class InitializedField {
    Host = new GameRoom();
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}

class CommentedInjection {
    Host = inject(/* dependency */ GameRoom);
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}

class InjectedField {
    Host = inject(GameRoom);
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}

class PublicParam {
    constructor(public Host: GameRoom) {}
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}

class ProtectedParam {
    constructor(protected Host: GameRoom) {}
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}

class ReadonlyParam {
    constructor(readonly Host: GameRoom) {}
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}

class BaseWithAny {
    Host: any;
}

class OverrideParam extends BaseWithAny {
    constructor(override Host: GameRoom) {
        super();
    }
    disconnect() { this.Host.endGame(); }
    direct() { Host.endGame(); }
}
"#,
        ),
    ]);

    for cls in [
        "PlainField",
        "OptionalField",
        "InitializedField",
        "CommentedInjection",
        "InjectedField",
        "PublicParam",
        "ProtectedParam",
        "ReadonlyParam",
        "OverrideParam",
    ] {
        assert_calls(&calls, &format!("{cls}.disconnect"), &["GameRoom.endGame"]);
        assert_calls(&calls, &format!("{cls}.direct"), &["Host.endGame"]);
    }
}

#[test]
fn property_owner_and_profile() {
    let files = [(
        "svc.ts",
        r#"
class A { save() {} }
class B { save() {} }
class One {
    repo = new A();
    static repo = new B();
    static runStatic() { this.repo.save(); }
    run() { this.repo.save(); }
    nested() { function hidden() { this.repo.save(); } }
    arrow() { const f = () => this.repo.save(); }
}
class Two {
    repo = new B();
    run() { this.repo.save(); }
}
class Unknown {
    run() { this.repo.save(); }
}
"#,
    )];
    let calls = calls_full(&files);
    assert_calls(&calls, "One.run", &["A.save"]);
    assert_calls(&calls, "One.runStatic", &["B.save"]);
    assert_calls(&calls, "Two.run", &["B.save"]);
    assert_calls(&calls, "One.nested", &[]);
    assert_calls(&calls, "One.arrow", &["A.save"]);
    assert_calls(&calls, "Unknown.run", &[]);
    assert_calls(&resolve_calls(&files, false), "One.run", &[]);
}

#[test]
fn nullable_conflicting_and_declared_property_types() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class A { save() {} }
class B { save() {} }
class Svc {
    nullable: A | null;
    optional?: undefined | B;
    mixed: A | B;
    declared: B;
    constructor(b: B) {
        this.declared = b;
        this.conflict = new A();
        this.unknown = new A();
    }
    reset(input: any) {
        this.conflict = new B();
        this.unknown = input;
    }
    useNullable() { if (this.nullable) this.nullable.save(); }
    useOptional() { if (this.optional) this.optional.save(); }
    useMixed() { this.mixed.save(); }
    useDeclared() { this.declared.save(); }
    useConflict() { this.conflict.save(); }
    useUnknown() { this.unknown.save(); }
}
"#,
    )]);
    assert_calls(&calls, "Svc.useNullable", &["A.save"]);
    assert_calls(&calls, "Svc.useOptional", &["B.save"]);
    assert_calls(&calls, "Svc.useMixed", &[]);
    assert_calls(&calls, "Svc.useDeclared", &["B.save"]);
    assert_calls(&calls, "Svc.useConflict", &[]);
    assert_calls(&calls, "Svc.useUnknown", &[]);
}

#[test]
fn factory_assignment_does_not_type_the_bare_receiver() {
    let calls = calls_full(&[(
        "factory.ts",
        r#"
class Repo { save() {} }
class Host { static save() {} }
function makeRepo(): Repo { return new Repo(); }
class Svc {
    constructor(private repo: Repo | undefined) {}
    setup() { this.Host = makeRepo(); this.Host.save(); Host.save(); }
    run() { if (this.repo) this.repo.save(); }
}
"#,
    )]);
    assert_calls(&calls, "Svc.setup", &["makeRepo", "Repo.save", "Host.save"]);
    assert_calls(&calls, "Svc.run", &["Repo.save"]);
}

#[test]
fn inherited_initializers_and_assertion_wrappers() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo { save() {} }
class Other { save() {} }
class Base {
    repo = new Repo();
    constructor(protected readonly Host: Repo) {}
}
class Child extends Base {
    asserted = new Other() as Other;
    checked = (new Repo() satisfies {});
    run() { this.repo.save(); }
    inherited() { this.Host.save(); }
    cast() { this.asserted.save(); }
    check() { this.checked.save(); }
}
class Shadow extends Base {
    repo = new Other();
    run() { this.repo.save(); }
}
"#,
    )]);
    assert_calls(&calls, "Child.run", &["Repo.save"]);
    assert_calls(&calls, "Child.inherited", &["Repo.save"]);
    assert_calls(&calls, "Child.cast", &["Other.save"]);
    assert_calls(&calls, "Child.check", &["Repo.save"]);
    assert_calls(&calls, "Shadow.run", &["Other.save"]);
}

#[test]
fn intersection_only_uses_methods_unaffected_by_the_object_type() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo { save() {} load() {} }
class Svc {
    constructor(private repo: Repo & { tag: string }) {}
    other: { save(): void } & Repo;
    mixed: Repo | { tag: string };
    run() { this.repo.save(); }
    changed() { this.other.save(); }
    unchanged() { this.other.load(); }
    union() { this.mixed.save(); }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &["Repo.save"]);
    assert_calls(&calls, "Svc.changed", &[]);
    assert_calls(&calls, "Svc.unchanged", &["Repo.load"]);
    assert_calls(&calls, "Svc.union", &[]);
}

#[test]
fn uninitialized_own_field_blocks_inheritance_but_allows_assignment() {
    let calls = calls_full(&[(
        "svc.js",
        r#"
class Repo { save() {} }
class Other { save() {} }
class Base { repo = new Repo(); }
class Child extends Base {
    repo;
    run() { this.repo.save(); }
}
class Initialized extends Base {
    repo;
    constructor() { super(); this.repo = new Other(); }
    run() { this.repo.save(); }
}
class Inherited extends Base {
    run() { this.repo.save(); }
}
"#,
    )]);
    assert_calls(&calls, "Child.run", &[]);
    assert_calls(&calls, "Initialized.run", &["Other.save"]);
    assert_calls(&calls, "Inherited.run", &["Repo.save"]);
}

#[test]
fn subclass_accessors_and_methods_hide_base_receivers() {
    let calls = calls_full(&[(
        "svc.js",
        r#"
class Repo { save() {} }
class Other { save() {} }
class Base {
    static repo = new Repo();
    static writer = new Repo();
    static service = new Repo();
    static quoted = new Repo();
    static computed = new Repo();
    repo = new Repo();
}
class Child extends Base {
    static get repo() { return new Other(); }
    static set writer(value) {}
    static service() {}
    static get 'quoted'() { return new Other(); }
    static get ['computed']() { return new Other(); }
    static run() { this.repo.save(); }
    static write() { this.writer.save(); }
    static call() { this.service.save(); }
    static literals() { this.quoted.save(); this.computed.save(); }
    instance() { this.repo.save(); }
}
"#,
    )]);
    for name in ["Child.write", "Child.call"] {
        assert_calls(&calls, name, &[]);
    }
    // What the getters return is read from them.
    for name in ["Child.run", "Child.literals"] {
        assert_calls(&calls, name, &["Other.save"]);
    }
    assert_calls(&calls, "Child.instance", &["Repo.save"]);
}

#[test]
fn initializer_shadowing_and_instance_field_precedence() {
    let calls = calls_full(&[(
        "svc.js",
        r#"
class Repo { save() {} }
class Other { save() {} }
class Base { repo = new Repo(); }
class Child extends Base {
    get repo() { return new Other(); }
    run() { this.repo.save(); }
}
class Parameter {
    constructor(Repo) { this.repo = new Repo(); }
    run() { this.repo.save(); }
}
class Local {
    constructor() { const Repo = Other; this.repo = new Repo(); }
    run() { this.repo.save(); }
}
class Unrelated {
    constructor() { { const Repo = Other; } this.repo = new Repo(); }
    run() { this.repo.save(); }
}
"#,
    )]);
    assert_calls(&calls, "Child.run", &["Repo.save"]);
    assert_calls(&calls, "Parameter.run", &[]);
    assert_calls(&calls, "Local.run", &["Other.save"]);
    assert_calls(&calls, "Unrelated.run", &["Repo.save"]);
}

#[test]
fn subclass_accessors_intercept_base_assignments() {
    let calls = calls_full(&[(
        "svc.js",
        r#"
class Repo { save() {} }
class Other { save() {} }
class Base { constructor() { this.repo = new Repo(); } }
class Child extends Base {
    set repo(value) {}
    get repo() { return new Other(); }
    run() { this.repo.save(); }
}
class Direct extends Base { run() { this.repo.save(); } }
"#,
    )]);
    assert_calls(&calls, "Child.run", &["Other.save"]);
    assert_calls(&calls, "Direct.run", &["Repo.save"]);
}

#[test]
fn classes_in_outer_scopes_are_visible_at_initialization() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
namespace App {
    export class Repo { save() {} }
    export class Svc { repo = new Repo(); run() { this.repo.save(); } }
}
function wrap() {
    class Store { load() {} }
    class Client { store = new Store(); run() { this.store.load(); } }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &["Repo.save"]);
    assert_calls(&calls, "Client.run", &["Store.load"]);
}

#[test]
fn enclosing_parameters_and_locals_shadow_outer_classes() {
    let calls = calls_full(&[(
        "svc.js",
        r#"
class Repo { save() {} }
class Other { save() {} }
function wrap(Repo) {
    class Param { repo = new Repo(); run() { this.repo.save(); } }
    return new Param();
}
function factory() {
    const Repo = Other;
    class Local { repo = new Repo(); run() { this.repo.save(); } }
    return new Local();
}
class Outer { repo = new Repo(); run() { this.repo.save(); } }
"#,
    )]);
    assert_calls(&calls, "Param.run", &[]);
    assert_calls(&calls, "Local.run", &["Other.save"]);
    assert_calls(&calls, "Outer.run", &["Repo.save"]);
}

#[test]
fn this_alias_keeps_its_owner_and_obeys_lexical_shadowing() {
    let calls = calls_full(&[(
        "alias.ts",
        r#"
class Repo { save() {} }
class Other { save() {} }
class Svc {
    repo: Repo;
    run() { const that = this; that.repo.save(); }
    shadow() { const that = this; { const that = other; that.repo.save(); } }
    before() { that.repo.save(); const that = this; }
}
class Second {
    repo: Other;
    run() { const self = this; self.repo.save(); }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &["Repo.save"]);
    assert_calls(&calls, "Svc.shadow", &[]);
    assert_calls(&calls, "Svc.before", &[]);
    assert_calls(&calls, "Second.run", &["Other.save"]);
}

#[test]
fn alias_writes_closures_and_class_qualified_static_calls() {
    let calls = calls_full(&[(
        "svc.js",
        r#"
class A { save() {} }
class B { save() {} }
class Svc {
    constructor() {
        this.repo = new A();
        const that = this;
        that.repo = new B();
        that.other = new A();
    }
    static other = new B();
    run() { this.repo.save(); }
    closure() { const that = this; return function() { that.other.save(); }; }
    static viaAlias() { const that = this; that.other.save(); }
    static viaName() { Svc.other.save(); }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &[]);
    assert_calls(&calls, "Svc.closure", &["A.save"]);
    assert_calls(&calls, "Svc.viaAlias", &["B.save"]);
    assert_calls(&calls, "Svc.viaName", &["B.save"]);
    let static_only = calls_full(&[(
        "static.ts",
        r#"
class Repo { save() {} }
class Svc {
    static repo: Repo = new Repo();
    static run() { Svc.repo.save(); }
    static shadow(Svc: any) { Svc.repo.save(); }
}
"#,
    )]);
    assert_calls(&static_only, "Svc.run", &["Repo.save"]);
    assert_calls(&static_only, "Svc.shadow", &[]);
}
