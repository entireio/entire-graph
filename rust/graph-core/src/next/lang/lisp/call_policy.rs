use super::*;

#[path = "call_sites.rs"]
mod sites;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Clojure" | "ClojureScript" => Rules {
            needed: |_| true,
            collect,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

fn collect(root: Node, src: &[u8], _: bool) -> Masks {
    let ranges = walk(root, |n, children, state| match n.ty() {
        b"syn_quoting_lit" => {
            sites::syntax_quote(n, &mut state.ranges, &mut state.todo);
            children.clear();
            false
        }
        b"quoting_lit" | b"dis_expr" | b"comment" | b"str_lit" | b"regex_lit" => true,
        b"list_lit" => children
            .iter()
            .find(|c| !matches!(c.ty(), b"comment" | b"dis_expr"))
            .is_some_and(|c| {
                matches!(
                    c.text(src),
                    b"comment" | b"quote" | b"clojure.core/comment" | b"clojure.core/quote"
                )
            }),
        _ => false,
    });
    (ranges, false)
}
