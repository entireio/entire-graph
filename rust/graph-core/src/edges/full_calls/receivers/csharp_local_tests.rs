//! Check the complete call set for each C# source.
use super::*;

fn check(sources: &[(&str, &str)], expected: &[(&str, &str)]) {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: match path.rsplit('.').next() {
                Some("cs") => "C#",
                Some("fs") => "F#",
                _ => "",
            }
            .into(),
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
    let names = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s.qualified_name.as_str()))
        .collect::<HashMap<_, _>>();
    let mut found = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            let name = |id: &str| names.get(id).copied().unwrap_or("").to_owned();
            found.push((name(&r.from_id), name(&r.to_id)));
        }
    });
    let mut expected: Vec<_> = expected
        .iter()
        .map(|&(from, to)| (from.to_owned(), to.to_owned()))
        .collect();
    found.sort();
    found.dedup();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn csharp_foreach_variables_and_typed_locals_have_a_class() {
    check(
        &[(
            "A.cs",
            "class Order { public void Settle() {} }\n\
             class Shop {\n\
             \x20 void Typed(object xs) { foreach (Order x in xs) { x.Settle(); } }\n\
             \x20 void Inferred(Order[] xs) { foreach (var x in xs) { x.Settle(); } }\n\
             \x20 void Single(Order[] xs) { foreach (var x in xs) x.Settle(); }\n\
             \x20 void Local(object y) { Order x = (Order)y; x.Settle(); }\n\
             \x20 void Unknown(dynamic xs) { foreach (var x in xs) { x.Settle(); } }\n\
             \x20 void Generic<Order>(Order[] xs) { foreach (Order x in xs) { x.Settle(); } }\n\
             }\n",
        )],
        &[
            ("Shop.Typed", "Order.Settle"),
            ("Shop.Inferred", "Order.Settle"),
            ("Shop.Local", "Order.Settle"),
            ("Shop.Single", "Order.Settle"),
        ],
    );
}

#[test]
fn a_csharp_local_built_with_new_has_the_constructed_type() {
    check(
        &[(
            "a.cs",
            "using System; using System.Collections.Generic;\n\
             interface IR { void Run(); }\n\
             class Base1 { public virtual void Run() {} public void Bs() {} }\n\
             class Impl : Base1, IR, IDisposable { public override void Run() {} public void Dispose() {} }\n\
             class U {\n\
             \x20 static Base1 Get() => null;\n\
             \x20 void Interface() { IR r = new Impl(); r.Run(); }\n\
             \x20 void Base() { Base1 r = new Impl(); r.Run(); r.Bs(); }\n\
             \x20 void External() { IDisposable r = new Impl(); r.Dispose(); }\n\
             \x20 void Using() { using IDisposable r = new Impl(); r.Dispose(); }\n\
             \x20 void Block() { using (IDisposable r = new Impl()) { r.Dispose(); } }\n\
             \x20 void Implied() { Impl r = new(); r.Run(); }\n\
             \x20 void Qualified() { Ext.IThing r = new Impl(); r.Run(); }\n\
             \x20 void Dynamic() { dynamic r = new Impl(); r.Run(); }\n\
             \x20 void Later() { Base1 r = null; if (r == null) { r = new Impl(); } r.Run(); }\n\
             \x20 void Replaced() { Base1 r = new Impl(); r = Get(); r.Run(); }\n\
             \x20 void Passed() { Base1 r = new Impl(); Fill(out r); r.Run(); }\n\
             \x20 void Scoped() { { var r = new Impl(); } { Base1 r = Get(); r.Run(); } }\n\
             \x20 void Items() { var rs = new List<Impl>(); foreach (var r in rs) { r.Run(); } }\n\
             }\n",
        )],
        &[
            ("U.Interface", "Impl.Run"),
            ("U.Base", "Impl.Run"),
            ("U.Base", "Base1.Bs"),
            ("U.External", "Impl.Dispose"),
            ("U.Using", "Impl.Dispose"),
            ("U.Block", "Impl.Dispose"),
            ("U.Implied", "Impl.Run"),
            ("U.Qualified", "Impl.Run"),
            ("U.Dynamic", "Impl.Run"),
            ("U.Later", "Impl.Run"),
            ("U.Replaced", "Base1.Run"),
            ("U.Replaced", "U.Get"),
            ("U.Passed", "Base1.Run"),
            ("U.Scoped", "Base1.Run"),
            ("U.Scoped", "U.Get"),
            ("U.Items", "Impl.Run"),
        ],
    );
}

#[test]
fn a_csharp_local_meets_a_type_of_another_language() {
    check(
        &[
            (
                "a.fs",
                "module Shop\ntype Order() =\n    member this.Settle() = ()\n",
            ),
            (
                "U.cs",
                "class U { void One(object o) { Order p = (Order)o; p.Settle(); } }\n",
            ),
        ],
        &[("U.One", "Order.Settle")],
    );
}

#[test]
fn a_csharp_local_matches_the_type_of_its_arity() {
    check(
        &[
            (
                "P.cs",
                "partial class Policy { public void Plain() {} public void Go() {} }\n",
            ),
            (
                "Q.cs",
                "partial class Policy<T> { public void Typed() {} public void Go() {} }\n",
            ),
            ("R.cs", "class Other { public void Go() {} }\n"),
            ("S.cs", "class Kept : Policy { }\nclass Kept<T> : Policy<T> { }\n"),
            (
                "I.cs",
                "interface IRun { void Fire(); }\ninterface IRun<T> { void Fire(); }\n\
                 class RunA : IRun { public void Fire() {} }\n\
                 class RunB<T> : IRun<T> { public void Fire() {} }\n\
                 class V { void Plain(object o) { IRun r = (IRun)o; r.Fire(); }\n\
                 \x20 void Generic(object o) { IRun<int> r = (IRun<int>)o; r.Fire(); } }\n",
            ),
            (
                "U.cs",
                "class U {\n\
                 \x20 void One(object o) { Policy p = (Policy)o; p.Plain(); p.Typed(); }\n\
                 \x20 void Two(object o) { Policy<int> p = (Policy<int>)o; p.Typed(); p.Plain(); }\n\
                 \x20 void Made() { var p = new Policy<int>(); p.Typed(); p.Plain(); }\n\
                 \x20 void Under(object o) { Kept p = (Kept)o; p.Plain(); p.Typed(); }\n\
                 \x20 void Outside(object o) { Other<int> p = (Other<int>)o; p.Go(); }\n\
                 }\n",
            ),
        ],
        &[
            ("U.One", "Policy.Plain"),
            ("U.Two", "Policy.Typed"),
            ("U.Made", "Policy.Typed"),
            ("U.Under", "Policy.Plain"),
            ("V.Plain", "IRun.Fire"),
            ("V.Generic", "IRun.Fire"),
        ],
    );
}

#[test]
fn a_local_given_what_a_method_returns_is_not_the_object_it_ran_on() {
    check(
        &[(
            "a.cs",
            "class Base { public virtual void M() {} public Base Fresh() { return new Base(); } }\n\
             class Sub : Base { public override void M() {} }\n\
             class U {\n\
             \x20 void Chain() { var x = new Sub() { }.Fresh(); x.M(); }\n\
             \x20 void Plain() { var x = new Sub(); x.M(); }\n}\n",
        )],
        &[("U.Plain", "Sub.M")],
    );
    // A builder method returns the class it is called on.
    check(
        &[
            (
                "Builder.cs",
                "class Steps { public Builder Add(int n) { return null; } }\n\
                 class Builder { public Steps Step; public void Build() {} }\n",
            ),
            (
                "Use.cs",
                "class U {\n\
                 \x20 void Go() { var b = new Builder().Step.Add(1); b.Build(); }\n\
                 \x20 void Text() { var b = new Builder().ToString(); b.Build(); }\n}\n",
            ),
        ],
        &[("U.Go", "Builder.Build")],
    );
}

#[test]
fn a_csharp_collection_of_the_repository_can_yield_anything() {
    check(
        &[
            ("a.cs", "public class Item { public void Ping() {} }\n\
                 public class Other { public void Ping() {} }\n\
                 public class List<T> { public IEnumerator<Other> GetEnumerator() { yield return new Other(); } }\n\
                 public class Queue { }\n\
                 public class App {\n\
                 \x20   public void Run(List<Item> items) { foreach (var item in items) { item.Ping(); } }\n\
                 \x20   public void Standard(Queue<Item> items) { foreach (var item in items) { item.Ping(); } }\n\
                 }\n"),
        ],
        &[
            ("App.Standard", "Item.Ping"),
        ],
    );
}

#[test]
fn a_csharp_local_written_in_a_tuple_has_its_declared_type() {
    check(
        &[(
            "a.cs",
            "class Slow { public virtual void Run() {} }\nclass Fast : Slow { public override void Run() {} }\n\
             class U {\n\
             \x20 static Slow Get() => null;\n  static void Fill(int n, ref Slow s) {}\n\
             \x20 void Tuple() { Slow r = new Fast(); int n; (r, n) = (Get(), 0); r.Run(); }\n\
             \x20 void Nested() { Slow r = new Fast(); int n; (n, (r, _)) = (0, (Get(), 1)); r.Run(); }\n\
             \x20 void Named() { Slow r = new Fast(); Fill(n: 1, s: ref r); r.Run(); }\n\
             \x20 void Alias() { Slow r = new Fast(); ref Slow q = ref r; q = Get(); r.Run(); }\n\
             \x20 void Each() { Slow r = new Fast(); foreach ((r, _) in Pairs()) { r.Run(); } }\n\
             \x20 void Var(bool q) { var r = new Slow(); if (q) { r = new Fast(); } r.Run(); }\n\
             }\n",
        )],
        &[
            ("U.Tuple", "Slow.Run"),
            ("U.Tuple", "U.Get"),
            ("U.Nested", "Slow.Run"),
            ("U.Nested", "U.Get"),
            ("U.Named", "Slow.Run"),
            ("U.Named", "U.Fill"),
            ("U.Alias", "Slow.Run"),
            ("U.Alias", "U.Get"),
            ("U.Each", "Slow.Run"),
            ("U.Var", "Slow.Run"),
        ],
    );
}

#[test]
fn csharp_foreach_tuple_targets_take_effect_after_the_collection() {
    check(
        &[(
            "Targets.cs",
            r#"class Base {
    public virtual void Run() {}
    public virtual (Base, int)[] Rows() => null;
}
class Child : Base {
    public override void Run() {}
    public override (Base, int)[] Rows() => null;
}
class Use {
    void Mixed() {
        Base x = new Child();
        foreach ((x, int count) in x.Rows()) x.Run();
    }
    void Nested() {
        Base x = new Child();
        foreach ((var count, (x, _)) in Pairs()) { x.Run(); }
        x = new Child();
        x.Run();
    }
    void Declared() {
        Base x = new Child();
        foreach (var (row, _) in x.Rows()) { x.Run(); }
    }
}"#,
        )],
        &[
            ("Use.Mixed", "Child.Rows"),
            ("Use.Mixed", "Base.Run"),
            ("Use.Nested", "Base.Run"),
            ("Use.Nested", "Child.Run"),
            ("Use.Declared", "Child.Rows"),
            ("Use.Declared", "Child.Run"),
        ],
    );
}

#[test]
fn a_csharp_overload_is_chosen_by_the_number_of_arguments() {
    let calls = |body: &str| {
        let source = format!(
            "class T {{\n\
             \x20 public void M(Dictionary<int, string> a, int b = 1) {{}}\n\
             \x20 public void M() {{}}\n\
             \x20 public void M(string s, int a, (int, int) b) {{}}\n\
             \x20 public void P(int a) {{}}\n\
             \x20 public void P(int a, params int[] more) {{}}\n\
             \x20 public void Q(int a) {{}}\n\
             \x20 public void Q(string a) {{}}\n\
             }}\ninterface I {{\n\
             \x20 void R(int a);\n\
             \x20 void R(int a, int b);\n\
             }}\nclass Im : I {{\n\
             \x20 public void R(int a) {{}}\n\
             \x20 public void R(int a, int b) {{}}\n\
             }}\nclass U {{ void Go(T t, I i) {{ {body} }} }}\n"
        );
        let mut inv = Inventory {
            files: vec![File {
                id: "file:a.cs".into(),
                path: "a.cs".into(),
                language: "C#".into(),
                content: source.into(),
                ..Default::default()
            }],
            full: true,
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut lines = Vec::new();
        crate::edges::resolve(&inv, &mut |r| {
            let to = inv.files[0].symbols.iter().find(|s| s.id == r.to_id);
            if let Some(to) = to.filter(|_| r.kind == "CALLS") {
                lines.push(to.start_line);
            }
        });
        lines.sort_unstable();
        lines
    };
    for (body, expected) in [
        ("t.M();", vec![3]),
        ("t.M( );", vec![3]),
        ("t.M(/* none, here */);", vec![3]),
        ("t.M(/* a */ // b, c\n  /* d */);", vec![3]),
        ("t.M(/* label */ \"value\");", vec![2]),
        ("t.M(// label\n  $\"value\");", vec![2]),
        ("t.M(\"\" /* , */);", vec![2]),
        ("t.M(\"\");", vec![2]),
        ("t.M(\"a, b\");", vec![2]),
        ("t.M(new D<int, int>(), 1, (1, 2));", vec![4]),
        ("t.M(x, 2);", vec![2]),
        ("t.M(\"a, b\", F(1, 2), (1, 2));", vec![4]),
        ("t.M(); t.M(\"\", 1, x);", vec![3, 4]),
        // The comma between type arguments stays inside the first argument.
        ("t.M(new D<int, int>(), 1);", vec![2]),
        // No unique fit leaves the first overload in place.
        ("t.M(1, 2, 3, 4);", vec![2]),
        ("t.P(1);", vec![5]),
        ("t.P(1, 2, 3);", vec![6]),
        ("t.Q(\"\");", vec![7]),
        ("i.R(1);", vec![11, 15]),
        ("i.R(1, 2);", vec![12, 16]),
    ] {
        assert_eq!(calls(body), expected, "{body}");
    }
}

#[test]
fn csharp_callback_writes_follow_execution_before_the_read() {
    check(
        &[(
            "Steps.cs",
            r#"using System;
using System.Collections.Generic;
using System.Threading.Tasks;
class Base { public virtual void Run() {} }
class Child : Base { public override void Run() {} }
class Steps {
    void Now(Task gate) {
        Base x = new Base();
        Action set = async () => { x = new Child(); await gate; };
        set();
        x.Run();
    }
    void Later(Task gate) {
        Base x = new Base();
        Action set = async () => { await gate; x = new Child(); };
        set();
        x.Run();
    }
    void Ready() {
        Base x = new Base();
        Action set = async () => { await Task.CompletedTask; x = new Child(); };
        set();
        x.Run();
    }
    void MayReplace(Task gate) {
        Base x = new Child();
        Action set = async () => { await gate; x = new Base(); };
        set();
        x.Run();
    }
    async Task Wait(Task gate) {
        Base x = new Base();
        async Task Set() { await gate; x = new Child()!; }
        await Set().ConfigureAwait(false);
        x.Run();
    }
    void Wrapped() {
        var x = (new Child()!)!;
        x.Run();
    }
    void Lazy() {
        Base x = new Child();
        IEnumerable<int> Set() { x = new Base(); yield return 1; }
        Set();
        x.Run();
    }
}"#,
        )],
        &[
            ("Steps.Now", "Child.Run"),
            ("Steps.Later", "Base.Run"),
            ("Steps.Lazy", "Child.Run"),
            ("Steps.Ready", "Child.Run"),
            ("Steps.MayReplace", "Base.Run"),
            ("Steps.Wait", "Child.Run"),
            ("Steps.Wrapped", "Child.Run"),
        ],
    );
}

#[test]
fn csharp_ready_await_depends_on_the_bound_task_owner() {
    let body = r#"class Base { public virtual void Run() {} }
class Child : Base { public override void Run() {} }
class Use {
    void Read() {
        Base x = new Child();
        System.Action read = async () => { await Task.CompletedTask; x.Run(); };
        read();
        x = new Base();
    }
    void Factory() {
        Base x = new Child();
        var pending = Task.FromResult(1);
        System.Action read = async () => { await pending.ConfigureAwait(false); x.Run(); };
        read();
        x = new Base();
    }
}"#;
    let gates = r#"class Gates {
    public static System.Threading.Tasks.Task CompletedTask => System.Threading.Tasks.Task.Delay(1);
    public static System.Func<int, System.Threading.Tasks.Task> FromResult = n => CompletedTask;
}"#;
    let delayed = [("Use.Read", "Base.Run"), ("Use.Factory", "Base.Run")];
    let ready = [("Use.Read", "Child.Run"), ("Use.Factory", "Child.Run")];
    check(
        &[
            ("Use.cs", &format!("using Task = Gates;\n{body}")),
            ("Gates.cs", gates),
        ],
        &delayed,
    );
    check(
        &[
            ("Use.cs", body),
            ("Gates.cs", &format!("global using Task = Gates;\n{gates}")),
        ],
        &delayed,
    );
    check(
        &[
            ("Use.cs", body),
            ("Imports.cs", "global using System.Threading.Tasks;"),
        ],
        &ready,
    );
    check(
        &[(
            "Use.cs",
            &format!("using Task = global::System.Threading.Tasks.ValueTask;\n{body}"),
        )],
        &ready,
    );
    check(
        &[
            (
                "Use.cs",
                &format!("namespace Inner {{ using System.Threading.Tasks;\n{body} }}"),
            ),
            ("Imports.cs", "global using System;"),
        ],
        &ready,
    );
    check(
        &[(
            "Use.cs",
            &format!(
                "using System.Threading.Tasks;\n{body}\n{}",
                gates.replace("class Gates", "class Task")
            ),
        )],
        &delayed,
    );
}
