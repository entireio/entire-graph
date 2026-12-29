//! A narrow form of C object-like macro expansion. Require a unique
//! unconditional definition and a quoted include path to the implementation.
//! Never choose between same-named definitions by workspace proximity.
use super::{Bucket, File, HashMap, HashSet, Symbol};
use std::path::Path;

#[derive(Default)]
pub(super) struct Aliases<'a> {
    // Caller path -> alias -> (include line, static function in a header).
    wrappers: HashSet<&'a str>,
    files: HashMap<&'a str, HashMap<&'a str, (usize, &'a Symbol)>>,
}

fn spelling(symbol: &Symbol) -> Option<&str> {
    let mut words = symbol.signature.strip_prefix('#')?.split_ascii_whitespace();
    if words.next()? != "define" || words.next()? != symbol.name {
        return None;
    }
    let target = words.next()?;
    (words.next().is_none()
        && target
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    .then_some(target)
}

// Only literal, unconditionally included siblings. Use the comment/literal
// mask to identify active directives, then read the string from the same
// position in the original source. A line splice never starts a directive.
fn directives(file: &File, mut visit: impl FnMut(usize, &[u8], &[u8], bool)) {
    let code = crate::c::header_code(&file.content);
    let mut depth = 0usize;
    let mut continued = false;
    for (i, (line, raw)) in code
        .split(|&b| b == b'\n')
        .zip(file.content.split(|&b| b == b'\n'))
        .enumerate()
    {
        let skip = continued;
        continued = raw.trim_ascii_end().ends_with(b"\\");
        let Some(text) = line.trim_ascii_start().strip_prefix(b"#") else {
            continue;
        };
        let text = text.trim_ascii_start();
        let n = text.iter().take_while(|c| c.is_ascii_alphabetic()).count();
        let (key, rest) = text.split_at(n);
        match key {
            b"if" | b"ifdef" | b"ifndef" => depth += 1,
            b"endif" => depth = depth.saturating_sub(1),
            _ => visit(
                i + 1,
                key,
                raw[raw.len() - rest.len()..].trim_ascii(),
                depth == 0 && !skip && !continued,
            ),
        }
    }
}

fn include(path: &str, raw: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(raw.strip_prefix(b"\"")?.strip_suffix(b"\"")?).ok()?;
    let path = Path::new(path).parent()?.join(name);
    Some(path.to_str()?.to_owned())
}

// A single-argument statement macro may call a file-private helper before
// doing anything else. Only follow that first statement. Never expand an
// arbitrary expression, substitute a parameter for a callee, or paste tokens.
fn first_statement<'a>(name: &str, definition: &'a [u8]) -> Option<&'a str> {
    let text = std::str::from_utf8(definition).ok()?.trim_start();
    let tail = text
        .strip_prefix('#')?
        .trim_start()
        .strip_prefix("define")?
        .trim_start();
    let (arg, body) = tail
        .strip_prefix(name)?
        .strip_prefix('(')?
        .split_once(')')?;
    let ident =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric());
    let arg = arg.trim();
    let (callee, rest) = body
        .trim_start()
        .strip_prefix("do")?
        .trim_start()
        .strip_prefix('{')?
        .split_once('(')?;
    let callee = callee.trim();
    let (actual, rest) = rest.split_once(')')?;
    (ident(arg)
        && ident(callee)
        && arg != callee
        && actual.trim() == arg
        && rest.trim_start().starts_with(';')
        && !body.contains('#'))
    .then_some(callee)
}

// Require both items to be outside conditional branches, allowing the
// conventional whole-header guard. Inspect the masked directive stream
// once per possible wrapper header, preserving line numbers across splices.
fn wrapper_targets<'a>(
    file: &'a File,
    by_name: &HashMap<&str, Bucket<'a>>,
) -> Vec<(&'a Symbol, &'a Symbol)> {
    let pending = file.symbols.iter().filter(|m| {
        m.kind == "macro" && m.signature.contains('(') && !by_name.contains_key(m.name.as_str())
    });
    if !file.symbols.iter().any(|s| {
        s.kind == "function" && s.signature.split_ascii_whitespace().any(|w| w == "static")
    }) || !file.content.windows(2).any(|w| w == b"do")
    {
        return vec![];
    }
    let code = crate::c::header_code(&file.content);
    let lines: Vec<_> = code.split(|&b| b == b'\n').collect();
    let mut nonempty = lines
        .iter()
        .map(|s| s.trim_ascii())
        .enumerate()
        .filter(|(_, s)| !s.is_empty());
    let (first_line, first) = nonempty.next().unwrap_or_default();
    let guard = first
        .strip_prefix(b"#ifndef ")
        .map(|s| s.trim_ascii())
        .is_some_and(|n| {
            !n.is_empty()
                && nonempty
                    .next()
                    .and_then(|(_, s)| s.strip_prefix(b"#define "))
                    .is_some_and(|s| s.trim_ascii() == n)
                && nonempty.next_back().is_some_and(|(_, s)| s == b"#endif")
        });
    // Stop at the first configuration-dependent branch.
    let limit = lines
        .iter()
        .enumerate()
        .find_map(|(i, line)| {
            let text = line.trim_ascii();
            let key = text.strip_prefix(b"#")?.trim_ascii_start();
            (key.starts_with(b"el")
                || key.starts_with(b"endif")
                || (key.starts_with(b"if") && !(guard && first_line == i)))
                .then_some(i + 1)
        })
        .unwrap_or(usize::MAX);
    pending
        .filter_map(|m| {
            if m.start_line >= limit {
                return None;
            }
            let mut body = Vec::new();
            for &line in lines.get(m.start_line.checked_sub(1)?..)? {
                if body.len() + line.len() > 4096 {
                    return None;
                }
                if let Some(part) = line.strip_suffix(b"\\") {
                    body.extend_from_slice(part);
                } else {
                    body.extend_from_slice(line);
                    break;
                }
            }
            let [target] = by_name.get(first_statement(&m.name, &body)?)?.all() else {
                return None;
            };
            (target.file_path == file.path
                && target.kind == "function"
                && !target.bodyless
                && target
                    .signature
                    .split_ascii_whitespace()
                    .any(|w| w == "static")
                && target.start_line < limit)
                .then_some((m, *target))
        })
        .collect()
}

impl<'a> Aliases<'a> {
    pub(super) fn new(files: &'a [File], by_name: &HashMap<&str, Bucket<'a>>) -> Self {
        let c = || files.iter().filter(|f| f.language == "C");
        let mut links = HashMap::new();
        let mut wrappers = HashSet::new();
        let mut names = HashMap::new();
        for f in c().filter(|f| f.path.ends_with(".h")) {
            for (s, to) in wrapper_targets(f, by_name) {
                links.insert(s.name.as_str(), (s, to));
                wrappers.insert(s.name.as_str());
                names.insert(s.name.as_str(), 0usize);
                names.insert(to.name.as_str(), 0usize);
            }
            for s in f.symbols.iter().filter(|s| s.kind == "macro") {
                if by_name.contains_key(s.name.as_str()) {
                    continue;
                }
                let Some(target) = spelling(s).and_then(|name| by_name.get(name)) else {
                    continue;
                };
                let mut candidates = target.all().iter().copied().filter(|t| {
                    t.language == "C"
                        && t.kind == "function"
                        && t.file_path.ends_with(".h")
                        && t.signature.split_ascii_whitespace().any(|w| w == "static")
                });
                if let (Some(to), None) = (candidates.next(), candidates.next()) {
                    links.insert(s.name.as_str(), (s, to));
                    names.insert(s.name.as_str(), 0usize);
                    names.insert(to.name.as_str(), 0usize);
                }
            }
        }
        // Only count names with a viable target. Storing every macro
        // in a large C workspace can dwarf the alias index.
        if links.is_empty() {
            return Self::default();
        }
        for s in c().flat_map(|f| &f.symbols).filter(|s| s.kind == "macro") {
            if let Some(n) = names.get_mut(s.name.as_str()) {
                *n += 1;
            }
        }
        // Even a second function-like definition or an alias chain makes
        // the active replacement configuration-dependent.
        links.retain(|name, (_, to)| names[name] == 1 && names[to.name.as_str()] == 0);
        if links.is_empty() {
            return Self::default();
        }
        let mut headers = HashMap::<&str, Vec<_>>::new();
        for f in c().filter(|f| f.path.ends_with(".h")) {
            let mut pending = f
                .symbols
                .iter()
                .filter_map(|s| links.get(s.name.as_str()).filter(|(m, _)| m.id == s.id))
                .peekable();
            if pending.peek().is_none() {
                continue;
            }
            let mut includes = HashMap::new();
            let mut defines = HashSet::new();
            directives(f, |line, key, raw, active| match (key, active) {
                (b"define", true) => {
                    defines.insert(line);
                }
                (b"include", true) => {
                    if let Some(path) = include(&f.path, raw) {
                        includes.insert(path, line);
                    }
                }
                _ => {}
            });
            for (s, to) in pending {
                if wrappers.contains(s.name.as_str())
                    || defines.contains(&s.start_line)
                        && (to.file_path == f.path && to.end_line < s.start_line
                            || includes
                                .get(to.file_path.as_str())
                                .is_some_and(|&line| line < s.start_line))
                {
                    headers
                        .entry(&f.path)
                        .or_default()
                        .push((s.name.as_str(), *to));
                }
            }
        }
        let mut result = Self {
            wrappers,
            ..Self::default()
        };
        let mut undefined = HashSet::new();
        if !headers.is_empty() {
            for f in c().filter(|f| f.content.contains(&b'#')) {
                directives(f, |line, key, raw, active| match key {
                    b"include" if active => {
                        if let Some(items) =
                            include(&f.path, raw).and_then(|p| headers.get(p.as_str()))
                        {
                            let local = result.files.entry(&f.path).or_default();
                            for &(name, to) in items {
                                local.insert(name, (line, to));
                            }
                        }
                    }
                    b"undef" => {
                        let n = raw
                            .iter()
                            .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                            .count();
                        if n != 0 {
                            undefined.insert(raw[..n].to_vec());
                        }
                    }
                    _ => {}
                });
            }
        }
        for entries in result.files.values_mut() {
            entries.retain(|name, _| !undefined.contains(name.as_bytes()));
        }
        result
    }

    pub(super) fn wrapper(&self, name: &str) -> bool {
        self.wrappers.contains(name)
    }

    pub(super) fn lookup(&self, from: &Symbol, name: &str) -> Option<&'a Symbol> {
        let &(line, to) = self.files.get(from.file_path.as_str())?.get(name)?;
        (line < from.start_line && to.id != from.id).then_some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binds(facade: &str, source: &str, line: usize) -> bool {
        let provider = Symbol {
            id: "impl".into(),
            file_path: "lib/impl.h".into(),
            language: "C".into(),
            name: "read_fast".into(),
            kind: "function".into(),
            signature: "static inline int read_fast(void)".into(),
            ..Symbol::default()
        };
        let alias = Symbol {
            id: "alias".into(),
            kind: "macro".into(),
            name: "read_value".into(),
            signature: "#define read_value read_fast".into(),
            start_line: facade
                .lines()
                .position(|l| l.starts_with("#define"))
                .unwrap()
                + 1,
            ..Symbol::default()
        };
        let files = [
            File {
                language: "C".into(),
                path: "lib/api.h".into(),
                content: facade.into(),
                symbols: vec![alias],
                ..File::default()
            },
            File {
                language: "C".into(),
                path: "client.c".into(),
                content: source.into(),
                ..File::default()
            },
        ];
        let names = HashMap::from([("read_fast", Bucket::One(&provider))]);
        let caller = Symbol {
            file_path: "client.c".into(),
            start_line: line,
            ..Symbol::default()
        };
        Aliases::new(&files, &names)
            .lookup(&caller, "read_value")
            .is_some()
    }

    #[test]
    fn c_header_alias_requires_its_active_include_chain() {
        let header = "#include \"impl.h\"\n#define read_value read_fast\n";
        let include = "#include \"lib/api.h\"\n";
        assert!(binds(header, include, 2));
        assert!(!binds(header, include, 1));
        assert!(!binds(header, "#include \"other/api.h\"\n", 2));
        assert!(!binds(header, &format!("/*\n{include}*/\n"), 4));
        assert!(!binds(header, &format!("{include}#undef read_value\n"), 3));
        assert!(!binds(header, &format!("#if FAST\n{include}#endif\n"), 4));
        assert!(!binds(&format!("#if FAST\n{header}#endif\n"), include, 2));
        assert!(!binds("#define read_value read_fast\n", include, 2));
    }
}

#[test]
fn c_statement_wrapper_requires_direct_static_helper_in_active_header() {
    let binds = |definition: &str| {
        let provider = Symbol {
            id: "impl".into(),
            file_path: "api.h".into(),
            language: "C".into(),
            name: "touch".into(),
            kind: "function".into(),
            start_line: 4,
            signature: "static inline void touch(int x)".into(),
            ..Default::default()
        };
        let wrapper = Symbol {
            id: "wrap".into(),
            kind: "macro".into(),
            name: "REFRESH".into(),
            start_line: 3,
            signature: definition.into(),
            ..Default::default()
        };
        let header=format!("#ifndef API_H\n#define API_H\n{definition}\nstatic inline void touch(int x) {{}}\n#endif\n");
        let files = [
            File {
                language: "C".into(),
                path: "api.h".into(),
                content: header.into_bytes(),
                symbols: vec![provider, wrapper],
                ..Default::default()
            },
            File {
                language: "C".into(),
                path: "client.c".into(),
                content: b"#include \"api.h\"\n".to_vec(),
                ..Default::default()
            },
        ];
        let names = HashMap::from([("touch", Bucket::One(&files[0].symbols[0]))]);
        let caller = Symbol {
            file_path: "client.c".into(),
            start_line: 2,
            ..Default::default()
        };
        Aliases::new(&files, &names)
            .lookup(&caller, "REFRESH")
            .is_some()
    };
    assert!(binds("#define REFRESH(x) do { touch(x); } while(0)"));
    assert!(!binds("#define REFRESH(x) do { if(x) touch(x); } while(0)"));
    assert!(!binds(
        "#define REFRESH(touch) do { touch(touch); } while(0)"
    ));
    assert!(!binds("#define REFRESH(x) do { obj.touch(x); } while(0)"));
}
