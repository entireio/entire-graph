//! A sibling import in Dart need not bind a local name. When multiple
//! packages define the same class, select only a unique directory match.
use super::*;
pub(super) fn sibling<'a>(
    path: &str,
    candidates: impl Iterator<Item = &'a Symbol>,
) -> Option<&'a Symbol> {
    let dir = directory(path);
    let mut matches = candidates
        .filter(|s| (s.kind == "function" || is_type(s)) && directory(&s.file_path) == dir);
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

/// Pair each Dart local function's name with the callable that declares
/// it, the innermost one whose body holds it. Inside a method the local
/// function's container is the class, yet the method declares it: its
/// header is no call in the method's scan.
pub(super) fn local_declarers(f: &File) -> impl Iterator<Item = (&str, &str)> {
    let locals = f.symbols.iter().filter(|s| s.local && s.language == "Dart");
    locals.filter_map(|local| {
        let owner = f
            .symbols
            .iter()
            .filter(|s| {
                matches!(s.kind.as_str(), "function" | "method")
                    && s.id != local.id
                    && s.source_start_byte <= local.source_start_byte
                    && local.source_end_byte <= s.source_end_byte
            })
            .max_by_key(|s| s.source_start_byte)?;
        Some((owner.id.as_str(), local.name.as_str()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_unique_directory_function_or_constructor_can_win() {
        let symbol = |kind: &str, path: &str| Symbol {
            kind: kind.into(),
            file_path: path.into(),
            ..Default::default()
        };
        let target = symbol("class", "lib/src/request.dart");
        let external = symbol("class", "other/lib/src/request.dart");
        let method = symbol("method", "lib/src/other.dart");
        let caller = "lib/src/client.dart";
        assert_eq!(
            sibling(caller, [&target, &external, &method].into_iter())
                .unwrap()
                .file_path,
            target.file_path
        );
        let conflict = symbol("function", "lib/src/other.dart");
        assert!(sibling(caller, [&target, &conflict].into_iter()).is_none());
    }

    /// Calls of one Dart file as `caller -> callee` qualified names and
    /// lines, with each call's resolution, for both profiles.
    fn calls(src: &str) -> [Vec<String>; 2] {
        [false, true].map(|full| {
            let mut inv = Inventory {
                full,
                key: "local/unit".into(),
                files: vec![File {
                    id: "file:a.dart".into(),
                    path: "a.dart".into(),
                    language: "Dart".into(),
                    content: src.as_bytes().to_vec(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            crate::populate_with_options(&mut inv, 1, false);
            let line = |id: &str| {
                let s = inv.files[0].symbols.iter().find(|s| s.id == id).unwrap();
                format!("{}@{}", s.qualified_name, s.start_line)
            };
            let mut rows = Vec::new();
            resolve(&inv, &mut |r| {
                if matches!(r.kind.as_str(), "CALLS" | "ASYNC_CALLS") {
                    rows.push(format!(
                        "{}{} -> {} {}",
                        if r.kind == "CALLS" { "" } else { "async " },
                        line(&r.from_id),
                        line(&r.to_id),
                        r.resolution
                    ))
                }
            });
            rows.sort();
            rows.dedup();
            rows
        })
    }

    fn expect(src: &str, want: &[&str]) {
        for (full, rows) in [false, true].into_iter().zip(calls(src)) {
            assert_eq!(rows, want, "full={full}");
        }
    }

    #[test]
    fn a_local_function_is_out_of_scope_in_another_function() {
        expect(
            "void outer() {\n  void helper() {}\n  helper();\n}\n\nvoid other() {\n  helper();\n}\n",
            &["outer@1 -> helper@2 exact"],
        );
    }

    #[test]
    fn a_local_function_shadows_a_top_level_one_only_in_its_scope() {
        expect(
            "void helper() {}\n\nvoid outer() {\n  void helper() {}\n  helper();\n}\n\nvoid other() {\n  helper();\n}\n",
            &["other@8 -> helper@1 exact", "outer@3 -> helper@4 exact"],
        );
    }

    #[test]
    fn a_local_function_binds_only_inside_its_block_and_after_it() {
        expect(
            concat!(
                "void inside(bool a) {\n  if (a) {\n    void inner() {}\n    inner();\n  }\n}\n",
                "void after(bool a) {\n  if (a) {\n    void gone() {}\n  }\n  gone();\n}\n",
                "void early() {\n  late0();\n  void late0() {}\n}\n",
                "void twice(bool a) {\n  if (a) {\n    void same() {}\n    same();\n  } else {\n",
                "    void same() {}\n    same();\n  }\n}\n",
            ),
            &[
                "inside@1 -> inner@3 exact",
                "twice@17 -> same@19 exact",
                "twice@17 -> same@22 exact",
            ],
        );
    }

    #[test]
    fn a_local_function_in_a_method_is_no_member_of_its_class() {
        expect(
            concat!(
                "void step() {}\n",
                "class Box {\n  void run() {\n    void step() {}\n    step();\n  }\n\n",
                "  void walk() {\n    step();\n  }\n}\n",
                "class Bag {\n  void run() {\n    void hop() {}\n    hop();\n  }\n\n",
                "  void walk() {\n    hop();\n  }\n}\n",
                "void use(Bag b) {\n  b.hop();\n}\n",
                "class Cup {\n  void run() {\n    void sip() {}\n    sip();\n  }\n\n",
                "  void again() {\n    this.sip();\n  }\n}\n",
            ),
            &[
                "Bag.run@13 -> Bag.hop@14 exact",
                "Box.run@3 -> Box.step@4 exact",
                "Box.walk@8 -> step@1 exact",
                "Cup.run@26 -> Cup.sip@27 exact",
            ],
        );
    }

    #[test]
    fn a_local_function_in_a_closure_is_out_of_scope_after_it() {
        expect(
            concat!(
                "void inner() {\n  final f = () {\n    void deep() {}\n    deep();\n  };\n  f();\n}\n",
                "void outer() {\n  final g = () {\n    void gone() {}\n  };\n  gone();\n  g();\n}\n",
            ),
            &["inner@1 -> deep@3 exact"],
        );
    }

    #[test]
    fn an_awaited_local_function_is_out_of_scope_in_another_function() {
        let [fast, full] = calls(concat!(
            "Future<void> later() async {\n  Future<void> job() async {}\n  await job();\n}\n",
            "Future<void> elsewhere() async {\n  await job();\n}\n",
        ));
        assert_eq!(fast, ["later@1 -> job@2 exact"]);
        assert_eq!(
            full,
            ["async later@1 -> job@2 exact", "later@1 -> job@2 exact"]
        );
    }
}
