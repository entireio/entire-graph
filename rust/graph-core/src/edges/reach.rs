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
    receiver_of(s)
}

// The receiver a Kotlin signature declares before the name.
fn receiver_of(s: &Symbol) -> Option<&str> {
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

// The receiver class of a Kotlin extension function, a member extension
// (`class B { fun Svc.f() }`) included, unless the receiver is one of its
// own type parameters (`fun <T : Bound> T.f()`), which the extension pass
// reads with its bound.
pub(super) fn kotlin_receiver_class(s: &Symbol) -> Option<&str> {
    if s.language != "Kotlin" || !matches!(s.kind.as_str(), "function" | "method") {
        return None;
    }
    let receiver = receiver_of(s)?;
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

// The languages whose bare calls `Reach` judges. Ruby's ancestry is not in
// the hierarchy: there a method stays eligible by name.
fn judged(language: &str) -> bool {
    matches!(
        language,
        "Java"
            | "C#"
            | "C++"
            | "Dart"
            | "Groovy"
            | "Kotlin"
            | "Scala"
            | "Swift"
            | "Rust"
            | "Elixir"
    )
}

/// The type a Dart extension or mixin is on: `Dog` of `extension DogExt on
/// Dog` or `mixin M on Dog`.
pub(super) fn dart_on(s: &Symbol) -> Option<&str> {
    if s.language != "Dart" {
        return None;
    }
    let mut words = s.signature.split_whitespace();
    words
        .next()
        .filter(|w| matches!(*w, "extension" | "mixin" | "base"))?;
    let on = words.skip_while(|w| *w != "on").nth(1)?;
    on.split(['<', '{']).next().filter(|t| !t.is_empty())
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
/// class, every declaration enclosing it, their parts, the types the caller
/// resolves for it, and the ancestors of all of them. A caller is judged only
/// when that reach is completely known; otherwise it is unjudged and keeps
/// the eligibility by name it had before this rule. Any type in the reach
/// whose declared bases the hierarchy did not all resolve (an external or
/// template base, or any base in the fast profile, which has no hierarchy)
/// leaves the caller unjudged.
///
/// Every construct by which a bare call reaches a member of another class:
///
/// | Language | Construct | Handling |
/// |---|---|---|
/// | all | enclosing and inherited classes, interface defaults | modelled |
/// | all | a name an import binding names | unjudged (the name) |
/// | Java | `import static`, single or `.*` | unjudged (the name) |
/// | Java | anonymous class supertype | modelled; unresolved: unjudged |
/// | Java | Lombok `@Delegate`, `@ExtensionMethod` | unjudged (file) |
/// | C# | partial class parts | modelled (same namespace path) |
/// | C# | `using static`, `global using static` | unjudged (scope) |
/// | C++ | out-of-line member's class | modelled; undeclared: unreachable target |
/// | C++ | call with a path at any site | unjudged (the name) |
/// | Kotlin | companion object | modelled |
/// | Kotlin | extension and member extension receiver | modelled; unresolved: none |
/// | Kotlin | anonymous object supertypes | modelled; any unresolved: unjudged |
/// | Kotlin | `by` delegation | modelled (a supertype in the hierarchy) |
/// | Kotlin | lambdas, scope functions (`with`, `apply`) | unjudged (caller) |
/// | Kotlin | context receivers, star imports | unjudged (file) |
/// | Scala | companion object in the class's file | modelled |
/// | Scala | traits and mixins | modelled (hierarchy; header bases counted) |
/// | Scala | wildcard import or one ending in the name | unjudged (the name) |
/// | Scala | self-type, extension, export | unjudged (file) |
/// | Scala | package object | unjudged (any in the repository) |
/// | Swift | extensions, protocol extensions | modelled (name declared once) |
/// | Dart | extension `on`, mixin `on` | modelled (resolved type); unresolved: unjudged |
/// | Dart | `with` mixins | modelled (hierarchy) |
/// | Dart | extension type | unjudged (caller) |
/// | Groovy | closures, nested blocks | unjudged (caller) |
/// | Groovy | `import static`, `@Delegate` | unjudged (file) |
/// | Rust | call with a path (`Type::f()`) | unjudged (the name); a call without one reaches no method |
/// | Elixir | `import`, `use` | unjudged (module) |
/// | Ruby | mixins, reopened classes | unjudged (language) |
pub(super) struct Reach {
    // False where the language is not judged: every method is reachable.
    judged: bool,
    // False for a Rust call without a path, which reaches no method.
    methods: bool,
    ids: HashSet<String>,
    // Qualified names of parts recorded without a container (a Swift
    // extension's members), and whether a part in another file counts: a
    // Scala companion object sits in its class's file, and a Swift type
    // name declared more than once names different types.
    names: HashMap<String, bool>,
    // The namespace-qualified paths of the caller's C# classes: another
    // `partial` part has the same one.
    paths: HashSet<String>,
    file: String,
}

/// What `Reach::new` reads about the caller's repository.
pub(super) struct Lookup<'s, 'l> {
    /// The symbol of a type id, in any indexed file.
    pub(super) find: &'l dyn Fn(&str) -> Option<&'s Symbol>,
    /// The types of the caller's file whose span holds the caller.
    pub(super) enclosing: &'l [&'s Symbol],
    /// The types of the caller's file a type id contains.
    pub(super) children: &'l dyn Fn(&str) -> Vec<&'s Symbol>,
    /// The types of a qualified name in the caller's language.
    pub(super) types: &'l dyn Fn(&str) -> Vec<&'s Symbol>,
    /// The namespace-qualified path of a C# type id.
    pub(super) path: &'l dyn Fn(&str) -> Option<&'s str>,
    /// How many bases a type declares, where its source is at hand.
    pub(super) declared: &'l dyn Fn(&Symbol) -> Option<usize>,
}

impl Reach {
    /// A reach where nothing is judged: every method stays eligible.
    pub(super) fn unjudged() -> Self {
        Reach {
            judged: false,
            methods: true,
            ids: HashSet::new(),
            names: HashMap::new(),
            paths: HashSet::new(),
            file: String::new(),
        }
    }

    /// `language` is the caller's file's; `owner` is the class of `from`
    /// (its container, or for a C++ member defined out of line the class of
    /// its declaration); `roots` are types the caller resolved for it.
    pub(super) fn new<'s>(
        language: &str,
        from: Option<&'s Symbol>,
        owner: &'s str,
        roots: Vec<&'s str>,
        supers: Option<&'s HashMap<&'s str, Vec<&'s str>>>,
        lookup: &Lookup<'s, '_>,
    ) -> Self {
        let mut reach = Reach::unjudged();
        reach.judged = judged(language);
        let Some(from) = from.filter(|_| reach.judged) else {
            return reach;
        };
        reach.file = from.file_path.to_string();
        if language == "Rust" {
            // Only a call without a path is judged, and it reaches no method.
            reach.methods = false;
            return reach;
        }
        let mut chain: Vec<&'s Symbol> = vec![];
        let mut named: Vec<&'s str> = vec![];
        if from.language == "Swift" && from.kind == "method" {
            // A Swift extension's method has no container, only its name.
            named.extend(owner_name(from));
        }
        let mut pending_roots = roots;
        let mut at = if is_type(from) || from.kind == "module" {
            from.id.as_str()
        } else {
            owner
        };
        // The caller's class may be declared in another file (a C++ header),
        // and so may the classes enclosing it.
        while !at.is_empty() && reach.ids.insert(at.to_owned()) {
            pending_roots.push(at);
            let Some(s) = (lookup.find)(at) else {
                break;
            };
            chain.push(s);
            at = &s.container_id;
        }
        // A type whose span holds the caller encloses it, also where the
        // extractor records no container for a nested type (C#).
        for &s in lookup.enclosing {
            if reach.ids.insert(s.id.clone()) {
                pending_roots.push(&s.id);
                chain.push(s);
            }
        }
        for s in &chain {
            match s.language.as_str() {
                "Scala" | "Swift" => named.push(&s.qualified_name),
                "C#" => reach.paths.extend((lookup.path)(&s.id).map(str::to_owned)),
                _ => {}
            }
        }
        // A Kotlin companion object is part of its class.
        if from.language == "Kotlin" {
            for c in &chain {
                for s in (lookup.children)(&c.id) {
                    if s.signature.split_whitespace().any(|w| w == "companion") {
                        reach.ids.insert(s.id.clone());
                    }
                }
            }
        }
        for name in named {
            let types = (lookup.types)(name);
            let cross = from.language == "Swift" && types.len() <= 1;
            reach.names.insert(name.to_owned(), cross);
            for s in types {
                if (cross || s.file_path == from.file_path) && reach.ids.insert(s.id.clone()) {
                    pending_roots.push(&s.id);
                }
            }
        }
        for id in pending_roots.iter().copied() {
            reach.ids.insert(id.to_owned());
        }
        // A class in the reach whose declared bases the hierarchy did not
        // all resolve (an external or template base, or no hierarchy in the
        // fast profile) may bring members nobody knows: not judged.
        let resolved = |id: &str| supers.and_then(|m| m.get(id)).map_or(0, Vec::len);
        for &id in &pending_roots {
            if let Some(s) = (lookup.find)(id) {
                if (lookup.declared)(s).is_some_and(|n| n > resolved(id)) {
                    return Reach::unjudged();
                }
            }
        }
        let Some(supers) = supers else {
            return reach;
        };
        let mut pending: Vec<_> = pending_roots.into_iter().map(|id| (id, 0)).collect();
        while let Some((id, depth)) = pending.pop() {
            if depth > 32 {
                continue;
            }
            for &base in supers.get(id).into_iter().flatten() {
                if reach.ids.insert(base.to_owned()) {
                    if let Some(s) = (lookup.find)(base) {
                        if (lookup.declared)(s).is_some_and(|n| n > resolved(base)) {
                            return Reach::unjudged();
                        }
                    }
                    pending.push((base, depth + 1));
                    // A Swift protocol extension's members carry only the
                    // protocol's name.
                    if let Some(s) = (lookup.find)(base).filter(|_| from.language == "Swift") {
                        reach.names.insert(s.qualified_name.clone(), true);
                    }
                }
            }
        }
        reach
    }

    /// Whether a bare call can bind to a method of the class `owner`.
    pub(super) fn reaches_class(&self, owner: &str) -> bool {
        !self.judged || self.methods && self.ids.contains(owner)
    }

    /// Whether a bare call can bind to `to`; `path` is the C# path of its
    /// class. Anything but a method, a method declared outside every type,
    /// and a constructor (named for its class, which the call names) are not
    /// judged here.
    pub(super) fn reaches(&self, to: &Symbol, path: Option<&str>) -> bool {
        if !self.judged || to.kind != "method" {
            return true;
        }
        if !self.methods {
            return false;
        }
        let name = owner_name(to);
        if to.container_id.is_empty() && name.is_none()
            || name.is_some_and(|n| n.rsplit('.').next() == Some(to.name.as_str()))
        {
            return true;
        }
        self.ids.contains(to.container_id.as_str())
            || path.is_some_and(|p| self.paths.contains(p))
            || name.is_some_and(|n| {
                self.names
                    .get(n)
                    .is_some_and(|&cross| cross || to.file_path == self.file)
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
            "Rust",
            &[
                ("u.rs", "struct Service;\nimpl Service { fn fetch(&self) {} }\nstruct Caller;\nimpl Caller {\n    fn own(&self) {}\n    fn go(&self) { fetch(); self.own(); }\n}\n"),
                ("r.rs", "struct Remote;\nimpl Remote { fn pull(&self) {} }\n"),
                ("c.rs", "struct Caller2;\nimpl Caller2 {\n    fn own2(&self) {}\n    fn go2(&self) { pull(); self.own2(); }\n}\n"),
            ],
        ),
        (
            "Elixir",
            &[
                ("u.ex", "defmodule Service do\n  def fetch(), do: :ok\nend\ndefmodule Caller do\n  def own(), do: :ok\n  def go() do\n    fetch()\n    own()\n  end\nend\n"),
                ("r.ex", "defmodule Remote do\n  def pull(), do: :ok\nend\n"),
                ("c.ex", "defmodule Caller2 do\n  def own2(), do: :ok\n  def go2() do\n    pull()\n    own2()\n  end\nend\n"),
            ],
        ),
        // Ruby is not judged; it never emitted the wrong edge. A record only.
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
                    // As on main, C++ resolves bare calls in the full profile
                    // only, and Ruby and Rust reach their own method through
                    // `self` there.
                    if full || !matches!(language, "C++" | "Ruby" | "Rust") {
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
            &[
                ("G.java", "interface G { default void greet() {} }\n"),
                ("C.java", "class C {\n  void m() {\n    new G() { public void run() { greet(); } };\n  }\n}\n"),
            ],
            &[("C.run", "G.greet")],
        ),
        (
            &[
                ("Svc.kt", "class Svc {\n    fun svcCall() {}\n}\n"),
                ("W.kt", "fun useWith(s: Svc) {\n    with(s) {\n        svcCall()\n    }\n}\n"),
            ],
            &[("useWith", "Svc.svcCall")],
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
            &[
                ("Svc.kt", "class Svc {\n    fun svcCall() {}\n}\n"),
                ("B.kt", "class B {\n    fun Svc.cfg() {\n        svcCall()\n    }\n}\n"),
            ],
            &[("B.cfg", "Svc.svcCall")],
        ),
        // Constructs that bring members into reach: each keeps main's edge,
        // modelled or left unjudged.
        (
            &[
                ("lib/dog.dart", "class Dog { void bark() {} }\n"),
                ("lib/x.dart", "import 'dog.dart';\nextension DogX on Dog { void run() { bark(); } }\n"),
            ],
            &[("DogX.run", "Dog.bark")],
        ),
        (
            &[(
                "U.cs",
                "using static Util;\nstatic class Util { public static void Helper() {} }\nclass Caller { void Go() { Helper(); } }\n",
            )],
            &[("Caller.Go", "Util.Helper")],
        ),
        (
            &[
                ("Base.kt", "open class Base {\n    fun helper() {}\n}\ninterface Helper {\n    fun help() {}\n}\n"),
                ("C.kt", "class C {\n    fun m() {\n        object : Base(), Helper {\n            fun run() {\n                help()\n            }\n        }\n    }\n}\n"),
            ],
            &[("run", "Helper.help")],
        ),
        (
            &[
                ("p/Base.kt", "package p\nopen class Base {\n    fun helper() {}\n}\n"),
                ("q/C.kt", "package q\nclass C {\n    fun m() {\n        object : p.Base() {\n            fun run() {\n                helper()\n            }\n        }\n    }\n}\n"),
            ],
            &[("run", "Base.helper")],
        ),
        (
            &[(
                "S.scala",
                "trait Logger {\n  def log(): Unit = {}\n}\ntrait Service {\n  this: Logger =>\n  def run(): Unit = {\n    log()\n  }\n}\n",
            )],
            &[("Service.run", "Logger.log")],
        ),
        (
            &[(
                "m.dart",
                "class Base { void baseMethod() {} }\nmixin M on Base { void x() { baseMethod(); } }\n",
            )],
            &[("M.x", "Base.baseMethod")],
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
                let mut found = callees(&rows, from);
                if found.is_empty() {
                    // An anonymous member may be recorded under its own name.
                    found = rows
                        .iter()
                        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(from))
                        .map(|r| r.to_id.rsplit(':').next().unwrap())
                        .collect();
                }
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

    // A name shared with a type of another namespace, package or module is
    // not that type; each case beside a control that keeps its edge.
    #[test]
    fn a_namesake_type_elsewhere_is_not_the_same_class() {
        let cases: &[(&[(&str, &str)], &str, &str, bool)] = &[
            // C# partial parts in two namespaces, then in one.
            (
                &[
                    ("A.cs", "namespace A { partial class Caller { void own() {} void go() { fetch(); own(); } } }\n"),
                    ("B.cs", "namespace B { partial class Caller { void fetch() {} } }\n"),
                ],
                "Caller.go",
                "Caller.fetch",
                false,
            ),
            (
                &[
                    ("A.cs", "namespace A { partial class Caller { void own() {} void go() { fetch(); own(); } } }\n"),
                    ("B.cs", "namespace A { partial class Caller { void fetch() {} } }\n"),
                ],
                "Caller.go",
                "Caller.fetch",
                true,
            ),
            // A Kotlin extension receiver of another package, then its own.
            (
                &[
                    ("a/Svc.kt", "package a\nclass Svc {\n    fun other() {}\n}\nfun Svc.ext() {\n    remoteOnly()\n}\n"),
                    ("b/Svc.kt", "package b\nclass Svc {\n    fun remoteOnly() {}\n}\n"),
                ],
                "ext",
                "Svc.remoteOnly",
                false,
            ),
            (
                &[
                    ("a/Svc.kt", "package a\nclass Svc {\n    fun other() {}\n}\nfun Svc.ext() {\n    other()\n}\n"),
                    ("b/Svc.kt", "package b\nclass Svc {\n    fun remoteOnly() {}\n}\n"),
                ],
                "ext",
                "Svc.other",
                true,
            ),
            // A Swift type name declared twice, then once with an extension.
            (
                &[
                    ("S1.swift", "class Caller { func own() {}\n  func go() { pull(); own() } }\n"),
                    ("Other/S2.swift", "class Caller { func pull() {} }\n"),
                ],
                "Caller.go",
                "Caller.pull",
                false,
            ),
            (
                &[
                    ("S1.swift", "class Caller { func own() {}\n  func go() { pull(); own() } }\n"),
                    ("Other/S2.swift", "extension Caller { func pull() {} }\n"),
                ],
                "Caller.go",
                "Caller.pull",
                true,
            ),
            // A C++ overload set of an unrelated class in another file, then
            // the caller's own overloads.
            (
                &[
                    ("r.h", "class Remote { public:\n  void pull(int a) {}\n  void pull(double a) {}\n};\n"),
                    ("c.cpp", "#include \"r.h\"\nclass Caller { public:\n  void go() { pull(1); }\n};\n"),
                ],
                "Caller.go",
                "Remote.pull",
                false,
            ),
            (
                &[(
                    "o.cpp",
                    "class Caller { public:\n  void pull(int a) {}\n  void pull(double a) {}\n  void go() { pull(1); }\n};\n",
                )],
                "Caller.go",
                "Caller.pull",
                true,
            ),
            // A C++ member defined out of line for a class the repository does
            // not declare, then a function of a declared namespace.
            (
                &[(
                    "e.cpp",
                    "void Ext::fetch() {}\nclass Caller { public:\n  void go() { fetch(); }\n};\n",
                )],
                "Caller.go",
                "fetch",
                false,
            ),
            (
                &[(
                    "n.cpp",
                    "namespace ns { void fetch(); }\nvoid ns::fetch() {}\nclass Caller { public:\n  void go() { fetch(); }\n};\n",
                )],
                "Caller.go",
                "fetch",
                true,
            ),
        ];
        for &(files, from, to, kept) in cases {
            let rows = rows(files, true);
            let found = callees(&rows, from);
            // Overloads carry a `#sig:` suffix; match the qualified name.
            let has = rows.iter().any(|r| {
                r.kind == "CALLS"
                    && r.from_id.ends_with(&format!(":{from}"))
                    && r.to_id
                        .split("#sig:")
                        .next()
                        .is_some_and(|t| t.ends_with(to))
            });
            if kept {
                // Controls hold as on main.
                assert!(has, "{files:?}: {from} calls {found:?}, not {to}");
            } else {
                assert!(!has, "{files:?}: {from} calls {found:?}");
            }
        }
    }

    // Rulings beside their controls: a C++ call with a path is not judged;
    // a Kotlin anonymous object reaches its supertype; an anonymous class's
    // supertype resolves through the file's imports; a Scala named import of
    // another name exempts nothing.
    #[test]
    fn qualified_calls_anonymous_supertypes_and_scala_imports() {
        let has = |rows: &[crate::model::Relation], to: &str| {
            rows.iter().any(|r| {
                r.kind == "CALLS"
                    && r.to_id
                        .split("#sig:")
                        .next()
                        .is_some_and(|t| t.ends_with(to))
            })
        };
        let cpp = rows(
            &[(
                "s.cpp",
                "class S { public: static void f(); };\nvoid S::f() {}\nvoid g() { S::f(); }\n",
            )],
            true,
        );
        assert!(has(&cpp, "f"), "{:?}", callees(&cpp, "g"));
        let kotlin = rows(
            &[
                ("Base.kt", "open class Base {\n    fun helper() {}\n}\n"),
                ("C.kt", "class C {\n    fun m() {\n        object : Base() {\n            fun run() {\n                helper()\n            }\n        }\n    }\n}\n"),
            ],
            true,
        );
        assert!(has(&kotlin, "Base.helper"));
        let other = (
            "other/Handler.java",
            "package other;\npublic class Handler { public void post() {} }\n",
        );
        let imported = rows(
            &[
                ("a/A.java", "package a;\nimport android.os.Handler;\nclass A {\n  void m() {\n    new Handler() { void x() { post(); } };\n  }\n}\n"),
                other,
            ],
            true,
        );
        assert!(!has(&imported, "Handler.post"), "{imported:?}");
        let local = rows(
            &[
                ("other/A.java", "package other;\nclass A {\n  void m() {\n    new Handler() { void x() { post(); } };\n  }\n}\n"),
                other,
            ],
            true,
        );
        assert!(has(&local, "Handler.post"));
        let scala = |import: &str| {
            rows(
                &[
                    ("U.scala", &*format!("{import}\nclass Service {{\n  def fetch(): Unit = {{}}\n}}\nclass Caller {{\n  def own(): Unit = {{}}\n  def go(): Unit = {{\n    fetch()\n    own()\n  }}\n}}\n")),
                ],
                true,
            )
        };
        assert!(!has(&scala("import scala.util.Try"), "Service.fetch"));
        assert!(has(&scala("import util._"), "Service.fetch"));
    }

    // One file of 5,000 methods, each with one bare call: the reach set is
    // built once per caller, so this stays linear. (A larger file can meet
    // the parser's time budget under a loaded test run.)
    #[test]
    fn many_callers_stay_linear() {
        let mut src = String::from("class C {\n");
        for i in 0..5_000 {
            src.push_str(&format!("  void m{i}() {{ m{}(); }}\n", (i + 1) % 5_000));
        }
        src.push_str("}\n");
        let started = std::time::Instant::now();
        let rows = rows(&[("C.java", &src)], true);
        let calls = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.resolution == "exact" && r.confidence == 0.92)
            .count();
        assert_eq!(calls, 5_000);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    // An unreachable namesake still makes a name ambiguous: no confidence
    // rises, and a call inside a Kotlin lambda is judged as on main.
    #[test]
    fn unreachable_namesakes_still_count_and_lambdas_are_unjudged() {
        let rows = rows(
            &[(
                "Outer.java",
                "class Other { void b() {} }\nclass Outer {\n  void b() {}\n  void a() { b(); }\n}\n",
            )],
            true,
        );
        let a: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":Outer.a"))
            .collect();
        assert!(a.iter().all(|r| r.confidence < 0.9), "{a:?}");
        let rows = rows_of(&[(
            "A.kt",
            "class Builder {\n    fun handle() {}\n}\nclass Host {\n    fun handle() {}\n    fun recv() = Builder().apply { handle() }\n}\n",
        )]);
        let recv: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":Host.recv"))
            .map(|r| (r.to_id.rsplit(':').next().unwrap().to_owned(), r.confidence))
            .collect();
        assert!(recv.iter().all(|(_, c)| *c < 0.9), "{recv:?}");
    }

    fn rows_of(files: &[(&str, &str)]) -> Vec<crate::model::Relation> {
        rows(files, true)
    }

    // Without the hierarchy of the full profile a declared base is not
    // resolved, so a caller whose class has one is left as on main.
    #[test]
    fn the_fast_profile_leaves_a_caller_with_bases_as_it_was() {
        let rows = rows(
            &[(
                "K.java",
                "class Parent { void local() {} }\nclass Child extends Parent {\n  void own() {}\n  void a() { local(); own(); }\n  class Inner { void b() { a(); } }\n}\n",
            )],
            false,
        );
        assert_eq!(
            callees(&rows, "Child.a"),
            BTreeSet::from(["Child.own", "Parent.local"])
        );
        assert_eq!(callees(&rows, "Inner.b"), BTreeSet::from(["Child.a"]));
    }
}
