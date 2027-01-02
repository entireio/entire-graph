//! Table references must be read before the declaration projection masks
//! ALTER TABLE, DELETE, foreign keys and routine bodies.
use super::*;

// Mask comments without losing quotes around individual schema or table names.
pub(crate) fn declaration_text(signature: &str) -> std::borrow::Cow<'_, str> {
    if !signature.contains("/*") && !signature.contains("--") {
        return signature.into();
    }
    String::from_utf8(scan(signature.as_bytes(), Mask::Comments)).map_or(
        std::borrow::Cow::Borrowed(signature),
        std::borrow::Cow::Owned,
    )
}

pub(crate) struct Site {
    pub offset: usize,
    pub line: usize,
    pub table: Vec<String>,
    pub kind: &'static str,
    pub alter: Option<Vec<String>>,
}

// Expose only static SQL in a quoted SQL/PLpgSQL routine, keeping file offsets
// intact. In particular, EXECUTE strings stay literals in the inner parse.
fn project_routine(block: &mut [u8]) {
    static BODY: LazyLock<crate::next::pattern::bytes::Regex> = LazyLock::new(|| {
        crate::next::pattern::bytes::Regex::new(
            r"(?i)\bas\s+(?:(\$[a-z0-9_]*\$|')|(?:begin|select)\b)",
        )
    });
    static LANGUAGE: LazyLock<crate::next::pattern::bytes::Regex> =
        LazyLock::new(|| crate::next::pattern::bytes::Regex::new(r#"(?i)\blanguage\s+["']?(\w+)"#));
    let visible = scan(block, Mask::Literals);
    let Some(body) = BODY.captures(&visible) else {
        return;
    };
    let Some(tag) = body.get(1) else {
        // AS BEGIN / AS SELECT starts an unquoted body. Reuse the dialect
        // projection so a later AS 'alias' cannot hide the surrounding SQL.
        dialects::prepare(&block.to_vec(), block, &mut Vec::new());
        return;
    };
    let start = tag.end();
    let Some(size) = visible[start..]
        .windows(tag.len())
        .position(|w| w == tag.as_bytes())
    else {
        blank(block);
        return;
    };
    let end = start + size;
    if LANGUAGE
        .captures(&visible)
        .and_then(|c| c.get(1))
        .is_some_and(|lang| {
            !lang.as_bytes().eq_ignore_ascii_case(b"sql")
                && !lang.as_bytes().eq_ignore_ascii_case(b"plpgsql")
        })
    {
        blank(block);
        return;
    }
    blank(&mut block[..start]);
    blank(&mut block[end..]);
    if tag.as_bytes() == b"'" {
        let mut i = start;
        while i + 1 < end {
            if block[i..].starts_with(b"''") {
                block[i] = b' ';
                i += 1;
            }
            i += 1;
        }
    }
    // A one-line SQL function need not include a terminator inside its quotes.
    block[end] = b';';
}

fn identifier(n: Node, src: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(n.text(src)).ok()?;
    Some(if text.starts_with(['"', '`']) {
        text.get(1..text.len() - 1)?.to_owned()
    } else {
        text.to_ascii_lowercase()
    })
}

fn object(n: Node, src: &[u8]) -> Option<Vec<String>> {
    let parts: Vec<_> = n
        .children()
        .into_iter()
        .filter(|c| matches!(c.ty(), b"identifier" | b"literal"))
        .filter_map(|c| identifier(c, src))
        .collect();
    (!parts.is_empty()).then_some(parts)
}

fn reference_timeout(path: &str) -> Diagnostic {
    let mut failure = diagnostic(
        path,
        "E_PARSE_TIMEOUT",
        "SQL table reference scan exceeded 5s".into(),
    );
    failure.language = "SQL".into();
    failure.effect_on_semantic_completeness =
        "SQL table dependencies are unavailable for this file".into();
    failure
}

fn project_values<N: Copy>(
    root: N,
    masked: &mut [u8],
    has_error: impl Fn(N) -> bool,
    children: impl Fn(N) -> Vec<N>,
    token: impl Fn(N) -> (&'static [u8], usize, usize),
) -> bool {
    if !has_error(root) {
        return false;
    }
    // Recovery can split adjacent CTEs across nested error nodes. Walk
    // those nodes in source order, keeping valid subtrees opaque.
    let mut tokens = Vec::new();
    let mut todo = vec![root];
    while let Some(node) = todo.pop() {
        let (kind, start, end) = token(node);
        if has_error(node) {
            let parts = children(node);
            if !parts.is_empty() {
                todo.extend(parts.into_iter().rev());
                continue;
            }
        }
        if !matches!(kind, b"comment" | b"marginalia") {
            tokens.push((kind, start, end));
        }
    }
    let mut changed = false;
    let mut in_with = false;
    for (i, &(kind, _, _)) in tokens.iter().enumerate() {
        match kind {
            b"keyword_with" => in_with = true,
            b";" => in_with = false,
            b"keyword_as" if in_with => {
                let span = match &tokens[i + 1..] {
                    [(b"(", _, _), (b"ERROR", start, end), (b"(", _, _), ..] => *start..*end,
                    [(b"(", _, start), (b"(", end, _), ..] => *start..*end,
                    _ => continue,
                };
                let Some(bytes) = masked.get_mut(span) else {
                    continue;
                };
                if bytes.trim_ascii().eq_ignore_ascii_case(b"values") {
                    let start = bytes.len() - bytes.trim_ascii_start().len();
                    bytes[start..start + 6].copy_from_slice(b"SELECT");
                    changed = true;
                }
            }
            _ => {}
        }
    }
    changed
}

pub(crate) fn references(f: &File, mut visit: impl FnMut(Site)) -> Result<(), Diagnostic> {
    let mut src = without_copy_data(&f.content);
    for s in f.symbols.iter().filter(|s| s.kind == "function") {
        if let Some(block) = src.get_mut(s.source_start_byte..s.source_end_byte) {
            project_routine(block);
        }
    }
    let mut parser = Parser::new(unsafe { tree_sitter_sql() });
    // Parse the identifier-masked copy; names are read from src.
    let mut masked = src.clone();

    let code = scan(&src, Mask::Literals);
    // The ON table is a dependency even for a trigger whose body
    // mentions only another table. Its header is absent from the DML tree.
    let (mut cursor, mut line) = (0, 1);
    dialects::sqlite_schema(&code, &mut masked, |_, _, _, table| {
        line += src[cursor..table.start]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        cursor = table.start;
        let Ok(name) = std::str::from_utf8(&src[table]) else {
            return;
        };
        let name = if name.starts_with('"') {
            name[1..name.len() - 1].replace("\"\"", "\"")
        } else {
            name.to_ascii_lowercase()
        };
        visit(Site {
            offset: cursor,
            line,
            table: vec![name],
            kind: "sql_trigger_table",
            alter: None,
        });
    });

    if !masked.is_ascii() {
        crate::syntax::mask::identifiers(&mut masked, crate::syntax::mask::Names::Sql);
    }
    let Some(tree) = parser.parse(&masked) else {
        return Err(reference_timeout(&f.path));
    };
    let tree = if project_values(
        unsafe { ts_tree_root_node(tree.0) },
        &mut masked,
        Node::has_error,
        Node::all_children,
        |n| (n.ty(), n.start(), n.end()),
    ) {
        drop(tree);
        parser
            .parse(&masked)
            .ok_or_else(|| reference_timeout(&f.path))?
    } else {
        tree
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut todo = vec![(root, b"".as_slice(), None)];
    let mut aliases: Vec<(usize, usize, String)> = Vec::new();
    while let Some((node, parent, mut alter)) = todo.pop() {
        while aliases
            .last()
            .is_some_and(|(_, end, _)| *end <= node.start())
        {
            aliases.pop();
        }
        let children = node.children();
        if node.ty() == b"alter_table" {
            alter = children
                .iter()
                .copied()
                .find(|c| c.ty() == b"object_reference");
        }
        // A non-recursive CTE can read the table it shadows. Its name
        // becomes visible to later CTEs and the query after its own body.
        let recursive = children.iter().any(|c| c.ty() == b"keyword_recursive");
        for cte in children.iter().filter(|c| c.ty() == b"cte") {
            if let Some(name) = cte
                .children()
                .into_iter()
                .find(|c| c.ty() == b"identifier")
                .and_then(|n| identifier(n, &src))
            {
                aliases.push((
                    if recursive { node.start() } else { cte.end() },
                    node.end(),
                    name,
                ));
            }
        }
        // The grammar inlines _truncate_statement directly under statement.
        let truncate =
            node.ty() == b"statement" && children.iter().any(|c| c.ty() == b"keyword_truncate");
        let mut previous = b"".as_slice();
        for child in &children {
            if child.ty() == b"object_reference" {
                let kind = match node.ty() {
                    b"column_definition" | b"constraint" if previous == b"keyword_references" => {
                        "sql_foreign_key"
                    }
                    _ if truncate => "sql_write",
                    b"insert" | b"from" => "sql_write",
                    b"relation" if parent == b"update" => "sql_write",
                    b"relation" => "sql_read",
                    _ => continue,
                };
                let Some(table) = object(*child, &src) else {
                    continue;
                };
                if kind == "sql_read"
                    && aliases.iter().any(|(start, _, name)| {
                        *start <= child.start() && table.len() == 1 && *name == table[0]
                    })
                {
                    continue;
                }
                visit(Site {
                    offset: child.start(),
                    line: unsafe { ts_node_start_point(*child).row } as usize + 1,
                    table,
                    kind,
                    alter: alter.and_then(|n| object(n, &src)),
                });
            }
            if child.ty() != b"comment" {
                previous = child.ty();
            }
        }
        todo.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, node.ty(), alter)),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_timeout_identifies_the_missing_dependencies() {
        let d = reference_timeout("schema.sql");
        assert_eq!(d.file_path, "schema.sql");
        assert_eq!(d.language, "SQL");
        assert_eq!(d.code, "E_PARSE_TIMEOUT");
        assert_eq!(d.effect_scope, "file");
        assert!(d.effect_on_semantic_completeness.contains("dependencies"));
    }

    #[test]
    fn unfinished_body_is_hidden_and_plain_sql_is_preserved() {
        let mut broken = b"CREATE FUNCTION f() RETURNS int AS $$ SELECT * FROM phantom;".to_vec();
        project_routine(&mut broken);
        assert!(broken.trim_ascii().is_empty());
        let sql = b"BEGIN ATOMIC SELECT id FROM items; END";
        let mut block = sql.to_vec();
        project_routine(&mut block);
        assert_eq!(&block, sql);
    }
}
