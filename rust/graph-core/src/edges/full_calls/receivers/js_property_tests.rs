//! Regression tests for TypeScript and JavaScript properties named like
//! classes. A property whose name matches a class must resolve `this.<Prop>`
//! calls through the property's type without capturing bare calls on the
//! class, while local variables and parameters named like a class shadow the
//! class in their own scope.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

fn infer_language(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("ts" | "tsx" | "mts" | "cts") => "TypeScript",
        Some("js" | "jsx" | "mjs" | "cjs") => "JavaScript",
        Some("vue") => "Vue",
        Some("svelte") => "Svelte",
        Some("astro") => "Astro",
        other => panic!("unexpected test file extension: {other:?} ({path})"),
    }
}

/// Resolve `CALLS` edges for `sources` under `full` (`true` = full profile,
/// `false` = fast profile), returning both per-caller target sets and the
/// deduplicated `(from, to, resolution)` list.
fn resolve_calls(
    sources: &[(&str, &str)],
    full: bool,
) -> (
    BTreeMap<String, BTreeSet<String>>,
    Vec<(String, String, String)>,
) {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: infer_language(path).into(),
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
    let mut seen = HashSet::new();
    let mut by_caller: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut detailed = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" && seen.insert(crate::edge_key(&r)) {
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
            by_caller
                .entry(from.clone())
                .or_default()
                .insert(to.clone());
            detailed.push((from, to, r.resolution));
        }
    });
    (by_caller, detailed)
}

fn calls_full(sources: &[(&str, &str)]) -> BTreeMap<String, BTreeSet<String>> {
    resolve_calls(sources, true).0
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
fn typescript_inherited_sibling_unimported_optional_and_negative_receivers() {
    let calls = calls_full(&[
        ("room.ts", TS_ROOM),
        (
            "base.ts",
            r#"
import { GameRoom } from './room';

export class Base {
    protected Host: GameRoom;
}
"#,
        ),
        (
            "sub.ts",
            r#"
import { Host } from './room';
import { Base } from './base';

class Sub extends Base {
    disconnect() {
        this.Host.endGame();
    }

    direct() {
        Host.endGame();
    }
}
"#,
        ),
        (
            "svc.ts",
            r#"
import { GameRoom, Host } from './room';

class Svc {
    constructor(private Host: GameRoom) {}

    disconnect() {
        this.Host.endGame();
    }

    direct() {
        Host.endGame();
    }

    optThis() {
        this?.Host.endGame();
    }

    dynamicThis() {
        (function () {
            this.Host.endGame();
        })();
    }

    arrowThis() {
        (() => {
            this.Host.endGame();
        })();
    }

    chainedUntyped(other: any) {
        other.Host.endGame();
    }
}

class Other {
    direct() {
        Host.endGame();
    }

    missingProp() {
        this.Host.endGame();
    }
}

class AnyHostProp {
    constructor(private Host: any) {}

    disconnect() {
        this.Host.endGame();
    }

    direct() {
        Host.endGame();
    }
}

function topDirect() {
    Host.endGame();
}
"#,
        ),
        (
            "unimported_host.ts",
            r#"
import { GameRoom } from './room';

class OnlyRoom {
    constructor(private Host: GameRoom) {}

    disconnect() {
        this.Host.endGame();
    }
}

class OnlyRoomAny {
    constructor(private Host: any) {}

    disconnect() {
        this.Host.endGame();
    }
}
"#,
        ),
    ]);

    assert_calls(&calls, "Sub.disconnect", &["GameRoom.endGame"]);
    assert_calls(&calls, "Sub.direct", &["Host.endGame"]);

    assert_calls(&calls, "Svc.disconnect", &["GameRoom.endGame"]);
    assert_calls(&calls, "Svc.direct", &["Host.endGame"]);
    assert_calls(&calls, "Svc.optThis", &["GameRoom.endGame"]);
    assert_calls(&calls, "Svc.dynamicThis", &[]);
    assert_calls(&calls, "Svc.arrowThis", &["GameRoom.endGame"]);
    assert_calls(&calls, "Svc.chainedUntyped", &[]);

    assert_calls(&calls, "Other.direct", &["Host.endGame"]);
    assert_calls(&calls, "Other.missingProp", &[]);
    assert_calls(&calls, "topDirect", &["Host.endGame"]);

    assert_calls(&calls, "AnyHostProp.disconnect", &[]);
    assert_calls(&calls, "AnyHostProp.direct", &["Host.endGame"]);

    assert_calls(&calls, "OnlyRoom.disconnect", &["GameRoom.endGame"]);
    assert_calls(&calls, "OnlyRoomAny.disconnect", &[]);
}

#[test]
fn typescript_local_parameter_shadowing_and_getters() {
    let calls = calls_full(&[
        ("room.ts", TS_ROOM),
        (
            "shadow.ts",
            r#"
import { GameRoom, Host } from './room';

class Shadows {
    localNew() {
        const Host = new GameRoom();
        Host.endGame();
    }

    localAnnotated(source: any) {
        const Host: GameRoom = source;
        Host.endGame();
    }

    paramShadow(Host: GameRoom) {
        Host.endGame();
    }

    paramAny(Host: any) {
        Host.endGame();
    }

    localAny(x: any) {
        const Host: any = x;
        Host.endGame();
    }

    localUntyped(x: any) {
        const Host = x;
        Host.endGame();
    }

    control() {
        Host.endGame();
    }
}

class TypedGetterSvc {
    private host: GameRoom;

    get Host(): GameRoom {
        return this.host;
    }

    disconnect() {
        this.Host.endGame();
    }

    direct() {
        Host.endGame();
    }
}

class InferredGetterSvc {
    get Host() {
        return new GameRoom();
    }

    disconnect() {
        this.Host.endGame();
    }

    direct() {
        Host.endGame();
    }
}
"#,
        ),
    ]);

    assert_calls(&calls, "Shadows.localNew", &["GameRoom.endGame"]);
    assert_calls(&calls, "Shadows.localAnnotated", &["GameRoom.endGame"]);
    assert_calls(&calls, "Shadows.paramShadow", &["GameRoom.endGame"]);
    assert_calls(&calls, "Shadows.paramAny", &[]);
    assert_calls(&calls, "Shadows.localAny", &[]);
    assert_calls(&calls, "Shadows.localUntyped", &[]);
    assert_calls(&calls, "Shadows.control", &["Host.endGame"]);

    assert_calls(&calls, "TypedGetterSvc.disconnect", &["GameRoom.endGame"]);
    assert_calls(&calls, "TypedGetterSvc.direct", &["Host.endGame"]);
    assert_calls(
        &calls,
        "InferredGetterSvc.disconnect",
        &["GameRoom.endGame"],
    );
    assert_calls(&calls, "InferredGetterSvc.direct", &["Host.endGame"]);
}

#[test]
fn tsx_property_named_like_class_and_shadowing() {
    let calls = calls_full(&[
        ("room.ts", TS_ROOM),
        (
            "svc.tsx",
            r#"
import { GameRoom, Host } from './room';

class CtorPropView {
    constructor(private Host: GameRoom, private Any: any) {}

    direct() {
        Host.endGame();
    }

    disconnect() {
        this.Host.endGame();
    }

    anyCall() {
        this.Any.endGame();
    }

    paramShadow(Host: GameRoom) {
        Host.endGame();
    }

    localShadow() {
        const Host = new GameRoom();
        Host.endGame();
    }

    paramAny(Host: any) {
        Host.endGame();
    }

    localAny(x: any) {
        const Host: any = x;
        Host.endGame();
    }

    render() {
        return <div />;
    }
}

class FieldView {
    Host: GameRoom;

    direct() {
        Host.endGame();
    }

    disconnect() {
        this.Host.endGame();
    }

    render() {
        return <span />;
    }
}

class GetterView {
    private host: GameRoom;

    get Host(): GameRoom {
        return this.host;
    }

    direct() {
        Host.endGame();
    }

    disconnect() {
        this.Host.endGame();
    }

    render() {
        return <section />;
    }
}

class AnyHostView {
    constructor(private Host: any) {}

    direct() {
        Host.endGame();
    }

    disconnect() {
        this.Host.endGame();
    }

    render() {
        return <p />;
    }
}
"#,
        ),
    ]);

    assert_calls(&calls, "CtorPropView.direct", &["Host.endGame"]);
    assert_calls(&calls, "CtorPropView.disconnect", &["GameRoom.endGame"]);
    assert_calls(&calls, "CtorPropView.anyCall", &[]);
    assert_calls(&calls, "CtorPropView.paramShadow", &["GameRoom.endGame"]);
    assert_calls(&calls, "CtorPropView.localShadow", &["GameRoom.endGame"]);
    assert_calls(&calls, "CtorPropView.paramAny", &[]);
    assert_calls(&calls, "CtorPropView.localAny", &[]);

    assert_calls(&calls, "FieldView.direct", &["Host.endGame"]);
    assert_calls(&calls, "FieldView.disconnect", &["GameRoom.endGame"]);

    assert_calls(&calls, "GetterView.direct", &["Host.endGame"]);
    assert_calls(&calls, "GetterView.disconnect", &["GameRoom.endGame"]);

    assert_calls(&calls, "AnyHostView.direct", &["Host.endGame"]);
    assert_calls(&calls, "AnyHostView.disconnect", &[]);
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
fn javascript_fields_getters_shadowing_and_negative_cases() {
    let calls = calls_full(&[
        (
            "repo.js",
            r#"
export class Repo {
    static save() {}
    static staticSave() {}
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
            "shapes.js",
            r#"
import { Repo } from './repo.js';
import { OtherRepo } from './other.js';

class FieldClass {
    Repo = new OtherRepo();

    go() {
        this.Repo.save();
    }

    st() {
        Repo.save();
    }
}

class GetterClass {
    get Repo() {
        return new OtherRepo();
    }

    go() {
        this.Repo.save();
    }

    st() {
        Repo.save();
    }
}

class ShadowClass {
    localShadow() {
        const Repo = new OtherRepo();
        Repo.save();
    }

    localUnknown() {
        const Repo = getSomething();
        Repo.save();
    }

    paramShadow(Repo) {
        Repo.save();
    }

    control() {
        Repo.save();
    }
}

function fnParamShadow(Repo) {
    Repo.save();
}

function fnControl() {
    Repo.save();
}

class UnknownProps {
    constructor() {
        this.Unknown = getSomething();
        this.Repo = getSomething();
    }

    useUnknown() {
        this.Unknown.save();
    }

    useRepo() {
        this.Repo.save();
    }

    st() {
        Repo.staticSave();
    }
}

class Conflicting {
    constructor() {
        this.Repo = new Repo();
    }

    swap() {
        this.Repo = new OtherRepo();
    }

    go() {
        this.Repo.save();
    }

    st() {
        Repo.save();
    }
}

class NestedFunctionNoPollute {
    setup() {
        (function () {
            this.Repo = new OtherRepo();
        })();
    }

    go() {
        this.Repo.save();
    }

    st() {
        Repo.save();
    }
}

class NestedFunctionPreservesRealProp {
    constructor() {
        this.Repo = new OtherRepo();
    }

    setup() {
        (function () {
            this.Repo = new Repo();
        })();
    }

    go() {
        this.Repo.save();
    }

    dynamicThis() {
        (function () {
            this.Repo.save();
        })();
    }
}
"#,
        ),
    ]);

    assert_calls(&calls, "FieldClass.go", &["OtherRepo.save"]);
    assert_calls(&calls, "FieldClass.st", &["Repo.save"]);

    assert_calls(&calls, "GetterClass.go", &["OtherRepo.save"]);
    assert_calls(&calls, "GetterClass.st", &["Repo.save"]);

    assert_calls(&calls, "ShadowClass.localShadow", &["OtherRepo.save"]);
    assert_calls(&calls, "ShadowClass.localUnknown", &[]);
    assert_calls(&calls, "ShadowClass.paramShadow", &[]);
    assert_calls(&calls, "ShadowClass.control", &["Repo.save"]);
    assert_calls(&calls, "fnParamShadow", &[]);
    assert_calls(&calls, "fnControl", &["Repo.save"]);

    assert_calls(&calls, "UnknownProps.useUnknown", &[]);
    assert_calls(&calls, "UnknownProps.useRepo", &[]);
    assert_calls(&calls, "UnknownProps.st", &["Repo.staticSave"]);

    assert_calls(&calls, "Conflicting.go", &[]);
    assert_calls(&calls, "Conflicting.st", &["Repo.save"]);

    assert_calls(&calls, "NestedFunctionNoPollute.go", &[]);
    assert_calls(&calls, "NestedFunctionNoPollute.st", &["Repo.save"]);

    assert_calls(
        &calls,
        "NestedFunctionPreservesRealProp.go",
        &["OtherRepo.save"],
    );
    assert_calls(&calls, "NestedFunctionPreservesRealProp.dynamicThis", &[]);
}

#[test]
fn mjs_property_named_like_class_and_shadowing() {
    let calls = calls_full(&[
        (
            "repo.mjs",
            r#"
export class Repo {
    static save() {}
    static staticSave() {}
}
"#,
        ),
        (
            "other.mjs",
            r#"
export class OtherRepo {
    save() {}
}
"#,
        ),
        (
            "u.mjs",
            r#"
import { Repo } from './repo.mjs';
import { OtherRepo } from './other.mjs';

class U {
    constructor() {
        this.Repo = new OtherRepo();
        this.repo = new OtherRepo();
        Repo.save();
    }

    go() {
        this.Repo.save();
    }

    st() {
        Repo.save();
    }

    st2() {
        Repo.staticSave();
    }

    lower() {
        this.repo.save();
    }
}

class FieldMjs {
    Repo = new OtherRepo();
    go() { this.Repo.save(); }
    st() { Repo.save(); }
}

class GetterMjs {
    get Repo() { return new OtherRepo(); }
    go() { this.Repo.save(); }
    st() { Repo.save(); }
}

class ShadowMjs {
    localShadow() {
        const Repo = new OtherRepo();
        Repo.save();
    }

    paramShadow(Repo) {
        Repo.save();
    }
}

class NegativeMjs {
    constructor() {
        this.Repo = getSomething();
    }

    go() {
        this.Repo.save();
    }

    st() {
        Repo.save();
    }
}

class ConflictingMjs {
    constructor() {
        this.Repo = new Repo();
    }

    swap() {
        this.Repo = new OtherRepo();
    }

    go() {
        this.Repo.save();
    }
}

function topParam(Repo) {
    Repo.save();
}
"#,
        ),
    ]);

    assert_calls(&calls, "U.constructor", &["Repo.save"]);
    assert_calls(&calls, "U.go", &["OtherRepo.save"]);
    assert_calls(&calls, "U.st", &["Repo.save"]);
    assert_calls(&calls, "U.st2", &["Repo.staticSave"]);
    assert_calls(&calls, "U.lower", &["OtherRepo.save"]);

    assert_calls(&calls, "FieldMjs.go", &["OtherRepo.save"]);
    assert_calls(&calls, "FieldMjs.st", &["Repo.save"]);

    assert_calls(&calls, "GetterMjs.go", &["OtherRepo.save"]);
    assert_calls(&calls, "GetterMjs.st", &["Repo.save"]);

    assert_calls(&calls, "ShadowMjs.localShadow", &["OtherRepo.save"]);
    assert_calls(&calls, "ShadowMjs.paramShadow", &[]);

    assert_calls(&calls, "NegativeMjs.go", &[]);
    assert_calls(&calls, "NegativeMjs.st", &["Repo.save"]);

    assert_calls(&calls, "ConflictingMjs.go", &[]);
    assert_calls(&calls, "topParam", &[]);
}

#[test]
fn fast_profile_omits_inferred_property_calls_while_full_resolves_them() {
    let ts_sources = [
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
}
"#,
        ),
    ];

    let (ts_fast, ts_fast_edges) = resolve_calls(&ts_sources, false);
    assert!(
        !ts_fast_edges.iter().any(|(_, _, r)| r == "type_inferred"),
        "fast TS profile emitted inferred edges: {ts_fast_edges:?}"
    );
    assert_calls(&ts_fast, "Svc.disconnect", &[]);
    assert_calls(&ts_fast, "Svc.lower", &[]);
    assert_calls(&ts_fast, "Svc.anyCall", &[]);

    let (ts_full, _) = resolve_calls(&ts_sources, true);
    assert_calls(&ts_full, "Svc.direct", &["Host.endGame"]);
    assert_calls(&ts_full, "Svc.disconnect", &["GameRoom.endGame"]);
    assert_calls(&ts_full, "Svc.lower", &["GameRoom.endGame"]);
    assert_calls(&ts_full, "Svc.anyCall", &[]);

    let js_sources = [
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
        this.repo = new OtherRepo();
    }

    go() {
        this.Repo.save();
    }

    st() {
        Repo.save();
    }

    lower() {
        this.repo.save();
    }
}
"#,
        ),
    ];

    let (js_fast, js_fast_edges) = resolve_calls(&js_sources, false);
    assert!(
        !js_fast_edges.iter().any(|(_, _, r)| r == "type_inferred"),
        "fast JS profile emitted inferred edges: {js_fast_edges:?}"
    );
    assert_calls(&js_fast, "U.go", &[]);
    assert_calls(&js_fast, "U.lower", &[]);

    let (js_full, _) = resolve_calls(&js_sources, true);
    assert_calls(&js_full, "U.go", &["OtherRepo.save"]);
    assert_calls(&js_full, "U.st", &["Repo.save"]);
    assert_calls(&js_full, "U.lower", &["OtherRepo.save"]);
}

#[test]
fn same_file_unimported_cjs_chained_this_and_unknown_reassignment_negatives() {
    // Same-file and unimported classes shadowed by untyped/any/object locals.
    let ts_shadow_calls = calls_full(&[
        (
            "cache.ts",
            r#"
export class Cache {
    static create() {}
}
"#,
        ),
        (
            "same_file.ts",
            r#"
class Host {
    static endGame() {}
}

class Svc {
    endGame() {}
    localAny(x: any) {
        const Host: any = x;
        Host.endGame();
    }
    localUntyped(x: any) {
        const Host = x;
        Host.endGame();
    }
    localObj() {
        const Host = { endGame() {} };
        Host.endGame();
    }
    blockScoped(x: any) {
        {
            const Host = x;
            Host.endGame();
        }
        Host.endGame();
    }
    paramAnySelf(Host: any) {
        Host.endGame();
    }
    localAnySelf(x: any) {
        const Host: any = x;
        Host.endGame();
    }
}

export function unimportedLocalShadow(x: any) {
    const Cache = x;
    Cache.create();
}

export function unimportedLocalAny(x: any) {
    const Cache: any = x;
    Cache.create();
}
"#,
        ),
    ]);

    assert_calls(&ts_shadow_calls, "Svc.localAny", &[]);
    assert_calls(&ts_shadow_calls, "Svc.localUntyped", &[]);
    assert_calls(&ts_shadow_calls, "Svc.localObj", &[]);
    assert_calls(&ts_shadow_calls, "Svc.blockScoped", &["Host.endGame"]);
    assert_calls(&ts_shadow_calls, "Svc.paramAnySelf", &[]);
    assert_calls(&ts_shadow_calls, "Svc.localAnySelf", &[]);
    assert_calls(&ts_shadow_calls, "unimportedLocalShadow", &[]);
    assert_calls(&ts_shadow_calls, "unimportedLocalAny", &[]);

    // Same-file JS local shadowing.
    let js_same_file = calls_full(&[(
        "same.js",
        r#"
class Repo {
    static save() {}
}

class Svc {
    localUnknown() {
        const Repo = getSomething();
        Repo.save();
    }
    localObj() {
        const Repo = { save() {} };
        Repo.save();
    }
    control() {
        Repo.save();
    }
}
"#,
    )]);
    assert_calls(&js_same_file, "Svc.localUnknown", &[]);
    assert_calls(&js_same_file, "Svc.localObj", &[]);
    assert_calls(&js_same_file, "Svc.control", &["Repo.save"]);

    // Destructured CommonJS require shadowed by a parameter or local.
    let cjs_calls = calls_full(&[
        (
            "repo.cjs",
            r#"
class Repo {
    save() {}
    static staticSave() {}
}
module.exports = { Repo };
"#,
        ),
        (
            "svc.cjs",
            r#"
const { Repo } = require('./repo.cjs');

class Svc {
    shadowParam(Repo) {
        Repo.staticSave();
    }
    shadowLocal(x) {
        const Repo = x;
        Repo.staticSave();
    }
    control() {
        Repo.staticSave();
    }
}
"#,
        ),
    ]);
    assert_calls(&cjs_calls, "Svc.shadowParam", &[]);
    assert_calls(&cjs_calls, "Svc.shadowLocal", &[]);
    assert_calls(&cjs_calls, "Svc.control", &["Repo.staticSave"]);

    // Chained `.this.Host.endGame()` must not be classified as enclosing `this.Host`.
    // Reassigning `this.Host` to an unknown/any/object-literal value invalidates inferred type.
    // Shadowed `import * as Room` must not resolve to module exports.
    let edge_calls = calls_full(&[
        (
            "room.ts",
            r#"
export class GameRoom {
    endGame() {}
}
export function stop() {}
"#,
        ),
        (
            "edge.ts",
            r#"
import { GameRoom } from './room';
import * as Room from './room';

class ChainedThis {
    constructor(private Host: GameRoom) {}
    fooThis(foo: any) {
        foo.this.Host.endGame();
    }
    control() {
        this.Host.endGame();
    }
}

class ReassignedUnknown {
    constructor(x: any) {
        this.Host = new GameRoom();
        this.Host = x;
    }
    go() {
        this.Host.endGame();
    }
}

class AssignNewAndObjLiteral {
    constructor() {
        this.Host = new GameRoom();
    }
    mock() {
        this.Host = { endGame() {} };
    }
    go() {
        this.Host.endGame();
    }
}

export function nsParamShadow(Room: any) {
    Room.stop();
}

export function nsLocalShadow(x: any) {
    const Room = x;
    Room.stop();
}

export function nsControl() {
    Room.stop();
}
"#,
        ),
    ]);
    assert_calls(&edge_calls, "ChainedThis.fooThis", &[]);
    assert_calls(&edge_calls, "ChainedThis.control", &["GameRoom.endGame"]);
    assert_calls(&edge_calls, "ReassignedUnknown.go", &[]);
    assert_calls(&edge_calls, "AssignNewAndObjLiteral.go", &[]);
    assert_calls(&edge_calls, "nsParamShadow", &[]);
    assert_calls(&edge_calls, "nsLocalShadow", &[]);
    assert_calls(&edge_calls, "nsControl", &["stop"]);
}

#[test]
fn ast_scoped_destructuring_locals_qualified_roots_and_binding_forms() {
    let calls = calls_full(&[
        ("room.ts", TS_ROOM),
        (
            "scopes.ts",
            r#"
import { GameRoom, Host } from './room';
import * as ns from './room';

class Other {}

class DestructureSvc {
    constructor(private Host: GameRoom, private other: any) {}
    getUnknown(): any {
        return {};
    }
    destructDirect() {
        const { Host } = this;
        Host.endGame();
    }
    destructOther() {
        const { Host } = this.other;
        Host.endGame();
    }
    destructCall() {
        const { Host } = this.getUnknown();
        Host.endGame();
    }
    destructOpt() {
        const { Host } = this?.other;
        Host.endGame();
    }
    destructDynamicThis() {
        (function () {
            const { Host } = this;
            Host.endGame();
        })();
    }
    destructBeforeBlock() {
        Host.endGame();
        {
            const { Host } = this;
            console.log(Host);
        }
    }
}

class ShadowedAssignBlock {
    Host;
    constructor(r: GameRoom) {
        {
            const r: any = {};
            this.Host = r;
        }
    }
    go() {
        this.Host.endGame();
    }
}

class ShadowedAssignArrow {
    Host;
    constructor(r: GameRoom) {
        const f = (r: any) => {
            this.Host = r;
        };
        f(null);
    }
    go() {
        this.Host.endGame();
    }
}

class ShadowedAssignSibling {
    Host;
    init(x: any) {
        {
            const r = new GameRoom();
            console.log(r);
        }
        const r = x;
        this.Host = r;
    }
    go() {
        this.Host.endGame();
    }
}

class QualifiedAndBlockShadow {
    nsControl() {
        ns.Host.endGame();
    }
    nsParamShadow(ns: any) {
        ns.Host.endGame();
    }
    nsLocalShadow(x: any) {
        const ns = x;
        ns.Host.endGame();
    }
    otherParam(Other: any) {
        Other.Host.endGame();
    }
    otherLocal(x: any) {
        const Other = x;
        Other.Host.endGame();
    }
    otherClassChain() {
        Other.Host.endGame();
    }
    paramShadowedByAny(Host: GameRoom, x: any) {
        {
            const Host: any = x;
            Host.endGame();
        }
    }
    localShadowedByAny(x: any) {
        const Host = new GameRoom();
        {
            const Host: any = x;
            Host.endGame();
        }
    }
    outerBareInnerTyped() {
        Host.endGame();
        {
            const Host = new GameRoom();
            console.log(Host);
        }
    }
}
"#,
        ),
        (
            "same_file_forms.ts",
            r#"
class Host {
    static endGame() {}
}

class Forms {
    arrayDestruct(arr: any) {
        const [Host] = arr;
        Host.endGame();
    }
    commaDecl(x: any) {
        const a = 1, Host = x;
        Host.endGame();
    }
    objDefaultDestruct(x: any) {
        const { a = {}, Host } = x;
        Host.endGame();
    }
    catchBinding() {
        try {
        } catch (Host) {
            Host.endGame();
        }
    }
    arrowParam() {
        const g = (Host: any) => {
            Host.endGame();
        };
        g(null);
    }
    nestedFn() {
        function Host() {}
        Host.endGame();
    }
    control() {
        Host.endGame();
    }
}
"#,
        ),
    ]);

    assert_calls(
        &calls,
        "DestructureSvc.destructDirect",
        &["GameRoom.endGame"],
    );
    assert_calls(&calls, "DestructureSvc.destructOther", &[]);
    assert_calls(
        &calls,
        "DestructureSvc.destructCall",
        &["DestructureSvc.getUnknown"],
    );
    assert_calls(&calls, "DestructureSvc.destructOpt", &[]);
    assert_calls(&calls, "DestructureSvc.destructDynamicThis", &[]);
    assert_calls(
        &calls,
        "DestructureSvc.destructBeforeBlock",
        &["Host.endGame"],
    );

    assert_calls(&calls, "ShadowedAssignBlock.go", &[]);
    assert_calls(&calls, "ShadowedAssignArrow.go", &[]);
    assert_calls(&calls, "ShadowedAssignSibling.go", &[]);

    assert_calls(
        &calls,
        "QualifiedAndBlockShadow.nsControl",
        &["Host.endGame"],
    );
    assert_calls(&calls, "QualifiedAndBlockShadow.nsParamShadow", &[]);
    assert_calls(&calls, "QualifiedAndBlockShadow.nsLocalShadow", &[]);
    assert_calls(&calls, "QualifiedAndBlockShadow.otherParam", &[]);
    assert_calls(&calls, "QualifiedAndBlockShadow.otherLocal", &[]);
    assert_calls(&calls, "QualifiedAndBlockShadow.otherClassChain", &[]);
    assert_calls(&calls, "QualifiedAndBlockShadow.paramShadowedByAny", &[]);
    assert_calls(&calls, "QualifiedAndBlockShadow.localShadowedByAny", &[]);
    assert_calls(
        &calls,
        "QualifiedAndBlockShadow.outerBareInnerTyped",
        &["Host.endGame"],
    );

    assert_calls(&calls, "Forms.arrayDestruct", &[]);
    assert_calls(&calls, "Forms.commaDecl", &[]);
    assert_calls(&calls, "Forms.objDefaultDestruct", &[]);
    assert_calls(&calls, "Forms.catchBinding", &[]);
    assert_calls(&calls, "Forms.arrowParam", &[]);
    assert_calls(&calls, "Forms.nestedFn", &[]);
    assert_calls(&calls, "Forms.control", &["Host.endGame"]);
}

#[test]
fn typescript_optional_and_non_null_property_calls() {
    let calls = calls_full(&[
        ("room.ts", TS_ROOM),
        (
            "svc.ts",
            r#"
import { GameRoom, Host } from './room';

class Svc {
    constructor(private Host: GameRoom) {}

    opt() {
        this.Host?.endGame();
    }

    bang() {
        this.Host!.endGame();
    }

    plain() {
        this.Host.endGame();
    }

    direct() {
        Host.endGame();
    }
}
"#,
        ),
    ]);

    assert_calls(&calls, "Svc.opt", &["GameRoom.endGame"]);
    assert_calls(&calls, "Svc.bang", &["GameRoom.endGame"]);
    assert_calls(&calls, "Svc.plain", &["GameRoom.endGame"]);
    assert_calls(&calls, "Svc.direct", &["Host.endGame"]);
}

#[test]
fn typescript_import_alias_property_and_inherited_receivers() {
    let calls = calls_full(&[
        ("room.ts", TS_ROOM),
        (
            "same.ts",
            r#"
import { GameRoom as Room, Host } from './room';

class Same {
    constructor(private Host: Room) {}

    disconnect() {
        this.Host.endGame();
    }

    local(room: Room) {
        room.endGame();
    }

    direct() {
        Host.endGame();
    }
}
"#,
        ),
        (
            "base.ts",
            r#"
import { GameRoom as Room } from './room';

export class Base {
    protected Host: Room;
}
"#,
        ),
        (
            "sub.ts",
            r#"
import { Host } from './room';
import { Base } from './base';

class Sub extends Base {
    disconnect() {
        this.Host.endGame();
    }

    direct() {
        Host.endGame();
    }
}
"#,
        ),
        (
            "base2.ts",
            r#"
import { GameRoom as Room } from './room';

export class Base2 {
    protected Host: Room;
}

class Sub2 extends Base2 {
    disconnect() {
        this.Host.endGame();
    }
}
"#,
        ),
    ]);

    assert_calls(&calls, "Same.disconnect", &["GameRoom.endGame"]);
    assert_calls(&calls, "Same.local", &["GameRoom.endGame"]);
    assert_calls(&calls, "Same.direct", &["Host.endGame"]);
    assert_calls(&calls, "Sub.disconnect", &["GameRoom.endGame"]);
    assert_calls(&calls, "Sub.direct", &["Host.endGame"]);
    assert_calls(&calls, "Sub2.disconnect", &["GameRoom.endGame"]);
}

#[test]
fn typescript_union_property_calls_reach_each_member() {
    let calls = calls_full(&[
        (
            "room.ts",
            r#"
export class GameRoom {
    endGame() {}
}
export class OtherRoom {
    endGame() {}
}
export class Host {
    static endGame() {}
}
"#,
        ),
        (
            "svc.ts",
            r#"
import { GameRoom, OtherRoom, Host } from './room';

class Svc {
    constructor(private Host: GameRoom | OtherRoom) {}

    disconnect() {
        this.Host.endGame();
    }

    direct() {
        Host.endGame();
    }
}

class Nullable {
    constructor(private Host: GameRoom | null) {}

    disconnect() {
        this.Host.endGame();
    }
}
"#,
        ),
    ]);

    assert_calls(
        &calls,
        "Svc.disconnect",
        &["GameRoom.endGame", "OtherRoom.endGame"],
    );
    assert_calls(&calls, "Svc.direct", &["Host.endGame"]);
    assert_calls(&calls, "Nullable.disconnect", &["GameRoom.endGame"]);
}

#[test]
fn static_later_assignment_await_and_component_script_receivers() {
    let calls = calls_full(&[
        (
            "repo.ts",
            r#"
export class Repo {
    save() {}
}
export async function makeRepo(): Promise<Repo> {
    return new Repo();
}
"#,
        ),
        (
            "svc.ts",
            r#"
import { Repo } from './repo';

class Svc {
    static repo: Repo = new Repo();
    static run() {
        this.repo.save();
    }

    instance() {
        this.repo.save();
    }
}

function laterAssign() {
    let repo;
    repo = new Repo();
    repo.save();
}

async function makeRepo(): Promise<Repo> {
    return new Repo();
}

async function awaitedFactory() {
    const repo = await makeRepo();
    repo.save();
}
"#,
        ),
        (
            "Panel.vue",
            r#"
<script lang="ts">
import { Repo } from './repo';

export default class Panel {
    repo: Repo = new Repo();
    savePanel() {
        this.repo.save();
    }
}
</script>
"#,
        ),
        (
            "Card.svelte",
            r#"
<script lang="ts">
import { Repo } from './repo';

export class Card {
    repo: Repo = new Repo();
    saveCard() {
        this.repo.save();
    }
}
</script>
"#,
        ),
    ]);

    assert_calls(&calls, "Svc.run", &["Repo.save"]);
    assert_calls(&calls, "Svc.instance", &[]);
    assert_calls(&calls, "laterAssign", &["Repo.save"]);
    assert_calls(&calls, "awaitedFactory", &["Repo.save", "makeRepo"]);
    assert_calls(&calls, "Panel.savePanel", &["Repo.save"]);
    assert_calls(&calls, "Card.saveCard", &["Repo.save"]);
}

#[test]
fn vue_spec_shadowed_namespace_hidden_call_is_not_an_imported_edge() {
    // TestVueSpecCoverage/full dropped one record because this shadowed
    // `models.hidden()` is a local object method, not models.ts:hidden.
    let calls = calls_full(&[
        (
            "models.ts",
            r#"
export function hidden() {}
export function useDraft() {}
"#,
        ),
        (
            "namespace.spec.ts",
            r#"
import * as models from './models';

function exercise() {
    models.useDraft();
    {
        const models = { hidden() {} };
        models.hidden();
    }
}
"#,
        ),
        (
            "Panel.vue",
            r#"
<script lang="ts">
import { Repo } from './repo';

export default class Panel {
    repo: Repo = new Repo();
    savePanel() {
        this.repo.save();
    }
}
</script>
"#,
        ),
        (
            "repo.ts",
            r#"
export class Repo {
    save() {}
}
"#,
        ),
    ]);

    assert_calls(&calls, "exercise", &["useDraft"]);
    assert_calls(&calls, "Panel.savePanel", &["Repo.save"]);
}

#[test]
fn typescript_imported_alias_static_call_stays_import_resolved() {
    let (_, detailed) = resolve_calls(
        &[
            (
                "cache.ts",
                r#"
export class Cache {
    static create(): Cache { return new Cache(); }
}
"#,
            ),
            (
                "use.ts",
                r#"
import { Cache } from "./cache";
import { Cache as Store } from "./cache";
export function build(): Cache { return Cache.create(); }
export function aliased(): Cache { return Store.create(); }
"#,
            ),
        ],
        true,
    );
    let build = detailed
        .iter()
        .find(|(from, to, _)| from == "build" && to == "Cache.create")
        .expect("build binds Cache.create");
    assert_eq!(build.2, "type_inferred");
    let aliased = detailed
        .iter()
        .find(|(from, to, _)| from == "aliased" && to == "Cache.create")
        .expect("aliased binds Cache.create");
    assert_eq!(aliased.2, "import_resolved");
}

#[test]
fn local_class_static_call_keeps_class_identity() {
    let calls = calls_full(&[(
        "local.ts",
        r#"
function run() {
    class Repo {
        static save() {}
    }
    Repo.save();
}
"#,
    )]);
    assert_calls(&calls, "run", &["Repo.save"]);
}

#[test]
fn object_method_this_assignment_does_not_poison_class_property() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class OtherRepo {
    reset() {}
}
class Svc {
    repo = new Repo();
    make() {
        return {
            repo: new OtherRepo(),
            reset() {
                this.repo = new OtherRepo();
            },
        };
    }
    save() {
        this.repo.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.save", &["Repo.save"]);
}

#[test]
fn annotated_local_keeps_type_after_assignment_from_parameter() {
    let calls = calls_full(&[(
        "run.ts",
        r#"
class Repo {
    save() {}
}
function run(source: Repo) {
    let repo: Repo;
    repo = source;
    repo.save();
}
"#,
    )]);
    assert_calls(&calls, "run", &["Repo.save"]);
}

#[test]
fn inferred_local_drops_type_after_unknown_reassignment() {
    let calls = calls_full(&[(
        "run.ts",
        r#"
class Repo {
    save() {}
}
function getOther() {}
function run() {
    let repo = new Repo();
    repo = getOther();
    repo.save();
}
"#,
    )]);
    assert_calls(&calls, "run", &["getOther"]);
}

#[test]
fn this_property_alias_keeps_member_call() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class Svc {
    constructor(private repo: Repo) {}
    run() {
        const repo = this.repo;
        repo.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &["Repo.save"]);
}

#[test]
fn union_interface_property_reaches_implementations() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
interface A {
    save(): void;
}
interface B {
    save(): void;
}
class Left implements A {
    save() {}
}
class Right implements B {
    save() {}
}
class Svc {
    repo: A | B;
    run() {
        this.repo.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &["Left.save", "Right.save"]);
}

#[test]
fn long_union_property_type_still_binds_member_call() {
    let union = std::iter::repeat("Repo")
        .take(64)
        .collect::<Vec<_>>()
        .join(" | ");
    let source = format!(
        r#"
class Repo {{
    save() {{}}
}}
class Svc {{
    repo: {union};
    save() {{
        this.repo.save();
    }}
}}
"#
    );
    let calls = calls_full(&[("union.ts", &source)]);
    assert_calls(&calls, "Svc.save", &["Repo.save"]);
}

#[test]
fn js_binding_parse_timeout_is_cached_after_one_attempt() {
    crate::syntax::js_properties::JS_BINDING_PARSE_COUNT.with(|count| count.set(0));
    let mut source = String::from("class Repo { save() {} }\n");
    for i in 0..200 {
        source.push_str(&format!(
            "function f{i}() {{ const repo = new Repo(); repo.save(); }}\n"
        ));
    }
    source.push_str(&"const pad = 1;\n".repeat(4000));
    let files = vec![File {
        id: "file:timeout.ts".into(),
        path: "timeout.ts".into(),
        language: "TypeScript".into(),
        content: source.into(),
        ..Default::default()
    }];
    let mut inv = Inventory {
        files,
        full: true,
        scope_timeout: Some((1, "1µs".into())),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    let failures =
        crate::edges::resolve_masked(&inv, &mut |_| {}, &HashMap::new(), &HashSet::new());
    let binding_timeouts: Vec<_> = failures
        .iter()
        .filter(|d| {
            d.code == "E_PARSE_TIMEOUT"
                && d.file_path == "timeout.ts"
                && d.effect_on_semantic_completeness.contains("binding parse")
        })
        .collect();
    assert_eq!(binding_timeouts.len(), 1, "{failures:?}");
    let parses = crate::syntax::js_properties::JS_BINDING_PARSE_COUNT.with(|count| count.get());
    assert_eq!(
        parses, 1,
        "timed-out binding parse should run once, got {parses}"
    );
}

#[test]
fn object_method_this_alias_does_not_bind_enclosing_class_property() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class Svc {
    repo = new Repo();
    make() {
        return {
            run() {
                const alias = this.repo;
                alias.save();
            },
        };
    }
    save() {
        this.repo.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.save", &["Repo.save"]);
    let object_targets: BTreeSet<&str> = calls
        .iter()
        .filter(|(caller, _)| caller.as_str() != "Svc.save" && caller.as_str() != "Svc.make")
        .flat_map(|(_, targets)| targets.iter().map(String::as_str))
        .collect();
    assert!(
        !object_targets.contains("Repo.save"),
        "object-literal method alias must not bind the enclosing class property; all={calls:?}"
    );
}

#[test]
fn annotated_any_this_property_alias_does_not_bind_member_call() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class Svc {
    constructor(private repo: Repo) {}
    run() {
        const alias: any = this.repo;
        alias.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &[]);
}

#[test]
fn annotated_this_property_alias_uses_declared_type() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class Svc {
    repo;
    run() {
        const alias: Repo = this.repo;
        alias.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &["Repo.save"]);
}

#[test]
fn unannotated_this_property_alias_still_binds_member_call() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class Svc {
    constructor(private repo: Repo) {}
    run() {
        const repo = this.repo;
        repo.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &["Repo.save"]);
}

#[test]
fn declared_assignment_from_this_property_keeps_annotation() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class Svc {
    constructor(private repo: Repo) {}
    run() {
        let alias: any;
        alias = this.repo;
        alias.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.run", &[]);
}

#[test]
fn union_abstract_property_reaches_unique_implementation() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
abstract class Store {
    abstract save(): void;
}
class Repo extends Store {
    save() {}
}
abstract class Archive {
    abstract save(): void;
}
class Disk extends Archive {
    save() {}
}
class Svc {
    repo: Store;
    mixed: Store | Archive;
    single() {
        this.repo.save();
    }
    union() {
        this.mixed.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "Svc.single", &["Store.save", "Repo.save"]);
    assert_calls(
        &calls,
        "Svc.union",
        &["Store.save", "Repo.save", "Archive.save", "Disk.save"],
    );
}

#[test]
fn this_alias_binds_through_scan_locals() {
    let calls = calls_full(&[(
        "job.ts",
        r#"
class Job {
    hit() {}
    run() {
        const that = this;
        that.hit();
    }
}
"#,
    )]);
    assert_calls(&calls, "Job.run", &["Job.hit"]);
}

#[test]
fn annotated_this_alias_binds_enclosing_class() {
    let calls = calls_full(&[(
        "job.ts",
        r#"
class Job {
    hit() {}
    handle = () => {
        const that: this = this;
        that.hit();
    };
}
"#,
    )]);
    assert_calls(&calls, "Job.handle", &["Job.hit"]);
}

#[test]
fn constructor_local_binds_without_this_or_namespace() {
    let calls = calls_full(&[(
        "run.ts",
        r#"
class Repo {
    save() {}
}
function run() {
    const repo = new Repo();
    repo.save();
}
"#,
    )]);
    assert_calls(&calls, "run", &["Repo.save"]);
}

#[test]
fn static_this_alias_binds_static_method() {
    let calls = calls_full(&[(
        "job.ts",
        r#"
class Job {
    static call() {}
    static run() {
        const that = this;
        that.call();
    }
}
"#,
    )]);
    assert_calls(&calls, "Job.run", &["Job.call"]);
}

#[test]
fn assigned_factory_keeps_returned_receiver_confidence() {
    let (_, edges) = resolve_calls(
        &[(
            "widget.ts",
            r#"
class Widget {
    label() {}
}
function makeWidget(): Widget {
    return new Widget();
}
function labelFromAssignedFactory() {
    const widget = makeWidget();
    widget.label();
}
"#,
        )],
        true,
    );
    assert!(
        edges.iter().any(|(from, to, resolution)| {
            from == "labelFromAssignedFactory"
                && to == "Widget.label"
                && resolution == "type_inferred"
        }),
        "assigned factory receiver missing: {edges:?}"
    );
}

#[test]
fn any_or_unknown_union_member_invalidates_property_receiver() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class AnyUnion {
    repo: any | Repo;
    save() {
        this.repo.save();
    }
}
class UnknownUnion {
    repo: unknown | Repo;
    save() {
        this.repo.save();
    }
}
class Nullable {
    repo: Repo | null;
    save() {
        this.repo.save();
    }
}
"#,
    )]);
    assert_calls(&calls, "AnyUnion.save", &[]);
    assert_calls(&calls, "UnknownUnion.save", &[]);
    assert_calls(&calls, "Nullable.save", &["Repo.save"]);
}

#[test]
fn inherited_js_property_uses_declaring_file_imports() {
    let sources = [
        (
            "repo.js",
            r#"
export class Repo {
    save() {}
}
"#,
        ),
        (
            "feature/decoy.js",
            r#"
export class Repo {
    save() {}
}
"#,
        ),
        (
            "feature/base.js",
            r#"
import { Repo } from '../repo.js';

export class Base {
    constructor() {
        this.repo = new Repo();
    }
}
"#,
        ),
        (
            "feature/sub.js",
            r#"
import { Base } from './base.js';

export class Sub extends Base {
    go() {
        this.repo.save();
    }
}
"#,
        ),
    ];
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: infer_language(path).into(),
            content: text.into(),
            ..Default::default()
        })
        .collect();
    let mut inv = Inventory {
        files,
        full: true,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut targets = BTreeSet::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" && r.from_id.contains("Sub.go") {
            targets.insert(r.to_id);
        }
    });
    assert!(
        targets
            .iter()
            .any(|id| id.contains("repo.js") && id.contains("Repo.save")),
        "inherited JS property missed the imported Repo.save: {targets:?}"
    );
    assert!(
        targets.iter().all(|id| !id.contains("decoy.js")),
        "inherited JS property bound the nearer decoy Repo: {targets:?}"
    );
}

#[test]
fn this_self_property_binds_declared_type() {
    let js = calls_full(&[(
        "svc.js",
        r#"
class Repo {
    save() {}
}
class Svc {
    self = new Repo();
    save() {}
    run() {
        this.self.save();
        this.save();
    }
}
"#,
    )]);
    assert_calls(&js, "Svc.run", &["Repo.save", "Svc.save"]);
    let ts = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
class Svc {
    self = new Repo();
    save() {}
    run() {
        this.self.save();
        this.save();
    }
}
"#,
    )]);
    assert_calls(&ts, "Svc.run", &["Repo.save", "Svc.save"]);
}

#[test]
fn nested_closure_before_declaration_keeps_receiver_type() {
    let calls = calls_full(&[(
        "svc.ts",
        r#"
class Repo {
    save() {}
}
function run() {
    const go = () => repo.save();
    const repo = new Repo();
    go();
}
function setup() {
    const go = function () {
        repo.save();
    };
    const repo = new Repo();
    go();
}
function before() {
    repo.save();
    const repo = new Repo();
}
"#,
    )]);
    assert_calls(&calls, "run", &["Repo.save"]);
    assert_calls(&calls, "setup", &["Repo.save"]);
    assert_calls(&calls, "before", &[]);
}

#[test]
fn timed_out_scope_scan_does_not_resolve_shadowed_singleton() {
    let mut user = String::from(
        "import { client } from './api';\nfunction run() { const client = { hit() {} }; client.hit(); }\n",
    );
    user.push_str(&"const pad = 1;\n".repeat(4000));
    let files = vec![
        File {
            id: "file:worker.js".into(),
            path: "worker.js".into(),
            language: "JavaScript".into(),
            content: "export class Worker { hit(){} }".into(),
            ..Default::default()
        },
        File {
            id: "file:api.js".into(),
            path: "api.js".into(),
            language: "JavaScript".into(),
            content: "import {Worker} from './worker';\nexport const client = new Worker();".into(),
            ..Default::default()
        },
        File {
            id: "file:use.js".into(),
            path: "use.js".into(),
            language: "JavaScript".into(),
            content: user.into(),
            ..Default::default()
        },
    ];
    let mut inv = Inventory {
        files,
        full: true,
        scope_timeout: Some((1, "1µs".into())),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    let mut targets = BTreeSet::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" && r.from_id.contains("run") {
            targets.insert(r.to_id);
        }
    });
    assert!(
        targets
            .iter()
            .all(|id| !id.contains("Worker.hit") && !id.contains("worker.js")),
        "timed-out scope scan resolved a shadowed singleton: {targets:?}"
    );
}
