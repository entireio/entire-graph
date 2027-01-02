//! Follow a bounded sequence of C call wrappers, never an arbitrary macro
//! expansion. The caller owns the use, each replacement owns its spelling.
//! Configuration-dependent declarations are not proof of a function target.
use super::{resolved_call, Bucket, Evidence, File, HashMap, Relation, Symbol};
use std::path::Path;
use std::sync::OnceLock;

const MAX_DEPTH: usize = 8;
const MAX_BYTES: usize = 4096;
const MAX_ARGS: usize = 16;

#[derive(Default)]
pub(super) struct Forwarders<'a> {
    // One borrowed pointer per distinct spelling. A duplicate poisons the
    // lookup rather than choosing a macro according to repository order.
    definitions: HashMap<&'a str, Option<&'a Symbol>>,
    units: HashMap<&'a str, Unit<'a>>,
    include_names: HashMap<&'a str, Vec<&'a str>>,
}

struct Unit<'a> {
    file: &'a File,
    facts: OnceLock<Box<Directives>>,
    includes: OnceLock<Vec<(usize, Box<str>)>>,
}

#[derive(Default)]
struct Directives {
    headers: Vec<(usize, Box<str>)>,
    undef: Vec<(Box<str>, usize)>,
    conditional: Vec<(usize, bool)>,
    rules: HashMap<usize, Rule>,
    prototypes: Vec<(usize, Box<str>)>,
}

struct Rule {
    params: Vec<String>,
    variadic: bool,
    callee: String,
    args: Vec<String>,
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && !name.as_bytes()[0].is_ascii_digit()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// The mask has already blanked comments and literals. Split only at outer
// commas. A nested call inside an argument is never itself the forwarded call.
fn arguments(text: &str) -> Option<(Vec<&str>, &str)> {
    let text = text.trim_start().strip_prefix('(')?;
    let mut args = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' if depth != 0 => depth -= 1,
            b')' | b',' if depth == 0 => {
                if args.len() == MAX_ARGS {
                    return None;
                }
                if i > start || b != b')' || !args.is_empty() {
                    args.push(text[start..i].trim());
                }
                if b == b')' {
                    return Some((args, &text[i + 1..]));
                }
                start = i + 1;
            }
            b';' | b'{' | b'}' => return None,
            _ => (),
        }
    }
    None
}

impl Rule {
    fn parse(definition: &str) -> Option<Self> {
        let open = definition.find('(')?;
        if !identifier(&definition[..open]) {
            return None;
        }
        let (mut params, body) = arguments(&definition[open..])?;
        let variadic = params.last() == Some(&"...");
        if variadic {
            params.pop();
        }
        for (i, p) in params.iter().enumerate() {
            if !identifier(p) || params[..i].contains(p) {
                return None;
            }
        }
        // GNU's comma elision is allowed only for the variadic tail.
        let mut body = body.trim();
        if let Some(rest) = body.strip_prefix("({") {
            // A statement expression yields its final expression. Accept
            // only simple calls before it, never control flow or assignments.
            body = rest.strip_suffix("})")?.trim().strip_suffix(';')?.trim();
            while let Some((prefix, rest)) = body.split_once(';') {
                let (name, tail) = prefix.split_at(prefix.find('(')?);
                if !identifier(name.trim()) || !arguments(tail)?.1.is_empty() {
                    return None;
                }
                body = rest.trim();
            }
        }
        let (name, tail) = body.split_at(body.find('(')?);
        let callee = name.trim();
        if !identifier(callee)
            || matches!(
                callee,
                "sizeof" | "_Alignof" | "typeof" | "if" | "while" | "for"
            )
        {
            return None;
        }
        let (args, rest) = arguments(tail)?;
        if !rest.trim().is_empty()
            || args.iter().enumerate().any(|(i, a)| {
                a.contains('#')
                    && !(variadic && i > 0 && i + 1 == args.len() && *a == "##__VA_ARGS__")
            })
        {
            return None;
        }
        Some(Self {
            params: params.into_iter().map(str::to_owned).collect(),
            variadic,
            callee: callee.to_owned(),
            // Non-identifiers are opaque values, never callee names.
            args: args
                .into_iter()
                .map(|a| {
                    if identifier(a) || a == "##__VA_ARGS__" {
                        a.to_owned()
                    } else {
                        String::new()
                    }
                })
                .collect(),
        })
    }

    fn forward<'s>(&'s self, args: &[&'s str]) -> Option<(&'s str, Vec<&'s str>)> {
        let fixed = self.params.len();
        if args.len() < fixed || (!self.variadic && args.len() != fixed) {
            return None;
        }
        let substitute = |name: &'s str| {
            self.params
                .iter()
                .position(|p| p == name)
                .map_or(name, |i| args[i])
        };
        let callee = substitute(&self.callee);
        if !identifier(callee) {
            return None;
        }
        let mut forwarded = Vec::new();
        for a in &self.args {
            if self.variadic && matches!(a.as_str(), "__VA_ARGS__" | "##__VA_ARGS__") {
                forwarded.extend_from_slice(&args[fixed..]);
            } else {
                forwarded.push(substitute(a));
            }
            if forwarded.len() > MAX_ARGS {
                return None;
            }
        }
        Some((callee, forwarded))
    }
}

fn directive(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let text = line
        .trim_ascii_start()
        .strip_prefix(b"#")?
        .trim_ascii_start();
    Some(text.split_at(text.iter().take_while(|b| b.is_ascii_alphabetic()).count()))
}

impl<'a> Forwarders<'a> {
    pub(super) fn new(files: &'a [File], macros: bool) -> Self {
        let mut result = Self::default();
        // Direct family tests use the linkage index even with routing off.
        // Macro expansion, like alias lookup, requires an explicit selection.
        for file in files.iter().filter(|f| f.language == "C") {
            result.units.insert(
                &file.path,
                Unit {
                    file,
                    facts: OnceLock::new(),
                    includes: OnceLock::new(),
                },
            );
            if !macros {
                continue;
            }
            for s in file.symbols.iter().filter(|s| {
                s.kind == "macro"
                    && s.signature
                        .split_once('(')
                        .is_some_and(|(head, _)| head.ends_with(s.name.as_str()))
            }) {
                result
                    .definitions
                    .entry(&s.name)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(s));
            }
        }
        if result.units.values().any(|unit| {
            unit.file
                .facts
                .as_deref()
                .is_some_and(|f| f.c_includes.is_some())
        }) {
            for &path in result.units.keys() {
                let name = path.rsplit_once('/').map_or(path, |(_, file)| file);
                result.include_names.entry(name).or_default().push(path);
            }
        }
        // An object-like definition sharing a function macro name can also
        // change the meaning at a call site.
        for unit in result.units.values() {
            for s in unit.file.symbols.iter().filter(|s| {
                s.kind == "macro"
                    && !s
                        .signature
                        .split_once('(')
                        .is_some_and(|(head, _)| head.ends_with(s.name.as_str()))
            }) {
                if let Some(value) = result.definitions.get_mut(s.name.as_str()) {
                    *value = None;
                }
            }
        }
        result
    }

    fn header(&self, path: &str, raw: &[u8]) -> Option<&'a str> {
        let raw = std::str::from_utf8(raw).ok()?;
        let full = if let Some(name) = raw.strip_prefix('"') {
            Path::new(path).parent()?.join(name.strip_suffix('"')?)
        } else {
            // Only the conventional repository include root is supported.
            Path::new("include").join(raw.strip_prefix('<')?.strip_suffix('>')?)
        };
        Some(*self.units.get_key_value(full.to_str()?)?.0)
    }

    // Reuse the directive scan across all functions in this file. The mask
    // and physical line slices are scratch and never retained in the index.
    fn facts(&self, path: &str) -> Option<&Directives> {
        let unit = self.units.get(path)?;
        Some(unit.facts.get_or_init(|| {
            let file = unit.file;
            let mask = crate::c::header_code(&file.content);
            let lines: Vec<_> = mask.split(|&b| b == b'\n').collect();
            let mut significant = lines
                .iter()
                .enumerate()
                .filter(|(_, l)| !l.trim_ascii().is_empty());
            let guard = significant.next().and_then(|(i, first)| {
                let (b"ifndef", name) = directive(first)? else {
                    return None;
                };
                let (b"define", value) = directive(significant.next()?.1)? else {
                    return None;
                };
                let (b"endif", _) = directive(significant.next_back()?.1)? else {
                    return None;
                };
                (name.trim_ascii() == value.trim_ascii()).then_some(i)
            });
            let mut result = Directives::default();
            let mut depth = 0usize;
            let mut continuation = false;
            for (i, (line, raw)) in lines
                .iter()
                .zip(file.content.split(|&c| c == b'\n'))
                .enumerate()
            {
                let skip = continuation;
                continuation = raw.trim_ascii_end().ends_with(b"\\");
                if skip {
                    continue;
                }
                let n = i + 1;
                let Some((key, rest)) = directive(line) else {
                    // C prototypes are not always emitted as symbols. Only
                    // use a complete single-line prototype as visibility proof.
                    if depth == 0 && line.trim_ascii_end().ends_with(b");") {
                        if let Ok(text) = std::str::from_utf8(raw) {
                            let text = text.trim().trim_end_matches(';').trim_end();
                            let text = text.strip_prefix("extern ").unwrap_or(text);
                            // Exclude ordinary calls and return expressions from
                            // the retained prototype list, especially in .c files.
                            if let Some((head, _)) = text.split_once('(') {
                                if !head.starts_with("return ")
                                    && head.split_ascii_whitespace().count() >= 2
                                    && head.split_ascii_whitespace().all(identifier)
                                {
                                    result.prototypes.push((n, text.into()));
                                }
                            }
                        }
                    }
                    continue;
                };
                match key {
                    b"if" | b"ifdef" | b"ifndef" if Some(i) != guard => {
                        depth += 1;
                        result.conditional.push((n, true));
                    }
                    b"else" | b"elif" if depth == 0 => {
                        depth = 1;
                        result.conditional.push((n, true));
                    }
                    b"endif" => {
                        depth = depth.saturating_sub(1);
                        result.conditional.push((n, depth != 0));
                    }
                    b"include" if depth == 0 && !continuation => {
                        if let Some(dest) =
                            self.header(path, raw[raw.len() - rest.len()..].trim_ascii())
                        {
                            result.headers.push((n, dest.into()));
                        }
                    }
                    b"undef" => {
                        if let Ok(name) = std::str::from_utf8(rest.trim_ascii()) {
                            if let Some((&key, _)) = self.definitions.get_key_value(name) {
                                result.undef.push((key.into(), n));
                            }
                        }
                    }
                    b"define" if depth == 0 && rest.contains(&b'(') => {
                        if rest.len() > MAX_BYTES {
                            continue;
                        }
                        let Some(name) = std::str::from_utf8(rest.trim_ascii_start())
                            .ok()
                            .and_then(|s| s.split_once('('))
                            .map(|(name, _)| name)
                        else {
                            continue;
                        };
                        if !self.candidate(name) {
                            continue;
                        }
                        let mut body = rest.trim_ascii().to_vec();
                        let mut next = i + 1;
                        while body.len() <= MAX_BYTES && body.ends_with(b"\\") && next < lines.len()
                        {
                            body.pop();
                            if body.len() + lines[next].len() > MAX_BYTES {
                                body.clear();
                                break;
                            }
                            body.extend_from_slice(lines[next].trim_ascii_end());
                            next += 1;
                        }
                        if body.len() <= MAX_BYTES {
                            if let Ok(text) = std::str::from_utf8(&body) {
                                if let Some(rule) = Rule::parse(text) {
                                    result.rules.insert(n, rule);
                                }
                            }
                        }
                    }
                    _ => (),
                }
            }
            Box::new(result)
        }))
    }

    fn internal_line(&self, path: &str, name: &str) -> Option<usize> {
        let names = self
            .units
            .get(path)?
            .file
            .facts
            .as_deref()?
            .c_internal
            .as_deref()?;
        let i = names.binary_search_by(|(n, _)| n.as_str().cmp(name)).ok()?;
        Some(names[i].1)
    }

    pub(super) fn function_visible(&self, from: &Symbol, to: &Symbol) -> bool {
        let Some(line) = self.internal_line(&to.file_path, &to.name) else {
            return true;
        };
        // An included function body sees declarations preceding the include.
        // Macro replacement lists instead see declarations at expansion.
        let after = if from.kind == "macro" { 0 } else { line };
        if self.reaches(&to.file_path, after + 1..usize::MAX, |path, _| {
            path == from.file_path
        }) {
            return true;
        }
        // A declaration must be in scope at the call. A preceding static
        // prototype (possibly in a header) lets the definition come later,
        // but it still has to belong to this translation unit.
        let mut declared = false;
        let included = self.reaches(&from.file_path, 0..from.start_line, |path, before| {
            declared |= self
                .internal_line(path, &to.name)
                .is_some_and(|line| line < before);
            path == to.file_path
        });
        included
            || declared
                && self.reaches(&from.file_path, 0..usize::MAX, |path, _| {
                    path == to.file_path
                })
    }

    // Bound the include lines in the source. Once inside a header
    // the whole file is visible. Visit each file at most once, even in cycles.
    fn reaches(
        &self,
        source: &str,
        lines: std::ops::Range<usize>,
        mut found: impl FnMut(&str, usize) -> bool,
    ) -> bool {
        let mut seen = std::collections::HashSet::from([source]);
        let mut pending = vec![(source, lines.end)];
        while let Some((path, before)) = pending.pop() {
            if found(path, before) {
                return true;
            }
            let Some(unit) = self.units.get(path) else {
                continue;
            };
            let includes = unit.includes.get_or_init(|| {
                unit.file
                    .facts
                    .as_deref()
                    .and_then(|f| f.c_includes.as_deref())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|(line, raw)| {
                        Some((*line, self.function_header(path, raw)?.into()))
                    })
                    .collect()
            });
            for (line, header) in includes {
                let header = header.as_ref();
                if *line >= before {
                    break;
                }
                if path == source && *line < lines.start {
                    continue;
                }
                if seen.insert(header) {
                    pending.push((header, usize::MAX));
                }
            }
        }
        false
    }

    fn function_header(&self, path: &str, raw: &str) -> Option<&'a str> {
        use super::super::clean_path;
        let name = raw.get(1..raw.len().checked_sub(1)?)?;
        if name.is_empty() || name.starts_with('/') {
            return None;
        }
        if raw.starts_with('"') {
            let parent = path.rsplit_once('/').map_or("", |(dir, _)| dir);
            let local = clean_path(parent, name);
            if let Some((&path, _)) = self.units.get_key_value(local.as_str()) {
                return Some(path);
            }
        }
        let conventional = clean_path("include", name);
        if let Some((&path, _)) = self.units.get_key_value(conventional.as_str()) {
            return Some(path);
        }
        // Without a configured search path, require a unique match for
        // the complete include spelling under an indexed directory.
        let name = clean_path("", name);
        let mut matches = self
            .include_names
            .get(name.rsplit('/').next()?)?
            .iter()
            .copied()
            .filter(|path| {
                path.strip_suffix(name.as_str())
                    .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('/'))
            });
        let found = matches.next()?;
        matches.next().is_none().then_some(found)
    }

    // Direct include or one facade. Never fall back to a basename match.
    fn visible(&self, from: &Symbol, decl: &Symbol) -> bool {
        let Some(unit) = self.facts(&from.file_path) else {
            return false;
        };
        let removed = |d: &Directives, line| {
            d.undef
                .iter()
                .any(|(name, at)| name.as_ref() == decl.name && *at < line)
        };
        if removed(unit, from.start_line) {
            return false;
        }
        if decl.file_path == from.file_path {
            return decl.start_line < from.start_line;
        }
        let Some(header) = self.facts(&decl.file_path) else {
            return false;
        };
        if removed(header, usize::MAX) {
            return false;
        }
        unit.headers
            .iter()
            .take_while(|(line, _)| *line < from.start_line)
            .any(|(_, path)| {
                path.as_ref() == decl.file_path.as_str()
                    || self.facts(path).is_some_and(|d| {
                        !removed(d, usize::MAX)
                            && d.headers
                                .iter()
                                .any(|(_, p)| p.as_ref() == decl.file_path.as_str())
                    })
            })
    }

    pub(super) fn candidate(&self, name: &str) -> bool {
        self.definitions.get(name).is_some_and(Option::is_some)
    }

    fn target(
        &self,
        from: &Symbol,
        chain: &[&Symbol],
        bucket: &Bucket<'a>,
        prefix: &str,
    ) -> Option<&'a Symbol> {
        let [to] = bucket.all() else { return None };
        let to = *to;
        if to.kind != "function"
            || to.language != "C"
            || to.bodyless
            || to.local
            || to.recovered
            || to.id == from.id
        {
            return None;
        }
        // An earlier parameter or local can turn the spelling into an
        // indirect call. Do not turn it back into a direct workspace edge.
        let mentions = |s: &str| {
            s.split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word == to.name)
        };
        if mentions(&from.signature) || mentions(prefix) {
            return None;
        }
        let d = self.facts(&to.file_path)?;
        let end = d
            .conditional
            .partition_point(|&(line, _)| line <= to.start_line);
        if d.conditional[..end]
            .last()
            .is_some_and(|&(_, conditional)| conditional)
        {
            return None;
        }
        if self.visible(from, to) {
            return Some(to);
        }
        if !to.file_path.ends_with(".c")
            || to.signature.split_ascii_whitespace().any(|s| s == "static")
        {
            return None;
        }
        // A unique implementation alone does not establish a declaration
        // in the caller's translation unit. Require the same prototype in
        // the caller or a header supplying one of the active wrappers.
        std::iter::once(from)
            .chain(chain.iter().copied())
            .any(|owner| {
                self.facts(&owner.file_path).is_some_and(|u| {
                    u.prototypes.iter().any(|(line, signature)| {
                        (owner.file_path != from.file_path || *line < from.start_line)
                            && signature.as_ref() == to.signature
                    })
                })
            })
            .then_some(to)
    }

    pub(super) fn expansion<'s>(
        &'s self,
        from: &Symbol,
        mut name: &'s str,
        masked: &'s str,
        at: usize,
        by_name: &HashMap<&str, Bucket<'a>>,
    ) -> Option<Relation> {
        let tail = masked.get(at + name.len()..)?;
        let tail = tail.get(..tail.len().min(MAX_BYTES))?;
        let (mut args, _) = arguments(tail)?;
        let mut chain = Vec::<&Symbol>::new();
        while let Some(&decl) = self.definitions.get(name) {
            let decl = decl?;
            if chain.len() == MAX_DEPTH
                || chain.iter().any(|d| d.id == decl.id)
                || !self.visible(from, decl)
            {
                return None;
            }
            let rule = self.facts(&decl.file_path)?.rules.get(&decl.start_line)?;
            (name, args) = rule.forward(&args)?;
            chain.push(decl);
        }
        let root = *chain.first()?;
        let target = by_name
            .get(name)
            .and_then(|b| self.target(from, &chain, b, &masked[..at]));
        let mut relation = match target {
            Some(to) => resolved_call(
                from,
                to,
                0.9,
                "C call forwarded through visible function-like macros",
                if to.file_path == from.file_path {
                    "file"
                } else {
                    "module"
                },
                "import_resolved",
            ),
            // Keep evidence of a nested expansion without manufacturing
            // a function target from a missing or conditional declaration.
            None if chain.len() > 1 => resolved_call(
                from,
                root,
                0.55,
                "C macro invocation with unresolved forwarded target",
                if root.file_path == from.file_path {
                    "file"
                } else {
                    "module"
                },
                "name_only",
            ),
            None => return None,
        };
        let line = from.start_line + masked[..at].bytes().filter(|&c| c == b'\n').count();
        relation.evidence.push(Evidence::new(
            "call_site",
            &from.file_path,
            line,
            line,
            &root.name,
        ));
        for decl in chain {
            relation
                .evidence
                .push(Evidence::symbol("macro_definition", decl, &decl.name));
        }
        Some(relation)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Index, Resolver};
    use super::*;
    use crate::edges::modules::Modules;
    use crate::model::Inventory;

    #[test]
    fn c_forwarded_calls() {
        let header = r#"#ifndef FACADE_H
#define FACADE_H
static inline int emit_value(int v) { return v; }
#define APPLY(fn, x, ...) \
    ({ trace(x); fn(x, ##__VA_ARGS__); })
#define WRAP(x, ...) APPLY(emit_value, x, ##__VA_ARGS__)
#define REQUEST(x) WRAP(x)
#define MISS(x) APPLY(missing, x)
#define CYCLE(x) LOOP(x)
#define LOOP(x) CYCLE(x)
#endif
"#;
        let source = r#"#include "facade.h"
int run(int x) {
    /* REQUEST(0); */
    return REQUEST(x);
}
int missing_call(void) { return MISS(3); }
int cycle(void) { return CYCLE(1); }
int shadow(int (*emit_value)(int)) { return REQUEST(1); }
#undef REQUEST
int after(void) { return REQUEST(5); }
"#;
        let mut inv = Inventory {
            full: true,
            files: [("facade.h", header), ("main.c", source)]
                .into_iter()
                .map(|(path, text)| File {
                    id: format!("file:{path}"),
                    path: path.into(),
                    language: "C".into(),
                    content: text.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate(&mut inv);
        let modules = Modules::new(&inv);
        let mut index = Index::new(&inv, &modules.type_imports.cpp);
        index.forwarders = Forwarders::new(&inv.files, true);
        let resolver = Resolver {
            index: &index,
            supers: &Default::default(),
        };
        let file = &inv.files[1];
        let scan = |name: &str| {
            let f = file.symbols.iter().find(|s| s.name == name).unwrap();
            let mut calls = vec![];
            resolver.scan(
                file,
                Some(f),
                &source[f.source_start_byte..f.source_end_byte],
                None,
                &Default::default(),
                &mut |r| calls.push(r),
                f.source_start_byte,
                None,
            );
            calls
        };
        let calls = scan("run");
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].to_id.ends_with(":emit_value"), "{calls:?}");
        assert_eq!(
            calls[0]
                .evidence
                .iter()
                .map(|e| (e.start_line, e.detail.as_str()))
                .collect::<Vec<_>>(),
            [(4, "REQUEST"), (7, "REQUEST"), (6, "WRAP"), (4, "APPLY")]
        );
        for caller in ["missing_call", "shadow"] {
            let edges = scan(caller);
            assert_eq!(edges.len(), 1, "{edges:?}");
            assert_eq!(edges[0].resolution, "name_only");
            assert!(!edges[0].to_id.ends_with(":emit_value"));
        }
        for caller in ["cycle", "after"] {
            assert!(scan(caller).is_empty(), "{caller}");
        }
    }
}
