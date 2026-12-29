use super::*;
use Kind::*;

fn clojure_values(n: Node) -> Vec<Node> {
    n.children()
        .into_iter()
        .filter(|c| {
            !matches!(
                c.ty(),
                b"comment" | b"dis_expr" | b"meta_lit" | b"old_meta_lit"
            )
        })
        .collect()
}
fn clojure_symbol(n: Node, src: &[u8]) -> Option<&[u8]> {
    if n.ty() != b"sym_lit" {
        return None;
    }
    trim(n.field(b"name").unwrap_or(n).text(src))
        .rsplit(|&b| b == b'/')
        .next()
}

fn clojure(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        b"list_lit" => {
            let values = clojure_values(n);
            let head = clojure_symbol(*values.first()?, src)?;
            let kind = match head {
                b"defn" | b"defn-" | b"defmacro" | b"defmulti" | b"defmethod" => Function,
                b"def" | b"defonce" => Variable,
                b"defrecord" | b"deftype" => Class,
                b"defprotocol" | b"definterface" => Interface,
                _ => return None,
            };
            Some((kind, clojure_symbol(*values.get(1)?, src)?))
        }
        _ => declaration(n, src, _local),
    }
}

fn clojure_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    let header = |end: usize| normalize(&String::from_utf8_lossy(&src[n.start()..end]));
    let values = clojure_values(n);
    e.signature = header(
        values
            .get(2)
            .filter(|v| v.ty() == b"vec_lit")
            .unwrap_or(&values[1])
            .end(),
    );
    finish_metadata(src, e)
}

pub(in crate::syntax) const CLOJURE: Rules = Rules {
    declare: clojure,
    metadata: clojure_metadata,
    own_functions: false,
    ..Rules::DEFAULT
};
