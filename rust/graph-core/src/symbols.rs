use crate::model::*;
use std::collections::HashMap;

fn parent(qualified: &str) -> Option<&str> {
    qualified
        .rsplit_once('.')
        .map(|s| s.0)
        .filter(|s| !s.is_empty())
}

fn type_like(kind: &str) -> bool {
    matches!(
        kind,
        "class"
            | "interface"
            | "struct"
            | "trait"
            | "type"
            | "enum"
            | "record"
            | "object"
            | "protocol"
    )
}

// Keep the declared name and compound ID unchanged. The leading type
// argument of a C++ specialization supplies additional search aliases.
fn specialization_head<'a>(name: &str, signature: &'a str) -> Option<&'a str> {
    if name.is_empty() || !signature.contains('<') {
        return None;
    }
    let identifier = |b: u8| b == b'_' || b.is_ascii_alphanumeric();
    let offset = signature.match_indices(name).find_map(|(start, _)| {
        if start > 0 {
            let prev = signature.as_bytes()[start - 1];
            if identifier(prev) || prev == b'.' {
                return None;
            }
        }
        let end = start + name.len();
        (signature.as_bytes().get(end) == Some(&b'<')).then_some(end + 1)
    })?;
    let rest = &signature[offset..];
    let mut depth = 1;
    let end = rest.bytes().position(|b| {
        if b == b'<' {
            depth += 1
        }
        if b == b'>' {
            depth -= 1
        }
        depth == 0
    })?;
    let args = &rest[..end];
    let first = args
        .bytes()
        .position(|b| {
            match b {
                b'<' | b'(' | b'[' => depth += 1,
                b'>' | b')' | b']' => depth -= 1,
                _ => {}
            }
            b == b',' && depth == 0
        })
        .unwrap_or(args.len());
    let mut head = args[..first]
        .trim()
        .split('<')
        .next()?
        .trim_end_matches(['*', '&', '.', ' ', '\t']);
    while let Some((word, tail)) = head.split_once(' ') {
        if !matches!(
            word,
            "const" | "volatile" | "typename" | "struct" | "class" | "unsigned" | "signed"
        ) {
            break;
        }
        head = tail.trim();
    }
    let head = head.rsplit("::").next()?.trim();
    (head.len() >= 3
        && head != name
        && !head.as_bytes()[0].is_ascii_digit()
        && head.bytes().all(identifier))
    .then_some(head)
}

pub fn records(key: &str, file: &File, entities: Vec<Entity>) -> Vec<Symbol> {
    let mut counts = HashMap::<(&str, &str), [usize; 2]>::new();
    for e in &entities {
        counts.entry((&e.kind, &e.name)).or_default()[usize::from(e.bodyless)] += 1;
    }
    let mut open = Vec::<usize>::new();
    let mut out = Vec::<Symbol>::with_capacity(entities.len());
    let mut names = HashMap::<&str, usize>::new();
    let mut ordinals = HashMap::<String, usize>::new();
    for (i, e) in entities.iter().enumerate() {
        let path = &file.path;
        let lang = &file.language;
        let mut id = format!("{key}:{lang}:{path}:{}:{}", e.kind, e.name);
        let [defs, decls] = counts[&(e.kind.as_str(), e.name.as_str())];
        if defs > 1 || e.bodyless && (defs + decls > 1 || lang == "C++") {
            id.push_str("#sig:");
            id.push_str(&hash(&e.signature));
            let ord = ordinals.entry(id.clone()).or_default();
            *ord += 1;
            if *ord > 1 {
                id.push_str(&format!("#{}", *ord));
            }
        }
        let mut lexical = None;
        if e.start_line > 0 && e.end_line >= e.start_line {
            while open.last().is_some_and(|&j| {
                entities[j].start_line > e.start_line || entities[j].end_line < e.end_line
            }) {
                open.pop();
            }
            if open.last().is_some_and(|&j| {
                entities[j].start_line == e.start_line && entities[j].end_line == e.end_line
            }) {
                open.pop();
            }
            lexical = open.last().copied();
            open.push(i);
        }
        let owner = match parent(&e.name) {
            Some(p) => names.get(p).copied(),
            None => lexical,
        };
        let container_id = owner.map(|j| out[j].id.clone()).unwrap_or_default();
        let name = e.name.rsplit('.').next().unwrap();
        let aliases = if !matches!(lang.as_str(), "C" | "C++") {
            Vec::new()
        } else if type_like(&e.kind) {
            specialization_head(name, &e.signature)
                .map(|head| vec![head.to_owned(), format!("{name}<{head}>")])
                .unwrap_or_default()
        } else {
            owner
                .filter(|&j| type_like(&out[j].kind))
                .map(|j| out[j].aliases.clone())
                .unwrap_or_default()
        };
        names.insert(&e.name, i);
        out.push(Symbol {
            cpp: e.cpp.clone(),
            record_type: "symbol",
            id,
            stable_id_version: "compound-v1",
            kind: e.kind.clone(),
            name: name.into(),
            aliases,
            qualified_name: e.name.clone(),
            file_path: path.clone(),
            start_line: e.start_line,
            end_line: e.end_line,
            signature: e.signature.clone(),
            body_hash: e.body_hash.clone(),
            language: lang.clone(),
            container_id,
            name_line: e.name_line,
            local: e.local,
            bodyless: e.bodyless,
            source_start_byte: e.source_start_byte,
            source_end_byte: e.source_end_byte,
            parameter_names: e.parameter_names.clone(),
            signature_types: e.signature_types.clone(),
            ..Default::default()
        });
    }
    crate::boundaries::append(key, file, &mut out);
    out
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |a| a.0)
}

// Count handlers across the parsed inventory before writing any symbols.
// Non-callable names never make a command binding ambiguous.
pub fn registration_aliases(inv: &mut Inventory) {
    use std::{collections::BTreeSet, sync::LazyLock};
    static HANDLER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#""function"\s*:\s*"([A-Za-z_][A-Za-z0-9_]*)""#).unwrap()
    });
    let mut aliases = HashMap::<String, BTreeSet<String>>::new();
    for file in &inv.files {
        let Some((dir, name)) = file.path.rsplit_once('/') else {
            continue;
        };
        if dir.rsplit('/').next() != Some("commands") {
            continue;
        }
        let Some(alias) = name.strip_suffix(".json") else {
            continue;
        };
        if let Some(c) = HANDLER.captures(&String::from_utf8_lossy(&file.content)) {
            aliases
                .entry(c[1].to_owned())
                .or_default()
                .insert(alias.to_owned());
        }
    }
    if aliases.is_empty() {
        return;
    }
    let mut unique = HashMap::<String, Option<&mut Symbol>>::new();
    for s in inv.files.iter_mut().flat_map(|f| &mut f.symbols) {
        if matches!(
            s.kind.as_str(),
            "function"
                | "method"
                | "constructor"
                | "procedure"
                | "subroutine"
                | "macro"
                | "closure"
                | "lambda"
        ) && aliases.contains_key(&s.name)
        {
            unique
                .entry(s.name.clone())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(s));
        }
    }
    for (name, names) in aliases {
        if let Some(Some(s)) = unique.remove(&name) {
            for alias in names {
                if !s.aliases.contains(&alias) {
                    s.aliases.push(alias);
                }
            }
        }
    }
}

fn emit_structure(
    f: &File,
    s: &Symbol,
    container: &str,
    scope: &str,
    syntax_only: bool,
    emit: &mut dyn FnMut(Relation),
) {
    emit(Relation {
        from_id: f.id.clone(),
        to_id: s.id.clone(),
        kind: "DEFINES".into(),
        confidence: 1.0,
        reason: "symbol parsed from file".into(),
        relation_scope: "file".into(),
        resolution: "exact".into(),
        target_kind: "symbol".into(),
        ..Default::default()
    });
    if !container.is_empty() {
        let reason = if syntax_only || parent(&s.qualified_name).is_some() {
            "symbol qualified name is nested in container"
        } else {
            "symbol is lexically nested in container"
        };
        emit(Relation {
            from_id: container.into(),
            to_id: s.id.clone(),
            kind: "CONTAINS".into(),
            confidence: 1.0,
            reason: reason.into(),
            relation_scope: scope.into(),
            resolution: "exact".into(),
            target_kind: "symbol".into(),
            ..Default::default()
        });
    }
}

// Syntax-only uses exactly the container present in the emitted symbol.
// Receiver and partial-type resolution belong to the richer profiles.
pub(crate) fn syntax_only(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    for f in &inv.files {
        for s in &f.symbols {
            emit_structure(f, s, &s.container_id, "file", true, emit);
        }
    }
}

pub fn structural(inv: &mut Inventory, emit: &mut dyn FnMut(Relation)) {
    // Resolve only after public symbol records are emitted. Keep per-file
    // references by index until we're ready to write back the container IDs.
    let mut types = HashMap::<&str, Vec<&Symbol>>::new();
    let mut partials = HashMap::new();
    let mut anchors = HashMap::new();
    for s in inv.files.iter().flat_map(|f| &f.symbols) {
        if type_like(&s.kind) {
            types.entry(&s.name).or_default().push(s);
            if inv.full
                && matches!(s.language.as_str(), "C#" | "F#")
                && s.signature
                    .split_whitespace()
                    .any(|token| token == "partial")
            {
                let key = (&s.language, &s.kind, &s.qualified_name);
                partials.insert(&s.id, key);
                let anchor = anchors.entry(key).or_insert(s);
                if (&s.file_path, s.start_line) < (&anchor.file_path, anchor.start_line) {
                    *anchor = s;
                }
            }
        }
    }
    let mut updates = Vec::new();
    for (fi, f) in inv.files.iter().enumerate() {
        for (si, s) in f.symbols.iter().enumerate() {
            let mut container = &s.container_id;
            let mut scope = "file";
            if let Some(key) = partials.get(container) {
                let anchor = anchors[key];
                if anchor.id != *container {
                    container = &anchor.id;
                    if anchor.file_path != s.file_path {
                        scope = "module";
                    }
                    updates.push((fi, si, anchor.id.clone()));
                }
            }
            if container.is_empty() && matches!(s.kind.as_str(), "method" | "field") {
                if let Some(bucket) = parent(&s.qualified_name).and_then(|p| types.get(p)) {
                    let chosen = if bucket.len() == 1 {
                        Some(bucket[0])
                    } else {
                        let mut local = bucket
                            .iter()
                            .copied()
                            .filter(|x| x.file_path == s.file_path);
                        let mut sibling = bucket
                            .iter()
                            .copied()
                            .filter(|x| directory(&x.file_path) == directory(&s.file_path));
                        if let Some(c) = local.next() {
                            local.next().is_none().then_some(c)
                        } else {
                            sibling.next().filter(|_| sibling.next().is_none())
                        }
                    };
                    if let Some(c) = chosen.filter(|c| c.id != s.id) {
                        container = &c.id;
                        if c.file_path != s.file_path {
                            scope = "module"
                        }
                        updates.push((fi, si, c.id.clone()));
                    }
                }
            }
            emit_structure(f, s, container, scope, false, emit);
            if !container.is_empty() && s.kind == "tool" {
                emit(Relation {
                    from_id: container.clone(),
                    to_id: s.id.clone(),
                    kind: "HANDLES_TOOL".into(),
                    evidence: vec![Evidence::symbol("symbol_body", s, &s.qualified_name)],
                    confidence: 0.85,
                    reason: "tool boundary inferred from handler symbol body".into(),
                    relation_scope: "file".into(),
                    resolution: "pattern".into(),
                    target_kind: "symbol".into(),
                    ..Default::default()
                });
            }
        }
    }
    drop(types);
    for (fi, si, id) in updates {
        inv.files[fi].symbols[si].container_id = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpp_specialization_aliases_do_not_rekey_the_container_or_its_members() {
        let file = File {
            language: "C".into(),
            path: "fmt.h".into(),
            ..Default::default()
        };
        let class = Entity {
            kind: "struct".into(),
            name: "formatter".into(),
            signature: "struct formatter<const detail::join_view<It, Char>&, Char> {".into(),
            start_line: 1,
            end_line: 8,
            ..Default::default()
        };
        let member = Entity {
            kind: "method".into(),
            name: "formatter.parse".into(),
            start_line: 2,
            end_line: 4,
            ..Default::default()
        };
        let records = records("local/test", &file, vec![class, member]);
        assert_eq!(records[0].id, "local/test:C:fmt.h:struct:formatter");
        assert_eq!(records[0].aliases, ["join_view", "formatter<join_view>"]);
        assert_eq!(records[1].aliases, records[0].aliases);
        assert_eq!(records[1].container_id, records[0].id);
        for signature in [
            "struct formatter<T, Char>",
            "struct formatter : detail::fallback_formatter<T, Char>",
            "struct formatter<formatter>",
            "struct formatter<num",
        ] {
            assert!(specialization_head("formatter", signature).is_none());
        }
    }

    #[test]
    fn overloads_and_nested() {
        let file = File {
            language: "TypeScript".into(),
            path: "a.ts".into(),
            ..Default::default()
        };
        let mut e = Entity {
            kind: "function".into(),
            name: "fn".into(),
            start_line: 1,
            end_line: 1,
            bodyless: true,
            ..Default::default()
        };
        let first = e.clone();
        e.bodyless = false;
        e.end_line = 10;
        let inner = Entity {
            name: "inside".into(),
            start_line: 2,
            end_line: 3,
            ..e.clone()
        };
        let out = records("local/test", &file, vec![first, e, inner]);
        assert!(out[0].id.ends_with("#sig:e3b0c44298fc1c14"));
        assert_eq!(out[1].id, "local/test:TypeScript:a.ts:function:fn");
        assert_eq!(out[2].container_id, out[1].id);
    }
}
