// Grammar-gap repairs in recover require a clean, validated replacement.
// Declaration recovery below keeps the original syntax diagnostic.
use super::*;
use std::collections::HashSet;

extern "C" {
    fn ts_node_prev_sibling(n: Node) -> Node;
    fn ts_node_named_descendant_for_byte_range(n: Node, start: u32, end: u32) -> Node;
    fn ts_node_parent(n: Node) -> Node;
}
fn qualify(node: Node) -> Option<Node> {
    if !matches!(node.ty(), b"qualify" | b"ERROR") {
        return None;
    }
    let token = *node.all_children().first()?;
    (token.ty() == b"keyword_qualify"
        && !unsafe { ts_node_is_missing(token) }
        && (node.ty() != b"ERROR" || (token.start() == node.start() && token.end() == node.end())))
    .then_some(token)
}
// PHP permits one trailing comma in a grouped use. The grammar can
// report it as an ERROR containing just the comma, or insert a missing
// clause after the separator. Only patch a real comma following a valid
// member and immediately preceding the closing brace (apart from comments).
fn php_group_comma(group: Node, src: &[u8]) -> Option<usize> {
    let mut members = group
        .all_children()
        .into_iter()
        .rev()
        .filter(|n| n.ty() != b"comment");
    let close = members.next()?;
    if close.ty() != b"}" || unsafe { ts_node_is_missing(close) } {
        return None;
    }
    let mut comma = members.next()?;
    if comma.ty() == b"namespace_use_group_clause"
        && comma.has_error()
        && comma.start() == comma.end()
    {
        comma = members.next()?;
    }
    let prev = members.next()?;
    (matches!(comma.ty(), b"," | b"ERROR")
        && comma.text(src) == b","
        && prev.ty() == b"namespace_use_group_clause"
        && !prev.has_error())
    .then_some(comma.start())
}

pub(super) fn recover(parser: &mut Parser, tree: Tree, src: &[u8], lang: Language) -> Tree {
    let root = unsafe { ts_tree_root_node(tree.0) };
    if !root.has_error() {
        return tree;
    }
    if matches!(lang, Language::Kotlin | Language::Dart) {
        let mut masked = src.to_vec();
        if lang == Language::Kotlin {
            // Reuse only existing whitespace at a verified member end.
            // Offsets must continue to refer to the original source.
            // Older grammars can wrap an entire one-line companion in
            // ERROR, leaving no class_body nodes to inspect. In that
            // case the inner member and companion each need a separator.
            let code = crate::c::strip(src);
            static COMPANION: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(
                || {
                    regex::bytes::Regex::new(
                r"\bcompanion[ \t]+object[ \t]*(?:\w+[ \t]*)?\{[ \t]*(?:fun|val|var)\b[^{}\n]+?([ \t])\}[ \t]*([ \t])\}"
            ).unwrap()
                },
            );
            for cap in COMPANION.captures_iter(&code) {
                for i in [1, 2] {
                    let at = cap.get(i).unwrap().start();
                    if src[at].is_ascii_whitespace() {
                        masked[at] = b';';
                    }
                }
            }
            separate_kotlin_members(root, &mut masked);
        } else {
            mask::dart_patterns(&mut masked);
        }
        if masked != src {
            if let Some(next) = parser.parse(&masked) {
                if !unsafe { ts_tree_root_node(next.0) }.has_error() {
                    return next;
                }
            }
        }
        // A one-line nested class can swallow the outer declaration into
        // ERROR. Accept a retry only when a separator ends a nested class.
        // Semicolons preserve both byte offsets and source line numbers.
        if lang == Language::Kotlin
            && kotlin_members::separate_closing_braces(root, &mut masked, b';')
        {
            // Separating the braces may expose a previously missing
            // class_body whose last member also needs a separator.
            for pass in 0..2 {
                let Some(next) = parser.parse(&masked) else {
                    break;
                };
                let retry = unsafe { ts_tree_root_node(next.0) };
                if !retry.has_error() {
                    if recovered_nested_class(retry, src, &masked) {
                        return next;
                    }
                    break;
                }
                if pass != 0 || !separate_kotlin_members(retry, &mut masked) {
                    break;
                }
            }
        }
        return tree;
    }
    if !matches!(lang, Language::Python | Language::Sql | Language::Php) {
        return tree;
    }
    let mut pending = vec![(root, 0)];
    let mut patches = Vec::new();
    while let Some((node, depth)) = pending.pop() {
        if depth >= LIMIT || !node.has_error() {
            continue;
        }
        if lang == Language::Php {
            if node.ty() == b"namespace_use_group" {
                if let Some(at) = php_group_comma(node, src) {
                    patches.push((node, at, b' '));
                }
                continue;
            }
        } else if lang == Language::Python {
            if node.ty() == b"ERROR"
                && matches!(src.get(node.end()), Some(34 | 39))
                && node.end() - node.start() <= 2
            {
                let at = match node.text(src).to_ascii_lowercase().as_slice() {
                    b"t" | b"tr" => Some(0),
                    b"rt" => Some(1),
                    _ => None,
                };
                if let Some(at) = at {
                    patches.push((node, node.start() + at, b'f'));
                    continue;
                }
            }
        } else {
            if let Some(tok) = qualify(node) {
                patches.push((tok, tok.start(), b'_'))
            }
            if node.ty() == b"ERROR" {
                let mut prev = unsafe { ts_node_prev_sibling(node) };
                for _ in depth..LIMIT {
                    if prev.id.is_null() || prev.has_error() {
                        break;
                    }
                    if let Some(tok) = qualify(prev) {
                        patches.push((tok, tok.start(), b'_'));
                        break;
                    }
                    let Some(&last) = prev.all_children().last() else {
                        break;
                    };
                    prev = last;
                }
            }
        }
        pending.extend(node.all_children().into_iter().map(|n| (n, depth + 1)));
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
    let mut groups = HashSet::new();
    let starts: HashSet<_> = patches.iter().map(|p| p.0.start()).collect();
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
        if lang == Language::Php {
            if id.end() != token.end()
                || id.ty() != b"namespace_use_group"
                || parent.ty() != b"namespace_use_declaration"
            {
                return tree;
            }
        } else if lang == Language::Sql {
            if id.end() != token.end()
                || parent.ty() != b"relation"
                || !parent.field(b"alias").is_some_and(|n| n.id == id.id)
            {
                return tree;
            }
        } else {
            if id.ty() != b"string_start" || parent.ty() != b"string" {
                return tree;
            }
            let group = unsafe { ts_node_parent(parent) };
            if !group.id.is_null()
                && group.ty() == b"concatenated_string"
                && groups.insert(group.start())
                && group
                    .children()
                    .iter()
                    .any(|n| n.ty() == b"string" && !starts.contains(&n.start()))
            {
                return tree;
            }
        }
    }
    next
}

fn separate_kotlin_members(root: Node, masked: &mut [u8]) -> bool {
    let mut changed = false;
    for at in kotlin_member_ends(root, masked) {
        if matches!(masked.get(at), Some(b' ' | b'\t')) {
            masked[at] = b';';
            changed = true;
        }
    }
    changed
}

fn recovered_nested_class(root: Node, src: &[u8], masked: &[u8]) -> bool {
    let mut pending = vec![(root, 0)];
    while let Some((n, depth)) = pending.pop() {
        if depth >= LIMIT {
            continue;
        }
        for child in n.children() {
            if matches!(n.ty(), b"class_body" | b"enum_class_body")
                && child.ty() == b"class_declaration"
                && src.get(child.end()) != masked.get(child.end())
            {
                return true;
            }
            pending.push((child, depth + 1));
        }
    }
    false
}

// Kotlin expects a hidden separator after a final member on the same
// line as the class brace. Validate just those insertions, never extracting
// symbols from the shifted copy.
fn kotlin_member_ends(root: Node, src: &[u8]) -> Vec<usize> {
    let mut pending = vec![(root, 0)];
    let mut offsets = Vec::new();
    while let Some((n, depth)) = pending.pop() {
        if depth >= LIMIT || !n.has_error() {
            continue;
        }
        pending.extend(n.children().into_iter().map(|c| (c, depth + 1)));
        if n.ty() == b"class_body" {
            let children = n.all_children();
            if let Some((close, before)) = children.split_last() {
                let Some(member) = before.iter().rev().find(|m| m.ty() != b"multiline_comment")
                else {
                    continue;
                };
                let member = if member.ty() == b"ERROR" {
                    let members = member.children();
                    if members.len() != 1 {
                        continue;
                    }
                    members[0]
                } else {
                    *member
                };
                if close.ty() == b"}"
                    && !unsafe { ts_node_is_missing(*close) }
                    && matches!(
                        member.ty(),
                        b"function_declaration"
                            | b"property_declaration"
                            | b"companion_object"
                            | b"class_declaration"
                    )
                    && !member.has_error()
                    && !src[member.end()..close.start()].contains(&b'\n')
                {
                    offsets.push(member.end());
                }
            }
        }
    }
    offsets
}

pub(super) fn kotlin_member_separators(parser: &mut Parser, root: Node, src: &[u8]) -> bool {
    let mut offsets = kotlin_member_ends(root, src);
    if offsets.is_empty() {
        return false;
    }
    offsets.sort_unstable();
    let mut patched = Vec::with_capacity(src.len() + offsets.len());
    let mut last = 0;
    for at in offsets {
        patched.extend_from_slice(&src[last..at]);
        patched.push(b';');
        last = at;
    }
    patched.extend_from_slice(&src[last..]);
    parser
        .parse(&patched)
        .is_some_and(|tree| !unsafe { ts_tree_root_node(tree.0) }.has_error())
}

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
    unsafe { ts_parser_set_timeout_micros(parser.0, retry_micros) };
    let tree = parser.parse(&masked).ok_or(())?;
    let next = unsafe { ts_tree_root_node(tree.0) };
    // A second broken declaration can look like a newly recovered symbol.
    if next.has_error() {
        return Ok(None);
    }
    let before = secondary::walk(root, src, lang);
    let declarations = secondary::walk(next, src, lang);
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
            declarations(&mut parser, root, src, src, Language::Rust, 0),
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
                    TIMEOUT_MICROS
                ),
                Ok(None)
            ));
        });
    }

    #[test]
    fn python_retry_requires_a_strict_superset() {
        let src = b"def first(): pass\ndef second(): pass\ndef third(): pass\n";
        with_root(src, |root| {
            let original = secondary::walk(root, src, Language::Python);
            assert_eq!(additions(&original, &original), None);
            let mut subset = secondary::walk(root, src, Language::Python);
            subset.rows.truncate(1);
            let mut replacement = secondary::walk(root, src, Language::Python);
            replacement.rows.remove(0);
            assert_eq!(additions(&subset, &replacement), None);
            // A shortened declaration can silently reassign calls to another owner.
            let changed = b"def first(): return 1\ndef extra(): pass\n";
            with_root(changed, |next| {
                let rows = secondary::walk(next, changed, Language::Python);
                assert_eq!(additions(&subset, &rows), None);
            });
            assert_eq!(additions(&subset, &original), Some(vec![false, true, true]));
        });
    }
}
