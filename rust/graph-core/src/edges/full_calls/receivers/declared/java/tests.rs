//! Match the declaration as well as the method name. Overloads share a name.
use super::super::*;

fn check(files: &[(&str, &str)], expected: &[&str]) {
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
