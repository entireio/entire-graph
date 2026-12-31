//! The table a mapped class names by a literal: SQLAlchemy's
//! `__tablename__`, Django's `db_table`, JPA's `@Table(name = "...")`, GORM's
//! `TableName()` and Active Record's `self.table_name`. A table name an ORM
//! derives from the class name is not written in the code and gives no link.
use super::*;

const REASON: &str = "class maps the table by its literal name";
const EVIDENCE: &str = "orm_table";

pub(super) fn mentions(f: &File) -> bool {
    let any = |needles: &[&[u8]]| needles.iter().any(|n| contains(&f.content, n));
    match f.language.as_str() {
        "Python" => any(&[b"__tablename__", b"db_table"]),
        // Cassandra and others have a @Table of their own.
        "Java" => {
            any(&[b"persistence.Table"])
                || any(&[b"persistence.*"]) && any(&[b"@Table"]) && !any(&[b".Table;"])
        }
        "Go" => any(&[b"TableName()"]),
        "Ruby" => any(&[b"table_name"]),
        _ => false,
    }
}

pub(super) fn collect(f: &File, root: Node, owners: &Owners, links: &mut Links) {
    let src = f.content.as_slice();
    walk(root, &mut |node| match (f.language.as_str(), node.ty()) {
        ("Python", b"class_definition") => python(node, src, owners, links),
        ("Java", b"class_declaration" | b"record_declaration" | b"interface_declaration") => {
            java(node, src, owners, links)
        }
        ("Go", b"method_declaration") => go(node, src, owners, links),
        ("Ruby", b"class") => ruby(node, src, owners, links),
        _ => {}
    });
}

/// Link the class whose name is `name` to the table spelled `table`.
fn link(
    name: Node,
    src: &[u8],
    owners: &Owners,
    links: &mut Links,
    schema: Option<&str>,
    table: (&str, usize),
) {
    let name_text = name.text_str(src);
    let short = name_text.rsplit(['.', ':']).next().unwrap_or(name_text);
    let Some(owner) = owners.class(short, name.start()) else {
        return;
    };
    let mut parts: Vec<String> = schema.into_iter().map(str::to_owned).collect();
    parts.extend(table.0.split('.').map(str::to_owned));
    // The ORM passes the name on as written; databases fold it when it is
    // not quoted, so the folded spelling counts where the exact one fails.
    if links.target(&parts).is_none() {
        parts.iter_mut().for_each(|p| *p = p.to_ascii_lowercase());
    }
    links.add(&owner.id, &parts, EVIDENCE, REASON, table.1);
}

/// `name = "text"` directly in a class body.
fn assigned<'a>(body: Node, src: &'a [u8], name: &str) -> Vec<(Node, Option<&'a str>)> {
    body.children()
        .into_iter()
        .filter(|n| n.ty() == b"expression_statement")
        .filter_map(|n| n.children().into_iter().next())
        .filter(|n| n.ty() == b"assignment")
        .filter(|n| n.field(b"left").is_some_and(|l| l.text_str(src) == name))
        .filter_map(|n| n.field(b"right"))
        .map(|n| (n, literal(n, src)))
        .collect()
}

/// The one literal value of a name a class body assigns once.
fn single<'a>(body: Node, src: &'a [u8], name: &str) -> Option<(&'a str, usize)> {
    match assigned(body, src, name).as_slice() {
        [(node, Some(text))] => Some((text, node.start())),
        _ => None,
    }
}

fn is_dict(call: Node, src: &[u8]) -> bool {
    call.field(b"function")
        .is_some_and(|f| f.text(src) == b"dict")
}

fn python(node: Node, src: &[u8], owners: &Owners, links: &mut Links) {
    let (Some(name), Some(body)) = (node.field(b"name"), node.field(b"body")) else {
        return;
    };
    if let Some(table) = single(body, src, "__tablename__") {
        // `__table_args__ = {"schema": "app"}`, or a tuple ending in one.
        let mut schema = None;
        let mut unknown = false;
        for (args, _) in assigned(body, src, "__table_args__") {
            // A name or a call other than `dict()` may hold any schema.
            unknown |= match args.ty() {
                b"identifier" | b"attribute" => true,
                b"call" => !is_dict(args, src),
                _ => false,
            };
            walk(args, &mut |n| {
                let key = match n.ty() {
                    b"pair" => n.field(b"key").and_then(|k| literal(k, src)),
                    // `dict(schema="app")`; an `Index` has options of its own.
                    b"call" if is_dict(n, src) => {
                        for option in n.field(b"arguments").map_or(Vec::new(), |a| a.children()) {
                            if option.ty() == b"keyword_argument"
                                && option
                                    .field(b"name")
                                    .is_some_and(|k| k.text(src) == b"schema")
                            {
                                schema = option.field(b"value").and_then(|v| literal(v, src));
                                unknown |= schema.is_none();
                            }
                        }
                        None
                    }
                    _ => None,
                };
                if key == Some("schema") {
                    schema = n.field(b"value").and_then(|v| literal(v, src));
                    unknown |= schema.is_none();
                }
            });
        }
        if !unknown {
            link(name, src, owners, links, schema, table);
        }
    }
    for meta in body.children() {
        if meta.ty() == b"class_definition"
            && meta.field(b"name").is_some_and(|n| n.text(src) == b"Meta")
        {
            if let Some(table) = meta.field(b"body").and_then(|b| single(b, src, "db_table")) {
                link(name, src, owners, links, None, table);
            }
        }
    }
}

fn java(node: Node, src: &[u8], owners: &Owners, links: &mut Links) {
    let Some(name) = node.field(b"name") else {
        return;
    };
    let annotations = node
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"modifiers")
        .flat_map(|n| n.children())
        .filter(|n| n.ty() == b"annotation");
    for annotation in annotations {
        let table = annotation
            .field(b"name")
            .is_some_and(|n| n.text_str(src).rsplit('.').next() == Some("Table"));
        let Some(arguments) = annotation.field(b"arguments").filter(|_| table) else {
            continue;
        };
        let value = |key: &str| {
            arguments
                .children()
                .into_iter()
                .filter(|p| p.ty() == b"element_value_pair")
                .find(|p| p.field(b"key").is_some_and(|k| k.text_str(src) == key))
                .and_then(|p| p.field(b"value"))
        };
        let text = |n: Node| literal(n, src).map(|t| (t, n.start()));
        let Some(table) = value("name").and_then(text) else {
            continue;
        };
        // MySQL calls a schema a catalog. A computed one is unknown.
        let schema = match value("schema").or_else(|| value("catalog")) {
            Some(node) => match literal(node, src) {
                Some(schema) => Some(schema),
                None => continue,
            },
            None => None,
        };
        link(name, src, owners, links, schema, table);
    }
}

fn go(node: Node, src: &[u8], owners: &Owners, links: &mut Links) {
    let named = |field: &[u8], text: &[u8]| {
        node.field(field)
            .is_some_and(|n| n.text(src).trim_ascii() == text)
    };
    if !named(b"name", b"TableName") || !named(b"parameters", b"()") || !named(b"result", b"string")
    {
        return;
    }
    let statement = |n: Node| match n.children().as_slice() {
        [only] => Some(*only),
        _ => None,
    };
    // Exactly `{ return "table" }`; newer grammars wrap the statements.
    let mut inner = node.field(b"body");
    while let Some(n) = inner.filter(|n| literal(*n, src).is_none()) {
        inner = matches!(
            n.ty(),
            b"block" | b"statement_list" | b"return_statement" | b"expression_list"
        )
        .then(|| statement(n))
        .flatten();
    }
    let Some((table, at)) = inner.and_then(|n| Some((literal(n, src)?, n.start()))) else {
        return;
    };
    // The method is the declaration that names the table; the type it
    // belongs to is one hop away and may be in another file.
    let Some(receiver) = node.field(b"receiver") else {
        return;
    };
    let mut parts: Vec<String> = table.split('.').map(str::to_owned).collect();
    if links.target(&parts).is_none() {
        parts.iter_mut().for_each(|p| *p = p.to_ascii_lowercase());
    }
    let mut name = None;
    walk(receiver, &mut |n| {
        if n.ty() == b"type_identifier" {
            name.get_or_insert(n.text_str(src));
        }
    });
    let local = name.and_then(|name| {
        owners
            .file
            .symbols
            .iter()
            .find(|s| s.kind == "type" && s.name == name && s.qualified_name == name)
    });
    let from = local.map_or_else(|| owners.id(at), |s| s.id.as_str());
    links.add(from, &parts, EVIDENCE, REASON, at);
}

fn ruby(node: Node, src: &[u8], owners: &Owners, links: &mut Links) {
    let (Some(name), Some(body)) = (node.field(b"name"), node.field(b"body")) else {
        return;
    };
    let names: Vec<Node> = body
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"assignment")
        .filter(|n| {
            n.field(b"left")
                .is_some_and(|l| l.text_str(src) == "self.table_name")
        })
        .filter_map(|n| n.field(b"right"))
        .collect();
    if let [value] = names.as_slice() {
        if let Some(table) = literal(*value, src) {
            link(name, src, owners, links, None, (table, value.start()));
        }
    }
}
