use super::*;
use Kind::*;

fn erlang_clause(n: Node, src: &[u8]) -> Option<(&[u8], u32)> {
    let clause = n.child(b"function_clause")?;
    let name = clause.field(b"name")?.text(src);
    let args = clause
        .field(b"args")
        .map_or(0, |a| unsafe { ts_node_named_child_count(a) });
    Some((name, args))
}

// Erlang joins function clauses with a semicolon. The tree-sitter
// grammar exposes comments after that separator as declaration siblings.
// Use the same boundary when skipping later heads and extending the first.
fn erlang_neighbor(n: Node, src: &[u8], forward: bool) -> Option<Node> {
    let mut other = n.sibling(forward)?;
    if other.ty() == b"comment" {
        while other.ty() == b"comment" {
            other = other.sibling(forward)?;
        }
        let prior = if forward { n } else { other };
        if !prior.text(src).ends_with(b";") {
            return None;
        }
        // A macro can expand to a list of arguments. Do not infer a
        // cross-comment match if either head's arity is uncertain.
        for decl in [n, other] {
            let clause = decl.child(b"function_clause")?;
            let args = clause.field(b"args")?;
            if clause.field(b"name")?.ty() != b"atom"
                || args.has_error()
                || args
                    .children()
                    .iter()
                    .any(|a| matches!(a.ty(), b"macro_call_expr" | b"comment"))
            {
                return None;
            }
        }
    }
    (other.ty() == b"fun_decl").then_some(other)
}

fn erlang(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        b"record_decl" => Struct,
        b"fun_decl" => {
            let pair = erlang_clause(n, src)?;
            if erlang_neighbor(n, src, false).and_then(|c| erlang_clause(c, src)) == Some(pair) {
                return None;
            }
            return Some((Function, pair.0));
        }
        _ => return declaration(n, src, _local),
    };
    Some((kind, n.ident(src)))
}

fn elixir(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        b"call" => match n.child(b"identifier")?.text(src) {
            b"defmodule" => return Some((Module, n.find(&[b"alias"])?.text(src))),
            b"def" | b"defp" => {
                let head = module_sites::elixir_head(n, src)?;
                let name = match head.ty() {
                    b"identifier" => head,
                    b"call" => head.child(b"identifier")?,
                    _ => return None,
                };
                return Some((Function, name.text(src)));
            }
            _ => return None,
        },
        _ => declaration(n, src, _local),
    }
}

fn erlang_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    if n.ty() != b"fun_decl" {
        return e;
    }
    let pair = erlang_clause(n, src);
    let mut last = n;
    while let Some(next) =
        erlang_neighbor(last, src, true).filter(|s| erlang_clause(*s, src) == pair)
    {
        last = next;
    }
    extended(&mut e, last, src);
    if let Some(clause) = n.child(b"function_clause") {
        e.signature = clause
            .signature(src)
            .trim_end_matches("->")
            .trim()
            .to_owned();
    }
    finish_metadata(src, e)
}

pub(in crate::syntax) const ERLANG: Rules = Rules {
    declare: erlang,
    metadata: erlang_metadata,
    own_functions: false,
    ..Rules::DEFAULT
};

pub(in crate::syntax) const ELIXIR: Rules = Rules {
    declare: elixir,
    ..Rules::DEFAULT
};
