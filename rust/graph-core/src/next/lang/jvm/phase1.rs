//! Differential cases for nested JVM declarations and overload selection.
use super::*;

fn relations(sources: &[(&str, &str)]) -> Vec<(String, usize, usize)> {
    let mut inv = Inventory {
        full: true,
        files: sources
            .iter()
            .map(|&(path, text)| File {
                id: format!("file:{path}").into(),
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
    let lines: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|file| &file.symbols)
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if let (Some(&from), Some(&to)) = (lines.get(&r.from_id), lines.get(&r.to_id)) {
                edges.push((r.kind.to_string(), from as usize, to as usize));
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
    if !crate::next::selected("Java") {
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
    assert!(has("CALLS", 8, 2));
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
    assert!(has("CALLS", 5, 3));
    assert!(!has("CALLS", 5, 4));
    assert!(has("CALLS", 12, 2));
    assert!(!has("CALLS", 12, 5));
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
