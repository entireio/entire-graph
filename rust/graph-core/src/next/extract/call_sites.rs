//! Byte ranges for call scans, collected while the declaration
//! parser still owns the syntax tree. Never change declaration text or IDs.
use super::*;
use std::ops::Range;
#[path = "../lang/beam/erlang_sites.rs"]
pub(crate) mod erlang;
#[path = "../lang/lisp/reader.rs"]
pub(crate) mod lisp_reader;
#[path = "../lang/functional/sites.rs"]
pub(super) mod ocaml;
#[path = "../lang/scala/sites.rs"]
pub(crate) mod scala;
#[path = "call_sites/specialists.rs"]
mod specialists;
#[path = "call_sites/types.rs"]
mod types;
pub(crate) use types::TypeToken;

// Private validation facts are allocated only on measured exports. Keep
// the native case the size of its existing Vec and its masks unchanged.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Exclusions {
    Native(Vec<Range<usize>>),
    // Keep language-specific facts off the native vector.
    ScalaCalls(Box<scala::Facts>),
    #[serde(skip)]
    Measured(Box<Validation>),
    // Only a complete walk of the original Go tree can rule out a route
    // pass. Restored byte ranges alone are deliberately inconclusive.
    GoWithoutRoutes(Box<[Range<usize>]>),
    ErlangCalls(Box<erlang::Facts>),
    JuliaDisjoint(Box<[(usize, usize)]>),
    LispReader(Box<lisp_reader::Facts>),
}

impl Default for Exclusions {
    fn default() -> Self {
        Self::Native(Vec::new())
    }
}

impl Exclusions {
    pub(crate) fn native(&self) -> &[Range<usize>] {
        match self {
            Self::Native(ranges) => ranges,
            Self::LispReader(facts) => &facts.native,
            Self::GoWithoutRoutes(ranges) => ranges,
            Self::ScalaCalls(_) | Self::ErlangCalls(_) | Self::JuliaDisjoint(_) => &[],
            Self::Measured(facts) => &facts.native,
        }
    }

    pub(crate) fn validation(&self) -> Option<&Validation> {
        match self {
            Self::Native(_)
            | Self::ScalaCalls(_)
            | Self::ErlangCalls(_)
            | Self::JuliaDisjoint(_)
            | Self::LispReader(_)
            | Self::GoWithoutRoutes(_) => None,
            Self::Measured(facts) => Some(facts),
        }
    }

    pub(crate) fn excludes_go_routes(&self) -> bool {
        matches!(self, Self::GoWithoutRoutes(_))
            || self.validation().is_some_and(|facts| facts.no_go_routes)
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Validation {
    native: Vec<Range<usize>>,
    no_go_routes: bool,
    lisp_reader: Option<Box<lisp_reader::Facts>>,
    pub julia_disjoint: Vec<(usize, usize)>,
    pub excluded: Vec<Range<usize>>,
    // Only shadowed calls need an override. None means the binding is
    // a parameter, local value, or other unsupported target.
    pub bindings: std::collections::HashMap<usize, Option<usize>>,
    // Parameters have no symbol ID. The lexical scope still distinguishes
    // two same-spelling receivers in a group of calls.
    pub receiver_scopes: std::collections::HashMap<usize, usize>,
    pub go: Option<Box<go_dispatch::sites::Facts>>,
    pub types: types::Index,
    pub specialists: specialists::Index,
}

mod policies {
    use super::*;
    include!(concat!(env!("OUT_DIR"), "/call_rules.rs"));
}

type Masks = (Vec<Range<usize>>, bool);

#[derive(Clone, Copy)]
pub(super) struct Rules {
    needed: fn(&[u8]) -> bool,
    collect: fn(Node, &[u8], bool) -> Masks,
    validate: Option<fn(Node, &[u8], &mut Validation)>,
    types: bool,
    replacement: Option<u8>,
    filter: Option<fn(&str) -> String>,
}

impl Default for Rules {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Rules {
    pub(super) const DEFAULT: Self = Self {
        needed: |_| false,
        collect: |_, _, _| (Vec::new(), false),
        validate: None,
        types: false,
        replacement: None,
        filter: None,
    };

    fn validated() -> Self {
        Self {
            validate: Some(|root, _, facts| facts.excluded = trivia(root)),
            ..Self::DEFAULT
        }
    }

    fn typed() -> Self {
        Self {
            types: true,
            ..Self::validated()
        }
    }

    pub(super) fn for_language(language: &str) -> Self {
        policies::rules(language)
    }

    pub(super) fn needed(&self, src: &[u8]) -> bool {
        (self.needed)(src)
    }

    pub(super) fn exclusions(
        &self,
        root: Node,
        src: &[u8],
        clean: bool,
        measured: bool,
    ) -> Exclusions {
        let (native, no_go_routes) = if self.needed(src) {
            (self.collect)(root, src, clean)
        } else {
            (Vec::new(), false)
        };
        if !measured {
            return if no_go_routes {
                Exclusions::GoWithoutRoutes(native.into_boxed_slice())
            } else {
                Exclusions::Native(native)
            };
        }
        let mut facts = Validation {
            native,
            no_go_routes,
            ..Default::default()
        };
        if let Some(validate) = self.validate {
            validate(root, src, &mut facts);
        } else {
            facts.excluded = trivia(root);
        }
        if self.types {
            facts.types.collect(root);
        }
        Exclusions::Measured(Box::new(facts))
    }
}

pub(crate) fn needs_validation(language: &str) -> bool {
    policies::rules(language).validate.is_some()
}

fn trivia(root: Node) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut todo = vec![root];
    while let Some(n) = todo.pop() {
        let kind = n.ty();
        if kind.ends_with(b"comment")
            || kind.ends_with(b"string")
            || kind.ends_with(b"string_literal")
            // Lua aliases the comment node to its enclosing body.
            || matches!(kind, b"comment_content" | b"function_name" | b"heredoc" | b"sigil" | b"pod" | b"regex")
        {
            ranges.push(n.start()..n.end());
        } else {
            todo.extend(n.all_children().into_iter().rev());
        }
    }
    ranges
}

// Infix operators are method calls. Only an ordinary application or a new
// expression can resolve to a construction.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ScalaCall {
    pub name: Range<usize>,
    pub infix: bool,
}

// Depth-first order keeps a binding active through nested lambdas and
// expires it before the next sibling. The tuple is (name, active from, end).
#[derive(Default)]
struct Walk<'a> {
    params: Vec<(&'a [u8], usize, usize)>,
    ranges: Vec<Range<usize>>,
    todo: Vec<Node>,
}

// A visitor may schedule special children itself, or return true to mask
// the complete subtree. The default descent preserves source order.
fn walk<'a>(
    root: Node,
    mut visit: impl FnMut(Node, &mut Vec<Node>, &mut Walk<'a>) -> bool,
) -> Vec<Range<usize>> {
    let mut state = Walk {
        todo: vec![root],
        ..Walk::default()
    };
    while let Some(n) = state.todo.pop() {
        while state
            .params
            .last()
            .is_some_and(|(_, _, end)| *end <= n.start())
        {
            state.params.pop();
        }
        let mut children = n.children();
        if visit(n, &mut children, &mut state) {
            state.ranges.push(n.start()..n.end());
        } else {
            state.todo.extend(children.into_iter().rev());
        }
    }
    state.ranges
}

pub(crate) fn filtered(f: &File, source: &str) -> Option<String> {
    let rules = policies::rules(&f.language);
    if let Some(filter) = rules.filter {
        return Some(filter(source));
    }
    if f.call_exclusions.native().is_empty() || source.len() != f.content.len() {
        return None;
    }
    let mut code = source.as_bytes().to_vec();
    for range in f.call_exclusions.native() {
        let excluded = &mut code[range.clone()];
        for b in excluded.iter_mut() {
            if !matches!(*b, b'\n' | b'\r') {
                *b = b' ';
            }
        }
        if let Some(byte) = rules.replacement {
            if excluded.first() == Some(&b' ') {
                excluded[0] = byte;
            }
        }
    }
    String::from_utf8(code).ok()
}

#[path = "../lang/c_family/call_sites.rs"]
mod c_family_call_sites;
pub(super) use self::c_family_call_sites::c_exclusions;

#[path = "../lang/scala/call_sites.rs"]
mod scala_call_sites;
use self::scala_call_sites::scala_callee;

#[cfg(test)]
mod tests {
    use super::*;

    fn scala_relations(src: &str, full: bool) -> Vec<(String, String, String, String)> {
        let mut inv = crate::inventory::fixture_files(&[("Service.scala".into(), src.into())]);
        inv.full = full;
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let file = &mut inv.files[0];
        assert!(file
            .symbols
            .iter()
            .any(|s| s.qualified_name == "Service.save"));
        let cold = serde_json::to_value(&file.call_exclusions).unwrap();
        crate::provider::round_trip(file);
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            serde_json::to_value(&inv.files[0].call_exclusions).unwrap(),
            cold
        );
        let mut rows = Vec::new();
        crate::edges::resolve(&inv, &mut |r| {
            rows.push((r.kind, r.from_id, r.to_id, r.resolution));
        });
        rows.sort();
        rows
    }

    #[test]
    fn scala_class_layout_preserves_only_the_real_construction() {
        let inline = include_str!("../../../tests/testdata/scala-constructs/inline/Service.scala");
        let multiline =
            include_str!("../../../tests/testdata/scala-constructs/multiline/Service.scala");
        for full in [false, true] {
            let rows = scala_relations(inline, full);
            assert_eq!(rows, scala_relations(multiline, full), "full={full}");
            let mut constructs = rows.iter().filter(|r| r.0 == "CONSTRUCTS");
            let Some((_, from, to, resolution)) = constructs.next() else {
                panic!("missing new Service(r): {rows:?}");
            };
            assert!(from.ends_with(":method:Factory.make"), "{from}");
            assert!(to.ends_with(":class:Service"), "{to}");
            assert_eq!(resolution, "exact");
            assert_eq!(constructs.next(), None);
        }
    }

    #[test]
    fn scala_header_defaults_and_extractor_patterns_are_not_method_constructions() {
        let inline =
            include_str!("../../../tests/testdata/scala-constructs/defaults-inline/Service.scala");
        let multiline = include_str!(
            "../../../tests/testdata/scala-constructs/defaults-multiline/Service.scala"
        );
        for full in [false, true] {
            let rows = scala_relations(inline, full);
            assert_eq!(rows, scala_relations(multiline, full), "full={full}");
            let constructs: Vec<_> = rows
                .iter()
                .filter(|r| r.0 == "CONSTRUCTS")
                .map(|r| (r.1.rsplit(':').next(), r.2.rsplit(':').next(), r.3.as_str()))
                .collect();
            assert_eq!(
                constructs,
                [
                    (Some("Box.replace"), Some("Box"), "exact"),
                    (Some("Factory.fresh"), Some("Repo"), "exact"),
                    (Some("Factory.pack"), Some("Box"), "exact"),
                ],
                "full={full}: {rows:?}"
            );
            assert!(
                rows.iter().any(|r| r.0 == "CALLS"
                    && r.1.ends_with(":method:Box.replace")
                    && r.2.ends_with(":method:Box.adjust")),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn scala_infix_and_generic_applications_keep_their_calls() {
        let src =
            include_str!("../../../tests/testdata/scala-constructs/applications/Service.scala");
        for full in [false, true] {
            let rows = scala_relations(src, full);
            let calls: Vec<_> = rows
                .iter()
                .filter(|r| matches!(r.0.as_str(), "CALLS" | "CONSTRUCTS"))
                .map(|(kind, from, to, resolution)| {
                    assert_eq!(resolution, "exact");
                    let short = |id: &String| id.rsplit(':').next().unwrap_or_default().to_owned();
                    format!("{kind} {} -> {}", short(from), short(to))
                })
                .collect();
            assert_eq!(
                calls,
                [
                    "CALLS Service.chained -> Service.save",
                    "CALLS Service.fresh -> Service.save",
                    "CALLS Service.nested -> Service.echo",
                    "CALLS Service.nested -> Service.save",
                    "CALLS Service.pack -> Service.echo",
                    "CALLS Service.run -> Service.save",
                    "CALLS Service.selected -> Service.save",
                    "CALLS Service.typed -> Service.save",
                    "CONSTRUCTS Service.fresh -> Box",
                    "CONSTRUCTS Service.pack -> Box",
                ],
                "full={full}"
            );
        }
    }

    #[test]
    fn scala_recovered_calls_keep_the_parse_failure() {
        let src =
            include_str!("../../../tests/testdata/scala-constructs/recovery/Service.scala.fixture");
        for full in [false, true] {
            let mut inv = crate::inventory::fixture_files(&[("Service.scala".into(), src.into())]);
            inv.full = full;
            crate::populate_with_options(&mut inv, 1, false);
            assert_eq!(inv.failures.len(), 1, "{:?}", inv.failures);
            assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
            assert_eq!(inv.failures[0].file_path, "Service.scala");
            assert!(inv.failures[0].detail.contains("error ERROR"));
            let mut calls = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                    assert!(r.from_id.ends_with(":method:Service.incomplete"));
                    calls.push((r.kind, r.to_id));
                }
            });
            calls.sort();
            assert_eq!(calls.len(), 2, "full={full}: {calls:?}");
            assert_eq!(calls[0].0, "CALLS");
            assert!(calls[0].1.ends_with(":method:Service.save"));
            assert_eq!(calls[1].0, "CONSTRUCTS");
            assert!(calls[1].1.ends_with(":class:Box"));
        }
    }

    #[test]
    fn scala_cached_sites_preserve_symbols_without_reparsing() {
        let src =
            include_str!("../../../tests/testdata/scala-constructs/defaults-inline/Service.scala");
        for full in [false, true] {
            let mut inv = crate::inventory::fixture_files(&[("Service.scala".into(), src.into())]);
            inv.full = full;
            crate::populate_with_options(&mut inv, 1, false);
            let file = &mut inv.files[0];
            let ids: Vec<_> = file.symbols.iter().map(|s| s.id.clone()).collect();
            let exclusions = serde_json::to_vec(&file.call_exclusions).unwrap();
            assert!(!ids.is_empty());
            crate::provider::round_trip(file);
            crate::populate_with_options(&mut inv, 2, false);
            assert!(inv.failures.is_empty());
            assert!(inv.files[0].symbols.iter().map(|s| &s.id).eq(&ids));
            assert_eq!(
                serde_json::to_vec(&inv.files[0].call_exclusions).unwrap(),
                exclusions
            );
        }
    }

    #[test]
    fn restored_masks_preserve_live_calls_offsets_and_line_breaks() {
        for (path, language, src, excluded) in [
            (
                "scope.ml",
                "OCaml",
                "let f ghost = (ghost 1, live ghost)",
                "ghost",
            ),
            (
                "unit.rb",
                "Ruby",
                "class Invoice\n  def self.ghost(amount = live())\n  end\nend",
                "ghost",
            ),
            (
                "test.ts",
                "TypeScript",
                "// 😀 import('./ghost')\r\nconst s=\"require('./ghost')\";\nimport('./live');",
                "ghost",
            ),
            (
                "test.clj",
                "Clojure",
                "(defn f [] '(ghost) (live))",
                "ghost",
            ),
            (
                "test.cljs",
                "ClojureScript",
                "(defn f [] #_(ghost) (live))",
                "ghost",
            ),
            (
                "test.php",
                "PHP",
                "<?php function run(){ $x = ghost(...); live(); }",
                "...",
            ),
            (
                "App.kt",
                "Kotlin",
                "class App {\nfun run() { list.forEach { ghost -> ghost() }; live() }\n}\n",
                "ghost()",
            ),
            (
                "unit.c",
                "C",
                "void f(){ live(); return; ghost(); }",
                "ghost",
            ),
        ] {
            for full in [false, true] {
                let file = File {
                    path: path.into(),
                    language: language.into(),
                    content: src.into(),
                    ..Default::default()
                };
                let mut inv = Inventory {
                    files: vec![file],
                    full,
                    ..Default::default()
                };
                crate::populate_with_options(&mut inv, 1, false);
                let file = &mut inv.files[0];
                let cold = serde_json::to_vec(&file.call_exclusions).unwrap();
                crate::provider::round_trip(file);
                let file = &inv.files[0];
                if language == "C" && !full {
                    assert!(file.call_exclusions.native().is_empty());
                    continue;
                }
                assert_eq!(
                    serde_json::to_vec(&file.call_exclusions).unwrap(),
                    cold,
                    "{path}"
                );
                let code = filtered(&file, src).unwrap();
                assert_eq!(code.len(), src.len());
                assert_eq!(code.find("live"), src.find("live"));
                if language == "Ruby" {
                    assert!(!code.contains("self"), "{path}: {code}");
                }
                assert!(!code.contains(excluded), "{path}: {code}");
                for (i, b) in src.bytes().enumerate() {
                    if matches!(b, b'\r' | b'\n') {
                        assert_eq!(code.as_bytes()[i], b);
                    }
                }
            }
        }
    }

    #[test]
    fn filtered_declines_split_utf8_and_mismatched_source_sizes() {
        let src = "😀xyz\n";
        let mut file = File {
            content: src.into(),
            ..Default::default()
        };
        file.call_exclusions = Exclusions::Native(vec![1..3]);
        assert!(filtered(&file, src).is_none());
        file.call_exclusions = Exclusions::Native(vec![0..4]);
        assert_eq!(filtered(&file, src).as_deref(), Some("    xyz\n"));
        assert!(filtered(&file, "short").is_none());
    }
}
