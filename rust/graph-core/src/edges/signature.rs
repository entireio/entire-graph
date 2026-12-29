//! The provider visits every USES_TYPE first, then parameter and result types
//! per declaration. TESTS follows both passes and uses broader eligibility.
use super::*;
use crate::syntax::{
    generics,
    typescript_types::{self, Position, Target},
};
use std::collections::BTreeSet;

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
    !matches!(
        n.to_ascii_lowercase().as_str(),
        "any"
            | "bool"
            | "boolean"
            | "byte"
            | "char"
            | "context"
            | "double"
            | "error"
            | "float"
            | "float32"
            | "float64"
            | "int"
            | "int32"
            | "int64"
            | "integer"
            | "long"
            | "map"
            | "number"
            | "object"
            | "promise"
            | "record"
            | "result"
            | "self"
            | "short"
            | "string"
            | "str"
            | "void"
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

// Each Kotlin parameter of a declared parameter list: the offset of its
// name in the list, the name, and the leading name of its declared type.
pub(super) fn kotlin_parameters(list: &str) -> Vec<(usize, &str, &str)> {
    let declaration = re!(
        r"^\s*(?:@[\w.:]+(?:\([^)]*\))?\s*)*(?:(?:vararg|noinline|crossinline|override|open|final|private|protected|internal|public|val|var)\s+)*([A-Za-z_]\w*)\s*:\s*([A-Za-z_][\w.]*)?"
    );
    top_level_items(list)
        .into_iter()
        .filter_map(|(at, item)| {
            let c = declaration.captures(item)?;
            let name = c.get(1).unwrap();
            Some((
                at + name.start(),
                name.as_str(),
                c.get(2).map_or("", |m| m.as_str()),
            ))
        })
        .collect()
}
pub(super) fn parts(s: &Symbol) -> (&str, &str) {
    if let Some(pair) = &s.signature_types {
        return (&pair.0, &pair.1);
    }
    let signature = if s.language == "C++" && s.signature.contains("__launch_bounds__") {
        crate::syntax::dialect::kernels::declarator(&s.file_path, &s.signature)
    } else {
        &s.signature
    };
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
    let result = match s.language.as_str() {
        "Go" | "Rust" => after,
        "JavaScript" | "TypeScript" | "Kotlin" | "PHP" => after
            .strip_prefix(':')
            .unwrap_or("")
            .trim()
            .trim_start_matches('?'),
        _ => before.split_whitespace().rev().nth(1).unwrap_or_default(),
    };
    (&rest[..end], result)
}
// A Kotlin parameter name is a value, even where it spells an object or
// class. Blank it so only the declared types remain type references.
fn kotlin_names_masked(list: &str) -> String {
    let mut text = list.to_owned();
    for (at, name, _) in kotlin_parameters(list) {
        text.replace_range(at..at + name.len(), &" ".repeat(name.len()));
    }
    text
}

fn kotlin_parameter_names_masked(s: &Symbol) -> std::borrow::Cow<'_, str> {
    let params = if s.language == "Kotlin" {
        parameter_list(&s.signature)
    } else {
        ""
    };
    if params.is_empty() {
        return s.signature.as_str().into();
    }
    let base = params.as_ptr() as usize - s.signature.as_ptr() as usize;
    let mut text = s.signature.clone();
    text.replace_range(base..base + params.len(), &kotlin_names_masked(params));
    text.into()
}

pub(super) fn returns(from: &Symbol) -> Vec<String> {
    references(parts(from).1, true, false, from.language == "PHP")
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
    if a == "Objective-C" && b == "Swift" {
        return super::swift_exposure::visible(to);
    }
    let group = |g: &[&str]| g.contains(&a) && g.contains(&b);
    if matches!(a, "C" | "C++") || (a == "Objective-C" && b == "C++") {
        return super::full_c::compatible(a, to);
    }
    (js(a) && js(b))
        || group(&["Bash", "Zsh"])
        || group(&["Java", "Kotlin", "Scala", "Groovy", "Clojure"])
        || group(&["C#", "F#"])
        || group(&["Clojure", "ClojureScript"])
            && (from.file_path.ends_with(".cljc") || to.file_path.ends_with(".cljc"))
        || matches!(
            (a, b),
            ("Swift", "Objective-C" | "C" | "C++")
                | ("Objective-C", "C")
                | ("Objective-C++", "C" | "C++" | "Objective-C" | "Swift")
        )
}
// Each `module.Name` in `sig` whose module is an import binding, as
// (`Name`, spelling): the whole path for a module binding, else `module`.
fn qualifiers<'a>(sig: &'a str, bindings: &imports::Bindings<'_>) -> Vec<(&'a str, &'a str)> {
    let any = !bindings.is_empty() && (sig.contains('.') || sig.contains("::"));
    re!(r"(?-u:\b)([A-Za-z_][A-Za-z0-9_]*)((?:[ \n\t\r\x0c]*(?:\.|::)[ \n\t\r\x0c]*[A-Za-z_][A-Za-z0-9_]*)+)")
        .captures_iter(if any { sig } else { "" })
        .filter_map(|caps| {
            let module = caps.get(1).unwrap().as_str();
            let binding = bindings.get(module)?;
            let name = caps.get(2).unwrap().as_str().rsplit(['.', ':']).next().unwrap().trim();
            let spelling = if binding.module {
                caps.get(0).unwrap().as_str()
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
                !path.is_empty() && (!types || likely_type(path.rsplit('\\').next().unwrap()))
            })
            .collect();
    }
    if !dotted || !(text.contains('.') || text.contains("::")) {
        return names(text, types);
    }
    re!(r"(?:global::)?[A-Za-z_][A-Za-z_0-9]*(?:\s*\.\s*[A-Za-z_][A-Za-z_0-9]*)*")
        .find_iter(text)
        .map(|m| m.as_str())
        .filter(|path| !types || likely_type(path.rsplit(['.', ':']).next().unwrap().trim()))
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

fn zig_types<'a>(
    types: &type_imports::Index<'a>,
    all: &ByName<'a>,
    f: &'a File,
    s: &Symbol,
    name: &str,
    kind: &str,
) -> Option<ZigTypes<'a>> {
    use crate::syntax::zig_paths::{Path, Root};
    use zig_paths::Named;
    let uses = types.zig_signature(s)?;
    let paths = zig_paths::Paths::new(types, all);
    let mut out = ZigTypes {
        found: vec![],
        bare: false,
        unknown: false,
    };
    let mut spelled = false;
    for u in uses.iter().filter(|u| match kind {
        "PARAM_TYPE" => !u.returned,
        "RETURNS_TYPE" => u.returned,
        _ => true,
    }) {
        if matches!(&u.path.root, Root::Name(root) if root == name) {
            spelled = true;
            out.bare = true;
        }
        if u.path.root == Root::Unknown {
            if u.path.members.iter().any(|m| m == name) {
                spelled = true;
                out.unknown = true;
            }
            continue;
        }
        for (k, member) in u.path.members.iter().enumerate() {
            if member != name {
                continue;
            }
            spelled = true;
            let prefix = Path {
                root: u.path.root.clone(),
                members: u.path.members[..=k].to_vec(),
                at: u.path.at,
            };
            match paths.named(f, &prefix) {
                Named::To(to) if is_type(to) && to.id != s.id => {
                    let res = if to.file_path == s.file_path {
                        "exact"
                    } else {
                        "import_resolved"
                    };
                    out.found.push((to, res));
                }
                Named::Unknown => out.unknown = true,
                _ => {}
            }
        }
    }
    out.unknown |= !spelled;
    Some(out)
}

/// The languages that share a runtime and call each other's code by name
/// alone; a test of one may test code of another.
fn family(language: &str) -> &str {
    match language {
        "C" | "C++" | "Objective-C" | "Objective-C++" | "CUDA" => "C",
        "Java" | "Kotlin" | "Scala" | "Groovy" | "Clojure" => "JVM",
        "C#" | "F#" | "Visual Basic .NET" => ".NET",
        "JavaScript" | "TypeScript" | "TSX" | "JSX" | "Vue" | "Svelte" | "Astro" => "JavaScript",
        other => other,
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
            Annotation::Imported { member, .. } => member.rsplit('.').next().unwrap(),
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
                bindings.get(spelling.split('.').next().unwrap()),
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
    if let Some(local) = candidates.clone().find(|to| to.file_path == s.file_path) {
        return Some((local, "exact"));
    }
    if bindings.contains_key(name) {
        if let Some(target) = candidates.clone().find(|to| imported(name, to)) {
            return Some((target, "import_resolved"));
        }
    }
    let mut iter = candidates.clone();
    let first = iter.next()?;
    if iter.next().is_none() {
        return Some((first, "name_only"));
    }
    let mut same = candidates.filter(|to| directory(&s.file_path) == directory(&to.file_path));
    let target = same.next()?;
    same.next().is_none().then_some((target, "package"))
}
// Type parameter scopes of one file, computed on first use. A missing
// candidate set means any name may be bound.
pub(super) enum Generics<'a> {
    Unknown,
    Absent,
    Candidates(Option<HashSet<&'a [u8]>>),
    // The scopes, and for Kotlin the class and function declarations
    // `kotlin_members::read` finds in the file's syntax tree, read on first
    // need.
    Parsed(
        Option<HashSet<&'a [u8]>>,
        Vec<generics::Scope>,
        Option<Option<Vec<crate::syntax::kotlin_members::Member>>>,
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
    let Some((scopes, kotlin)) = parsed_scopes(f, name, state) else {
        return false;
    };
    // A Kotlin name is also a type parameter where a declaration whose
    // syntax node contains the use binds it, as the tree reader reads it
    // whatever the layout.
    let kotlin = (f.language == "Kotlin")
        .then(|| {
            kotlin
                .get_or_insert_with(|| {
                    crate::syntax::kotlin_members::read(&f.path, &f.content).map(|f| f.members)
                })
                .as_deref()
        })
        .flatten();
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

// The parsed type-parameter scopes of `f`, and its Kotlin member cache, when
// `name` may be a type parameter there.
#[allow(clippy::type_complexity)]
fn parsed_scopes<'s, 'a>(
    f: &'a File,
    name: &str,
    state: &'s mut Generics<'a>,
) -> Option<(
    &'s [generics::Scope],
    &'s mut Option<Option<Vec<crate::syntax::kotlin_members::Member>>>,
)> {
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
                crate::model::file_facts(&facts.scopes, scan).to_vec()
            } else {
                scan().unwrap_or_default()
            };
            *state = Generics::Parsed(names.take(), scopes, None);
        }
        Generics::Parsed(names, _, _) if candidate(names) => {}
        _ => return None,
    }
    match state {
        Generics::Parsed(_, scopes, kotlin) => Some((scopes, kotlin)),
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
        .is_some_and(|(scopes, _)| generics::binds(scopes, generics::At::Byte(at), name, true))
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

/// Each worker owns the generic-scope state of a stripe of files. Drain
/// stripes in round-robin order so only the caller ever touches the reducer.
/// Queue a bounded number of relations per worker, even for a large file.
/// None terminates each file, including files that produced no relations.
fn ordered_files<T: Send>(
    states: &mut [T],
    workers: usize,
    emit: &mut dyn FnMut(Relation),
    resolve: impl Fn(usize, &mut T, &mut dyn FnMut(Relation)) + Sync,
) {
    let n = states.len();
    let workers = workers.min(n);
    if workers < 2 {
        for (i, state) in states.iter_mut().enumerate() {
            resolve(i, state, emit);
        }
        return;
    }
    let mut stripes: Vec<Vec<_>> = (0..workers).map(|_| Vec::new()).collect();
    for (i, state) in states.iter_mut().enumerate() {
        stripes[i % workers].push((i, state));
    }
    std::thread::scope(|scope| {
        let mut queues = Vec::new();
        let resolve = &resolve;
        for stripe in stripes {
            let (tx, rx) = std::sync::mpsc::sync_channel(64);
            queues.push(rx);
            scope.spawn(move || {
                for (i, state) in stripe {
                    resolve(i, state, &mut |r| {
                        let _ = tx.send(Some(r));
                    });
                    if tx.send(None).is_err() {
                        return;
                    }
                }
            });
        }
        for queue in queues.iter().cycle().take(n) {
            while let Some(r) = queue.recv().expect("signature worker stopped") {
                emit(r);
            }
        }
    });
}

#[cfg(test)]
pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) -> Vec<Diagnostic> {
    resolve_with_sites(inv, emit, None)
}

// Returns the files whose scope parse ran out of time.
pub(crate) fn resolve_with_sites<'a>(
    inv: &'a Inventory,
    emit: &mut dyn FnMut(Relation),
    site_sink: Option<&scip::Sink<'_>>,
) -> Vec<Diagnostic> {
    let mut files: Vec<_> = inv
        .files
        .iter()
        // Pascal and Blood use language-specific resolvers. The generic signature
        // pass guesses return types before the name and ignores unit/package scope.
        .filter(|f| !matches!(f.language.as_str(), "Pascal" | "Blood"))
        .filter(|f| {
            f.symbols.iter().any(|s| {
                matches!(s.kind.as_str(), "function" | "method")
                    || s.kind == "component" && s.signature_types.is_some()
            })
        })
        .collect();
    files.sort_unstable_by_key(|f| &f.path);
    let apex_types = apex::Types::new(inv);
    let mut modules = modules::Modules::new(inv);
    let all = index(inv.files.iter().flat_map(|f| modules.workspace_symbols(f)));
    // Resolve OCaml module paths once before the parallel passes. Only
    // the immutable targets cross threads, never the mutable scope walker.
    if files.iter().any(|file| file.language == "OCaml") {
        modules.ocaml_types = ocaml::qualified_types(inv, &all);
    }
    let imports: Vec<_> = files
        .iter()
        .map(|f| {
            if crate::incremental::reused(f) {
                return Default::default();
            }
            let text = String::from_utf8_lossy(&f.content);
            let mut bindings = imports::scan(f, &text, &modules, &mut |_| {});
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
                crate::syntax::python_scopes::annotations(&text, &f.symbols, |name| {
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
        .collect();
    let no_bindings = imports::Bindings::default();
    let mut scopes: Vec<Generics> = files.iter().map(|_| Generics::Unknown).collect();
    // The two type passes share one syntax walk, including for cached symbols.
    let typescript: Vec<_> = files.iter().map(|_| std::sync::OnceLock::new()).collect();
    let exports: Vec<_> = inv
        .files
        .iter()
        .map(|_| std::sync::OnceLock::new())
        .collect();
    for pass in 0..3 {
        let resolve_file = |i: usize,
                            scopes: &mut Generics<'a>,
                            emit: &mut dyn FnMut(Relation),
                            site_sink: Option<&scip::Sink<'_>>| {
            let f = files[i];
            let mut pass_rows = crate::incremental::rows(f, pass + 1);
            if crate::incremental::replay(f, &mut pass_rows, emit) {
                return;
            }
            let emit = &mut |r| crate::incremental::capture(&mut pass_rows, emit, r);
            let (bindings, annotations) = &imports[i];
            // VB annotations require the .NET resolver's compiled namespaces.
            // Keep the independent TESTS convention pass.
            if pass != 2 && f.language == "Visual Basic .NET" {
                return;
            }
            for s in &f.symbols {
                if !matches!(s.kind.as_str(), "function" | "method")
                    && !(pass == 1 && s.kind == "component" && s.signature_types.is_some())
                    || pass != 2 && s.signature.is_empty()
                {
                    continue;
                }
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
                        let spelling = site.spelling;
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
                        && matches!(f.language.as_str(), "C#" | "Java" | "Swift" | "Scala")
                        && (s.signature.contains('.') || s.signature.contains("::"));
                let imports = annotations.get(&s.id);
                let dotted = ts
                    || nested
                    || !test && imports.is_some_and(|m| m.keys().any(|k| k.contains('.')));
                let php = !test && f.language == "PHP" && s.signature.contains('\\');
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
                            spelling.rsplit('\\').next().unwrap()
                        } else if dotted {
                            spelling.rsplit(['.', ':']).next().unwrap()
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
                        let targets: Vec<_> = if let Some(target) = resolved {
                            vec![target]
                        } else if apex {
                            target.into_iter().collect()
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
                                Some(zig) => zig
                                    .found
                                    .into_iter()
                                    .chain(zig.bare.then(|| pick(true)).flatten())
                                    .chain(zig.unknown.then(|| pick(false)).flatten())
                                    .collect(),
                                None => pick(false).into_iter().collect(),
                            }
                        } else {
                            pick(true).into_iter().collect()
                        };
                        for (to, res) in targets {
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
            ordered_files(&mut scopes, inv.workers, emit, |i, state, emit| {
                resolve_file(i, state, emit, None)
            });
        }
    }
    let mut failures = super::members::resolve(inv, &modules, &all, emit);
    for (file, sites) in files.iter().zip(typescript) {
        if matches!(sites.into_inner(), Some(None)) {
            failures.push(super::members::scope_timeout(
                &file.path,
                inv.scope_timeout.as_ref(),
                "TypeScript callable type relations",
            ));
        }
    }
    for (file, paths) in inv.files.iter().zip(exports) {
        if matches!(paths.into_inner(), Some(None)) {
            failures.push(super::members::scope_timeout(
                &file.path,
                inv.scope_timeout.as_ref(),
                "TypeScript exported type paths",
            ));
        }
    }
    failures
}

// A source binding determines the target before any short-name lookup.
// A missing member or a shadow must not fall through to another declaration.
fn typescript_target<'a>(
    target: &Target,
    file: &'a File,
    from: &Symbol,
    inv: &'a Inventory,
    modules: &modules::Modules<'a>,
    all: &ByName<'a>,
    exports: &[std::sync::OnceLock<Option<typescript_types::TypePaths>>],
) -> Option<(&'a Symbol, &'static str)> {
    let at = |f: &'a File, start| {
        f.symbols
            .iter()
            .find(|to| to.source_start_byte == start && is_type(to))
    };
    let (module, path, query) = match target {
        Target::Local(start) => return Some((at(file, *start)?, "exact")),
        Target::Import {
            module,
            path,
            query,
        } => (module, path, *query),
    };
    let (module, ..) = modules.resolve(&file.path, module)?;
    // Resolve forwarding and aliases on the exported root, preserving
    // the rest of the path for lookup inside its declaring module.
    let (root, suffix) = path
        .split_once('.')
        .map_or((path.as_str(), None), |(root, tail)| (root, Some(tail)));
    let mut binding = imports::Binding::default();
    let (target, public) = imports::follow_js_member(
        modules,
        module,
        root,
        &mut binding.member,
        &mut binding.resolved,
        &mut binding.js_forwarders,
    );
    let member = binding.member.as_deref().unwrap_or(root);
    if inv.files[target].language == "TypeScript" {
        // A local alias has already been translated to its private name by
        // follow_js_member. Look up the public spelling in the export table.
        let public = public.as_deref().unwrap_or(member);
        let forwarded;
        let path = match suffix {
            Some(tail) if public == "*" => tail,
            Some(tail) if public != root => {
                forwarded = format!("{public}.{tail}");
                &forwarded
            }
            Some(_) => path.as_str(),
            None => public,
        };
        let lookup = |i: usize| {
            let source = &inv.files[i];
            let paths = exports[i]
                .get_or_init(|| {
                    typescript_types::exported_types(
                        source,
                        inv.scope_timeout.as_ref().map(|(micros, _)| *micros),
                    )
                })
                .as_ref()?;
            at(source, paths.resolve(path, query)?)
        };
        if let Some(to) = lookup(target) {
            return Some((to, "import_resolved"));
        }
        // Star exports never forward a default or a private local name.
        if public == "default" {
            return None;
        }
        let mut stars = HashSet::new();
        modules.follow(target, "*", 0, &mut stars);
        let mut matches = stars
            .into_iter()
            .filter_map(|path| modules.index(path))
            .filter(|&i| i != target && inv.files[i].language == "TypeScript")
            .filter_map(lookup);
        let to = matches.next()?;
        return matches.next().is_none().then_some((to, "import_resolved"));
    }
    if query || suffix.is_some() {
        return None;
    }
    modules.follow(target, member, 0, &mut binding.resolved);
    let candidates = all
        .get(member)?
        .iter()
        .copied()
        .filter(|to| is_type(to) && compatible(from, to));
    match modules
        .type_imports
        .choose(file, Some(from), member, Some(&binding), candidates)
    {
        type_imports::Choice::Bound(to) => Some((to, "import_resolved")),
        _ => None,
    }
}

// Whether `name` is a type parameter in scope at the Kotlin declaration `s`,
// read from the file's generic scopes, parsed once per file on first use.
fn kotlin_type_parameter(
    f: &File,
    s: &Symbol,
    name: &str,
    scopes: &mut Option<Vec<generics::Scope>>,
) -> bool {
    let scopes = scopes.get_or_insert_with(|| {
        let scan = || generics::scopes(&f.path, &f.language, &f.content);
        if let Some(facts) = &f.facts {
            crate::model::file_facts(&facts.scopes, scan).to_vec()
        } else {
            scan().unwrap_or_default()
        }
    });
    generics::binds(scopes, declared_at(f, s), name, false)
}

// Extension members have a second container, the type they extend.
pub(super) fn extensions(f: &File, global: &ByName<'_>, emit: &mut dyn FnMut(Relation)) {
    let mut scopes = None;
    for s in &f.symbols {
        if !matches!(s.kind.as_str(), "function" | "method" | "property") {
            continue;
        }
        let pattern = match f.language.as_str() {
            "C#" if s.signature.contains("static") => {
                re!(r"\(\s*this\s+(?:(?:in|ref|out|scoped)\s+)*([A-Za-z_][A-Za-z0-9_.]*)")
            }
            "Kotlin" => re!(
                r"\b(?:fun|val|var)\s+(?:<[^>]*>\s*)?([A-Za-z_][A-Za-z0-9_.]*(?:<[^>]*>)?)\s*\.\s*[A-Za-z_]\w*"
            ),
            _ => continue,
        };
        let Some(c) = pattern.captures(&s.signature) else {
            continue;
        };
        let name = c[1].split('<').next().unwrap().rsplit('.').next().unwrap();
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
        if f.language == "Kotlin"
            && !c[1].contains('.')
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

#[cfg(test)]
mod tests;

#[test]
fn signature_stripes_keep_file_order_and_scope_state() {
    let mut states = [0; 11];
    let counts = [145, 0, 92, 5, 0, 3, 65, 4, 0, 1, 100];
    let mut actual = Vec::new();
    for pass in 0..3 {
        ordered_files(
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
