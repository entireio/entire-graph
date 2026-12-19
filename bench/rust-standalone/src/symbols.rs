use crate::model::*;
use std::collections::HashMap;

fn parent(qualified: &str) -> Option<&str> {
    qualified
        .rsplit_once('.')
        .map(|s| s.0)
        .filter(|s| !s.is_empty())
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
        names.insert(&e.name, i);
        out.push(Symbol {
            record_type: "symbol",
            id,
            stable_id_version: "compound-v1",
            kind: e.kind.clone(),
            name: e.name.rsplit('.').next().unwrap().into(),
            qualified_name: e.name.clone(),
            file_path: path.clone(),
            start_line: e.start_line,
            end_line: e.end_line,
            signature: e.signature.clone(),
            body_hash: e.body_hash.clone(),
            language: lang.clone(),
            container_id,
            local: e.local,
            bodyless: e.bodyless,
            source_start_byte: e.source_start_byte,
            source_end_byte: e.source_end_byte,
            ..Default::default()
        });
    }
    out
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |a| a.0)
}

pub fn structural(inv: &mut Inventory, emit: &mut dyn FnMut(Relation)) {
    // Resolve only after public symbol records are emitted. Keep per-file
    // references by index until we're ready to write back the container IDs.
    let mut types = HashMap::<&str, Vec<&Symbol>>::new();
    for s in inv.files.iter().flat_map(|f| &f.symbols) {
        if matches!(
            s.kind.as_str(),
            "class"
                | "interface"
                | "struct"
                | "trait"
                | "type"
                | "enum"
                | "record"
                | "object"
                | "protocol"
        ) {
            types.entry(&s.name).or_default().push(s);
        }
    }
    let mut updates = Vec::new();
    for (fi, f) in inv.files.iter().enumerate() {
        for (si, s) in f.symbols.iter().enumerate() {
            let mut container = &s.container_id;
            let mut scope = "file";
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
                let reason = if parent(&s.qualified_name).is_some() {
                    "symbol qualified name is nested in container"
                } else {
                    "symbol is lexically nested in container"
                };
                emit(Relation {
                    from_id: container.clone(),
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
