use super::*;
use Kind::*;

// Normalize before metadata looks for the name token. An object reference
// can contain comments between its parts, and quoted names are literals.
fn sql_declaration(n: Node, src: &[u8]) -> Option<(Kind, Vec<u8>)> {
    let kind = match n.ty() {
        b"create_table" => Table,
        b"create_function" | b"create_procedure" => Function,
        b"create_view" | b"create_materialized_view" => Kind::View,
        b"create_trigger" => Trigger,
        b"create_index" => Index,
        _ => return None,
    };
    let identifier = |c: Node| {
        let raw = std::str::from_utf8(c.text(src)).ok()?.trim();
        // A bracket inside a quoted PostgreSQL identifier is literal.
        // Remove just the matching delimiter pair from the source token.
        let text = match raw.as_bytes() {
            [b'[', .., b']'] | [b'"', .., b'"'] | [96, .., 96] => &raw[1..raw.len() - 1],
            _ => raw,
        };
        (matches!(c.ty(), b"identifier" | b"literal") && !text.is_empty())
            .then_some(text.as_bytes())
    };
    if kind == Index {
        // Only unnamed indexes fall back to the table reference.
        if let Some(name) = n.children().into_iter().find_map(identifier) {
            return Some((kind, name.to_vec()));
        }
    }
    let name = n
        .child(b"object_reference")
        .into_iter()
        .flat_map(Node::children)
        .filter_map(identifier)
        .collect::<Vec<_>>()
        .join(&b'.');
    if name.is_empty() {
        return Some((kind, n.find(&[b"identifier"])?.text(src).to_vec()));
    }
    Some((kind, name))
}

// A field is both a value and the enclosing scope for field declarations
// in its expression. Reuse the walk's owner stack, including through a
// conjunction (e.g. #Record & { id: 1 }) or a list of nested structs.
fn cue_field(n: Node, src: &[u8], context: &mut Context, out: &mut Declarations) -> Enter {
    if n.ty() != b"field" {
        return Enter::Continue;
    }
    if !crate::next::use_family("CUE") {
        // The original reader treats the first label as a flat declaration.
        if let Some(label) = n.text(src).split(|&b| b == b':').next() {
            out.emit(n, Field, context.owner, trim(label), 0);
        }
        return Enter::Children;
    }
    // CUE's "a: b: value" has two labels on the same field node.
    // Each label establishes a scope for the next one and the expression.
    for label in n.children().into_iter().filter(|c| c.ty() == b"label") {
        let name = trim(label.text(src));
        if !name.is_empty() {
            context.owner = Some(out.emit(n, Field, context.owner, name, 0));
        }
    }
    Enter::Children
}

fn cue_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    e.signature = n.signature(src);
    e.body_hash = hash(&normalize(&String::from_utf8_lossy(n.text(src))));
    finish_metadata(src, e)
}

pub(in crate::syntax) const CUE: Rules = Rules {
    enter: Some(cue_field),
    metadata: cue_metadata,
    ..Rules::DEFAULT
};

pub(in crate::syntax) const SQL: Rules = Rules {
    owned: Some(sql_declaration),
    ..Rules::DEFAULT
};

#[test]
fn cue_repeated_child_names_belong_to_their_declared_fields() {
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            id: "file:catalog.cue".into(),
            path: "catalog.cue".into(),
            content: b"package p\n#Row: {id: int}\nstock: #Row & {id: 1}\norder: {id: stock.id}\ncompact: id: 2\n"
                .to_vec(),
            language: "CUE".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let fields = &inv.files[0].symbols;
    for owner in ["#Row", "stock", "order", "compact"] {
        let parent = fields.iter().find(|s| s.name == owner).expect("root field");
        assert!(
            fields.iter().any(|s| s.name == "id"
                && s.container_id == parent.id
                && s.qualified_name == format!("{owner}.id")),
            "missing child of {owner}: {fields:?}"
        );
    }
}

#[test]
fn phase1_data_cue_definition_and_conjunction_have_distinct_paths() {
    if !crate::next::selected("CUE") {
        return;
    }
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            id: "file:ledger.cue".into(),
            path: "ledger.cue".into(),
            content: b"package fixtures\n#Ledger: {total: int, tags?: [...string]}\nledger: #Ledger & {total: 0}\nlimits: {max: 3}\n".to_vec(),
            language: "CUE".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let fields = &inv.files[0].symbols;
    for child in [
        "#Ledger.total",
        "#Ledger.tags?",
        "ledger.total",
        "limits.max",
    ] {
        let owner = child.split_once('.').unwrap().0;
        let parent = fields.iter().find(|s| s.name == owner).unwrap();
        let symbol = fields.iter().find(|s| s.qualified_name == child).unwrap();
        assert_eq!(symbol.container_id, parent.id);
        assert!(symbol.id.ends_with(child), "{}", symbol.id);
    }
}

#[test]
fn phase1_data_sql_trigger_body_and_next_statement() {
    if !crate::next::selected("SQL") {
        return;
    }
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            id: "file:s.sql".into(),
            path: "s.sql".into(),
            content: b"CREATE TABLE users (id INT);
CREATE TABLE stats (cnt INT);
CREATE TRIGGER trg_after AFTER INSERT ON users
FOR EACH ROW
BEGIN
  UPDATE stats SET cnt = cnt + 1;
END;
CREATE TABLE after_t (id INT);
"
            .to_vec(),
            language: "SQL".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = &inv.files[0].symbols;
    let symbol = |name| symbols.iter().find(|s| s.name == name).unwrap();
    let trigger = symbol("trg_after");
    assert_eq!(trigger.kind, "trigger");
    assert_eq!((trigger.start_line, trigger.end_line), (3, 7));
    assert_eq!(symbol("after_t").start_line, 8);
    let id = trigger.id.clone();
    let mut expected = vec![symbol("users").id.clone(), symbol("stats").id.clone()];
    let mut actual = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "USES_TYPE" && r.from_id == id {
                assert_eq!(r.resolution, "name_only");
                assert_eq!(r.confidence, 0.80);
                actual.push(r.to_id.clone());
            }
        },
        None,
    );
    expected.sort();
    actual.sort();
    assert_eq!(actual, expected);
}
