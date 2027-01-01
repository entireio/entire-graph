//! Differential cases for nested JVM declarations and overload selection.
use super::*;

fn relations(sources: &[(&str, &str)]) -> Vec<(String, usize, usize)> {
    with_confidence(sources)
        .into_iter()
        .map(|(edge, _)| edge)
        .collect()
}

type Edge = (String, usize, usize);

fn with_confidence(sources: &[(&str, &str)]) -> Vec<(Edge, f64)> {
    let mut inv = Inventory {
        full: true,
        files: sources
            .iter()
            .map(|&(path, text)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: if path.ends_with(".kt") {
                    "Kotlin"
                } else {
                    "Java"
                }
                .into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut lines: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|file| &file.symbols)
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    for (index, file) in inv.files.iter().enumerate() {
        lines.insert(file.id.clone(), index + 1);
    }
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if let (Some(&from), Some(&to)) = (lines.get(&r.from_id), lines.get(&r.to_id)) {
                edges.push(((r.kind.to_string(), from, to), r.confidence));
            }
        },
        None,
    );
    edges
}

#[test]
fn phase1_jvm_inherited_callback_compatibility() {
    let edges = relations(&[
        (
            "q/View.java",
            r#"package q;
import java.util.concurrent.Executor;
public interface View {
    interface Callback { void run(); }
    void subscribe(Executor e, Callback cb);
}"#,
        ),
        (
            "q/ViewImpl.java",
            r#"package q;
import java.util.concurrent.Executor;
public class ViewImpl implements View {
    public void subscribe(Executor e, Callback cb) {}
}"#,
        ),
        (
            "s/Services.java",
            r#"package s;
import q.View;
import q.ViewImpl;
import java.util.concurrent.ExecutorService;
class Services {
    static ExecutorService direct() { return null; }
    void use(ViewImpl view) {
        view.subscribe(Services.direct(), new View.Callback() {
            public void run() {}
        });
    }
}"#,
        ),
    ]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    // javac chooses ViewImpl.subscribe. Keep the previous inherited
    // endpoint until callback type identity can distinguish the override.
    assert!(has("CALLS", 7, 5), "{edges:?}");
    assert!(!has("CALLS", 7, 4));
}

#[test]
fn phase1_jvm_unknown_prefix_compatibility() {
    let edges = relations(&[(
        "Dynamic.java",
        r#"class Dynamic {
    static String key() { return "k"; }
    static void write(String format, Object... args) {}
    static void write(Throwable cause, String format, Object... args) {}
    static void test() {
        Dynamic.write("a" + "b", Constants.K, Dynamic.key());
    }
}
class Constants { static final String K = "k"; }"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    // javac chooses the String prefix. Preserve the prior fixed-arity
    // endpoint when the concatenation and constant types are unavailable.
    assert!(has("CALLS", 5, 4), "{edges:?}");
    assert!(!has("CALLS", 5, 3));
}

#[test]
fn phase1_jvm_anonymous_scope() {
    let edges = relations(&[(
        "lexical.java",
        r#"class Asset {
    int field;
    static int staticCall() { return 0; }
    int read() { return 1; }
}
class Host {
    static void extra() {}
    Runnable create(Asset a) {
        return new Runnable() {
            public void run() {
                a.field = a.read();
                extra();
                Asset.staticCall();
                new Asset();
            }
        };
    }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(!edges.iter().any(|(kind, line, _)| *line == 8
        && matches!(
            kind.as_str(),
            "CALLS" | "CONSTRUCTS" | "WRITES_FIELD" | "READS_FIELD" | "ACCESSES"
        )));
    assert!(has("CONSTRUCTS", 10, 1));
    assert!(has("CALLS", 10, 3));
    assert!(has("CALLS", 10, 7));
}

#[test]
fn phase1_jvm_override_and_cast() {
    let edges = relations(&[(
        "owners.java",
        r#"interface Port { int get(); }
abstract class Base implements Port {
    public abstract int get();
    static Base make() {
        return new Base() {
            public int get() { return 42; }
        };
    }
}
class Impl extends Base {
    public int get() { return 7; }
}
class Use {
    int read(Base item) { return item.get(); }
    int direct(Impl item) { return item.get(); }
    int cast(Object x) { return ((Base)x).get(); }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(has("OVERRIDES", 3, 1));
    assert!(has("OVERRIDES", 11, 3));
    assert!(!has("OVERRIDES", 6, 1));
    assert!(!has("CALLS", 4, 3));
    assert!(has("CALLS", 14, 3));
    assert!(has("CALLS", 15, 11));
    assert!(has("CALLS", 16, 3));
}

#[test]
fn phase1_jvm_local_and_result() {
    let edges = relations(&[(
        "local.java",
        r#"class Task {
    int send(String s) { return 1; }
    int send(int n) { return n; }
}
class Helper {
    String key() { return "ok"; }
    int forward(Task task, Helper other) { return task.send(other.key()); }
    int nested() {
        class Child { int apply() { return new Task().send(5); } }
        return 0;
    }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(has("CALLS", 7, 2));
    assert!(!has("CALLS", 8, 9));
    assert!(!has("CONSTRUCTS", 8, 1));
    assert!(has("CALLS", 9, 3));
}

#[test]
fn phase1_jvm_result_varargs() {
    let edges = relations(&[(
        "overload.java",
        r#"class Query {
    static Query leaf() { return null; }
    static Query join(Query... parts) { return null; }
    static Query join(java.util.List<Query> parts, Integer weight) { return null; }
    static Query use() { return Query.join(Query.leaf(), Query.leaf()); }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(has("CALLS", 5, 3));
    assert!(!has("CALLS", 5, 4));
}

#[test]
fn phase1_jvm_annotation_element() {
    if !crate::next::enabled() {
        return;
    }
    let edges = relations(&[(
        "ann.java",
        r#"@interface Spec {
    Mode mode();
    int one() default 1;
    int two() default 2;
}
enum Mode { A, B }
class Reader {
    Mode read(Spec s) { return s.mode(); }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert_eq!(has("CALLS", 8, 2), crate::next::selected("Java"));
}

#[test]
fn phase1_jvm_kotlin_literals() {
    let edges = relations(&[
        (
            "Factory.kt",
            r#"class Other { fun icon() = 3 }
class Third { fun icon() = 4 }
fun pick(x: Int): Other = Other()
fun pick(x: String): Third = Third()
fun overloaded() { val Fallback = pick(1); Fallback.icon() }"#,
        ),
        (
            "OverK.kt",
            r#"class OverK {
    fun run(s: String) {
        a()
    }
    fun run(x: Int, y: Int) {
        b()
    }
    fun a() {
    }
    fun b() {
    }
    fun c1() {
        run("x")
    }
    fun c2() {
        run(1, 2)
    }
}"#,
        ),
    ]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    let typed = crate::next::selected("Kotlin");
    assert_eq!(has("CALLS", 5, 3), typed);
    assert_eq!(has("CALLS", 5, 4), !typed);
    assert_eq!(has("CALLS", 12, 2), typed);
    assert_eq!(has("CALLS", 12, 5), !typed);
    assert!(has("CALLS", 15, 5));
}

#[test]
fn phase1_jvm_nested_annotation_declarations() {
    if !crate::next::selected("Java") {
        return;
    }
    let edges = relations(&[(
        "Outer.java",
        r#"@interface Outer {
    @interface Item {
        String value() default "";
        int count() default 2;
        Mode mode() default Mode.A;
    }
}
enum Mode { A, B }
class User {
    Mode read(Outer.Item item) { return item.mode(); }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(!edges
        .iter()
        .any(|(kind, from, _)| *from == 1 && kind == "CALLS"));
    assert!(has("CALLS", 10, 5), "{edges:?}");
    assert!(has("READS_FIELD", 5, 8));
    assert!(!has("READS_FIELD", 1, 8));
}

#[test]
fn phase1_jvm_annotation_visibility() {
    if !crate::next::selected("Java") {
        return;
    }
    let edges = relations(&[
        (
            "other/String.java",
            r#"package other;
class String {}"#,
        ),
        (
            "sample/Config.java",
            r#"package sample;
class Config {
    static final int CAP = 100;
    @interface Defaults {
        int limit() default CAP;
        String value();
        String[] tags();
    }
}"#,
        ),
    ]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(!has("USES_TYPE", 6, 2));
    assert!(!has("USES_TYPE", 7, 2));
    assert!(has("READS_FIELD", 4, 3), "{edges:?}");
}

#[test]
fn phase1_jvm_dollar_import() {
    let edges = relations(&[
        (
            "app/Use.java",
            r#"package app;
import model.$Guard;
import static model.$Guard.check;
class Use {
    int run($Guard g) { check(); return g.id(); }
}"#,
        ),
        (
            "model/$Guard.java",
            r#"package model;
public class $Guard {
    public static void check() {}
    public int id() { return 1; }
}"#,
        ),
    ]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert_eq!(
        has("IMPORTS", 1, 2),
        crate::next::use_family("Java"),
        "{edges:?}"
    );
}

#[test]
fn phase1_jvm_derived_edges() {
    let edges = relations(&[
        (
            "app/AssetTest.java",
            r#"package app;
import model.Asset;
public class AssetTest {
    public void testRun() {
        class Inner {
            void go() {
                Asset local = new Asset();
                local.value = local.read();
            }
        }
    }
    public void testActual() {
        class Inner {
            void go() { new Asset(); }
        }
        new Asset();
    }
}"#,
        ),
        (
            "model/Asset.java",
            r#"package model;
public class Asset {
    public int value;
    public int read() { return value; }
}"#,
        ),
    ]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(!has("TESTS", 4, 2));
    assert!(!has("CONSTRUCTS", 4, 2));
    assert!(has("TESTS", 12, 2));
    assert!(has("CONSTRUCTS", 12, 2));
    assert!(has("WRITES_FIELD", 6, 3));
    assert!(!has("WRITES_FIELD", 4, 3));
}

#[test]
fn phase1_jvm_cast_implementation() {
    let edges = relations(&[(
        "Chain.java",
        r#"interface Task { void run(); }
class Worker implements Task {
    public void run() {}
}
class Chain {
    static Chain of() { return null; }
    Task task() { return null; }
    void run(Object raw) { ((Task)raw).run(); }
    void invoke() { Chain.of().task().run(); }
    void take(String s) {}
    void take(int id) {}
    void forward(Object x) { take(x.toString()); }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(has("CALLS", 8, 1));
    assert!(has("CALLS", 8, 3));
    assert!(has("CALLS", 9, 1));
    assert!(has("CALLS", 12, 10));
    assert!(!has("CALLS", 12, 11));
}

#[test]
fn phase1_jvm_nested_shadow() {
    let edges = relations(&[(
        "Shadow.java",
        r#"class Shadow {
    int value;
    static class Pair { Shadow child; }
    void update(Shadow obj) {
        obj.value = 8;
        Runnable r = new Runnable() {
            public void run() { Pair obj = new Pair(); obj.child = new Shadow(); }
        };
    }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(has("WRITES_FIELD", 4, 2));
    assert!(!has("WRITES_FIELD", 4, 3));
    assert!(has("WRITES_FIELD", 7, 3));
}

#[test]
fn phase1_jvm_inherited_object_method() {
    let edges = relations(&[(
        "Empty.java",
        r#"interface Tag {
    default Tag singleton() { return new Tag() {
        public String toString() { return "singleton"; }
    }; }
}
class Label implements Tag {
    public String toString() {return "";}
}
class Use {
    Tag t;
    public String toString() { return t.toString(); }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(!has("CALLS", 11, 3));
    assert!(!has("CALLS", 11, 7));
}

#[test]
fn phase1_jvm_anonymous_field_receiver() {
    let edges = relations(&[(
        "Algo.java",
        r#"abstract class Op { abstract int apply(); }
class Algo extends Op {
    static final Algo target = new Algo();
    static final Op wrapper = new Op() {
        int apply() { return target.apply(); }
    };
    final int apply() { return 7; }
}
class Client {
    static final Op second = new Op() {
        int apply() { return Algo.target.apply(); }
    };
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(has("CALLS", 4, 7));
    assert!(has("CALLS", 5, 7));
    assert!(has("CALLS", 10, 7));
    assert!(has("CALLS", 11, 7));
    assert!(!has("CALLS", 11, 5));
    assert!(has("OVERRIDES", 7, 1));
    assert!(!has("OVERRIDES", 5, 1));
}

#[test]
fn phase1_jvm_dollar_call() {
    let edges = relations(&[(
        "Service.java",
        r#"class $Service {
    static void $run() {}
    void work() {}
}
class Service {
    void use($Service $s) {
        $Service.$run();
        $s.work();
    }
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(has("CALLS", 6, 2));
    assert!(has("CALLS", 6, 3));
}

#[test]
fn phase1_jvm_nested_interface() {
    let edges = relations(&[(
        "Sequence.java",
        r#"interface Reader { void invoke(); }
class Sequence {
    Reader result() { return null; }
    void call(Sequence seq) { seq.result().invoke(); }
    void again(Sequence seq) {
        Runnable nested = new Runnable() {
            public void run() { Reader r = seq.result(); r.invoke(); }
        };
    }
}
class Leaf implements Reader {
    public void invoke() {}
}"#,
    )]);
    let has = |kind: &str, from, to| edges.contains(&(kind.to_owned(), from, to));
    assert!(has("CALLS", 4, 1));
    assert!(has("CALLS", 7, 1));
    assert!(has("CALLS", 7, 12));
    assert!(!has("CALLS", 5, 12));
    assert!(!has("CALLS", 5, 1));
    assert!(!has("CALLS", 5, 3));
}

#[test]
fn phase1_jvm_direct_receiver() {
    let edges = with_confidence(&[(
        "Outer.java",
        r#"class Outer {
    void call() {}
    void site() {
        Runnable r = new Runnable() {
            public void run() { call(); }
        };
        Outer obj = new Outer();
        obj.call();
    }
}"#,
    )]);
    assert!(edges.contains(&(("CALLS".into(), 3, 2), 0.85)), "{edges:?}");
    assert!(edges.contains(&(("CALLS".into(), 5, 2), 0.92)), "{edges:?}");
}

#[test]
fn phase1_jvm_result_evidence() {
    let edges = with_confidence(&[(
        "Pipeline.java",
        r#"class Reader {
    void consume() {}
}
class Pipeline {
    static boolean flag() { return true; }
    static String text() { return ""; }
    static Reader choose(boolean flag) { return null; }
    static String choose(String value) { return ""; }
    static void send(String value, boolean ok) {}
    static void send(int number, boolean ok) {}
    void invoke() {
        Pipeline.choose(Pipeline.flag()).consume();
        Pipeline.send("hello", Pipeline.flag());
    }
}"#,
    )]);
    assert!(
        edges.contains(&(("CALLS".into(), 11, 7), 0.78)),
        "{edges:?}"
    );
    assert!(
        edges.contains(&(("CALLS".into(), 11, 2), 0.78)),
        "{edges:?}"
    );
    assert!(
        edges.contains(&(("CALLS".into(), 11, 9), 0.78)),
        "{edges:?}"
    );
}

#[test]
fn phase1_jvm_annotation_classes() {
    if !crate::next::selected("Java") {
        return;
    }
    let rows = relations(&[(
        "Example.java",
        r#"@interface Flag {
    class Validator {
        void init() {}
        boolean valid() { return true; }
    }
    enum Mode {
        A;
        String nameOf() { return "a"; }
    }
    class Processor {
        void run() { use(Mode.A.nameOf()); }
        void use(String s) {}
    }
}"#,
    )]);
    assert!(!rows
        .iter()
        .any(|(kind, from, _)| kind == "CALLS" && *from == 1));
    assert!(rows.contains(&("CALLS".into(), 11, 12)));
    assert!(rows.contains(&("CALLS".into(), 11, 8)));
}

#[test]
fn phase1_jvm_annotation_static_import() {
    if !crate::next::selected("Java") {
        return;
    }
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Example.java".into(),
            path: "Example.java".into(),
            language: "Java".into(),
            content: br#"import static java.util.Objects.requireNonNull;
@interface Flag {
    class Processor {
        Object process(Object value) { return requireNonNull(value); }
    }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut owners = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && r.to_id.ends_with("java.util.Objects.requireNonNull") {
                owners.push(r.from_id.to_string());
            }
        },
        None,
    );
    assert_eq!(owners.len(), 1);
    assert!(owners[0].ends_with("Flag.Processor.process"));
}

#[test]
fn java_reference_sites_keep_calls_and_reject_hidden_methods() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Task.java".into(),
            path: "Task.java".into(),
            language: "Java".into(),
            content: br#"class Task {
    static void run() {}
    static void choose(int x) {}
    static void choose(String x) {}
}
class Use {
    Runnable pick(Other[] items) {
        for (Other Task : items) { Runnable hidden = Task::run; }
        Task.run();
        return Task::run;
    }
    void other() { accept(Task::choose); }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut uses = Vec::new();
    let mut called = false;
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "X-ENTIRE:REFERENCES" {
                uses.push((r.to_id, r.evidence));
            } else if r.kind == "CALLS" && r.to_id.ends_with("Task.run") {
                called = true;
            }
        },
        None,
    );
    assert!(called);
    assert_eq!(uses.len(), 1);
    assert!(uses[0].0.ends_with("Task.run"));
    assert_eq!(uses[0].1.len(), 1);
    assert_eq!(uses[0].1[0].start_line, 10);
}

#[test]
fn java_reference_sites_follow_bindings_and_inheritance() {
    let mut refs: Vec<_> = relations(&[
        ("p/Tool.java", "package p;\npublic class Tool {\n public static void run() {}\n public static class Nested {\n public static void go() {}\n }\n}"),
        ("q/Use.java", r#"package q;
import p.*;
class Sibling { class Tool {} }
class Use {
    Runnable pick(Object x) {
        if (x instanceof Other Tool) return Tool::run;
        return Tool::run;
    }
    Runnable nested() { return Tool.Nested::go; }
}
class Base<T> { void read(T x) {} }
class Child extends Base<String> {
    static class T {}
    void read(T x) {}
    void use() { take(this::read); }
}
class UnknownBase extends External {
    Runnable pick() { return Tool::run; }
}"#),
    ]).into_iter().filter(|(kind,_,_)|kind=="X-ENTIRE:REFERENCES").map(|(_,from,to)|(from,to)).collect();
    refs.sort_unstable();
    assert_eq!(refs, [(5, 3), (9, 5)]);
}

#[test]
fn java_reference_sites_choose_nearest_member_type() {
    let mut refs: Vec<_> = relations(&[(
        "Use.java",
        r#"class Tool { static void work() {} }
class Use {
    static class Tool { static void work() {} }
    Runnable outer() { return Tool::work; }
    class Child {
        Runnable inheritedScope() { return Tool::work; }
    }
    class Inner {
        class Tool { static void work() {} }
        Runnable inner() { return Tool::work; }
    }
}
class Peer { Runnable top() { return Tool::work; } }"#,
    )])
    .into_iter()
    .filter(|(kind, _, _)| kind == "X-ENTIRE:REFERENCES")
    .map(|(_, from, to)| (from, to))
    .collect();
    refs.sort_unstable();
    assert_eq!(refs, [(4, 3), (6, 3), (10, 9), (13, 1)]);
}

#[test]
fn java_reference_sites_distinguish_loop_headers_and_bodies() {
    let mut refs: Vec<_> = relations(&[(
        "Scope.java",
        r#"class Tool { static void work() {} }
class Other { void work() {} }
class Scope {
    void header() { for (var Tool : values(Tool::work)) {} }
    void body(Other[] items) { for (Other Tool : items) take(Tool::work); }
    void hidden(Other Tool) { for (var item : values(Tool::work)) {} }
    void positive(Object x) { for (; x instanceof Other Tool; take(Tool::work)) take(Tool::work); }
    void negative(Object x) { for (; !(x instanceof Other Tool); ) take(Tool::work); }
    void after(Object x) { for (; !(x instanceof Other Tool); ) {} take(Tool::work); }
    void exit(Object x) { while (!(x instanceof Other Tool)) { break; } take(Tool::work); }
}"#,
    )])
    .into_iter()
    .filter(|(kind, _, _)| kind == "X-ENTIRE:REFERENCES")
    .map(|(_, from, to)| (from, to))
    .collect();
    refs.sort_unstable();
    assert_eq!(refs, [(4, 1), (8, 1), (10, 1)]);
}

#[test]
fn java_reference_sites_obey_resource_and_pattern_boundaries() {
    let mut references:Vec<_>=relations(&[("Flow.java", r#"class Tool { static void work() {} }
class Flow {
    void before() { try (R a=open(Tool::work); R Tool=open()) {} }
    void after() { try (R Tool=open(); R a=open(Tool::work)) { take(Tool::work); } }
    void caught() { try (R Tool=open()) {} catch(E ex) { take(Tool::work); } }
    void cleanup() { try (R Tool=open()) {} finally { take(Tool::work); } }
    void nested() { try (R Tool=open()) { try (R b=open()) {} finally { take(Tool::work); } } }
    void label(Object x) { a: b: while (!(x instanceof Item Tool)) {} take(Tool::work); }
    void escape(Object x) { a: while (!(x instanceof Item Tool)) { for (;;) break a; } take(Tool::work); }
    void inner(Object x) { a: do { while (ok()) break; } while (!(x instanceof Item Tool)); take(Tool::work); }
    void guard(Object x) { a: if (!(x instanceof Item Tool)) break a; take(Tool::work); }
    void shadow(Object x) { a: if (!(x instanceof Item Tool)) return; take(Tool::work); }
}"#)]).into_iter().filter(|(kind,_,_)|kind=="X-ENTIRE:REFERENCES").map(|(_,from,to)|(from,to)).collect();
    references.sort_unstable();
    assert_eq!(references, [(3, 1), (5, 1), (6, 1), (9, 1), (11, 1)]);
}

#[test]
fn java_reference_sites_require_matching_inherited_signatures() {
    let mut uses: Vec<_> = relations(&[(
        "Check.java",
        r#"import java.util.function.*;
class Parent { public boolean equals(String value) { return true; } }
class Check extends Parent {
    @Override public boolean equals(Object value) { return false; }
    Predicate<String> bound() { return this::equals; }
    BiPredicate<Check,String> unbound() { return Check::equals; }
}
class Base<T> {
    public void work(T x) {}
    private void work(int x) {}
}
class Child extends Base<String> {
    @Override public void work(String x) {}
    Consumer<String> pick() { return this::work; }
    BiConsumer<Child,String> next() { return Child::work; }
}"#,
    )])
    .into_iter()
    .filter(|(kind, _, _)| kind == "X-ENTIRE:REFERENCES")
    .map(|(_, from, to)| (from, to))
    .collect();
    uses.sort_unstable();
    assert_eq!(uses, [(14, 13), (15, 13)]);
}

#[test]
fn java_reference_sites_preserve_qualified_parameter_identity() {
    let uses: Vec<_> = relations(&[
        (
            "p/Outer.java",
            "package p;\npublic class Outer { public static class Arg {} }",
        ),
        (
            "q/Outer.java",
            "package q;\npublic class Outer { public static class Arg {} }",
        ),
        (
            "p/Base.java",
            r#"package p;
public class Base {
    public void put(Outer.Arg arg) {}
    public void keep(p.Outer.Arg arg) {}
}"#,
        ),
        (
            "q/Child.java",
            r#"package q;
import p.Base;
import java.util.function.Consumer;
class Child extends Base {
    public void put(Outer.Arg arg) {}
    @Override public void keep(p.Outer.Arg arg) {}
    Consumer<p.Outer.Arg> inherited() { return this::put; }
    Consumer<p.Outer.Arg> direct() { return this::keep; }
}"#,
        ),
    ])
    .into_iter()
    .filter(|(kind, _, _)| kind == "X-ENTIRE:REFERENCES")
    .map(|(_, from, to)| (from, to))
    .collect();
    assert_eq!(uses, [(8, 6)]);
}
