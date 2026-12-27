//! Which methods a bare call (`fetch()`, no receiver) can bind to. The
//! bare-call paths of the fast scan, `bound_targets` and the C++ resolver
//! ask `Reach` before they accept a candidate of kind `method`; import
//! paths and the flow pass name or spell their targets otherwise.
use super::*;

/// The languages where a bare call may name a method of an enclosing class.
pub(super) fn bare_methods(language: &str) -> bool {
    matches!(
        language,
        "Java"
            | "C#"
            | "C++"
            | "Dart"
            | "Elixir"
            | "Groovy"
            | "Kotlin"
            | "Scala"
            | "Ruby"
            | "Swift"
            | "Rust"
    )
}

/// The receiver type of a Kotlin extension function, `Svc` of
/// `fun Svc.ext()`, read from its declared signature.
pub(super) fn kotlin_receiver(s: &Symbol) -> Option<&str> {
    if s.language != "Kotlin" || s.kind != "function" {
        return None;
    }
    let head = s
        .signature
        .split('(')
        .next()?
        .trim()
        .strip_suffix(&s.name)?
        .strip_suffix('.')?;
    Some(
        head.split_whitespace()
            .next_back()?
            .trim_end_matches('?')
            .rsplit('.')
            .next()?,
    )
}

// The receiver class of a Kotlin extension function, unless the receiver
// is one of its own type parameters (`fun <T : Bound> T.f()`), which the
// extension pass reads with its bound.
fn kotlin_receiver_class(s: &Symbol) -> Option<&str> {
    let receiver = kotlin_receiver(s)?;
    let parameters = s
        .signature
        .split_once("fun")
        .map(|(_, rest)| rest.trim_start())
        .filter(|rest| rest.starts_with('<'))
        .and_then(|rest| rest[1..].split_once('>'))
        .map_or("", |(list, _)| list);
    let declared = parameters.split(',').any(|p| {
        p.split(':')
            .next()
            .and_then(|p| p.split_whitespace().next_back())
            == Some(receiver)
    });
    (!declared).then_some(receiver)
}

// The languages whose bare calls `Reach` judges. In Rust the bare-name
// scan also collects `Type::name()` paths, an Elixir `import` makes another
// module's functions bare-callable and is not read, and Ruby's ancestry is
// not in the hierarchy: there a method stays eligible by name.
fn judged(language: &str) -> bool {
    matches!(
        language,
        "Java" | "C#" | "C++" | "Dart" | "Groovy" | "Kotlin" | "Scala" | "Swift"
    )
}

// The type a Dart extension extends: `Dog` of `extension DogExt on Dog`.
fn dart_on(s: &Symbol) -> Option<&str> {
    if s.language != "Dart" {
        return None;
    }
    let mut words = s.signature.split_whitespace();
    words.next().filter(|w| *w == "extension")?;
    let on = words.skip_while(|w| *w != "on").nth(1)?;
    on.split(['<', '{']).next().filter(|t| !t.is_empty())
}

// Whether `s` is one part of a type declared in several, which share the
// qualified name but not the symbol: a C# `partial` class, a Scala class
// and its companion object in one file, a Swift type and its extensions.
fn part(s: &Symbol) -> bool {
    match s.language.as_str() {
        "C#" => s.signature.split_whitespace().any(|w| w == "partial"),
        "Scala" | "Swift" => true,
        _ => false,
    }
}

// The qualified name of the type that declares `s`: `Caller` of
// `Caller.own`. None for a symbol declared outside every type.
fn owner_name(s: &Symbol) -> Option<&str> {
    let owner = s
        .qualified_name
        .strip_suffix(s.name.as_str())?
        .strip_suffix('.')?;
    (!owner.is_empty()).then_some(owner)
}

/// The classes a caller can reach a method of with a bare call: its own
/// class, every declaration enclosing it, the other parts of these (partial
/// classes, companion objects, extensions and the type a Dart extension is
/// on), and the ancestors of all of them. Ancestors come from the full
/// profile's hierarchy; without it they are unknown, and a method only they
/// declare is not reachable.
pub(super) struct Reach<'s> {
    // False where the language is not judged: every method is reachable.
    judged: bool,
    ids: HashSet<&'s str>,
    // Qualified names of the parts, for a member recorded without a
    // container (a Swift extension's); a Scala name counts in the caller's
    // file only, where a companion object must be declared.
    names: HashSet<&'s str>,
    file: &'s str,
}

impl<'s> Reach<'s> {
    /// `language` is the caller's file's; `owner` is the class of `from`
    /// (its container, or for a C++ member defined out of line the class of
    /// its declaration); `symbols` are the symbols of the caller's file;
    /// `types` gives the types of a qualified name in the caller's language.
    pub(super) fn new(
        language: &str,
        from: Option<&'s Symbol>,
        owner: &'s str,
        symbols: &'s [Symbol],
        supers: Option<&'s HashMap<&'s str, Vec<&'s str>>>,
        types: &dyn Fn(&str) -> Vec<&'s Symbol>,
    ) -> Self {
        let mut reach = Reach {
            judged: judged(language),
            ids: HashSet::new(),
            names: HashSet::new(),
            file: "",
        };
        let Some(from) = from.filter(|_| reach.judged) else {
            return reach;
        };
        reach.file = &from.file_path;
        let mut chain: Vec<&'s Symbol> = vec![];
        let mut named: Vec<&'s str> = vec![];
        if from.language == "Swift" && from.kind == "method" {
            // A Swift extension's method has no container, only its name.
            named.extend(owner_name(from));
        }
        named.extend(kotlin_receiver_class(from));
        let mut at = if is_type(from) || from.kind == "module" {
            from.id.as_str()
        } else {
            owner
        };
        // The caller's class may be declared in another file (a C++ header):
        // its ancestors count even when its symbol is not at hand.
        let mut roots: Vec<&'s str> = vec![];
        while !at.is_empty() && reach.ids.insert(at) {
            roots.push(at);
            let Some(s) = symbols.iter().find(|s| s.id == at) else {
                break;
            };
            chain.push(s);
            at = &s.container_id;
        }
        // A type whose span holds the caller encloses it, also where the
        // extractor records no container for a nested type (C#).
        for s in symbols {
            if is_type(s)
                && s.source_start_byte < s.source_end_byte
                && s.source_start_byte <= from.source_start_byte
                && from.source_end_byte <= s.source_end_byte
                && reach.ids.insert(&s.id)
            {
                roots.push(&s.id);
                chain.push(s);
            }
        }
        for s in &chain {
            if part(s) {
                named.push(&s.qualified_name);
            }
            named.extend(dart_on(s));
        }
        // A Kotlin companion object is part of its class.
        if from.language == "Kotlin" {
            for s in symbols {
                if is_type(s)
                    && chain.iter().any(|c| c.id == s.container_id)
                    && s.signature.split_whitespace().any(|w| w == "companion")
                {
                    reach.ids.insert(&s.id);
                }
            }
        }
        for name in named {
            reach.names.insert(name);
            for s in types(name) {
                // An extension's type is one type; parts must be parts, and a
                // Scala companion sits in its class's file.
                if (part(s) || matches!(from.language.as_str(), "Dart" | "Kotlin"))
                    && (s.language != "Scala" || s.file_path == from.file_path)
                    && reach.ids.insert(&s.id)
                {
                    roots.push(&s.id);
                }
            }
        }
        let Some(supers) = supers else {
            return reach;
        };
        let mut pending: Vec<_> = roots.into_iter().map(|id| (id, 0)).collect();
        while let Some((id, depth)) = pending.pop() {
            if depth > 32 {
                continue;
            }
            for &base in supers.get(id).into_iter().flatten() {
                if reach.ids.insert(base) {
                    pending.push((base, depth + 1));
                    // A Swift protocol extension's members carry only the
                    // protocol's name, the last field of its id.
                    if from.language == "Swift" {
                        if let Some((_, name)) = base.rsplit_once(':') {
                            reach.names.insert(name.split('#').next().unwrap_or(name));
                        }
                    }
                }
            }
        }
        reach
    }

    /// Whether a bare call can bind to a method of the class `owner`.
    pub(super) fn reaches_class(&self, owner: &str) -> bool {
        !self.judged || self.ids.contains(owner)
    }

    /// Whether a bare call can bind to `to`. Anything but a method, a
    /// method declared outside every type, and a constructor (named for its
    /// class, which the call names) are not judged here.
    pub(super) fn reaches(&self, to: &Symbol) -> bool {
        if !self.judged || to.kind != "method" {
            return true;
        }
        let name = owner_name(to);
        if to.container_id.is_empty() && name.is_none()
            || name.is_some_and(|n| n.rsplit('.').next() == Some(to.name.as_str()))
        {
            return true;
        }
        self.ids.contains(to.container_id.as_str())
            || name.is_some_and(|n| {
                self.names.contains(n) && (to.language != "Scala" || to.file_path == self.file)
            })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    fn rows(files: &[(&str, &str)], full: bool) -> Vec<crate::model::Relation> {
        let files: Vec<_> = files
            .iter()
            .map(|&(path, src)| (path.into(), src.into()))
            .collect();
        let mut inv = crate::inventory::fixture_files(&files);
        inv.full = full;
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut rows = Vec::new();
        crate::edges::resolve(&inv, &mut |r| rows.push(r));
        rows
    }

    // The qualified names `from` calls, by the end of each id.
    fn callees<'r>(rows: &'r [crate::model::Relation], from: &str) -> BTreeSet<&'r str> {
        rows.iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(&format!(":{from}")))
            .map(|r| r.to_id.rsplit(':').next().unwrap())
            .collect()
    }

    // `go` calls `fetch`, a method of an unrelated class in its own file,
    // and `go2` calls `pull`, one of an unrelated class in another file.
    const UNRELATED: &[(&str, &[(&str, &str)])] = &[
        (
            "Java",
            &[
                ("U.java", "class Service { void fetch() {} }\nclass Caller {\n  void own() {}\n  void go() { fetch(); own(); }\n}\n"),
                ("R.java", "class Remote { void pull() {} }\n"),
                ("C.java", "class Caller2 {\n  void own2() {}\n  void go2() { pull(); own2(); }\n}\n"),
            ],
        ),
        (
            "C#",
            &[
                ("U.cs", "class Service { void fetch() {} }\nclass Caller {\n  void own() {}\n  void go() { fetch(); own(); }\n}\n"),
                ("R.cs", "class Remote { void pull() {} }\n"),
                ("C.cs", "class Caller2 {\n  void own2() {}\n  void go2() { pull(); own2(); }\n}\n"),
            ],
        ),
        (
            "Scala",
            &[
                ("U.scala", "class Service {\n  def fetch(): Unit = {}\n}\nclass Caller {\n  def own(): Unit = {}\n  def go(): Unit = {\n    fetch()\n    own()\n  }\n}\n"),
                ("R.scala", "class Remote {\n  def pull(): Unit = {}\n}\n"),
                ("C.scala", "class Caller2 {\n  def own2(): Unit = {}\n  def go2(): Unit = {\n    pull()\n    own2()\n  }\n}\n"),
            ],
        ),
        (
            "C++",
            &[
                ("u.cpp", "class Service { public: void fetch() {} };\nclass Caller { public:\n  void own() {}\n  void go() { fetch(); own(); }\n};\n"),
                ("r.h", "class Remote { public: void pull() {} };\n"),
                ("c.cpp", "#include \"r.h\"\nclass Caller2 { public:\n  void own2() {}\n  void go2() { pull(); own2(); }\n};\n"),
            ],
        ),
        (
            "Kotlin",
            &[
                ("U.kt", "class Service {\n    fun fetch() {}\n}\nclass Caller {\n    fun own() {}\n    fun go() {\n        fetch()\n        own()\n    }\n}\n"),
                ("R.kt", "class Remote {\n    fun pull() {}\n}\n"),
                ("C.kt", "class Caller2 {\n    fun own2() {}\n    fun go2() {\n        pull()\n        own2()\n    }\n}\n"),
            ],
        ),
        (
            "Swift",
            &[
                ("U.swift", "class Service { func fetch() {} }\nclass Caller {\n  func own() {}\n  func go() { fetch(); own() }\n}\n"),
                ("R.swift", "class Remote { func pull() {} }\n"),
                ("C.swift", "class Caller2 {\n  func own2() {}\n  func go2() { pull(); own2() }\n}\n"),
            ],
        ),
        (
            "Dart",
            &[
                ("u.dart", "class Service { void fetch() {} }\nclass Caller {\n  void own() {}\n  void go() { fetch(); own(); }\n}\n"),
                ("r.dart", "class Remote { void pull() {} }\n"),
                ("c.dart", "class Caller2 {\n  void own2() {}\n  void go2() { pull(); own2(); }\n}\n"),
            ],
        ),
        (
            "Groovy",
            &[
                ("U.groovy", "class Service {\n    void fetch() {}\n}\nclass Caller {\n    void own() {}\n    void go() {\n        fetch()\n        own()\n    }\n}\n"),
                ("R.groovy", "class Remote {\n    void pull() {}\n}\n"),
                ("C.groovy", "class Caller2 {\n    void own2() {}\n    void go2() {\n        pull()\n        own2()\n    }\n}\n"),
            ],
        ),
        (
            "Ruby",
            &[
                ("u.rb", "class Service\n  def fetch; end\nend\nclass Caller\n  def own; end\n  def go\n    fetch\n    own\n  end\nend\n"),
                ("r.rb", "class Remote\n  def pull; end\nend\n"),
                ("c.rb", "class Caller2\n  def own2; end\n  def go2\n    pull\n    own2\n  end\nend\n"),
            ],
        ),
    ];

    #[test]
    fn a_bare_call_never_reaches_a_method_of_an_unrelated_class() {
        for &(language, files) in UNRELATED {
            for full in [false, true] {
                let rows = rows(files, full);
                for (from, own) in [("Caller.go", "Caller.own"), ("Caller2.go2", "Caller2.own2")] {
                    let found = callees(&rows, from);
                    assert!(
                        found.iter().all(|&to| to == own),
                        "{language} full={full}: {from} calls {found:?}"
                    );
                    // C++ resolves bare calls in the full profile only; Ruby
                    // resolves its own method through `self` there.
                    if full || !matches!(language, "C++" | "Ruby") {
                        assert!(
                            found.contains(own),
                            "{language} full={full}: {from} calls {found:?}"
                        );
                    }
                }
            }
        }
    }

    // Each case: the files, then caller and callee pairs the full profile
    // must keep.
    const KEPT: &[(&[(&str, &str)], &[(&str, &str)])] = &[
        (
            &[
                ("p/Base.java", "package p;\nclass Base { void inherited() {} }\n"),
                ("util/Util.java", "package util;\npublic class Util { public static void helper() {} }\n"),
                (
                    "p/Kept.java",
                    "package p;\nimport static util.Util.helper;\ninterface Greeter { default void greet() {} }\nclass Parent { void local() {} }\nclass Child extends Parent implements Greeter {\n  void a() { local(); greet(); helper(); }\n  class Inner { void b() { a(); } }\n  void c() { Runnable r = new Runnable() { public void run() { a(); } }; }\n}\nclass Far extends Base { void d() { inherited(); } }\n",
                ),
            ],
            &[
                ("Child.a", "Parent.local"),
                ("Child.a", "Greeter.greet"),
                ("Child.a", "Util.helper"),
                ("Inner.b", "Child.a"),
                ("Child.run", "Child.a"),
                ("Far.d", "Base.inherited"),
            ],
        ),
        (
            &[
                ("Base.cs", "class Base { protected void Inherited() {} }\nstatic class Util { public static void Helper() {} }\npartial class Split { void PartA() {} }\n"),
                (
                    "Kept.cs",
                    "using static Util;\nclass Parent { protected void Local() {} }\nclass Child : Parent {\n  void A() { Local(); Helper(); }\n  class Inner { void B() { A(); } }\n}\nclass Far : Base { void D() { Inherited(); } }\npartial class Split { void PartB() { PartA(); } }\n",
                ),
            ],
            &[
                ("Child.A", "Parent.Local"),
                ("Child.A", "Util.Helper"),
                ("Inner.B", "Child.A"),
                ("Far.D", "Base.Inherited"),
                ("Split.PartB", "Split.PartA"),
            ],
        ),
        (
            &[
                ("Base.scala", "object Util {\n  def help(): Unit = {}\n}\n"),
                (
                    "Kept.scala",
                    "import Util._\nclass Parent {\n  def local(): Unit = {}\n}\nclass Child extends Parent {\n  def a(): Unit = {\n    local()\n    help()\n    viaCompanion()\n  }\n  class Inner {\n    def b(): Unit = {\n      a()\n    }\n  }\n}\nobject Child {\n  def viaCompanion(): Unit = {}\n}\n",
                ),
            ],
            &[
                ("Child.a", "Parent.local"),
                ("Child.a", "Util.help"),
                ("Child.a", "Child.viaCompanion"),
                ("Inner.b", "Child.a"),
            ],
        ),
        (
            &[
                ("base.h", "class Base { public: void inherited() {} };\nclass Out { public: void ownOut(); void outLine(); };\n"),
                (
                    "kept.cpp",
                    "#include \"base.h\"\nclass Parent { public: void local() {} };\nclass Child : public Parent { public: void a() { local(); } };\nclass Far : public Base { public: void d() { inherited(); } };\nvoid Out::ownOut() {}\nvoid Out::outLine() { ownOut(); }\n",
                ),
            ],
            &[
                ("Child.a", "Parent.local"),
                ("Far.d", "Base.inherited"),
                ("outLine", "ownOut"),
            ],
        ),
        (
            &[
                ("Base.kt", "open class Base {\n    fun inherited() {}\n}\nclass Svc {\n    fun svcCall() {}\n}\nfun topLevel() {}\n"),
                (
                    "Kept.kt",
                    "open class Parent {\n    fun local() {}\n}\nclass Child : Parent() {\n    fun a() {\n        local()\n        topLevel()\n        viaCompanion()\n    }\n    inner class Inner {\n        fun b() {\n            a()\n        }\n    }\n    companion object {\n        fun viaCompanion() {}\n    }\n}\nclass Far : Base() {\n    fun d() {\n        inherited()\n    }\n}\nfun Svc.ext() {\n    svcCall()\n}\n",
                ),
            ],
            &[
                ("Child.a", "Parent.local"),
                ("Child.a", "topLevel"),
                ("Child.a", "Child.Companion.viaCompanion"),
                ("Inner.b", "Child.a"),
                ("Far.d", "Base.inherited"),
                ("ext", "Svc.svcCall"),
            ],
        ),
        (
            &[
                ("Base.swift", "class Base { func inherited() {} }\nfunc freeFn() {}\nclass Ext { func extOwn() {} }\n"),
                (
                    "Kept.swift",
                    "class Parent { func local() {} }\nclass Child: Parent { func a() { local(); freeFn() } }\nclass Far: Base { func d() { inherited() } }\nextension Ext { func viaExt() { extOwn() } }\n",
                ),
            ],
            &[
                ("Child.a", "Parent.local"),
                ("Child.a", "freeFn"),
                ("Far.d", "Base.inherited"),
                ("Ext.viaExt", "Ext.extOwn"),
            ],
        ),
        (
            &[(
                "k.dart",
                "class Parent { void local() {} }\nclass Child extends Parent { void a() { local(); } }\nextension ChildX on Child { void viaExt() { a(); } }\n",
            )],
            &[("Child.a", "Parent.local"), ("ChildX.viaExt", "Child.a")],
        ),
        (
            &[(
                "k.dart",
                "class Parent { void local() {} }\nclass Child extends Parent {}\nextension ChildX on Child { void viaExt() { local(); } }\n",
            )],
            &[("ChildX.viaExt", "Parent.local")],
        ),
        (
            &[
                ("P.swift", "protocol P {}\nextension P { func h() {} }\nclass Parent { func local() {} }\nclass Child: Parent {}\n"),
                ("C.swift", "class C: P { func go() { h() } }\nextension Child { func x() { local() } }\n"),
            ],
            &[("C.go", "P.h"), ("Child.x", "Parent.local")],
        ),
        (
            &[(
                "o.cpp",
                "class Out { public:\n  void inl() {}\n  void outLine();\n};\nvoid Out::outLine() { inl(); }\n",
            )],
            &[("outLine", "Out.inl")],
        ),
        (
            &[
                ("d.h", "class Base { public: void shared(); };\nclass Derived : public Base { public: void go(); };\n"),
                ("d.cpp", "#include \"d.h\"\nvoid Base::shared() {}\nvoid Derived::go() { shared(); }\n"),
            ],
            &[("go", "shared")],
        ),
    ];

    #[test]
    fn a_bare_call_keeps_own_enclosing_inherited_imported_and_extension_targets() {
        for &(files, pairs) in KEPT {
            let rows = rows(files, true);
            for &(from, to) in pairs {
                let found = callees(&rows, from);
                assert!(
                    found.iter().any(|t| t.split('#').next() == Some(to)),
                    "{from} calls {found:?}, not {to}"
                );
            }
        }
    }

    // A C++ member defined out of line belongs to its class, as a target too;
    // a C# or Scala name shared with an unrelated type is not a part of it.
    #[test]
    fn same_names_and_out_of_line_definitions_do_not_make_a_class_reachable() {
        for files in [
            &[(
                "s.cpp",
                "class Service { public: void fetch(); };\nvoid Service::fetch() {}\nclass Caller { public:\n  void own() {}\n  void go() { fetch(); own(); }\n};\n",
            )][..],
            &[
                ("A.cs", "namespace A { class Caller {\n  void own() {}\n  void go() { fetch(); own(); }\n} }\n"),
                ("B.cs", "namespace B { class Caller { void fetch() {} } }\n"),
            ],
            &[
                ("A.scala", "class Caller {\n  def own(): Unit = {}\n  def go(): Unit = {\n    fetch()\n    own()\n  }\n}\n"),
                ("B.scala", "package b\nobject Caller {\n  def fetch(): Unit = {}\n}\n"),
            ],
        ] {
            let rows = rows(files, true);
            let found = callees(&rows, "Caller.go");
            assert!(
                found.iter().all(|t| t.starts_with("Caller.own")),
                "{files:?}: {found:?}"
            );
        }
    }

    // Without the hierarchy of the full profile an ancestor is unknown: the
    // fast profile keeps the caller's own and enclosing classes only.
    #[test]
    fn the_fast_profile_reaches_no_ancestor() {
        let rows = rows(
            &[(
                "K.java",
                "class Parent { void local() {} }\nclass Child extends Parent {\n  void own() {}\n  void a() { local(); own(); }\n  class Inner { void b() { a(); } }\n}\n",
            )],
            false,
        );
        assert_eq!(callees(&rows, "Child.a"), BTreeSet::from(["Child.own"]));
        assert_eq!(callees(&rows, "Inner.b"), BTreeSet::from(["Child.a"]));
    }
}
