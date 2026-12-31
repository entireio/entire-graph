use super::*;
use Kind::*;

fn dart_body(n: Node) -> Option<Node> {
    let p = unsafe { ts_node_parent(n) };
    // A generative constructor ending in a semicolon puts the initializer
    // list beside its signature inside a declaration. With a block the list
    // is already included in the span ending at the function body below.
    if matches!(
        n.ty(),
        b"constructor_signature" | b"constant_constructor_signature"
    ) && !p.id.is_null()
        && p.ty() == b"declaration"
        && crate::next::use_family("Dart")
    {
        return p.child(b"initializers");
    }
    let head = if !p.id.is_null() && p.ty() == b"method_signature" {
        p
    } else {
        n
    };
    head.sibling(true).filter(|s| s.ty() == b"function_body")
}

fn dart(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        b"mixin_declaration" => Trait,
        b"method_signature" if n.child(b"operator_signature").is_some() => Method,
        b"type_alias" => {
            // Old-style typedefs put the return type before the alias.
            let mut names = n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"type_identifier");
            let name = if n.child(b"formal_parameter_list").is_some() {
                names.next_back()?
            } else {
                names.next()?
            };
            return Some((Type, name.text(src)));
        }
        b"extension_declaration" => {
            return Some((Type, n.field(b"name")?.text(src)));
        }
        b"constructor_signature"
        | b"constant_constructor_signature"
        | b"factory_constructor_signature"
        | b"redirecting_factory_constructor_signature" => {
            // Named constructors have a second identifier. A const
            // constructor wraps both identifiers in a qualified node.
            let head = n.child(b"qualified").unwrap_or(n);
            let name = head
                .children()
                .into_iter()
                .rev()
                .find(|c| c.ty() == b"identifier")?;
            return Some((Method, name.text(src)));
        }
        b"getter_signature" | b"setter_signature" => Method,
        b"function_signature" => Function,
        _ => return declaration(n, src, _local),
    };
    Some((kind, n.ident(src)))
}

fn dart_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    if let Some(body) = dart_body(n) {
        extended(&mut e, body, src)
    }
    finish_metadata(src, e)
}

pub(in crate::syntax) const DART: Rules = Rules {
    declare: dart,
    metadata: dart_metadata,
    flags: |n, callable, local| {
        if callable
            && (local
                || n.parent().is_some_and(|p| {
                    p.ty() == b"lambda_expression"
                        && p.parent()
                            .is_some_and(|d| d.ty() == b"local_function_declaration")
                }))
        {
            LOCAL
        } else {
            0
        }
    },
    ..Rules::DEFAULT
};

#[test]
fn dart_constructor_includes_initializers_without_absorbing_following_members() {
    let source = b"class Price {
  final int amount;
  Price(int n)
    : amount = clamp(n);
  Price.logged(int n)
    : amount = clamp(n) {
      log(n);
    }
  const Price.zero()
    : amount = 0;
  Price.raw(this.amount);
  int asInt() => amount;
}";
    let file = crate::model::File {
        path: "price.dart".into(),
        language: "Dart".into(),
        content: source.to_vec(),
        ..Default::default()
    };
    let parsed = crate::syntax::parse(&file.path, "Dart", source);
    let symbols = crate::symbols::records("local/test", &file, parsed.entities);
    for (name, line, last) in [
        ("Price", 3, 4),
        ("logged", 5, 8),
        ("zero", 9, 10),
        ("raw", 11, 11),
    ] {
        let e = symbols
            .iter()
            .find(|e| e.name == name && e.start_line == line)
            .unwrap_or_else(|| panic!("missing {name} on line {line}: {symbols:?}"));
        assert_eq!(e.end_line, last, "{name}");
        assert!(!e.signature.contains("amount ="));
        let text = &source[e.source_start_byte..e.source_end_byte];
        assert_eq!(
            text.windows(6).any(|w| w == b"clamp("),
            matches!(name, "Price" | "logged")
        );
    }
}

#[cfg(test)]
#[path = "phase1.rs"]
mod phase1;
