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
    // The provider anchors partial members to one declaration before
    // resolving calls, even when the member is in another source file.
    crate::symbols::structural(&mut inv, &mut |_| {});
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
fn qualified_bases_respect_namespace_lookup_and_global_roots() {
    let relative = "namespace Lib { public class Base {} }
namespace App.Lib { public class Base { protected void Fetch() {} } }
namespace App { public class Caller : Lib.Base { public void Go() { Fetch(); } } }";
    let rooted = "namespace Lib { public class Base { protected void Fetch() {} } }
namespace Other { public class Base {} }
namespace App { using Lib = Other; public class Caller : global::Lib.Base { public void Go() { Fetch(); } } }";
    for src in [relative, rooted] {
        for full in [false, true] {
            let records = rows(&[("C.cs", src)], full);
            let edge = records
                .iter()
                .find(|r| {
                    r.kind == "CALLS"
                        && r.from_id.ends_with(":Caller.Go")
                        && r.to_id.ends_with(":Base.Fetch")
                })
                .expect("the base that declares Fetch is reachable");
            assert_eq!((edge.resolution.as_str(), edge.confidence), ("exact", 0.92));
        }
    }
    for partial in [
        "namespace App.Lib { public class Base { protected void Fetch() {} } }
namespace App { public partial class Caller : Lib.Base {} }",
        r"namespace App { public partial class \u0043aller : Base {} public class Base { protected void Fetch() {} } }",
    ] {
        let records = rows(&[
            ("C.cs", "namespace Lib { public class Base {} }\nnamespace App { public partial class Caller { public void Go() { Fetch(); } } }"),
            ("P.cs", partial),
        ], true);
        let edge = records
            .iter()
            .find(|r| {
                r.kind == "CALLS"
                    && r.from_id.ends_with(":Caller.Go")
                    && r.to_id.ends_with(":Base.Fetch")
            })
            .expect("a partial declaration can supply the only base");
        assert_eq!(
            (edge.resolution.as_str(), edge.confidence),
            ("name_only", 0.68)
        );
    }
}

#[test]
fn nested_types_and_aliases_can_shadow_an_apparent_base() {
    for (src, caller, target) in [
        ("class Base {} class @Parent { class Base { protected void Fetch() {} } class Caller : Base { public void Go() { Fetch(); } } }", "@Parent.Caller.Go", "@Parent.Base.Fetch"),
        ("namespace Lib { public class Base {} }\nnamespace App.Lib { public class Base { protected void Fetch() {} } }\nnamespace @App { public class Caller : Lib.Base { public void Go() { Fetch(); } } }", "Caller.Go", "Base.Fetch"),
        ("class Base {} class Ancestor { protected class Base { protected void Fetch() {} } } class Parent : Ancestor { class Caller : Base { public void Go() { Fetch(); } } }", "Parent.Caller.Go", "Ancestor.Base.Fetch"),
        ("class Dummy {} class Ancestor { protected class Base { protected void Fetch() {} } }\nnamespace App { using Base = Dummy; class Parent : Ancestor { class Caller : Base { public void Go() { Fetch(); } } } }", "Parent.Caller.Go", "Ancestor.Base.Fetch"),
        ("using System; class Ancestor { protected class Exception { protected void Fetch() {} } } class Parent : Ancestor { class Caller : Exception { public void Go() { Fetch(); } } }", "Parent.Caller.Go", "Ancestor.Exception.Fetch"),
        ("namespace App { using Lib = Other; class Caller : Lib.Base { public void Go() { Fetch(); } } }\nnamespace App.Other { public class Base { protected void Fetch() {} } } namespace Other { public class Base {} }", "Caller.Go", "Base.Fetch"),
        ("class Caller : global::Lib.Base { public void Go() { Fetch(); } }\nnamespace Lib { public class Base { protected void Fetch() {} } } namespace Other { public class Base {} }", "Caller.Go", "Base.Fetch"),
    ] {
        for full in [false, true] {
            let records = rows(&[("C.cs", src)], full);
            assert!(records.iter().any(|r| r.kind == "CALLS" && r.from_id.rsplit(':').next() == Some(caller)
                && r.to_id.rsplit(':').next() == Some(target) && r.resolution == "exact" && r.confidence == 0.92), "{src} full={full}");
        }
    }
}

#[test]
fn a_qualified_base_can_be_inherited_by_its_qualifier() {
    for (type_name, prefix) in [("Parent", "Parent"), ("Parent<T>", "Parent<int>")] {
        let bases = format!(
            "class {type_name} {{ public class Base {{}} }}
namespace App {{ class Ancestor {{ public class Base {{ protected void Fetch() {{}} }} }} }}"
        );
        let caller = format!(
            "namespace App {{ class {type_name} : Ancestor {{}}
class Caller : {prefix}.Base {{ public void Go() {{ Fetch(); }} }} }}"
        );
        for full in [false, true] {
            let same = format!("{bases}\n{caller}");
            let records = rows(&[("A.cs", &same)], full);
            assert!(
                records.iter().any(|r| r.kind == "CALLS"
                    && r.from_id.ends_with(":Caller.Go")
                    && r.to_id.ends_with(":Ancestor.Base.Fetch")
                    && r.resolution == "exact"
                    && r.confidence == 0.92),
                "{same}"
            );
        }
        let records = rows(&[("A.cs", &caller), ("B.cs", &bases)], true);
        assert!(
            records.iter().any(|r| r.kind == "CALLS"
                && r.from_id.ends_with(":Caller.Go")
                && r.to_id.ends_with(":Ancestor.Base.Fetch")
                && r.resolution == "name_only"
                && r.confidence == 0.68),
            "{caller}"
        );
    }
}

#[test]
fn namespace_trivia_cannot_split_a_partial_or_hide_a_base() {
    for path in ["A . B", "A /*comment*/ . B", "A.\n B"] {
        for (prefix, part) in [
            (
                "partial class Caller",
                "public partial class Caller : Base {}",
            ),
            ("class Caller : Base", ""),
        ] {
            let src = format!("class Base {{}}\nnamespace {path} {{ public {prefix} {{ public void Go() {{ Fetch(); }} }} }}");
            let other = format!(
                "namespace A.B {{ {part} public class Base {{ protected void Fetch() {{}} }} }}"
            );
            let records = rows(&[("C.cs", &src), ("P.cs", &other)], true);
            assert!(
                records.iter().any(|r| r.kind == "CALLS"
                    && r.from_id.ends_with(":Caller.Go")
                    && r.to_id.ends_with(":Base.Fetch")
                    && r.resolution == "name_only"
                    && r.confidence == 0.68),
                "{src}"
            );
        }
    }
}

#[test]
fn an_unreachable_local_method_does_not_hide_a_proven_remote_member() {
    let unrelated = "class Unrelated { public void Fetch() {} }";
    let inherited = "class Caller : Parent { public void Go() { Fetch(); } }";
    let parent = "class Parent { protected void Fetch() {} }";
    for (caller, remote, from, target) in [
        (inherited, parent, "Caller.Go", "Parent.Fetch"),
        ("partial class Caller { public void Go() { Fetch(); } }",
         "partial class Caller { private void Fetch() {} } class Other { public void Fetch() {} }",
         "Caller.Go", "Caller.Fetch"),
        ("partial class Caller { class Nested { public void Go() { Fetch(); } } }",
         "partial class Caller { private static void Fetch() {} }", "Caller.Nested.Go", "Caller.Fetch"),
    ] {
        for (extra, confidence) in [("", 0.68), ("class Nearby { void Fetch() {} }", 0.62)] {
            let src = format!("{unrelated}\n{extra}\n{caller}");
            let files = [("A.cs", src.as_str()), ("B.cs", remote)];
            assert!(callees(&rows(&files, false), from).is_empty());
            let records = rows(&files, true);
            assert_eq!(callees(&records, from), BTreeSet::from([target]));
            assert!(records.iter().any(|r| r.kind == "CALLS" && r.to_id.ends_with(target)
                && r.resolution == "name_only" && r.confidence == confidence));
        }
    }
    // With no discarded local match, main's workspace ambiguity still applies.
    assert!(callees(
        &rows(
            &[("A.cs", inherited), ("B.cs", parent), ("U.cs", unrelated)],
            true
        ),
        "Caller.Go"
    )
    .is_empty());
    // Two actual candidates do not become unique by removing a third.
    let src = format!("{unrelated}\nclass Caller : Parent, I {{ void Go() {{ Fetch(); }} }}");
    assert!(callees(
        &rows(
            &[
                ("A.cs", &src),
                ("B.cs", parent),
                ("I.cs", "interface I { void Fetch() {} }")
            ],
            true
        ),
        "Caller.Go"
    )
    .is_empty());
}

#[test]
fn an_escaped_alias_can_name_an_inherited_method_owner() {
    let caller = "using System; class Caller : Exception { public void Go() { Fetch(); } }";
    let base = "namespace Lib { public class RealBase { protected void Fetch() {} } }";
    for spelling in [r"\u0045xception", r"\U00000045xception", r"Ex\u0063eption"] {
        let alias = format!("using {spelling} = Lib.RealBase;");
        let together = format!("{alias}\n{caller}\n{base}");
        for full in [false, true] {
            let records = rows(&[("A.cs", &together)], full);
            assert!(
                records.iter().any(|r| r.kind == "CALLS"
                    && r.from_id.ends_with(":Caller.Go")
                    && r.to_id.ends_with(":RealBase.Fetch")
                    && r.resolution == "exact"
                    && r.confidence == 0.92),
                "{alias}"
            );
        }
        let global = format!("global {alias}");
        let records = rows(
            &[("A.cs", caller), ("Alias.cs", &global), ("B.cs", base)],
            true,
        );
        assert!(
            records.iter().any(|r| r.kind == "CALLS"
                && r.from_id.ends_with(":Caller.Go")
                && r.to_id.ends_with(":RealBase.Fetch")
                && r.resolution == "name_only"
                && r.confidence == 0.68),
            "{global}"
        );
    }
}

#[test]
fn an_unknown_remote_candidate_blocks_a_replacement() {
    let caller = "class Other { public void Fetch() {} }
class Caller : global::Parent { public void Go() { Fetch(); } }";
    for parent in [
        "class Parent { private void Fetch() {} }",
        "interface Parent { void Fetch() {} }",
        "interface Parent { private void Fetch() {} }",
    ] {
        let files = [
            ("A.cs", caller),
            ("Parent.cs", parent),
            ("Imports.cs", "global using static Lib.Util;"),
            (
                "Util.cs",
                "namespace Lib { public static class Util { public static void Fetch() {} } }",
            ),
        ];
        for full in [false, true] {
            assert!(
                callees(&rows(&files, full), "Caller.Go").is_empty(),
                "{parent}"
            );
        }
    }
    // An otherwise eligible public method is not unique when the other
    // declaration's owner is ambiguous, regardless of enumeration order.
    for path in ["B.cs", "Z.cs"] {
        let files = [
            ("A.cs", caller),
            ("Parent.cs", "class Parent { protected void Fetch() {} }"),
            (path, "class Unknown { public void Fetch() {} }"),
            ("X.cs", "class Unknown {}"),
        ];
        assert!(
            callees(&rows(&files, true), "Caller.Go").is_empty(),
            "{path}"
        );
    }
}

#[test]
fn a_remote_method_cannot_replace_a_shadowing_declaration() {
    let parent = "class Parent { protected void Fetch() {} }";
    for (declaration, argument, local) in [
        ("", "", "void Fetch() {}"),
        ("", "", r"void \u0046etch() {}"),
        ("", "", "System.Action Fetch = () => {};"),
        ("", "System.Action Fetch", ""),
        ("", r"System.Action \u0046etch", ""),
        ("new System.Action Fetch = () => {};", "", ""),
        (r"new System.Action \u0046etch = () => {};", "", ""),
        ("new System.Action Fetch => () => {};", "", ""),
        ("new event System.Action Fetch = () => {};", "", ""),
    ] {
        for separate in [false, true] {
            let (here, other) = if separate {
                ("", declaration)
            } else {
                (declaration, "")
            };
            let caller = format!(
                "class Other {{ public void Fetch() {{}} }}\npartial class Caller : Parent {{
                {here} public void Go({argument}) {{ {local} Fetch(); }} }}"
            );
            let part = format!("partial class Caller {{ {other} }}");
            let files = [
                ("A.cs", caller.as_str()),
                ("Parent.cs", parent),
                ("B.cs", &part),
            ];
            for full in [false, true] {
                assert!(
                    callees(&rows(&files, full), "Caller.Go").is_empty(),
                    "{files:?}"
                );
            }
        }
    }
}

#[test]
fn project_aliases_can_shadow_an_imported_framework_base() {
    let src = "using System;
class Caller : Exception { void Go() { Fetch(); } }
namespace Lib { public class RealBase { protected void Fetch() {} } }";
    for alias in ["Exception", "@Exception", "$(BaseAlias)"] {
        let project = format!(
            r#"<Project>
  <PropertyGroup><BaseAlias>Exception</BaseAlias></PropertyGroup>
  <ItemGroup><Using Include="Lib.RealBase" Alias="{alias}" /></ItemGroup>
</Project>"#
        );
        for path in [
            "App.csproj",
            "Directory.Build.props",
            "Directory.Build.targets",
        ] {
            for full in [false, true] {
                let records = rows(&[("C.cs", src), (path, &project)], full);
                assert!(
                    records.iter().any(|r| r.kind == "CALLS"
                        && r.from_id.ends_with(":Caller.Go")
                        && r.to_id.ends_with(":RealBase.Fetch")
                        && r.resolution == "exact"
                        && r.confidence == 0.92),
                    "{alias} {path} full={full}"
                );
            }
        }
    }
}

#[test]
fn file_scoped_namespaces_still_filter_unrelated_methods() {
    let src = "namespace App; class Base { protected void Own() {} }
class Caller : Base { void Go() { Own(); Fetch(); } }
class U { void Fetch() {} }";
    for full in [false, true] {
        assert_eq!(
            callees(&rows(&[("C.cs", src)], full), "Caller.Go"),
            BTreeSet::from(["Base.Own"])
        );
    }
}

#[test]
fn inherited_or_statically_imported_base_names_on_other_declarations() {
    let child = "namespace App { public class Caller : Middle { public void Go() { Fetch(); } } }";
    for (caller, parent, from, target) in [
        ("class Parent : Ancestor { class Caller : Base { public void Go() { Fetch(); } } }",
         "class Base {}\nclass Ancestor { protected class Base { protected void Fetch() {} } }", "Parent.Caller.Go", "Ancestor.Base.Fetch"),
        ("namespace App { public partial class Caller { public void Go() { Fetch(); } } }",
         "namespace App { using static Lib.Container; public partial class Caller : Base {} }\npublic class Base {}\nnamespace Lib { public static class Container { public class Base { protected void Fetch() {} } } }", "Caller.Go", "Container.Base.Fetch"),
        (child, "namespace App { using static Lib.Container; public class Middle : Base {} }\npublic class Base {}\nnamespace Lib { public static class Container { public class Base { protected void Fetch() {} } } }", "Caller.Go", "Container.Base.Fetch"),
        (child, "using System; namespace App { using static Lib.Container; public class Middle : Exception {} } namespace Lib { public static class Container { public class Exception { protected void Fetch() {} } } }", "Caller.Go", "Container.Exception.Fetch"),
    ] {
        let records = rows(&[("C.cs", caller), ("P.cs", parent)], true);
        assert!(records.iter().any(|r| r.kind == "CALLS" && r.from_id.rsplit(':').next() == Some(from)
            && r.to_id.rsplit(':').next() == Some(target) && r.resolution == "name_only" && r.confidence == 0.68), "{parent}");
    }
}

#[test]
fn generated_static_imports_and_verbatim_identifiers_keep_the_original_binding() {
    let caller = "class Caller { void Go() { Fetch(); } }";
    for (path, directive, name) in [
        ("G.cs", "global using static Lib.Tools;", "@Tools"),
        (
            "A.csproj",
            r#"<Project><ItemGroup><Using Include="Lib.Tools"><Static>true</Static></Using></ItemGroup></Project>"#,
            "Tools",
        ),
        (
            "Directory.Build.targets",
            r#"<Project><ItemGroup><Using Include="Lib.Tools" Static="true"/></ItemGroup></Project>"#,
            "Tools",
        ),
        (
            "Directory.Build.props",
            r#"<Project><Import Project="shared.props"/></Project>"#,
            "Tools",
        ),
        (
            "A.csproj",
            r#"<Project><Import Project="other.targets"/></Project>"#,
            "Tools",
        ),
    ] {
        let target = format!(
            "namespace Lib {{ public static class {name} {{ public static void Fetch() {{}} }} }}"
        );
        let same = format!("{caller}\n{target}");
        for (files, full, resolution, confidence) in [
            (
                vec![("C.cs", same.as_str()), (path, directive)],
                false,
                "exact",
                0.92,
            ),
            (
                vec![("C.cs", same.as_str()), (path, directive)],
                true,
                "exact",
                0.92,
            ),
            (
                vec![
                    ("C.cs", caller),
                    ("T.cs", target.as_str()),
                    (path, directive),
                ],
                true,
                "name_only",
                0.68,
            ),
        ] {
            let records = rows(&files, full);
            assert!(
                records.iter().any(|r| r.kind == "CALLS"
                    && r.from_id.ends_with(":Caller.Go")
                    && r.to_id.ends_with("Tools.Fetch")
                    && r.resolution == resolution
                    && r.confidence == confidence),
                "{files:?} full={full}"
            );
        }
    }
}

#[test]
fn unresolved_csharp_bases_keep_the_whole_call() {
    for base in [
        "GeneratedBase",
        "System.MissingType",
        "Unrecorded.Widget",
        "List<int>",
    ] {
        let src = format!(
            "class Caller : {base} {{ void Go() {{ Fetch(); }} }}\nclass U {{ void Fetch() {{}} }}"
        );
        for full in [false, true] {
            assert_eq!(
                callees(&rows(&[("C.cs", &src)], full), "Caller.Go"),
                BTreeSet::from(["U.Fetch"]),
                "{base}"
            );
        }
    }
}

#[test]
fn framework_bases_require_an_exact_path_and_arity_or_visible_namespace() {
    for (prefix, base) in [
        ("", "global::System.Data.DataSet"),
        ("using System;", "IDisposable"),
        ("using System.Collections.Generic;", "List<int>"),
        ("", "System.Collections.Generic.IEnumerable<string>"),
    ] {
        let src = format!("{prefix}\nclass Caller : {base} {{ void Go() {{ Own(); Fetch(); }} void Own() {{}} }}\nclass U {{ void Fetch() {{}} }}");
        for full in [false, true] {
            assert_eq!(
                callees(&rows(&[("C.cs", &src)], full), "Caller.Go"),
                BTreeSet::from(["Caller.Own"]),
                "{base}"
            );
        }
    }
    for (prefix, base) in [
        (
            "namespace Other { using System.Collections.Generic; }",
            "List<int>",
        ),
        ("using System.Collections.Generic;", "List<int,string>"),
        (
            "namespace System.Data { class DataSet { protected void Fetch() {} } }",
            "global::System.Data.DataSet",
        ),
    ] {
        let src = format!("{prefix}\nclass Caller : {base} {{ void Go() {{ Fetch(); }} }}");
        let (target, src) = if prefix.starts_with("namespace System.") {
            ("DataSet.Fetch", src)
        } else {
            ("U.Fetch", format!("{src}\nclass U {{ void Fetch() {{}} }}"))
        };
        for full in [false, true] {
            assert_eq!(
                callees(&rows(&[("C.cs", &src)], full), "Caller.Go"),
                BTreeSet::from([target]),
                "{base}"
            );
        }
    }
}

#[test]
fn a_cached_csharp_parse_error_is_distinct_from_missing_facts() {
    let files = [("Bad.cs".to_owned(), "class Bad { int x = ; }".to_owned())];
    let mut inventory = crate::inventory::fixture_files(&files);
    crate::populate_with_options(&mut inventory, 1, false);
    assert!(inventory.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
    let file = &inventory.files[0];
    let encoded = serde_json::to_vec(file.facts.as_deref().unwrap()).unwrap();
    let decoded: crate::model::LocalFacts = serde_json::from_slice(&encoded).unwrap();
    assert!(decoded.bare_calls.unwrap().unreadable);
    assert!(super::facts(file).is_none());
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

// C# supertypes, implicit scopes and aliases. See reach_matrix.txt for the format.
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
