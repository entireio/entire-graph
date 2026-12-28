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

// The receiver type a Kotlin signature declares before the name, as written
// but for parentheses, a trailing `?` and trailing type arguments: `Box` of
// `fun Box<String>.ext()`, `pkg.Box` of `fun (pkg.Box<String>?).ext()`. None
// for a function type, which is no class.
fn receiver_text(s: &Symbol) -> Option<&str> {
    let sig = s.signature.as_str();
    // The offsets of `sig` outside every pair of angle brackets.
    let outside = |text: &'static str, sig: &str| -> Vec<usize> {
        let mut depth = 0usize;
        let mut found = vec![];
        for (at, ch) in sig.char_indices() {
            match ch {
                '>' if sig[..at].ends_with('-') => {}
                '>' => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth == 0 && sig[at..].starts_with(text) {
                found.push(at);
            }
            if ch == '<' {
                depth += 1;
            }
        }
        found
    };
    // The first parameter list follows the name, and the name its receiver.
    let head = outside("(", sig).into_iter().find_map(|at| {
        let head = sig[..at].trim_end().strip_suffix(s.name.as_str())?;
        head.trim_end().strip_suffix('.')
    })?;
    // The receiver starts after `fun` and its type parameters.
    let at = head.match_indices("fun").find(|&(at, _)| {
        !head[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
            && head[at + 3..].starts_with(|c: char| c.is_whitespace() || matches!(c, '<' | '('))
    });
    let mut text = at.map_or(head, |(at, _)| &head[at + 3..]).trim();
    if text.starts_with('<') {
        let end = *outside(">", text).first()?;
        text = &text[end + 1..];
    }
    loop {
        text = text.trim().trim_end_matches('?').trim_end();
        match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
            Some(inner) => text = inner,
            None => break,
        }
    }
    if !outside("->", text).is_empty() {
        return None;
    }
    if text.ends_with('>') {
        text = text[..*outside("<", text).last()?].trim_end();
    }
    // Annotations and modifiers of the receiver type come before it.
    let text = text.split_whitespace().next_back()?;
    text.ends_with(|c: char| c.is_alphanumeric() || c == '_')
        .then_some(text)
}

// The receiver by the last name of its class: `Box` of `fun pkg.Box?.ext()`.
fn receiver_of(s: &Symbol) -> Option<&str> {
    receiver_text(s)?.rsplit('.').next()
}

// The receiver class of a Kotlin extension function, a member extension
// (`class B { fun Svc.f() }`) included, as its signature spells it without
// type arguments: `Outer.In` of `fun Outer<String>.In.f()`. One of the
// function's own type parameters stands for its bound.
pub(super) fn kotlin_receiver_spelling(s: &Symbol) -> Option<String> {
    if s.language != "Kotlin" || !matches!(s.kind.as_str(), "function" | "method") {
        return None;
    }
    let receiver = full_calls::strip_generics(receiver_text(s)?);
    let parameters = s
        .signature
        .split_once("fun")
        .map(|(_, rest)| rest.trim_start())
        .filter(|rest| rest.starts_with('<'))
        .and_then(|rest| rest[1..].split_once('>'))
        .map_or("", |(list, _)| list);
    for parameter in parameters.split(',') {
        let (name, bound) = parameter.split_once(':').unwrap_or((parameter, ""));
        if name.split_whitespace().next_back() == Some(receiver.as_str()) {
            let bound = bound.split('<').next()?.trim().trim_end_matches('?');
            return (!bound.is_empty()).then(|| bound.to_owned());
        }
    }
    Some(receiver)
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
/// the eligibility by name it had before this rule.
///
/// A base that no indexed file declares is outside the repository and brings
/// no method of it: the caller is judged without it. The fast profile, which
/// has no hierarchy, resolves a base to the one type of its name, in the
/// type's own file before any other. A base that names several types there, a
/// type alias, or one that exists in the repository but that the full
/// profile's hierarchy left unresolved (a template base) leaves the caller
/// unjudged, a deviation from "no edge where the ancestry is unknown".
///
/// Every construct by which a bare call reaches a member of another class:
///
/// | Language | Construct | Handling |
/// |---|---|---|
/// | all | enclosing and inherited classes, interface defaults | modelled |
/// | all | a name an import binding names | unjudged (the name) |
/// | Java | `import static`, single or `.*` | unjudged (the name) |
/// | all | base outside the repository | judged; adds nothing |
/// | all | ambiguous, aliased or template base | unjudged (caller) |
/// | Java | anonymous class supertype | modelled; unresolved: unjudged |
/// | Java | Lombok `@Delegate`, `@ExtensionMethod` | unjudged (file) |
/// | C# | partial class parts, of ancestors too | modelled (same namespace path) |
/// | C# | `using static`, `global using static` | unjudged (scope) |
/// | C++ | out-of-line member's class | modelled; undeclared: unreachable target |
/// | C++ | call with a path at any site | unjudged (the name) |
/// | Kotlin | companion object and its supertypes | modelled |
/// | Kotlin | extension and member extension receiver, a type parameter by its bound | modelled; unresolved: none |
/// | Kotlin | anonymous object supertypes | modelled; any unresolved: unjudged |
/// | Kotlin | `by` delegation | modelled (a supertype in the hierarchy) |
/// | Kotlin | lambdas, scope functions (`with`, `apply`) | unjudged (caller) |
/// | Kotlin | context receivers and parameters, star imports | unjudged (file) |
/// | Scala | companion object in the class's file | modelled |
/// | Scala | traits and mixins | modelled (hierarchy; header bases counted) |
/// | Scala | wildcard import or one ending in the name | unjudged (the name) |
/// | Scala | self-type, extension, export | unjudged (file) |
/// | Scala | package object | unjudged (files of its package) |
/// | Swift | extensions, protocol extensions | modelled (name declared once) |
/// | Swift | conformance declared on an extension | a declared base of the type |
/// | Dart | extension `on`, mixin `on` | modelled (resolved type); unresolved: unjudged |
/// | Dart | `with` mixins | modelled (hierarchy) |
/// | Dart | extension type | modelled (the types it `implements`) |
/// | Groovy | closures, nested blocks | unjudged (caller) |
/// | Groovy | `import static`, `@Delegate` | unjudged (file) |
/// | Rust | call with a path (`Type::f()`) | unjudged (the name); a call without one reaches no method unless an import names it |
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
    /// The last name of each base a type declares, where its source is at
    /// hand.
    pub(super) declared: &'l dyn Fn(&Symbol) -> Option<Vec<String>>,
    /// The types of any indexed file that a base name a type declares can
    /// mean, by their last name.
    pub(super) named: &'l dyn Fn(&'s Symbol, &str) -> Vec<&'s Symbol>,
    /// Whether an indexed file declares the base name as an alias that is no
    /// symbol.
    pub(super) alias: &'l dyn Fn(&Symbol, &str) -> bool,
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
        // A Kotlin companion object is part of its class, with the members
        // it inherits.
        if from.language == "Kotlin" {
            for c in &chain {
                for s in (lookup.children)(&c.id) {
                    if s.signature.split_whitespace().any(|w| w == "companion") {
                        reach.ids.insert(s.id.clone());
                        pending_roots.push(&s.id);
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
        // The declared bases of a type in the reach that the hierarchy did
        // not resolve. One no indexed file declares is outside the
        // repository and brings no method of it: the call gets no edge to
        // an unrelated class. Without a hierarchy (the fast profile) a base
        // is the one type of its name, in the type's file before any other.
        // A base that names several types, or in the full profile one the
        // hierarchy left unresolved (a template base), may bring members
        // nobody knows: None, not judged.
        let unresolved = |s: &'s Symbol| -> Option<Vec<&'s str>> {
            let names = (lookup.declared)(s).unwrap_or_default();
            let known = supers.and_then(|m| m.get(s.id.as_str()));
            let known = known.map_or(&[][..], Vec::as_slice);
            let mut found = vec![];
            if names.len() <= known.len() {
                return Some(found);
            }
            for name in &names {
                let mut types = (lookup.named)(s, name);
                types.retain(|t| t.id != s.id);
                if types.iter().any(|t| known.contains(&t.id.as_str())) {
                    continue;
                }
                if types.is_empty() && (lookup.alias)(s, name) {
                    return None;
                }
                if types.iter().any(|t| t.file_path == s.file_path) {
                    types.retain(|t| t.file_path == s.file_path);
                }
                let Some((first, rest)) = types.split_first() else {
                    continue;
                };
                // The parts of one C# `partial` class are one type.
                let path = (lookup.path)(&first.id);
                let one = rest
                    .iter()
                    .all(|t| path.is_some() && (lookup.path)(&t.id) == path);
                if supers.is_some() || !one {
                    return None;
                }
                found.push(first.id.as_str());
            }
            Some(found)
        };
        let mut pending: Vec<_> = pending_roots.into_iter().map(|id| (id, 0)).collect();
        while let Some((id, depth)) = pending.pop() {
            if depth > 32 {
                continue;
            }
            let mut next: Vec<&'s str> = supers
                .and_then(|m| m.get(id))
                .into_iter()
                .flatten()
                .copied()
                .collect();
            if let Some(s) = (lookup.find)(id) {
                // An alias (a Swift `typealias`, a C++ `using`) hides the
                // class it stands for.
                if s.kind == "type" {
                    return Reach::unjudged();
                }
                match unresolved(s) {
                    Some(found) => next.extend(found),
                    None => return Reach::unjudged(),
                }
                // Another `partial` part of a C# class has the same path,
                // and may be the one that declares the base.
                if let Some(path) = (lookup.path)(id).filter(|_| s.language == "C#") {
                    let parts = (lookup.types)(&s.qualified_name).into_iter();
                    next.extend(
                        parts
                            .filter(|p| (lookup.path)(&p.id) == Some(path))
                            .map(|p| p.id.as_str()),
                    );
                }
            }
            for id in next {
                if reach.ids.insert(id.to_owned()) {
                    pending.push((id, depth + 1));
                    // A Swift protocol extension's members carry only the
                    // protocol's name.
                    if let Some(s) = (lookup.find)(id).filter(|_| from.language == "Swift") {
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

    // The bases of a caller's class, in both profiles: each caller, what it
    // must call and what it must not.
    struct Bases {
        files: &'static [(&'static str, &'static str)],
        from: &'static str,
        kept: &'static [&'static str],
        gone: &'static [&'static str],
    }

    fn check(cases: &[Bases], profiles: &[bool]) {
        let mut wrong = vec![];
        for case in cases {
            for &full in profiles {
                let rows = rows(case.files, full);
                let found = callees(&rows, case.from);
                if case.kept.iter().any(|to| !found.contains(to))
                    || case.gone.iter().any(|to| found.contains(to))
                {
                    wrong.push(format!(
                        "full={full} {}: {} calls {found:?}",
                        case.files[0].1, case.from
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    // A base no indexed file declares brings no method of the repository, so
    // the caller is judged: `getString` of an Android `Activity` is not
    // `Prefs.getString` (corpus case-0887).
    #[test]
    fn a_base_outside_the_repository_reaches_no_method_of_it() {
        const PREFS: (&str, &str) = (
            "Prefs.java",
            "package p;\npublic class Prefs { public String getString(int id) { return \"\"; } }\n",
        );
        check(
            &[
                Bases {
                    files: &[
                        ("J.java", "package p;\nimport android.app.Activity;\nclass J extends Activity {\n  void own() {}\n  void go() { own(); getString(1); }\n}\n"),
                        PREFS,
                    ],
                    from: "J.go",
                    kept: &["J.own"],
                    gone: &["Prefs.getString"],
                },
                Bases {
                    files: &[("J.java", "package p;\nimport android.app.Activity;\nclass J extends Activity {\n  void own() {}\n  void go() { own(); getString(1); }\n}\nclass Local { String getString(int id) { return \"\"; } }\n")],
                    from: "J.go",
                    kept: &["J.own"],
                    gone: &["Local.getString"],
                },
                Bases {
                    files: &[
                        ("K.kt", "package p\nimport android.app.Activity\nclass K : Activity() {\n    fun own() {}\n    fun go() {\n        own()\n        getString(1)\n    }\n}\n"),
                        PREFS,
                    ],
                    from: "K.go",
                    kept: &["K.own"],
                    gone: &["Prefs.getString"],
                },
                Bases {
                    files: &[("K.kt", "package p\nimport android.app.Activity\nclass K : Activity() {\n    fun own() {}\n    fun go() {\n        own()\n        getString(1)\n    }\n}\nclass Local {\n    fun getString(id: Int) {}\n}\n")],
                    from: "K.go",
                    kept: &["K.own"],
                    gone: &["Local.getString"],
                },
                // A type of the base's name in another language is not it.
                Bases {
                    files: &[
                        ("J.java", "class J extends Activity { void go() { fetch(); } }\nclass U { void fetch() {} }\n"),
                        ("a.py", "class Activity:\n    pass\n"),
                    ],
                    from: "J.go",
                    kept: &[],
                    gone: &["U.fetch"],
                },
            ],
            &[false, true],
        );
    }

    // Without the hierarchy of the full profile a declared base is the one
    // type of its name, so the caller is judged there too.
    #[test]
    fn the_fast_profile_resolves_bases_by_name() {
        check(
            &[
                Bases {
                    files: &[("K.java", "class Parent { void local() {} }\nclass Parent2 { void inherited2() {} }\nclass Child extends Parent {\n  void own() {}\n  void a() { local(); own(); inherited2(); }\n  class Inner { void b() { a(); local(); inherited2(); } }\n}\n")],
                    from: "Child.a",
                    kept: &["Child.own", "Parent.local"],
                    gone: &["Parent2.inherited2"],
                },
                Bases {
                    files: &[("K.java", "class Parent { void local() {} }\nclass Parent2 { void inherited2() {} }\nclass Child extends Parent {\n  void a() {}\n  class Inner { void b() { a(); local(); inherited2(); } }\n}\n")],
                    from: "Inner.b",
                    kept: &["Child.a", "Parent.local"],
                    gone: &["Parent2.inherited2"],
                },
                // A using alias stands for the class it names.
                Bases {
                    files: &[("A.cs", "using M = Base;\nclass Base { protected void Helper() {} }\nclass U { void Nope() {} }\nclass C : M { void Go() { Helper(); Nope(); } }\n")],
                    from: "C.Go",
                    kept: &["Base.Helper"],
                    gone: &["U.Nope"],
                },
            ],
            &[false, true],
        );
    }

    // A deviation from the rule: a base that may be one of several types, or
    // one the hierarchy cannot read, may bring any member, so the caller is
    // not judged and keeps the edge by name.
    #[test]
    fn an_ambiguous_or_aliased_base_leaves_the_caller_unjudged() {
        check(
            &[Bases {
                files: &[
                    ("C.java", "class C extends Base { void go() { fetch(); } }\nclass U { void fetch() {} }\n"),
                    ("a/Base.java", "package a;\npublic class Base {}\n"),
                    ("b/Base.java", "package b;\npublic class Base {}\n"),
                ],
                from: "C.go",
                kept: &["U.fetch"],
                gone: &[],
            }],
            &[false],
        );
        check(
            &[
                Bases {
                    files: &[("t.cpp", "template <class T> class Base { public: void mark() {} };\nclass C : public Base<int> { public:\n  void go() { mark(); }\n};\n")],
                    from: "C.go",
                    kept: &["Base.mark"],
                    gone: &[],
                },
                Bases {
                    files: &[("t.cpp", "class Base { public: void mark() {} };\nusing Alias = Base;\nclass C : public Alias { public:\n  void go() { mark(); }\n};\n")],
                    from: "C.go",
                    kept: &["Base.mark"],
                    gone: &[],
                },
                Bases {
                    files: &[
                        ("M.kt", "open class Base {\n    fun mark() {}\n}\ntypealias Alias = Base\n"),
                        ("C.kt", "class C : Alias() {\n    fun go() {\n        mark()\n    }\n}\n"),
                    ],
                    from: "C.go",
                    kept: &["Base.mark"],
                    gone: &[],
                },
                // The hierarchy records no base with the class's own name.
                Bases {
                    files: &[
                        ("a/M.kt", "package a\nopen class Handler {\n    fun mark() {}\n}\n"),
                        ("b/C.kt", "package b\nclass Handler : a.Handler() {\n    fun go() {\n        mark()\n    }\n}\n"),
                    ],
                    from: "Handler.go",
                    kept: &["Handler.mark"],
                    gone: &[],
                },
            ],
            &[true],
        );
        check(
            &[
                Bases {
                    files: &[("a.swift", "class Base { func mark() {} }\ntypealias Alias = Base\nclass C: Alias { func go() { mark() } }\n")],
                    from: "C.go",
                    kept: &["Base.mark"],
                    gone: &[],
                },
                // A conformance declared on an extension.
                Bases {
                    files: &[("a.swift", "protocol P {}\nextension P { func mark() {} }\nclass C { func go() { mark() } }\nextension C: P {}\n")],
                    from: "C.go",
                    kept: &["P.mark"],
                    gone: &[],
                },
                Bases {
                    files: &[("a.swift", "class U { func setup() {} }\nclass C { func go() { setup() } }\nextension C: UITableViewDelegate {}\n")],
                    from: "C.go",
                    kept: &[],
                    gone: &["U.setup"],
                },
            ],
            &[false, true],
        );
    }

    // The receiver of a Kotlin extension function is the class its signature
    // names, whatever type arguments, nullability or package it spells.
    #[test]
    fn a_kotlin_extension_reaches_the_class_of_its_receiver() {
        const TYPES: &str = "class Box<T> {\n    fun fetch() {}\n}\nclass Pair2<A, B> {\n    fun fetch2() {}\n}\nclass Outer<T> {\n    inner class In {\n        fun fetch3() {}\n    }\n}\nopen class Base {\n    fun hey() {}\n}\n";
        let mut wrong = vec![];
        for (declared, body, to) in [
            ("fun Box<String>.ext()", "fetch()", "Box.fetch"),
            ("fun Box<() -> Unit>.ext()", "fetch()", "Box.fetch"),
            ("fun Pair2<String, Int>.ext()", "fetch2()", "Pair2.fetch2"),
            (
                "fun Box<String>?.ext()",
                "if (this != null) fetch()",
                "Box.fetch",
            ),
            ("fun (Box<String>).ext()", "fetch()", "Box.fetch"),
            (
                "fun <T : Comparable<T>> Box<List<T>>.ext()",
                "fetch()",
                "Box.fetch",
            ),
            (
                "inline fun <reified T> Box<T>.ext()",
                "fetch()",
                "Box.fetch",
            ),
            ("fun Outer<String>.In.ext()", "fetch3()", "In.fetch3"),
            // A type parameter stands for its bound.
            ("fun <T : Base> T.ext()", "hey()", "Base.hey"),
            // The type a function-type receiver returns is no receiver.
            ("fun (() -> Box<String>).ext()", "fetch()", ""),
        ] {
            let src = format!("{TYPES}{declared} {{\n    {body}\n}}\n");
            for full in [false, true] {
                let rows = rows(&[("E.kt", &src)], full);
                let found = callees(&rows, "ext");
                let expected: BTreeSet<_> = [to].into_iter().filter(|t| !t.is_empty()).collect();
                if found != expected {
                    wrong.push(format!("full={full} {declared}: {found:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // A package-qualified receiver is the class of that package.
        check(
            &[Bases {
                files: &[
                    ("p/Box.kt", "package p\nclass Box<T> {\n    fun fetch() {}\n}\n"),
                    ("q/E.kt", "package q\nclass Box<T> {\n    fun other() {}\n}\nfun p.Box<String>.ext() {\n    fetch()\n    other()\n}\n"),
                ],
                from: "ext",
                kept: &["Box.fetch"],
                gone: &["Box.other"],
            }],
            &[true],
        );
    }

    // Every part of a C# `partial` class is that class, and any of them may
    // declare the base, in the caller's own class and in its ancestors.
    #[test]
    fn a_csharp_partial_class_has_the_bases_of_all_its_parts() {
        check(
            &[
                Bases {
                    files: &[
                        ("A.cs", "partial class C { void Go() { Helper(); Nope(); } }\n"),
                        ("B.cs", "partial class C : Base {}\n"),
                        ("Base.cs", "class Base { protected void Helper() {} }\nclass U { void Nope() {} }\n"),
                    ],
                    from: "C.Go",
                    kept: &["Base.Helper"],
                    gone: &["U.Nope"],
                },
                Bases {
                    files: &[
                        ("A.cs", "namespace N { partial class C { void Go() { Helper(); Nope(); } } }\n"),
                        ("B.cs", "namespace N { partial class C : Base {} }\n"),
                        ("M.cs", "namespace M { partial class C : U {} }\n"),
                        ("Base.cs", "namespace N { class Base { protected void Helper() {} } }\nnamespace M { class U { protected void Nope() {} } }\n"),
                    ],
                    from: "C.Go",
                    kept: &["Base.Helper"],
                    gone: &["U.Nope"],
                },
                Bases {
                    files: &[
                        ("A.cs", "class C : Base { void Go() { One(); Two(); Zero(); } }\n"),
                        ("B1.cs", "partial class Base { protected void One() {} }\n"),
                        ("B2.cs", "partial class Base : Root { protected void Two() {} }\n"),
                        ("Root.cs", "class Root { protected void Zero() {} }\n"),
                    ],
                    from: "C.Go",
                    kept: &["Base.One", "Base.Two", "Root.Zero"],
                    gone: &[],
                },
            ],
            &[true],
        );
        // The fast profile binds within a file: the parts sit side by side.
        check(
            &[Bases {
                files: &[("A.cs", "partial class C { void Go() { Helper(); Nope(); } }\npartial class C : Base {}\nclass Base { protected void Helper() {} }\nclass U { void Nope() {} }\n")],
                from: "C.Go",
                kept: &["Base.Helper"],
                gone: &["U.Nope"],
            }],
            &[false, true],
        );
    }

    // Constructs the rule does not model, each in a caller that has no other
    // way to the target's class: the file or caller is not judged.
    #[test]
    fn unmodelled_constructs_keep_their_edges() {
        let case = |files, from, kept| Bases {
            files,
            from,
            kept,
            gone: &[],
        };
        check(
            &[
                // Lombok generates forwarders for a delegate's methods.
                case(&[("A.java", "import lombok.experimental.Delegate;\nclass Service { void fetch() {} }\nclass Caller {\n  @Delegate private Service s;\n  void go() { fetch(); }\n}\n")], "Caller.go", &["Service.fetch"]),
                case(&[("A.java", "class Service { void fetch() {} }\nclass Caller {\n  @lombok.experimental.Delegate private Service s;\n  void go() { fetch(); }\n}\n")], "Caller.go", &["Service.fetch"]),
                case(&[("A.java", "import lombok.experimental.ExtensionMethod;\nclass Service { static void fetch() {} }\n@ExtensionMethod({Service.class})\nclass Caller { void go() { fetch(); } }\n")], "Caller.go", &["Service.fetch"]),
                case(&[("A.kt", "class Service {\n    fun fetch() {}\n}\ncontext(Service)\nfun go() {\n    fetch()\n}\n")], "go", &["Service.fetch"]),
                // An explicit import of an object's member.
                case(&[("p/Obj.kt", "package p\nobject Obj {\n    fun fetch() {}\n}\n"), ("q/C.kt", "package q\nimport p.Obj.fetch\nclass C {\n    fun go() {\n        fetch()\n    }\n}\n")], "C.go", &["Obj.fetch"]),
                case(&[("A.scala", "class Service {\n  def fetch(): Unit = {}\n}\nclass Caller {\n  extension (s: Service) {\n    def go(): Unit = {\n      fetch()\n    }\n  }\n}\n")], "Caller.go", &["Service.fetch"]),
                case(&[("A.scala", "class Service {\n  def fetch(): Unit = {}\n}\nclass Caller(s: Service) {\n  export s.*\n  def go(): Unit = {\n    fetch()\n  }\n}\n")], "Caller.go", &["Service.fetch"]),
                case(&[("a.dart", "class Service { void fetch() {} }\nextension type E(Service it) implements Service { void go() { fetch(); } }\n")], "E.go", &["Service.fetch"]),
                case(&[("G.groovy", "class Service {\n    void fetch() {}\n}\nclass Caller {\n    @Delegate Service s\n    void go() {\n        fetch()\n    }\n}\n")], "Caller.go", &["Service.fetch"]),
                // A companion object brings the members it inherits.
                case(&[("C.kt", "open class Helper {\n    fun help() {}\n}\nclass C {\n    companion object : Helper()\n    fun go() {\n        help()\n    }\n}\n")], "C.go", &["Helper.help"]),
                // Rust: an import of a trait's function names it.
                case(&[("src/t.rs", "pub trait Tr { fn fetch() {} }\n"), ("src/lib.rs", "mod t;\nuse t::Tr::fetch;\nfn go() { fetch(); }\n")], "go", &["Tr.fetch"]),
            ],
            &[false, true],
        );
    }

    // The same across files, where the fast profile binds no method.
    #[test]
    fn unmodelled_constructs_keep_their_edges_across_files() {
        let case = |files, from, kept| Bases {
            files,
            from,
            kept,
            gone: &[],
        };
        check(
            &[
                case(&[("p/Svc.java", "package p;\npublic class Svc { public static void fetch() {} }\n"), ("q/C.kt", "package q\nimport p.Svc.*\nclass C {\n    fun go() {\n        fetch()\n    }\n}\n")], "C.go", &["Svc.fetch"]),
                case(&[("util/Util.groovy", "package util\nclass Util {\n    static void helper() {}\n}\n"), ("G.groovy", "import static util.Util.*\nclass G {\n    void go() {\n        helper()\n    }\n}\n")], "G.go", &["Util.helper"]),
                // A package object's members, inherited ones too, reach the
                // files of its package and its own file.
                case(&[("H.scala", "package h\ntrait Helpers {\n  def help(): Unit = {}\n}\n"), ("foo/package.scala", "import h.Helpers\npackage object foo extends Helpers\n"), ("foo/C.scala", "package foo\nclass C {\n  def go(): Unit = {\n    help()\n  }\n}\n")], "C.go", &["Helpers.help"]),
                case(&[("H.scala", "package h\ntrait Helpers {\n  def help(): Unit = {}\n}\n"), ("foo/package.scala", "import h.Helpers\npackage object foo extends Helpers {\n  def go(): Unit = {\n    help()\n  }\n}\n")], "go", &["Helpers.help"]),
            ],
            &[true],
        );
    }

    // A package object says nothing of another package, nor a call named
    // `context` of a declaration, and a Dart extension type has only the
    // members of the types it implements.
    #[test]
    fn constructs_that_bring_no_member_exempt_nothing() {
        check(
            &[
                Bases {
                    files: &[("a.dart", "class Service { void fetch() {} }\nextension type E(Service it) { void go() { fetch(); } }\n")],
                    from: "E.go",
                    kept: &[],
                    gone: &["Service.fetch"],
                },
                Bases {
                    files: &[("C.scala", "package bar\nclass U {\n  def help(): Unit = {}\n}\nclass C {\n  def go(): Unit = {\n    help()\n  }\n}\n"), ("foo/package.scala", "package object foo\n")],
                    from: "C.go",
                    kept: &[],
                    gone: &["U.help"],
                },
                Bases {
                    files: &[("C.kt", "class U {\n    fun fetch() {}\n}\nclass C {\n    fun context(x: Int) {}\n    fun go() {\n        context(1)\n        fetch()\n    }\n}\n")],
                    from: "C.go",
                    kept: &["C.context"],
                    gone: &["U.fetch"],
                },
            ],
            &[false, true],
        );
    }

    // The whole text of a Groovy file is read once, not once per caller: a
    // megabyte of comment beside the callers does not multiply.
    #[test]
    fn many_groovy_callers_stay_linear() {
        let mut src = format!("{}class C {{\n", "// a line of comment\n".repeat(50_000));
        for i in 0..2_000 {
            src.push_str(&format!("    void m{i}() {{ m{}() }}\n", (i + 1) % 2_000));
        }
        src.push_str("}\n");
        let started = std::time::Instant::now();
        let rows = rows(&[("C.groovy", &src)], true);
        let calls = rows.iter().filter(|r| r.kind == "CALLS").count();
        assert_eq!(calls, 2_000);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }
}
