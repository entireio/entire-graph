//! Table references must be read before the declaration projection masks
//! ALTER TABLE, DELETE, foreign keys and routine bodies.
use super::*;

// Mask comments without losing quotes around individual schema or table names.
pub(crate) fn declaration_text<'a>(f: &File, signature: &'a str) -> std::borrow::Cow<'a, str> {
    let rules = f.sql().dialect.rules();
    if rules.scan.is_none() && !signature.contains("/*") && !signature.contains("--") {
        return signature.into();
    }
    String::from_utf8(f.sql().dialect.scan(signature.as_bytes(), Mask::Comments)).map_or(
        std::borrow::Cow::Borrowed(signature),
        std::borrow::Cow::Owned,
    )
}

/// One table use. A dialect's reader and the grammar both produce these, and
/// the linker treats them alike.
pub(crate) struct Site {
    /// Where the file starts to write the name, delimiter included.
    pub offset: usize,
    pub line: usize,
    pub table: Vec<String>,
    pub kind: &'static str,
    pub alter: Option<Vec<String>>,
}

// Expose only static SQL in a quoted SQL/PLpgSQL routine, keeping file offsets
// intact. In particular, EXECUTE strings stay literals in the inner parse.
fn project_routine(block: &mut [u8], dialect: SqlDialect) {
    static BODY: LazyLock<crate::next::pattern::bytes::Regex> = LazyLock::new(|| {
        crate::next::pattern::bytes::Regex::new(
            r"(?i)\bas\s+(?:(\$[a-z0-9_]*\$|')|(?:begin|select)\b)",
        )
    });
    static LANGUAGE: LazyLock<crate::next::pattern::bytes::Regex> =
        LazyLock::new(|| crate::next::pattern::bytes::Regex::new(r#"(?i)\blanguage\s+["']?(\w+)"#));
    let visible = dialect.scan(block, Mask::Literals);
    let Some(body) = BODY.captures(&visible) else {
        return;
    };
    let Some(tag) = body.get(1) else {
        // AS BEGIN / AS SELECT starts an unquoted body. Reuse the dialect
        // projection so a later AS 'alias' cannot hide the surrounding SQL.
        guess(dialect, &block.to_vec(), block, &mut Vec::new());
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

/// `rules` are those of the file's dialect, or None where SQL is not selected.
fn identifier(n: Node, src: &[u8], rules: Option<&names::Rules>) -> Option<String> {
    let text = std::str::from_utf8(n.text(src)).ok()?;
    if let Some(rules) = rules {
        return Some(rules.alias(&names::Segment::parse(text)));
    }
    Some(if text.starts_with(['"', '`']) {
        text.get(1..text.len() - 1)?.to_owned()
    } else {
        text.to_ascii_lowercase()
    })
}

fn object(n: Node, src: &[u8], rules: Option<&names::Rules>) -> Option<Vec<String>> {
    if let Some(rules) = rules {
        let parts = names::path_at(src, n.start(), rules)?.parts;
        // A single part can be the name of a CTE.
        let fold = |s| {
            if parts.len() == 1 {
                rules.alias(s)
            } else {
                rules.fold(s)
            }
        };
        return Some(parts.iter().map(fold).collect());
    }
    let parts: Vec<_> = n
        .children()
        .into_iter()
        .filter(|c| matches!(c.ty(), b"identifier" | b"literal"))
        .filter_map(|c| identifier(c, src, None))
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

pub(crate) fn references(f: &File, mut visit: impl FnMut(Site)) -> Result<(), Diagnostic> {
    let dialect = f.sql().dialect;
    let rules = crate::next::use_family("SQL").then(|| names::rules(f).tables());
    let rules = rules.as_ref();
    let template = template(&f.path, &f.content, dialect);
    let content = template.as_ref().map_or(&f.content, |t| &t.masked);
    let generated = |name: std::ops::Range<usize>| {
        template.as_ref().is_some_and(|t| {
            let i = t.generated.partition_point(|g| g.end <= name.start);
            t.generated.get(i).is_some_and(|g| g.start < name.end)
        })
    };
    let mut src = opened(content, dialect);
    names::fill(&mut src, dialect);
    let own = dialect.rules().tables.map(|read| read(&src));
    let (read_by_dialect, routines) = own.as_ref().map_or((false, true), |t| (true, t.routines));
    if let Some(TableSites { sites, rest, .. }) = own {
        sites.into_iter().for_each(&mut visit);
        let Some(rest) = rest.filter(|rest| rest.len() == src.len()) else {
            return Ok(());
        };
        src = rest;
    } else {
        (dialect.pipeline().base.inline_data)(content, &mut src);
        // The grammar skips the comments it knows, but not a dialect's own.
        if dialect.rules().scan.is_some() {
            src = dialect.scan(&src, Mask::Comments);
        }
    }
    let block = templates().block;
    for s in f
        .symbols
        .iter()
        .filter(|s| routines && s.kind == "function" && !block(&s.signature))
    {
        if let Some(block) = src.get_mut(s.source_start_byte..s.source_end_byte) {
            project_routine(block, dialect);
        }
    }
    let mut parser = Parser::new(unsafe { tree_sitter_sql() });
    // Parse the identifier-masked copy; names are read from src.
    let mut masked = src.clone();
    (dialect.rules().references)(&src, &mut masked, dialect);
    if crate::next::use_family("SQL") && !read_by_dialect {
        let code = dialect.scan(&src, Mask::Literals);
        // The ON table is a dependency even for a trigger whose body
        // mentions only another table. Its header is absent from the DML tree.
        let (mut cursor, mut line) = (0, 1);
        sqlite::schema(&code, &mut masked, |_, _, _, table| {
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
    }
    if !masked.is_ascii() {
        crate::syntax::mask::identifiers(&mut masked, crate::syntax::mask::Names::Sql);
    }
    let Some(tree) = parser.parse(&masked) else {
        return Err(reference_timeout(&f.path));
    };
    let tree = if graph_core::project_sql_values(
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
                .and_then(|n| identifier(n, &src, rules))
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
            if child.ty() == b"object_reference" && !generated(child.start()..child.end()) {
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
                let Some(table) = object(*child, &src, rules) else {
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
                    alter: alter.and_then(|n| object(n, &src, rules)),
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
