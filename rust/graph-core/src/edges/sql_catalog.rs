//! SQL name resolution shared by the library and the family engine.
//! The catalog borrows only IDs and paths, independent of either symbol model.
use super::full_calls::sql::derived;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub id: &'a String,
    pub file_path: &'a str,
}

pub struct Declaration<'a> {
    pub target: Target<'a>,
    pub view: bool,
    pub source: std::borrow::Cow<'a, str>,
    pub qualified_name: &'a str,
}

impl Declaration<'_> {
    pub fn key(&self) -> Vec<String> {
        // Keep identifier boundaries until we emit evidence. "Sales.Orders"
        // is one table name, distinct from a schema-qualified "Sales"."Orders".
        // Signatures collapse whitespace even inside a quoted identifier.
        let signature = self.source.as_ref();
        let fallback = || {
            self.qualified_name
                .split('.')
                .map(str::to_ascii_lowercase)
                .collect()
        };
        let keyword = if self.view {
            re!(r"(?i)\bview\s+(?:if\s+not\s+exists\s+)?")
        } else {
            re!(r"(?i)\btable\s+(?:if\s+not\s+exists\s+)?")
        };
        let Some(header) = keyword.find(signature) else {
            return fallback();
        };
        let mut spelling = signature[header.end()..].trim_start();
        let mut parts = Vec::new();
        loop {
            let Some(token) =
                re!(r#"^(?:"(?:""|[^"])*"|`(?:``|[^`])*`|[^\s.("`]+)"#).find(spelling)
            else {
                return fallback();
            };
            let part = token.as_str();
            parts.push(if part.starts_with(['"', '`']) {
                part[1..part.len() - 1].to_owned()
            } else {
                part.strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(part)
                    .to_ascii_lowercase()
            });
            let Some(next) = spelling[token.end()..].trim_start().strip_prefix('.') else {
                break;
            };
            spelling = next.trim_start();
        }
        parts
    }
}

type Names<'a> = HashMap<Vec<String>, Option<Target<'a>>>;

#[derive(Default)]
pub struct Index<'a> {
    // An entry with no target is ambiguous. It still blocks test fallback.
    schema: Names<'a>,
    tests: Names<'a>,
}

/// Whether a file belongs to tests or to the data they load.
pub fn test_file(path: &str) -> bool {
    let mut directories = path.split('/').rev().skip(1);
    let base = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    base.ends_with("_test.sql")
        || base.ends_with("_spec.sql")
        || crate::syntax::js_scopes::specs::test_path(path)
        || directories.any(|d| {
            matches!(
                d.to_ascii_lowercase().as_str(),
                "fixture" | "fixtures" | "__fixtures__"
            )
        })
}

type Definitions<'a> = HashMap<Vec<String>, (bool, Option<Target<'a>>)>;

#[derive(Default)]
struct Builder<'a> {
    schema: Definitions<'a>,
    tests: Definitions<'a>,
}

impl<'a> Builder<'a> {
    fn add(&mut self, name: Vec<String>, target: Target<'a>) {
        let group = if test_file(target.file_path) {
            &mut self.tests
        } else {
            &mut self.schema
        };
        let migration = derived(target.file_path);
        // Prefer a unique canonical definition over migration copies.
        group
            .entry(name)
            .and_modify(|(derived, candidate)| {
                if *derived && !migration {
                    *derived = false;
                    *candidate = Some(target);
                } else if *derived == migration {
                    *candidate = None;
                }
            })
            .or_insert((migration, Some(target)));
    }

    fn finish(self) -> Index<'a> {
        Index {
            schema: names(self.schema),
            tests: names(self.tests),
        }
    }
}

impl<'a> Index<'a> {
    pub fn is_empty(&self) -> bool {
        self.schema.is_empty() && self.tests.is_empty()
    }

    pub fn get(&self, name: &[String], path: &str) -> Option<Target<'a>> {
        self.schema
            .get(name)
            .or_else(|| self.tests.get(name).filter(|_| test_file(path)))
            .copied()
            .flatten()
    }

    // A constraint belongs to one schema. Neither endpoint can be
    // supplied by the other, even when its name is unique there.
    fn constraint(&self, name: &[String], path: &str) -> Option<Target<'a>> {
        let group = if test_file(path) {
            &self.tests
        } else {
            &self.schema
        };
        group.get(name).copied().flatten()
    }

    // Build dialect-specific indexes from the resolved names. Folding must
    // preserve ambiguity, including collisions between different spellings.
    pub fn map_keys(&self, key: impl Fn(&[String]) -> Option<Vec<String>>) -> Self {
        let map = |source: &Names<'a>| {
            let mut result = Names::new();
            for (name, target) in source {
                if let Some(parts) = key(name) {
                    insert(&mut result, parts, *target);
                }
            }
            result
        };
        Self {
            schema: map(&self.schema),
            tests: map(&self.tests),
        }
    }
}

fn insert<'a>(index: &mut Names<'a>, name: Vec<String>, target: Option<Target<'a>>) {
    index
        .entry(name)
        .and_modify(|s| *s = None)
        .or_insert(target);
}

fn names(definitions: Definitions<'_>) -> Names<'_> {
    let mut index = Names::new();
    for (name, (_, target)) in definitions {
        if name.len() > 1 {
            insert(&mut index, name[name.len() - 1..].to_vec(), target);
        }
        insert(&mut index, name, target);
    }
    index
}

/// SQL reads can name views. Constraints and table mutations use only
/// the table namespace. Most inventories need just one index.
#[derive(Default)]
pub struct Catalog<'a> {
    tables: Index<'a>,
    queries: Option<Index<'a>>,
}

impl<'a> Catalog<'a> {
    pub fn new(declarations: impl Iterator<Item = Declaration<'a>> + Clone) -> Self {
        let views = declarations.clone().any(|d| d.view);
        let mut tables = Builder::default();
        let mut queries = views.then(Builder::default);
        for declaration in declarations {
            let key = declaration.key();
            if let Some(all) = &mut queries {
                all.add(key.clone(), declaration.target);
            }
            if !declaration.view {
                tables.add(key, declaration.target);
            }
        }
        Self {
            tables: tables.finish(),
            queries: queries.map(Builder::finish),
        }
    }

    pub fn reads(&self) -> &Index<'a> {
        self.queries.as_ref().unwrap_or(&self.tables)
    }

    pub fn lookup(&self, name: &[String], path: &str, kind: &str) -> Option<Target<'a>> {
        match kind {
            "sql_foreign_key" => self.tables.constraint(name, path),
            "sql_read" => self.reads().get(name, path),
            _ => self.tables.get(name, path),
        }
    }

    pub fn map_keys(&self, key: impl Fn(&[String]) -> Option<Vec<String>>) -> Self {
        Self {
            tables: self.tables.map_keys(&key),
            queries: self.queries.as_ref().map(|queries| queries.map_keys(key)),
        }
    }
}
