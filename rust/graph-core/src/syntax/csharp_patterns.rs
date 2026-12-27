//! The variables a C# pattern, out variable or deconstruction declares, read
//! from the parse tree. Both scope tables, the lexical scope chain and the
//! table of uses a local binding hides, take their pattern forms from here,
//! so they cannot disagree on what a pattern declares.
//!
//! The forms: a declaration pattern (`o is int n`, `o is var n`, a
//! positional or property subpattern, a switch expression arm), a recursive
//! pattern's designation (`o is Point { X: 1 } p`), a declaration expression
//! (`out var n`, `out int n`, `(var a, int b) = t`), and a tuple pattern
//! (`var (a, b) = t`, `foreach (var (a, b) in xs)`). A discard declares
//! nothing. Nested tuple patterns are nodes of their own.
use super::*;

/// The identifiers `n` itself declares as a pattern, out or deconstruction
/// variable; empty for any other node.
pub(super) fn declares(n: Node) -> Vec<Node> {
    let last_identifier = |n: Node| {
        n.children()
            .into_iter()
            .rev()
            .find(|c| c.ty() == b"identifier")
    };
    match n.ty() {
        b"declaration_pattern" | b"declaration_expression" => n
            .field(b"name")
            .or_else(|| last_identifier(n))
            .into_iter()
            .collect(),
        // `Point { X: 1 } p`: the designation follows the clauses; the type
        // before them is an identifier too.
        b"recursive_pattern" => {
            let children = n.children();
            children
                .last()
                .copied()
                .filter(|c| c.ty() == b"identifier" && children.len() > 1)
                .into_iter()
                .collect()
        }
        b"tuple_pattern" | b"parenthesized_variable_designation" => n
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"identifier")
            .collect(),
        b"single_variable_designation" => vec![n],
        // Query range variables: `from x in`, `join x in`, `let x =`,
        // `join ... into x`, and an `into x` continuation, which the query
        // holds directly.
        b"from_clause" | b"join_clause" => n
            .field(b"name")
            .or_else(|| n.children().into_iter().find(|c| c.ty() == b"identifier"))
            .into_iter()
            .collect(),
        b"let_clause" | b"join_into_clause" => n
            .children()
            .into_iter()
            .find(|c| c.ty() == b"identifier")
            .into_iter()
            .collect(),
        b"query_expression" => n
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"identifier")
            .collect(),
        _ => vec![],
    }
}

/// Whether `n` opens a scope of its own for the patterns in it: a switch
/// expression arm, or a query whose range variables it holds.
pub(super) fn arm(n: Node) -> bool {
    matches!(n.ty(), b"switch_expression_arm" | b"query_expression")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_form_declares_its_variables() {
        let src = "class C { object Q(int[] xs, int[] ys) => from S in xs let T = S join U in ys on S equals U into V group S by T into W select W;\n void M(object o, (int, int) t) {\n if (o is int A) {}\n if (o is Point { X: 1 } B) {}\n if (o is Point { X: 1 }) {}\n if (o is var D) {}\n if (o is (int E, var F)) {}\n Try(out var G);\n Try(out int H);\n var (I, (J, _)) = t;\n (var K, int L) = t;\n var r = o switch { int N => N, Point { X: var P } => P, _ => 0 };\n foreach (var (Q, R) in xs) {}\n} }";
        let file = File {
            path: "a.cs".into(),
            language: "C#".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let tree = local_bindings::tree(&file, None).unwrap();
        let mut names = Vec::new();
        let mut stack = vec![unsafe { ts_tree_root_node(tree.0) }];
        while let Some(n) = stack.pop() {
            names.extend(
                declares(n)
                    .into_iter()
                    .map(|d| src[d.start()..d.end()].to_string()),
            );
            stack.extend(n.children());
        }
        names.sort();
        let want = [
            "A", "B", "D", "E", "F", "G", "H", "I", "J", "K", "L", "N", "P", "Q", "R", "S", "T",
            "U", "V", "W",
        ];
        assert_eq!(names, want);
    }
}
