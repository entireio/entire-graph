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
    let any = !bindings.is_empty() && (sig.contains('.') || sig.contains("::"));
    re!(r"(?-u:\b)([A-Za-z_][A-Za-z0-9_]*)((?:[ \n\t\r\x0c]*(?:\.|::)[ \n\t\r\x0c]*[A-Za-z_][A-Za-z0-9_]*)+)")
        .captures_iter(if any { sig } else { "" })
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
        .filter(|f| {
            f.symbols.iter().any(|s| {
                matches!(s.kind.as_str(), "function" | "method")
                    || s.kind == "component" && s.signature_types.is_some()
            })
        })
        .collect();
    files.sort_unstable_by_key(|f| &f.path);
    let apex_types = apex::Types::new(inv);
    let all = index(inv.files.iter().flat_map(|f| modules.workspace_symbols(f)));
    // Resolve OCaml module paths once before the parallel passes. Only
    // the immutable targets cross threads, never the mutable scope walker.
    if files.iter().any(|file| file.language == "OCaml") {
        modules.ocaml_types = ocaml::qualified_types(inv, &all);
    }
    let imports = ordered::collect(files.len(), inv.workers, |i| {
        let f = files[i];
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
            crate::syntax::python_scopes::annotations(&text, f, |name| bindings.contains_key(name))
        } else {
            Default::default()
        };
        if f.language == "Python" {
            bindings.retain(|_, binding| binding.python_top_level);
        }
        (bindings, annotations)
    });
    // The device table holds types only. Callable names, unresolved spellings
    // and duplicates can be discarded before allocating host name sets.
    #[cfg(metal_gpu)]
    let signatures = crate::next::gpu::bind::Signatures::new(
        &files,
        &all,
        |file| {
            !crate::incremental::reused(file)
                && !matches!(
                    file.language.as_str(),
                    "Visual Basic .NET" | "Apex" | "OCaml" | "Kotlin"
                )
                && modules.type_imports.plain_signatures(file)
        },
        is_type,
        parts,
    );
    let no_bindings = imports::Bindings::default();
    let mut scopes: Vec<Generics> = files.iter().map(|_| Generics::Unknown).collect();
    // The two type passes share one syntax walk, per source view.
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
            for (_ordinal, s) in f.symbols.iter().enumerate() {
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
                            // Imports, scoped annotations and generic shadowing
                            // have precedence over lexical workspace candidates.
                            #[cfg(metal_gpu)]
                            if !test
                                && qualified.is_none()
                                && annotation.is_none()
                                && !bindings.contains_key(name)
                            {
                                let part = if ts || pass == 0 {
                                    0
                                } else if kind == "PARAM_TYPE" {
                                    1
                                } else {
                                    2
                                };
                                if let Some(choice) = signatures
                                    .as_ref()
                                    .and_then(|plan| plan.hits(i, _ordinal, part))
                                    .and_then(|hits| hits.choice(name))
                                {
                                    return choice;
                                }
                            }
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
                let mut visit_part =
                    |text: &str, _part: usize, kind: &'static str, reason: &str| {
                        let types = pass == 1 && imports.is_none();
                        let mut candidate = |n: &str| {
                            if (pass != 0 || n != s.name) && !covered(n) {
                                visit(text, n, kind, reason);
                            }
                        };
                        #[cfg(metal_gpu)]
                        if !dotted && !php {
                            if let Some(hits) = signatures
                                .as_ref()
                                .and_then(|plan| plan.hits(i, _ordinal, _part))
                            {
                                for n in hits.names().filter(|n| !types || likely_type(n)) {
                                    candidate(n);
                                }
                                return;
                            }
                        }
                        for n in references(text, types, dotted, php) {
                            candidate(n);
                        }
                    };
                match pass {
                    0 => {
                        let text = kotlin_parameter_names_masked(s);
                        visit_part(&text, 0, "USES_TYPE", "type referenced in signature");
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
                        visit_part(
                            params,
                            1,
                            "PARAM_TYPE",
                            "parameter type referenced in signature",
                        );
                        visit_part(
                            ret,
                            2,
                            "RETURNS_TYPE",
                            "return type referenced in signature",
                        );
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
    #[cfg(metal_gpu)]
    drop(signatures);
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
