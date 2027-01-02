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

/// Call sites of each Dart local function of one file, keyed by its name
/// and declaration start: every same-named call inside the function's
/// scope, with the indexes of the functions and methods that enclose it.
pub(super) type LocalSites = HashMap<String, HashMap<usize, Vec<(usize, Vec<usize>)>>>;

/// Collect the call sites of a file's Dart local functions once, so a
/// visibility check reads its few sites instead of every call and symbol.
fn local_sites(f: &File) -> LocalSites {
    let mut out = LocalSites::new();
    let Some(sites) = f.module_sites.as_deref() else {
        return out;
    };
    let callables: Vec<usize> = (f.symbols.iter().enumerate())
        .filter(|(_, s)| matches!(s.kind.as_str(), "function" | "method"))
        .map(|(i, _)| i)
        .collect();
    let mut calls: HashMap<&str, Vec<usize>> = HashMap::new();
    for call in &sites.calls {
        if sites.locals.contains_key(&call.name) {
            calls.entry(&call.name).or_default().push(call.span.start);
        }
    }
    for (name, locals) in &sites.locals {
        let Some(starts) = calls.get(name.as_str()) else {
            continue;
        };
        for local in locals {
            let Some(pos) = local.function else {
                continue;
            };
            let entry = out.entry(name.clone()).or_default().entry(pos).or_default();
            for &at in starts.iter().filter(|at| local.scope.contains(at)) {
                let enclosing = callables
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let s = &f.symbols[i];
                        s.source_start_byte <= at && at < s.source_end_byte
                    })
                    .collect();
                entry.push((at, enclosing));
            }
        }
    }
    out
}

impl Calls<'_> {
    /// Report whether a name-resolved call or flow in `from` may bind the
    /// local function `to`. A Dart local is visible only inside its
    /// declaring block after its declaration: `from` must own a call site
    /// of it within that scope, as the module pass records them, and so
    /// share its file.
    pub(super) fn local_reachable(&self, from: &Symbol, to: &Symbol) -> bool {
        if to.language != "Dart" {
            return js_calls::reachable(from, to);
        }
        let f = self.source;
        if from.file_path != to.file_path || to.file_path != f.path {
            return false;
        }
        let sites = self.dart_locals.get_or_init(|| local_sites(f));
        let Some(sites) = (sites.get(to.name.as_str())).and_then(|m| m.get(&to.source_start_byte))
        else {
            return false;
        };
        // `from` owns a site it holds unless a function or method nested
        // in it holds the site too.
        sites.iter().any(|(at, enclosing)| {
            from.source_start_byte <= *at
                && *at < from.source_end_byte
                && !enclosing.iter().any(|&i| {
                    let s = &f.symbols[i];
                    s.id != from.id
                        && from.source_start_byte <= s.source_start_byte
                        && s.source_end_byte <= from.source_end_byte
                })
        })
    }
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
        relations(src, &["CALLS", "ASYNC_CALLS"])
    }

    fn relations(src: &str, kinds: &[&str]) -> [Vec<String>; 2] {
        files_relations(&[("a.dart", src)], kinds).map(|rows| {
            let mut rows: Vec<_> = rows
                .into_iter()
                .map(|row| row.replace("a.dart:", ""))
                .collect();
            rows.sort();
            rows
        })
    }

    /// Relations of several Dart files, each end named `path:name@line`.
    fn files_relations(files: &[(&str, &str)], kinds: &[&str]) -> [Vec<String>; 2] {
        [false, true].map(|full| {
            let mut inv = Inventory {
                full,
                key: "local/unit".into(),
                files: files
                    .iter()
                    .map(|(path, src)| File {
                        id: format!("file:{path}"),
                        path: (*path).into(),
                        language: "Dart".into(),
                        content: src.as_bytes().to_vec(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            };
            crate::populate_with_options(&mut inv, 1, false);
            let line = |id: &str| {
                let s = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.id == id)
                    .unwrap();
                format!("{}:{}@{}", s.file_path, s.qualified_name, s.start_line)
            };
            let mut rows = Vec::new();
            resolve(&inv, &mut |r| {
                if kinds.contains(&r.kind.as_str()) {
                    rows.push(format!(
                        "{}{} -> {} {}",
                        match r.kind.as_str() {
                            "CALLS" => "",
                            "ASYNC_CALLS" => "async ",
                            _ => "flow ",
                        },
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
    fn a_local_function_flows_into_its_caller_only_in_scope() {
        let [fast, full] = relations(
            concat!(
                "int f() {\n  int inF() => 1;\n  return inF();\n}\n",
                "class Box {\n  int m() {\n    int inM() => 1;\n    return inM();\n  }\n\n",
                "  int get g {\n    int inG() => 2;\n    return inG();\n  }\n\n",
                "  int w() {\n    return inM();\n  }\n}\n",
            ),
            &["DATA_FLOWS"],
        );
        assert!(fast.is_empty(), "{fast:?}");
        assert_eq!(
            full,
            [
                "flow Box.inG@12 -> Box.g@11 exact",
                "flow Box.inM@7 -> Box.m@6 exact",
                "flow inF@2 -> f@1 exact",
            ]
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

    #[test]
    fn a_local_function_binds_only_in_its_own_file() {
        // Each file declares its local at the same byte span as the other.
        let body =
            |name: &str| format!("int {name}() {{\n  int helper() => 1;\n  return helper();\n}}\n");
        let twins = [("a.dart", body("outer")), ("b.dart", body("other"))];
        let lib = format!("part    'p.dart';\n{}", body("outer"));
        let part = format!("part of 'l.dart';\n{}", body("other"));
        let library = [("l.dart", lib), ("p.dart", part)];
        for (files, (a, b), line) in [(twins, ("a", "b"), 1), (library, ("l", "p"), 2)] {
            let files: Vec<_> = files.iter().map(|(p, s)| (*p, s.as_str())).collect();
            let [fast, full] = files_relations(&files, &["CALLS", "DATA_FLOWS"]);
            let calls = [
                format!(
                    "{a}.dart:outer@{line} -> {a}.dart:helper@{} exact",
                    line + 1
                ),
                format!(
                    "{b}.dart:other@{line} -> {b}.dart:helper@{} exact",
                    line + 1
                ),
            ];
            assert_eq!(fast, calls);
            let flows = [
                format!(
                    "flow {a}.dart:helper@{} -> {a}.dart:outer@{line} exact",
                    line + 1
                ),
                format!(
                    "flow {b}.dart:helper@{} -> {b}.dart:other@{line} exact",
                    line + 1
                ),
            ];
            let mut want = [&calls[..], &flows[..]].concat();
            want.sort();
            assert_eq!(full, want);
        }
    }
}
