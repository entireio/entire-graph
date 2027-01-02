//! What the linker does for every dialect, and the hooks around it. A small
//! reader stands in for a dialect's: `kind name { ... }` declares a symbol,
//! FROM and REFERENCES use a table, and `name(` calls.
use super::super::{dialects, names, shared, tables, Entity, SqlRules, TableSites};
use super::*;

fn declarations(src: &str) -> Vec<Entity> {
    let mut entities = Vec::new();
    let mut open: Vec<(usize, &str, &str)> = Vec::new();
    let words = crate::next::pattern::Regex::new(r#"(\w+) ([\w."]+) \{|\}"#);
    for c in words.captures_iter(src) {
        let all = c.get(0).expect("match");
        if let (Some(kind), Some(name)) = (c.get(1), c.get(2)) {
            open.push((all.start(), kind.as_str(), name.as_str()));
            continue;
        }
        let (start, kind, name) = open.pop().expect("open");
        let around = open.iter().map(|o| o.2).chain([name]);
        let name = around.collect::<Vec<_>>().join(".").replace('"', "");
        let entity = shared::entity(src.as_bytes(), start, all.end(), kind, name);
        entities.push((start, entity));
    }
    entities.sort_by_key(|e| e.0);
    entities.into_iter().map(|e| e.1).collect()
}

const RULES: SqlRules = SqlRules {
    tables: Some(|src| {
        let words = crate::next::pattern::Regex::new(r"(FROM|REFERENCES) ");
        let text = std::str::from_utf8(src).expect("text");
        let site = |m: regex::Match<'_>| tables::Site {
            offset: m.end(),
            line: 1,
            table: vec![],
            kind: if m.as_str() == "FROM " {
                "sql_read"
            } else {
                "sql_foreign_key"
            },
            alter: None,
        };
        TableSites {
            sites: words.find_iter(text).map(site).collect(),
            ..TableSites::default()
        }
    }),
    ..SqlRules::DEFAULT
};
static READER: SqlRules = RULES;

/// Calls, table uses and what a pass adds, as `user verb used`.
fn edges(rules: &'static SqlRules, files: &[(&str, &str)], full: bool) -> Vec<String> {
    let _reset = dialects::Reset;
    dialects::HOOKS.set(Some(rules));
    let mut inv = Inventory {
        full,
        files: files
            .iter()
            .map(|(path, sql)| File {
                id: format!("file:{path}"),
                path: (*path).into(),
                language: "SQL".into(),
                content: sql.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    for f in &mut inv.files {
        let text = String::from_utf8_lossy(&f.content).into_owned();
        f.symbols = crate::symbols::records(&inv.key, f, declarations(&text));
    }
    declare(&mut inv);
    let end = |id: &str| {
        let symbol = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .find(|s| s.id == id);
        symbol.map_or(id.to_owned(), |s| {
            format!("{} {}", s.kind, s.qualified_name)
        })
    };
    let names: std::collections::HashMap<String, String> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.clone(), end(&s.id)))
        .collect();
    let mut rows = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            let end = |id: &String| names.get(id).unwrap_or(id).clone();
            let verb = match r.kind.as_str() {
                "CALLS" => "calls",
                "USES_TYPE" => "uses",
                "IMPLEMENTS" => "implements",
                _ => return,
            };
            rows.push(format!("{} {verb} {}", end(&r.from_id), end(&r.to_id)));
        },
        None,
    );
    rows.sort();
    rows
}

#[test]
fn a_table_use_belongs_to_the_innermost_symbol_of_any_kind() {
    let sql = "table t { } table u { } index i { FROM t } event e { FROM t } policy y { FROM t }
module m { FROM t function f { FROM t function g { FROM t } FROM u } }
function k { REFERENCES t table w { REFERENCES u } }";
    assert_eq!(
        edges(&READER, &[("a.sql", sql)], true),
        [
            "event e uses table t",
            "file:a.sql uses table t",
            "function k uses table t",
            "function m.f uses table t",
            "function m.f uses table u",
            "function m.f.g uses table t",
            "index i uses table t",
            "policy y uses table t",
            "table k.w uses table u",
        ]
    );
}

#[test]
fn nested_routines_keep_their_calls() {
    let sql = "function h { } function f { function g { h() } g() } function other { g() }
module m { function h { } function f { function g { h() } g() } }";
    for full in [false, true] {
        assert_eq!(
            edges(&READER, &[("a.sql", sql)], full),
            [
                "function f calls function f.g",
                "function f.g calls function h",
                "function m.f calls function m.f.g",
                "function m.f.g calls function m.h",
            ]
        );
    }
}

#[test]
fn symbols_of_another_kind_can_share_the_name_they_call() {
    let sql = "function a.h { } view a.h { a.h() } trigger h { a.h() } function a.r { a.r() }";
    assert_eq!(
        edges(&READER, &[("a.sql", sql)], false),
        [
            "trigger h calls function a.h",
            "view a.h calls function a.h"
        ]
    );
}

#[test]
fn a_table_defined_twice_is_the_one_in_the_same_file() {
    let (table, view) = ("table t { }", "view v { FROM t }");
    let both = format!("{table} {view}");
    let bind = |files: &[(&str, &str)]| edges(&READER, files, true).len();
    assert_eq!(bind(&[("a.sql", &both), ("b.sql", table)]), 1);
    assert_eq!(
        bind(&[("a.sql", table), ("b.sql", table), ("c.sql", view)]),
        0
    );
    assert_eq!(bind(&[("a.sql", &format!("{both} {table}"))]), 0);
    // A schema decides first, and then the file.
    let (x, y) = ("table x.t { }", "table y.t { }");
    assert_eq!(bind(&[("a.sql", &format!("{x} {view}")), ("b.sql", y)]), 1);
    assert_eq!(
        bind(&[
            ("a.sql", &format!("{x} view v {{ FROM y.t }}")),
            ("b.sql", y)
        ]),
        1
    );
    assert_eq!(bind(&[("a.sql", &format!("{x} {y} {view}"))]), 0);
}

// Oracle supplies dbms_lock. Only a repository that has one of its own can
// bind the call, so no reader has to leave such names out.
#[test]
fn a_package_of_the_repository_can_have_a_supplied_name() {
    let run = ("a.sql", "function run { dbms_lock.sleep() }");
    let own = ("b.sql", "module dbms_lock { function sleep { } }");
    assert_eq!(
        edges(&READER, &[run, own], false),
        ["function run calls function dbms_lock.sleep"]
    );
    assert!(edges(&READER, &[run, ("b.sql", "function sleep { }")], true).is_empty());
}

#[test]
fn names_follow_the_hooks_of_the_dialect() {
    static FOLDS: SqlRules = SqlRules {
        fold: Some(|part| part.trim_matches('"').to_lowercase()),
        declared_name: Some(|text, name| {
            assert!(text.contains('{') && !name.is_empty());
            text.strip_prefix("table of_")
                .map(|_| vec!["\"Real\"".into()])
        }),
        ..RULES
    };
    let sql = "table \"T\" { } table of_x { } view v { FROM t } view w { FROM real }";
    let found = ["view v uses table T", "view w uses table of_x"];
    assert_eq!(edges(&FOLDS, &[("postgresql/a.sql", sql)], true), found);
    assert!(edges(&READER, &[("postgresql/a.sql", sql)], true).is_empty());
}

/// Ties a body to its specification by the words `of` and `spec`.
struct Ties<'a>(Vec<(&'a str, &'a str)>);

impl Pass for Ties<'_> {
    fn resolve(&self, f: &File, emit: &mut dyn FnMut(Relation)) {
        for (body, spec) in &self.0 {
            if f.symbols.iter().any(|s| s.id == *body) {
                for kind in ["IMPLEMENTS", "USES_TYPE"] {
                    emit(Relation {
                        from_id: (*body).into(),
                        to_id: (*spec).into(),
                        kind: kind.into(),
                        ..Default::default()
                    });
                }
            }
        }
    }

    fn target<'c>(&self, candidates: &[&'c str]) -> Option<&'c str> {
        let body = |id: &&&str| self.0.iter().any(|(body, _)| body == *id);
        candidates.iter().find(body).copied()
    }
}

fn ties<'a>(inv: &'a Inventory) -> Box<dyn Pass + 'a> {
    let routine = |file: usize| inv.files[file].symbols.iter().find(|s| s.name == "f");
    let tie = routine(0).zip(routine(1));
    Box::new(Ties(
        tie.map(|(b, s)| (b.id.as_str(), s.id.as_str()))
            .into_iter()
            .collect(),
    ))
}

#[test]
fn a_pass_adds_symbols_relations_and_a_choice_of_target() {
    let files = [
        ("body.sql", "module m { function f { } }"),
        ("spec.sql", "module m { function f { } }"),
        ("use.sql", "function run { m.f() }"),
    ];
    assert!(edges(&READER, &files, true).is_empty(), "two candidates");
    HOOKS.set(Some(Passes {
        start: Some(ties),
        declare: Some(|inv| {
            inv.key = "declared".into();
            let Some(first) = inv.files.get(2).and_then(|f| f.symbols.first()).cloned() else {
                return;
            };
            let id = format!("{}2", first.id);
            inv.files[2]
                .symbols
                .push(crate::model::Symbol { id, ..first });
        }),
        stamp: Some(|f| Some(f.content.clone())),
    }));
    let (fast, full) = (edges(&READER, &files, false), edges(&READER, &files, true));
    let mut read = Inventory::default();
    crate::populate(&mut read);
    let stamp = stamps(&File {
        content: b"x".to_vec(),
        ..Default::default()
    })
    .next();
    HOOKS.set(None);
    let implements = "function m.f implements function m.f";
    let calls = "function run calls function m.f";
    // `declare` made a second caller.
    assert_eq!(fast, [implements, calls, calls]);
    assert_eq!(
        full,
        [implements, "function m.f uses function m.f", calls, calls]
    );
    assert_eq!(read.key, "declared");
    assert_eq!(stamp.as_deref(), Some(&b"x"[..]));
    assert!(PASSES.iter().all(|p| p.start.is_some()) && Passes::NONE.start.is_none());
}

// `names::sites` owns the calls without parentheses. A reader that marks them
// as well marks the same name, and one name is one call.
#[test]
fn a_call_that_the_reader_marks_too_is_found_once() {
    static MARKS: SqlRules = SqlRules {
        call_forms: |src, code| {
            for (at, _) in src.match_indices("h;") {
                code[at + 1] = b'(';
            }
        },
        ..RULES
    };
    let _reset = dialects::Reset;
    let file = |path: &str| File {
        path: path.into(),
        ..Default::default()
    };
    for (path, sql) in [
        ("sqlserver/a.sql", "EXEC h;"),
        ("mysql/a.sql", "CALL h;"),
        ("oracle/a.sql", "BEGIN h; END;"),
    ] {
        for rules in [&READER, &MARKS] {
            dialects::HOOKS.set(Some(rules));
            let f = file(path);
            let code = super::super::calls(&f, sql);
            let sites = names::sites(&code, &names::rules(&f));
            let found: Vec<_> = sites.iter().map(|p| (p.last(), p.start)).collect();
            assert_eq!(
                found,
                [("h", sql.find("h;").expect("call"))],
                "{path} {code}"
            );
        }
    }
}

#[test]
fn a_site_at_an_alias_uses_the_table_behind_it() {
    static ALIAS: SqlRules = SqlRules {
        tables: Some(|src| {
            let text = std::str::from_utf8(src).expect("text");
            TableSites {
                sites: vec![tables::Site {
                    offset: text.find("o SET").expect("alias"),
                    line: 1,
                    table: vec!["dbo".into(), "orders".into()],
                    kind: "sql_write",
                    alter: None,
                }],
                ..TableSites::default()
            }
        }),
        ..SqlRules::DEFAULT
    };
    let sql =
        "table o { } table dbo.Orders { } function f { UPDATE o SET a = 1 FROM dbo.Orders o }";
    let found = edges(&ALIAS, &[("sqlserver/a.sql", sql)], true);
    assert_eq!(found, ["function f uses table dbo.Orders"]);
}
