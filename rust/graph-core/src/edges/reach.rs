//! Which same-file method a bare call provably cannot mean. By default a
//! bare call keeps every candidate of its name; one is dropped only where
//! the caller's own file shows everything the call can reach.
use super::*;
use crate::syntax::shape;

impl Calls<'_> {
    /// Whether the plain calls of `name` in `from` cannot bind the method
    /// `to` of the same file, as `shape::Shape::misses` proves. The tree is
    /// read on the first question only, and there is none in a file whose
    /// calls stay in one class.
    pub(super) fn bare_call_misses(&self, from: Option<&Symbol>, name: &str, to: &Symbol) -> bool {
        let f = self.source;
        let Some(from) = from.filter(|from| {
            shape::known(&f.language)
                && from.kind == "method"
                && to.kind == "method"
                && to.file_path == f.path
                && from.container_id != to.container_id
        }) else {
            return false;
        };
        // C# code that compiles names a static method of another class this
        // way only through `using static`, which another file can declare.
        if f.language == "C#" && to.signature.split_whitespace().any(|w| w == "static") {
            return false;
        }
        let shape = self
            .shape
            .get_or_init(|| shape::read(&f.path, &f.language, &f.content));
        let span = |s: &Symbol| s.source_start_byte..s.source_end_byte;
        shape
            .as_ref()
            .is_some_and(|shape| shape.misses(&f.content, span(from), name, span(to)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    type Files<'a> = &'a [(&'a str, &'a str)];

    // The calls of one profile as `caller -> callee`, by qualified name.
    fn calls(files: Files, full: bool) -> BTreeSet<String> {
        let files: Vec<_> = files
            .iter()
            .map(|&(path, src)| (path.into(), src.into()))
            .collect();
        let mut inv = crate::inventory::fixture_files(&files);
        inv.full = full;
        crate::populate_with_options(&mut inv, 1, false);
        let mut rows = BTreeSet::new();
        let name = |id: &str| id.rsplit(':').next().unwrap_or_default().to_owned();
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                rows.insert(format!("{} -> {}", name(&r.from_id), name(&r.to_id)));
            }
        });
        rows
    }

    // Each edge main gives stays: in both profiles, or in the full one only
    // where the target is in another file.
    fn keeps(what: &str, files: Files, edges: &[&str], fast: bool) {
        for full in [false, true] {
            let got = calls(files, full);
            for edge in edges.iter().filter(|_| full || fast) {
                assert!(
                    got.contains(*edge),
                    "{what}, full={full}: no {edge} in {got:?}"
                );
            }
        }
    }

    const UNRELATED: &[(&str, &str)] = &[
        ("A.java", "class Service { void fetch() {} }\nclass Caller { void own() {} void go() { fetch(); own(); } }\n"),
        ("A.cs", "class Service { void fetch() {} }\nclass Caller { void own() {} void go() { fetch(); own(); } }\n"),
        ("A.kt", "class Service {\n    fun fetch() {}\n}\nclass Caller {\n    fun own() {}\n    fun go() {\n        fetch()\n        own()\n    }\n}\n"),
        ("A.scala", "class Service {\n  def fetch(): Unit = {}\n}\nclass Caller {\n  def own(): Unit = {}\n  def go(): Unit = {\n    fetch()\n    own()\n  }\n}\n"),
        ("A.swift", "class Service { func fetch() {} }\nclass Caller { func own() {}\n  func go() { fetch(); own() } }\n"),
    ];

    #[test]
    fn a_bare_call_drops_a_method_of_an_unrelated_class_in_its_file() {
        for source in UNRELATED {
            for full in [false, true] {
                let got = calls(&[*source], full);
                let what = format!("{} full={full}: {got:?}", source.0);
                assert!(got.contains("Caller.go -> Caller.own"), "{what}");
                assert!(!got.contains("Caller.go -> Service.fetch"), "{what}");
            }
        }
    }

    // A dropped candidate gives its place to nobody: neither the caller's own
    // overload nor a namesake of another file becomes a new edge.
    #[test]
    fn a_dropped_candidate_still_counts_as_a_namesake() {
        let near = "class Service { void fetch() {} }\nclass Caller {\n  void go() { fetch(); }\n\n\n  void fetch(int i) {}\n}\n";
        let far = ("B.java", "class Far { void fetch() {} }\n");
        for full in [false, true] {
            for files in [&[("A.java", near)][..], &[UNRELATED[0], far][..]] {
                let got = calls(files, full);
                assert!(!got.iter().any(|e| e.contains("fetch")), "{got:?}");
            }
        }
    }

    // Constructs an earlier, broader rule lost edges on.
    #[test]
    fn a_caller_the_file_does_not_show_completely_keeps_its_edges() {
        let palette = "extension Theme { struct Palette { func base() {} } }\nextension Theme.Palette { func dark() { base() } }\n";
        keeps(
            "Swift nested type in an extension",
            &[("A.swift", palette)],
            &["Theme.Palette.dark -> Palette.base"],
            true,
        );
        let category = (
            "C.h",
            "@interface UIViewController (Story)\n- (void)nib;\n@end\n",
        );
        let own = "extension UIViewController { func pin() {}\n  func go() { pin() } }\nclass Card: UIViewController { func show() { pin() } }\n";
        keeps(
            "Swift beside an Objective-C category",
            &[category, ("A.swift", own)],
            &[
                "UIViewController.go -> UIViewController.pin",
                "Card.show -> UIViewController.pin",
            ],
            true,
        );
        for proto in ["Hashable", "Equatable"] {
            let src = format!("extension {proto} {{ func same() {{}} }}\nenum Side {{ case left\n  func go() {{ same() }} }}\n");
            keeps(
                "Swift implicit conformance",
                &[("A.swift", &src)],
                &[&format!("Side.go -> {proto}.same")],
                true,
            );
        }
        let pointer = "struct Dev { public void Open() {} }\nunsafe class Host { void Go(Dev* d) { d->Open(); } }\n";
        keeps(
            "C# pointer call",
            &[("A.cs", pointer)],
            &["Host.Go -> Dev.Open"],
            true,
        );
        let behind = "public class PageBase { protected void Track() {} }\npublic partial class Main { void Go() { Track(); } }\n";
        keeps(
            "C# base in .razor",
            &[
                ("Main.razor", "@inherits PageBase\n"),
                ("Main.razor.cs", behind),
            ],
            &["Main.Go -> PageBase.Track"],
            true,
        );
        keeps(
            "C# base in .xaml",
            &[
                (
                    "Main.xaml",
                    "<local:PageBase x:Class=\"Main\"></local:PageBase>\n",
                ),
                ("Main.xaml.cs", behind),
            ],
            &["Main.Go -> PageBase.Track"],
            true,
        );
        let typed = "class M { static <T> T of(T t) { return t; } }\nclass Caller { void go() { M.<String>of(\"x\"); } }\n";
        keeps(
            "Java typed generic call",
            &[("A.java", typed)],
            &["Caller.go -> M.of"],
            true,
        );
        let base = "package a\nopen class BaseVm {\n    companion object {\n        @JvmStatic\n        fun stat() {}\n    }\n}\n";
        keeps(
            "Java call of an inherited companion method",
            &[
                ("a/BaseVm.kt", base),
                (
                    "a/Vm.java",
                    "package a;\nclass Vm extends BaseVm { void go() { stat(); } }\n",
                ),
            ],
            &["Vm.go -> BaseVm.Companion.stat"],
            false,
        );
        let split = "class Codes(private val prefs: Prefs) {\n    private fun isExemptActivity(a: Activity): Boolean = set.contains(a)\n    fun onResumed(a: Activity): Boolean {\n        var asked = false\n        if ((!asked && prefs.stamp != 0L) || later) {\n            asked = true\n        }\n        return asked\n    }\n    fun isLocked(a: Activity): Boolean {\n        return !isExemptActivity(a)\n    }\n}\n";
        let got = calls(&[("A.kt", split)], true);
        assert!(
            got.iter()
                .any(|e| e.contains("isLocked -> ") && e.ends_with("isExemptActivity")),
            "{got:?}"
        );
    }

    #[test]
    fn a_caller_outside_the_rule_keeps_its_edges() {
        let hit = &["Caller.go -> Service.fetch"][..];
        let java = |head: &str, class: &str, body: &str| {
            format!("{head}class Service {{ void fetch() {{}} }}\n{class} {{ void go() {{ {body} }} }}\n")
        };
        for (what, src) in [
            (
                "external base",
                java("", "class Caller extends Activity", "fetch();"),
            ),
            (
                "static import",
                java("import static u.Util.help;\n", "class Caller", "fetch();"),
            ),
            (
                "wildcard import",
                java("import u.*;\n", "class Caller", "fetch();"),
            ),
            (
                "lambda",
                java("", "class Caller", "Runnable r = () -> fetch();"),
            ),
            (
                "inside and outside a lambda",
                java("", "class Caller", "fetch(); Runnable r = () -> fetch();"),
            ),
            (
                "bare and qualified",
                java("", "class Caller", "fetch(); new Service().fetch();"),
            ),
            (
                "anonymous class in the caller",
                java(
                    "",
                    "class Caller",
                    "Object o = new Service() { int x; }; fetch();",
                ),
            ),
            (
                "parse error",
                java("", "class Caller", "fetch();") + "class Broken { void x( }\n",
            ),
        ] {
            keeps(what, &[("A.java", &src)], hit, true);
        }
        keeps(
            "base in another file",
            &[
                ("A.java", &java("", "class Caller extends Base", "fetch();")),
                ("B.java", "class Base {}\n"),
            ],
            hit,
            true,
        );
        for (what, class, body) in [
            (
                "partial class",
                "partial class Caller",
                "void go() { fetch(); }",
            ),
            (
                "extension method",
                "static class Caller",
                "static void go(this string s) { fetch(); }",
            ),
            (
                "anonymous method",
                "class Caller",
                "void go() { System.Action a = delegate { fetch(); }; }",
            ),
        ] {
            let src =
                format!("class Service {{ public void fetch() {{}} }}\n{class} {{ {body} }}\n");
            keeps(what, &[("A.cs", &src)], hit, true);
        }
        for (what, head, go) in [
            (
                "star import",
                "import u.*\n",
                "fun go() {\n        fetch()\n    }",
            ),
            (
                "receiver lambda",
                "",
                "fun go(s: Service) {\n        s.apply {\n            fetch()\n        }\n    }",
            ),
            (
                "member extension",
                "",
                "fun Service.go() {\n        fetch()\n    }",
            ),
        ] {
            let src = format!(
                "{head}class Service {{\n    fun fetch() {{}}\n}}\nclass Caller {{\n    {go}\n}}\n"
            );
            keeps(what, &[("A.kt", &src)], hit, true);
        }
        let extension =
            "class Service {\n    fun fetch() {}\n}\nfun Service.go() {\n    fetch()\n}\n";
        keeps(
            "extension function",
            &[("A.kt", extension)],
            &["go -> Service.fetch"],
            true,
        );
        for (what, head, go) in [
            ("wildcard import", "import u.Util._\n", "fetch()"),
            ("closure", "", "xs.foreach(x => fetch())"),
        ] {
            let src = format!("{head}class Service {{\n  def fetch(): Unit = {{}}\n}}\nclass Caller {{\n  def go(): Unit = {{\n    {go}\n  }}\n}}\n");
            keeps(what, &[("A.scala", &src)], hit, true);
        }
        let closure =
            "class Service { func fetch() {} }\nclass Caller { func go() { run { fetch() } } }\n";
        keeps("Swift closure", &[("A.swift", closure)], hit, true);
    }

    #[test]
    fn a_call_the_language_binds_keeps_its_edge() {
        let java = "interface Greeter { default void greet() {} }\nclass Root { void deep() {} }\nclass Parent extends Root { void local() {} }\nclass Child extends Parent implements Greeter {\n  void own() {}\n  void a() { own(); local(); deep(); greet(); }\n  class Inner { void b() { own(); local(); } }\n  void c() { Runnable r = new Runnable() { public void run() { own(); } }; }\n}\n";
        keeps(
            "Java",
            &[("A.java", java)],
            &[
                "Child.a -> Child.own",
                "Child.a -> Parent.local",
                "Child.a -> Root.deep",
                "Child.a -> Greeter.greet",
                "Inner.b -> Child.own",
                "Inner.b -> Parent.local",
                "Child.run -> Child.own",
            ],
            true,
        );
        let cs = "class Base<T> { protected void Local() {} }\nclass Child : Base<int> { void A() { Local(); } class Inner { void B() { A(); } } }\n";
        keeps(
            "C#",
            &[("A.cs", cs)],
            &["Child.A -> Base.Local", "Inner.B -> Child.A"],
            true,
        );
        let kt = "open class Base {\n    fun local() {}\n    companion object {\n        fun shared() {}\n    }\n}\nclass Child : Base() {\n    fun a() {\n        local()\n        shared()\n    }\n}\n";
        keeps(
            "Kotlin",
            &[("A.kt", kt)],
            &["Child.a -> Base.local", "Child.a -> Base.Companion.shared"],
            true,
        );
        let scala = "trait Base {\n  def local(): Unit = {}\n}\nclass Child extends Base {\n  def a(): Unit = {\n    local()\n  }\n}\n";
        keeps(
            "Scala",
            &[("A.scala", scala)],
            &["Child.a -> Base.local"],
            true,
        );
        let swift = "class Base { func local() {} }\nclass Child: Base {}\nextension Child { func a() { local() } }\n";
        keeps(
            "Swift",
            &[("A.swift", swift)],
            &["Child.a -> Base.local"],
            true,
        );
    }
}
