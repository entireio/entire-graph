use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Elixir" => Rules::validated(),
        "Erlang" => Rules {
            validate: Some(validate),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

fn validate(root: Node, src: &[u8], facts: &mut Validation) {
    specialists::walk(root, |node, scope_end, stack| {
        match node.ty() {
            b"remote" => {
                // Never visit the remote callee again as a local call.
                if let Some(call) = node.field(b"fun").filter(|n| n.ty() == b"call") {
                    remote(&mut facts.specialists, node, call, src);
                    stack.extend(call.field(b"args").map(|args| (args, *scope_end)));
                }
                return false;
            }
            b"call" => {
                if let Some(atom) = node.field(b"expr").filter(|n| n.ty() == b"atom") {
                    facts.specialists.insert(atom.text(src), atom);
                }
            }
            _ => {}
        }
        true
    });
}

fn remote(index: &mut specialists::Index, node: Node, call: Node, src: &[u8]) {
    let Some(atom) = call.field(b"expr").filter(|n| n.ty() == b"atom") else {
        return;
    };
    let Some(module) = node.field(b"module").and_then(|m| m.field(b"module")) else {
        return;
    };
    if module.ty() == b"atom" {
        let mut key = module.text(src).to_vec();
        key.push(b':');
        key.extend_from_slice(atom.text(src));
        index.insert(&key, atom);
    } else if module.text(src) == b"?MODULE" {
        index.insert(atom.text(src), atom);
    }
}
