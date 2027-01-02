// Retry only errors with a known grammar gap. Accept the replacement tree
// only if it is clean and every changed byte binds to the expected node.
use super::*;

extern "C" {
    fn ts_node_named_descendant_for_byte_range(n: Node, start: u32, end: u32) -> Node;
    fn ts_node_parent(n: Node) -> Node;
}

#[path = "../lang/dart/repairs.rs"]
mod dart;
#[path = "../lang/data/repairs.rs"]
mod data;
#[path = "../lang/scientific/repairs.rs"]
mod julia;
#[path = "../lang/jvm/repairs.rs"]
mod jvm;
#[path = "../lang/php/repairs.rs"]
mod php;
#[path = "../lang/python/repairs.rs"]
mod python;

pub(super) fn recover(parser: &mut Parser, tree: Tree, src: &[u8], lang: Language) -> Tree {
    let root = unsafe { ts_tree_root_node(tree.0) };
    if !root.has_error() {
        return tree;
    }
    match lang {
        Language::Julia => masked(parser, tree, src, root, julia::mask),
        Language::Kotlin => jvm::recover(parser, tree, src, root),
        Language::Dart => masked(parser, tree, src, root, dart::mask),
        Language::Php => patched::<php::GroupedUse>(parser, tree, src, root),
        Language::Python => patched::<python::TemplateStrings>(parser, tree, src, root),
        Language::Sql => patched::<data::SqlAlias>(parser, tree, src, root),
        _ => tree,
    }
}

fn masked(
    parser: &mut Parser,
    tree: Tree,
    src: &[u8],
    root: Node,
    mask: fn(Node, &[u8], &mut [u8]),
) -> Tree {
    let mut text = src.to_vec();
    mask(root, src, &mut text);
    (text != src)
        .then(|| parser.parse(&text))
        .flatten()
        .filter(|t| !unsafe { ts_tree_root_node(t.0) }.has_error())
        .unwrap_or(tree)
}

// Keep the original token to validate its replacement against the new tree.
type Patch = (Node, usize, u8);

trait Repair: Default {
    /// Return true to visit children of this node.
    fn collect(node: Node, src: &[u8], depth: u32, patches: &mut Vec<Patch>) -> bool;
    fn prepare(&mut self, _patches: &[Patch]) {}
    fn accepts(&mut self, token: Node, replacement: Node, parent: Node) -> bool;
}

fn patched<R: Repair>(parser: &mut Parser, tree: Tree, src: &[u8], root: Node) -> Tree {
    let mut pending = vec![(root, 0)];
    let mut patches = Vec::new();
    while let Some((node, depth)) = pending.pop() {
        if depth < LIMIT && node.has_error() && R::collect(node, src, depth, &mut patches) {
            pending.extend(node.all_children().into_iter().map(|n| (n, depth + 1)));
        }
    }
    if patches.is_empty() {
        return tree;
    }
    let mut masked = src.to_vec();
    for &(_, at, b) in &patches {
        masked[at] = b
    }
    let Some(next) = parser.parse(&masked) else {
        return tree;
    };
    let root = unsafe { ts_tree_root_node(next.0) };
    if root.has_error() {
        return tree;
    }
    let mut rule = R::default();
    rule.prepare(&patches);
    for (token, _, _) in patches {
        let id = unsafe {
            ts_node_named_descendant_for_byte_range(root, token.start() as u32, token.end() as u32)
        };
        if id.id.is_null() || id.start() != token.start() {
            return tree;
        }
        let parent = unsafe { ts_node_parent(id) };
        if parent.id.is_null() {
            return tree;
        }
        if !rule.accepts(token, id, parent) {
            return tree;
        }
    }
    next
}

#[path = "../lang/data/syntax_recovery.rs"]
mod data_syntax_recovery;
use self::data_syntax_recovery::qualify;

#[path = "../lang/php/syntax_recovery.rs"]
mod php_syntax_recovery;
use self::php_syntax_recovery::php_group_comma;

#[path = "../lang/jvm/syntax_recovery.rs"]
mod jvm_syntax_recovery;
use self::jvm_syntax_recovery::kotlin_member_ends;
pub(super) use self::jvm_syntax_recovery::kotlin_member_separators;

pub(super) struct DeclarationRetry {
    // Own the nodes borrowed by declarations through metadata extraction.
    _tree: Tree,
    pub declarations: Declarations,
    pub added: Vec<bool>,
}

// Python expands tabs to the next multiple of eight, even in mixed indentation.
fn indentation(prefix: &[u8]) -> usize {
    prefix.iter().fold(0, |column, byte| match byte {
        b'\t' => (column / 8 + 1) * 8,
        12 => 0,
        _ => column + 1,
    })
}

fn line_prefix(node: Node, src: &[u8]) -> &[u8] {
    let column = unsafe { ts_node_start_point(node).column } as usize;
    &src[node.start() - column..node.start()]
}

// Rust can wrap the entire file in ERROR, including complete items before
// the damaged one. Start at the first unparsed child so those items survive.
fn rust_error_start(node: Node, children: &[Node]) -> Node {
    let mut prefix = 0;
    for (i, child) in children.iter().enumerate() {
        if child.has_error() {
            break;
        }
        match child.ty() {
            // Outer attributes belong with the following item, even if broken.
            b"attribute_item" | b"line_comment" | b"block_comment" => continue,
            b"use_declaration" | b"macro_definition" => prefix = i + 1,
            ty if ty.ends_with(b"_item") => prefix = i + 1,
            _ => break,
        }
    }
    children.get(prefix).copied().unwrap_or(node)
}

fn starter(node: Node, src: &[u8], lang: Language) -> bool {
    let text = node.text(src);
    match lang {
        Language::Python => {
            matches!(
                node.ty(),
                b"identifier" | b"def" | b"class" | b"async" | b"@"
            ) && matches!(text, b"def" | b"class" | b"async" | b"@")
        }
        Language::Rust => {
            (node.ty() == b"identifier" || node.ty() == text)
                && matches!(
                    text,
                    b"fn"
                        | b"struct"
                        | b"enum"
                        | b"trait"
                        | b"impl"
                        | b"pub"
                        | b"async"
                        | b"unsafe"
                        | b"const"
                        | b"extern"
                        | b"mod"
                        | b"#"
                )
        }
        _ => false,
    }
}

// The grammar can lex a keyword as an identifier inside ERROR. Use only
// complete leaves, never text within a string, comment or larger identifier.
fn declaration_gap(root: Node, src: &[u8], lang: Language) -> Option<std::ops::Range<usize>> {
    let mut pending = vec![(root, 0, None)];
    while let Some((node, depth, mut error)) = pending.pop() {
        if depth >= LIMIT || matches!(node.ty(), b"string" | b"comment" | b"concatenated_string") {
            continue;
        }
        if lang == Language::Rust
            && matches!(
                node.ty(),
                b"string_literal"
                    | b"raw_string_literal"
                    | b"char_literal"
                    | b"line_comment"
                    | b"block_comment"
                    | b"token_tree"
                    | b"macro_definition"
            )
        {
            continue;
        }
        if error.is_none() && !node.has_error() {
            continue;
        }
        let children = node.all_children();
        if error.is_none() && node.ty() == b"ERROR" {
            let start = if lang == Language::Rust {
                rust_error_start(node, &children)
            } else {
                node
            };
            let line = line_prefix(start, src);
            let width = line
                .iter()
                .take_while(|&&b| matches!(b, b' ' | b'\t' | 12))
                .count();
            error = Some((start.start(), indentation(&line[..width])));
        }
        if children.is_empty() {
            let Some((start, indent)) = error else {
                continue;
            };
            if node.start() <= start || !starter(node, src, lang) {
                continue;
            }
            let prefix = line_prefix(node, src);
            if !prefix.iter().rev().all(|b| matches!(b, b' ' | b'\t' | 12)) {
                continue;
            }
            if indentation(prefix) <= indent {
                return Some(start..node.start());
            }
        }
        pending.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, depth + 1, error)),
        );
    }
    None
}

// Declarations are emitted in source order. Match the old rows as
// a subsequence, including the source position to distinguish repeated names.
fn additions(before: &Declarations, after: &Declarations) -> Option<Vec<bool>> {
    if after.exceeded || before.exceeded || after.rows.len() <= before.rows.len() {
        return None;
    }
    let mut old = 0;
    let mut added = Vec::with_capacity(after.rows.len());
    for (i, row) in after.rows.iter().enumerate() {
        let same = before.rows.get(old).is_some_and(|prev| {
            row.node.start() == prev.node.start()
                && row.node.end() == prev.node.end()
                && row.kind == prev.kind
                && row.flags == prev.flags
                && after.scope(Some(i)) == before.scope(Some(old))
        });
        added.push(!same);
        old += usize::from(same);
    }
    (old == before.rows.len()).then_some(added)
}

pub(super) fn declarations(
    parser: &mut Parser,
    root: Node,
    src: &[u8],
    input: &[u8],
    lang: Language,
    retry_micros: u64,
    walk: impl Fn(Node, &[u8]) -> Declarations,
) -> Result<Option<DeclarationRetry>, ()> {
    let Some(gap) = declaration_gap(root, input, lang) else {
        return Ok(None);
    };
    // Only report exhaustion if there was a declaration to retry.
    // Passing zero to tree-sitter would disable its timeout.
    if retry_micros == 0 {
        return Err(());
    }
    let mut masked = input.to_vec();
    for byte in &mut masked[gap] {
        if !matches!(*byte, b'\r' | b'\n' | b'\t' | 12) {
            *byte = b' ';
        }
    }
    parser.micros = retry_micros;
    let tree = parser.parse(&masked).ok_or(())?;
    let next = unsafe { ts_tree_root_node(tree.0) };
    // A second broken declaration can look like a newly recovered symbol.
    if next.has_error() {
        return Ok(None);
    }
    let before = walk(root, src);
    let declarations = walk(next, src);
    Ok(
        additions(&before, &declarations).map(|added| DeclarationRetry {
            _tree: tree,
            declarations,
            added,
        }),
    )
}

#[cfg(test)]
mod rust_tests {
    use super::*;

    #[test]
    fn rust_gap_only_uses_declaration_leaves() {
        for suffix in [
            "// fn fake() {}\n",
            "/*\nfn fake() {}\n*/\n",
            "\"\nfn fake() {}\n\"\n",
            "r#\"\nfn fake() {}\n\"#\n",
            "    fn deeper() {}\n",
            "notfn fake() {}\n",
            "tokens! {\nfn fake() {}\n}\n",
        ] {
            let src = format!("const X: [i32; 1] = [\n{suffix}");
            let mut parser = Parser::new(unsafe { tree_sitter_rust() });
            let Some(tree) = parser.parse(src.as_bytes()) else {
                panic!("timeout")
            };
            let root = unsafe { ts_tree_root_node(tree.0) };
            assert!(root.has_error());
            assert_eq!(
                declaration_gap(root, src.as_bytes(), Language::Rust),
                None,
                "{suffix}"
            );
        }
    }

    #[test]
    fn rust_gap_preserves_prefix_and_respects_timeout() {
        let prefix = "fn before() {}\n";
        let gap = "let v = [\n";
        let src = format!("{prefix}{gap}pub fn after() {{ before(); }}\nstruct Later;\nimpl Later {{ fn method(&self) {{ after(); }} }}\n");
        let src = src.as_bytes();
        let mut parser = Parser::new(unsafe { tree_sitter_rust() });
        let Some(tree) = parser.parse(src) else {
            panic!("timeout")
        };
        let root = unsafe { ts_tree_root_node(tree.0) };
        assert_eq!(
            declaration_gap(root, src, Language::Rust),
            Some(prefix.len()..prefix.len() + gap.len())
        );
        assert!(matches!(
            declarations(
                &mut parser,
                root,
                src,
                src,
                Language::Rust,
                0,
                secondary::walk::<secondary::Rust>
            ),
            Err(())
        ));
    }

    #[test]
    fn rust_retry_shares_the_first_parse_budget() {
        // Enough tokens to reach tree-sitter's periodic timeout check.
        let src = format!(
            "fn before() {{}}\nconst X: [i32; 1] = [\nfn after() {{ {} }}\n",
            "before();".repeat(512)
        );
        let run = |elapsed| {
            FIRST_PARSE_MICROS.set(Some(elapsed));
            parse("worker.rs", "Rust", src.as_bytes())
        };
        let recovered = run(0);
        assert!(recovered
            .entities
            .iter()
            .any(|e| e.name == "after" && e.recovered));
        for elapsed in [TIMEOUT_MICROS, TIMEOUT_MICROS - 1] {
            let parsed = run(elapsed);
            assert!(parsed.entities.iter().any(|e| e.name == "before"));
            assert!(!parsed.entities.iter().any(|e| e.recovered));
            assert!(parsed.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
            assert!(parsed.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT"));
        }

        FIRST_PARSE_MICROS.set(Some(TIMEOUT_MICROS));
        let no_gap = parse(
            "worker.rs",
            "Rust",
            b"const X: [i32; 1] = [\n// fn fake() {}\n",
        );
        assert_eq!(no_gap.failures.len(), 1, "{:?}", no_gap.failures);
        assert_eq!(no_gap.failures[0].code, "E_PARSE_ERROR");
    }
}

#[cfg(test)]
mod python_tests {
    use super::*;

    fn with_root(src: &[u8], check: impl FnOnce(Node)) {
        let mut parser = Parser::new(unsafe { tree_sitter_python() });
        let Some(tree) = parser.parse(src) else {
            panic!("parser timed out")
        };
        check(unsafe { ts_tree_root_node(tree.0) })
    }

    #[test]
    fn python_gap_uses_leaves_and_indentation() {
        for src in [
            &b"broken = [\n# def fake():\n"[..],
            b"broken = [\n'''\ndef fake():\n'''\n",
            b"broken = [\n    def deeper():\n        target()\n",
            b"broken = [\nnotdef after():\n    target()\n",
        ] {
            with_root(src, |root| {
                assert!(root.has_error());
                assert_eq!(declaration_gap(root, src, Language::Python), None);
            });
        }
        let src = b"broken = [\n# def fake():\nasync def after():\n    target()\nclass Later:\n    def method(self):\n        before()\n";
        with_root(src, |root| {
            assert_eq!(
                declaration_gap(root, src, Language::Python),
                Some(0..b"broken = [\n# def fake():\n".len())
            );
        });
    }

    #[test]
    fn python_gap_uses_leaves_for_class_and_async() {
        for (starter, expected) in [("class After:", "After"), ("async def after():", "after")] {
            let source = format!("def before(): pass\nbroken = [\n{starter}\n    target()\nclass Later:\n    def method(self):\n        before()\n");
            let parsed = parse("worker.py", "Python", source.as_bytes());
            assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
            assert!(
                parsed
                    .entities
                    .iter()
                    .any(|e| e.name == expected && e.recovered),
                "{parsed:?}"
            );
            assert!(!parsed.entities[0].recovered);
            if expected == "After" {
                assert!(parsed
                    .entities
                    .iter()
                    .any(|e| e.name == "Later.method" && !e.recovered));
            }
        }
    }

    #[test]
    fn python_retry_shares_the_first_parse_budget() {
        let src = b"def before(): pass\nbroken = [\ndef after():\n    before()\nclass Later:\n    def method(self):\n        after()\n";
        let run = |elapsed, source: &[u8]| {
            FIRST_PARSE_MICROS.set(Some(elapsed));
            parse("worker.py", "Python", source)
        };
        let expired = run(TIMEOUT_MICROS, src);
        assert!(expired.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT"));
        assert!(expired.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
        assert_eq!(expired.entities.len(), 1);
        assert_eq!(expired.entities[0].name, "before");
        assert!(!expired.entities[0].recovered);

        // As in the Rust control, force a one-microsecond remainder and
        // supply enough tokens for tree-sitter to check its deadline.
        let long = format!(
            "def before(): pass\nbroken = [\ndef after():\n{}",
            "    before()\n".repeat(512)
        );
        let timed_out = run(TIMEOUT_MICROS - 1, long.as_bytes());
        assert!(timed_out
            .failures
            .iter()
            .any(|d| d.code == "E_PARSE_TIMEOUT"));
        assert!(timed_out.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
        assert!(timed_out.entities.iter().any(|e| e.name == "before"));
        assert!(!timed_out.entities.iter().any(|e| e.recovered));

        let recovered = run(0, src);
        assert_eq!(recovered.failures.len(), 1);
        assert_eq!(recovered.failures[0].code, "E_PARSE_ERROR");
        assert!(recovered
            .entities
            .iter()
            .any(|e| e.name == "after" && e.recovered));

        // Without a candidate, no retry was lost to the deadline.
        let no_gap = run(TIMEOUT_MICROS, b"broken = [\n# def fake():\n");
        assert_eq!(no_gap.failures.len(), 1);
        assert_eq!(no_gap.failures[0].code, "E_PARSE_ERROR");
    }

    #[test]
    fn python_retry_rejects_incomplete_declarations() {
        let src = b"items = [\ndef valid():\n    send()\nclass Missing(\n    def run(self):\n        send(\n";
        with_root(src, |root| {
            assert!(declaration_gap(root, src, Language::Python).is_some());
            let mut parser = Parser::new(unsafe { tree_sitter_python() });
            assert!(matches!(
                declarations(
                    &mut parser,
                    root,
                    src,
                    src,
                    Language::Python,
                    TIMEOUT_MICROS,
                    secondary::walk::<secondary::Python>
                ),
                Ok(None)
            ));
        });
    }

    #[test]
    fn python_retry_requires_a_strict_superset() {
        let src = b"def first(): pass\ndef second(): pass\ndef third(): pass\n";
        with_root(src, |root| {
            let original = secondary::walk::<secondary::Python>(root, src);
            assert_eq!(additions(&original, &original), None);
            let mut subset = secondary::walk::<secondary::Python>(root, src);
            subset.rows.truncate(1);
            let mut replacement = secondary::walk::<secondary::Python>(root, src);
            replacement.rows.remove(0);
            assert_eq!(additions(&subset, &replacement), None);
            // A shortened declaration can silently reassign calls to another owner.
            let changed = b"def first(): return 1\ndef extra(): pass\n";
            with_root(changed, |next| {
                let rows = secondary::walk::<secondary::Python>(next, changed);
                assert_eq!(additions(&subset, &rows), None);
            });
            assert_eq!(additions(&subset, &original), Some(vec![false, true, true]));
        });
    }
}
