//! The provider visits every USES_TYPE first, then parameter and result types
//! per declaration. TESTS follows both passes and uses broader eligibility.
use super::*;
use crate::syntax::{
    generics,
    typescript_types::{self, Position, Target},
};
use std::collections::BTreeSet;

// Family rules describe the syntax and visibility of declared types.
// The common passes own candidate order, confidence and site emission.
mod policy {
    use super::*;
    #[derive(Default)]
    pub(super) enum ResultStyle {
        #[default]
        Prefix,
        Suffix,
        Annotation,
    }
    #[derive(Default)]
    pub(super) struct Rules {
        pub(super) result: ResultStyle,
        pub(super) extension: Option<fn(&str) -> Option<&str>>,
        pub(super) scoped_receiver: bool,
        pub(super) nested: bool,
        pub(super) runtime: Option<&'static str>,
        pub(super) compatible: Option<fn(&Symbol, &Symbol) -> bool>,
        pub(super) declarator: Option<fn(&Symbol) -> &str>,
        pub(super) namespace_separator: bool,
    }
    include!(concat!(env!("OUT_DIR"), "/type_policy.rs"));
}

pub(super) fn names(text: &str, types: bool) -> BTreeSet<&str> {
    text.split(|c: char| !(resolver::name_char(c) || c == '$'))
        .filter(|n| {
            if n.is_empty() {
                return false;
            }
            if !types {
                return true;
            }
            likely_type(n)
        })
        .collect()
}
// Whether the character before byte `i` or at byte `i` of `text` continues
// a name, by the same rule the call scanner uses.
fn name_before(text: &str, i: usize, dollar: bool) -> bool {
    text.get(..i)
        .and_then(|head| head.chars().next_back())
        .is_some_and(|c| resolver::name_char(c) || dollar && c == '$')
}
fn name_at(text: &str, i: usize, dollar: bool) -> bool {
    text.get(i..)
        .and_then(|tail| tail.chars().next())
        .is_some_and(|c| resolver::name_char(c) || dollar && c == '$')
}
pub(super) fn likely_type(n: &str) -> bool {
    if n.is_empty() || !n.chars().all(resolver::name_char) {
        return false;
    }
    if n.contains('$') || n.as_bytes()[0].is_ascii_digit() {
        return false;
    }
    // No excluded spelling exceeds seven ASCII bytes. Most identifiers
    // can skip case conversion, and short ones need no heap allocation.
    let mut bytes = [0u8; 7];
    let Some(lower) = bytes.get_mut(..n.len()) else {
        return true;
    };
    lower.copy_from_slice(n.as_bytes());
    lower.make_ascii_lowercase();
    !matches!(
        &*lower,
        b"any"
            | b"bool"
            | b"boolean"
            | b"byte"
            | b"char"
            | b"context"
            | b"double"
            | b"error"
            | b"float"
            | b"float32"
            | b"float64"
            | b"int"
            | b"int32"
            | b"int64"
            | b"integer"
            | b"long"
            | b"map"
            | b"number"
            | b"object"
            | b"promise"
            | b"record"
            | b"result"
            | b"self"
            | b"short"
            | b"string"
            | b"str"
            | b"void"
    )
}
// The declared parameter list, names included: the first parenthesis of a
// signature that does not hold an annotation's arguments, up to its match.
pub(super) fn parameter_list(signature: &str) -> &str {
    let bytes = signature.as_bytes();
    let balanced = |open: usize| {
        let mut depth = 0;
        for (i, &c) in bytes.iter().enumerate().skip(open) {
            match c {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        None
    };
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'@' => {
                i += 1;
                while bytes
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b':'))
                {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'(') {
                    let Some(close) = balanced(i) else {
                        return "";
                    };
                    i = close + 1;
                }
            }
            b'(' => return balanced(i).map_or("", |close| &signature[i + 1..close]),
            _ => i += 1,
        }
    }
    ""
}

// Split at commas outside nested delimiters, with each part's offset. The
// arrow of a function type closes nothing.
pub(super) fn top_level_items(list: &str) -> Vec<(usize, &str)> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    let mut prev = ' ';
    for (i, c) in list.char_indices() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            '>' if prev == '-' => {}
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push((start, &list[start..i]));
                start = i + 1;
            }
            _ => {}
        }
        prev = c;
    }
    out.push((start, &list[start..]));
    out
}

pub(super) fn parts(s: &Symbol) -> (&str, &str) {
    if let Some(pair) = &s.signature_types {
        return (&pair.0, &pair.1);
    }
    let rules = policy::rules(&s.language);
    let signature = rules
        .declarator
        .map_or(s.signature.as_str(), |read| read(s));
    let Some((before, rest)) = signature.split_once('(') else {
        return ("", "");
    };
    let mut depth = 1;
    let Some(end) = rest.find(|c| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => (),
        };
        depth == 0
    }) else {
        return ("", "");
    };
    let after = rest[end + 1..].trim();
    let result = match rules.result {
        policy::ResultStyle::Suffix => after,
        policy::ResultStyle::Annotation => after
            .strip_prefix(':')
            .unwrap_or("")
            .trim()
            .trim_start_matches('?'),
        policy::ResultStyle::Prefix => before.split_whitespace().rev().nth(1).unwrap_or_default(),
    };
    (&rest[..end], result)
}

pub(super) fn returns(from: &Symbol) -> Vec<String> {
    references(
        parts(from).1,
        true,
        false,
        policy::rules(&from.language).namespace_separator,
    )
    .into_iter()
    .map(str::to_owned)
    .collect()
}
pub(crate) fn subject(name: &str) -> Option<&str> {
    name.strip_prefix("Test")
        .or_else(|| name.strip_prefix("test"))
        .filter(|rest| crate::unicode::capitalised(rest))
        .or_else(|| name.strip_prefix("test_"))
        .or_else(|| name.strip_suffix("Tests"))
        .or_else(|| name.strip_suffix("Test"))
        .or_else(|| name.strip_suffix("Spec"))
        .filter(|s| !s.is_empty())
}
pub(super) fn compatible(from: &Symbol, to: &Symbol) -> bool {
    let (a, b) = (from.language.as_str(), to.language.as_str());
    if a == b {
        return true;
    }
    policy::rules(a)
        .compatible
        .is_some_and(|accept| accept(from, to))
}
// Each `module.Name` in `sig` whose module is an import binding, as
// (`Name`, spelling): the whole path for a module binding, else `module`.
fn qualifiers<'a>(sig: &'a str, bindings: &imports::Bindings<'_>) -> Vec<(&'a str, &'a str)> {
    if bindings.is_empty() || !(sig.contains('.') || sig.contains("::")) {
        return Vec::new();
    }
    re!(r"(?-u:\b)([A-Za-z_][A-Za-z0-9_]*)((?:[ \n\t\r\x0c]*(?:\.|::)[ \n\t\r\x0c]*[A-Za-z_][A-Za-z0-9_]*)+)")
        .captures_iter(sig)
        .filter_map(|caps| {
            let module = caps.get(1)?.as_str();
            let binding = bindings.get(module)?;
            let name = caps.get(2)?.as_str().rsplit(['.', ':']).next().unwrap_or_default().trim();
            let spelling = if binding.module {
                caps.get(0)?.as_str()
            } else {
                module
            };
            Some((name, spelling))
        })
        .collect()
}
fn qualified<'a, 'b>(
    sig: &'a str,
    bindings: &'b imports::Bindings<'_>,
) -> HashMap<&'a str, Vec<&'a str>> {
    let mut result = HashMap::<_, Vec<_>>::new();
    for (name, spelling) in qualifiers(sig, bindings) {
        let bare = sig.match_indices(name).any(|(i, _)| {
            let prev = sig.as_bytes().get(i.wrapping_sub(1));
            !name_before(sig, i, false)
                && !prev.is_some_and(|c| matches!(*c, b'.' | b':'))
                && !name_at(sig, i + name.len(), false)
        });
        if !bare {
            result.entry(name).or_default().push(spelling);
        }
    }
    result
}
// Whether `text` names `name` as a member of something, `x.name` or
// `x::name`, such as a class in a same-file namespace, or the C++
// root-qualified `::name`. Such a path is never the bare type parameter.
fn member(text: &str, name: &str, cpp: bool) -> bool {
    text.match_indices(name).any(|(i, _)| {
        let before = text[..i].trim_end();
        // A TypeScript spread `...name` has no qualifier, and a Rust 2018
        // `::name` is an external crate, but a C++ leading `::` is the global
        // namespace.
        let qualifier = before
            .strip_suffix('.')
            .or_else(|| before.strip_suffix("::"))
            .map(str::trim_end);
        let qualified = qualifier
            .is_some_and(|q| name_before(q, q.len(), true) || (cpp && before.ends_with("::")));
        !name_before(text, i, true) && !name_at(text, i + name.len(), true) && qualified
    })
}
// A single signature can use several different types with the same leaf.
// Keep each qualified spelling until its own relation pass.
fn references(text: &str, types: bool, dotted: bool, php: bool) -> BTreeSet<&str> {
    if php {
        return text
            .split(|c: char| !(resolver::name_char(c) || matches!(c, '$' | '\\')))
            .filter(|path| {
                !path.is_empty()
                    && (!types || likely_type(path.rsplit('\\').next().unwrap_or_default()))
            })
            .collect();
    }
    if !dotted || !(text.contains('.') || text.contains("::")) {
        return names(text, types);
    }
    re!(r"(?:global::)?[A-Za-z_][A-Za-z_0-9]*(?:\s*\.\s*[A-Za-z_][A-Za-z_0-9]*)*")
        .find_iter(text)
        .map(|m| m.as_str())
        .filter(|path| {
            !types || likely_type(path.rsplit(['.', ':']).next().unwrap_or_default().trim())
        })
        .collect()
}

// How a Zig signature spells `name` among the types its syntax tree names
// for the declaration `s`, in the part of the signature `kind` reads: as a
// bare name, as a member of a path the lookup knows (`found`), or where what
// it names is unknown (`unknown`): a member of a path from a value (`T.Inner`
// for a parameter `T`) or a call (`Gen(u8).Inner`), past a walk limit, or a
// spelling the tree does not read as a type. A member of a path outside the
// repository, such as `std.mem.Allocator`, or of a path that names nothing
// in the workspace, gives nothing. `None` when the tree did not read the
// signature.
struct ZigTypes<'a> {
    found: Vec<(&'a Symbol, &'static str)>,
    bare: bool,
    unknown: bool,
}

/// The languages that share a runtime and call each other's code by name
/// alone; a test of one may test code of another.
fn family(language: &str) -> &str {
    // Aliases without their own extractor still participate in test lookup.
    match language {
        "CUDA" => "C",
        "TSX" | "JSX" => "JavaScript",
        other => policy::rules(other).runtime.unwrap_or(other),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn select<'a>(
    s: &Symbol,
    file: &File,
    modules: &modules::Modules<'a>,
    name: &str,
    all: &ByName<'a>,
    bindings: &imports::Bindings<'_>,
    annotation: Option<&crate::syntax::python_scopes::Annotation>,
    qualified: Option<&[&str]>,
    test: bool,
    accept: fn(&Symbol) -> bool,
    scoped: bool,
) -> Option<(&'a Symbol, &'static str)> {
    use crate::syntax::python_scopes::Annotation;
    let type_imports = &modules.type_imports;
    let lookup = if test {
        name
    } else if let Some(annotation) = annotation {
        match annotation {
            Annotation::Imported { member, .. } => member.rsplit('.').next().unwrap_or_default(),
            Annotation::Local(line) => {
                let to = all.get(name)?.iter().copied().find(|ty| {
                    is_type(ty) && ty.file_path == s.file_path && ty.relation_start() == *line
                })?;
                return Some((to, "exact"));
            }
            Annotation::Blocked => return None,
        }
    } else if file.language == "PHP" {
        type_imports.lookup_name(file, Some(s), qualified.map_or(name, |q| q[0]))
    } else {
        type_imports.lookup_name(file, Some(s), name)
    };
    let choices = match all.get(lookup) {
        Some(choices) => choices.as_slice(),
        None if !test && matches!(annotation, Some(Annotation::Imported { .. })) => &[],
        None => return None,
    };
    let mut candidates = choices.iter().copied().filter(|to| {
        if test {
            // A name links a test only to code of its own language family,
            // to native C, C++ or CUDA code, which a harness of any language
            // can exercise through an extension or a binary, or to code its
            // file imports under that name.
            subject(&to.name).is_none()
                && to.id != s.id
                && (family(&to.language) == family(&s.language)
                    || matches!(to.language.as_str(), "C" | "C++" | "CUDA")
                    || bindings
                        .get(name)
                        .is_some_and(|b| b.matches(&s.file_path, &to.file_path)))
        } else {
            accept(to) && compatible(s, to) && to.id != s.id
        }
    });
    if !test {
        let spelling = qualified.map_or(name, |q| q[0]);
        let choice = if let Some(Annotation::Imported { module, member }) = annotation {
            type_imports.python_type(modules, file, s, module, member, candidates.clone())
        } else if file.language == "Zig" && !scoped {
            // A Zig spelling whose meaning is unknown, such as `T.Inner` for
            // a parameter `T`: the general rules decide.
            type_imports::Choice::Unconstrained
        } else {
            type_imports.choose(
                file,
                Some(s),
                spelling,
                bindings.get(spelling.split('.').next().unwrap_or_default()),
                candidates.clone(),
            )
        };
        match choice {
            type_imports::Choice::Bound(to)
                if file.language == "C++"
                    && to.file_path == file.path
                    && (to.qualified_name == name
                        || to.kind == "type"
                            && to.qualified_name == spelling.trim_start_matches('.')) =>
            {
                return Some((to, "exact"))
            }
            type_imports::Choice::Bound(to) if file.language == "Scala" => {
                let resolution = if to.file_path == file.path {
                    "exact"
                } else if type_imports.namespace(&file.path, s.source_start_byte)
                    == type_imports.namespace(&to.file_path, to.source_start_byte)
                {
                    "package"
                } else {
                    "import_resolved"
                };
                return Some((to, resolution));
            }
            // Zig binds a type by lexical scope within the file, never through an import.
            type_imports::Choice::Bound(to) if file.language == "Zig" => {
                return Some((to, "exact"))
            }
            type_imports::Choice::Bound(to) => return Some((to, "import_resolved")),
            type_imports::Choice::Blocked => return None,
            type_imports::Choice::Unconstrained => {}
        }
    }
    let imported = |module: &str, to: &Symbol| {
        bindings
            .get(module)
            .is_some_and(|b| b.matches(&s.file_path, &to.file_path))
    };
    if let Some(modules) = qualified {
        return candidates
            .find(|to| modules.iter().any(|m| imported(m, to)))
            .map(|x| (x, "import_resolved"));
    }
    // Scan a collision bucket once. The first local match wins, then
    // the first imported match, then a unique global or directory match.
    let first = candidates.next()?;
    if first.file_path == s.file_path {
        return Some((first, "exact"));
    }
    let binding = bindings.get(name);
    let is_import = |to: &Symbol| binding.is_some_and(|b| b.matches(&s.file_path, &to.file_path));
    let Some(second) = candidates.next() else {
        return Some((
            first,
            if is_import(first) {
                "import_resolved"
            } else {
                "name_only"
            },
        ));
    };
    let dir = directory(&s.file_path);
    let mut imported = None;
    let mut sibling = None;
    let mut ambiguous = false;
    for to in [first, second].into_iter().chain(candidates) {
        if to.file_path == s.file_path {
            return Some((to, "exact"));
        }
        if imported.is_none() && is_import(to) {
            imported = Some(to);
        }
        if imported.is_none() && !ambiguous && directory(&to.file_path) == dir {
            ambiguous = sibling.replace(to).is_some();
        }
    }
    imported
        .map(|to| (to, "import_resolved"))
        .or_else(|| sibling.filter(|_| !ambiguous).map(|to| (to, "package")))
}
// Type parameter scopes of one file, computed on first use. A missing
// candidate set means any name may be bound.
pub(super) enum Generics<'a> {
    Unknown,
    Absent,
    Candidates(Option<HashSet<&'a [u8]>>),
    Parsed(
        Option<HashSet<&'a [u8]>>,
        std::borrow::Cow<'a, [generics::Scope]>,
    ),
}

// A name the symbol's own declaration, or one enclosing it, binds as a type
// parameter refers to that parameter, never to a repository type.
pub(super) fn type_parameter<'a>(
    f: &'a File,
    s: &Symbol,
    text: &str,
    name: &str,
    assigned: bool,
    state: &mut Generics<'a>,
) -> bool {
    if s.language != f.language {
        return false;
    }
    let Some(scopes) = parsed_scopes(f, name, state) else {
        return false;
    };
    // A Kotlin name is also a type parameter where a declaration whose
    // syntax node contains the use binds it, as the tree reader reads it
    // whatever the layout.
    let kotlin = (f.language == "Kotlin")
        .then(|| crate::syntax::kotlin_members::shared(f))
        .flatten()
        .map(|facts| facts.members.as_slice());
    let binds = |at: generics::At| {
        generics::binds(scopes, at, name, assigned)
            || matches!((kotlin, at), (Some(members), generics::At::Byte(b))
                if crate::syntax::kotlin_members::type_parameters_at(members, b).contains_key(name))
    };
    // Each bare use of the name in `text` is a parameter only inside a scope
    // that binds it: in `func (b Box[Box])` the receiver's base type, and in
    // `const f: (x: T) => T = <T>(x: T) => x` the annotation, name the real
    // type. Qualified uses are left to the caller.
    if let Some(uses) = source_uses(f, s, text, name) {
        if !uses.is_empty() {
            return uses.into_iter().all(|b| binds(generics::At::Byte(b)));
        }
    }
    binds(declared_at(f, s))
}

// Where `s` is declared: its name within its source range, else its row.
fn declared_at(f: &File, s: &Symbol) -> generics::At {
    let (start, end) = (s.source_start_byte, s.source_end_byte);
    if start < end && end <= f.content.len() {
        let short = s.name.as_bytes();
        let offset = f.content[start..end]
            .windows(short.len().max(1))
            .position(|w| w == short);
        generics::At::Byte(start + offset.unwrap_or(0))
    } else {
        generics::At::Row(s.name_line.max(s.start_line).saturating_sub(1))
    }
}

// The parsed type-parameter scopes of `f`, when
// `name` may be a type parameter there.
fn parsed_scopes<'s, 'a>(
    f: &'a File,
    name: &str,
    state: &'s mut Generics<'a>,
) -> Option<&'s [generics::Scope]> {
    if matches!(state, Generics::Unknown) {
        *state = match generics::supported(&f.language)
            .then(|| generics::candidates(&f.language, &f.content))
            .flatten()
        {
            Some(names) => Generics::Candidates((!names.is_empty()).then_some(names)),
            None => Generics::Absent,
        };
    }
    let candidate =
        |names: &Option<HashSet<&[u8]>>| names.as_ref().is_none_or(|n| n.contains(name.as_bytes()));
    match state {
        Generics::Candidates(names) if candidate(names) => {
            let scan = || generics::scopes(&f.path, &f.language, &f.content);
            let scopes = if let Some(facts) = &f.facts {
                std::borrow::Cow::Borrowed(crate::model::file_facts(&facts.scopes, scan))
            } else {
                std::borrow::Cow::Owned(scan().unwrap_or_default())
            };
            *state = Generics::Parsed(names.take(), scopes);
        }
        Generics::Parsed(names, _) if candidate(names) => {}
        _ => return None,
    }
    match state {
        Generics::Parsed(_, scopes) => Some(scopes),
        _ => None,
    }
}

// Whether `name` at byte `at` of `f` is a type parameter in scope there.
pub(super) fn parameter_at<'a>(
    f: &'a File,
    at: usize,
    name: &str,
    state: &mut Generics<'a>,
) -> bool {
    parsed_scopes(f, name, state)
        .is_some_and(|scopes| generics::binds(scopes, generics::At::Byte(at), name, true))
}

// The source bytes of the bare uses of `name` in `text`, a slice of the
// symbol's signature, found by aligning the signature with the declaration's
// source while skipping whitespace on either side. None when `text` is not
// part of the signature or the two do not align, as when a comment sits in
// the declaration.
fn source_uses(f: &File, s: &Symbol, text: &str, name: &str) -> Option<Vec<usize>> {
    let sig = s.signature.as_bytes();
    let offset = (text.as_ptr() as usize).checked_sub(sig.as_ptr() as usize)?;
    if offset + text.len() > sig.len() || name.is_empty() {
        return None;
    }
    let (start, end) = (s.source_start_byte, s.source_end_byte);
    let src = f.content.get(start..end)?;
    let head = sig.iter().position(|b| !b.is_ascii_whitespace())?;
    let first = &sig[head..];
    let first = &first[..first
        .iter()
        .position(u8::is_ascii_whitespace)
        .unwrap_or(first.len())];
    let mut j = src.windows(first.len()).position(|w| w == first)?;
    let mut at = vec![usize::MAX; sig.len()];
    let mut i = head;
    while i < sig.len() {
        if j < src.len() && sig[i] == src[j] {
            at[i] = start + j;
            i += 1;
            j += 1;
        } else if sig[i].is_ascii_whitespace() {
            i += 1;
        } else if j < src.len() && src[j].is_ascii_whitespace() {
            j += 1;
        } else {
            return None;
        }
    }
    Some(
        text.match_indices(name)
            .filter(|(i, _)| {
                let before = text[..*i].trim_end();
                !name_before(text, *i, true)
                    && !name_at(text, i + name.len(), true)
                    && !before.ends_with('.')
                    && !before.ends_with("::")
                    && !before.ends_with('\\')
            })
            .map(|(i, _)| at[offset + i])
            .collect(),
    )
}

// Eligible ordinals in source order. Two bits per declaration keep a large
// file cheap to revisit without keeping references into its symbol vector.
#[derive(Debug, Default)]
pub(crate) struct Jobs {
    declarations: u64,
    tests: u64,
}

fn declaration(s: &Symbol) -> bool {
    matches!(s.kind.as_str(), "function" | "method")
        || s.kind == "component" && s.signature_types.is_some()
}

const WIDTH: usize = u64::BITS as usize;

pub(crate) fn prepare(file: &mut File) {
    if file.symbols.len() < WIDTH || matches!(file.language.as_str(), "Pascal" | "Blood") {
        return;
    }
    // Python field declarations leave the symbol vector during binding.
    // Its remaining ordinals differ, so scan those declarations directly.
    if file.language == "Python" && file.symbols.iter().any(|s| s.kind == "field") {
        return;
    }
    file.signature_jobs = Some(
        file.symbols
            .chunks(WIDTH)
            .map(|chunk| {
                let mut jobs = Jobs::default();
                for (i, s) in chunk.iter().enumerate() {
                    if declaration(s) {
                        jobs.declarations |= 1 << i;
                        if s.kind != "component" && subject(&s.name).is_some() {
                            jobs.tests |= 1 << i;
                        }
                    }
                }
                jobs
            })
            .collect(),
    );
}

fn has_declarations(file: &File) -> bool {
    match &file.signature_jobs {
        Some(jobs) => jobs.iter().any(|j| j.declarations != 0),
        None => file.symbols.iter().any(declaration),
    }
}

fn work(file: &File, pass: usize) -> impl Iterator<Item = &Symbol> {
    let projected = file.signature_jobs.iter().flat_map(move |jobs| {
        jobs.iter()
            .zip(file.symbols.chunks(WIDTH))
            .flat_map(move |(j, chunk)| {
                let mut mask = if pass == 2 { j.tests } else { j.declarations };
                std::iter::from_fn(move || {
                    if mask == 0 {
                        return None;
                    }
                    let bit = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    Some(&chunk[bit])
                })
            })
    });
    let scan = if file.signature_jobs.is_none() {
        file.symbols.as_slice()
    } else {
        &[]
    };
    projected
        .chain(scan.iter().filter(|s| declaration(s)))
        .filter(move |s| {
            (pass == 1 || s.kind != "component") && (pass == 2 || !s.signature.is_empty())
        })
}

// Returns the files whose scope parse ran out of time.
pub(crate) fn resolve_with_sites<'a>(
    inv: &'a Inventory,
    mut modules: modules::Modules<'a>,
    emit: &mut dyn FnMut(Relation),
    site_sink: Option<&scip::Sink<'_>>,
) -> Vec<Diagnostic> {
    let mut files: Vec<_> = inv
        .files
        .iter()
        // Pascal and Blood use language-specific resolvers. The generic signature
        // pass guesses return types before the name and ignores unit/package scope.
        .filter(|f| !matches!(f.language.as_str(), "Pascal" | "Blood"))
        .filter(|f| has_declarations(f))
        .collect();
    files.sort_unstable_by_key(|f| &f.path);
    let apex_types = apex::Types::new(inv);
    let collect = |modules: &modules::Modules<'a>, workers| {
        ordered::collect(files.len(), workers, |i| {
            let f = files[i];
            if crate::incremental::reused(f) {
                return Default::default();
            }
            let text = String::from_utf8_lossy(&f.content);
            // Only the binding table is consumed here. Repeating the import
            // emission pass would resolve paths and build rows just to discard them.
            let mut bindings = imports::declarations(f, &text, modules, true).0;
            // Even one module-level import may be shadowed before a later
            // annotation. Only walk files whose signatures mention a binding.
            let annotations = if f.language == "Python"
                && !bindings.is_empty()
                && f.symbols.iter().any(|s| {
                    matches!(s.kind.as_str(), "function" | "method")
                        && (s.signature.contains(':') || s.signature.contains("->"))
                        && s.signature
                            .split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|word| bindings.contains_key(word))
                }) {
                crate::syntax::python_scopes::annotations(&text, f, |name| {
                    bindings.contains_key(name)
                })
            } else {
                Default::default()
            };
            if f.language == "Python" {
                bindings.retain(|_, binding| binding.python_top_level);
            }
            (bindings, annotations)
        })
    };
    // Each file's import bindings need the module graph but not the global
    // symbol index. Build both concurrently within the existing worker cap.
    // OCaml resolves qualified paths against that index before the file pass.
    let ocaml = files.iter().any(|file| file.language == "OCaml");
    let build = |modules: &modules::Modules<'a>| {
        index(inv.files.iter().flat_map(|f| modules.workspace_symbols(f)))
    };
    let (all, imports) = if !ocaml && inv.workers > 1 && files.len() / 2 >= inv.workers {
        let mut all = ByName::default();
        let imports = std::thread::scope(|scope| {
            scope.spawn(|| all = build(&modules));
            collect(&modules, inv.workers - 1)
        });
        (all, imports)
    } else {
        let all = build(&modules);
        if ocaml {
            modules.ocaml_types = ocaml::qualified_types(inv, &all);
        }
        (all, collect(&modules, inv.workers))
    };
    let no_bindings = imports::Bindings::default();
    let mut scopes: Vec<Generics> = files.iter().map(|_| Generics::Unknown).collect();
    // The two type passes share one syntax walk per TypeScript source.
    // Only a TypeScript caller can access either table. When present, keep
    // the original file ordinals for import lookup and timeout reporting.
    let mut typescript = Vec::new();
    let mut exports = Vec::new();
    if files.iter().any(|f| f.language == "TypeScript") {
        typescript.resize_with(files.len(), std::sync::OnceLock::new);
        exports.resize_with(inv.files.len(), std::sync::OnceLock::new);
    }
    for pass in 0..3 {
        let resolve_file = |i: usize,
                            scopes: &mut Generics<'a>,
                            emit: &mut dyn FnMut(Relation),
                            site_sink: Option<&scip::Sink<'_>>| {
            let f = files[i];
            let mut rows = crate::incremental::rows(f, pass + 1);
            if crate::incremental::replay(f, &mut rows, emit) {
                return;
            }
            let emit = &mut |r| crate::incremental::capture(&mut rows, emit, r);
            let rules = policy::rules(&f.language);
            let (bindings, annotations) = &imports[i];
            // VB annotations require the .NET resolver's compiled namespaces.
            // Keep the independent TESTS convention pass.
            if pass != 2 && f.language == "Visual Basic .NET" {
                return;
            }
            for s in work(f, pass) {
                let test = pass == 2;
                let ts = !test && f.language == "TypeScript";
                let mut positions = BTreeSet::new();
                if ts {
                    let Some(uses) = typescript[i].get_or_init(|| {
                        typescript_types::collect(
                            f,
                            inv.scope_timeout.as_ref().map(|(micros, _)| *micros),
                        )
                    }) else {
                        continue;
                    };
                    let Some(sites) = uses.get(&(s.source_start_byte, s.source_end_byte)) else {
                        continue;
                    };
                    for site in sites {
                        let spelling = site.spelling(&f.content);
                        let role = match (pass, site.position) {
                            (0, Position::Body) => Position::Body,
                            (0, _) => Position::Other,
                            (_, Position::Body | Position::Other) => continue,
                            _ => site.position,
                        };
                        positions.insert((role, spelling, site.target.as_ref()));
                    }
                }
                let apex = !test && s.language == "Apex";
                // Nested types in different positions can share a leaf.
                // Keep their spelling through each parameter and return pass.
                let cpp = if !test && f.language == "C++" {
                    crate::syntax::namespaces::sites(f)
                        .and_then(|sites| sites.signatures.get(&s.source_start_byte))
                        .filter(|types| types.iter().any(|(_, path)| path.contains('.')))
                } else {
                    None
                };
                let nested = cpp.is_some()
                    || !test
                        && rules.nested
                        && (s.signature.contains('.') || s.signature.contains("::"));
                let imports = annotations.get(&s.id);
                let dotted = ts
                    || nested
                    || !test && imports.is_some_and(|m| m.keys().any(|k| k.contains('.')));
                let php = !test && rules.namespace_separator && s.signature.contains('\\');
                let q = if test || apex || dotted || php {
                    HashMap::new()
                } else {
                    qualified(&s.signature, bindings)
                };
                const BODY_TYPE: &str = "type referenced in body";
                let mut seen = HashSet::new();
                let mut visit_at =
                    |text: &str,
                     raw: &str,
                     kind: &'static str,
                     reason: &str,
                     resolved: Option<(&'a Symbol, &'static str)>| {
                        let compact;
                        let spelling = if dotted && raw.contains(char::is_whitespace) {
                            compact = raw.split_whitespace().collect::<String>();
                            compact.as_str()
                        } else {
                            raw
                        };
                        let name = if let Some((to, _)) = resolved {
                            to.name.as_str()
                        } else if php {
                            spelling.rsplit('\\').next().unwrap_or_default()
                        } else if dotted {
                            spelling.rsplit(['.', ':']).next().unwrap_or_default()
                        } else {
                            raw
                        };
                        // Match the compact spelling first. An explicit import can
                        // override the common-name filter (e.g. lib . Result).
                        let annotation = imports.and_then(|m| m.get(spelling));
                        if pass == 1
                            && imports.is_some()
                            && annotation.is_none()
                            && !likely_type(name)
                        {
                            return;
                        }
                        // Untracked Python paths still use leaf lookup. An import
                        // of bare Inner must not capture Outer.Inner.
                        let untracked =
                            dotted && !ts && !nested && name != spelling && annotation.is_none();
                        // A qualified TypeScript name needs a matching namespace
                        // declaration or import. Its leaf alone proves nothing.
                        if ts
                            && resolved.is_none()
                            && name != spelling
                            && !bindings
                                .contains_key(spelling.split('.').next().unwrap_or_default())
                        {
                            return;
                        }
                        let mut qualified = if (dotted || php) && name != spelling && !untracked {
                            Some(std::slice::from_ref(&spelling))
                        } else {
                            q.get(name).map(Vec::as_slice)
                        };
                        // A bare name a declaration binds is the type parameter, but
                        // `module.Name` beside it still names the imported type.
                        // A Python binding the scope walker found, such as a
                        // function-local import, decides before an enclosing
                        // TypeVar assignment but not before a PEP 695 parameter.
                        let bound: Vec<_>;
                        if !test
                            && !apex
                            && !ts
                            && name == spelling
                            && type_parameter(f, s, text, name, annotation.is_none(), scopes)
                        {
                            bound = qualifiers(text, bindings)
                                .into_iter()
                                .filter(|(n, _)| *n == name)
                                .map(|(_, m)| m)
                                .collect();
                            if !bound.is_empty() {
                                qualified = Some(&bound);
                            } else if !member(text, name, s.language == "C++") {
                                return;
                            }
                        }
                        let target = if apex {
                            let owner = s.qualified_name.rsplit_once('.').map_or("", |p| p.0);
                            apex_types.find(owner, name).map(|to| {
                                (
                                    to,
                                    if to.file_path == s.file_path {
                                        "exact"
                                    } else {
                                        "package"
                                    },
                                )
                            })
                        } else {
                            None
                        };
                        let pick = |scoped| {
                            select(
                                s,
                                f,
                                &modules,
                                name,
                                &all,
                                if untracked { &no_bindings } else { bindings },
                                annotation,
                                qualified,
                                test,
                                is_type,
                                scoped,
                            )
                        };
                        // Most lookups have at most one answer. Only a Zig
                        // path can supply an ordered set of additional matches.
                        let mut additional = Vec::new();
                        let single = if resolved.is_some() {
                            resolved
                        } else if apex {
                            target
                        } else if f.language == "Zig" {
                            // Each spelling of the name in a Zig signature, from
                            // its syntax tree: a bare name by scope, a member of a
                            // path by what the path names, and an unknown one, a
                            // test name or a signature the tree did not read by
                            // the general rules.
                            let zig = (!test)
                                .then(|| zig_types(&modules.type_imports, &all, f, s, name, kind))
                                .flatten();
                            match zig {
                                Some(zig) => {
                                    additional = zig.found;
                                    if zig.bare {
                                        additional.extend(pick(true));
                                    }
                                    if zig.unknown {
                                        additional.extend(pick(false));
                                    }
                                    None
                                }
                                None => pick(false),
                            }
                        } else {
                            pick(true)
                        };
                        for (to, res) in single.into_iter().chain(additional) {
                            if res == "name_only"
                                && modules.type_imports.java_annotation_string(s, name)
                            {
                                continue;
                            }
                            // A built-in constructor such as new URL() must not bind
                            // to a same-named export in an unrelated module.
                            if reason == BODY_TYPE && !matches!(res, "exact" | "import_resolved") {
                                continue;
                            }
                            // Both Item and B.Item can denote the same target.
                            if (apex || dotted || php || f.language == "Zig")
                                && !seen.insert((kind, to.id.as_str()))
                            {
                                continue;
                            }
                            let confidence = if test {
                                0.8
                            } else if matches!(res, "exact" | "import_resolved") {
                                0.85
                            } else {
                                0.75
                            };
                            let scope = if !test && res == "exact" {
                                "file"
                            } else {
                                "module"
                            };
                            let mut r = resolved_call(s, to, confidence, reason, scope, res);
                            r.kind = kind.into();
                            if let Some(sink) = site_sink {
                                scip::declared_type(f, s, to, &r, sink, |alias| match alias {
                                    _ if f.language != "Go" => {
                                        spelling == to.name && qualified.is_none()
                                    }
                                    Some(module) => bindings
                                        .get(module)
                                        .is_some_and(|b| b.matches(&s.file_path, &to.file_path)),
                                    None => directory(&f.path) == directory(&to.file_path),
                                });
                            }
                            r.evidence.push(Evidence::symbol(
                                if test {
                                    "test_name"
                                } else if reason == BODY_TYPE {
                                    "body"
                                } else {
                                    "signature"
                                },
                                s,
                                name,
                            ));
                            emit(r)
                        }
                    };
                if ts {
                    for (position, spelling, target) in positions {
                        let resolved = if let Some(target) = target {
                            let Some(to) =
                                typescript_target(target, f, s, inv, &modules, &all, &exports)
                            else {
                                continue;
                            };
                            Some(to)
                        } else {
                            None
                        };
                        let (kind, reason) = match position {
                            Position::Parameter => {
                                ("PARAM_TYPE", "parameter type referenced in signature")
                            }
                            Position::Result => {
                                ("RETURNS_TYPE", "return type referenced in signature")
                            }
                            Position::Other => ("USES_TYPE", "type referenced in signature"),
                            Position::Body => ("USES_TYPE", BODY_TYPE),
                        };
                        visit_at(spelling, spelling, kind, reason, resolved);
                    }
                    continue;
                }
                let mut visit = |text: &str, raw: &str, kind: &'static str, reason: &str| {
                    visit_at(text, raw, kind, reason, None)
                };
                if apex {
                    // Preserve dotted names inside nested generics. Parameter
                    // names, method names and annotation text are not types.
                    let (params, ret) = parts(s);
                    for (text, kind, reason) in [
                        (
                            params,
                            "PARAM_TYPE",
                            "parameter type referenced in signature",
                        ),
                        (ret, "RETURNS_TYPE", "return type referenced in signature"),
                    ] {
                        for ident in re!(r"[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*").find_iter(text) {
                            if pass == 0 {
                                visit(
                                    text,
                                    ident.as_str(),
                                    "USES_TYPE",
                                    "type referenced in signature",
                                )
                            } else {
                                visit(text, ident.as_str(), kind, reason)
                            }
                        }
                    }
                    continue;
                }
                if !test && f.language == "OCaml" {
                    // An OCaml signature may include the complete right-hand side.
                    // Only the grammar can separate patterns and expressions from
                    // the names of types, even inside a single pair of parentheses.
                    if let Some(types) = crate::syntax::ocaml_modules::type_sites(f)
                        .and_then(|sites| sites.get(&s.source_start_byte))
                    {
                        for ((name, _), role) in types.iter().filter(|((_, at), _)| at.is_none()) {
                            if pass == 0 {
                                visit(name, name, "USES_TYPE", "type referenced in binding");
                            } else {
                                if role.parameter {
                                    visit(
                                        name,
                                        name,
                                        "PARAM_TYPE",
                                        "parameter type referenced in signature",
                                    );
                                }
                                if role.result {
                                    visit(
                                        name,
                                        name,
                                        "RETURNS_TYPE",
                                        "return type referenced in signature",
                                    );
                                }
                            }
                        }
                        // Resolve every qualified occurrence in its own scope before
                        // merging repeated relations to the same declaration.
                        let Some(targets) = modules.ocaml_types.get(f.path.as_str()) else {
                            continue;
                        };
                        for ((name, at), role) in types {
                            let Some(&to) = at.and_then(|at| targets.get(&at)) else {
                                continue;
                            };
                            let (kind, reason) = if pass == 0 {
                                ("USES_TYPE", "type referenced in binding")
                            } else if role.parameter {
                                ("PARAM_TYPE", "parameter type referenced in signature")
                            } else if role.result {
                                ("RETURNS_TYPE", "return type referenced in signature")
                            } else {
                                continue;
                            };
                            if !seen.insert((kind, to.id.as_str())) {
                                continue;
                            }
                            let (scope, resolution) = if to.file_path == f.path {
                                ("file", "exact")
                            } else {
                                ("module", "import_resolved")
                            };
                            let mut r = resolved_call(s, to, 0.85, reason, scope, resolution);
                            r.kind = kind.into();
                            if let Some(sink) = site_sink {
                                scip::declared_type(f, s, to, &r, sink, |_| false);
                            }
                            r.evidence.push(Evidence::symbol("signature", s, name));
                            emit(r);
                        }
                    }
                    continue;
                }
                // Parsed C++ type paths can differ even for two arguments
                // in the same signature. Do not resolve their individual
                // segments a second time as bare type names.
                let covered = |name: &str| {
                    cpp.is_some_and(|types| {
                        types
                            .iter()
                            .any(|(_, path)| path.split('.').any(|part| part == name))
                    })
                };
                if let Some(types) = cpp {
                    let (params, ret) = parts(s);
                    for (param, path) in types {
                        let (text, kind, reason) = if pass == 0 {
                            (
                                s.signature.as_str(),
                                "USES_TYPE",
                                "type referenced in signature",
                            )
                        } else if *param {
                            (
                                params,
                                "PARAM_TYPE",
                                "parameter type referenced in signature",
                            )
                        } else {
                            (ret, "RETURNS_TYPE", "return type referenced in signature")
                        };
                        if let Some((owner, _)) = type_imports::cpp::alias_owner(f, path) {
                            visit(text, &owner.qualified_name, kind, reason);
                        }
                        visit(text, path, kind, reason);
                    }
                }
                match pass {
                    0 => {
                        let text = kotlin_parameter_names_masked(s);
                        for n in references(&text, false, dotted, php) {
                            if n != s.name && !covered(n) {
                                visit(&text, n, "USES_TYPE", "type referenced in signature")
                            }
                        }
                    }
                    1 => {
                        let (params, ret) = parts(s);
                        // Without parsed types the list still holds the names.
                        let masked;
                        let params = if s.language == "Kotlin" && s.signature_types.is_none() {
                            masked = kotlin_names_masked(params);
                            masked.as_str()
                        } else {
                            params
                        };
                        for (text, kind, reason) in [
                            (
                                params,
                                "PARAM_TYPE",
                                "parameter type referenced in signature",
                            ),
                            (ret, "RETURNS_TYPE", "return type referenced in signature"),
                        ] {
                            for n in references(text, imports.is_none(), dotted, php) {
                                if !covered(n) {
                                    visit(text, n, kind, reason);
                                }
                            }
                        }
                    }
                    _ => {
                        if let Some(n) = subject(&s.name) {
                            visit(
                                "",
                                n,
                                "TESTS",
                                "test name maps to the unit under test by convention",
                            )
                        }
                    }
                }
            }
        };
        // Stream measured types directly to the writer, adjacent to the
        // matching relation. Queuing site vectors would multiply the 4096
        // site limit by the queue depth and worker count. Native resolution
        // and the TESTS pass still use the ordered parallel queues.
        if let Some(sink) = site_sink.filter(|_| pass != 2) {
            for (i, state) in scopes.iter_mut().enumerate() {
                resolve_file(i, state, emit, Some(sink));
            }
        } else {
            ordered::resolve(&mut scopes, inv.workers, emit, |i, state, emit| {
                resolve_file(i, state, emit, None)
            });
        }
    }
    // The member pass builds its own indexes. Retain only the failed
    // projections until then, preserving the public diagnostic order.
    drop(imports);
    drop(scopes);
    drop(apex_types);
    let mut deferred = Vec::new();
    for (file, sites) in files.into_iter().zip(typescript) {
        if matches!(sites.into_inner(), Some(None)) {
            deferred.push((file, "TypeScript callable type relations"));
        }
    }
    for (file, paths) in inv.files.iter().zip(exports) {
        if matches!(paths.into_inner(), Some(None)) {
            deferred.push((file, "TypeScript exported type paths"));
        }
    }
    let mut failures = super::members::resolve(inv, &modules, &all, emit);
    failures.extend(deferred.into_iter().map(|(file, context)| {
        super::members::scope_timeout(&file.path, inv.scope_timeout.as_ref(), context)
    }));
    failures
}

// Extension members have a second container, the type they extend.
pub(super) fn extensions(f: &File, global: &ByName<'_>, emit: &mut dyn FnMut(Relation)) {
    let rules = policy::rules(&f.language);
    let Some(receiver) = rules.extension else {
        return;
    };
    let mut scopes = None;
    for s in &f.symbols {
        if !matches!(s.kind.as_str(), "function" | "method" | "property") {
            continue;
        }
        let Some(spelling) = receiver(&s.signature) else {
            continue;
        };
        let name = spelling
            .split('<')
            .next()
            .unwrap_or_default()
            .rsplit('.')
            .next()
            .unwrap_or_default();
        let same = |t: &Symbol| t.name == name && t.language == s.language && is_type(t);
        let (target, res, score) = if let Some(t) = f.symbols.iter().find(|t| same(t)) {
            (t, "exact", 0.9)
        } else if let Some(t) = global
            .get(name)
            .and_then(|v| v.iter().copied().find(|t| same(t)))
        {
            (t, "name_only", 0.8)
        } else {
            continue;
        };
        // `fun <T : Bound> T.f()`, or `fun T.f()` in `class Box<T>`, extends
        // the type parameter, never a repository type of its name.
        if rules.scoped_receiver
            && !spelling.contains('.')
            && kotlin_type_parameter(f, s, name, &mut scopes)
        {
            continue;
        }
        if target.id == s.id || target.id == s.container_id {
            continue;
        }
        let mut r = resolved_call(
            target,
            s,
            score,
            "extension member declared on the receiver type",
            "extension",
            res,
        );
        r.kind = "CONTAINS".into();
        r.evidence
            .push(Evidence::symbol("extension_receiver", s, name));
        emit(r)
    }
}

#[path = "../lang/jvm/signatures.rs"]
mod jvm_signatures;
pub(super) use self::jvm_signatures::kotlin_parameters;
use self::jvm_signatures::{
    kotlin_names_masked, kotlin_parameter_names_masked, kotlin_type_parameter,
};

#[path = "../lang/zig/signatures.rs"]
mod zig_signatures;
use self::zig_signatures::zig_types;

#[path = "../lang/javascript/signatures.rs"]
mod javascript_signatures;
use self::javascript_signatures::typescript_target;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_signature_passes_preserve_order_and_test_subjects() {
        fn run(workers: usize, project: bool) -> Vec<(String, String, String, String)> {
            let mut inv = Inventory {
                full: true,
                workers,
                ..Default::default()
            };
            // Cross two word boundaries and include a short final chunk.
            for path in ["src/d.c", "src/a.c", "lib/b.c", "src/c.c"] {
                let mut file = File {
                    language: "C".into(),
                    path: path.into(),
                    ..Default::default()
                };
                for i in 0..131 {
                    let (kind, name) = match i {
                        0 => ("struct", "Widget"),
                        63 | 64 | 130 => ("function", "TestWidget"),
                        1 | 65 | 127 | 128 => ("function", "make"),
                        _ => ("field", "value"),
                    };
                    file.symbols.push(Symbol {
                        file_path: path.into(),
                        language: "C".into(),
                        id: format!("{path}:{i}"),
                        kind: kind.into(),
                        name: name.into(),
                        signature: "Widget make(Widget input)".into(),
                        ..Default::default()
                    });
                }
                if project {
                    prepare(&mut file);
                }
                inv.files.push(file);
            }
            let mut rows = Vec::new();
            let failures = resolve_with_sites(
                &inv,
                modules::Modules::new(&inv),
                &mut |r| rows.push((r.from_id, r.to_id, r.kind, r.resolution)),
                None,
            );
            assert!(failures.is_empty());
            rows
        }
        let scan = run(1, false);
        for kind in ["USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "TESTS"] {
            assert!(scan.iter().any(|r| r.2 == kind), "{kind}");
        }
        assert_eq!(scan, run(2, true));
        assert!(!likely_type("BoOLeAn"));
        assert!(likely_type("BooleanValue"));
    }
}

#[test]
fn signature_stripes_keep_file_order_and_scope_state() {
    let mut states = [0; 11];
    let counts = [145, 0, 92, 5, 0, 3, 65, 4, 0, 1, 100];
    let mut actual = Vec::new();
    for pass in 0..3 {
        ordered::resolve(
            &mut states,
            4,
            &mut |r| actual.push(r.flow_file),
            |i, state, emit| {
                assert_eq!(*state, pass);
                *state += 1;
                for _ in 0..counts[i] {
                    emit(Relation {
                        flow_file: i + 1,
                        ..Default::default()
                    });
                }
            },
        );
    }
    assert_eq!(states, [3; 11]);
    let expected: Vec<_> = counts
        .iter()
        .enumerate()
        .flat_map(|(i, &count)| std::iter::repeat_n(i + 1, count))
        .collect();
    assert_eq!(actual, expected.repeat(3));
}

#[cfg(test)]
#[path = "../../edges/signature/tests.rs"]
mod regression_tests;

#[cfg(test)]
pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) -> Vec<Diagnostic> {
    resolve_with_sites(inv, modules::Modules::new(inv), emit, None)
}
