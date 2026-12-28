//! Which methods a bare call (`fetch()`, no receiver) can bind to. The
//! bare-call paths of the fast scan, `bound_targets` and the C++ resolver
//! ask `Reach` before they accept a candidate of kind `method`; import
//! paths and the flow pass name or spell their targets otherwise.
use super::*;
use crate::syntax::shape::{self, Kind, Shape};
use std::rc::Rc;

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

/// What a Kotlin function's signature tells of its extension receiver.
pub(super) enum Receiver {
    /// Not an extension, or one of a function type, which is no class.
    None,
    /// A type parameter whose bound stands in a `where` clause.
    Unknown,
    Type(String),
}

// The receiver class of a Kotlin extension function, a member extension
// (`class B { fun Svc.f() }`) included, as its signature spells it without
// type arguments: `Outer.In` of `fun Outer<String>.In.f()`. One of the
// function's own type parameters stands for its bound.
pub(super) fn kotlin_receiver_spelling(s: &Symbol) -> Receiver {
    if s.language != "Kotlin" || !matches!(s.kind.as_str(), "function" | "method") {
        return Receiver::None;
    }
    let Some(receiver) = receiver_text(s) else {
        return Receiver::None;
    };
    let receiver = full_calls::strip_generics(receiver);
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
            let bound = bound.split('<').next().unwrap_or_default();
            let bound = bound.trim().trim_end_matches('?');
            if !bound.is_empty() {
                return Receiver::Type(bound.to_owned());
            }
            return if re!(r"\bwhere\b").is_match(&s.signature) {
                Receiver::Unknown
            } else {
                Receiver::None
            };
        }
    }
    Receiver::Type(receiver)
}

/// Whether a Groovy annotation is known to add no supertype or method a bare
/// call can name. Any other can be an AST transformation that does.
pub(super) fn groovy_annotation(name: &str) -> bool {
    matches!(
        name,
        "CompileStatic"
            | "CompileDynamic"
            | "TypeChecked"
            | "Canonical"
            | "Immutable"
            | "ImmutableBase"
            | "ToString"
            | "EqualsAndHashCode"
            | "TupleConstructor"
            | "MapConstructor"
            | "InheritConstructors"
            | "PackageScope"
            | "Sortable"
            | "AutoClone"
            | "AutoExternalize"
            | "Log"
            | "Log4j"
            | "Log4j2"
            | "Slf4j"
            | "Commons"
            | "CommonsLog"
            | "Override"
            | "Deprecated"
            | "SuppressWarnings"
            | "FunctionalInterface"
    )
}

/// Whether masked Kotlin text shows a context receiver or parameter list
/// (`context(Svc)`) before a declaration, whatever annotations and modifiers
/// stand between; a call of a function named `context` is none.
pub(super) fn kotlin_context(text: &str) -> bool {
    let bytes = text.as_bytes();
    // Where each open parenthesis of a `context(` closes, in one pass.
    let mut starts = re!(r"\bcontext\s*\(")
        .find_iter(text)
        .map(|m| m.end() - 1)
        .peekable();
    if starts.peek().is_none() {
        return false;
    }
    let mut open = vec![];
    for (at, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' => open.push(starts.next_if_eq(&at).is_some()),
            b')' => {
                if open.pop() == Some(true)
                    && re!(
                        r"^\s*(?:(?:p(?:ublic|rivate|rotected)|internal|suspend|inline|operator|infix|tailrec|override|abstract|open|final|sealed|data|enum|annotation|inner|value|external|const|lateinit|expect|actual)\s+)*(?:@|(?:fun|va[lr]|class|interface|object|typealias)\b)"
                    )
                    .is_match(&text[at + 1..])
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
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

/// The type a Dart extension is on: `Dog` of `extension DogExt on Dog`.
pub(super) fn dart_on(s: &Symbol) -> Option<&str> {
    if s.language != "Dart" {
        return None;
    }
    let mut words = s.signature.split_whitespace();
    words
        .next()
        .filter(|w| w.split('<').next() == Some("extension"))?;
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
/// resolves for it, and the ancestors of all of them.
///
/// A caller is judged only when everything this depends on was recognised.
/// `Types::place` and `Types::bases` read the syntax tree of each file into an
/// outline (`syntax::shape`) and answer None at the first node that outline
/// does not know, a syntax error or a type no symbol was recorded for; a base
/// must be settled as one type of the repository or as external. Any None
/// leaves the caller unjudged, with the eligibility by name it had before this
/// rule. So a construct missing from the table costs precision, never an edge,
/// unless it adds members from code that reads cleanly: those must be
/// modelled. `reach_matrix.txt` holds an input for every form.
///
/// A base is external when no file declares its name in any way, also not as
/// an alias, a macro or a renaming import (`type_imports::StandIns`), and it
/// has no form of a generated class. The languages that import modules,
/// headers or namespaces give no better evidence. Without a hierarchy (the
/// fast profile) a base is the one type of its name, in the type's own file
/// before any other.
///
/// | Language | Construct | Handling |
/// |---|---|---|
/// | all | enclosing and inherited classes, interface defaults | modelled |
/// | all | a local type or anonymous class in the caller | its reach counts for the caller |
/// | all | a name an import binding names | unjudged (the name) |
/// | all | base outside the repository | judged; adds nothing |
/// | all | syntax error at the caller, a header with an unknown part, a type without a symbol | unjudged (caller) |
/// | all | ambiguous, aliased, generated or template base, a macro, a template parameter | unjudged (caller) |
/// | Java | `import static`, single or `.*` | unjudged (the name) |
/// | Java | anonymous class, enum constant with a body | modelled; unresolved: unjudged |
/// | Java | Lombok `@Delegate`, `@ExtensionMethod` | unjudged (file; `@Delegate` of an ancestor too) |
/// | C# | partial class parts, of ancestors too | modelled (same namespace path) |
/// | C# | `using static` | unjudged (scope) |
/// | C# | `global using static`, project `<Using Static>` | modelled (its type); a generic one: unjudged |
/// | C++ | out-of-line member's class | modelled; undeclared: unreachable target, unjudged caller |
/// | C++ | call with a path at any site | unjudged (the name) |
/// | C++ | friend function defined in a class | reachable (by its arguments) |
/// | Kotlin | companion objects, of superclasses too, and their supertypes | modelled |
/// | Kotlin | extension and member extension receiver, a type parameter by its bound | modelled; external: none; aliased, unreadable or bound by `where`: unjudged |
/// | Kotlin | anonymous object supertypes | modelled; any unresolved: unjudged |
/// | Kotlin | lambdas and anonymous functions around or in the caller | unjudged (caller) |
/// | Kotlin | context receivers and parameters (read from the text), star imports | unjudged (file) |
/// | Scala | companion object in the class's file | modelled |
/// | Scala | anonymous class (`new A { }`) | modelled when external, else unjudged |
/// | Scala | wildcard import or one ending in the name | unjudged (the name) |
/// | Scala | self-type, extension, export | unjudged (file; `export` of an ancestor too) |
/// | Scala | package object | unjudged (files of its package) |
/// | Scala | annotation the repository declares | unjudged |
/// | Swift | extensions, protocol extensions, `extension Outer.In` | modelled (name declared once) |
/// | Swift | conformance declared on an extension, `where Self: Base` | a declared base of the type, also of one from outside |
/// | Swift | `where Self:` on a function, a macro of the repository on a type | unjudged |
/// | Dart | extension `on`, mixin `on`, mixin application | modelled as bases |
/// | Dart | extension on a type in the reach, as a target | reachable |
/// | Dart | augmentation | unjudged |
/// | Groovy | closures and nested blocks around or in the caller | unjudged (caller) |
/// | Groovy | `import static`, `@Delegate`, `@BaseScript`, `metaClass`, unknown annotations | unjudged |
/// | Groovy | static method whose first parameter is in the reach | reachable |
/// | Rust | call with a path (`Type::f()`) | unjudged (the name); a call without one reaches no method unless an import names it |
/// | Elixir | `import`, `use`, `defdelegate`, an unknown call in the module body | unjudged (module) |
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
    // Whether a type in the reach has a base outside the repository.
    external: bool,
}

/// The types of every file that a judged caller can reach. C++ has its own
/// index.
pub(super) struct Types<'a> {
    files: HashMap<&'a str, &'a File>,
    // The outline of each file asked for so far, None where it has none.
    outlines: std::cell::RefCell<HashMap<String, Option<Rc<Outline>>>>,
    // The companion objects of each Kotlin class.
    companions: HashMap<&'a str, Vec<&'a Symbol>>,
    pub(super) by_id: HashMap<&'a str, &'a Symbol>,
    // The C# types of each path: the parts of one class.
    parts: HashMap<&'a str, Vec<&'a Symbol>>,
    pub(super) expanded: Expanded,
}

impl<'a> Types<'a> {
    pub(super) fn new(inv: &'a Inventory, imports: &'a type_imports::Index<'_>) -> Self {
        let mut types = Types {
            files: HashMap::new(),
            outlines: Default::default(),
            companions: HashMap::new(),
            by_id: HashMap::new(),
            parts: HashMap::new(),
            expanded: Default::default(),
        };
        for file in &inv.files {
            if shape::known(&file.language) {
                types.files.insert(&file.path, file);
            }
            // Objective-C, F# and Clojure types can be bases of judged ones.
            if !(judged(&file.language) && file.language != "C++"
                || matches!(file.language.as_str(), "Objective-C" | "F#" | "Clojure"))
            {
                continue;
            }
            for s in file.symbols.iter().filter(|s| is_type(s)) {
                types.by_id.entry(&s.id).or_insert(s);
                if s.language == "Kotlin"
                    && s.signature.split_whitespace().any(|w| w == "companion")
                {
                    let owner = types.companions.entry(&s.container_id);
                    owner.or_default().push(s);
                }
                if s.language == "C#" {
                    if let Some(path) = imports.type_path(&s.id) {
                        types.parts.entry(path).or_default().push(s);
                    }
                }
            }
        }
        types
    }

    /// The companion objects of a Kotlin class.
    pub(super) fn companions(&self, id: &str) -> &[&'a Symbol] {
        self.companions.get(id).map_or(&[], Vec::as_slice)
    }

    fn outline(&self, path: &str) -> Option<Rc<Outline>> {
        if let Some(known) = self.outlines.borrow().get(path) {
            return known.clone();
        }
        let file = self.files.get(path)?;
        let read = Outline::new(file).map(Rc::new);
        let mut all = self.outlines.borrow_mut();
        all.insert(path.to_owned(), read.clone());
        read
    }

    /// What stands around and in the declaration of `from`; None where the
    /// outline of its file does not show that whole.
    pub(super) fn place(&self, from: &Symbol) -> Option<Place<'a>> {
        let file = *self.files.get(from.file_path.as_str())?;
        let outline = self.outline(&file.path)?;
        let scopes = &outline.shape.scopes;
        let span = outline.span(from);
        if shape::overlaps(&outline.shape.errors, &span) {
            return None;
        }
        let groovy = file.language == "Groovy";
        let mut place = Place::default();
        let mut own = None;
        let mut around = if groovy {
            // Groovy symbols carry lines: find the scope by its name there.
            let name = from.name.as_str();
            let mut found = (0..scopes.len()).filter(|&i| {
                let head = scopes[i].span.start..scopes[i].span.end.min(span.end);
                scopes[i].name == name
                    && matches!(scopes[i].kind, Kind::Function | Kind::Type)
                    && head.start >= span.start.saturating_sub(1)
                    && head.start < span.end
            });
            own = Some(found.next()?);
            if found.any(|i| scopes[i].parent != own.and_then(|o| scopes[o].parent)) {
                return None;
            }
            if scopes[own?].kind == Kind::Type {
                own
            } else {
                scopes[own?].parent
            }
        } else {
            outline.around(&span)
        };
        // Inside: an anonymous class or local type brings what the calls in
        // its body reach, a closure may bring anything.
        let first = match own {
            Some(own) => own + 1,
            None => scopes.partition_point(|s| s.span.start < span.start),
        };
        let end = own.map_or(span.end, |own| scopes[own].span.end);
        let inside = scopes[first..]
            .iter()
            .enumerate()
            .take_while(|(_, s)| s.span.start < end)
            .map(|(i, s)| (first + i, s));
        for (i, scope) in inside {
            if scope.span == span && Some(i) == around || scope.span.end > end {
                continue;
            }
            // The scope of a function with a receiver is the function.
            if scope.kind == Kind::Closure && scope.span == span {
                continue;
            }
            // The members of a type are callers of their own.
            if is_type(from) && scope.kind != Kind::Closure {
                continue;
            }
            place.add(file, &outline, i)?;
        }
        while let Some(at) = around {
            if !(scopes[at].kind == Kind::Closure && scopes[at].span == span) {
                place.add(file, &outline, at)?;
            }
            around = scopes[at].parent;
        }
        // The recorded container agrees with the tree.
        let container = &from.container_id;
        if outline.types.contains_key(container.as_str()) && !place.types.iter().any(|t| t.id == *container)
            // A Swift extension's members are recorded under the type.
            && !place.extended.iter().any(|name| {
                let owner = outline.types.get(container.as_str());
                owner.is_some_and(|&o| Some(plain(&file.symbols[o].name)) == name.rsplit('.').next())
            })
        {
            return None;
        }
        place.receiver = outline
            .shape
            .receivers
            .binary_search_by_key(&span.start, |r| r.start)
            .is_ok();
        Some(place)
    }

    /// The bases the header of `s` declares by their last names; None where
    /// it was not read whole, or where its body or an annotation the
    /// repository declares may add members.
    pub(super) fn bases(
        &self,
        s: &Symbol,
        annotation: &dyn Fn(&Symbol, &str) -> bool,
    ) -> Option<Vec<String>> {
        let outline = self.outline(&s.file_path)?;
        let mut out = vec![];
        for &at in outline.of.get(&s.id)? {
            let scope = &outline.shape.scopes[at];
            if scope.adds || scope.marks.iter().any(|m| annotation(s, m)) {
                return None;
            }
            out.extend(scope.bases.iter().flatten().cloned());
            scope.bases.as_ref()?;
        }
        Some(out)
    }

    /// The parts of the C# class `path` names.
    pub(super) fn parts(&self, path: &str) -> &[&'a Symbol] {
        self.parts.get(path).map_or(&[], Vec::as_slice)
    }
}

/// A file's outline and the symbols its types were recorded as.
struct Outline {
    shape: Shape,
    // The scopes of each type by the id of its symbol, and the other way.
    of: HashMap<String, Vec<usize>>,
    symbols: HashMap<usize, usize>,
    // All types of the file by id, also those without a scope.
    types: HashMap<String, usize>,
    // Where each line starts, for a file whose symbols have only lines.
    lines: Vec<usize>,
}

impl Outline {
    fn new(file: &File) -> Option<Self> {
        let shape = shape::read(&file.path, &file.language, &file.content)?;
        let lines = if file.language == "Groovy" {
            let ends = file.content.iter().enumerate();
            let ends = ends.filter(|(_, &b)| b == b'\n').map(|(i, _)| i + 1);
            std::iter::once(0).chain(ends).collect()
        } else {
            vec![]
        };
        let mut out = Outline {
            shape,
            of: HashMap::new(),
            symbols: HashMap::new(),
            types: HashMap::new(),
            lines,
        };
        let mut named: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, s) in file.symbols.iter().enumerate().filter(|(_, s)| is_type(s)) {
            named.entry(plain(&s.name)).or_default().push(i);
            out.types.insert(s.id.clone(), i);
        }
        for (at, scope) in out.shape.scopes.iter().enumerate() {
            if scope.kind != Kind::Type {
                continue;
            }
            // A symbol can start after a template's or annotation's text and
            // end before a `;`: it lies in the declaration or holds it.
            let same = named.get(scope.name.as_str()).and_then(|all| {
                let spans = |&&i: &&usize| {
                    let span = out.span(&file.symbols[i]);
                    span.start < scope.span.end && scope.span.start < span.end
                };
                let distance = |&&i: &&usize| {
                    let span = out.span(&file.symbols[i]);
                    span.start.abs_diff(scope.span.start) + span.end.abs_diff(scope.span.end)
                };
                // In source order; one whose start is near is enough.
                let near = all.partition_point(|&i| {
                    out.span(&file.symbols[i]).start < scope.span.start.saturating_sub(4096)
                });
                all[near..]
                    .iter()
                    .take_while(|&&i| out.span(&file.symbols[i]).start < scope.span.end)
                    .take(64)
                    .filter(spans)
                    .min_by_key(distance)
                    .copied()
            });
            if let Some(i) = same {
                out.symbols.insert(at, i);
                out.of
                    .entry(file.symbols[i].id.clone())
                    .or_default()
                    .push(at);
            }
        }
        Some(out)
    }

    fn span(&self, s: &Symbol) -> std::ops::Range<usize> {
        if self.lines.is_empty() {
            return s.source_start_byte..s.source_end_byte;
        }
        let at = |line: usize| self.lines.get(line).copied().unwrap_or(usize::MAX);
        at(s.start_line.saturating_sub(1))..at(s.end_line)
    }

    // The innermost scope that holds `span`.
    fn around(&self, span: &std::ops::Range<usize>) -> Option<usize> {
        let scopes = &self.shape.scopes;
        let mut at = scopes
            .partition_point(|s| s.span.start <= span.start)
            .checked_sub(1);
        while let Some(i) = at {
            if span.end <= scopes[i].span.end {
                break;
            }
            at = scopes[i].parent;
        }
        at
    }
}

// Whether a base name has the form code generators give the class they
// write for `own`: `Hilt_Main` and `$AutoValue_Main` of `Main`, `_$Main`.
fn generated(base: &str, own: &str) -> bool {
    base.contains('$') || base != own && base.split('_').any(|part| part == own)
}

/// A name without the backticks that quote it.
pub(super) fn plain(name: &str) -> &str {
    name.trim_matches('`')
}

/// What stands around a caller and inside it.
#[derive(Default)]
pub(super) struct Place<'a> {
    pub(super) types: Vec<&'a Symbol>,
    /// The dotted names of the types the Swift extensions around it extend.
    pub(super) extended: Vec<String>,
    /// The bases of the anonymous classes and objects.
    pub(super) objects: Vec<String>,
    /// Whether the tree shows a receiver.
    pub(super) receiver: bool,
}

impl<'a> Place<'a> {
    fn add(&mut self, file: &'a File, outline: &Outline, at: usize) -> Option<()> {
        let scope = &outline.shape.scopes[at];
        match scope.kind {
            Kind::Type => self.types.push(&file.symbols[*outline.symbols.get(&at)?]),
            Kind::Extension => self.extended.push(scope.name.clone()),
            Kind::Object if scope.adds => return None,
            Kind::Object => self.objects.extend(scope.bases.clone()?),
            Kind::Function => {}
            Kind::Closure | Kind::Unknown => return None,
        }
        Some(())
    }
}

/// The bases of each C# class by its path, shared by every file: they do not
/// depend on the caller, and a class can have a thousand parts.
pub(super) type Expanded = std::cell::RefCell<HashMap<String, Option<std::rc::Rc<[String]>>>>;

/// What `Reach::new` reads about the caller's repository.
pub(super) struct Lookup<'s, 'l> {
    /// The symbol of a type id, in any indexed file.
    pub(super) find: &'l dyn Fn(&str) -> Option<&'s Symbol>,
    /// The types around the caller and the local ones in it.
    pub(super) enclosing: &'l [&'s Symbol],
    /// The names of the types the Swift extensions around it extend.
    pub(super) extended: &'l [String],
    /// The companion objects of a Kotlin class.
    pub(super) companions: &'l dyn Fn(&str) -> Vec<&'s Symbol>,
    /// The types of a qualified name in the caller's language.
    pub(super) types: &'l dyn Fn(&str) -> Vec<&'s Symbol>,
    /// The namespace-qualified path of a C# type id.
    pub(super) path: &'l dyn Fn(&str) -> Option<&'s str>,
    /// Every C# type of the path `path` names, the parts of one class.
    pub(super) parts: &'l dyn Fn(&str) -> &'l [&'s Symbol],
    /// The bases found for a C# path so far, None where they are not known.
    pub(super) expanded: &'l Expanded,
    /// The last name of each base a type declares, empty for one that cannot
    /// be read. None where the type's source is not at hand.
    pub(super) declared: &'l dyn Fn(&Symbol) -> Option<Vec<String>>,
    /// The protocols and superclasses the extensions of a Swift type name
    /// declare for it.
    pub(super) conformances: &'l dyn Fn(&str) -> &'l [String],
    /// The types of any indexed file that a base name a type declares can
    /// mean, by their last name.
    pub(super) named: &'l dyn Fn(&'s Symbol, &str) -> Vec<&'s Symbol>,
    /// Whether the base name may stand for another type: an indexed file
    /// declares it as an alias of any kind.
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
            external: false,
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
        let mut named: Vec<String> = vec![];
        if from.language == "Swift" && from.kind == "method" {
            // A Swift extension's method has no container, only its name.
            named.extend(owner_name(from).map(str::to_owned));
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
            let Some(s) = (lookup.find)(at) else {
                pending_roots.push(at);
                break;
            };
            // A local function has the function around it as its container.
            if is_type(s) {
                pending_roots.push(at);
                chain.push(s);
            }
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
                "Scala" | "Swift" => named.push(s.qualified_name.clone()),
                "C#" => reach.paths.extend((lookup.path)(&s.id).map(str::to_owned)),
                _ => {}
            }
        }
        named.extend(lookup.extended.iter().cloned());
        named.sort_unstable();
        named.dedup();
        let external = std::cell::Cell::new(false);
        let mut declared_elsewhere = vec![];
        for name in named {
            let types = (lookup.types)(&name);
            let swift = from.language == "Swift";
            let cross = swift && types.len() <= 1;
            reach.names.insert(name.clone(), cross);
            if swift && !types.iter().any(|t| reach.ids.contains(&t.id)) {
                // An extension of a type no file declares still has the
                // protocols its extensions add; one of a name that is an
                // alias, or that several other files declare, is unknown.
                let short = name.rsplit('.').next().unwrap_or(&name);
                if types.is_empty() {
                    external.set(true);
                    if (lookup.alias)(from, short) {
                        return Reach::unjudged();
                    }
                    declared_elsewhere.extend_from_slice((lookup.conformances)(short));
                } else if !cross && types.iter().all(|t| t.file_path != from.file_path) {
                    return Reach::unjudged();
                }
            }
            for s in types {
                if (cross || s.file_path == from.file_path) && reach.ids.insert(s.id.clone()) {
                    pending_roots.push(&s.id);
                }
            }
        }
        for id in pending_roots.iter().copied() {
            reach.ids.insert(id.to_owned());
        }
        // The bases of a type in the reach that the hierarchy did not
        // resolve, by name. One no indexed file declares in any way is
        // outside the repository and brings no method of it: the call gets
        // no edge to an unrelated class. Without a hierarchy (the fast
        // profile) a base is the one type of its name, in the type's file
        // before any other. A base that cannot be read, that names several
        // types or an alias, or in the full profile one the hierarchy left
        // unresolved (a template base), may bring members nobody knows:
        // None, not judged.
        let resolve = |s: &'s Symbol, names: &[String], known: &[&str]| -> Option<Vec<&'s str>> {
            let mut found = vec![];
            // For these languages the hierarchy takes any of several types
            // of a base's name in other files.
            let guessing = supers.is_some()
                && matches!(s.language.as_str(), "Dart" | "C++" | "Groovy" | "Swift");
            let guessed = |types: &[&Symbol]| {
                guessing
                    && types.iter().all(|t| t.file_path != s.file_path)
                    && types.iter().filter(|t| !t.bodyless).count() > 1
            };
            if names.len() <= known.len() {
                let named = |name| (lookup.named)(s, name);
                let guess = guessing && names.iter().any(|name| guessed(&named(name)));
                return (!guess).then_some(found);
            }
            for name in names {
                if name.is_empty() {
                    return None;
                }
                let mut types = (lookup.named)(s, name);
                types.retain(|t| t.id != s.id);
                if guessed(&types) {
                    return None;
                }
                if types.iter().any(|t| known.contains(&t.id.as_str())) {
                    continue;
                }
                let local = types.iter().any(|t| t.file_path == s.file_path);
                if !local && (lookup.alias)(s, name) {
                    return None;
                }
                if local {
                    types.retain(|t| t.file_path == s.file_path);
                }
                let Some((first, rest)) = types.split_first() else {
                    // A generated base can itself extend one of the
                    // repository.
                    if generated(name, plain(&s.name)) {
                        return None;
                    }
                    external.set(true);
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
        // The direct bases of one declaration; None where they are unknown.
        let bases = |s: &'s Symbol| -> Option<Vec<&'s str>> {
            // An alias (a Swift `typealias`, a C++ `using`) hides the class
            // it stands for.
            if s.kind == "type" {
                return None;
            }
            let known = supers.and_then(|m| m.get(s.id.as_str()));
            let mut all = known.cloned().unwrap_or_default();
            all.extend(resolve(s, &(lookup.declared)(s)?, &all)?);
            Some(all)
        };
        let mut pending: Vec<(String, usize)> = pending_roots
            .into_iter()
            .map(|id| (id.to_owned(), 0))
            .collect();
        let Some(more) = resolve(from, &declared_elsewhere, &[]) else {
            return Reach::unjudged();
        };
        pending.extend(more.into_iter().map(|id| (id.to_owned(), 1)));
        reach.ids.extend(pending.iter().map(|(id, _)| id.clone()));
        let mut walked = HashSet::new();
        while let Some((id, depth)) = pending.pop() {
            if depth > 32 {
                return Reach::unjudged();
            }
            let s = (lookup.find)(&id);
            // A Swift protocol extension's members carry only the protocol's
            // name.
            if let Some(s) = s.filter(|_| depth > 0 && from.language == "Swift") {
                reach.names.insert(s.qualified_name.clone(), true);
            }
            let path = s.filter(|s| s.language == "C#");
            let mut next: Vec<String> = if let Some(path) = path.and_then(|_| (lookup.path)(&id)) {
                // Every part of a C# class has its path, and any of them may
                // declare the base: they are read together, once.
                if !walked.insert(path) {
                    continue;
                }
                reach.paths.insert(path.to_owned());
                let known = lookup.expanded.borrow().get(path).cloned();
                let all = known.unwrap_or_else(|| {
                    let mut seen = HashSet::new();
                    let mut all = vec![];
                    let read = (lookup.parts)(path).iter().try_for_each(|part| {
                        for base in bases(part)? {
                            // One part stands for a base's others.
                            if seen.insert((lookup.path)(base).unwrap_or(base)) {
                                all.push(base.to_owned());
                            }
                        }
                        Some(())
                    });
                    let all = read.map(|()| all.into());
                    let mut expanded = lookup.expanded.borrow_mut();
                    expanded.insert(path.to_owned(), all.clone());
                    all
                });
                match all {
                    Some(all) => all.to_vec(),
                    None => return Reach::unjudged(),
                }
            } else {
                let found = match s {
                    Some(s) => bases(s),
                    None => supers.map(|m| m.get(id.as_str()).cloned().unwrap_or_default()),
                };
                match (found, s) {
                    (Some(found), _) => found.into_iter().map(str::to_owned).collect(),
                    (None, None) => vec![],
                    (None, Some(_)) => return Reach::unjudged(),
                }
            };
            // The companion objects of a Kotlin class and of its superclasses
            // are implicit receivers in its body.
            if from.language == "Kotlin" {
                let companions = (lookup.companions)(&id).into_iter();
                next.extend(companions.map(|c| c.id.clone()));
            }
            for id in next {
                if reach.ids.insert(id.clone()) {
                    pending.push((id, depth + 1));
                }
            }
        }
        reach.external = external.get();
        reach
    }

    /// Adds C# classes whose static members every file can call bare.
    pub(super) fn open(&mut self, paths: &HashSet<String>) {
        self.paths.extend(paths.iter().cloned());
    }

    /// Whether a type outside the repository is in the reach: an extension of
    /// such a type may add members to the caller.
    pub(super) fn has_external(&self) -> bool {
        self.external
    }

    pub(super) fn holds(&self, id: &str) -> bool {
        self.ids.contains(id)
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
                // A member of a Swift `extension Outer.In` carries the dotted
                // name, one declared in the type itself only `In`.
                let short = n.rsplit('.').next().unwrap_or(n);
                let known = |n| {
                    self.names
                        .get(n)
                        .is_some_and(|&cross| cross || to.file_path == self.file)
                };
                known(n) || to.language == "Swift" && known(short)
            })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    fn rows(files: &[(&str, &str)], full: bool) -> Vec<crate::model::Relation> {
        let (rows, failures) = rows_and_failures(files, full);
        assert!(failures.is_empty(), "{failures:?}");
        rows
    }

    fn rows_and_failures(
        files: &[(&str, &str)],
        full: bool,
    ) -> (Vec<crate::model::Relation>, Vec<crate::model::Diagnostic>) {
        let files: Vec<_> = files
            .iter()
            .map(|&(path, src)| (path.into(), src.into()))
            .collect();
        let mut inv = crate::inventory::fixture_files(&files);
        inv.full = full;
        crate::populate_with_options(&mut inv, 1, false);
        let mut rows = Vec::new();
        crate::edges::resolve(&inv, &mut |r| rows.push(r));
        (rows, inv.failures)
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

    // A base name that an alias, a macro, a renaming import or a mixin
    // application declares is not one from outside the repository: resolved
    // where the reader can, else the caller is not judged.
    #[test]
    fn a_base_that_stands_for_another_type_is_not_external() {
        check(
            &[
                Bases { files: &[("a.cs", "using Root = N.Base<int>;\nnamespace N { class Base<T> { protected void Mark() {} } }\nclass C : Root { void Go() { Mark(); } }\n")], from: "C.Go", kept: &["Base.Mark"], gone: &[] },
                Bases { files: &[("a.cs", "class Base { protected void Mark() {} }\nclass C : Root { void Go() { Mark(); } }\n"), ("g.cs", "global using Root = Base;\n")], from: "C.Go", kept: &["Base.Mark"], gone: &[] },
                Bases { files: &[("a.dart", "class Base { void mark() {} }\nmixin M { void mix() {} }\nclass Mid = Base with M;\nclass C extends Mid { void go() { mark(); mix(); } }\n")], from: "C.go", kept: &["Base.mark", "M.mix"], gone: &[] },
            ],
            &[false, true],
        );
        check(
            &[
                Bases { files: &[("a.scala", "class Base {\n  def mark(): Unit = {}\n}\nobject T {\n  type Root = Base\n}\nclass C extends T.Root {\n  def go(): Unit = {\n    mark()\n  }\n}\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
            ],
            &[false],
        );
        check(
            &[
                Bases { files: &[("a.scala", "package p\nclass Base {\n  def mark(): Unit = {}\n}\n"), ("b.scala", "package q\nimport p.{Base => Root}\nclass C extends Root {\n  def go(): Unit = {\n    mark()\n  }\n}\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.cpp", "class Base { public: void mark() {} };\nstruct T { using Root = Base; };\nclass C : public T::Root { public: void go() { mark(); } };\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.cpp", "#define ROOT Base\nclass Base { public: void mark() {} };\nclass C : public ROOT { public: void go() { mark(); } };\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.cpp", "class Base { public: void mark() {} };\ntypedef Base Root;\nclass C : public Root { public: void go() { mark(); } };\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.cpp", "class Base { public: void mark() {} };\nstruct T { typedef Base Root; };\nclass C : public T::Root { public: void go() { mark(); } };\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.cpp", "class Base { public: void mark() {} };\ntemplate <class T> struct Tr { typedef Base type; };\nclass C : public Tr<int>::type { public: void go() { mark(); } };\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.cpp", "class Base { public: void mark() {} };\ntemplate <class T> class C : public T { public: void go() { mark(); } };\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.cpp", "class Base { public: void mark() {} };\ntemplate <class T, int N>\nstruct O { struct I : public T { void go() { mark(); } }; };\n")], from: "I.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.cpp", "class U { public: void mark() {} };\ntemplate <class X> class C : public QWidget { public: void go() { mark(); } };\n")], from: "C.go", kept: &[], gone: &["U.mark"] },
                Bases { files: &[("a/Base.groovy", "package a\nclass Base {\n    void mark() {}\n}\n"), ("C.groovy", "import a.Base as Root\nclass C extends Root {\n    void go() {\n        mark()\n    }\n}\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
            ],
            &[true],
        );
    }

    // Scala 3 separates parents by commas, and a type class after `derives` is
    // no parent. An anonymous class has bases that are not read.
    #[test]
    fn every_scala_parent_is_read_and_no_derived_type_class() {
        check(
            &[
                Bases { files: &[("a.scala", "trait A {\n  def mark(): Unit = {}\n}\ntrait B {\n  def mark2(): Unit = {}\n}\nclass C extends A, B {\n  def go(): Unit = {\n    mark()\n    mark2()\n  }\n}\n")], from: "C.go", kept: &["A.mark", "B.mark2"], gone: &[] },
                Bases { files: &[("a.scala", "class Eq {\n  def mark(): Unit = {}\n}\nclass Base {\n  def m(): Unit = {}\n}\nclass C extends Base derives Eq {\n  def go(): Unit = {\n    m()\n    mark()\n  }\n}\n")], from: "C.go", kept: &["Base.m"], gone: &["Eq.mark"] },
                Bases { files: &[("a.scala", "trait A {\n  def mark(): Unit = {}\n}\nclass Base(x: Int) {\n  def m(): Unit = {}\n}\nclass C(x: Int)\n    extends Base(x)\n    with A {\n  def go(): Unit = {\n    m()\n    mark()\n  }\n}\n")], from: "C.go", kept: &["Base.m", "A.mark"], gone: &[] },
                Bases { files: &[("a.scala", "trait Base:\n  def mark(): Unit = {}\nclass C extends Base:\n  def go(): Unit =\n    mark()\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.scala", "trait Base {\n  def mark(): Unit = {}\n}\nclass C {\n  def m() = new Base {\n    def go(): Unit = {\n      mark()\n    }\n  }\n}\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
            ],
            &[false, true],
        );
    }

    // A C# base with constructor arguments is a base.
    #[test]
    fn a_csharp_base_with_arguments_is_read() {
        check(
            &[
                Bases { files: &[("a.cs", "class Base { protected void Mark() {} }\nclass C(int x) : Base(x) { void Go() { Mark(); } }\n")], from: "C.Go", kept: &["Base.Mark"], gone: &[] },
                Bases { files: &[("a.cs", "record Base(int X) { protected void Mark() {} }\nrecord C(int X) : Base(X) { void Go() { Mark(); } }\n")], from: "C.Go", kept: &["Base.Mark"], gone: &[] },
                Bases { files: &[("a.cs", "interface I {}\nclass Base { protected void Mark() {} }\nclass C(int x) : Base(x), I { void Go() { Mark(); } }\n")], from: "C.Go", kept: &["Base.Mark"], gone: &[] },
                Bases { files: &[("a.cs", "class U { protected void Mark() {} }\nclass Base {}\nclass C(int x) : Base(x) { void Go() { Mark(); } }\n")], from: "C.Go", kept: &[], gone: &["U.Mark"] },
            ],
            &[false, true],
        );
    }

    // A base name that is no plain word is read or leaves the caller unjudged:
    // `$` in Dart and Java, letters outside ASCII, a Swift composition.
    #[test]
    fn base_names_beyond_plain_words_are_not_dropped() {
        check(
            &[
                Bases { files: &[("a.dart", "class _$Base { void mark() {} }\nclass C extends _$Base { void go() { mark(); } }\n")], from: "C.go", kept: &["_$Base.mark"], gone: &[] },
                Bases { files: &[("a.dart", "mixin _$Foo { void mark() {} }\nclass C with _$Foo { void go() { mark(); } }\n")], from: "C.go", kept: &["_$Foo.mark"], gone: &[] },
                Bases { files: &[("a.java", "class A$B { void mark() {} }\nclass C extends A$B { void go() { mark(); } }\n")], from: "C.go", kept: &["A$B.mark"], gone: &[] },
                Bases { files: &[("a.java", "class Żółw { void mark() {} }\nclass C extends Żółw { void go() { mark(); } }\n")], from: "C.go", kept: &["Żółw.mark"], gone: &[] },
                Bases { files: &[("a.swift", "class Base { func mark() {} }\nprotocol P {}\nclass C: Base & P { func go() { mark() } }\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
            ],
            &[false, true],
        );
        check(
            &[
                Bases { files: &[("a.cpp", "class Base { public: void mark() {} };\ntemplate <class... Ts> class C : public Ts... { public: void go() { mark(); } };\n")], from: "C.go", kept: &["Base.mark"], gone: &[] },
            ],
            &[true],
        );
    }

    // A Kotlin context receiver is seen through annotations and modifiers, on a
    // function, a class and a member; a call of `context` is none.
    #[test]
    fn a_kotlin_context_receiver_leaves_the_file_unjudged() {
        check(
            &[
                Bases { files: &[("a.kt", "class Svc {\n    fun fetch() {}\n}\ncontext(Svc)\n@Suppress(\"x\") fun go() {\n    fetch()\n}\n")], from: "go", kept: &["Svc.fetch"], gone: &[] },
                Bases { files: &[("a.kt", "class Svc {\n    fun fetch() {}\n}\ncontext(Svc)\n@Throws(Exception::class)\nfun go() {\n    fetch()\n}\n")], from: "go", kept: &["Svc.fetch"], gone: &[] },
                Bases { files: &[("a.kt", "class Svc {\n    fun fetch() {}\n}\ncontext(Svc)\n@Foo(\"x\")\nclass K {\n    fun go() {\n        fetch()\n    }\n}\n")], from: "K.go", kept: &["Svc.fetch"], gone: &[] },
                Bases { files: &[("a.kt", "class Svc {\n    fun fetch() {}\n}\nclass K {\n    fun context(x: Int) {}\n    fun go() {\n        context(1)\n        fetch()\n    }\n}\n")], from: "K.go", kept: &["K.context"], gone: &["Svc.fetch"] },
            ],
            &[false, true],
        );
    }

    // What a Swift extension, `where Self:` or a dotted extension name adds,
    // also for a type no file declares.
    #[test]
    fn swift_extensions_and_self_bounds_bring_their_members() {
        check(
            &[
                Bases { files: &[("a.swift", "protocol Themable {}\nextension Themable { func mark() {} }\nextension UIView: Themable { func go() { mark() } }\n")], from: "UIView.go", kept: &["Themable.mark"], gone: &[] },
                Bases { files: &[("a.swift", "protocol Themable {}\nextension Themable { func mark() {} }\nextension UIView { func go() { mark() } }\n")], from: "UIView.go", kept: &[], gone: &["Themable.mark"] },
                Bases { files: &[("a.swift", "class Base { func mark() {} }\nprotocol P {}\nextension P where Self: Base { func go() { mark() } }\n")], from: "P.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.swift", "class Base { func mark() {} }\nprotocol P where Self: Base {}\nextension P { func go() { mark() } }\n")], from: "P.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.swift", "class Outer { class In { func own() {} } }\nextension Outer.In { func go() { own() } }\n")], from: "Outer.In.go", kept: &["In.own"], gone: &[] },
                Bases { files: &[("a.swift", "class Outer { class In { func go() { own() } } }\nextension Outer.In { func own() {} }\n")], from: "In.go", kept: &["Outer.In.own"], gone: &[] },
                Bases { files: &[("a.swift", "class Base { func mark() {} }\ntypealias Root = Base\nextension Root { func go() { mark() } }\n")], from: "Root.go", kept: &["Base.mark"], gone: &[] },
            ],
            &[false, true],
        );
        check(
            &[
                Bases {
                    files: &[
                        (
                            "b.swift",
                            "protocol Themable {}\nextension Themable { func mark() {} }\n",
                        ),
                        ("a.swift", "extension UIView: Themable {}\n"),
                        ("c.swift", "extension UIView { func go() { mark() } }\n"),
                    ],
                    from: "UIView.go",
                    kept: &["Themable.mark"],
                    gone: &[],
                },
                Bases {
                    files: &[
                        ("a.swift", "class Outer { class In { func own() {} } }\n"),
                        ("b.swift", "extension Outer.In { func go() { own() } }\n"),
                    ],
                    from: "Outer.In.go",
                    kept: &["In.own"],
                    gone: &[],
                },
                Bases {
                    files: &[
                        ("A/a.swift", "class K { func own() {} }\n"),
                        ("B/b.swift", "class K { func other() {} }\n"),
                        ("A/c.swift", "extension K { func go() { own() } }\n"),
                    ],
                    from: "K.go",
                    kept: &["K.own"],
                    gone: &[],
                },
            ],
            &[true],
        );
    }

    // A Kotlin receiver or anonymous supertype spelled through an alias, a
    // renaming import or a type parameter; one from outside brings nothing.
    #[test]
    fn a_kotlin_receiver_spelled_through_an_alias_is_not_external() {
        check(
            &[
                Bases { files: &[("a.kt", "open class Base {\n    fun mark() {}\n}\ntypealias Root = Base\nfun Root.go() {\n    mark()\n}\n")], from: "go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.kt", "open class Base {\n    fun mark() {}\n}\nfun <T> T.go() where T : Base {\n    mark()\n}\n")], from: "go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.kt", "open class Base {\n    fun mark() {}\n}\nclass K<T : Base> {\n    fun T.go() {\n        mark()\n    }\n}\n")], from: "K.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.kt", "open class Base {\n    fun mark() {}\n}\nfun String.go() {\n    mark()\n}\n")], from: "go", kept: &[], gone: &["Base.mark"] },
            ],
            &[false, true],
        );
        check(
            &[
                Bases { files: &[("a.kt", "package a\nopen class Base {\n    fun mark() {}\n}\n"), ("b.kt", "package b\nimport a.Base as Root\nfun Root.go() {\n    mark()\n}\n")], from: "go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.kt", "package a\nopen class Base {\n    fun mark() {}\n}\ntypealias Root = Base\n"), ("b.kt", "package b\nimport a.Root\nfun Root.go() {\n    mark()\n}\n")], from: "go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.kt", "package a\nopen class Base {\n    fun mark() {}\n}\n"), ("b.kt", "package b\nimport a.Base as Root\nclass K {\n    fun m() {\n        object : Root() {\n            fun go() {\n                mark()\n            }\n        }\n    }\n}\n")], from: "K.m.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a.kt", "package a\nopen class Base {\n    fun mark() {}\n}\ntypealias Root = Base\n"), ("b.kt", "package b\nimport a.Root\nclass K {\n    fun m() {\n        object : Root() {\n            fun go() {\n                mark()\n            }\n        }\n    }\n}\n")], from: "K.m.go", kept: &["Base.mark"], gone: &[] },
                Bases { files: &[("a/Base.java", "package a;\npublic class Base { public void mark() {} }\n"), ("b.kt", "package b\nimport a.Base\nclass K {\n    fun m() {\n        object : Base() {\n            fun go() {\n                mark()\n            }\n        }\n    }\n}\n")], from: "K.m.go", kept: &["Base.mark"], gone: &[] },
            ],
            &[true],
        );
    }

    // The hierarchy shares the readers of the C# and Dart bases.
    #[test]
    fn bases_with_arguments_and_mixin_applications_are_recorded() {
        for (path, src, wanted) in [
            (
                "a.cs",
                "interface IFoo {}\nclass Base { }\nclass C(int x) : Base(x), IFoo { }\n",
                &[("EXTENDS", "C", "Base"), ("IMPLEMENTS", "C", "IFoo")][..],
            ),
            (
                "a.dart",
                "class _$Base {}\nmixin M {}\nclass Mid = _$Base with M;\nclass C extends _$Base {}\n",
                &[
                    ("EXTENDS", "Mid", "_$Base"),
                    ("IMPLEMENTS", "Mid", "M"),
                    ("EXTENDS", "C", "_$Base"),
                ][..],
            ),
        ] {
            let rows = rows(&[(path, src)], true);
            let found: Vec<_> = rows
                .iter()
                .filter(|r| matches!(r.kind.as_str(), "EXTENDS" | "IMPLEMENTS"))
                .map(|r| {
                    let last = |id: &str| id.rsplit(':').next().unwrap().to_owned();
                    (r.kind.to_string(), last(&r.from_id), last(&r.to_id))
                })
                .collect();
            for &(kind, from, to) in wanted {
                assert!(
                    found.contains(&(kind.into(), from.into(), to.into())),
                    "{path}: {kind} {from} {to} not in {found:?}"
                );
            }
        }
    }

    // A Groovy closure can carry a delegate.
    #[test]
    fn a_groovy_caller_with_a_closure_is_not_judged() {
        check(
            &[
                Bases { files: &[("G.groovy", "class Base {\n    void mark() {}\n}\nclass C {\n    void m() {\n        [1].each { mark() }\n    }\n}\n")], from: "C.m", kept: &["Base.mark"], gone: &[] },
            ],
            &[false, true],
        );
    }

    // A `global using static` names its type for every file.
    #[test]
    fn a_csharp_global_static_import_reaches_every_file() {
        check(
            &[Bases {
                files: &[
                    ("a.cs", "class C { void Go() { Mark(); } }\n"),
                    ("g.cs", "global using static N.Util;\n"),
                    (
                        "u.cs",
                        "namespace N { static class Util { public static void Mark() {} } }\n",
                    ),
                ],
                from: "C.Go",
                kept: &["Util.Mark"],
                gone: &[],
            }],
            &[true],
        );
    }

    // The grammar has no context receivers on a member: the parse reports a
    // recovery failure, and the edge stays.
    #[test]
    fn a_kotlin_context_receiver_on_a_member_is_seen() {
        for annotation in ["", "    @Suppress(\"x\")\n"] {
            let src = format!("class Svc {{\n    fun fetch() {{}}\n}}\nclass K {{\n    context(Svc)\n{annotation}    fun go() {{\n        fetch()\n    }}\n}}\n");
            for full in [false, true] {
                let (rows, _) = rows_and_failures(&[("a.kt", &src)], full);
                assert!(callees(&rows, "K.go").contains("Svc.fetch"), "{full} {src}");
            }
        }
    }

    // A class of many parts is expanded once, not once per part and caller.
    #[test]
    fn many_csharp_parts_and_callers_stay_linear() {
        let files: Vec<_> = (0..1_000)
            .map(|i| {
                let (a, b) = ((i + 1) % 1_000, (i + 2) % 1_000);
                (
                    format!("F{i}.cs"),
                    format!(
                        "partial class C : Base {{ void M{i}() {{ M{a}(); M{b}(); Mark(); }} }}\n"
                    ),
                )
            })
            .chain([(
                "Base.cs".to_owned(),
                "class Base { protected void Mark() {} }\n".to_owned(),
            )])
            .collect();
        let files: Vec<_> = files.iter().map(|(p, s)| (&p[..], &s[..])).collect();
        let started = std::time::Instant::now();
        let rows = rows(&files, true);
        assert_eq!(rows.iter().filter(|r| r.kind == "CALLS").count(), 3_000);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    // Every form of a supertype, an implicit scope and an alias the grammars
    // and specifications of the languages have (see the file for its format).
    #[test]
    fn the_construct_matrix_keeps_every_edge_that_can_be_real() {
        let mut wrong = vec![];
        let mut rows_read = 0;
        for row in include_str!("reach_matrix.txt").split("\n### ").skip(1) {
            let (head, sources) = row.split_once("\n--- ").unwrap();
            let mut files: Vec<(&str, String)> = vec![];
            for file in sources.split("\n--- ") {
                let (path, source) = file.split_once('\n').unwrap();
                files.push((path, format!("{source}\n")));
            }
            let files: Vec<_> = files.iter().map(|(p, s)| (*p, &s[..])).collect();
            let name = |id: &str| {
                let id = id.split("#sig").next().unwrap();
                id.rsplit(':').next().unwrap().to_owned()
            };
            rows_read += 1;
            for full in [false, true] {
                let (rows, _) = rows_and_failures(&files, full);
                let found: BTreeSet<_> = rows
                    .iter()
                    .filter(|r| r.kind == "CALLS")
                    .map(|r| format!("{}->{}", name(&r.from_id), name(&r.to_id)))
                    .collect();
                let profile = if full { "full" } else { "fast" };
                for line in head.lines().skip(1) {
                    let mut words = line.split(' ');
                    if words.next() != Some(profile) {
                        continue;
                    }
                    let keep = words.next() == Some("keep");
                    wrong.extend(
                        words
                            .filter(|edge| found.contains(*edge) != keep)
                            .map(|edge| {
                                format!("{}: {profile} {edge}", head.lines().next().unwrap())
                            }),
                    );
                }
            }
        }
        assert!(rows_read > 300, "{rows_read}");
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    // The outline of a file is read once: many callers, each in a class of
    // its own with a base and an anonymous class, beside many errors.
    #[test]
    fn many_classes_and_errors_stay_linear() {
        let mut java = String::from("class Base { void hit() {} }\n");
        let mut swift = String::from("class S { func own() {} }\n");
        for i in 0..2_000 {
            java.push_str(&format!(
                "class C{i} extends Base {{ void go() {{ hit(); new Base() {{ void in() {{ hit(); }} }}; }} }}\n"
            ));
            swift.push_str(&format!("extension S {{ func m{i}() {{ own() }} }}\n"));
        }
        for i in 0..500 {
            java.push_str(&format!("class E{i} {{ void e() {{ int = ; }} }}\n"));
        }
        let started = std::time::Instant::now();
        let (rows, _) = rows_and_failures(&[("A.java", &java), ("S.swift", &swift)], true);
        let count = |to: &str| {
            rows.iter()
                .filter(|r| r.kind == "CALLS" && r.to_id.ends_with(to))
                .count()
        };
        assert!(count("Base.hit") >= 4_000, "{}", count("Base.hit"));
        assert_eq!(count("S.own"), 2_000);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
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
