//! Resolve XML statements by declared Java package, interface and method.
//! A statement id supplies no parameter types, so an overload is ambiguous.
use super::{code, receiver_tree, text, ts_tree_root_node, type_name};
use crate::model::{Diagnostic, Evidence, File, Inventory, Relation, Symbol};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct Interface<'a> {
    declared: bool,
    methods: HashMap<&'a str, Option<&'a Symbol>>,
}

// Index only names requested by XML, first by the simple type name (the
// filter for re-reading a file), then by the exact package declaration.
type Targets<'a> = HashMap<&'a str, HashMap<&'a str, Interface<'a>>>;

fn package_name(root: super::Node, source: &str) -> Option<String> {
    // A damaged header or a second package cannot establish an owner.
    let mut nodes = code(root);
    let first = nodes.next()?;
    if first.ty() == b"ERROR" || nodes.any(|n| n.ty() == b"package_declaration") {
        return None;
    }
    if first.ty() != b"package_declaration" {
        return Some(String::new());
    }
    if first.has_error() {
        return None;
    }
    code(first)
        .find(|n| matches!(n.ty(), b"identifier" | b"scoped_identifier"))
        .map(|n| type_name(n, source))
        .filter(|name| !name.is_empty())
}

fn index<'a>(
    file: &'a File,
    source: &'a str,
    root: super::Node,
    package: &str,
    targets: &mut Targets<'a>,
) {
    // Recovery can hide a declaration. Invalidate only its exact owner,
    // leaving sound declarations in this file and other packages usable.
    if root.has_error() {
        let intact: HashSet<_> = code(root)
            .filter(|decl| !decl.has_error())
            .filter_map(|decl| decl.field(b"name"))
            .map(|name| text(name, source))
            .collect();
        for symbol in file.symbols.iter().filter(|s| s.container_id.is_empty()) {
            if !intact.contains(symbol.name.as_str()) {
                if let Some(packages) = targets.get_mut(symbol.name.as_str()) {
                    packages.remove(package);
                }
            }
        }
    }
    let methods: HashMap<_, _> = file
        .symbols
        .iter()
        .filter(|s| s.kind == "method")
        .map(|s| (s.source_start_byte, s))
        .collect();
    for decl in code(root) {
        let Some(name) = decl.field(b"name") else {
            continue;
        };
        let Some(owner) = targets
            .get_mut(text(name, source))
            .and_then(|packages| packages.get_mut(package))
        else {
            continue;
        };
        // A second type with the same package and name invalidates every
        // candidate, even if it declares a different method set.
        if owner.declared || decl.has_error() || decl.ty() != b"interface_declaration" {
            owner.declared = true;
            owner.methods.clear();
            continue;
        }
        owner.declared = true;
        let Some(body) = decl.field(b"body") else {
            continue;
        };
        for method in code(body).filter(|m| m.ty() == b"method_declaration") {
            let Some(name) = method.field(b"name") else {
                continue;
            };
            let id = text(name, source);
            let target = methods
                .get(&method.start())
                .copied()
                .filter(|s| s.name == id && method.field(b"body").is_none());
            owner
                .methods
                .entry(id)
                .and_modify(|previous| *previous = None)
                .or_insert(target);
        }
    }
}

pub(crate) fn resolve(
    inv: &Inventory,
    emit: &mut dyn FnMut(Relation),
    failures: &mut Vec<Diagnostic>,
) {
    let statements = inv
        .files
        .iter()
        .filter(|f| !f.skip && f.language == "XML")
        .flat_map(|f| &f.symbols)
        .filter(|s| s.kind == "statement")
        .filter_map(|s| {
            let (owner, id) = s.qualified_name.rsplit_once('.')?;
            let (package, name) = owner.rsplit_once('.').unwrap_or(("", owner));
            Some((s, package, name, id))
        });
    let mut targets = Targets::new();
    for (_, package, name, _) in statements.clone() {
        targets.entry(name).or_default().entry(package).or_default();
    }
    if targets.is_empty() {
        return;
    }
    for file in inv.files.iter().filter(|f| !f.skip && f.language == "Java") {
        let names = file
            .symbols
            .iter()
            .filter(|s| s.container_id.is_empty())
            .map(|s| s.name.as_str());
        if !names.clone().any(|name| targets.contains_key(name)) {
            continue;
        }
        if let Ok(source) = std::str::from_utf8(&file.content) {
            match receiver_tree(file, source, inv.scope_timeout.as_ref()) {
                Ok(tree) => {
                    let root = unsafe { ts_tree_root_node(tree.0) };
                    if let Some(package) = package_name(root, source) {
                        index(file, source, root, &package, &mut targets);
                        continue;
                    }
                }
                Err(mut failure) => {
                    failure.effect_on_semantic_completeness =
                        "Java interface scope unavailable; XML statement bindings may be missing"
                            .into();
                    if !failures
                        .iter()
                        .any(|d| d.file_path == file.path && d.code == failure.code)
                    {
                        failures.push(failure);
                    }
                }
            }
        }
        // A failed scope read must not turn a duplicate into a unique match.
        for name in names {
            targets.remove(name);
        }
    }
    for (statement, package, name, id) in statements {
        let Some(Some(method)) = targets
            .get(name)
            .and_then(|packages| packages.get(package))
            .and_then(|owner| owner.methods.get(id))
        else {
            continue;
        };
        emit(Relation {
            from_id: statement.id.clone(),
            to_id: method.id.clone(),
            kind: "CONFIGURES".into(),
            confidence: 1.0,
            reason: "XML namespace and statement id identify a Java interface method".into(),
            relation_scope: "workspace".into(),
            resolution: "exact".into(),
            target_kind: "symbol".into(),
            evidence: vec![Evidence::symbol(
                "xml_statement",
                statement,
                &statement.qualified_name,
            )],
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: &str) -> File {
        File {
            path: path.into(),
            language: if path.ends_with(".xml") {
                "XML"
            } else {
                "Java"
            }
            .into(),
            id: format!("file:{path}"),
            content: content.into(),
            ..Default::default()
        }
    }

    fn links(files: Vec<File>) -> Vec<Relation> {
        let mut inv = Inventory {
            full: true,
            files,
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut out = Vec::new();
        crate::resolve_base_relations(&mut inv, |edge| {
            if edge.kind == "CONFIGURES" && edge.target_kind == "symbol" {
                out.push(edge);
            }
        });
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        out
    }

    #[test]
    fn mapper_matches_declared_package_and_direct_interface_members() {
        let edges = links(vec![
            file(
                "items.xml",
                r#"<mapper namespace="a.b.Items">
<select id="list"/><select id="listAll"/>
<select id="helper"/><select id="util"/><select id="nested"/>
<select id="pick"/><select id="missing"/>
</mapper>"#,
            ),
            file(
                "Different.java",
                r#"/* package wrong; */
package a /* comment */ . b;
interface Items {
  @Deprecated String list();
  String listAll();
  default int helper() { return 1; }
  static int util() { return 2; }
  interface Nested { int nested(); }
  String pick(int id);
  String pick(String id);
}"#,
            ),
            file(
                "Items.java",
                "package other; interface Items { int list(); int missing(); }",
            ),
        ]);
        assert_eq!(edges.len(), 2, "{edges:#?}");
        for (edge, id) in edges.iter().zip(["list", "listAll"]) {
            assert!(edge
                .from_id
                .ends_with(&format!(":statement:a.b.Items.{id}")));
            assert!(edge
                .to_id
                .ends_with(&format!(":Different.java:method:Items.{id}")));
            assert_eq!(edge.resolution, "exact");
            assert_eq!(edge.evidence[0].start_line, 2);
            assert_eq!(edge.evidence[0].file_path, "items.xml");
        }
    }

    #[test]
    fn mapper_refuses_duplicate_types_wrong_packages_and_classes() {
        let xml = || {
            file(
                "m.xml",
                "<mapper namespace='p.M'><update id='write'/></mapper>",
            )
        };
        let first = || file("one.java", "package p; interface M { int write(); }");
        for other in [
            "package p; interface M { int other(); }",
            "package p; class M { int write() { return 1; } }",
        ] {
            let second = || file("two.java", other);
            assert!(links(vec![xml(), first(), second()]).is_empty());
            assert!(links(vec![second(), first(), xml()]).is_empty());
        }
        assert!(links(vec![
            xml(),
            file("M.java", "package q; interface M { int write(); }")
        ])
        .is_empty());
        assert!(links(vec![
            xml(),
            file("M.java", "package p; class M { int write() {return 1;} }")
        ])
        .is_empty());
        assert_eq!(links(vec![xml(), first()]).len(), 1);
    }

    #[test]
    fn mapper_matches_combining_marks_without_normalizing_names() {
        let edges = links(vec![
            file(
                "m.xml",
                "<mapper namespace='cafe\u{301}.M\u{301}'><select id='cafe\u{301}'/></mapper>",
            ),
            file(
                "M.java",
                "package cafe\u{301}; interface M\u{301} { int café(); int cafe\u{301}(); }",
            ),
        ]);
        assert_eq!(edges.len(), 1);
        assert!(edges[0].to_id.ends_with(":method:M\u{301}.cafe\u{301}"));
    }

    #[test]
    fn mapper_keeps_intact_interfaces_despite_unrelated_errors() {
        for (other, expected) in [
            ("package q; interface M { int other(); }", 1),
            ("package q; interface M { int other( ; }", 1),
            ("package p; interface M { int other(); }", 0),
            ("package p; interface M { int other( ; }", 0),
        ] {
            let mut inv = Inventory {
                files: vec![
                    file(
                        "m.xml",
                        "<mapper namespace='p.M'><select id='get'/></mapper>",
                    ),
                    file(
                        "M.java",
                        "package p; interface M { int get(); } class Broken { int x = ; }",
                    ),
                    file(
                        "Other.java",
                        &format!("{other} class Unrelated {{ int x = ; }}"),
                    ),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            for _ in 0..2 {
                let mut edges = Vec::new();
                resolve(&inv, &mut |edge| edges.push(edge), &mut Vec::new());
                assert_eq!(edges.len(), expected, "{other}");
                if let Some(edge) = edges.first() {
                    assert!(edge.to_id.ends_with(":M.java:method:M.get"));
                }
                inv.files.reverse();
            }
        }
    }

    #[test]
    fn mapper_scope_timeout_reports_once_and_keeps_duplicates_ambiguous() {
        // Extra tokens force a deadline check on the duplicate without
        // changing the declarations or making the Java source invalid.
        let duplicate = format!(
            "package p; interface M {{ int other(); }}{}",
            "\n/* more */".repeat(512)
        );
        let mut inv = Inventory {
            files: vec![
                file(
                    "m.xml",
                    "<mapper namespace='p.M'><select id='get'/></mapper>",
                ),
                file("M.java", "package p; interface M { int get(); }"),
                file("Other.java", &duplicate),
            ],
            scope_timeout: Some((1, "1µs".into())),
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);

        let mut failures = Vec::new();
        for _ in 0..2 {
            resolve(&inv, &mut |_| panic!("unproven binding"), &mut failures);
            assert_eq!(failures.len(), 1, "{failures:?}");
            inv.files.reverse();
        }
        let failure = &failures[0];
        assert_eq!(failure.file_path, "Other.java");
        assert_eq!(failure.code, "E_PARSE_TIMEOUT");
        assert_eq!(
            failure.effect_on_semantic_completeness,
            "Java interface scope unavailable; XML statement bindings may be missing"
        );

        // The same budget must allow the unique interface to resolve alone.
        inv.files.retain(|file| file.path != "Other.java");
        failures.clear();
        let mut edges = Vec::new();
        resolve(&inv, &mut |edge| edges.push(edge), &mut failures);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(edges.len(), 1);
        assert!(edges[0].to_id.ends_with(":M.java:method:M.get"));
    }

    #[test]
    fn mapper_damaged_candidate_cannot_make_another_declaration_unique() {
        let mut inv = Inventory {
            files: vec![
                file(
                    "m.xml",
                    "<mapper namespace='p.M'><update id='write'/></mapper>",
                ),
                file("a.java", "package p; interface M { int write(); }"),
                file("b.java", "package p; interface M { int write(); }"),
            ],
            ..Default::default()
        };
        crate::populate(&mut inv);
        // Keep the symbols but damage either the declaration or its package.
        for damaged in [
            "package p; interface M {",
            "package ; interface M { int write(); }",
        ] {
            inv.files[2].content = damaged.into();
            for _ in 0..2 {
                resolve(&inv, &mut |_| panic!("unproven binding"), &mut Vec::new());
                inv.files.reverse();
            }
        }
    }

    #[test]
    fn mapper_unqualified_namespace_requires_the_default_package() {
        let edges = links(vec![
            file(
                "x.xml",
                "<mapper namespace='Local'><delete id='clear'/></mapper>",
            ),
            file(
                "Local.java",
                "package elsewhere; interface Local { void clear(); }",
            ),
            file("Plain.java", "interface Local { void clear(); }"),
        ]);
        assert_eq!(edges.len(), 1);
        assert!(edges[0].to_id.ends_with(":Plain.java:method:Local.clear"));
    }
}
