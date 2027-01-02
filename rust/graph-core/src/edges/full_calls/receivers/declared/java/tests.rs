//! Match the declaration as well as the method name. Overloads share a name.
use super::super::*;

fn inventory(files: &[(&str, &str)]) -> Inventory {
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|&(path, text)| File {
                path: path.into(),
                id: format!("file:{path}"),
                language: "Java".into(),
                content: text.into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    inv
}

fn check(files: &[(&str, &str)], expected: &[&str]) {
    let inv = inventory(files);
    let symbols = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s))
        .collect::<HashMap<_, _>>();
    let mut calls = std::collections::BTreeSet::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind != "CALLS" {
            return;
        }
        let from = symbols[r.from_id.as_str()];
        let to = symbols[r.to_id.as_str()];
        assert_eq!(r.resolution, "type_inferred", "{}", to.qualified_name);
        assert!(
            r.confidence >= 0.7,
            "{} {}",
            to.qualified_name,
            r.confidence
        );
        assert!(r
            .evidence
            .iter()
            .any(|e| e.kind == "call_site" && e.detail.contains(&to.name)));
        calls.insert(format!(
            "{} -> {}:{} | {}",
            from.qualified_name, to.file_path, to.qualified_name, to.signature
        ));
    });
    let calls = calls
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(calls, expected.iter().copied().collect());
}

#[test]
fn java_receivers_release_calls_but_keep_signatures_after_scanning() {
    let inv = inventory(&[
        ("Early.java", "class Early { void run() {} }"),
        (
            "Late.java",
            "class Late { void use(Early... items) { items[0].run(); } }",
        ),
    ]);
    let mut idx = Index::default();
    for file in &inv.files {
        idx.declared.java.index_java(file);
    }
    let files = &idx.declared.java.files;
    assert!(files.values().all(|file| file.facts.get().is_some()));
    let failures = Default::default();
    let Some(before) = files["Late.java"].facts(None, &failures) else {
        panic!("missing late file");
    };
    assert_eq!(before.parameters.len(), 1);
    assert_eq!(before.methods.values().flat_map(|m| &m.calls).count(), 1);
    idx.finish_java_file("Late.java");
    let files = &idx.declared.java.files;
    assert!(files["Early.java"].facts.get().is_some());
    let Some(after) = files["Late.java"].facts(None, &failures) else {
        panic!("lost late file");
    };
    assert_eq!(after.parameters.capacity(), 0);
    assert!(after.methods.values().all(|m| m.calls.capacity() == 0));
    assert!(after.methods.values().any(|m| {
        matches!(m.types.as_slice(), [ty] if ty.erased == "Early[]" && ty.parameter.is_none())
    }));
    assert!(failures.borrow().is_empty());
}

#[test]
fn java_receivers_without_fields() {
    check(
        &[
            (
                "Base.java",
                "class Base { void inherited() {} void act() {} }",
            ),
            ("Task.java", "class Task extends Base { void act() {} }"),
            (
                "Fault.java",
                "class Fault extends Exception { void report() {} }",
            ),
            (
                "Other.java",
                "class Other { void act() {} void inherited() {} void report() {} }",
            ),
            (
                "Use.java",
                r#"
class Use extends Task {
    void loop(Task[] tasks) { for (final Task item : tasks) item.act(); }
    void block(Task... tasks) { for (Task item : tasks) { item.inherited(); } }
    void caught() { try { throw new Fault(); } catch (final Fault err) { err.report(); } }
    void element(int n, Task... tasks) { tasks[n + 1].act(); }
    void inheritedElement(Task... tasks) { (tasks[0]).inherited(); }
    void act() { super.act(); }
    void ancestor() { super.inherited(); }
}"#,
            ),
        ],
        &[
            "Use.loop -> Task.java:Task.act | void act()",
            "Use.block -> Base.java:Base.inherited | void inherited()",
            "Use.caught -> Fault.java:Fault.report | void report()",
            "Use.element -> Task.java:Task.act | void act()",
            "Use.inheritedElement -> Base.java:Base.inherited | void inherited()",
            "Use.act -> Task.java:Task.act | void act()",
            "Use.ancestor -> Base.java:Base.inherited | void inherited()",
        ],
    );
}

#[test]
fn java_receivers_overloads_are_selected_per_invocation() {
    check(
        &[(
            "Send.java",
            r#"
class Sink {
    void write() {}
    void write(int count) {}
    void write(String key) {}
    void write(int a, int b) {}
}
class Send extends Sink {
    Sink sink;
    void many(Sink out) { out.write(); out.write(1, 2); out.write("ok"); }
    void field() { sink.write(7); }
    void loop(Sink[] all) { for (Sink out : all) { out.write("value"); } }
    void items(Sink... all) { all[0].write(1, 2); }
    void parent() { super.write(12); }
    void implicit() { write("ok"); }
    void explicit() { this.write(3, 4); }
    void unknown(Sink out, Object other) { out.write(other); }
    void wrongArity(Sink out) { out.write(1, 2, 3); }
}"#,
        )],
        &[
            "Send.many -> Send.java:Sink.write | void write()",
            "Send.many -> Send.java:Sink.write | void write(int a, int b)",
            "Send.many -> Send.java:Sink.write | void write(String key)",
            "Send.field -> Send.java:Sink.write | void write(int count)",
            "Send.loop -> Send.java:Sink.write | void write(String key)",
            "Send.items -> Send.java:Sink.write | void write(int a, int b)",
            "Send.parent -> Send.java:Sink.write | void write(int count)",
            "Send.implicit -> Send.java:Sink.write | void write(String key)",
            "Send.explicit -> Send.java:Sink.write | void write(int a, int b)",
        ],
    );
}

#[test]
fn java_receivers_use_pattern_types_only_on_matching_paths() {
    check(
        &[(
            "Route.java",
            r#"
class Stored {
    void send(int n) {}
    void send(String s) {}
    boolean ready() { return true; }
}
class Matched {
    void send(int n) {}
    void send(String s) {}
    boolean ready() { return true; }
}
class Route {
    Stored item;
    void direct(Object input) {
        if (input instanceof Matched item) item.send(1);
    }
    void branch(Object input) {
        if (input instanceof Matched item && item.ready()) {
            item.send(1);
            this.item.send("outer");
        } else item.send("else");
    }
    void guard(Object input) {
        if (!(input instanceof Matched item) || !item.ready()) { return; }
        item.send(2);
    }
    boolean conditional(Object input) {
        return input instanceof Matched item ? item.ready() : item.ready();
    }
    void outside(Object input) {
        if (input instanceof Matched item) item.send(1);
        item.send("after");
    }
    void unmatched(Object input, boolean other) {
        if (input instanceof Matched item || other) item.send("field");
    }
    void unknown(Object input) {
        if (input instanceof Missing item) item.send(1);
    }
}"#,
        )],
        &[
            "Route.direct -> Route.java:Matched.send | void send(int n)",
            "Route.branch -> Route.java:Matched.ready | boolean ready()",
            "Route.branch -> Route.java:Matched.send | void send(int n)",
            "Route.branch -> Route.java:Stored.send | void send(String s)",
            "Route.guard -> Route.java:Matched.ready | boolean ready()",
            "Route.guard -> Route.java:Matched.send | void send(int n)",
            "Route.conditional -> Route.java:Matched.ready | boolean ready()",
            "Route.conditional -> Route.java:Stored.ready | boolean ready()",
            "Route.outside -> Route.java:Matched.send | void send(int n)",
            "Route.outside -> Route.java:Stored.send | void send(String s)",
            "Route.unmatched -> Route.java:Stored.send | void send(String s)",
        ],
    );
}

#[test]
fn java_receivers_keep_switch_patterns_with_their_guard_and_arm() {
    check(
        &[(
            "Cases.java",
            r#"
class Stored { void send(int n) {} void send(String s) {} }
class Matched {
    void send(int n) {}
    void send(String s) {}
    boolean ready() { return true; }
}
class Cases {
    Stored item;
    void arm(Object input) {
        switch (input) {
            case Matched item when item.ready() -> item.send("hit");
            default -> item.send(2);
        }
    }
    void group(Object input) {
        switch (input) {
            case Matched item: item.send(3); break;
            default: item.send("default");
        }
    }
    void sibling(Object input) {
        switch (input) {
            case Matched item -> item.send("hit");
            case Stored item -> item.send(2);
            default -> {}
        }
    }
}"#,
        )],
        &[
            "Cases.arm -> Cases.java:Matched.ready | boolean ready()",
            "Cases.arm -> Cases.java:Matched.send | void send(String s)",
            "Cases.arm -> Cases.java:Stored.send | void send(int n)",
            "Cases.group -> Cases.java:Matched.send | void send(int n)",
            "Cases.group -> Cases.java:Stored.send | void send(String s)",
            "Cases.sibling -> Cases.java:Matched.send | void send(String s)",
            "Cases.sibling -> Cases.java:Stored.send | void send(int n)",
        ],
    );
}

#[test]
fn java_receivers_match_record_components_and_pattern_arguments() {
    check(
        &[(
            "Bundle.java",
            r#"
class Fallback { void run(int n) {} void run(String s) {} }
class Step { void run(int n) {} void run(String s) {} }
record Bundle(Step value) {}
class Work {
    Fallback step;
    void take(Fallback other) {}
    void take(Step other) {}
    void unpack(Object input) {
        if (input instanceof Bundle(Step step)) {
            step.run(1);
            take(step);
        }
        take(step);
    }
    void select(Object input) {
        switch (input) {
            case Bundle(Step step) -> step.run("hit");
            default -> step.run(2);
        }
    }
    void loop(Object input) {
        for (; input instanceof Step step; step.run(3)) step.run("loop");
        step.run(4);
    }
}"#,
        )],
        &[
            "Work.unpack -> Bundle.java:Step.run | void run(int n)",
            "Work.unpack -> Bundle.java:Work.take | void take(Step other)",
            "Work.unpack -> Bundle.java:Work.take | void take(Fallback other)",
            "Work.select -> Bundle.java:Step.run | void run(String s)",
            "Work.select -> Bundle.java:Fallback.run | void run(int n)",
            "Work.loop -> Bundle.java:Step.run | void run(int n)",
            "Work.loop -> Bundle.java:Step.run | void run(String s)",
            "Work.loop -> Bundle.java:Fallback.run | void run(int n)",
        ],
    );
}

#[test]
fn java_receivers_respect_scope_and_declaring_package() {
    check(
        &[
            (
                "a/Item.java",
                "package a; public class Item<T> { public void run() {} }",
            ),
            (
                "a/Fault.java",
                "package a; public class Fault extends Exception { public void run() {} }",
            ),
            ("b/Item.java", "package b; class Item { void run() {} }"),
            (
                "b/Use.java",
                r#"
package b;
class Use {
    Item item;
    void both(a.Item<String>[] values) {
        for (a . Item<String> item : values) item.run();
        item.run();
    }
    void handlers() {
        try { throw new a.Fault(); } catch (a.Fault item) { item.run(); }
        item.run();
    }
    void caughtUnknown() { try {} catch (a.Fault | Missing item) { item.run(); } }
    void missing() { for (missing.Item item : values) { item.run(); } }
    void array(a.Item<String>... item) { item[0].run(); }
    void whole(a.Item<String>... item) { item.run(); }
    void inferred(a.Item<String>... items) { for (var item : items) item.run(); }
    void arrayLoop(a.Item<String>[] items) { for (var item : items) item.run(); }
    void fake(a.Item<String>... items) {
        // items[0].run(); super.run();
        String example = "for (a.Item item : items) item.run()";
        other.items[0].run();
    }
}"#,
            ),
        ],
        &[
            "Use.both -> a/Item.java:Item.run | public void run()",
            "Use.both -> b/Item.java:Item.run | void run()",
            "Use.handlers -> a/Fault.java:Fault.run | public void run()",
            "Use.handlers -> b/Item.java:Item.run | void run()",
            "Use.array -> a/Item.java:Item.run | public void run()",
            "Use.inferred -> a/Item.java:Item.run | public void run()",
            "Use.arrayLoop -> a/Item.java:Item.run | public void run()",
        ],
    );
}

#[test]
fn java_receivers_keep_parent_overloads_and_nearest_override() {
    check(
        &[
            (
                "Base.java",
                "class Base { void send(int count) {} void send(String label) {} }",
            ),
            (
                "Parent.java",
                "class Parent extends Base { void send(int value) {} }",
            ),
            (
                "Child.java",
                r#"
class Child extends Parent {
    void send(int n) { super.send(n); }
    void other() { super.send("entry"); }
    void typed(Child... children) {
        children[0].send(1);
        children[1].send("first");
    }
    void missing() { super.unknown(); }
}
class Stranger { void unknown() {} }
"#,
            ),
        ],
        &[
            "Child.send -> Parent.java:Parent.send | void send(int value)",
            "Child.other -> Base.java:Base.send | void send(String label)",
            "Child.typed -> Child.java:Child.send | void send(int n)",
            "Child.typed -> Base.java:Base.send | void send(String label)",
        ],
    );
}

#[test]
fn java_receivers_disambiguate_static_constructed_and_spread_calls() {
    check(
        &[(
            "Batch.java",
            r#"
class Slot {
    Slot accept(int n) { return this; }
    Slot accept(String text) { return this; }
    void flush() {}
    static void send(int n) {}
    static void send(String text) {}
    void save(String key) {}
    void save(int... counts) {}
}
class Batch {
    String key() { return ""; }
    void direct() { new Slot().accept("a").flush(); }
    void indirect(Slot slot) { slot.accept(this.key()); }
    void publish() { Slot.send("b"); }
    void fixed(Slot... slots) { slots[0].save("c"); }
    void spread(Slot... slots) { slots[0].save(1); }
    void empty(Slot... slots) { slots[0].save(); }
}
"#,
        )],
        &[
            "Batch.direct -> Batch.java:Slot.accept | Slot accept(String text)",
            "Batch.direct -> Batch.java:Slot.flush | void flush()",
            "Batch.indirect -> Batch.java:Slot.accept | Slot accept(String text)",
            "Batch.indirect -> Batch.java:Batch.key | String key()",
            "Batch.publish -> Batch.java:Slot.send | static void send(String text)",
            "Batch.fixed -> Batch.java:Slot.save | void save(String key)",
            "Batch.spread -> Batch.java:Slot.save | void save(int... counts)",
            "Batch.empty -> Batch.java:Slot.save | void save(int... counts)",
        ],
    );
}

#[test]
fn java_receivers_type_parameters_hide_concrete_types() {
    check(
        &[
            ("Item.java", "class Item { void run() {} }"),
            ("Work.java", "class Work { void run() {} }"),
            (
                "Tasks.java",
                r#"
class Tasks<Item> {
    void unresolved(Item[] items) { for (Item item : items) item.run(); }
    <Work> void ignore(Work... items) { items[0].run(); }
    <Item extends Work> void bounded(Item... items) { items[0].run(); }
}
class Use { void actual(Item... items) { items[0].run(); } }
"#,
            ),
        ],
        &[
            "Tasks.bounded -> Work.java:Work.run | void run()",
            "Use.actual -> Item.java:Item.run | void run()",
        ],
    );
}

#[test]
fn java_receivers_convert_null_only_to_references() {
    check(
        &[(
            "NullCalls.java",
            r#"
class Writer {
    void put(Object x) {}
    void put(String x) {}
    void save(int n) {}
    void save(Integer n) {}
    void batch(Object x) {}
    void batch(int[] xs) {}
    void append(Object x) {}
    void append(String... xs) {}
}
class NullCalls {
    void literal(Writer[] ws) { for (Writer w : ws) w.put(null); }
    void cast(Writer w) { w.put((Object) null); }
    void boxed(Writer w) { w.save((null)); }
    void array(Writer w) { w.batch(null); }
    void fixed(Writer w) { w.append(null); }
}
"#,
        )],
        &[
            "NullCalls.literal -> NullCalls.java:Writer.put | void put(String x)",
            "NullCalls.cast -> NullCalls.java:Writer.put | void put(Object x)",
            "NullCalls.boxed -> NullCalls.java:Writer.save | void save(Integer n)",
            "NullCalls.array -> NullCalls.java:Writer.batch | void batch(int[] xs)",
            "NullCalls.fixed -> NullCalls.java:Writer.append | void append(String... xs)",
        ],
    );
}

#[test]
fn java_receivers_include_inherited_abstract_interface_overloads() {
    check(
        &[(
            "InheritedCalls.java",
            r#"
interface Port {
    void send(String x);
    default void send(Object x) {}
    static void send(Integer x) {}
    private void send(Double x) {}
}
abstract class Sink implements Port {}
class Writer extends Sink {
    public void send(String x) {}
}
interface Base { default void reset(String x) {} }
interface Child extends Base { void reset(String x); }
abstract class Adapter implements Child {}
class InheritedCalls {
    void literal(Sink[] sinks) { for (Sink s : sinks) s.send("x"); }
    void nil(Sink... sinks) { sinks[0].send(null); }
    void fallback(Sink[] sinks, Object x) { for (Sink s : sinks) s.send(x); }
    void override(Writer[] ws) { for (Writer w : ws) w.send("x"); }
    void nearer(Adapter[] parts) { for (Adapter a : parts) a.reset("x"); }
}
"#,
        )],
        &[
            "InheritedCalls.literal -> InheritedCalls.java:Port.send | void send(String x)",
            "InheritedCalls.nil -> InheritedCalls.java:Port.send | void send(String x)",
            "InheritedCalls.fallback -> InheritedCalls.java:Port.send | default void send(Object x)",
            "InheritedCalls.override -> InheritedCalls.java:Writer.send | public void send(String x)",
            "InheritedCalls.nearer -> InheritedCalls.java:Child.reset | void reset(String x)",
        ],
    );
}

#[test]
fn java_receivers_preserve_calls_to_a_generic_interface_override() {
    check(
        &[(
            "GenericCalls.java",
            r#"
interface Handler<T> {
    void handle(T value);
}
class WordHandler implements Handler<String> {
    public void handle(String value) {}
}
class Source {
    String word() { return "ok"; }
}
class GenericCalls {
    void exact(WordHandler h) { h.handle("ok"); }
    void nil(WordHandler h) { h.handle(null); }
    void result(WordHandler h, Source source) { h.handle(source.word()); }
    void loop(WordHandler[] hs) { for (WordHandler h : hs) h.handle(null); }
}
"#,
        )],
        &[
            "GenericCalls.exact -> GenericCalls.java:WordHandler.handle | public void handle(String value)",
            "GenericCalls.nil -> GenericCalls.java:WordHandler.handle | public void handle(String value)",
            "GenericCalls.result -> GenericCalls.java:WordHandler.handle | public void handle(String value)",
            "GenericCalls.result -> GenericCalls.java:Source.word | String word()",
            "GenericCalls.loop -> GenericCalls.java:WordHandler.handle | public void handle(String value)",
        ],
    );
}

#[test]
fn java_receivers_keep_distinct_overloads_and_method_type_parameters() {
    check(
        &[(
            "GenericOverloads.java",
            r#"
interface Action<T> {
    void send(T value);
    <T extends CharSequence> void log(T value);
}
abstract class Queue implements Action<String> {
    public void send(Integer n) {}
    public void log(Integer n) {}
}
interface Sink<T extends CharSequence> { void write(T value); }
class Writer implements Sink<String> {
    public void write(String value) {}
}
class GenericOverloads {
    void inherited(Queue q) { q.send("word"); }
    void separate(Queue q) { q.send(1); }
    void shadowed(Queue q, CharSequence text) { q.log(text); }
    void unknown(Queue q, boolean b) { q.send(b ? "one" : "two"); }
    void bounded(Writer w, boolean b) { w.write(b ? "one" : "two"); }
}
"#,
        )],
        &[
            "GenericOverloads.unknown -> GenericOverloads.java:Action.send | void send(T value)",
            "GenericOverloads.inherited -> GenericOverloads.java:Action.send | void send(T value)",
            "GenericOverloads.separate -> GenericOverloads.java:Queue.send | public void send(Integer n)",
            "GenericOverloads.shadowed -> GenericOverloads.java:Action.log | <T extends CharSequence> void log(T value)",
            "GenericOverloads.bounded -> GenericOverloads.java:Writer.write | public void write(String value)",
        ],
    );
}

#[test]
fn java_receivers_forward_type_arguments_through_a_superinterface() {
    check(
        &[
            (
                "GenericChain.java",
                r#"
class Batch implements Relay<CharSequence> {
    public void add(CharSequence[] rows, Integer key) {}
}
class GenericChain {
    void subtype(Batch b, String[] rows) { b.add(rows, 1); }
    void nil(Batch... batches) { batches[0].add(null, 1); }
}
"#,
            ),
            ("Pair.java", "interface Pair<A, B> { void add(B[] rows, A key); }"),
            ("Relay.java", "interface Relay<V> extends Pair<Integer, V> {}"),
        ],
        &[
            "GenericChain.subtype -> GenericChain.java:Batch.add | public void add(CharSequence[] rows, Integer key)",
            "GenericChain.nil -> GenericChain.java:Batch.add | public void add(CharSequence[] rows, Integer key)",
        ],
    );
}

#[test]
fn java_receivers_keep_generic_arguments_local_to_the_receiver() {
    check(
        &[(
            "Dispatch.java",
            r#"
interface Port<T> { void take(T value); }
class Text implements Port<String> { public void take(String value) {} }
class Count implements Port<Integer> { public void take(Integer value) {} }
class Dispatch {
    void typed(Port<String>[] ports) { for (Port<String> p : ports) p.take("a"); }
    void text(Text... items) { items[0].take(null); }
    void number(Count... items) { items[0].take(null); }
}
"#,
        )],
        &[
            "Dispatch.typed -> Dispatch.java:Port.take | void take(T value)",
            "Dispatch.text -> Dispatch.java:Text.take | public void take(String value)",
            "Dispatch.number -> Dispatch.java:Count.take | public void take(Integer value)",
        ],
    );
}

#[test]
fn java_receivers_reject_ambiguous_or_inapplicable_calls() {
    check(
        &[(
            "NoTarget.java",
            r#"
class Sink {
    void choose(String x) {}
    void choose(Integer x) {}
    void accept(int n) {}
    void put(Object x) {}
    void put(String x) {}
}
interface Port {
    void send(String x);
    default void send(Object x) {}
}
abstract class Parent implements Port {}
abstract class NoTarget extends Parent {
    void tie(Sink... ss) { ss[0].choose(null); }
    void primitive(Sink... ss) { ss[0].accept(null); }
    void unknown(Sink s, boolean b) { s.put(b ? "x" : "y"); }
    void base() { super.send("x"); }
}
"#,
        )],
        &["NoTarget.unknown -> NoTarget.java:Sink.put | void put(String x)"],
    );
}

#[test]
fn java_receivers_dispatch_the_selected_interface_signature() {
    check(
        &[
            ("Port.java", "interface Port { void write(int n); void write(String text); }"),
            ("Disk.java", "class Disk implements Port { public void write(int n) {} public void write(String key) {} }"),
            ("Use.java", "class Use { void call(Port... ports) { ports[0].write(\"label\"); } }"),
        ],
        &[
            "Use.call -> Port.java:Port.write | void write(String text)",
            "Use.call -> Disk.java:Disk.write | public void write(String key)",
        ],
    );
}

#[test]
fn java_receivers_require_a_visible_type() {
    check(
        &[
            (
                "queue/Entry.java",
                "package queue; public class Entry { public void run() {} }",
            ),
            (
                "app/Use.java",
                r#"
package app;
class Use {
    void unresolved(Entry... entries) { entries[0].run(); }
    void qualified(queue.Entry... entries) { entries[0].run(); }
}
"#,
            ),
            (
                "app/Imported.java",
                r#"
package app;
import queue.Entry;
class Imported {
    void imported(Entry[] entries) { for (Entry entry : entries) entry.run(); }
}
"#,
            ),
        ],
        &[
            "Use.qualified -> queue/Entry.java:Entry.run | public void run()",
            "Imported.imported -> queue/Entry.java:Entry.run | public void run()",
        ],
    );
}

#[test]
fn java_receivers_exclude_anonymous_methods_from_outer_overloads() {
    check(
        &[(
            "Sink.java",
            r#"
class Sink {
    static {
        new Object() {
            public void send(int n) {}
        };
    }
    void send(int count) {}
    void send(String label) {}
    void choose(Sink... sinks) { sinks[0].send(3); }
}
"#,
        )],
        &["Sink.choose -> Sink.java:Sink.send | void send(int count)"],
    );
}

#[test]
fn java_receivers_follow_inferred_elements_without_guessing_generic_arguments() {
    check(
        &[(
            "Sample.java",
            r#"
import java.util.List;
class Step { void run() {} }
class Fault extends Exception { void report() {} }
class Parcel<T> implements Iterable<Fault> {
    public java.util.Iterator<Fault> iterator() { return null; }
}
class Sample {
    void fromList(List<Step> steps) { for (var each : steps) each.run(); }
    void qualified(java.util.Set<Step> steps) { for (var each : steps) each.run(); }
    void alias(Step... steps) { var first = (steps[0]); first.run(); }
    void unknown(Parcel<Step> items) { for (var each : items) each.run(); }
}
"#,
        )],
        &[
            "Sample.fromList -> Sample.java:Step.run | void run()",
            "Sample.qualified -> Sample.java:Step.run | void run()",
            "Sample.alias -> Sample.java:Step.run | void run()",
        ],
    );
}

#[test]
fn java_receivers_multi_catch_requires_one_common_declaration() {
    check(
        &[
            (
                "Failure.java",
                "class Failure extends RuntimeException { void report() {} }",
            ),
            (
                "Overrides.java",
                "class Overrides extends Failure { void report() {} }",
            ),
            (
                "Call.java",
                r#"
class First extends Failure {}
class Second extends Failure {}
class Call {
    Overrides problem;
    void common() { try {} catch (First | Second problem) { problem.report(); } }
    void different() { try {} catch (First | Overrides problem) { problem.report(); } }
}
"#,
            ),
        ],
        &["Call.common -> Failure.java:Failure.report | void report()"],
    );
}

#[test]
fn java_receivers_preserve_resource_and_factory_bindings() {
    check(
        &[(
            "Keep.java",
            r#"
class Product {
    void activate() {}
    void assign(int count) {}
    void assign(String label) {}
}
class Session implements AutoCloseable {
    public void close() {}
    public void ping() {}
}
class Counter {
    void ping(int count) {}
    void ping() {}
}
class Keep {
    Counter entry;
    void resource() { try (Session entry = new Session()) { entry.ping(); } }
    void inferred() {
        try (var entry = new Session()) { entry.ping(); }
        entry.ping();
    }
    Product make(int tag) { return new Product(); }
    Product make() { return new Product(); }
    void start() {
        var p = make(4);
        p.activate();
        p.assign("label");
    }
}
"#,
        )],
        &[
            "Keep.resource -> Keep.java:Session.ping | public void ping()",
            "Keep.inferred -> Keep.java:Session.ping | public void ping()",
            "Keep.inferred -> Keep.java:Counter.ping | void ping()",
            "Keep.start -> Keep.java:Keep.make | Product make(int tag)",
            "Keep.start -> Keep.java:Product.activate | void activate()",
            "Keep.start -> Keep.java:Product.assign | void assign(String label)",
        ],
    );
}

#[test]
fn java_receivers_array_and_spread_override_the_same_signature() {
    check(
        &[
            (
                "Base.java",
                "class Base { void take(int[] values) {} void take(String key) {} }",
            ),
            (
                "Sink.java",
                "class Sink extends Base { void take(int... values) {} }",
            ),
            (
                "Use.java",
                r#"
class Use {
    void pass(int[] data, Sink... sinks) { sinks[0].take(data); }
    void expand(Sink... sinks) { sinks[0].take(1, 2); }
    void parent(Sink... sinks) { sinks[0].take("k"); }
}
"#,
            ),
        ],
        &[
            "Use.pass -> Sink.java:Sink.take | void take(int... values)",
            "Use.expand -> Sink.java:Sink.take | void take(int... values)",
            "Use.parent -> Base.java:Base.take | void take(String key)",
        ],
    );
}

#[test]
fn java_receivers_keep_evidence_from_other_arguments() {
    check(
        &[(
            "Sender.java",
            r#"
class Packet {}
class Note {}
class Queue {
    static void accept(Note note, int n) {}
    static void accept(Packet packet, int n) {}
    static void set(String text) {}
    static void set(int size) {}
}
class Sender {
    int size;
    Packet draft() { return new Packet(); }
    void field() { Queue.set(size); Queue.set(this.size); }
    void send() { Queue.accept(this.draft(), size + 1); }
    void unknown() { Queue.set(size + 1); }
}
"#,
        )],
        &[
            "Sender.field -> Sender.java:Queue.set | static void set(int size)",
            "Sender.send -> Sender.java:Sender.draft | Packet draft()",
            "Sender.send -> Sender.java:Queue.accept | static void accept(Packet packet, int n)",
        ],
    );
}

#[test]
fn java_receivers_local_class_fields_hide_captured_loop_variables() {
    check(
        &[(
            "Hub.java",
            r#"
class Job { void work() {} }
class Runner { void work() {} }
class Hub {
    static Job[] jobs;
    static {
        for (Job next : jobs) {
            class Child {
                void execute() { next.work(); }
                Runner next;
            }
        }
    }
}
"#,
        )],
        &["Child.execute -> Hub.java:Runner.work | void work()"],
    );
}

#[test]
fn java_receivers_use_single_factory_results_for_overload_selection() {
    check(
        &[(
            "Maker.java",
            r#"
class Task {
    void set(int count) {}
    void set(String key) {}
}
class Maker {
    Task build() { return new Task(); }
    void chain() { this.build().set("a"); }
    void local() { var task = this.build(); task.set("b"); }
    void tie(Object arg) { this.build().set(arg); }
}
"#,
        )],
        &[
            "Maker.chain -> Maker.java:Maker.build | Task build()",
            "Maker.chain -> Maker.java:Task.set | void set(String key)",
            "Maker.local -> Maker.java:Maker.build | Task build()",
            "Maker.local -> Maker.java:Task.set | void set(String key)",
            "Maker.tie -> Maker.java:Maker.build | Task build()",
        ],
    );
}

#[test]
fn java_receivers_use_visible_overloads_and_widen_before_spread() {
    check(
        &[(
            "Emit.java",
            r#"
interface Api {
    default void push() {}
    default void ping() {}
}
class Root {
    private void send(String key) {}
}
class Leaf extends Root implements Api {
    public void send(Object value) {}
    void push(String key) {}
    void route(long count) {}
    void route(int... counts) {}
}
class Emit {
    Leaf[] pending;
    void field() { for (var worker : pending) worker.ping(); }
    void explicit(Leaf[] pending) { for (var worker : this.pending) worker.ping(); }
    void wrapped(Leaf... rows) { for (var worker : (rows)) worker.ping(); }
    void accessible(Leaf leaf) { leaf.send("q"); }
    void route(Leaf out) { out.route(1); }
    void spread(Leaf out) { out.route(1, 2); }
    void inherited(Leaf... rows) { rows[0].push(); }
    void direct(Leaf... rows) { rows[0].push("q"); }
}
"#,
        )],
        &[
            "Emit.field -> Emit.java:Api.ping | default void ping()",
            "Emit.explicit -> Emit.java:Api.ping | default void ping()",
            "Emit.wrapped -> Emit.java:Api.ping | default void ping()",
            "Emit.accessible -> Emit.java:Leaf.send | public void send(Object value)",
            "Emit.route -> Emit.java:Leaf.route | void route(long count)",
            "Emit.spread -> Emit.java:Leaf.route | void route(int... counts)",
            "Emit.inherited -> Emit.java:Api.push | default void push()",
            "Emit.direct -> Emit.java:Leaf.push | void push(String key)",
        ],
    );
}

#[test]
fn java_receivers_compare_parameter_types_in_their_declaring_packages() {
    check(
        &[
            ("p/Token.java", "package p; public class Token {}"),
            ("q/Token.java", "package q; public class Token {}"),
            (
                "p/Base.java",
                r#"
package p;
public class Base {
    public void send(Token key) {}
    void offer(String value) {}
}
"#,
            ),
            (
                "q/Service.java",
                r#"
package q;
import p.Base;
public class Service extends Base {
    public void send(Token value) {}
    public void offer(Object value) {}
}
"#,
            ),
            (
                "q/Jobs.java",
                r#"
package q;
class Jobs {
    void external(p.Token value, Service... services) { services[0].send(value); }
    void local(Token token, Service... services) { services[0].send(token); }
    void available(Service... services) { services[0].offer("key"); }
}
"#,
            ),
        ],
        &[
            "Jobs.external -> p/Base.java:Base.send | public void send(Token key)",
            "Jobs.local -> q/Service.java:Service.send | public void send(Token value)",
            "Jobs.available -> q/Service.java:Service.offer | public void offer(Object value)",
        ],
    );
}

#[test]
fn java_receivers_interface_spread_dispatches_to_array_implementation() {
    check(
        &[(
            "Wire.java",
            r#"
interface Wire { void send(String... labels); }
class Link implements Wire { public void send(String[] labels) {} }
class Log { void use(Wire... wires) { wires[0].send("a", "b"); } }
"#,
        )],
        &[
            "Log.use -> Wire.java:Wire.send | void send(String... labels)",
            "Log.use -> Wire.java:Link.send | public void send(String[] labels)",
        ],
    );
}

#[test]
fn java_receivers_named_super_calls_only_the_selected_default() {
    check(
        &[(
            "Handler.java",
            r#"
interface Handler {
    default void work() {}
    default void work(int n) {}
}
interface Extended extends Handler {}
class Worker implements Handler {
    void counted() { Handler.super.work(3); }
    void empty() { Handler.super.work(); }
}
class Other implements Handler {
    public void work() {}
    public void work(int n) {}
}
class Leaf implements Extended {
    public void work() { Extended.super.work(); }
}
"#,
        )],
        &[
            "Worker.counted -> Handler.java:Handler.work | default void work(int n)",
            "Worker.empty -> Handler.java:Handler.work | default void work()",
            "Leaf.work -> Handler.java:Handler.work | default void work()",
        ],
    );
}

#[test]
fn java_receivers_compare_the_import_at_each_declaration() {
    check(
        &[
            (
                "Client.java",
                r#"
import java.util.List;
class Client {
    void direct(Inbox in) { in.text("s"); }
    void each(Inbox[] all) { for (Inbox in : all) in.text("s"); }
    void send(Inbox in, List<String> xs) { in.take(xs); }
    void other(Inbox in, java.util.Set<String> xs) { in.keep(xs); }
    void array(Inbox in, List<?>[] xs) { in.many(xs); }
}
"#,
            ),
            (
                "Inbox.java",
                r#"
import java.util.Set;
class Inbox {
    void text(Object x) {}
    void text(java.lang.String x) {}
    void take(java.util.List<String> xs) {}
    void take(Object xs) {}
    void keep(Object xs) {}
    void keep(Set<String> xs) {}
    void many(java.util.List<?>[] xs) {}
    void many(Object xs) {}
    void local(Inbox other) { other.text("s"); }
}
"#,
            ),
        ],
        &[
            "Client.direct -> Inbox.java:Inbox.text | void text(java.lang.String x)",
            "Client.each -> Inbox.java:Inbox.text | void text(java.lang.String x)",
            "Client.send -> Inbox.java:Inbox.take | void take(java.util.List<String> xs)",
            "Client.other -> Inbox.java:Inbox.keep | void keep(Set<String> xs)",
            "Client.array -> Inbox.java:Inbox.many | void many(java.util.List<?>[] xs)",
            "Inbox.local -> Inbox.java:Inbox.text | void text(java.lang.String x)",
        ],
    );
}

#[test]
fn java_receivers_distinguish_local_types_from_literals_and_boxing() {
    check(
        &[(
            "Names.java",
            r#"
class String {}
class Integer {}
class Names {
    void text(java.lang.String x) {}
    void text(String x) {}
    void number(Integer n) {}
    void number(java.lang.Integer n) {}
    void literal() { text("message"); }
    void local() { text(new String()); }
    void boxed() { number(2); }
    void own() { number(new Integer()); }
}
"#,
        )],
        &[
            "Names.literal -> Names.java:Names.text | void text(java.lang.String x)",
            "Names.local -> Names.java:Names.text | void text(String x)",
            "Names.boxed -> Names.java:Names.number | void number(java.lang.Integer n)",
            "Names.own -> Names.java:Names.number | void number(Integer n)",
        ],
    );
}

#[test]
fn java_receivers_check_protected_access_on_the_qualifying_type() {
    check(
        &[
            (
                "p/Base.java",
                r#"
package p;
public class Base {
    public void send(Object x) {}
    protected void send(String x) {}
    public static void log(Object x) {}
    protected static void log(String x) {}
}
class Peer {
    void same(Base b) { b.send("x"); }
}
"#,
            ),
            (
                "q/Child.java",
                r#"
package q;
import p.Base;
class Child extends Base {
    Child b;
    void loop(Base[] values) { for (Base b : values) b.send("x"); }
    void field() { b.send("x"); }
    void sibling(Sibling s) { s.send("x"); }
    void derived(Leaf l) { l.send("x"); }
    void parent() { super.send("x"); }
    void self() { this.send("x"); }
    void shared() { Base.log("x"); }
    static class Nested {
        void allowed(Child c) { c.send("x"); }
        void restricted(Base b) { b.send("x"); }
    }
}
class Sibling extends Base {}
class Leaf extends Child {}
"#,
            ),
        ],
        &[
            "Peer.same -> p/Base.java:Base.send | protected void send(String x)",
            "Child.loop -> p/Base.java:Base.send | public void send(Object x)",
            "Child.field -> p/Base.java:Base.send | protected void send(String x)",
            "Child.sibling -> p/Base.java:Base.send | public void send(Object x)",
            "Child.derived -> p/Base.java:Base.send | protected void send(String x)",
            "Child.parent -> p/Base.java:Base.send | protected void send(String x)",
            "Child.self -> p/Base.java:Base.send | protected void send(String x)",
            "Child.shared -> p/Base.java:Base.log | protected static void log(String x)",
            "Child.Nested.allowed -> p/Base.java:Base.send | protected void send(String x)",
            "Child.Nested.restricted -> p/Base.java:Base.send | public void send(Object x)",
        ],
    );
}

#[test]
fn java_receivers_do_not_restore_inaccessible_inherited_methods() {
    check(
        &[
            (
                "p/Base.java",
                r#"
package p;
public class Base {
    protected void send(String x) {}
    public void send(Object x) {}
    protected void only(String x) {}
}
"#,
            ),
            (
                "q/Child.java",
                r#"
package q;
import p.Base;
class Sibling extends Base {}
class Child extends Base {
    void inherited(Sibling s) { s.send("x"); }
    void inaccessible(Sibling s) { s.only("x"); }
    void allowed(Child c) { c.only("x"); }
}
"#,
            ),
        ],
        &[
            "Child.inherited -> p/Base.java:Base.send | public void send(Object x)",
            "Child.allowed -> p/Base.java:Base.only | protected void only(String x)",
        ],
    );
}

#[test]
fn java_receivers_allow_private_overloads_in_the_same_top_level_type() {
    check(
        &[(
            "Vault.java",
            r#"
class Vault {
    private void key(int n) {}
    public void key(long n) {}
    private void put(int n) {}
    private void put(String s) {}
    static class Reader {
        private void fetch(int n) {}
        public void fetch(long n) {}
        void use(Vault v) { v.key(2); }
        void each(Vault[] all) { for (Vault v : all) v.key(1); }
        void first(Vault... all) { all[0].key(3); }
        void both(Vault v) { v.put(1); v.put("v"); }
    }
    static class Writer {
        void sibling(Reader r) { r.fetch(1); }
    }
    void outer(Reader r) { r.fetch(1); }
}
class Peer {
    void outside(Vault v) { v.key(2); }
    void nested(Vault.Reader r) { r.fetch(1); }
}
"#,
        )],
        &[
            "Vault.Reader.use -> Vault.java:Vault.key | private void key(int n)",
            "Vault.Reader.each -> Vault.java:Vault.key | private void key(int n)",
            "Vault.Reader.first -> Vault.java:Vault.key | private void key(int n)",
            "Vault.Reader.both -> Vault.java:Vault.put | private void put(int n)",
            "Vault.Reader.both -> Vault.java:Vault.put | private void put(String s)",
            "Vault.outer -> Vault.java:Vault.Reader.fetch | private void fetch(int n)",
            "Vault.Writer.sibling -> Vault.java:Vault.Reader.fetch | private void fetch(int n)",
            "Peer.outside -> Vault.java:Vault.key | public void key(long n)",
            "Peer.nested -> Vault.java:Vault.Reader.fetch | public void fetch(long n)",
        ],
    );
}

#[test]
fn java_receivers_respect_numeric_signs_and_unary_promotion() {
    check(
        &[(
            "Panel.java",
            r#"
class Gauge {
    void set(byte n) {}
    void set(int n) {}
    void set(long n) {}
    void set(float n) {}
    void set(double n) {}
}
class Panel {
    void signed(Gauge g) { g.set(-1); }
    void plain(Gauge g) { g.set(1); }
    void first(Gauge... gs) { gs[0].set(-1L); }
    void each(Gauge[] gs) { for (Gauge g : gs) g.set(+2); }
    void floating(Gauge g) { g.set(- /* scale */ (1.0f)); }
    void decimal(Gauge g) { g.set(+.25); }
    void promoted(Gauge g, byte b) { g.set(-b); }
    void unknown(Gauge g) { g.set(-unknown); }
}
"#,
        )],
        &[
            "Panel.signed -> Panel.java:Gauge.set | void set(int n)",
            "Panel.plain -> Panel.java:Gauge.set | void set(int n)",
            "Panel.first -> Panel.java:Gauge.set | void set(long n)",
            "Panel.each -> Panel.java:Gauge.set | void set(int n)",
            "Panel.floating -> Panel.java:Gauge.set | void set(float n)",
            "Panel.decimal -> Panel.java:Gauge.set | void set(double n)",
            "Panel.promoted -> Panel.java:Gauge.set | void set(int n)",
        ],
    );
}

#[test]
fn java_receivers_test_strict_then_boxing_then_variable_arity() {
    check(
        &[(
            "Desk.java",
            r#"
class Desk {
    void put(String k, Object x) {}
    void put(String k, String x) {}
    void box(String k, Integer x) {}
    void box(String k, String x) {}
    void order(Object x) {}
    void order(int... xs) {}
    void number(Number x) {}
    void number(Object x) {}
    void specific(Integer x) {}
    void specific(Number x) {}
    void widen(long x) {}
    void widen(Integer x) {}
    void text(CharSequence x) {}
    void text(Object x) {}
    void compare(Comparable<?> x) {}
    void compare(Object x) {}
    void primitive(int x) {}
    void primitive(long x) {}
    void loose(int x) {}
    void loose(Object x) {}
    void variable(Long... xs) {}
    void variable(String... xs) {}
}
class Client {
    void put(Desk d) { d.put("k", 5); }
    void box(Desk d) { d.box("k", 1); }
    void order(Desk d) { d.order(1); }
    void number(Desk d) { d.number(1.0); }
    void specific(Desk d) { d.specific(1); }
    void strict(Desk d) { d.widen(1); }
    void text(Desk d) { d.text("x"); }
    void compare(Desk d) { d.compare("x"); }
    void unbox(Desk d, Integer n) { d.primitive(n); }
    void reference(Desk d, Integer n) { d.loose(n); }
    void variable(Desk d) { d.variable(1L, 2L); }
    void ambiguous(Desk d) { d.box("k", unknown); }
}
"#,
        )],
        &[
            "Client.put -> Desk.java:Desk.put | void put(String k, Object x)",
            "Client.box -> Desk.java:Desk.box | void box(String k, Integer x)",
            "Client.order -> Desk.java:Desk.order | void order(Object x)",
            "Client.number -> Desk.java:Desk.number | void number(Number x)",
            "Client.specific -> Desk.java:Desk.specific | void specific(Integer x)",
            "Client.strict -> Desk.java:Desk.widen | void widen(long x)",
            "Client.text -> Desk.java:Desk.text | void text(CharSequence x)",
            "Client.compare -> Desk.java:Desk.compare | void compare(Comparable<?> x)",
            "Client.unbox -> Desk.java:Desk.primitive | void primitive(int x)",
            "Client.reference -> Desk.java:Desk.loose | void loose(Object x)",
            "Client.variable -> Desk.java:Desk.variable | void variable(Long... xs)",
        ],
    );
}

#[test]
fn java_receivers_compare_varargs_even_when_the_tail_is_empty() {
    check(
        &[(
            "Messages.java",
            r#"
class Channel {
    void send(Object... xs) {}
    void send(String... xs) {}
    void log(int tag, String... xs) {}
    void log(int tag, Object... xs) {}
    void post(String... xs) {}
    void post() {}
    void tie(String... xs) {}
    void tie(Integer... xs) {}
}
class Messages {
    void empty(Channel[] all) { for (Channel c : all) c.send(); }
    void prefix(Channel[] all) { for (Channel c : all) c.log(7); }
    void fixed(Channel c) { c.post(); }
    void spread(Channel c) { c.send("a", "b"); }
    void ambiguous(Channel c) { c.tie(); }
}
"#,
        )],
        &[
            "Messages.empty -> Messages.java:Channel.send | void send(String... xs)",
            "Messages.prefix -> Messages.java:Channel.log | void log(int tag, String... xs)",
            "Messages.fixed -> Messages.java:Channel.post | void post()",
            "Messages.spread -> Messages.java:Channel.send | void send(String... xs)",
        ],
    );
}

#[test]
fn java_receivers_compare_array_components_without_numeric_conversions() {
    check(
        &[(
            "Arrays.java",
            r#"
class Base {}
class Child extends Base {}
class Sink {
    void send(Object x) {}
    void send(Object[] xs) {}
    void take(Object[] xs) {}
    void take(Base... xs) {}
    void copy(long[] xs) {}
    void copy(Object x) {}
    void store(Object x) {}
    void store(Cloneable x) {}
}
class Arrays {
    void words(Sink[] all, String[] xs) { for (Sink s : all) s.send(xs); }
    void numbers(Sink s, int[] xs) { s.send(xs); }
    void nested(Sink s, int[][] xs) { s.send(xs); }
    void child(Sink s, Child[] xs) { s.take(xs); }
    void primitive(Sink s, int[] xs) { s.copy(xs); }
    void marker(Sink s, int[] xs) { s.store(xs); }
}
"#,
        )],
        &[
            "Arrays.words -> Arrays.java:Sink.send | void send(Object[] xs)",
            "Arrays.numbers -> Arrays.java:Sink.send | void send(Object x)",
            "Arrays.nested -> Arrays.java:Sink.send | void send(Object[] xs)",
            "Arrays.child -> Arrays.java:Sink.take | void take(Base... xs)",
            "Arrays.primitive -> Arrays.java:Sink.copy | void copy(Object x)",
            "Arrays.marker -> Arrays.java:Sink.store | void store(Cloneable x)",
        ],
    );
}

#[test]
fn java_receivers_keep_unproven_reference_conversions_distinct_from_mismatches() {
    check(
        &[(
            "Routes.java",
            r#"
import java.io.IOException;
import java.io.InputStream;
import java.io.FileInputStream;
import java.util.ArrayList;
import java.util.List;
class Local {}
class Router {
    void handle(String s) {}
    void handle(Exception e) {}
    void list(List<String> xs) {}
    void list(Object x) {}
    void label(CharSequence s) {}
    void label(Integer n) {}
    <T> void save(T value) {}
    void save(String s) {}
    void read(InputStream in) {}
    void read(String s) {}
    void local(Local x) {}
    void local(int x) {}
    void choose(Left x) {}
    void choose(Right x) {}
}
class Routes {
    void error(Router r, IOException e) { r.handle(e); }
    void items(Router r, ArrayList<String> xs) { r.list(xs); }
    void text(Router r, StringBuilder b) { r.label(b); }
    void generic(Router r, Long n) { r.save(n); }
    void exact(Router r, String s) { r.save(s); }
    void stream(Router r, FileInputStream in) { r.read(in); }
    void impossible(Router r) { r.local("text"); }
    void unresolved(Router r, External x) { r.choose(x); }
}
"#,
        )],
        &[
            "Routes.error -> Routes.java:Router.handle | void handle(Exception e)",
            "Routes.items -> Routes.java:Router.list | void list(List<String> xs)",
            "Routes.text -> Routes.java:Router.label | void label(CharSequence s)",
            "Routes.generic -> Routes.java:Router.save | <T> void save(T value)",
            "Routes.exact -> Routes.java:Router.save | void save(String s)",
            "Routes.stream -> Routes.java:Router.read | void read(InputStream in)",
        ],
    );
}

#[test]
fn java_receivers_compare_overloads_with_incomplete_hierarchies_in_each_phase() {
    check(
        &[(
            "Readers.java",
            r#"
import java.io.Reader;
import java.io.StringReader;
class Sink {
    void strict(Reader x) {}
    void strict(Object x) {}
    void loose(Object x, Integer n) {}
    void loose(Reader x, Integer n) {}
    void earlier(Reader x, int n) {}
    void earlier(Object x, Integer n) {}
    void spread(Object... xs) {}
    void spread(Reader x) {}
    void many(Reader... xs) {}
    void many(Object... xs) {}
    void exact(Reader x) {}
    void exact(StringReader x) {}
    void mixed(Reader x, Integer n) {}
    void mixed(StringReader x, Integer n) {}
    void only(Reader x) {}
    void only(String x) {}
    void fixed(Object x) {}
    void fixed(Reader... xs) {}
}
class Readers {
    void strict(Sink s, StringReader x) { s.strict(x); }
    void loose(Sink s, StringReader x) { s.loose(x, 1); }
    void earlier(Sink s, StringReader x) { s.earlier(x, 1); }
    void spread(Sink s, StringReader x) { s.spread(x); }
    void many(Sink s, StringReader x) { s.many(x, x); }
    void exact(Sink s, StringReader x) { s.exact(x); }
    void mixed(Sink s, StringReader x) { s.mixed(x, 1); }
    void only(Sink s, StringReader x) { s.only(x); }
    void fixed(Sink s, StringReader x) { s.fixed(x); }
}
"#,
        )],
        &[
            // The hierarchy of StringReader is unavailable. The first five
            // calls cannot safely select Object, even in a later phase.
            "Readers.exact -> Readers.java:Sink.exact | void exact(StringReader x)",
            "Readers.mixed -> Readers.java:Sink.mixed | void mixed(StringReader x, Integer n)",
            "Readers.only -> Readers.java:Sink.only | void only(Reader x)",
            "Readers.fixed -> Readers.java:Sink.fixed | void fixed(Object x)",
        ],
    );
}

#[test]
fn java_receivers_prefer_known_platform_conversions_to_object() {
    check(
        &[(
            "Inputs.java",
            r#"
import java.io.FileInputStream;
import java.io.InputStream;
import java.sql.SQLException;
import java.util.HashSet;
import java.util.LinkedList;
import java.util.List;
class Sink {
    void read(InputStream in) {}
    void read(Object x) {}
    void more(Object... xs) {}
    void more(InputStream in) {}
    void log(Object x) {}
    void log(Throwable x) {}
    void list(List<?> xs) {}
    void list(Object x) {}
}
class Inputs {
    void same(Sink s, FileInputStream x) { s.read(x); }
    void later(Sink s, FileInputStream x) { s.more(x); }
    void caught(Sink s) {
        try { throw new SQLException(); }
        catch (SQLException e) { s.log(e); }
    }
    void items(Sink s, LinkedList<String> xs) { s.list(xs); }
    void set(Sink s, HashSet<String> xs) { s.list(xs); }
}
"#,
        )],
        &[
            "Inputs.same -> Inputs.java:Sink.read | void read(InputStream in)",
            "Inputs.later -> Inputs.java:Sink.more | void more(InputStream in)",
            "Inputs.caught -> Inputs.java:Sink.log | void log(Throwable x)",
            "Inputs.items -> Inputs.java:Sink.list | void list(List<?> xs)",
            "Inputs.set -> Inputs.java:Sink.list | void list(Object x)",
        ],
    );
}

#[test]
fn java_receivers_keep_dimensions_on_each_declarator() {
    check(
        &[(
            "Matrices.java",
            r#"
import java.util.List;
class Sink {
    void send(Object[] xs) {}
    void send(Object[][] xs) {}
    void send(Object[][][] xs) {}
    void take(Object xs[]) {}
    void take(Object xs[][]) {}
    void group(List<?>[] xs) {}
    void group(String x) {}
}
class Matrices {
    String stored[][];
    String make()[][] { return null; }
    void factory(Sink s) { s.send(this.make()); }
    void groups(Sink s, List<String> values[][]) { for (var xs : values) s.group(xs); }
    static {
        String xs = "";
        class Inner {
            String xs[][];
            void go(Sink s) { s.send(xs); }
        }
    }
    void parameter(Sink[] all, String xs[][]) { for (Sink s : all) s.send(xs); }
    void local(Sink[] all) {
        String xs[] = null, ys[] /* [] */ [] = null;
        for (Sink s : all) { s.send(xs); s.send(ys); }
    }
    void field(Sink[] all) { for (Sink s : all) s.send(this.stored); }
    void leading(Sink s, String[][] xs) { s.send(xs); }
    void mixed(Sink s, String[] xs[][]) { s.send(xs); }
    void formal(Sink s, String[][] xs) { s.take(xs); }
    void each(Sink s, String[][][] rows) { for (String xs[][] : rows) s.send(xs); }
}
"#,
        )],
        &[
            "Matrices.factory -> Matrices.java:Matrices.make | String make()[][]",
            "Matrices.factory -> Matrices.java:Sink.send | void send(Object[][] xs)",
            "Matrices.groups -> Matrices.java:Sink.group | void group(List<?>[] xs)",
            "Inner.go -> Matrices.java:Sink.send | void send(Object[][] xs)",
            "Matrices.parameter -> Matrices.java:Sink.send | void send(Object[][] xs)",
            "Matrices.local -> Matrices.java:Sink.send | void send(Object[] xs)",
            "Matrices.local -> Matrices.java:Sink.send | void send(Object[][] xs)",
            "Matrices.field -> Matrices.java:Sink.send | void send(Object[][] xs)",
            "Matrices.leading -> Matrices.java:Sink.send | void send(Object[][] xs)",
            "Matrices.mixed -> Matrices.java:Sink.send | void send(Object[][][] xs)",
            "Matrices.formal -> Matrices.java:Sink.take | void take(Object xs[][])",
            "Matrices.each -> Matrices.java:Sink.send | void send(Object[][] xs)",
        ],
    );
}

#[test]
fn java_receivers_distinguish_arguments_from_the_same_field_declaration() {
    check(
        &[(
            "Fields.java",
            r#"
class Sink {
    void send(Object[] row) {}
    void send(Object[][] grid) {}
}
class Fields {
    String one[], matrix[][];
    String grid[][], row[];
    String[][] separate;
    void first(Sink[] sinks) { for (Sink s : sinks) s.send(one); }
    void second(Sink[] sinks) { for (Sink s : sinks) s.send(matrix); }
    void explicit(Sink[] sinks) { for (Sink s : sinks) s.send(this.matrix); }
    void reversed(Sink[] sinks) { for (Sink s : sinks) s.send(row); }
    void control(Sink[] sinks) { for (Sink s : sinks) s.send(separate); }
}
"#,
        )],
        &[
            "Fields.first -> Fields.java:Sink.send | void send(Object[] row)",
            "Fields.second -> Fields.java:Sink.send | void send(Object[][] grid)",
            "Fields.explicit -> Fields.java:Sink.send | void send(Object[][] grid)",
            "Fields.reversed -> Fields.java:Sink.send | void send(Object[] row)",
            "Fields.control -> Fields.java:Sink.send | void send(Object[][] grid)",
        ],
    );
}

#[test]
fn java_receivers_use_each_inherited_field_type_for_receivers_and_arguments() {
    check(
        &[
            (
                "Batches.java",
                r#"
class Sink {
    void send(Object[] row) {}
    void send(Object[][] grid) {}
}
class Batches {
    Sink first, batch[];
    Sink others[], spare;
    String[] row, matrix[];
}
"#,
            ),
            (
                "Outbox.java",
                r#"
class Outbox extends Batches {
    void loop() { for (var s : this.batch) s.send(matrix); }
    void direct() { this.spare.send(row); }
    void shadow(String[] matrix) { for (var s : batch) s.send(matrix); }
}
"#,
            ),
        ],
        &[
            "Outbox.loop -> Batches.java:Sink.send | void send(Object[][] grid)",
            "Outbox.direct -> Batches.java:Sink.send | void send(Object[] row)",
            "Outbox.shadow -> Batches.java:Sink.send | void send(Object[] row)",
        ],
    );
}

#[test]
fn java_receivers_require_a_match_on_every_exit_to_the_next_statement() {
    check(
        &[(
            "Gate.java",
            r#"
class Stored {
    void send(int n) {}
    void send(String s) {}
}
class Match {
    void send(int n) {}
    void send(String s) {}
}
class Gate {
    Stored item;
    void viaWhile(Object x) {
        while (!(x instanceof Match item)) x = new Match();
        item.send(1);
    }
    void viaFor(Object x) {
        for (; !(x instanceof Match item);) x = new Match();
        item.send(1);
    }
    void viaDo(Object x) {
        do { x = new Match(); } while (!(x instanceof Match item));
        item.send(1);
    }
    void guard(Object x, boolean stop) {
        if (!(x instanceof Match item)) { if (stop) return; else throw new IllegalStateException(); }
        item.send(1);
    }
    void breakWhile(Object x, boolean stop) {
        while (!(x instanceof Match item)) { if (stop) break; x = new Match(); }
        item.send(1);
    }
    void breakFor(Object x, boolean stop) {
        for (; !(x instanceof Match item);) { if (stop) break; x = new Match(); }
        item.send(1);
    }
    void breakDo(Object x, boolean stop) {
        do { if (stop) break; x = new Match(); } while (!(x instanceof Match item));
        item.send(1);
    }
    void fallsThrough(Object x, boolean stop) {
        if (!(x instanceof Match item)) { if (stop) return; }
        item.send(1);
    }
    void innerBreak(Object x, boolean stop) {
        while (!(x instanceof Match item)) { while (stop) { break; } x = new Match(); }
        item.send(1);
    }
    void switchBreak(Object x, int k) {
        while (!(x instanceof Match item)) { switch(k) { case 1: break; } x = new Match(); }
        item.send(1);
    }
    void explicit(Object x) {
        while (!(x instanceof Match item)) x = new Match();
        this.item.send(1);
    }
}
"#,
        )],
        &[
            "Gate.viaWhile -> Gate.java:Match.send | void send(int n)",
            "Gate.viaFor -> Gate.java:Match.send | void send(int n)",
            "Gate.viaDo -> Gate.java:Match.send | void send(int n)",
            "Gate.guard -> Gate.java:Match.send | void send(int n)",
            "Gate.breakWhile -> Gate.java:Stored.send | void send(int n)",
            "Gate.breakFor -> Gate.java:Stored.send | void send(int n)",
            "Gate.breakDo -> Gate.java:Stored.send | void send(int n)",
            "Gate.fallsThrough -> Gate.java:Stored.send | void send(int n)",
            "Gate.innerBreak -> Gate.java:Match.send | void send(int n)",
            "Gate.switchBreak -> Gate.java:Match.send | void send(int n)",
            "Gate.explicit -> Gate.java:Stored.send | void send(int n)",
        ],
    );
}

#[test]
fn java_receivers_restore_fields_outside_statement_headers() {
    check(
        &[(
            "Scope.java",
            r#"class Field { void use() {} }
class Local implements AutoCloseable { public void close() {} void use() {} }
class Scope {
    Field item;
    void before() { item.use(); try (Local item = new Local()) {} }
    void body() { try (Local item = new Local()) { item.use(); } }
    void handler() { try (Local item = new Local()) {} catch (Exception e) { item.use(); } }
    void cleanup() { try (var item = new Local()) {} finally { item.use(); } }
    void loop(boolean more) { for (Local item = new Local(); more; ) break; item.use(); }
    void match(Object x) { a: while (!(x instanceof Local item)) { x = new Local(); } item.use(); }
    void leave(Object x) { a: while (!(x instanceof Local item)) { for (;;) break a; } item.use(); }
}"#,
        )],
        &[
            "Scope.before -> Scope.java:Field.use | void use()",
            "Scope.body -> Scope.java:Local.use | void use()",
            "Scope.handler -> Scope.java:Field.use | void use()",
            "Scope.cleanup -> Scope.java:Field.use | void use()",
            "Scope.loop -> Scope.java:Field.use | void use()",
            "Scope.match -> Scope.java:Local.use | void use()",
            "Scope.leave -> Scope.java:Field.use | void use()",
        ],
    );
}
