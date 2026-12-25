//! The types a field or property declares, read from the parse tree. For
//! each declaration, the range of each name it declares and the ranges of
//! the type names in its declared type: a plain name, or a qualified name
//! taken whole. Parameter names of a function type, tuple element names and
//! object type keys are other node kinds, so they never count as types.
//!
//! One Go form needs Go's own rule: names are present for every parameter of
//! a list or for none. The grammar reads `func(Customer, chan int)` as the
//! names `Customer` and `chan` before the type `int`, and `map[string]int`
//! likewise. A reserved word is never a name, so one among a declaration's
//! names shows that the list has no names, and every identifier in that
//! declaration names a type.
use super::*;
use std::ops::Range;

/// One field or property declaration: the names it declares and the type
/// names in its declared type.
pub(crate) struct Declaration {
    pub(crate) names: Vec<Range<usize>>,
    pub(crate) types: Vec<Range<usize>>,
}

/// The field and property declarations of a Go, JavaScript, TypeScript,
/// Vue, Java or C# file. None for another language or when the file does
/// not parse within `timeout_us`, the relation phase's scope budget.
pub(crate) fn declarations(file: &File, timeout_us: Option<u64>) -> Option<Vec<Declaration>> {
    let lang = match file.language.as_str() {
        "Go" => Lang::Go,
        "JavaScript" | "TypeScript" | "Vue" => Lang::Js,
        "Java" => Lang::Java,
        "C#" => Lang::CSharp,
        _ => return None,
    };
    let tree = local_bindings::tree(file, timeout_us)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if let Some((names, ty)) = lang.declaration(n) {
            if let Some(ty) = ty {
                let names = names.iter().map(|n| n.start()..n.end()).collect();
                out.push(Declaration {
                    names,
                    types: lang.types(ty, &file.content),
                });
            }
        }
        stack.extend(n.children());
    }
    Some(out)
}

#[derive(Clone, Copy)]
enum Lang {
    Go,
    Js,
    Java,
    CSharp,
}

impl Lang {
    // The names a field or property declaration declares, and its type.
    fn declaration(self, n: Node) -> Option<(Vec<Node>, Option<Node>)> {
        let ty = n.ty();
        let named = |n: Node, kind: &[u8]| -> Vec<Node> {
            n.children()
                .into_iter()
                .filter(|c| c.ty() == kind)
                .collect()
        };
        match self {
            Self::Go if ty == b"field_declaration" => {
                let ty = n.field(b"type");
                let mut names = named(n, b"field_identifier");
                // An embedded field is named by its type.
                if names.is_empty() {
                    names.extend(ty);
                }
                Some((names, ty))
            }
            Self::Js if matches!(ty, b"public_field_definition" | b"property_signature") => {
                Some((n.field(b"name").into_iter().collect(), n.field(b"type")))
            }
            Self::Java if ty == b"field_declaration" => {
                let names = named(n, b"variable_declarator")
                    .into_iter()
                    .filter_map(|d| d.field(b"name"))
                    .collect();
                Some((names, n.field(b"type")))
            }
            Self::CSharp if ty == b"field_declaration" => {
                let v = n
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"variable_declaration")?;
                let names = named(v, b"variable_declarator")
                    .into_iter()
                    .filter_map(|d| {
                        d.field(b"name")
                            .or_else(|| d.children().into_iter().find(|c| c.ty() == b"identifier"))
                    })
                    .collect();
                Some((names, v.field(b"type")))
            }
            Self::CSharp if ty == b"property_declaration" => {
                Some((n.field(b"name").into_iter().collect(), n.field(b"type")))
            }
            _ => None,
        }
    }

    // The ranges of the type names in a type node.
    fn types(self, ty: Node, src: &[u8]) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut stack = vec![ty];
        while let Some(n) = stack.pop() {
            let kind = n.ty();
            if matches!(self, Self::Go) && kind == b"parameter_declaration" {
                let reserved = |c: &Node| matches!(c.text(src), b"chan" | b"map");
                let names: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"identifier")
                    .collect();
                if names.iter().any(reserved) {
                    let mut inner = vec![n];
                    while let Some(c) = inner.pop() {
                        match c.ty() {
                            b"identifier" if !reserved(&c) => out.push(c.start()..c.end()),
                            b"type_identifier" | b"qualified_type" => out.push(c.start()..c.end()),
                            _ => inner.extend(c.children()),
                        }
                    }
                    continue;
                }
            }
            let (whole, name) = match self {
                Self::Go => (kind == b"qualified_type", kind == b"type_identifier"),
                Self::Js => (
                    kind == b"nested_type_identifier",
                    kind == b"type_identifier",
                ),
                Self::Java => (
                    kind == b"scoped_type_identifier",
                    kind == b"type_identifier",
                ),
                Self::CSharp => (
                    matches!(kind, b"qualified_name" | b"alias_qualified_name"),
                    kind == b"identifier",
                ),
            };
            if whole || name {
                out.push(n.start()..n.end());
                continue;
            }
            match (self, kind) {
                // An annotation or attribute on a type is no type it holds.
                (Self::Java, b"marker_annotation" | b"annotation")
                | (Self::CSharp, b"attribute_list") => {}
                // A C# tuple element's name is no type.
                (Self::CSharp, b"tuple_element") => stack.extend(n.field(b"type")),
                _ => stack.extend(n.children()),
            }
        }
        out.sort_by_key(|r| r.start);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types_of(language: &str, path: &str, src: &str) -> Vec<(Vec<String>, Vec<String>)> {
        let file = File {
            path: path.into(),
            language: language.into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let text = |r: &Range<usize>| src[r.clone()].to_string();
        let mut out: Vec<_> = declarations(&file, None)
            .unwrap()
            .iter()
            .map(|d| {
                (
                    d.names.iter().map(text).collect(),
                    d.types.iter().map(text).collect(),
                )
            })
            .collect();
        out.sort();
        out
    }

    fn row(names: &[&str], types: &[&str]) -> (Vec<String>, Vec<String>) {
        (
            names.iter().map(|s| s.to_string()).collect(),
            types.iter().map(|s| s.to_string()).collect(),
        )
    }

    #[test]
    fn go_function_types_name_parameters_not_types() {
        let src = "package m\n\ntype Order struct {\n\tA func(Customer int) (Invoice error)\n\tB func(Customer, chan int)\n\tC func(xs ...Customer)\n\tD func(func(Customer))\n\tE, F *other.Customer `json:\"e\"`\n\tBox[Customer]\n\tG func(a, b Customer)\n\tM func(Customer, map[string]int)\n\tN func(a Invoice, c chan Customer)\n\tR func() (Customer, chan int)\n}\n";
        let got = types_of("Go", "m.go", src);
        let mut want = vec![
            row(&["A"], &["int", "error"]),
            row(&["B"], &["Customer", "int"]),
            row(&["C"], &["Customer"]),
            row(&["D"], &["Customer"]),
            row(&["E", "F"], &["other.Customer"]),
            row(&["Box[Customer]"], &["Box", "Customer"]),
            row(&["G"], &["Customer"]),
            row(&["M"], &["Customer", "string", "int"]),
            row(&["N"], &["Invoice", "Customer"]),
            row(&["R"], &["Customer", "int"]),
        ];
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn typescript_csharp_and_java_names_are_not_types() {
        let ts = "import * as ns from './c';\nclass Order {\n  a: ns.Customer;\n  b: (Customer: number) => Invoice;\n  c: { Customer: number };\n}\n";
        // The object type's own key is a declaration that no field symbol
        // names.
        let mut want = vec![
            row(&["Customer"], &[]),
            row(&["a"], &["ns.Customer"]),
            row(&["b"], &["Invoice"]),
            row(&["c"], &[]),
        ];
        want.sort();
        assert_eq!(types_of("TypeScript", "a.ts", ts), want);

        let cs = "class Order {\n  (int Customer, Invoice b) pair;\n  List<Customer> All { get; }\n  [Obsolete] N.Customer one, two;\n}\n";
        let mut want = vec![
            row(&["All"], &["List", "Customer"]),
            row(&["one", "two"], &["N.Customer"]),
            row(&["pair"], &["Invoice"]),
        ];
        want.sort();
        assert_eq!(types_of("C#", "A.cs", cs), want);

        let java = "class Order {\n  private @NonNull Map<String, Customer> byId, other;\n  p.Invoice last;\n}\n";
        let mut want = vec![
            row(&["byId", "other"], &["Map", "String", "Customer"]),
            row(&["last"], &["p.Invoice"]),
        ];
        want.sort();
        assert_eq!(types_of("Java", "Order.java", java), want);
    }
}
