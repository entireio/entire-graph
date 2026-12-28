use crate::model::{File, Inventory};

fn inventory(src: &str, control: bool, full: bool) -> Inventory {
    let mut inv = Inventory {
        key: "local/unit".into(),
        full,
        files: vec![File {
            id: "file:sample".into(),
            path: if control { "Sample.m" } else { "Sample.mm" }.into(),
            language: if control {
                "Objective-C"
            } else {
                "Objective-C++"
            }
            .into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    inv
}

fn symbols(inv: &Inventory) -> Vec<(&str, &str, &str, usize, usize)> {
    inv.files[0]
        .symbols
        .iter()
        .map(|s| {
            (
                s.kind.as_str(),
                s.name.as_str(),
                s.qualified_name.as_str(),
                s.start_line,
                s.end_line,
            )
        })
        .collect()
}

fn calls(inv: &Inventory) -> Vec<String> {
    let name = |id: &str| {
        inv.files
            .iter()
            .flat_map(|f| &f.symbols)
            .find(|s| s.id == id)
            .map_or(id.to_owned(), |s| s.qualified_name.clone())
    };
    let mut out = Vec::new();
    crate::edges::resolve(inv, &mut |r| {
        if r.kind == "CALLS" {
            out.push(format!("{} -> {}", name(&r.from_id), name(&r.to_id)));
        }
    });
    out.sort();
    out
}

// Distinguish same-named targets by resolving the actual destination IDs.
fn target_lines(inv: &Inventory) -> Vec<usize> {
    let mut lines = Vec::new();
    crate::edges::resolve(inv, &mut |r| {
        if r.kind == "CALLS" {
            lines.extend(
                inv.files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .filter(|s| s.id == r.to_id)
                    .map(|s| s.start_line),
            );
        }
    });
    lines.sort_unstable();
    lines
}

#[test]
fn matching_objective_c_source_has_the_same_symbols_and_calls() {
    let src = r#"
static int bump(int x) { return x + 1; }
int after(int x) { return bump(x); }
@interface Counter
- (int)read:(int)x plus:(int)y;
@end
@implementation Counter
- (int)read:(int)x plus:(int)y { return after(x + y); }
- (int)run { return [self read:bump(1) plus:2]; }
@end
"#;
    for full in [false, true] {
        let control = inventory(src, true, full);
        let mixed = inventory(src, false, full);
        assert!(mixed.failures.is_empty(), "{:?}", mixed.failures);
        assert_eq!(symbols(&mixed), symbols(&control));
        assert_eq!(calls(&mixed), calls(&control));
        if full {
            assert_eq!(
                calls(&mixed),
                [
                    "Counter.read:plus: -> after",
                    "Counter.run -> Counter.read:plus:",
                    "Counter.run -> bump",
                    "after -> bump"
                ]
            );
        }
    }
}

#[test]
fn mixed_calls_use_the_declared_receiver_and_survive_cached_declarations() {
    let mut inv = inventory(
        r#"
static int step() { return 3; }
class Dial {
public:
    int value() { return step(); }
};
class Other { public: int value() { return 0; } };
@implementation Display
- (int)show { Dial dial; return dial.value(); }
- (int)step { return [self show]; }
@end
class Reader {
public:
    int read(Display *panel) { return [panel step]; }
};
int use(Reader *reader, Display *panel) { return reader->read(panel); }
"#,
        false,
        true,
    );
    let expected = [
        "Dial.value -> step",
        "Display.show -> Dial.value",
        "Display.step -> Display.show",
        "Reader.read -> Display.step",
        "use -> Reader.read",
    ];
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls(&inv), expected);
    inv.files[0].cached = true;
    inv.files[0].objcpp = None;
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls(&inv), expected);
}

#[test]
fn qualified_cpp_calls_inside_message_arguments_keep_both_edges() {
    let inv = inventory(
        r#"
class Scale { public: static int apply(int n) { return n + 1; } };
@implementation View
- (int)draw:(int)n { return n; }
- (int)redraw { return [self draw:Scale::apply(1)]; }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        ["View.redraw -> Scale.apply", "View.redraw -> View.draw:"]
    );
}

#[test]
fn native_literals_declarations_and_unknown_receivers_are_not_call_sites() {
    let inv = inventory(
        r##"
class Empty {};
class Item { public: int read() { return 7; } };
static int hidden() { return 9; }
const char *note = R"note(
@implementation Ghost
- (int)run { return hidden(); }
@end
class Lost {};
)note";
@implementation View
- (int)show {
    // hidden();
    const char *s = "hidden()";
    int hidden();
    return unknown.read();
}
@end
"##,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        symbols(&inv).iter().map(|s| s.2).collect::<Vec<_>>(),
        ["Empty", "Item", "Item.read", "hidden", "View", "View.show"]
    );
    assert!(calls(&inv).is_empty(), "{:?}", calls(&inv));
}

#[test]
fn damaged_input_keeps_readable_declarations_and_reports_the_file() {
    for broken in [
        "int broken( {",
        "@interface Bad\n- (int)read;\n",
        "@implementation Bad\n- (int)read { return ;\n@end",
        "@implementation Bad\n- (int)show { return [self read:]; }\n@end",
    ] {
        let src = format!("int good() {{ return 4; }}\n@implementation View\n- (int)show {{ return good(); }}\n@end\n{broken}\n");
        let inv = inventory(&src, false, true);
        assert!(
            inv.failures
                .iter()
                .any(|d| d.code == "E_PARSE_ERROR" && d.file_path == "Sample.mm"),
            "{broken}: {:?}",
            inv.failures
        );
        assert!(symbols(&inv).iter().any(|s| s.2 == "View.show"));
        assert_eq!(calls(&inv), ["View.show -> good"]);
    }
}

#[test]
fn native_scope_distinguishes_a_callback_a_member_and_a_namespace() {
    let inv = inventory(
        r#"
int start() { return 1; }
int via(int (*start)()) { return start(); }
int seed = start();
class Dial {
public:
    int start() { return 2; }
    int read() { return start(); }
    int poll() { return this->start(); }
};
namespace steps { int next() { return 3; } }
@implementation View
- (int)show { return steps::next() + start(); }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "Dial.poll -> Dial.start",
            "Dial.read -> Dial.start",
            "View.show -> next",
            "View.show -> start",
            "file:sample -> start",
        ]
    );
}

#[test]
fn other_files_require_an_external_definition_and_a_local_declaration() {
    let mut inv = inventory(
        r#"
int declared();
int mismatch(int);
int valid(int p);
int hidden();
int private_value();
@implementation Panel
- (int)read { return declared() + hidden() + private_value() + unknown() + [Meter tick] + mismatch(2) + valid(1); }
@end
"#,
        false,
        true,
    );
    inv.files.push(File {
        id: "file:other".into(),
        path: "Other.mm".into(),
        language: "Objective-C++".into(),
        content: br#"
int declared() { return 1; }
int mismatch(double v) { return 2; }
int valid(int a) { return a; }
static int hidden() { return 2; }
namespace { int private_value() { return 4; } }
int unknown() { return 3; }
@implementation Meter
+ (int)tick { return hidden(); }
@end
"#
        .to_vec(),
        ..Default::default()
    });
    inv.files[0].cached = true;
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "Meter.tick -> hidden",
            "Panel.read -> Meter.tick",
            "Panel.read -> declared",
            "Panel.read -> valid"
        ]
    );
}

#[test]
fn boxed_collection_arguments_keep_calls_but_literals_are_opaque() {
    let inv = inventory(
        r#"
int count() { return 1; }
@implementation View
- (id)items { return @[ @"count()", @(count()), @12 ]; }
- (id)dict { return @{ @"size": @(count()) }; }
- (id)text { return @"count()"; }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls(&inv), ["View.dict -> count", "View.items -> count"]);
}

#[test]
fn instance_variables_and_parameters_respect_their_declared_scope() {
    let inv = inventory(
        r#"
class Dial { public: int value() { return 7; } };
class Other { public: int value() { return 5; } };
@interface Display { Dial dial; }
@end
@implementation Display
- (int)show { return dial.value(); }
- (int)read:(Other *)dial { return dial->value(); }
+ (int)unbound { return dial.value(); }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        ["Display.read: -> Other.value", "Display.show -> Dial.value"]
    );
}

#[test]
fn an_inaccessible_ivar_blocks_an_outer_receiver_in_a_local_class() {
    let src = r#"struct A { int get() {return 1;} };
struct B {int get(){return 2;}}; B ivar;
__attribute__((objc_root_class))
@interface Host { A ivar; }
- (int)read;
@end
@implementation Host
- (int)read {
  struct L { int inner() {return ivar.get();} };
  L l;
  return l.inner()+ivar.get();
}
@end
"#;
    let field = src.replace("struct L {", "struct L { B ivar;");
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["Host.read -> A.get", "Host.read -> L.inner"]);

        let inv = inventory(&field, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Host.read -> A.get",
                "Host.read -> L.inner",
                "L.inner -> B.get"
            ]
        );
    }
}

#[test]
fn method_bindings_order_locals_parameters_ivars_and_file_values() {
    let src = r#"struct Field { int read() { return 1; } };
struct Param { int read() { return 2; } };
struct Local { int read() { return 3; } };
struct Global { int read() { return 4; } };
Global receiver;
int pulse() { return 5; }
@interface Display { Field receiver; int (*pulse)(); }
@end
@implementation Display
- (int)fromField { return receiver.read() + pulse(); }
- (int)fromParam:(Param)receiver { return receiver.read(); }
- (int)fromLocal:(Param)receiver { { Local receiver; return receiver.read(); } }
+ (int)fromGlobal { return receiver.read() + pulse(); }
@end
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Display.fromField -> Field.read",
                "Display.fromGlobal -> Global.read",
                "Display.fromGlobal -> pulse",
                "Display.fromLocal: -> Local.read",
                "Display.fromParam: -> Param.read",
            ]
        );
    }
}

#[test]
fn callback_ivars_hide_free_functions_only_in_instance_methods() {
    let src = r#"int pulse(void) { return 1; }
int ring(void) { return 2; }
typedef int (*Callback)(void);
@interface Meter { int (*pulse)(void); Callback ring; }
@end
@implementation Meter
- (int)read { return pulse() + ring(); }
- (int)direct { return ::pulse(); }
+ (int)sample { return pulse(); }
@end
@implementation Gauge
- (int)read { return pulse(); }
@end
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Gauge.read -> pulse",
                "Meter.direct -> pulse",
                "Meter.sample -> pulse"
            ]
        );
    }
}

#[test]
fn overloads_do_not_compete_with_a_unique_out_of_line_definition() {
    let inv = inventory(
        r#"
class Dial {
public:
    int read();
    int pick(int x);
    int pick(double x);
};
int Dial::read() { return 1; }
int Dial::pick(int x) { return x; }
@implementation Screen
- (int)show { Dial d; return d.read() + d.pick(1.5); }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls(&inv), ["Screen.show -> read"]);
    let declared: Vec<_> = inv.files[0].symbols.iter().filter(|s| s.bodyless).collect();
    assert_eq!(declared.len(), 3);
    assert!(declared.iter().all(|s| s.id.contains("#sig:")));
}

#[test]
fn only_compatible_declarations_can_be_paired_with_definitions() {
    let inv = inventory(
        r#"
struct Step {
    int pick(int);
    int pick() { return 2; }
    int offset(int);
};
int Step::offset(int n) { return n; }
int read(Step *s) { return s->pick(1) + s->offset(1); }
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls(&inv), ["read -> offset"]);
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            assert!(inv.files[0]
                .symbols
                .iter()
                .any(|s| s.id == r.to_id && !s.bodyless && s.start_line == 7));
        }
    });
}

#[test]
fn pools_and_inherited_messages_match_the_objective_c_control() {
    let src = r#"
int initial() { return 8; }
@interface Base
- (int)size;
@end
@implementation Base
- (int)size { return initial(); }
@end
@interface Child : Base
@end
@implementation Child
- (int)read { return [self size]; }
@end
int use(Child *child) { @autoreleasepool { return [child read]; } }
int run(void) { @autoreleasepool { return initial(); } }
"#;
    let control = inventory(src, true, true);
    let inv = inventory(src, false, true);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(symbols(&inv), symbols(&control));
    assert_eq!(calls(&inv), calls(&control));
    assert_eq!(
        calls(&inv),
        [
            "Base.size -> initial",
            "Child.read -> Base.size",
            "run -> initial",
            "use -> Child.read"
        ]
    );
}

#[test]
fn synchronized_statements_keep_their_bodies_and_lock_expressions() {
    let inv = inventory(
        r#"
int item() { return 1; }
@implementation Lock
- (id)handle { return self; }
- (int)value { @synchronized([self handle]) { @autoreleasepool { return item(); } } }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        ["Lock.value -> Lock.handle", "Lock.value -> item"]
    );
}

#[test]
fn objective_c_block_parameters_keep_their_signature_and_calls() {
    let inv = inventory(
        r#"
int tick(void) { return 1; }
int block(int n) { return n; }
int start(int (^block)(int)) { __block int value = tick(); return block(value); }
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(inv.files[0]
        .symbols
        .iter()
        .any(|s| s.name == "start" && s.signature.contains("(^block)")));
    assert_eq!(calls(&inv), ["start -> tick"]);
}

#[test]
fn block_literals_keep_calls_and_bindings_at_the_original_sites() {
    let src = r#"
int tick(void) { return 1; }
int twice(int n) { return n * 2; }
void invoke(void) { }
@implementation View
- (int)read { return tick(); }
- (void)run:(void (^)(void))work { work(); }
- (void)show {
    void (^invoke)(void) = ^{ [self read]; };
    invoke();
    [self run:^{ twice(tick()); }];
}
@end
int (^make(void))(void) { return ^{ return tick(); }; }
"#;
    let inv = inventory(src, false, true);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "View.read -> tick",
            "View.show -> View.read",
            "View.show -> View.run:",
            "View.show -> tick",
            "View.show -> twice",
            "make -> tick"
        ]
    );
    let broken = inventory(
        "int good() { return 1; }\nvoid run() { void (^bad)() = ^{ good(; }; }",
        false,
        true,
    );
    assert!(broken.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
}

#[test]
fn complete_objective_c_functions_survive_partial_cpp_recovery() {
    let inv = inventory(
        r#"
class Empty {};
int tick(void) { return 1; }
int start(int (^block)(int)) { return block(tick()); }
int broken( {
"#,
        false,
        true,
    );
    assert!(inv.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
    assert_eq!(
        symbols(&inv).iter().map(|s| (s.0, s.2)).collect::<Vec<_>>(),
        [
            ("class", "Empty"),
            ("function", "tick"),
            ("function", "start")
        ]
    );
    assert_eq!(calls(&inv), ["start -> tick"]);
}

#[test]
fn control_flow_constructs_keep_calls_inside_each_block() {
    let src = r#"
int left() { return 1; }
int right() { return 2; }
int cleanup() { return 3; }
int step(id items) {
    @try {
        for (id item in items) {
            if (@available(macOS 10.15, *)) { return left(); }
            @throw item;
        }
    } @catch (id error) { return right(); }
    @finally { cleanup(); }
    return 0;
}
int other() { @try { return left(); } @finally { cleanup(); } }
"#;
    let inv = inventory(src, false, true);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "other -> cleanup",
            "other -> left",
            "step -> cleanup",
            "step -> left",
            "step -> right"
        ]
    );
}

#[test]
fn member_lookup_stops_at_the_enclosing_namespace_before_the_global_scope() {
    let inv = inventory(
        r#"int scale() { return 6; }
namespace ruler {
    int scale() { return 8; }
    struct Step {
        int apply() { return scale(); }
    };
}
@implementation Label
- (int)read { return ruler::scale(); }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        target_lines(&inv),
        [3, 3],
        "the two scale functions have the same public name"
    );
}

#[test]
fn nested_owners_bind_both_static_calls_and_locally_typed_receivers() {
    let inv = inventory(
        r#"namespace gauge {
    class Dial {
    public:
        static int count() { return 7; }
        int step() { return count(); }
    };
}
class Dial { public: static int count() { return 3; } };
@implementation Marker
- (int)read { return gauge::Dial::count(); }
- (int)second { gauge::Dial value; return value.step(); }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "Dial.step -> Dial.count",
            "Marker.read -> Dial.count",
            "Marker.second -> Dial.step"
        ]
    );
    assert_eq!(target_lines(&inv), [4, 4, 5]);
}

#[test]
fn local_values_shadow_parameters_which_shadow_file_values() {
    let inv = inventory(
        r#"
class Root { public: int read() { return 1; } };
class Param { public: int read() { return 2; } };
class Local { public: int read() { return 3; } };
Root *meter;
@implementation Board
- (int)read:(Param *)meter { return meter->read(); }
- (int)local:(Param *)meter { { Local other; Local *meter = &other; return meter->read(); } }
- (int)outer { return meter->read(); }
@end
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "Board.local: -> Local.read",
            "Board.outer -> Root.read",
            "Board.read: -> Param.read"
        ]
    );
}

// The destinations have identical public names. Check each caller against
// its own target so swapping two calls cannot preserve the expected result.
fn calls_with_target_lines(src: &str) -> Vec<String> {
    let inv = inventory(src, false, true);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols: std::collections::HashMap<_, _> =
        inv.files[0].symbols.iter().map(|s| (&s.id, s)).collect();
    let mut calls = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            let to = symbols[&r.to_id];
            calls.push(format!(
                "{} -> {}:{}",
                symbols[&r.from_id].qualified_name, to.qualified_name, to.start_line
            ));
        }
    });
    calls.sort();
    calls
}

#[test]
fn namespace_aliases_bind_at_the_declaration_and_survive_reopening() {
    let src = r#"namespace A { int pulse() { return 1; } }
namespace B { int pulse() { return 2; } }
namespace N {
    int before() { return A::pulse(); }
    namespace A = B;
    int run() { return A::pulse(); }
    int outer() { return ::A::pulse(); }
    namespace B { int pulse() { return 3; } }
}
namespace N {
    int again() { return A::pulse(); }
    int direct() { return B::pulse(); }
}
int qualified() { return N::A::pulse(); }
int outside() { return A::pulse(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "again -> pulse:2",
            "before -> pulse:1",
            "direct -> pulse:8",
            "outer -> pulse:1",
            "outside -> pulse:1",
            "qualified -> pulse:2",
            "run -> pulse:2"
        ]
    );
}

#[test]
fn namespace_alias_chains_keep_block_and_global_qualification_distinct() {
    let src = r#"namespace A { int pulse() { return 1; } }
namespace Library { namespace API { int pulse() { return 2; } } }
namespace Root = ::Library;
namespace N {
    namespace Link = Root /* qualifier */ :: API;
    namespace A = Link;
    using A::pulse;
    int imported() { return pulse(); }
    int block() { namespace A = ::A; return A::pulse(); }
    int after() { return A::pulse(); }
    int nested() { namespace Local = ::N::A; return Local::pulse(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "after -> pulse:2",
            "block -> pulse:1",
            "imported -> pulse:2",
            "nested -> pulse:2"
        ]
    );
}

#[test]
fn nearer_types_hide_namespace_aliases_only_in_their_scope() {
    let src = r#"namespace A { int pulse() { return 1; } }
namespace B { int pulse() { return 2; } }
struct Own { static int pulse() { return 3; } };
namespace N {
    namespace A = B;
    int direct() { return A::pulse(); }
    int local() { using A = Own; return A::pulse(); }
    int block() { namespace A = ::A; { using A = Own; return A::pulse(); } }
    struct C { using A = Own; int method() { return A::pulse(); } };
    namespace M { struct A { static int pulse() { return 4; } }; int nearer() { return A::pulse(); } }
    int after() { return A::pulse(); }
}
"#;
    // A type alias is not a proven method owner. Never substitute the
    // hidden namespace for it. A directly declared type is still usable.
    assert_eq!(
        calls_with_target_lines(src),
        [
            "after -> pulse:2",
            "direct -> pulse:2",
            "nearer -> A.pulse:10"
        ]
    );
}

#[test]
fn unknown_namespace_alias_targets_hide_outer_names() {
    let src = r#"#include "Hidden.h"
namespace A { int pulse() { return 1; } }
namespace N {
    namespace A = Hidden;
    int missing() { return A::pulse(); }
    int outer() { return ::A::pulse(); }
}
int local() { namespace A = ::Hidden; return A::pulse(); }
"#;
    assert_eq!(calls_with_target_lines(src), ["outer -> pulse:2"]);
}

#[test]
fn relative_owners_select_the_declared_type_before_looking_up_the_member() {
    let global = "struct Motor { int run() { return 0; } static int count() { return 1; } };\n";
    let local = r#"namespace bench {
struct Motor { int run() { return 2; } static int count() { return 3; } };
int use() { Motor m; return m.run() + Motor::count(); }
}
"#;
    for (before, after, line) in [(global, "", 3), ("", global, 2), ("", "", 2)] {
        let inv = inventory(&format!("{before}{local}{after}"), false, true);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["use -> Motor.count", "use -> Motor.run"]);
        assert_eq!(target_lines(&inv), [line, line]);
    }

    // A nearer type with no directly declared run must not license a
    // fallback to the unrelated global Motor.run.
    let inv = inventory(
        &format!(
            "{global}namespace bench {{
struct Base {{ int run() {{ return 4; }} }};
struct Motor : Base {{}};
int use() {{ Motor m; return m.run(); }}
}}"
        ),
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(calls(&inv).is_empty());

    for alias in [
        "using Motor = Base;",
        "typedef Base Motor;",
        "using inner::Motor;",
    ] {
        let inv = inventory(
            &format!(
                "{global}namespace bench {{
struct Base {{ int run() {{ return 2; }} static int count() {{ return 3; }} }};
namespace inner {{ using Motor = Base; }}
{alias}
int use() {{ Motor m; return m.run() + Motor::count(); }}
}}"
            ),
            false,
            true,
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert!(calls(&inv).is_empty(), "{alias}");
    }
}

#[test]
fn lambda_init_captures_hide_free_functions() {
    let src = r#"int pulse() { return 1; }
int ring() { return 2; }
int other() { return 3; }
int assign() {
    auto f = [pulse = &other] { return pulse(); };
    return f();
}
int direct() {
    auto f = [pulse(&other)] { return pulse(); };
    return f();
}
int braced() {
    auto f = [pulse{&other}] { return pulse(); };
    return f();
}
int references(int (*cb)()) {
    auto a = [=, &pulse = cb] { return pulse(); };
    auto b = [&pulse(cb)] { return pulse(); };
    auto c = [&pulse{cb}] { return pulse(); };
    return a() + b() + c();
}
int multiple() {
    auto f = [&, pulse /*name*/ = &other, ring(&other)] { return pulse() + ring(); };
    return f();
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert!(calls(&inv).is_empty(), "{:?}", calls(&inv));
    }
}

#[test]
fn lambda_capture_scope_excludes_initializers_and_following_calls() {
    let src = r#"int pulse() { return 1; }
int other() { return 2; }
using Callback = int (*)();
Callback pick() { return &other; }
int nested() {
    auto f = [pulse = &other] { return [=] { return pulse(); }(); };
    return f();
}
int explicitGlobal() {
    auto f = [pulse = &other] { return ::pulse(); };
    return f();
}
int after() {
    auto f = [pulse = &other] { return 1; };
    return pulse();
}
int sibling() {
    auto f = [pulse = &other, n = pulse()] { return n; };
    return f();
}
int factory() {
    auto f = [pulse(pick())] { return pulse(); };
    return f();
}
int plain() {
    auto f = [=] { return pulse(); };
    return f();
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "after -> pulse",
                "explicitGlobal -> pulse",
                "factory -> pick",
                "plain -> pulse",
                "sibling -> pulse",
            ]
        );
    }
}

#[test]
fn simple_lambda_captures_preserve_receivers_and_hide_callback_packs() {
    let src = r#"int pulse() { return 1; }
int value(int (*pulse)()) { return [pulse] { return pulse(); }(); }
int reference(int (*pulse)()) { return [&pulse] { return pulse(); }(); }
struct Meter { int read() const { return 1; } };
int typed(Meter meter) { return [meter] { return meter.read(); }(); }
template<typename... T> int pack(T... pulse) {
    auto f = [pulse...] { return (pulse() + ...); };
    auto g = [&pulse...] { return (pulse() + ...); };
    return f() + g();
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        // The resolver sees the typed receiver in both modes. The public
        // fast profile filters inferred calls after this step.
        assert_eq!(calls(&inv), ["typed -> Meter.read"]);
    }
}

#[test]
fn range_declarators_hide_free_functions_for_every_bound_name() {
    let src = r#"int pulse() { return 1; }
int ring() { return 2; }
int other() { return 3; }
using Callback = int (*)();
struct Pair { Callback first, second; };
void byValue() {
    Callback items[] = {other};
    for (auto pulse : items) pulse();
}
void byReference() {
    Callback items[] = {other};
    for (auto &pulse : items) { pulse(); }
    for (auto &&ring : items) ring();
}
void byPointer() {
    Callback items[] = {other};
    for (int (*pulse)() : items) pulse();
}
void byPair() {
    Pair pairs[] = {{other, other}};
    for (auto [pulse, ring] : pairs) { pulse(); ring(); }
    for (const auto & /*ref*/ [ring, /*second*/ pulse] : pairs) pulse();
}
void nested() {
    Callback items[] = {other};
    for (auto pulse : items)
        for (auto ring : items) { pulse(); ring(); }
}
void unpack(Pair pair) {
    auto &[ring, pulse] = pair;
    pulse();
    ring();
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert!(calls(&inv).is_empty(), "{:?}", calls(&inv));
    }
}

#[test]
fn range_bindings_cover_only_the_body() {
    let src = r#"int pulse() { return 1; }
int other() { return 2; }
using Callback = int (*)();
Callback items[] = {other};
void initializer() {
    for (auto pulse : (pulse(), items)) {}
}
void qualified() {
    for (auto pulse : items) ::pulse();
}
void after() {
    for (auto pulse : items) {}
    pulse();
}
void withInit() {
    for (auto saved = other(); auto pulse : items) pulse();
}
void nestedAfter() {
    for (auto outer : items) {
        for (auto pulse : items) {}
        pulse();
    }
}
void scopedInit() {
    for (auto pulse = &other; auto item : items) { pulse(); item(); }
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "after -> pulse",
                "initializer -> pulse",
                "nestedAfter -> pulse",
                "qualified -> pulse",
                "withInit -> other",
            ]
        );
    }
}

#[test]
fn range_callback_parameters_do_not_hide_initializer_or_body_calls() {
    let src = r#"int pulse() { return 1; }
int other(int x) { return x; }
int callback() { return 2; }
int (*items[])(int) = {other};
void parameter() {
    for (int (*callback)(int pulse) : items) callback(pulse());
}
void parameterInitializer() {
    for (int (*callback)(int pulse) : (pulse(), items)) callback(1);
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            ["parameter -> pulse", "parameterInitializer -> pulse"]
        );
    }
}

#[test]
fn range_receivers_use_the_declared_type_or_hide_the_outer_receiver() {
    let src = r#"struct Outer { int read() { return 1; } };
namespace kit { struct Meter { int read() const { return 2; } }; }
Outer meter;
void typed() {
    kit::Meter values[1];
    for (const kit::Meter &meter : values) meter.read();
}
void unknown() {
    kit::Meter values[1];
    for (auto &meter : values) meter.read();
}
void restored() {
    kit::Meter values[1];
    for (auto &meter : values) {}
    meter.read();
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            ["restored -> Outer.read", "typed -> Meter.read"]
        );
    }
}

#[test]
fn while_and_switch_bindings_shadow_free_functions_only_within_the_statement() {
    let src = r#"int pulse() { return 1; }
int afterWhile(int value) {
    while (int pulse = value) return pulse;
    return pulse();
}
int afterSwitch(int value) {
    switch (int pulse = value) { case 1: return pulse; }
    return pulse();
}
int insideWhile(int (*callback)()) {
    while (auto pulse = callback) return pulse();
    return 0;
}
int insideSwitch(int (*callback)(), int key) {
    switch (auto pulse = callback; key) { case 1: return pulse(); }
    return 0;
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["afterSwitch -> pulse", "afterWhile -> pulse"]);
    }
}

#[test]
fn header_declarations_allow_later_file_definitions_after_visible_lookup() {
    let src = r#"#include "Api.h"
int run() { return helper(); }
namespace N {
    int direct() { return ::helper(); }
    int helper() { return 2; }
    int local() { return helper(); }
}
int helper() { return 1; }
namespace { int first() { return 3; } }
int early() { return first(); }
int first() { return 4; }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "direct -> helper",
                "early -> first",
                "local -> helper",
                "run -> helper"
            ]
        );
        assert_eq!(target_lines(&inv), [5, 8, 8, 9]);
    }
}

#[test]
fn later_namespace_callables_only_block_the_header_fallback() {
    let src = r#"#include "Api.h"
int visible() { return 1; }
namespace N {
    int ambiguous() { return helper(); }
    int direct() { return ::helper(); }
    int before() { return visible(); }
    namespace Inner { int nested() { return pending(); } }
    int helper() { return 2; }
    int visible() { return 3; }
    int local() { return helper(); }
}
namespace N { int pending(); }
namespace Other { int unique() { return helper(); } }
int helper() { return 4; }
int pending() { return 5; }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "before -> visible",
                "direct -> helper",
                "local -> helper",
                "unique -> helper"
            ]
        );
        assert_eq!(target_lines(&inv), [2, 8, 14, 14]);
    }
}

#[test]
fn visible_types_hide_outer_functions_until_a_nearer_callable_is_declared() {
    let src = r#"int Item() { return 1; }
namespace N {
    void before() { Item(); }
    struct Item {};
    void construct() { Item(); }
    void direct() { ::Item(); }
    namespace Inner {
        void nested() { Item(); }
        using ::Item;
        void imported() { Item(); }
    }
    int Item() { return 2; }
    void after() { Item(); }
}
namespace M {
    struct Build {};
    void create() { Build(); }
}
int Build() { return 3; }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "after -> Item",
                "before -> Item",
                "direct -> Item",
                "imported -> Item"
            ]
        );
        assert_eq!(target_lines(&inv), [1, 1, 1, 12]);
    }
}

#[test]
fn type_lookup_respects_class_and_block_boundaries() {
    let src = r#"int Item() { return 1; }
struct Item {
    void construct() { Item(); }
    int direct() { return ::Item(); }
};
struct Holder {
    void make() { Item(); }
    struct Item {};
};
namespace N {
    struct Item *ptr;
    int use() { return Item(); }
    void local() { struct Item {} value; Item(); }
    int outside() { { using Item = int; } return Item(); }
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            ["Item.direct -> Item", "outside -> Item", "use -> Item"]
        );
        assert_eq!(target_lines(&inv), [1, 1, 1]);
    }
}

#[test]
fn header_declared_method_owners_retain_the_enclosing_namespace() {
    let src = r#"#include "Foo.h"
int helper() { return 1; }
namespace N {
    int helper() { return 2; }
    int Foo::bar() { return helper(); }
    int invoke(Foo &value) { return value.bar(); }
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["bar -> helper", "invoke -> bar"]);
        assert_eq!(target_lines(&inv), [4, 5]);
    }
}

#[test]
fn using_directives_bind_at_the_call_and_survive_reopening() {
    let src = r#"int pulse() { return 0; }
namespace M {
    namespace N { int pulse() { return 1; } }
    int before() { return pulse(); }
    using namespace N;
    int run() { return pulse(); }
    int outer() { return ::pulse(); }
}
namespace M { int again() { return pulse(); } }
int qualified() { return M::pulse(); }
int outside() { return pulse(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "again -> pulse:3",
            "before -> pulse:1",
            "outer -> pulse:1",
            "outside -> pulse:1",
            "qualified -> pulse:3",
            "run -> pulse:3"
        ]
    );
}

#[test]
fn using_directives_respect_block_lifetimes_and_nearer_declarations() {
    let src = r#"int pulse() { return 0; }
namespace M {
    namespace N { int pulse() { return 1; } }
    namespace Alias = N;
    int block() { using namespace Alias; return pulse(); }
    int later() { return pulse(); }
    namespace Child {
        using namespace ::M /* qualifier */ :: N;
        int imported() { return pulse(); }
        int pulse() { return 2; }
        int nearer() { return pulse(); }
        int direct() { return Child::pulse(); }
    }
    int sibling() { return pulse(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "block -> pulse:3",
            "direct -> pulse:10",
            "imported -> pulse:3",
            "later -> pulse:1",
            "nearer -> pulse:10",
            "sibling -> pulse:1"
        ]
    );
}

#[test]
fn using_directives_do_not_choose_between_competing_namespaces() {
    let src = r#"int pulse(int) { return 0; }
namespace M {
    namespace A { int pulse(int) { return 1; } }
    namespace B { int pulse(double) { return 2; } }
    using namespace A;
    int unique() { return pulse(1); }
    using namespace B;
    int overloaded() { return pulse(1); }
    int direct() { return A::pulse(1); }
    int outer() { return ::pulse(1); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["direct -> pulse:3", "outer -> pulse:1", "unique -> pulse:3"]
    );
}

#[test]
fn using_directives_reaching_the_same_namespace_share_one_target() {
    let src = r#"int pulse() { return 0; }
namespace M {
    namespace Lib { int pulse() { return 1; } }
    namespace Left { using namespace Lib; }
    namespace Right { using namespace Lib; }
    using namespace Left;
    using namespace Right;
    int same() { return pulse(); }
    int path() { return Left::pulse(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["path -> pulse:3", "same -> pulse:3"]
    );
}

#[test]
fn using_declarations_and_cyclic_directives_share_one_function() {
    let src = r#"int pulse() { return 0; }
namespace M {
    namespace N { int pulse() { return 1; } }
    namespace Indirect { using namespace N; }
    namespace N { using namespace Indirect; }
    using namespace Indirect;
    using N::pulse;
    int same() { return pulse(); }
    int through() { return Indirect::pulse(); }
    int direct() { return M::pulse(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["direct -> pulse:3", "same -> pulse:3", "through -> pulse:3"]
    );
}

#[test]
fn qualified_calls_prefer_direct_members_of_the_named_namespace() {
    let src = r#"int pulse(int) { return 0; }
namespace M {
    namespace N { int pulse(double) { return 1; } }
    using namespace N;
    int pulse(int) { return 2; }
    int competing() { return pulse(1); }
    int direct() { return M::pulse(1); }
    int outer() { return ::pulse(1); }
}
"#;
    // Only the unqualified call would require overload resolution.
    assert_eq!(
        calls_with_target_lines(src),
        ["direct -> pulse:5", "outer -> pulse:1"]
    );
}

#[test]
fn block_directives_and_local_callbacks_end_with_their_block() {
    let src = r#"int pulse() { return 0; }
namespace M {
    namespace N { int pulse() { return 1; } }
    int go() { { using namespace N; return pulse(); } }
    int after() { { using namespace N; } return pulse(); }
    using namespace N;
    int shadow() { int (*pulse)() = &::pulse; return pulse(); }
    struct Holder {
        int pulse() { return 2; }
        int nearest() { return pulse(); }
    };
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "Holder.nearest -> Holder.pulse:9",
            "after -> pulse:1",
            "go -> pulse:3"
        ]
    );
}

#[test]
fn inline_namespaces_expose_functions_objects_and_types_at_their_declaration() {
    let src = r#"int pulse() { return 1; }
namespace M {
    int earlier() { return pulse(); }
    inline namespace N {
        int pulse() { return 2; }
        struct T { int get() { return 3; } };
        T item;
    }
    int run() { return pulse(); }
    int named() { return N::pulse(); }
    int outside() { return ::pulse(); }
    int local() { T x; return x.get(); }
}
namespace M { int reopened() { return item.get(); } }
int qualified() { return M::pulse(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "earlier -> pulse:1",
            "local -> T.get:6",
            "named -> pulse:5",
            "outside -> pulse:1",
            "qualified -> pulse:5",
            "reopened -> T.get:6",
            "run -> pulse:5",
        ]
    );
}

#[test]
fn competing_inline_namespaces_never_choose_a_first_or_outer_candidate() {
    let src = r#"int pulse() { return 0; }
namespace M {
    inline namespace A { int pulse() { return 1; } }
    inline namespace B { int pulse() { return 2; } }
    int ambiguous() { return pulse(); }
    int left() { return A::pulse(); }
    int right() { return B::pulse(); }
}
int qualified() { return M::pulse(); }
namespace N {
    int pulse() { return 3; }
    inline namespace V { int pulse() { return 4; } }
}
int conflict() { return N::pulse(); }
int anchored() { return N::V::pulse(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "anchored -> pulse:12",
            "left -> pulse:3",
            "right -> pulse:4"
        ]
    );
}

#[test]
fn member_bodies_see_later_nested_types_but_parameters_keep_their_scope() {
    let src = r#"struct T { int get() { return 1; } };
struct O {
    int run() { T x; return x.get(); }
    int parameter(T &x) { return x.get(); }
    int anchored() { ::T x; return x.get(); }
    struct T { int get() { return 2; } };
    int after() { T x; return x.get(); }
};
int outside() { T x; return x.get(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "O.after -> T.get:6",
            "O.anchored -> T.get:1",
            "O.parameter -> T.get:1",
            "O.run -> T.get:6",
            "outside -> T.get:1",
        ]
    );
}

#[test]
fn unknown_imports_keep_header_owners_and_private_types_in_the_same_scope() {
    let src = r#"#include "Foo.h"
using namespace std;
int before(Foo &f) { return f.read(); }
int Foo::read() { return 1; }
int after(Foo &f) { return f.read(); }
namespace { struct Private { int read() { return 2; } }; }
int internal() { Private p; return p.read(); }
"#;
    for source in [src.to_owned(), src.replace("using namespace std;", "")] {
        assert_eq!(
            calls_with_target_lines(&source),
            [
                "after -> read:4",
                "before -> read:4",
                "internal -> Private.read:6"
            ]
        );
    }
}

#[test]
fn unknown_bases_block_outer_types_but_keep_direct_and_explicit_types() {
    let src = r#"#include "Base.h"
struct T { int get() { return 1; } };
struct C : HeaderBase {
    T x;
    ::T y;
    int run() { return x.get(); }
    int anchored() { return y.get(); }
    int local() { T z; return z.get(); }
    int explicitLocal() { ::T z; return z.get(); }
};
struct D : HeaderBase {
    int direct() { T x; return x.get(); }
    struct T { int get() { return 2; } };
};
struct Empty {};
struct E : Empty { T x; int known() { return x.get(); } };
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "C.anchored -> T.get:2",
            "C.explicitLocal -> T.get:2",
            "D.direct -> T.get:13",
            "E.known -> T.get:2",
        ]
    );
}

#[test]
fn out_of_line_definitions_respect_implicit_and_imported_type_owners() {
    let src = r#"#include "Foo.h"
namespace Named { struct Panel { int read(); }; }
using namespace Named;
int imported(Panel &x) { return x.read(); }
int Panel::read() { return 1; }
namespace M {
    using namespace std;
    inline namespace V { struct Meter { int read(); }; }
    int earlier(Meter &x) { return x.read(); }
    int Meter::read() { return 2; }
    int explicitOwner(V::Meter &x) { return x.read(); }
    namespace { struct Gauge { int read(); }; }
    int local(Gauge &x) { return x.read(); }
    int Gauge::read() { return 3; }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "earlier -> read:10",
            "explicitOwner -> read:10",
            "imported -> read:5",
            "local -> read:14",
        ]
    );
}

#[test]
fn inherited_type_lookup_follows_proven_base_aliases_only() {
    let src = r#"#include "Base.h"
struct T { int get() { return 1; } };
struct Base { struct T { int get() { return 2; } }; };
using Known = Base;
using Opaque = HeaderBase;
struct C : Known {
    T x;
    int inherited() { return x.get(); }
    int local() { T t; return t.get(); }
};
struct D : Opaque {
    T x;
    int uncertain() { return x.get(); }
    int anchored() { ::T t; return t.get(); }
};
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "C.inherited -> T.get:3",
            "C.local -> T.get:3",
            "D.anchored -> T.get:2"
        ]
    );
}

#[test]
fn nested_inline_components_keep_their_parent_across_namespace_reopenings() {
    let src = r#"#include "Kit.h"
int pulse() { return 1; }
namespace Kit::inline V {
    int pulse() { return 2; }
    int early(Header &h) { return h.read(); }
}
namespace Kit { int use() { return pulse(); } }
namespace Kit::V { int Header::read() { return 3; } }
int named() { return Kit::V::pulse(); }
int parent() { return Kit::pulse(); }
int global() { return pulse(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "early -> read:8",
            "global -> pulse:2",
            "named -> pulse:4",
            "parent -> pulse:4",
            "use -> pulse:4",
        ]
    );
}

#[test]
fn unknown_directives_respect_named_type_imports_at_the_lookup_level() {
    let src = r#"#include "Imports.h"
namespace Lib { struct T { int get() { return 1; } }; }
using namespace External;
using Lib::T;
int named(T &x) { return x.get(); }
namespace N {
    using namespace Hidden;
    int uncertain(T &x) { return x.get(); }
    int anchored(::T &x) { return x.get(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["anchored -> T.get:2", "named -> T.get:2"]
    );
}

#[test]
fn declared_types_follow_visible_directives_and_explicit_qualifiers() {
    let src = r#"struct T { int get() { return 1; } };
namespace M {
    namespace N { struct T { int get() { return 2; } }; }
    int before() { T x; return x.get(); }
    using namespace N;
    int run() { T x; return x.get(); }
    int param(T &x) { return x.get(); }
    int global() { ::T x; return x.get(); }
    int nested() { N::T x; return x.get(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "before -> T.get:1",
            "global -> T.get:1",
            "nested -> T.get:3",
            "param -> T.get:3",
            "run -> T.get:3"
        ]
    );
}

#[test]
fn competing_declared_types_never_select_an_outer_or_first_owner() {
    let src = r#"struct T { int get() { return 1; } };
namespace M {
    namespace A { struct T { int get() { return 2; } }; }
    namespace B { struct T { int get() { return 3; } }; }
    using namespace A;
    using namespace B;
    int ambiguous() { T x; return x.get(); }
    int left() { A::T x; return x.get(); }
    int right() { B::T x; return x.get(); }
    namespace Inner {
        struct T { int get() { return 4; } };
        int nearer() { T x; return x.get(); }
    }
}
using namespace M::A;
int competing() { T x; return x.get(); }
int anchored() { ::T x; return x.get(); }
int conflicting() { using M::A::T; using M::B::T; T x; return x.get(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "anchored -> T.get:1",
            "left -> T.get:3",
            "nearer -> T.get:11",
            "right -> T.get:4"
        ]
    );
}

#[test]
fn declared_types_bind_once_across_blocks_fields_and_reopened_namespaces() {
    let src = r#"struct T { int get() { return 1; } };
namespace M {
    namespace N { struct T { int get() { return 2; } }; }
    namespace Alias = N;
    T early;
    struct Saved { T value; int read(); };
    int block() { using namespace Alias; T x; return x.get(); }
    int ended() { T x; return x.get(); }
    using namespace N;
    namespace Via { using N::T; }
    using namespace Via;
}
namespace M {
    int previous() { return early.get(); }
    int Saved::read() { return value.get(); }
    struct Current { T value; int readNow() { return value.get(); } };
    int again() { T x; return x.get(); }
    int named() { using N::T; T x; return x.get(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "Current.readNow -> T.get:3",
            "again -> T.get:3",
            "block -> T.get:3",
            "ended -> T.get:1",
            "named -> T.get:3",
            "previous -> T.get:1",
            "read -> T.get:1"
        ]
    );
}

#[test]
fn missing_imported_type_information_stops_before_an_outer_type() {
    let src = r#"#include "local-only.h"
struct T { int get() { return 1; } };
namespace M {
    using namespace Remote;
    int unknown() { T x; return x.get(); }
    int explicitType() { ::T x; return x.get(); }
}
int outside() { T x; return x.get(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["explicitType -> T.get:2", "outside -> T.get:2"]
    );
}

#[test]
fn imported_qualifiers_keep_relative_global_and_header_owners_distinct() {
    let src = r#"#include "local-only.h"
namespace API { struct T { int get() { return 1; } }; }
namespace M {
    namespace N {
        namespace API { struct T { int get() { return 2; } }; }
        struct Base { int pulse() { return 3; } };
    }
    using namespace N;
    int relative() { API::T x; return x.get(); }
    int absolute() { ::API::T x; return x.get(); }
    struct Child : Base { int call() { return pulse(); } };
}
int use(Header &h) { return h.read(); }
int Header::read() { return 4; }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "Child.call -> Base.pulse:6",
            "absolute -> T.get:2",
            "relative -> T.get:5",
            "use -> read:14"
        ]
    );
}

#[test]
fn field_type_qualifiers_ignore_later_aliases_and_namespaces() {
    let src = r#"namespace M {
    namespace N { namespace API { struct T { int get() { return 1; } }; } }
    using namespace N;
    struct Saved { API::T x; int read(); };
    namespace Later { struct T { int get() { return 2; } }; }
    namespace API = Later;
    int Saved::read() { return x.get(); }
    int current() { ::M::API::T x; return x.get(); }
}
namespace API { struct T { int get() { return 3; } }; }
namespace Other {
    struct Early { API::T x; int first(); };
    namespace API { struct T { int get() { return 4; } }; }
    int Early::first() { return x.get(); }
    int last() { API::T x; return x.get(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "current -> T.get:5",
            "first -> T.get:10",
            "last -> T.get:13",
            "read -> T.get:2"
        ]
    );
}

#[test]
fn receiver_directives_follow_named_imports_at_the_declaration() {
    let src = r#"struct A { int get() { return 1; } };
struct B { int get() { return 2; } };
A x;
namespace M {
    namespace N { B x; }
    namespace Via { using N::x; }
    using namespace Via;
    int through() { return x.get(); }
    using N::x;
    int repeated() { return x.get(); }
    int local() { using N::x; return x.get(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "local -> B.get:2",
            "repeated -> B.get:2",
            "through -> B.get:2"
        ]
    );
}

#[test]
fn receiver_directives_follow_the_visible_object_at_each_call() {
    let src = r#"struct Outside { int probe(){ return 1; } };
struct Inside { int probe(){ return 2; } };
Outside unit;
namespace Deck {
  namespace Cabin { Inside unit; }
  int before(){ return unit.probe(); }
  using namespace Cabin;
  int after(){ return unit.probe(); }
  int nearer(Outside unit){ return unit.probe(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "after -> Inside.probe:2",
            "before -> Outside.probe:1",
            "nearer -> Outside.probe:1"
        ]
    );
}

#[test]
fn receiver_directives_respect_blocks_reopening_and_shared_origins() {
    let src = r#"struct A { int get() { return 1; } };
struct B { int get() { return 2; } };
A x;
namespace M {
    namespace N { B x; }
    namespace Alias = N;
    int local() { using namespace Alias; return x.get(); }
    int ended() { return x.get(); }
    namespace Child {
        using namespace N;
        int imported() { return x.get(); }
        A x;
        int nearer() { return x.get(); }
    }
    namespace Via { using namespace N; }
    using namespace Via;
    using namespace Alias;
}
namespace M { int reopened() { return x.get(); } }
int outside() { return x.get(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "ended -> A.get:1",
            "imported -> B.get:2",
            "local -> B.get:2",
            "nearer -> A.get:1",
            "outside -> A.get:1",
            "reopened -> B.get:2"
        ]
    );
}

#[test]
fn competing_receiver_origins_do_not_choose_a_type_or_fall_back() {
    let src = r#"struct A { int get() { return 1; } };
struct B { int get() { return 2; } };
A x;
namespace M {
    namespace L { B x; }
    namespace R { B x; }
    using namespace L;
    int unique() { return x.get(); }
    using namespace R;
    int ambiguous() { return x.get(); }
    int shadow(A x) { return x.get(); }
}
namespace Other { B x; }
using namespace Other;
int fileConflict() { return x.get(); }
"#;
    // Distinct objects remain ambiguous even if they share a declared type.
    assert_eq!(
        calls_with_target_lines(src),
        ["shadow -> A.get:1", "unique -> B.get:2"]
    );
}

#[test]
fn unknown_file_directive_blocks_bare_helpers_but_not_qualified_calls() {
    let src = r#"#include "local-only.h"
using namespace Remote;
static int pulse(){return 7;}
int readout(){return pulse();}
int anchored(){return ::pulse();}
__attribute__((objc_root_class)) @interface Gauge
- (int)sample;
@end
@implementation Gauge
- (int)sample {return pulse();}
@end
"#;
    assert_eq!(calls_with_target_lines(src), ["anchored -> pulse:3"]);
}

#[test]
fn known_empty_directive_keeps_helpers_and_file_receivers() {
    let src = r#"namespace Remote {}
using namespace Remote;
static int pulse() { return 7; }
int readout() { return pulse(); }
struct Meter { int get() { return 1; } };
Meter meter;
int readMeter() { return meter.get(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["readMeter -> Meter.get:5", "readout -> pulse:3"]
    );
}

#[test]
fn unresolved_receiver_origins_stop_before_the_outer_object() {
    let src = r#"#include "local-only.h"
struct Meter { int get() { return 1; } };
Meter meter;
namespace M {
    namespace N { auto meter = Meter{}; }
    using namespace N;
    int opaque() { return meter.get(); }
}
int before() { return meter.get(); }
using namespace Remote;
int unknown() { return meter.get(); }
int local(Meter meter) { return meter.get(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["before -> Meter.get:2", "local -> Meter.get:2"]
    );
}

#[test]
fn unknown_using_directives_block_only_dependent_lookup() {
    let src = r#"#include "Header.h"
int pulse() { return 0; }
namespace M {
    using namespace N;
    int unknown() { return pulse(); }
    int explicitGlobal() { return ::pulse(); }
}
int outside() { return pulse(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["explicitGlobal -> pulse:2", "outside -> pulse:2"]
    );
}

#[test]
fn using_directives_see_only_members_declared_by_the_call() {
    let src = r#"int pulse() { return 0; }
namespace M {
    namespace N { int other() { return 1; } }
    using namespace N;
    int missing() { return pulse(); }
    namespace N { int pulse() { return 2; } }
    int added() { return pulse(); }
    int keep() { return other(); }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        ["added -> pulse:6", "keep -> other:3", "missing -> pulse:1"]
    );
}

#[test]
fn using_declarations_bind_from_their_declaration_in_the_importing_scope() {
    let src = r#"int pulse() { return 1; }
namespace N { int pulse() { return 2; } }
namespace M {
    int before() { return pulse(); }
    using N::pulse;
    int run() { return pulse(); }
    int direct() { return ::pulse(); }
}
namespace M { namespace Inner { int nested() { return pulse(); } } }
int qualified() { return M::pulse(); }
int outside() { return pulse(); }
int block() { using ::N::pulse; return pulse(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "before -> pulse",
                "block -> pulse",
                "direct -> pulse",
                "nested -> pulse",
                "outside -> pulse",
                "qualified -> pulse",
                "run -> pulse"
            ]
        );
        assert_eq!(target_lines(&inv), [1, 1, 1, 2, 2, 2, 2]);
    }
}

#[test]
fn imported_prototypes_and_header_owners_do_not_leak_to_other_files() {
    let src = r#"#include "Foo.h"
int pulse();
namespace N {
    int pulse();
    int Foo::bar() { return pulse(); }
}
namespace M { using N::pulse; int run() { return pulse(); } }
namespace File { using ::pulse; int direct() { return pulse(); } }
namespace A { int next(); }
namespace B { using A::next; int local() { return next(); } }
namespace A { int next() { return 3; } }
"#;
    for full in [false, true] {
        let mut inv = inventory(src, false, full);
        inv.files.push(File {
            id: "file:other".into(),
            path: "Other.mm".into(),
            language: "Objective-C++".into(),
            content: b"int pulse() { return 1; }\nint next() { return 2; }".to_vec(),
            ..Default::default()
        });
        inv.files[0].cached = true;
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut targets = Vec::new();
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                for file in &inv.files {
                    if let Some(s) = file.symbols.iter().find(|s| s.id == r.to_id) {
                        targets.push((file.path.as_str(), s.name.as_str(), s.start_line));
                    }
                }
            }
        });
        targets.sort_unstable();
        if full {
            assert_eq!(calls(&inv), ["direct -> pulse", "local -> next"]);
            assert_eq!(
                targets,
                [("Other.mm", "pulse", 1), ("Sample.mm", "next", 11)]
            );
        } else {
            assert_eq!(calls(&inv), ["local -> next"]);
            assert_eq!(targets, [("Sample.mm", "next", 11)]);
        }
    }
}

#[test]
fn block_imports_yield_to_members_of_a_nearer_class() {
    let src = r#"namespace N { int pulse() { return 1; } }
int run() {
    using N::pulse;
    struct L {
        int pulse() { return 2; }
        int read() { return pulse(); }
        int direct() { return N::pulse(); }
        int again() { using N::pulse; return pulse(); }
    };
    L l;
    return l.read() + pulse();
}
int nested() {
    using N::pulse;
    struct Base { int pulse() { return 3; } };
    struct Child : Base { int inherited() { return pulse(); } };
    struct Empty { int outer() { return pulse(); } };
    struct Callback { int (*pulse)(); int indirect() { return pulse(); } };
    return pulse();
}
int first() { int pulse(int); using N::pulse; return pulse(2); }
int last() { using N::pulse; int pulse(int); return pulse(2); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Child.inherited -> Base.pulse",
                "Empty.outer -> pulse",
                "L.again -> pulse",
                "L.direct -> pulse",
                "L.read -> L.pulse",
                "nested -> pulse",
                "run -> L.read",
                "run -> pulse",
            ]
        );
        assert_eq!(target_lines(&inv), [1, 1, 1, 1, 1, 5, 6, 15]);
    }
}

#[test]
fn using_declarations_do_not_choose_between_competing_imports() {
    let src = r#"namespace A { int pick(int) { return 1; } }
namespace B { int pick(double) { return 2; } }
namespace M {
    using A::pick;
    int early() { return pick(1); }
    using B::pick;
    int mixed() { return pick(1); }
}
int block() { using A::pick; using B::pick; return pick(1); }
int direct() { return B::pick(1.0); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["direct -> pick", "early -> pick"]);
        assert_eq!(target_lines(&inv), [1, 2]);
    }
}

#[test]
fn class_using_keeps_the_derived_method_ahead_of_the_base() {
    let src = r#"struct Base { int read() { return 1; } };
struct Derived : Base {
    using Base::read;
    int read() { return 2; }
    int run() { return read(); }
};
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["Derived.run -> Derived.read"]);
        assert_eq!(target_lines(&inv), [4]);
    }
}

#[test]
fn block_prototypes_constrain_only_calls_in_their_scope() {
    let src = r#"int pulse() { return 1; }
int measure(double) { return 2; }
int take(int n) { return n; }
int hidden() { int pulse(int); return pulse(2); }
int different() { extern int measure(int); return measure(2); }
int matching() { int take(int); return take(2); }
int repeated() { int measure(double); int measure(double n); return measure(2); }
int before() { int n = pulse(); int pulse(int); return n; }
int after() { { int pulse(int); } return pulse(); }
int direct() { int pulse(int); return ::pulse(); }
int callback(int (*pulse)(int)) { return pulse(2); }
int nested() { int pulse(); { int pulse(int); return pulse(2); } }
int later() { int upcoming(int); return upcoming(2); }
int upcoming(int n) { return n; }
namespace N {
    int other() { int pulse(); return pulse(); }
    int take(double) { return 3; }
}
int imported() { using namespace N; int take(int); return take(2); }
int competing() { int take(int); int take(double); return take(2); }
int nearer() {
    int pulse(int);
    struct Child { int pulse() { return 4; } int go() { return pulse(); } };
    Child c;
    return c.go();
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Child.go -> Child.pulse",
                "after -> pulse",
                "before -> pulse",
                "direct -> pulse",
                "imported -> take",
                "later -> upcoming",
                "matching -> take",
                "nearer -> Child.go",
                "repeated -> measure",
            ]
        );
        // Both calls to take must use the global definition, never N::take.
        assert_eq!(target_lines(&inv), [1, 1, 1, 2, 3, 3, 14, 23, 23]);
    }
}

#[test]
fn namespace_prototypes_stop_outer_lookup_from_their_declaration() {
    let src = r#"int pulse() { return 1; }
namespace N {
    int before() { return pulse(); }
    int pulse();
    int run() { return pulse(); }
    int direct() { return ::pulse(); }
    int seed = pulse();
    namespace nested { int inner() { return pulse(); } }
}
namespace N { int reopened() { return pulse(); } }
namespace sibling { int other() { return pulse(); } }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            ["before -> pulse", "direct -> pulse", "other -> pulse"]
        );
    }
}

#[test]
fn namespace_prototypes_pair_only_with_compatible_local_definitions() {
    let src = r#"int pulse() { return 1; }
namespace N {
    static int pulse();
    int run() { return pulse(); }
    int pick(int);
    int uncertain() { return pick(1); }
}
namespace N {
    int pulse() { return 2; }
    int pick() { return 3; }
}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["run -> pulse"]);
        assert_eq!(target_lines(&inv), [9]);
    }
}

#[test]
fn global_prototype_excludes_anonymous_definition_from_qualified_lookup() {
    let src = r#"int pulse();
namespace {
    int pulse() { return 1; }
    int inside() { return pulse(); }
}
int run() { return ::pulse(); }
namespace { int reopened() { return pulse(); } }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["inside -> pulse", "reopened -> pulse"]);
        assert_eq!(target_lines(&inv), [3, 3]);
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                assert_eq!(r.resolution, "exact");
            }
        });
    }
}

#[test]
fn anonymous_namespaces_share_only_their_enclosing_scope() {
    let src = r#"namespace { int pulse() { return 1; } }
namespace N {
    namespace { int pulse() { return 2; } }
    int local() { return pulse(); }
}
namespace N { namespace { int again() { return pulse(); } } }
int outside() { return pulse(); }
int qualified() { return N::pulse(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "again -> pulse",
                "local -> pulse",
                "outside -> pulse",
                "qualified -> pulse"
            ]
        );
        assert_eq!(target_lines(&inv), [1, 3, 3, 3]);
    }
}

#[test]
fn anonymous_namespace_keeps_private_types_and_out_of_line_definitions() {
    let src = r#"namespace {
    int pulse() { return 1; }
    struct Panel { int read(); };
    int Panel::read() { return pulse(); }
    Panel panel;
    int inside() { return panel.read(); }
}
int outside() { Panel p; return p.read(); }
int imported() { return panel.read(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "imported -> read",
                "inside -> read",
                "outside -> read",
                "read -> pulse"
            ]
        );
        assert_eq!(target_lines(&inv), [2, 4, 4, 4]);
    }
}

#[test]
fn qualified_lookup_prefers_direct_declarations_over_private_imports() {
    let src = r#"struct Sensor { int read() { return 1; } };
int source() { return 0; }
int (*pulse)() = source;
namespace {
    int pulse() { return 1; }
    struct Sensor { int read(); };
    int Sensor::read() { return 2; }
    int run() { Sensor s; return s.read(); }
}
int direct() { ::Sensor s; return s.read() + ::pulse(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["direct -> Sensor.read", "run -> read"]);
        assert_eq!(target_lines(&inv), [1, 7]);
    }
}

#[test]
fn static_prototypes_keep_matching_definitions_private() {
    let src = r#"static int pulse();
int pulse() { return 1; }
static int hidden(int);
extern int hidden(int);
int hidden(int x) { return x; }
int local() { return pulse() + hidden(2); }
int visible();
int visible() { return 3; }
static int other(double);
int other(int);
int other(int value) { return value; }
namespace N { static int separate(); }
int separate() { return 4; }
"#;
    let caller = br#"int pulse();
int hidden(int);
int visible();
int other(int);
int separate();
int run() { return pulse() + hidden(2) + visible() + other(3) + separate(); }
"#;
    for full in [false, true] {
        let mut inv = inventory(src, false, full);
        inv.files.push(File {
            id: "file:caller".into(),
            path: "Caller.mm".into(),
            language: "Objective-C++".into(),
            content: caller.to_vec(),
            ..Default::default()
        });
        inv.files[0].cached = true;
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut expected = vec!["local -> hidden", "local -> pulse"];
        if full {
            expected.extend(["run -> other", "run -> separate", "run -> visible"]);
        }
        assert_eq!(calls(&inv), expected);
    }
}

#[test]
fn only_the_global_prototype_can_bind_an_external_definition() {
    let mut inv = inventory(
        r#"int pulse();
namespace { int pulse() { return 1; } }
int direct() { return ::pulse(); }
namespace N { int pulse(); int shadow() { return pulse(); } }
"#,
        false,
        true,
    );
    inv.files.push(File {
        id: "file:other".into(),
        path: "Other.mm".into(),
        language: "Objective-C++".into(),
        content: b"int pulse() { return 2; }".to_vec(),
        ..Default::default()
    });
    inv.files[0].cached = true;
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls(&inv), ["direct -> pulse"]);
    assert_eq!(target_lines(&inv), [1]);
}

#[test]
fn namespace_callbacks_hide_outer_functions_from_their_declaration_across_reopenings() {
    let src = r#"int pulse() { return 1; }
int source() { return 2; }
namespace bay {
    int before() { return pulse(); }
    int (*pulse)() = source;
    int initial() { return pulse(); }
}
namespace dock { int sibling() { return pulse(); } }
namespace bay {
    int reopened() { return pulse(); }
    int direct() { return ::pulse(); }
    namespace inner { int nested() { return pulse(); } }
    struct Gauge { int pulse() { return 3; } int measure() { return pulse(); } };
}
int outside() { return pulse(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Gauge.measure -> Gauge.pulse",
                "before -> pulse",
                "direct -> pulse",
                "outside -> pulse",
                "sibling -> pulse",
            ]
        );
    }
}

#[test]
fn reopened_namespaces_keep_declared_values_but_not_prototype_parameters() {
    let src = r#"int pick(int n) { return n; }
int adjust(int n) { return n + 1; }
struct Local { int read() { return 1; } };
namespace kit {
    namespace sensors {
        int (*pick)(int) = adjust;
        int probe(int adjust);
        Local meter;
    }
}
namespace kit::sensors {
    int sample() { return pick(1) + adjust(2) + meter.read(); }
    int value = pick(3);
}
namespace other::sensors { int fallback() { return pick(4); } }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "fallback -> pick",
                "sample -> Local.read",
                "sample -> adjust"
            ]
        );
    }
}

#[test]
fn bare_calls_search_base_members_before_outer_functions() {
    let src = r#"int pulse() { return 0; }
struct Base { int pulse() { return 1; } };
struct Meter : Base { int read() { return pulse(); } };
struct Gauge : public Meter {
    int sample();
    int direct() { return ::pulse(); }
};
int Gauge::sample() { return pulse(); }
struct Local : Base {
    int read() { return pulse(); }
    int pulse() { return 2; }
};
struct Empty {};
struct Other : Empty { int read() { return pulse(); } };
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Gauge.direct -> pulse",
                "Local.read -> Local.pulse",
                "Meter.read -> Base.pulse",
                "Other.read -> pulse",
                "sample -> Base.pulse"
            ]
        );
    }
}

#[test]
fn inherited_receivers_use_the_field_declaring_scope() {
    let src = r#"struct Outer { int read() { return 0; } };
Outer sensor;
struct Probe { int read() { return 1; } };
namespace kit {
struct Probe { int read() { return 2; } };
struct Base { Probe sensor; };
}
struct Meter : kit::Base { int poll() { return sensor.read(); } };
struct Panel : public Meter {
    int direct() { return this->sensor.read(); }
    int outside();
    int local(Outer &sensor) { return sensor.read(); }
};
int Panel::outside() { return sensor.read(); }
struct Own : Meter { Outer sensor; int poll() { return sensor.read(); } };
struct Empty {};
struct Other : Empty { int poll() { return sensor.read(); } };
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Meter.poll -> Probe.read",
                "Other.poll -> Outer.read",
                "Own.poll -> Outer.read",
                "Panel.direct -> Probe.read",
                "Panel.local -> Outer.read",
                "outside -> Probe.read"
            ]
        );
        // Both types print as Probe. The field uses kit::Probe on line 5.
        assert_eq!(target_lines(&inv), [1, 1, 1, 5, 5, 5]);
    }
}

#[test]
fn uncertain_bases_and_untyped_fields_hide_outer_receivers() {
    let src = r#"struct Probe { int read() { return 1; } };
Probe sensor;
struct Base { decltype(::sensor) sensor; };
struct Derived : Base { int poll() { return sensor.read(); } };
struct Empty {};
using Alias = Empty;
struct Indirect : Alias { int poll() { return sensor.read(); } };
struct Both : Base, Empty { int poll() { return sensor.read(); } };
struct Own : Alias { Probe sensor; int poll() { return sensor.read(); } };
int outside() { return sensor.read(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            ["Own.poll -> Probe.read", "outside -> Probe.read"]
        );
    }
}

#[test]
fn nested_classes_find_enclosing_static_receivers() {
    let src = r#"struct A { int get() { return 1; } };
struct B { int get() { return 2; } };
A x;
struct O {
    struct I {
        int run() { return x.get(); }
        int local(A &x) { return x.get(); }
        int outside();
    };
    struct Own { A x; int run() { return x.get(); } };
    static B x;
};
B O::x;
int O::I::outside() { return x.get(); }
int global() { return x.get(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "I.local -> A.get",
                "I.run -> B.get",
                "Own.run -> A.get",
                "global -> A.get",
                "outside -> B.get"
            ]
        );
    }
}

#[test]
fn enclosing_fields_respect_inheritance_and_hiding() {
    let src = r#"struct Probe { int read() { return 0; } };
Probe sensor;
namespace kit {
    struct Probe { int read() { return 1; } };
    struct Base { static Probe sensor; };
    Probe Base::sensor;
}
struct Outer : kit::Base {
    struct Mid {
        struct Inner { int poll() { return sensor.read(); } };
    };
    struct Hidden {
        static decltype(::sensor) sensor;
        struct Nested { int poll() { return sensor.read(); } };
    };
};
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["Inner.poll -> Probe.read"]);
        assert_eq!(target_lines(&inv), [4]);
    }
}

#[test]
fn nested_classes_cannot_borrow_an_enclosing_object() {
    // In incomplete code, neither a missing object nor an unknown base
    // licenses a guess. Explicit this-> never searches a lexical parent.
    let src = r#"struct A { int get(){return 0;} };
struct B { int get(){return 1;} };
A x;
struct O { B x; struct I { int missing(){return x.get();} }; };
struct P { static B x; struct J { int bad(){return this->x.get();} }; };
struct Q : Unknown { struct K { int unresolved(){return x.get();} }; };
int outside(){return x.get();}
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["outside -> A.get"]);
    }
}

#[test]
fn union_members_stay_in_their_own_scope() {
    let src = r#"int read();
int pulse() { return 0; }
union Cell {
    int read() { return 1; }
    int pulse() { return read(); }
    int local() { return pulse(); }
};
int external() { return read(); }
int global() { return pulse(); }
int typed(Cell &cell) { return cell.read(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            calls(&inv),
            [
                "Cell.local -> Cell.pulse",
                "Cell.pulse -> Cell.read",
                "global -> pulse",
                "typed -> Cell.read"
            ]
        );
    }
}

#[test]
fn unnamed_struct_and_class_methods_keep_distinct_private_scopes() {
    let src = r#"int read();
struct { int read() { return 1; } int local() { return read(); } } cell;
class { public: int read() { return 2; } int inside() { return read(); } } box;
int run() { return read(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["inside -> read", "local -> read"]);
        assert_eq!(target_lines(&inv), [2, 3]);
    }
}

#[test]
fn unnamed_members_do_not_compete_with_a_free_definition() {
    let src = r#"int read() { return 0; }
struct { int read() { return 1; } int local() { return read(); } } cell;
int run() { return read(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["local -> read", "run -> read"]);
        assert_eq!(target_lines(&inv), [1, 2]);
    }
}

#[test]
fn unnamed_union_methods_keep_their_private_scope() {
    let src = r#"int read();
union { int read() { return 1; } int local() { return read(); } } cell;
int run() { return read(); }
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["local -> read"]);
    }
}

#[test]
fn inherited_values_and_uncertain_bases_block_global_fallback() {
    let src = r#"int pulse() { return 0; }
struct Callback { int (*pulse)(); };
struct Meter : Callback { int read() { return pulse(); } };
struct Imported : Missing { int read() { return pulse(); } };
struct First { int pulse() { return 1; } };
struct Second { int pulse() { return 2; } };
struct Both : First, Second { int read() { return pulse(); } };
struct Own : Missing { int read() { return pulse(); } int pulse() { return 3; } };
"#;
    for full in [false, true] {
        let inv = inventory(src, false, full);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls(&inv), ["Own.read -> Own.pulse"]);
    }
}

#[test]
fn outer_values_hide_only_more_distant_callables() {
    let src = r#"int pulse;
struct Meter {
    int pulse() { return 1; }
    int read() { return pulse(); }
    int indirect(int (*pulse)()) { return pulse(); }
};
struct Gauge : Meter { int sample() { return pulse(); } };
namespace panel {
    int pulse() { return 2; }
    int measure() { return pulse(); }
}
"#;
    for suffix in [
        "",
        "@implementation Panel\n- (int)value { return 3; }\n@end\n",
    ] {
        for full in [false, true] {
            let inv = inventory(&format!("{src}{suffix}"), false, full);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            assert_eq!(
                calls(&inv),
                [
                    "Gauge.sample -> Meter.pulse",
                    "Meter.read -> Meter.pulse",
                    "measure -> pulse"
                ]
            );
        }
    }
}

#[test]
fn callback_fields_hide_free_functions_throughout_the_class() {
    let field = "int (*signal)() = other;";
    for (before, after) in [(field, ""), ("", field)] {
        let src = format!(
            "int signal() {{ return 1; }}
int other() {{ return 2; }}
class Switch {{
public:
    {before}
    int press() {{ return signal(); }}
    int direct() {{ return ::signal(); }}
    {after}
}};
struct Button {{ int press() {{ return signal(); }} }};"
        );
        for full in [false, true] {
            let inv = inventory(&src, false, full);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            assert_eq!(
                calls(&inv),
                ["Button.press -> signal", "Switch.direct -> signal"]
            );
        }
    }
}

#[test]
fn member_values_shadow_file_values_but_not_parameters_or_locals() {
    let inv = inventory(
        r#"struct Outer { int read() { return 1; } };
struct Inner { int read() { return 2; } };
Outer sensor;
struct Rack {
    int poll() { return sensor.read(); }
    int local() { Outer sensor; return sensor.read(); }
    int param(Outer &sensor) { return sensor.read(); }
    int external();
    Inner sensor;
};
int Rack::external() { return sensor.read(); }
int outside() { return sensor.read(); }
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "Rack.local -> Outer.read",
            "Rack.param -> Outer.read",
            "Rack.poll -> Inner.read",
            "external -> Inner.read",
            "outside -> Outer.read"
        ]
    );
}

#[test]
fn inline_methods_in_structs_and_classes_keep_typed_messages() {
    for head in [
        "struct Reader {",
        "struct Reader { public:",
        "class Reader { public:",
    ] {
        let src = format!(
            r#"@interface Lamp
- (int)level;
@end
@implementation Lamp
- (int)level {{ return 4; }}
@end
{head}
    int read(Lamp *lamp) {{ return [lamp level]; }}
}};
"#
        );
        let inv = inventory(&src, false, true);
        assert!(inv.failures.is_empty(), "{head} {:?}", inv.failures);
        assert_eq!(calls(&inv), ["Reader.read -> Lamp.level"]);
        let bad = inventory(&src.replace("[lamp level]", "[lamp level"), false, true);
        assert!(bad.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
        assert!(calls(&bad).is_empty());
    }
}

#[test]
fn native_method_parameters_and_qualified_ivars_keep_their_owners() {
    let src = r#"struct Lens { int adjust() const { return 1; } };
namespace kit { struct Lens { int adjust() const { return 2; } }; }
@interface Camera { kit::Lens lens; }
- (int)sample;
- (int)copy:(Lens)lens;
- (int)ref:(const Lens &)lens;
- (int)pointer:(Lens *)lens;
@end
@implementation Camera
- (int)sample { return lens.adjust(); }
- (int)copy:(Lens)lens { return lens.adjust(); }
- (int)ref:(const Lens &)lens { return lens.adjust(); }
- (int)pointer:(Lens *)lens { return lens->adjust(); }
@end
"#;
    let inv = inventory(src, false, true);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "Camera.copy: -> Lens.adjust",
            "Camera.pointer: -> Lens.adjust",
            "Camera.ref: -> Lens.adjust",
            "Camera.sample -> Lens.adjust"
        ]
    );
    assert_eq!(target_lines(&inv), [1, 1, 1, 2]);
}

#[test]
fn qualified_reference_parameters_keep_each_selector_part_and_reject_incomplete_types() {
    let src = r#"struct Lens { int adjust() const { return 1; } };
namespace kit { struct Lens { int adjust() const { return 2; } }; }
@interface Camera
- (int)read:(kit :: Lens /* source */ &)a also:(::Lens *)b;
@end
@implementation Camera
- (int)read:(kit :: Lens /* source */ &)a also:(::Lens *)b { return a.adjust() + b->adjust(); }
@end
"#;
    let inv = inventory(src, false, true);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls(&inv), ["Camera.read:also: -> Lens.adjust"; 2]);
    assert_eq!(target_lines(&inv), [1, 2]);
    for bad in ["kit::", "Lens & &"] {
        let damaged = inventory(&src.replace("kit :: Lens /* source */ &", bad), false, true);
        assert!(
            damaged.failures.iter().any(|d| d.code == "E_PARSE_ERROR"),
            "{bad}"
        );
    }
}

#[test]
fn audit_macros_keep_interfaces_extensions_and_message_sites() {
    let src = r#"#import "Sensor.h"
NS_ASSUME_NONNULL_BEGIN
@interface Sensor
- (int)read;
@end
NS_ASSUME_NONNULL_END
NS_HEADER_AUDIT_BEGIN(nullability, sendability)
@interface Sensor ()
- (int)level;
@end
NS_HEADER_AUDIT_END(nullability, sendability)
@implementation Sensor
- (int)level { return 3; }
- (int)read { return [self level]; }
@end
"#;
    let control = inventory(src, true, true);
    let mixed = inventory(src, false, true);
    assert!(control.failures.is_empty(), "{:?}", control.failures);
    assert!(mixed.failures.is_empty(), "{:?}", mixed.failures);
    assert_eq!(symbols(&mixed), symbols(&control));
    assert_eq!(mixed.files[0].symbols.len(), 5);
    assert_eq!(calls(&mixed), ["Sensor.read -> Sensor.level"]);
    assert_eq!(target_lines(&mixed), [13]);
}

#[test]
fn preprocessing_keeps_only_live_calls_in_projected_method_bodies() {
    let src = r#"#define RESERVE(name, type) static type *name
RESERVE(buffer, int *);
#if 0
int disabled() { return 2; }
#else
int enabled() { return 1; }
#endif
@implementation Screen
- (int)read {
#if 0
    return disabled();
#else
    return enabled();
#endif
}
@end
"#;
    let inv = inventory(src, false, true);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(!symbols(&inv).iter().any(|s| s.1 == "disabled"));
    assert_eq!(calls(&inv), ["Screen.read -> enabled"]);
    assert_eq!(target_lines(&inv), [6]);
    let broken = inventory(&src.replace("enabled();", "enabled(;"), false, true);
    assert!(broken.failures.iter().any(|f| f.code == "E_PARSE_ERROR"));
    let value = inventory(
        &src.replace("static type *name", "int name = type"),
        false,
        true,
    );
    assert!(value.failures.iter().any(|f| f.code == "E_PARSE_ERROR"));
}

#[test]
fn namespace_initializers_search_outwards_and_honor_explicit_global_scope() {
    for (expression, line) in [("pick()", 3), ("::pick()", 1), ("fallback()", 2)] {
        let src = format!(
            "int pick() {{ return 1; }}\nint fallback() {{ return 2; }}\n\
             namespace tray {{ int pick(int x = 3) {{ return x; }}\n\
             namespace inner {{ int value = {expression}; }} }}"
        );
        let inv = inventory(&src, false, true);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(target_lines(&inv), [line], "{expression}");
    }
    let inv = inventory(
        "int pick() { return 0; } namespace tray {
            int pick(int x = 1) { return x; }
            int pick(double x = 2) { return x; }
            int value = pick();
        }",
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(calls(&inv).is_empty());
}

#[test]
fn local_classes_keep_their_declaring_block_and_do_not_capture_outer_receivers() {
    let src = r#"struct T { int get() { return 1; } };
int run() {
    T before;
    struct T { int get() { return 2; } };
    T x;
    return before.get() + x.get();
}
int nested() {
    struct T { int get() { return 3; } };
    int n;
    {
        struct T { static int get() { return 4; } };
        ::T global;
        n = T::get() + global.get();
    }
    T x;
    return n + x.get();
}
int indirect(int (*callback)()) {
    struct T { int (*get)(); };
    T x{callback};
    return x.get();
}
int outside() { T x; return x.get(); }
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "nested -> T.get:1",
            "nested -> T.get:12",
            "nested -> T.get:9",
            "outside -> T.get:1",
            "run -> T.get:1",
            "run -> T.get:4",
        ]
    );
}

#[test]
fn local_class_members_resolve_types_from_their_lexical_owner() {
    let src = r#"struct T { int get() { return 1; } };
int run() {
    struct T { int get() { return 2; } };
    struct Holder {
        T field;
        int read() { return field.get(); }
        int call() { return read(); }
    };
    struct Inner {
        int use() { T x; return x.get(); }
        struct T { int get() { return 3; } };
    };
    Holder h;
    Inner inner;
    return h.call() + inner.use();
}
int deeper() {
    struct T { int get() { return 4; } };
    {
        struct Reader { T x; int read() { return x.get(); } };
        struct Wrapper {
            struct T { int get() { return 5; } };
            int read() { T x; return x.get(); }
        };
        Reader a;
        Wrapper b;
        return a.read() + b.read();
    }
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "Holder.call -> Holder.read:6",
            "Holder.read -> T.get:3",
            "Inner.use -> T.get:11",
            "Reader.read -> T.get:18",
            "Wrapper.read -> T.get:22",
            "deeper -> Reader.read:20",
            "deeper -> Wrapper.read:23",
            "run -> Holder.call:7",
            "run -> Inner.use:10",
        ]
    );
}

#[test]
fn local_class_members_precede_enclosing_values_but_yield_to_method_locals() {
    let src = r#"struct A { int get() { return 1; } };
struct B { int get() { return 2; } };
int run(){A x;struct L{B x;int read(){return x.get();}};L l;return l.read();}
int outer(A x, int (*step)()) {
    struct Base { B x; };
    struct Child : Base {
        int inherited() { return x.get(); }
        int parameter(A x) { return x.get(); }
        int local() { A x; return x.get(); }
        int call() { return step(); }
        int step() { return this->x.get(); }
    };
    struct Callback { int (*get)(); };
    struct Unknown { Callback x; int indirect() { return x.get(); } };
    return x.get();
}
int enclosing() {
    static A x;
    struct Saved { int read() { return x.get(); } };
    struct Nearer { int read() { return x.get(); } B x; };
    return x.get();
}
"#;
    assert_eq!(
        calls_with_target_lines(src),
        [
            "Child.call -> Child.step:11",
            "Child.inherited -> B.get:2",
            "Child.local -> A.get:1",
            "Child.parameter -> A.get:1",
            "Child.step -> B.get:2",
            "L.read -> B.get:2",
            "Nearer.read -> B.get:2",
            "Saved.read -> A.get:1",
            "enclosing -> A.get:1",
            "outer -> A.get:1",
            "run -> L.read:3",
        ]
    );
}

#[test]
fn local_class_messages_belong_only_to_the_innermost_callable() {
    let inv = inventory(
        r#"@implementation Light
- (int)before { return 1; }
- (int)level { return 2; }
- (int)after { return 3; }
@end
int outer(Light *light) {
    int n = [light before];
    struct Local { int get(Light *lamp) { return [lamp level]; } };
    return n + [light after];
}
"#,
        false,
        true,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(
        calls(&inv),
        [
            "Local.get -> Light.level",
            "outer -> Light.after",
            "outer -> Light.before"
        ]
    );
}

#[test]
fn depth_diagnostics_preserve_syntax_errors_from_either_grammar() {
    // Only a tree past the actual walk limit exercises both diagnostics.
    // A return makes the innermost braces a statement block. Empty nested
    // braces can parse as an initializer with a missing semicolon.
    let depth = super::LIMIT as usize;
    let prefix = format!(
        "int safe() {{ return 7; }}\nvoid deep() {{ {} return;{} }}\n",
        "{\n".repeat(depth),
        "}\n".repeat(depth)
    );
    for suffix in ["", "int damaged( {", "@interface Damaged\n- (int)read;"] {
        let inv = inventory(&format!("{prefix}{suffix}"), false, true);
        assert!(symbols(&inv).iter().any(|s| s.1 == "safe"));
        let [failure] = inv.failures.as_slice() else {
            panic!("{:?}", inv.failures);
        };
        if suffix.is_empty() {
            assert_eq!(failure.code, "E_PARSE_DEPTH_EXCEEDED");
            assert_eq!(failure.detail, format!("AST nesting exceeded the {depth}-level walk limit; declarations nested deeper than that were not extracted"));
        } else {
            assert_eq!(failure.code, "E_PARSE_ERROR");
            let line = 2 * depth + if suffix.starts_with('@') { 4 } else { 3 };
            assert!(
                failure.detail.contains(&format!("line {line} column ")),
                "{}",
                failure.detail
            );
            assert!(failure.detail.ends_with(&format!("; AST nesting also exceeded the {depth}-level walk limit, so declarations nested deeper than that were not extracted")));
        }
    }
}
