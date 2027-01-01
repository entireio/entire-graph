use super::*;

pub(super) struct Go;
impl Primary for Go {
    fn field(
        n: Node,
        children: &[Node],
        src: &[u8],
        next: &mut Context,
        out: &mut Declarations,
    ) -> Option<FieldWalk> {
        if n.ty() != b"field_declaration" {
            return None;
        }
        let mut found = false;
        for field in children.iter().filter(|c| c.ty() == b"field_identifier") {
            out.emit(n, Kind::Field, next.scope, field.text(src), 0);
            found = true;
        }
        found.then_some(FieldWalk::Initializer)
    }

    fn candidate<'a>(
        n: Node,
        children: &[Node],
        src: &'a [u8],
        ctx: Context,
    ) -> Option<Candidate<'a>> {
        let kind = match n.ty() {
            b"type_spec" => Kind::Type,
            b"function_declaration" if ctx.scope.is_some() => Kind::Method,
            b"function_declaration" => Kind::Function,
            b"method_elem" | b"method_spec" if ctx.scope.is_some() => Kind::Method,
            b"method_declaration" => Kind::Method,
            _ => return None,
        };
        let mut scope = if kind == Kind::Method {
            ctx.scope
        } else {
            None
        };
        let raw = match n.ty() {
            b"method_elem" | b"method_spec" => children
                .iter()
                .find(|c| c.ty() == b"field_identifier")?
                .text(src),
            _ => n.name(src, LIMIT),
        };
        let mut name = Cow::Borrowed(raw);
        if n.ty() == b"method_declaration" && !raw.is_empty() {
            let mut owner = receiver(n, src);
            if !owner.is_empty() {
                scope = None;
                if !raw
                    .strip_prefix(owner.as_slice())
                    .is_some_and(|tail| tail.starts_with(b"."))
                {
                    owner.push(b'.');
                    owner.extend_from_slice(raw);
                    name = Cow::Owned(owner);
                }
            }
        }
        Some(Candidate {
            kind,
            scope,
            name,
            flags: 0,
        })
    }
    fn binding(
        n: Node,
        src: &[u8],
        ctx: Context,
        out: &mut Declarations,
        _next: &mut Context,
    ) -> bool {
        match n.ty() {
            b"const_spec" | b"var_spec" if !ctx.local => {
                // Only the direct identifiers are bindings. Type names and initializer
                // expressions live under their own nodes. Exclude function literals.
                let parent = n.parent();
                let declaration = if ctx.parent == b"var_spec_list" {
                    parent.and_then(Node::parent)
                } else {
                    parent
                };
                if declaration
                    .and_then(Node::parent)
                    .is_some_and(|p| p.ty() == b"source_file")
                {
                    for name in n.children().into_iter().filter(|c| c.ty() == b"identifier") {
                        if !matches!(name.text(src), b"_" | b"") {
                            out.emit(n, Kind::Variable, None, name.text(src), 0);
                        }
                    }
                }
            }

            _ => return false,
        }
        true
    }
}

// The receiver's type name from the syntax tree: `q *Queue[K, V]` names
// Queue, `b *pkg.Box` names Box. Comments are not types.
fn receiver_type(n: Node, src: &[u8]) -> Option<Vec<u8>> {
    let param = n
        .field(b"receiver")?
        .children()
        .into_iter()
        .find(|c| c.ty() == b"parameter_declaration")?;
    let mut t = param.field(b"type")?;
    loop {
        t = match t.ty() {
            b"pointer_type" | b"parenthesized_type" => {
                t.children().into_iter().find(|c| c.ty() != b"comment")?
            }
            b"generic_type" => t.field(b"type")?,
            b"qualified_type" => t.field(b"name")?,
            b"type_identifier" => return Some(trim(t.text(src)).to_vec()),
            _ => return None,
        };
    }
}

fn receiver(n: Node, src: &[u8]) -> Vec<u8> {
    if let Some(name) = receiver_type(n, src) {
        return name;
    }
    // A receiver the tree does not spell out falls back to goReceiverName's
    // reading of the normalized signature before the body.
    let text = unsafe {
        let end = n
            .field(b"body")
            .map_or_else(|| ts_node_end_byte(n), |b| ts_node_start_byte(b));
        &src[ts_node_start_byte(n) as usize..end as usize]
    };
    let signature = String::from_utf8_lossy(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let Some((_, tail)) = signature.split_once("func (") else {
        return vec![];
    };
    let Some((raw, _)) = tail.split_once(')') else {
        return vec![];
    };
    // `q *Queue[K, V]` names Queue. Its type arguments are not the receiver.
    let spelling = raw
        .split('[')
        .next()
        .unwrap_or("")
        .split_whitespace()
        .next_back()
        .unwrap_or("")
        .trim_matches(['*', '(', ')']);
    spelling
        .rsplit('.')
        .next()
        .unwrap_or("")
        .as_bytes()
        .to_vec()
}
