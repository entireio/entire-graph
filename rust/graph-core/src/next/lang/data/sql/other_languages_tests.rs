//! The binder that SQL has of its own sits in passes that all languages share.
//! The rows here were printed by the commit before it, f43594795.
use crate::model::{File, Inventory};

const ZIG: &str = "const std = @import(\"std\");
const Box = struct {
    v: i32,
    fn get(self: Box, n: i32) i32 { return helper(n); }
};
fn helper(n: i32) i32 { return n; }
fn sync(n: i32) i32 { return sync(n); }
pub fn run(n: i32) i32 { const v = helper(n); _ = sync(n); return v; }
";
const PYTHON: &str = "def helper(n):
    return n

def sync(n):
    return sync(n)

class Box:
    def sync(self, n):
        return sync(n)

def run(n):
    v = helper(n)
    sync(n)
    return v
";
const SQL: &str = "CREATE FUNCTION hr.helper() RETURNS int LANGUAGE sql AS $$ SELECT 1; $$;
CREATE FUNCTION other.helper() RETURNS int LANGUAGE sql AS $$ SELECT hr.helper(); $$;
CREATE TABLE hr.sync (id int);
CREATE VIEW hr.run AS SELECT id FROM hr.sync;
";

/// The relations of one kind that start in the two files.
fn rows(kind: &str, full: bool, sql: bool) -> Vec<String> {
    let mut inv = Inventory {
        full,
        files: [
            ("a.zig", "Zig", ZIG),
            ("b.py", "Python", PYTHON),
            ("c.sql", "SQL", SQL),
        ]
        .into_iter()
        .filter(|(_, language, _)| sql || *language != "SQL")
        .map(|(path, language, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: language.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut rows = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == kind && !r.from_id.contains("c.sql") && !r.to_id.contains("c.sql") {
                let end = |id: &str| id.rsplit(':').next().unwrap_or_default().to_owned();
                let side = if r.from_id.contains("a.zig") {
                    "zig"
                } else {
                    "py"
                };
                let (from, to) = (end(&r.from_id), end(&r.to_id));
                let kinds: Vec<_> = r.evidence.iter().map(|e| e.kind.to_string()).collect();
                rows.push(format!(
                    "{side} {from} {to} {} {} {}",
                    r.resolution,
                    r.confidence,
                    kinds.join(",")
                ));
            }
        },
        None,
    );
    rows
}

// full_calls.rs: only SQL leaves the shared call scan.
#[test]
fn calls_of_other_languages_stay() {
    assert_eq!(rows("CALLS", true, false), FULL_CALLS);
    assert_eq!(rows("CALLS", false, false), FAST_CALLS);
}

// flows.rs: recursion still has no flow in other languages.
#[test]
fn flows_of_other_languages_stay() {
    assert_eq!(rows("DATA_FLOWS", true, false), FLOWS);
}

// workspace.rs: the index of SQL names is not seen by other languages.
#[test]
fn sql_files_change_nothing_for_other_languages() {
    for (kind, expected) in [
        ("CALLS", FULL_CALLS),
        ("DATA_FLOWS", FLOWS),
        ("USES_TYPE", TYPES),
    ] {
        assert_eq!(rows(kind, true, true), expected, "{kind}");
        assert_eq!(rows(kind, true, false), expected, "{kind}");
    }
    assert_eq!(rows("CALLS", false, true), FAST_CALLS);
}

const FULL_CALLS: &[&str] = &[
    "zig Box.get helper exact 0.92 call_site",
    "zig run helper exact 0.92 call_site",
    "zig run sync exact 0.92 call_site",
    "py Box.sync sync exact 0.92 call_site",
    "py run helper exact 0.92 call_site",
    "py run sync exact 0.92 call_site",
];
const FAST_CALLS: &[&str] = &[
    "zig Box.get helper exact 0.92 ",
    "zig run helper exact 0.92 ",
    "zig run sync exact 0.92 ",
    "py Box.sync sync exact 0.92 ",
    "py run helper exact 0.92 ",
    "py run sync exact 0.92 ",
];
const FLOWS: &[&str] = &[
    "zig Box.get helper exact 0.7 argument_forward_flow",
    "zig helper Box.get exact 0.75 return_flow",
    "zig run helper exact 0.7 argument_forward_flow",
    "zig run sync exact 0.7 argument_forward_flow",
    "py run helper exact 0.7 argument_forward_flow",
    "py helper run exact 0.75 assigned_return_flow",
];
const TYPES: &[&str] = &["zig Box.get Box exact 0.85 signature"];
