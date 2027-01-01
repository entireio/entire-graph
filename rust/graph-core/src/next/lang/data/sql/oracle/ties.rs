//! Which declarations in a package or type specification have their definition in
//! a body. The two are often in separate files, such as `shop.pks` and `shop.pkb`.
use super::passes::Pass;
use super::{is, File, Inventory, Reader, SqlDialect, METHOD_MODIFIERS};
use crate::model::{Evidence, Relation, Symbol};
use std::collections::HashMap;

/// The ids of a definition in a body and of its declaration in the specification.
#[derive(Debug, PartialEq)]
pub(super) struct Tie<'a> {
    pub definition: &'a str,
    pub declaration: &'a str,
}

/// The ties of one repository, as a pass of the linker.
struct Ties<'a> {
    ties: Vec<Tie<'a>>,
    declarations: HashMap<&'a str, &'a Symbol>,
}

fn oracle(f: &File) -> bool {
    !f.skip && f.language == "SQL" && f.sql().dialect == SqlDialect::Oracle
}

pub(crate) fn start<'a>(inv: &'a Inventory) -> Box<dyn Pass + 'a> {
    let files: Vec<_> = inv.files.iter().filter(|f| oracle(f)).collect();
    let ties = ties(&files);
    let symbols: HashMap<_, _> = files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s))
        .collect();
    let declarations = ties
        .iter()
        .filter_map(|t| Some((t.declaration, *symbols.get(t.declaration)?)))
        .collect();
    Box::new(Ties { ties, declarations })
}

/// What `ties` reads from a file besides its symbols: parameters can be on any line.
pub(crate) fn stamp(f: &File) -> Option<Vec<u8>> {
    let mut text = String::new();
    for s in oracle(f).then_some(&f.symbols)? {
        let Some(source) = f.content.get(s.source_start_byte..s.source_end_byte) else {
            continue;
        };
        let read = match s.kind.as_str() {
            "module" | "type" => unit(source).map(|(name, body)| format!("{name} {body}")),
            "function" if !s.container_id.is_empty() => heading(source),
            _ => None,
        };
        text.extend(read.into_iter().chain(["\n".to_owned()]));
    }
    Some(text.into_bytes())
}

impl Pass for Ties<'_> {
    fn resolve(&self, f: &File, emit: &mut dyn FnMut(Relation)) {
        for s in &f.symbols {
            let tie = self
                .ties
                .binary_search_by_key(&s.id.as_str(), |t| t.definition);
            let Some(to) = tie
                .ok()
                .and_then(|i| self.declarations.get(self.ties[i].declaration))
            else {
                continue;
            };
            let local = to.file_path == s.file_path;
            emit(Relation {
                record_type: "relation",
                from_id: s.id.clone(),
                to_id: to.id.clone(),
                kind: "IMPLEMENTS".into(),
                confidence: 0.95,
                reason: "Oracle definition of a specification".into(),
                relation_scope: if local { "file" } else { "workspace" }.into(),
                resolution: "exact".into(),
                target_kind: "symbol".into(),
                provenance: "EXTRACTED".into(),
                evidence: vec![Evidence::new(
                    "sql_body",
                    &f.path,
                    s.start_line,
                    s.start_line,
                    &s.qualified_name,
                )],
                ..Default::default()
            });
        }
    }

    fn target<'c>(&self, candidates: &[&'c str]) -> Option<&'c str> {
        target(&self.ties, candidates)
    }
}

struct Unit<'a> {
    id: &'a str,
    file: usize,
    /// Its routines as their name and parameters.
    members: Vec<(String, &'a str)>,
}

/// Tie each body to its specification if only one can be meant. Scripts for
/// several versions of a schema can repeat a package.
pub(super) fn ties<'a>(files: &[&'a File]) -> Vec<Tie<'a>> {
    // The specifications and bodies of each name.
    let mut units: HashMap<(bool, String), [Vec<Unit>; 2]> = HashMap::new();
    for (file, f) in files.iter().enumerate() {
        for s in &f.symbols {
            if s.kind != "module" && s.kind != "type" {
                continue;
            }
            let Some(text) = f.content.get(s.source_start_byte..s.source_end_byte) else {
                continue;
            };
            let Some((name, body)) = unit(text) else {
                continue;
            };
            let members = f
                .symbols
                .iter()
                .filter(|m| m.kind == "function" && m.container_id == s.id.as_str())
                .filter_map(|m| {
                    let text = f.content.get(m.source_start_byte..m.source_end_byte)?;
                    Some((heading(text)?, m.id.as_str()))
                })
                .collect();
            let both = units.entry((s.kind == "module", name)).or_default();
            both[usize::from(body)].push(Unit {
                id: &s.id,
                file,
                members,
            });
        }
    }
    let mut found = Vec::new();
    for [specifications, bodies] in units.values() {
        for body in bodies {
            let mut near = specifications.iter().filter(|s| s.file == body.file);
            let specification = match (near.next(), near.next()) {
                (Some(one), None) => one,
                (None, _) if specifications.len() == 1 && bodies.len() == 1 => &specifications[0],
                _ => continue,
            };
            found.push(Tie {
                definition: body.id,
                declaration: specification.id,
            });
            for (heading, id) in &body.members {
                let same = |unit: &Unit<'a>| {
                    let mut ids = unit.members.iter().filter(|(h, _)| h == heading);
                    ids.next().filter(|_| ids.next().is_none()).map(|m| m.1)
                };
                if let (Some(declaration), Some(_)) = (same(specification), same(body)) {
                    found.push(Tie {
                        definition: id,
                        declaration,
                    });
                }
            }
        }
    }
    found.sort_by_key(|t| t.definition);
    found
}

/// The target of a call for which a name has these candidates: the definition in
/// the body. A candidate without a body, such as one in a wrapped package, stays.
pub(super) fn target<'a>(ties: &[Tie], candidates: &[&'a str]) -> Option<&'a str> {
    let mut left = candidates.iter().filter(|id| {
        !ties
            .iter()
            .any(|t| t.declaration == **id && candidates.contains(&t.definition))
    });
    left.next().filter(|_| left.next().is_none()).copied()
}

/// The folded name of a package or type and whether this is its body.
fn unit(text: &[u8]) -> Option<(String, bool)> {
    let mut r = Reader::new(text);
    let (kind, _) = r.plsql()?;
    let body = r.on(kind + 1, &["body"]);
    let mut i = kind + 1 + usize::from(body);
    while r.on(i, &["if", "not", "exists"]) {
        i += 1;
    }
    let (parts, _) = r.path(i)?;
    let name: Vec<_> = parts.iter().map(|&t| r.folded(t)).collect();
    Some((name.join("."), body))
}

/// The name and parameters of a routine, which the body has to repeat. Only the
/// specification has to hold the default values.
fn heading(text: &[u8]) -> Option<String> {
    let mut r = Reader::new(text);
    let mut i = 0;
    while r.on(i, METHOD_MODIFIERS) {
        i += 1;
    }
    let mut parts = vec![r.folded(r.tokens.get(i).copied()?)];
    i += 1;
    let name = r.fill(i)?;
    parts.push(r.folded(name));
    i += 1;
    let end = if r.on(i, &["("]) { r.group(i)? } else { i };
    let mut depth = 0;
    let mut default = false;
    while i < end {
        let t = r.fill(i)?;
        let word = r.folded(t);
        depth += i32::from(word == "(") - i32::from(word == ")");
        default |= is(word.as_bytes(), &[":=", "default"]);
        default &= !(depth == 1 && word == "," || depth == 0);
        // `IN` is the default mode.
        if !default && word != "in" {
            parts.push(word);
        }
        i += 1;
    }
    Some(parts.join(" "))
}
