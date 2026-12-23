//! The provider visits every USES_TYPE first, then parameter and result types
//! per declaration. TESTS follows both passes and uses broader eligibility.
use super::*;
use crate::syntax::generics;
use std::collections::BTreeSet;

pub(super) fn names(text: &str, types: bool) -> BTreeSet<&str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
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
pub(super) fn likely_type(n: &str) -> bool {
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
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
pub(super) fn parts(s: &Symbol) -> (&str, &str) {
    if let Some(pair) = &s.signature_types {
        return (&pair.0, &pair.1);
    }
    let Some((before, rest)) = s.signature.split_once('(') else {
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
pub(super) fn returns(from: &Symbol) -> Vec<String> {
    names(parts(from).1, true)
        .into_iter()
        .map(str::to_owned)
        .collect()
}
fn subject(name: &str) -> Option<&str> {
    name.strip_prefix("Test")
        .or_else(|| name.strip_prefix("test"))
        .filter(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_uppercase))
        .or_else(|| name.strip_prefix("test_"))
        .or_else(|| name.strip_suffix("Tests"))
        .or_else(|| name.strip_suffix("Test"))
        .or_else(|| name.strip_suffix("Spec"))
        .filter(|s| !s.is_empty())
}
fn compatible(from: &Symbol, to: &Symbol) -> bool {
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
// (`Name`, `module`).
fn qualifiers<'a>(sig: &'a str, bindings: &imports::Bindings<'_>) -> Vec<(&'a str, &'a str)> {
    let any = !bindings.is_empty() && (sig.contains('.') || sig.contains("::"));
    re!(r"(?-u:\b)([A-Za-z_][A-Za-z0-9_]*)((?:[ \n\t\r\x0c]*(?:\.|::)[ \n\t\r\x0c]*[A-Za-z_][A-Za-z0-9_]*)+)")
        .captures_iter(if any { sig } else { "" })
        .filter_map(|caps| {
            let module = caps.get(1).unwrap().as_str();
            if !bindings.contains_key(module) {
                return None;
            }
            let name = caps.get(2).unwrap().as_str().rsplit(['.', ':']).next().unwrap().trim();
            Some((name, module))
        })
        .collect()
}
fn qualified<'a, 'b>(
    sig: &'a str,
    bindings: &'b imports::Bindings<'_>,
) -> HashMap<&'a str, Vec<&'a str>> {
    let mut result = HashMap::<_, Vec<_>>::new();
    for (name, module) in qualifiers(sig, bindings) {
        let word = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_';
        let bare = sig.match_indices(name).any(|(i, _)| {
            let prev = sig.as_bytes().get(i.wrapping_sub(1));
            !prev.is_some_and(|c| word(c) || matches!(*c, b'.' | b':'))
                && !sig.as_bytes().get(i + name.len()).is_some_and(word)
        });
        if !bare {
            result.entry(name).or_default().push(module)
        }
    }
    result
}
// Whether `text` holds the TypeScript type query `typeof name`.
fn type_query(text: &str, name: &str) -> bool {
    let word = |c: &u8| c.is_ascii_alphanumeric() || matches!(*c, b'_' | b'$');
    let bytes = text.as_bytes();
    text.match_indices("typeof").any(|(i, kw)| {
        let rest = &text[i + kw.len()..];
        let operand = rest.trim_start();
        !bytes.get(i.wrapping_sub(1)).is_some_and(word)
            && operand.len() < rest.len()
            && operand.starts_with(name)
            && !operand.as_bytes().get(name.len()).is_some_and(word)
    })
}
fn select<'a>(
    s: &Symbol,
    name: &str,
    all: &ByName<'a>,
    bindings: &imports::Bindings<'_>,
    qualified: Option<&Vec<&str>>,
    test: bool,
) -> Option<(&'a Symbol, &'static str)> {
    let choices = all.get(name)?;
    let mut candidates = choices.iter().copied().filter(|to| {
        if test {
            subject(&to.name).is_none() && to.id != s.id
        } else {
            is_type(to) && compatible(s, to) && to.id != s.id
        }
    });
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
enum Generics<'a> {
    Unknown,
    Absent,
    Candidates(Option<HashSet<&'a [u8]>>),
    Parsed(Option<HashSet<&'a [u8]>>, Vec<generics::Scope>),
}

// A name the symbol's own declaration, or one enclosing it, binds as a type
// parameter refers to that parameter, never to a repository type.
fn type_parameter<'a>(f: &'a File, s: &Symbol, name: &str, state: &mut Generics<'a>) -> bool {
    if s.language != f.language {
        return false;
    }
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
            let scopes = generics::scopes(&f.path, &f.language, &f.content);
            *state = Generics::Parsed(names.take(), scopes);
        }
        Generics::Parsed(names, _) if candidate(names) => {}
        _ => return false,
    }
    let Generics::Parsed(_, scopes) = state else {
        return false;
    };
    let (start, end) = (s.source_start_byte, s.source_end_byte);
    let at = if start < end && end <= f.content.len() {
        let short = s.name.as_bytes();
        let offset = f.content[start..end]
            .windows(short.len().max(1))
            .position(|w| w == short);
        generics::At::Byte(start + offset.unwrap_or(0))
    } else {
        generics::At::Row(s.name_line.max(s.start_line).saturating_sub(1))
    };
    generics::binds(scopes, at, name)
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut files: Vec<_> = inv
        .files
        .iter()
        .filter(|f| {
            f.symbols.iter().any(|s| {
                matches!(s.kind.as_str(), "function" | "method")
                    || s.kind == "component" && s.signature_types.is_some()
            })
        })
        .collect();
    files.sort_unstable_by_key(|f| &f.path);
    let apex_types = apex::Types::new(inv);
    let mut apex_seen = HashSet::new();
    let modules = modules::Modules::new(inv);
    let all = index(inv.files.iter().flat_map(|f| modules.workspace_symbols(f)));
    let imports: Vec<_> = files
        .iter()
        .map(|f| {
            imports::scan(
                f,
                &String::from_utf8_lossy(&f.content),
                &modules,
                &mut |_| {},
            )
        })
        .collect();
    let mut scopes: Vec<Generics> = files.iter().map(|_| Generics::Unknown).collect();
    for pass in 0..3 {
        for ((f, bindings), scopes) in files.iter().zip(&imports).zip(&mut scopes) {
            for s in &f.symbols {
                if !matches!(s.kind.as_str(), "function" | "method")
                    && !(pass == 1 && s.kind == "component" && s.signature_types.is_some())
                    || pass != 2 && s.signature.is_empty()
                {
                    continue;
                }
                let test = pass == 2;
                let apex = !test && s.language == "Apex";
                if apex {
                    apex_seen.clear();
                }
                let q = if test || apex {
                    HashMap::new()
                } else {
                    qualified(&s.signature, bindings)
                };
                let mut visit = |text: &str, name: &str, kind: &'static str, reason: &str| {
                    // A bound name is the parameter, but `module.Name` beside it
                    // still names the imported type, and a TypeScript `typeof
                    // Name` reads the value of that name.
                    let mut bound = None;
                    if !test && !apex && type_parameter(f, s, name, scopes) {
                        let modules: Vec<_> = qualifiers(text, bindings)
                            .into_iter()
                            .filter(|(n, _)| *n == name)
                            .map(|(_, m)| m)
                            .collect();
                        if !modules.is_empty() {
                            bound = Some(modules);
                        } else if !(s.language == "TypeScript" && type_query(text, name)) {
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
                        select(
                            s,
                            name,
                            &all,
                            bindings,
                            bound.as_ref().or(q.get(name)),
                            test,
                        )
                    };
                    let Some((to, res)) = target else {
                        return;
                    };
                    if apex && !apex_seen.insert((kind, to.id.as_str())) {
                        return;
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
                    r.evidence.push(Evidence::symbol(
                        if test { "test_name" } else { "signature" },
                        s,
                        name,
                    ));
                    emit(r)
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
                match pass {
                    0 => {
                        for n in names(&s.signature, false) {
                            if n != s.name {
                                visit(&s.signature, n, "USES_TYPE", "type referenced in signature")
                            }
                        }
                    }
                    1 => {
                        let (params, ret) = parts(s);
                        for n in names(params, true) {
                            visit(
                                params,
                                n,
                                "PARAM_TYPE",
                                "parameter type referenced in signature",
                            )
                        }
                        for n in names(ret, true) {
                            visit(
                                ret,
                                n,
                                "RETURNS_TYPE",
                                "return type referenced in signature",
                            )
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
        }
    }
}

// Extension members have a second container, the type they extend.
pub(super) fn extensions(f: &File, global: &ByName<'_>, emit: &mut dyn FnMut(Relation)) {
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
