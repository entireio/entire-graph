
use std::collections::BTreeSet;

fn rows(files: &[(&str, &str)], full: bool) -> Vec<crate::model::Relation> {
    let (rows, failures) = rows_and_failures(files, full);
    assert!(failures.is_empty(), "{failures:?}");
    rows
}

fn rows_and_failures(
    files: &[(&str, &str)],
    full: bool,
) -> (Vec<crate::model::Relation>, Vec<crate::model::Diagnostic>) {
    let files: Vec<_> = files
        .iter()
        .map(|&(path, src)| (path.into(), src.into()))
        .collect();
    let mut inv = crate::inventory::fixture_files(&files);
    inv.full = full;
    crate::populate_with_options(&mut inv, 1, false);
    let mut rows = Vec::new();
    crate::edges::resolve(&inv, &mut |r| rows.push(r));
    (rows, inv.failures)
}

// The qualified names `from` calls, by the end of each id.
fn callees<'r>(rows: &'r [crate::model::Relation], from: &str) -> BTreeSet<&'r str> {
    rows.iter()
        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(&format!(":{from}")))
        .map(|r| r.to_id.rsplit(':').next().unwrap())
        .collect()
}

// The bases of a caller's class, in both profiles: each caller, what it
// must call and what it must not.
struct Bases {
    files: &'static [(&'static str, &'static str)],
    from: &'static str,
    kept: &'static [&'static str],
    gone: &'static [&'static str],
}

fn check(cases: &[Bases], profiles: &[bool]) {
    let mut wrong = vec![];
    for case in cases {
        for &full in profiles {
            let rows = rows(case.files, full);
            let found = callees(&rows, case.from);
            if case.kept.iter().any(|to| !found.contains(to))
                || case.gone.iter().any(|to| found.contains(to))
            {
                wrong.push(format!(
                    "full={full} {}: {} calls {found:?}",
                    case.files[0].1, case.from
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_csharp_partial_class_has_the_bases_of_all_its_parts() {
    check(
            &[
                Bases {
                    files: &[
                        ("A.cs", "partial class C { void Go() { Helper(); Nope(); } }\n"),
                        ("B.cs", "partial class C : Base {}\n"),
                        ("Base.cs", "class Base { protected void Helper() {} }\nclass U { void Nope() {} }\n"),
                    ],
                    from: "C.Go",
                    kept: &["Base.Helper"],
                    gone: &["U.Nope"],
                },
                Bases {
                    files: &[
                        ("A.cs", "namespace N { partial class C { void Go() { Helper(); Nope(); } } }\n"),
                        ("B.cs", "namespace N { partial class C : Base {} }\n"),
                        ("M.cs", "namespace M { partial class C : U {} }\n"),
                        ("Base.cs", "namespace N { class Base { protected void Helper() {} } }\nnamespace M { class U { protected void Nope() {} } }\n"),
                    ],
                    from: "C.Go",
                    kept: &["Base.Helper"],
                    gone: &["U.Nope"],
                },
                Bases {
                    files: &[
                        ("A.cs", "class C : Base { void Go() { One(); Two(); Zero(); } }\n"),
                        ("B1.cs", "partial class Base { protected void One() {} }\n"),
                        ("B2.cs", "partial class Base : Root { protected void Two() {} }\n"),
                        ("Root.cs", "class Root { protected void Zero() {} }\n"),
                    ],
                    from: "C.Go",
                    kept: &["Base.One", "Base.Two", "Root.Zero"],
                    gone: &[],
                },
            ],
            &[true],
        );
    // The fast profile binds within a file: the parts sit side by side.
    check(
            &[Bases {
                files: &[("A.cs", "partial class C { void Go() { Helper(); Nope(); } }\npartial class C : Base {}\nclass Base { protected void Helper() {} }\nclass U { void Nope() {} }\n")],
                from: "C.Go",
                kept: &["Base.Helper"],
                gone: &["U.Nope"],
            }],
            &[false, true],
        );
}

#[test]
fn a_csharp_base_with_arguments_is_read() {
    check(
            &[
                Bases { files: &[("a.cs", "class Base { protected void Mark() {} }\nclass C(int x) : Base(x) { void Go() { Mark(); } }\n")], from: "C.Go", kept: &["Base.Mark"], gone: &[] },
                Bases { files: &[("a.cs", "record Base(int X) { protected void Mark() {} }\nrecord C(int X) : Base(X) { void Go() { Mark(); } }\n")], from: "C.Go", kept: &["Base.Mark"], gone: &[] },
                Bases { files: &[("a.cs", "interface I {}\nclass Base { protected void Mark() {} }\nclass C(int x) : Base(x), I { void Go() { Mark(); } }\n")], from: "C.Go", kept: &["Base.Mark"], gone: &[] },
                Bases { files: &[("a.cs", "class U { protected void Mark() {} }\nclass Base {}\nclass C(int x) : Base(x) { void Go() { Mark(); } }\n")], from: "C.Go", kept: &[], gone: &["U.Mark"] },
            ],
            &[false, true],
        );
}

#[test]
fn a_csharp_global_static_import_reaches_every_file() {
    check(
        &[Bases {
            files: &[
                ("a.cs", "class C { void Go() { Mark(); } }\n"),
                ("g.cs", "global using static N.Util;\n"),
                (
                    "u.cs",
                    "namespace N { static class Util { public static void Mark() {} } }\n",
                ),
            ],
            from: "C.Go",
            kept: &["Util.Mark"],
            gone: &[],
        }],
        &[true],
    );
}

#[test]
fn many_csharp_parts_and_callers_stay_linear() {
    let files: Vec<_> = (0..1_000)
        .map(|i| {
            let (a, b) = ((i + 1) % 1_000, (i + 2) % 1_000);
            (
                format!("F{i}.cs"),
                format!("partial class C : Base {{ void M{i}() {{ M{a}(); M{b}(); Mark(); }} }}\n"),
            )
        })
        .chain([(
            "Base.cs".to_owned(),
            "class Base { protected void Mark() {} }\n".to_owned(),
        )])
        .collect();
    let files: Vec<_> = files.iter().map(|(p, s)| (&p[..], &s[..])).collect();
    let started = std::time::Instant::now();
    let rows = rows(&files, true);
    assert_eq!(rows.iter().filter(|r| r.kind == "CALLS").count(), 3_000);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

// Every form of a supertype, an implicit scope and an alias the grammars
// and specifications of the languages have (see the file for its format).
#[test]
fn the_construct_matrix_keeps_every_edge_that_can_be_real() {
    let mut wrong = vec![];
    let mut rows_read = 0;
    for row in include_str!("../reach_matrix.txt").split("\n### ").skip(1) {
        let (head, sources) = row.split_once("\n--- ").unwrap();
        let mut files: Vec<(&str, String)> = vec![];
        for file in sources.split("\n--- ") {
            let (path, source) = file.split_once('\n').unwrap();
            files.push((path, format!("{source}\n")));
        }
        let files: Vec<_> = files.iter().map(|(p, s)| (*p, &s[..])).collect();
        let name = |id: &str| {
            let id = id.split("#sig").next().unwrap();
            id.rsplit(':').next().unwrap().to_owned()
        };
        rows_read += 1;
        for full in [false, true] {
            let (rows, _) = rows_and_failures(&files, full);
            let found: BTreeSet<_> = rows
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| format!("{}->{}", name(&r.from_id), name(&r.to_id)))
                .collect();
            let profile = if full { "full" } else { "fast" };
            for line in head.lines().skip(1) {
                let mut words = line.split(' ');
                if words.next() != Some(profile) {
                    continue;
                }
                let keep = words.next() == Some("keep");
                wrong.extend(
                    words
                        .filter(|edge| found.contains(*edge) != keep)
                        .map(|edge| format!("{}: {profile} {edge}", head.lines().next().unwrap())),
                );
            }
        }
    }
    assert_eq!(rows_read, 35);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
