//! A narrow form of C object-like macro expansion. Require a unique
//! unconditional definition and a quoted include path to the implementation.
//! Never choose between same-named definitions by workspace proximity.
use super::{Bucket, File, HashMap, HashSet, Symbol};
use std::path::Path;

#[derive(Default)]
pub(super) struct Aliases<'a> {
    // Caller path -> alias -> (include line, static function in a header).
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

impl<'a> Aliases<'a> {
    pub(super) fn new(files: &'a [File], by_name: &HashMap<&str, Bucket<'a>>) -> Self {
        let c = || files.iter().filter(|f| f.language == "C");
        let mut links = HashMap::new();
        let mut names = HashMap::new();
        for f in c().filter(|f| f.path.ends_with(".h")) {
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
                if defines.contains(&s.start_line)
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
        let mut result = Self::default();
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
