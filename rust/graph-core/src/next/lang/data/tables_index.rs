//! A SQL table defines the row type consumed by a view, constraint or query.
//! Use the full profile's existing type-dependency family so impact follows it.
//! File endpoints own standalone statements, as for package initializers.
use super::*;
use crate::syntax::sql_names::{self as names, Path, Rules, Use};
use full_calls::sql::Names;

fn table_key(table: &Symbol, file: &File) -> Vec<String> {
    // Keep identifier boundaries until we emit evidence. "Sales.Orders"
    // is one table name, distinct from a schema-qualified "Sales"."Orders".
    // Signatures collapse whitespace even inside a quoted identifier.
    let source = file
        .content
        .get(table.source_start_byte..table.source_end_byte)
        .filter(|text| !text.is_empty())
        .and_then(|text| std::str::from_utf8(text).ok())
        .unwrap_or(&table.signature);
    let signature = crate::syntax::sql_tables::declaration_text(file, source);
    let fallback = || {
        table
            .qualified_name
            .split('.')
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let keyword = if table.kind == "view" {
        re!(r"(?i)\bview\s+(?:if\s+not\s+exists\s+)?")
    } else {
        re!(r"(?i)\btable\s+(?:if\s+not\s+exists\s+)?")
    };
    let Some(header) = keyword.find(&signature) else {
        return fallback();
    };
    let mut spelling = signature[header.end()..].trim_start();
    let mut parts = Vec::new();
    loop {
        let Some(token) = re!(r#"^(?:"(?:""|[^"])*"|`(?:``|[^`])*`|[^\s.("`]+)"#).find(spelling)
        else {
            return fallback();
        };
        let part = token.as_str();
        parts.push(if part.starts_with(['"', '`']) {
            part[1..part.len() - 1].to_owned()
        } else {
            part.to_ascii_lowercase()
        });
        let Some(next) = spelling[token.end()..].trim_start().strip_prefix('.') else {
            break;
        };
        spelling = next.trim_start();
    }
    parts
}

fn canonical<'a>(mut found: Vec<&'a Symbol>) -> Option<&'a Symbol> {
    let derived = |s: &&Symbol| full_calls::sql::derived(&s.file_path);
    if !found.iter().all(derived) {
        found.retain(|s| !derived(s));
    }
    match found.as_slice() {
        [one] => Some(one),
        _ => None,
    }
}

/// The name in each ALTER TABLE, in order.
fn alter_tables(f: &File, rules: &Rules) -> Vec<Path> {
    re!(r"(?i)\balter\s+table\s+(?:if\s+exists\s+)?(?:only\s+)?")
        .find_iter(&crate::syntax::sql_tables::declaration_text(
            f,
            &String::from_utf8_lossy(&f.content),
        ))
        .filter_map(|m| names::path_at(&f.content, m.end(), &rules.tables()))
        .collect()
}

fn sqlite_source(file: &File) -> bool {
    file.sqlite()
}

/// How well a name decides which table it means.
#[derive(Clone, Copy, PartialEq)]
enum Trust {
    /// By its whole name.
    Sure,
    /// By the name alone, in the schemas that it can mean.
    Name,
    /// The name has a schema, and the only definition states none.
    Guess,
}

#[derive(Default)]
pub(super) struct Tables<'a> {
    // Binds whole names when SQL is selected. The maps below are then
    // empty: they keep the original binding for every other selection.
    exact: Option<&'a Names<'a>>,
    // None means ambiguous. Do not guess a search_path across schema files.
    names: HashMap<Vec<String>, Option<&'a Symbol>>,
    sqlite_names: HashMap<Vec<String>, Option<&'a Symbol>>,
}

impl<'a> Tables<'a> {
    pub(super) fn new(inv: &'a Inventory, exact: &'a Names<'a>) -> Self {
        let mut index = Self::default();
        if crate::next::use_family("SQL") {
            index.exact = Some(exact);
            return index;
        }
        // Prefer a unique canonical definition over copies in migrations.
        // Short-name resolution still has to consider every distinct schema.
        let mut definitions = HashMap::new();
        for (file, table) in inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language == "SQL")
            .flat_map(|f| {
                f.symbols
                    .iter()
                    .filter(|s| s.kind == "table")
                    .map(move |s| (f, s))
            })
        {
            let name = table_key(table, file);
            let migration = full_calls::sql::derived(&table.file_path);
            definitions
                .entry(name)
                .and_modify(|(derived, candidate)| {
                    if *derived && !migration {
                        *derived = false;
                        *candidate = Some(table);
                    } else if *derived == migration {
                        *candidate = None;
                    }
                })
                .or_insert((migration, Some(table)));
        }
        for (name, (_, candidate)) in definitions {
            if name.len() > 1 {
                index
                    .names
                    .entry(name[name.len() - 1..].to_vec())
                    .and_modify(|s| *s = None)
                    .or_insert(candidate);
            }
            index
                .names
                .entry(name)
                .and_modify(|s| *s = None)
                .or_insert(candidate);
        }
        if inv
            .files
            .iter()
            .any(|f| f.language == "SQL" && sqlite_source(f))
        {
            for (name, target) in &index.names {
                let folded = name.iter().map(|p| p.to_ascii_lowercase()).collect();
                index
                    .sqlite_names
                    .entry(folded)
                    .and_modify(|s| *s = None)
                    .or_insert(*target);
            }
        }
        index
    }

    // SQLite treats quoted and bare identifiers alike. Generic SQL must
    // still distinguish a quoted "Sales" from bare sales. Only use this
    // index for files explicitly marked as SQLite.
    fn lookup(&self, file: &File, parts: &[String]) -> Option<&'a Symbol> {
        if sqlite_source(file) {
            let folded: Vec<_> = parts.iter().map(|p| p.to_ascii_lowercase()).collect();
            self.sqlite_names.get(&folded).copied().flatten()
        } else {
            self.names.get(parts).copied().flatten()
        }
    }

    /// The one table or view that `path` names. Prefer a canonical definition
    /// to its copies in migrations, and do not guess between two of either.
    /// Every dialect looks names up here: an end of the whole name is enough
    /// (`shop.orders` for `acme.shop.orders`), the default schema can be left
    /// out on either side, and synonyms and aliases lead to what they name.
    fn exact(
        names: &Names<'a>,
        path: &Path,
        place: Use<'_>,
        rules: &Rules,
        views: bool,
    ) -> Option<(&'a Symbol, Trust)> {
        if path.broken {
            return None;
        }
        let wanted = |d: &names::Def<'_>| {
            !d.skip && (d.symbol.kind == "table" || views && d.symbol.kind == "view")
        };
        let found = names.find(&path.parts, place, rules, &wanted);
        let trust = |found: &names::Found<'_, 'a>| match (found.guess, found.sure) {
            (true, _) => Trust::Guess,
            (_, sure) if sure && path.parts.len() > 1 => Trust::Sure,
            _ => Trust::Name,
        };
        let one = canonical(found.defs.iter().map(|d| d.symbol).collect());
        one.map(|s| (s, trust(&found))).or_else(|| {
            // Several files can define the name. The one in the same file is
            // meant, if it is the only one there that the name can mean.
            let found = names.find_here(&path.parts, place, rules, &wanted);
            match found.defs[..] {
                [one] => Some((one.symbol, trust(&found))),
                _ => None,
            }
        })
    }

    pub(super) fn resolve(
        &self,
        f: &File,
        emit: &mut dyn FnMut(Relation),
    ) -> Result<(), Diagnostic> {
        if self.names.is_empty() && self.exact.is_none() {
            return Ok(());
        }
        let owners = names::Owners::new(f);
        let rules = names::rules(f);
        let undetermined = f.sql().dialect == crate::syntax::SqlDialect::Generic;
        let alters = std::cell::OnceCell::new();
        let mut edges = Vec::<Relation>::new();
        let mut seen = HashMap::new();
        crate::syntax::sql_tables::references(f, |site| {
            let owner = owners.at(site.offset);
            let torn = |names: &Names<'_>| names.def(owner?).map(|d| d.torn);
            if self.exact.and_then(torn) == Some(true) {
                return;
            }
            let (target, altered, text) = if let Some(index) = self.exact {
                // An undetermined file can hold the trigger form that only
                // SQLite has. Its header is in no other reader.
                let header = site.kind == "sql_trigger_table";
                let sqlite = header && undetermined;
                let rules = if sqlite { names::sqlite_rules() } else { rules };
                let Some(path) = names::path_at(&f.content, site.offset, &rules.tables()) else {
                    return;
                };
                let path = path.meant(&site.table);
                if path.torn(&f.content) || rules.remote(&f.content, &path) {
                    return;
                }
                let place = Use {
                    file: &f.path,
                    at: site.offset,
                    owner,
                };
                let altered = site.alter.as_ref().and_then(|_| {
                    let alters = alters.get_or_init(|| alter_tables(f, &rules));
                    let i = alters.partition_point(|p: &Path| p.start <= site.offset);
                    // ATTACH PARTITION makes the table it names depend on this one.
                    let owner = alters[..i].last()?.clone().meant(site.alter.as_ref()?);
                    Self::exact(index, &owner, place, &rules, false)
                });
                let shown = path.parts.iter().map(|s| {
                    if s.quote == 0 {
                        s.text.to_ascii_lowercase()
                    } else {
                        s.text.clone()
                    }
                });
                // A key refers to a table. Anything else can read a view.
                let views = site.kind != "sql_foreign_key";
                let mut target = Self::exact(index, &path, place, &rules, views);
                if target.is_none() && !header {
                    // A script can define a view over the table it replaces.
                    target = Self::exact(index, &path, place, &rules, false);
                }
                (
                    target,
                    altered.map(|(s, _)| s),
                    shown.collect::<Vec<_>>().join("."),
                )
            } else {
                let trust = if site.table.len() > 1 {
                    Trust::Sure
                } else {
                    Trust::Name
                };
                (
                    self.lookup(f, &site.table).map(|s| (s, trust)),
                    site.alter.as_ref().and_then(|alter| self.lookup(f, alter)),
                    site.table.join("."),
                )
            };
            let Some((target, trust)) = target else {
                return;
            };
            let (from, path) = if site.alter.is_some() {
                let Some(owner) = altered else {
                    return;
                };
                (&owner.id, owner.file_path.as_str())
            } else {
                // A migration may repeat a canonical table's self-reference.
                let itself = |s: &Symbol| match self.exact {
                    Some(index) => {
                        let twins = index.twins(s, &rules, false);
                        canonical(twins.iter().map(|d| d.symbol).collect())
                    }
                    None => self.lookup(f, &table_key(s, f)),
                };
                if site.kind == "sql_foreign_key"
                    && owner.is_none_or(|s| match s.kind.as_str() {
                        "table" => itself(s).is_some_and(|t| t.id == target.id),
                        // A routine can create the table that holds the key.
                        _ => self.exact.is_none(),
                    })
                {
                    return;
                }
                (owner.map_or(&f.id, |s| &s.id), f.path.as_str())
            };
            if from == &target.id {
                return;
            }
            let index = *seen.entry((from, &target.id)).or_insert_with(|| {
                edges.push(Relation {
                    record_type: "relation",
                    from_id: from.clone(),
                    to_id: target.id.clone(),
                    kind: "USES_TYPE".into(),
                    confidence: match trust {
                        Trust::Sure => 0.95,
                        Trust::Name => 0.8,
                        Trust::Guess => 0.6,
                    },
                    reason: "SQL table dependency".into(),
                    relation_scope: if path == target.file_path.as_str() {
                        "file"
                    } else if directory(path) == directory(&target.file_path) {
                        "module"
                    } else {
                        "workspace"
                    }
                    .into(),
                    resolution: if trust == Trust::Sure {
                        "exact"
                    } else {
                        "name_only"
                    }
                    .into(),
                    target_kind: "symbol".into(),
                    provenance: "EXTRACTED".into(),
                    ..Default::default()
                });
                edges.len() - 1
            });
            append_evidence(
                &mut edges[index],
                Evidence::new(site.kind, &f.path, site.line, site.line, &text),
            );
        })?;
        edges.into_iter().for_each(emit);
        Ok(())
    }
}

#[test]
fn sqlite_folds_quoted_identifiers_without_changing_standard_sql() {
    for (path, count) in [
        ("schema.sqlite.sql", 1),
        ("schema.sql", 0),
        ("sqlite/schema.sql", 1),
    ] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "SQL".into(),
                content: br#"CREATE TABLE Orders (id integer);
CREATE VIEW summary AS SELECT id FROM "OrDerS";"#
                    .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        Tables::new(&inv, &Names::new(&inv))
            .resolve(&inv.files[0], &mut |r| edges.push(r))
            .expect("SQL references");
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), count, "{path} {edges:?}");
        if let Some(edge) = edges.first() {
            assert!(edge.from_id.ends_with(":summary") && edge.to_id.ends_with(":Orders"));
        }
    }
}

// Content detects SQLite in files that the path rule never covered. They gain
// its folding, and keep a name that only its exact spelling can resolve.
#[test]
fn sqlite_by_content_folds_and_keeps_exact_names() {
    for (sql, target) in [
        ("CREATE TABLE Orders (id int); CREATE VIEW v AS SELECT 1 FROM \"OrDerS\";", "Orders"),
        (
            "CREATE TABLE a (id int); CREATE TABLE \"A\" (id int); CREATE VIEW v AS SELECT 1 FROM a;",
            "a",
        ),
    ] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "file:schema.sql".into(),
                path: "schema.sql".into(),
                language: "SQL".into(),
                content: format!("PRAGMA foreign_keys = ON;\n{sql}").into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        assert!(Tables::new(&inv, &Names::new(&inv))
            .resolve(&inv.files[0], &mut |r| edges.push(r))
            .is_ok());
        assert_eq!(edges.len(), 1, "{sql}: {edges:?}");
        assert!(edges[0].to_id.ends_with(&format!(":{target}")), "{edges:?}");
    }
}

#[test]
fn sqlite_instead_of_trigger_targets_the_view_in_its_schema() {
    for (extra, count) in [
        ("", 1),
        ("CREATE VIEW other.orders AS SELECT 1;", 1),
        ("CREATE TABLE ORDERS (id INT);", 0),
    ] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "file:model.sql".into(),
                path: "model.sql".into(),
                language: "SQL".into(),
                content: format!(
                    r#"CREATE VIEW Orders AS SELECT 1;
{extra}
CREATE TRIGGER monitor INSTEAD OF DELETE ON "oRDers" BEGIN SELECT 1; END;"#
                )
                .into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        assert!(Tables::new(&inv, &Names::new(&inv))
            .resolve(&inv.files[0], &mut |r| edges.push(r))
            .is_ok());
        assert_eq!(edges.len(), count, "{edges:?}");
        if let Some(edge) = edges.first() {
            assert!(edge.from_id.ends_with(":monitor") && edge.to_id.ends_with(":Orders"));
        }
    }
}
