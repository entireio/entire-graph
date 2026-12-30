//! Links from code to the systems around it: the SQL tables a query names
//! and an ORM class maps, the .proto service a class implements and a client
//! calls, and the Kafka topic a producer and a consumer share.
//!
//! Each link needs a literal name in the code and exactly one declaration of
//! it in the repository. Everything computed, interpolated or ambiguous is
//! left out: a wrong link is worse than a missing one.

use super::*;
use std::collections::HashMap;

mod grpc;
mod orm;
mod statement;
mod strings;
#[cfg(test)]
mod tests;
mod topics;

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let tables = crate::edges::sql_tables::Tables::queried(inv);
    let services = grpc::Services::new(inv);
    for f in inv.files.iter().filter(|f| !f.skip && supported(f)) {
        let src = f.content.as_slice();
        let queries = !tables.is_empty() && strings::mentions(src);
        let mapped = !tables.is_empty() && orm::mentions(f);
        let remote = services.mentions(f);
        let topics = topics::mentions(f);
        if !(queries || mapped || remote || topics) {
            continue;
        }
        let Some(tree) = tree(f) else {
            continue;
        };
        let root = unsafe { ts_tree_root_node(tree.0) };
        let owners = Owners::new(f);
        if queries || mapped {
            let mut links = Links::new(f, &tables);
            if mapped {
                orm::collect(f, root, &owners, &mut links);
            }
            if queries {
                queried(f, root, &owners, &mut links);
            }
            links.edges.into_iter().for_each(&mut *emit);
        }
        if remote {
            services.resolve(f, root, &owners, emit);
        }
        if topics {
            topics::resolve(f, root, &owners, emit);
        }
    }
}

fn supported(f: &File) -> bool {
    matches!(
        f.language.as_str(),
        "Python" | "JavaScript" | "TypeScript" | "Go" | "Java" | "C#" | "Ruby" | "Rust"
    )
}

fn tree(f: &File) -> Option<Tree> {
    let grammar = match f.language.as_str() {
        "JavaScript" | "TypeScript" => return js_scopes::Scan::parse_tree(f, None),
        "Python" => unsafe { tree_sitter_python() },
        "Go" => unsafe { tree_sitter_go() },
        "Java" => unsafe { tree_sitter_java() },
        "C#" => unsafe { tree_sitter_c_sharp() },
        "Ruby" => unsafe { tree_sitter_ruby() },
        "Rust" => unsafe { tree_sitter_rust() },
        _ => return None,
    };
    Parser::new(grammar).parse(&f.content)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    let mut at = 0;
    while let Some(i) = haystack[at..].iter().position(|&b| b == first) {
        at += i + 1;
        if haystack[at..].starts_with(rest) {
            return true;
        }
    }
    false
}

/// Every node of the tree, depth first.
fn walk(root: Node, visit: &mut dyn FnMut(Node)) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        visit(n);
        stack.extend(n.children().into_iter().rev());
    }
}

/// The text of a string literal without escapes or interpolation.
fn literal(node: Node, src: &[u8]) -> Option<&str> {
    if !matches!(
        node.ty(),
        b"string"
            | b"string_literal"
            | b"interpreted_string_literal"
            | b"raw_string_literal"
            | b"verbatim_string_literal"
            | b"template_string"
    ) || node
        .children()
        .iter()
        .any(|c| matches!(c.ty(), b"interpolation" | b"template_substitution"))
    {
        return None;
    }
    let text = std::str::from_utf8(node.text(src)).ok()?;
    let open = text.find(['"', '\'', '`'])?;
    let inner = text.get(open + 1..text.len().checked_sub(1)?)?;
    let plain = !inner.is_empty() && !inner.contains(['\\', '"', '\'', '`', '\n']);
    plain.then_some(inner)
}

/// The declaration that holds a byte of the file.
struct Owners<'a> {
    file: &'a File,
    callables: Vec<&'a Symbol>,
    others: Vec<&'a Symbol>,
}

impl<'a> Owners<'a> {
    fn new(file: &'a File) -> Self {
        let sorted = |callable: bool| {
            let mut out: Vec<&Symbol> = file
                .symbols
                .iter()
                .filter(|s| s.source_end_byte > s.source_start_byte)
                .filter(|s| {
                    let function = matches!(s.kind.as_str(), "function" | "method" | "constructor");
                    function == callable
                        && !matches!(
                            s.kind.as_str(),
                            "module" | "file" | "namespace" | "package" | "test"
                        )
                })
                .collect();
            // Enclosing declarations come before the ones they hold.
            out.sort_by_key(|s| (s.source_start_byte, std::cmp::Reverse(s.source_end_byte)));
            out
        };
        Self {
            file,
            callables: sorted(true),
            others: sorted(false),
        }
    }

    fn innermost(list: &[&'a Symbol], at: usize) -> Option<&'a Symbol> {
        list[..list.partition_point(|s| s.source_start_byte <= at)]
            .iter()
            .rev()
            .copied()
            .find(|s| at < s.source_end_byte)
    }

    /// The innermost function or method at a byte.
    fn callable(&self, at: usize) -> Option<&'a Symbol> {
        Self::innermost(&self.callables, at)
    }

    /// The function at a byte, else the constant, field or class, else the
    /// file, as other top-level code is recorded.
    fn id(&self, at: usize) -> &'a str {
        self.callable(at)
            .or_else(|| Self::innermost(&self.others, at))
            .map_or(self.file.id.as_str(), |s| s.id.as_str())
    }

    /// The class or type declared with this name around or at a byte.
    fn class(&self, name: &str, at: usize) -> Option<&'a Symbol> {
        self.others
            .iter()
            .copied()
            .filter(|s| s.source_start_byte <= at && at < s.source_end_byte)
            .rfind(|s| s.name == name)
    }
}

/// The table uses of one file, one relation per declaration and table.
struct Links<'a> {
    file: &'a File,
    tables: &'a crate::edges::sql_tables::Tables<'a>,
    edges: Vec<Relation>,
    seen: HashMap<(String, String), usize>,
    lines: Vec<usize>,
}

impl<'a> Links<'a> {
    fn new(file: &'a File, tables: &'a crate::edges::sql_tables::Tables<'a>) -> Self {
        Self {
            file,
            tables,
            edges: Vec::new(),
            seen: HashMap::new(),
            lines: line_starts(&file.content),
        }
    }

    /// The one table this file can mean by a name.
    fn target(&self, table: &[String]) -> Option<&'a Symbol> {
        self.tables.get(table, &self.file.path)
    }

    fn add(&mut self, from: &str, table: &[String], kind: &str, reason: &str, at: usize) {
        let Some(target) = self.target(table) else {
            return;
        };
        let key = (from.to_owned(), target.id.clone());
        let next = self.edges.len();
        let index = *self.seen.entry(key).or_insert(next);
        if index == next {
            self.edges.push(crate::edges::sql_tables::uses(
                from,
                &self.file.path,
                target,
                table.len() > 1,
                reason,
            ));
        }
        let line = line_at(&self.lines, at);
        crate::edges::append_evidence(
            &mut self.edges[index],
            Evidence::new(kind, &self.file.path, line, line, &table.join(".")),
        );
    }
}

fn line_starts(src: &[u8]) -> Vec<usize> {
    std::iter::once(0)
        .chain(
            src.iter()
                .enumerate()
                .filter(|(_, &b)| b == b'\n')
                .map(|(i, _)| i + 1),
        )
        .collect()
}

fn line_at(starts: &[usize], at: usize) -> usize {
    starts.partition_point(|&s| s <= at)
}

/// Whether the first word is capitalised the way a sentence begins.
fn sentence(text: &str) -> bool {
    let mut letters = text.trim_start().chars();
    letters.next().is_some_and(char::is_uppercase) && letters.next().is_some_and(char::is_lowercase)
}

/// The tables named by the SQL statements a file writes as strings.
fn queried(f: &File, root: Node, owners: &Owners, links: &mut Links) {
    use strings::Use;
    let mut created: std::collections::HashSet<String> = Default::default();
    let mut found = Vec::new();
    strings::collect(f, root, &mut |literal| {
        let Some(statement) = statement::read(&literal.text) else {
            return;
        };
        let accepted = match literal.used {
            Use::Prose => false,
            // JPQL has no `*`: a query with one is SQL whatever it is given to.
            Use::Entity => statement.star,
            Use::Query => true,
            // `select` and `update` are methods of a menu too, whose texts
            // are written "Select ..." as a sentence is.
            Use::Verb => statement.strong || !sentence(&literal.text),
            Use::Unknown => statement.strong,
        };
        if !accepted {
            return;
        }
        // A file that creates a table of this name itself queries that one.
        created.extend(statement.created.into_iter().filter_map(|mut c| c.pop()));
        for site in statement.sites {
            found.push((literal.source_offset(site.offset), site.table, site.write));
        }
    });
    for (at, table, write) in found {
        // A schema file may declare the database's own catalog for a tool.
        if table.last().is_some_and(|name| {
            name.starts_with("sqlite_") || name.starts_with("pg_") || created.contains(name)
        }) {
            continue;
        }
        let kind = if write { "sql_write" } else { "sql_read" };
        links.add(
            owners.id(at),
            &table,
            kind,
            "SQL string in code names the table",
            at,
        );
    }
}
