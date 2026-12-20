//! HCL block references and configuration endpoints.
use crate::model::*;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

fn reference(name: &str) -> String {
    if let Some(variable) = name.strip_prefix("variable.") {
        return format!("var.{variable}");
    }
    name.strip_prefix("resource.").unwrap_or(name).into()
}

pub fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    static REF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_-]*)+").unwrap()
    });
    let mut files: Vec<_> = inv.files.iter().filter(|f| f.language == "HCL").collect();
    files.sort_unstable_by_key(|f| &f.path);
    let targets: HashMap<_, _> = files
        .iter()
        .flat_map(|f| f.symbols.iter())
        .filter(|s| s.kind == "block")
        .map(|s| (reference(&s.qualified_name), s))
        .collect();
    if targets.is_empty() {
        return;
    }
    for f in files {
        let content = String::from_utf8_lossy(&f.content);
        let lines: Vec<_> = content.split('\n').collect();
        for from in f.symbols.iter().filter(|s| s.kind == "block") {
            let Some(body) = lines.get(from.start_line.saturating_sub(1)..from.end_line) else {
                continue;
            };
            let mut emitted = HashSet::new();
            for token in REF.find_iter(&body.join("\n")) {
                let mut key = token.as_str();
                while let Some((parent, _)) = key.rsplit_once('.') {
                    if let Some(to) = targets.get(key) {
                        if from.id != to.id && emitted.insert(&to.id) {
                            emit(Relation {
                                from_id: from.id.clone(),
                                to_id: to.id.clone(),
                                kind: "RESOURCE_DEPENDS_ON".into(),
                                confidence: 0.85,
                                reason: "block references another block".into(),
                                relation_scope: "module".into(),
                                resolution: "exact".into(),
                                target_kind: "symbol".into(),
                                evidence: vec![Evidence::symbol(
                                    "hcl_reference",
                                    from,
                                    token.as_str(),
                                )],
                                ..Default::default()
                            });
                        }
                        break;
                    }
                    key = parent;
                }
            }
        }
    }
}

pub fn configs(file: &File, emit: &mut dyn FnMut(Relation)) {
    for s in file.symbols.iter().filter(|s| s.kind == "block") {
        emit(Relation {
            from_id: s.id.clone(),
            to_id: format!("external:config:{}", reference(&s.qualified_name)),
            kind: "CONFIGURES".into(),
            confidence: 0.9,
            reason: "HCL block declares configurable infrastructure".into(),
            relation_scope: "external".into(),
            resolution: "pattern".into(),
            target_kind: "config".into(),
            evidence: vec![Evidence::symbol(
                "hcl_block",
                s,
                &reference(&s.qualified_name),
            )],
            ..Default::default()
        });
    }
}
