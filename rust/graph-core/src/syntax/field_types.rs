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
/// Vue, Java or C# file, and the payloads of Rust tuple structs and enum
/// variants, each declared by the struct or enum it belongs to. None for
/// another language or when the file does not parse within the budget.
pub(crate) fn declarations(
    file: &File,
    budget: Option<&(u64, String)>,
) -> Option<Vec<Declaration>> {
    let lang = match file.language.as_str() {
        "Go" => Lang::Go,
        "JavaScript" | "TypeScript" | "Vue" => Lang::Js,
        "Java" => Lang::Java,
        "C#" => Lang::CSharp,
        "Rust" => Lang::Rust,
        "Dart" => Lang::Dart,
        _ => return None,
    };
    let tree = if matches!(lang, Lang::Rust) {
        let source = std::str::from_utf8(&file.content).ok()?;
        receiver_tree(file, source, budget).ok()?
    } else if matches!(lang, Lang::Dart) {
        let mut parser = Parser::new(unsafe { tree_sitter_dart() });
        if let Some((micros, _)) = budget {
            // Tree-sitter reads zero as unlimited, even for an expired budget.
            unsafe { ts_parser_set_timeout_micros(parser.0, (*micros).max(1)) };
        }
        parser.parse(&file.content)?
    } else {
        local_bindings::tree(file, budget.map(|(micros, _)| *micros))?
    };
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
        if let Some((name, payloads)) = lang.payloads(n) {
            let mut types = Vec::new();
            for p in payloads {
                types.extend(lang.types(p, &file.content));
            }
            types.sort_by_key(|r| r.start);
            out.push(Declaration {
                names: vec![name.start()..name.end()],
                types,
            });
        }
        stack.extend(n.children());
    }
    Some(out)
}

/// The name ranges of the constants a file declares, read from the parse
/// tree: module-level `const` bindings in JavaScript, TypeScript and Vue,
/// package-level `const` in Go, `static final` Java fields, `const` and
/// `static readonly` C# fields, and PHP class constants. Each declaration
/// carries its own modifiers, so a constant declared earlier on the same
/// line marks nothing else. None for another language or when the file does
/// not parse within the budget.
pub(crate) fn constants(file: &File, budget: Option<&(u64, String)>) -> Option<Vec<Range<usize>>> {
    let src = &file.content;
    let tree = if file.language == "PHP" {
        let source = std::str::from_utf8(src).ok()?;
        receiver_tree(file, source, budget).ok()?
    } else {
        local_bindings::tree(file, budget.map(|(micros, _)| *micros))?
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    // The keywords of a modifier node: its unnamed leaves, by word. An
    // annotation among them is a named child and is skipped.
    let words = |n: Node| -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut stack = vec![n];
        while let Some(c) = stack.pop() {
            let named = c.children();
            if named.is_empty() {
                out.extend(
                    c.text(src)
                        .split(|b| b.is_ascii_whitespace())
                        .filter(|w| !w.is_empty()),
                );
            } else if c.ty() == b"modifiers" || c.ty() == b"modifier" {
                // Keywords between annotations: take the words outside them.
                let mut at = c.start();
                for a in named {
                    out.extend(
                        src[at..a.start()]
                            .split(|b| b.is_ascii_whitespace())
                            .filter(|w| !w.is_empty()),
                    );
                    at = a.end();
                }
                out.extend(
                    src[at..c.end()]
                        .split(|b| b.is_ascii_whitespace())
                        .filter(|w| !w.is_empty()),
                );
            }
        }
        out
    };
    let mut out = Vec::new();
    let mut push = |n: Option<Node>| {
        if let Some(n) = n.filter(|n| matches!(n.ty(), b"identifier" | b"name")) {
            out.push(n.start()..n.end());
        }
    };
    let mut stack = vec![(root, true)];
    while let Some((n, top)) = stack.pop() {
        let ty = n.ty();
        match file.language.as_str() {
            "JavaScript" | "TypeScript" | "Vue" if top && ty == b"lexical_declaration" => {
                if n.field(b"kind").is_some_and(|k| k.text(src) == b"const") {
                    for d in n
                        .children()
                        .into_iter()
                        .filter(|d| d.ty() == b"variable_declarator")
                    {
                        push(d.field(b"name"));
                    }
                }
            }
            "Go" if top && ty == b"const_declaration" => {
                for spec in n.children().into_iter().filter(|c| c.ty() == b"const_spec") {
                    for c in spec
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"identifier")
                    {
                        push(Some(c));
                    }
                }
            }
            "Java" if ty == b"field_declaration" => {
                let modifiers: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"modifiers")
                    .flat_map(words)
                    .collect();
                if modifiers.contains(&&b"static"[..]) && modifiers.contains(&&b"final"[..]) {
                    for d in n
                        .children()
                        .into_iter()
                        .filter(|d| d.ty() == b"variable_declarator")
                    {
                        push(d.field(b"name"));
                    }
                }
            }
            "C#" if ty == b"field_declaration" => {
                let modifiers: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"modifier")
                    .flat_map(words)
                    .collect();
                let has = |w: &[u8]| modifiers.contains(&w);
                if has(b"const") || has(b"static") && has(b"readonly") {
                    for v in n
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"variable_declaration")
                    {
                        for d in v
                            .children()
                            .into_iter()
                            .filter(|d| d.ty() == b"variable_declarator")
                        {
                            push(d.field(b"name").or_else(|| {
                                d.children().into_iter().find(|c| c.ty() == b"identifier")
                            }));
                        }
                    }
                }
            }
            "PHP" if ty == b"const_declaration" => {
                for e in n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"const_element")
                {
                    push(e.children().into_iter().find(|c| c.ty() == b"name"));
                }
            }
            // The grammar reads an enum's `const` as an enum case; its
            // keywords before the name tell the two apart.
            "PHP" if ty == b"enum_case" => {
                if let Some(name) = n.children().into_iter().find(|c| c.ty() == b"name") {
                    let keywords = &src[n.start()..name.start()];
                    if keywords
                        .split(|b| b.is_ascii_whitespace())
                        .any(|w| w == b"const")
                    {
                        push(Some(name));
                    }
                }
            }
            _ => {}
        }
        // Module level reaches through an export, and in Vue through the
        // script the tree holds; a function or class body is not module level.
        let below = top
            && matches!(
                ty,
                b"program" | b"source_file" | b"export_statement" | b"ERROR"
            );
        for c in n.children() {
            stack.push((c, below));
        }
    }
    Some(out)
}

/// A Java, C# or PHP type as the inherited-member lookup reads it.
pub(crate) struct Outline {
    pub(crate) name: Range<usize>,
    /// The base types it names: superclass and interfaces, a C# base list,
    /// a PHP `extends` and `implements`; a generic base by its type alone.
    pub(crate) bases: Vec<Range<usize>>,
    /// The field names a Java type declares, interface constants included,
    /// which are no symbols.
    pub(crate) fields: Vec<Range<usize>>,
}

/// The outlines of a Java, C# or PHP file's types. None for another
/// language or when the file does not parse within the budget.
pub(crate) fn bases(file: &File, budget: Option<&(u64, String)>) -> Option<Vec<Outline>> {
    let tree = match file.language.as_str() {
        "Java" | "C#" => local_bindings::tree(file, budget.map(|(micros, _)| *micros))?,
        "PHP" => {
            let source = std::str::from_utf8(&file.content).ok()?;
            receiver_tree(file, source, budget).ok()?
        }
        _ => return None,
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    // The node that names a base: its type without type arguments.
    let named = |t: Node| -> Option<Node> {
        match t.ty() {
            b"generic_type" | b"generic_name" => t.children().into_iter().next(),
            b"type_identifier"
            | b"scoped_type_identifier"
            | b"identifier"
            | b"qualified_name"
            | b"name" => Some(t),
            _ => None,
        }
    };
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        stack.extend(n.children());
        let lists: Vec<Node> = match n.ty() {
            b"class_declaration"
            | b"interface_declaration"
            | b"enum_declaration"
            | b"record_declaration"
            | b"struct_declaration"
            | b"record_struct_declaration" => n
                .children()
                .into_iter()
                .filter(|c| {
                    matches!(
                        c.ty(),
                        b"superclass"
                            | b"super_interfaces"
                            | b"extends_interfaces"
                            | b"base_list"
                            | b"base_clause"
                            | b"class_interface_clause"
                    )
                })
                .collect(),
            _ => continue,
        };
        let Some(name) = n.field(b"name") else {
            continue;
        };
        let mut found = Vec::new();
        for list in lists {
            // A Java interface list wraps its types in a type list.
            let mut items = Vec::new();
            for c in list.children() {
                if c.ty() == b"type_list" {
                    items.extend(c.children());
                } else {
                    items.push(c);
                }
            }
            found.extend(
                items
                    .into_iter()
                    .filter_map(named)
                    .map(|t| t.start()..t.end()),
            );
        }
        // Java field names, interface constants included.
        let mut fields = Vec::new();
        if file.language == "Java" {
            if let Some(body) = n.field(b"body") {
                for d in body
                    .children()
                    .into_iter()
                    .filter(|c| matches!(c.ty(), b"field_declaration" | b"constant_declaration"))
                {
                    for v in d
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"variable_declarator")
                    {
                        if let Some(n) = v.field(b"name") {
                            fields.push(n.start()..n.end());
                        }
                    }
                }
            }
        }
        out.push(Outline {
            name: name.start()..name.end(),
            bases: found,
            fields,
        });
    }
    Some(out)
}

#[derive(Clone, Copy)]
enum Lang {
    Go,
    Js,
    Java,
    CSharp,
    Rust,
    Dart,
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

    // A Rust tuple struct's element list, or an enum's variant payloads,
    // with the struct or enum name that holds them. A discriminant is a
    // value, not a payload.
    fn payloads(self, n: Node) -> Option<(Node, Vec<Node>)> {
        // A Dart class or mixin holds the types of its fields: each field
        // declaration's type nodes, before its names and initializers.
        if matches!(self, Self::Dart) {
            if !matches!(n.ty(), b"class_definition" | b"mixin_declaration") {
                return None;
            }
            let name = n
                .field(b"name")
                .or_else(|| n.children().into_iter().find(|c| c.ty() == b"identifier"))?;
            let body = n
                .children()
                .into_iter()
                .find(|c| matches!(c.ty(), b"class_body" | b"mixin_body"))?;
            let mut types = Vec::new();
            for d in body
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"declaration")
            {
                let parts = d.children();
                let field = parts.iter().any(|c| {
                    matches!(
                        c.ty(),
                        b"initialized_identifier_list" | b"static_final_declaration_list"
                    )
                });
                if field {
                    types.extend(parts.into_iter().filter(|c| {
                        !matches!(
                            c.ty(),
                            b"initialized_identifier_list"
                                | b"static_final_declaration_list"
                                | b"final_builtin"
                                | b"const_builtin"
                        )
                    }));
                }
            }
            return Some((name, types));
        }
        if !matches!(self, Self::Rust) {
            return None;
        }
        let name = n.field(b"name")?;
        match n.ty() {
            b"struct_item" => {
                let body = n.field(b"body")?;
                (body.ty() == b"ordered_field_declaration_list").then(|| (name, vec![body]))
            }
            b"enum_item" => {
                let variants = n.field(b"body")?;
                let payloads = variants
                    .children()
                    .into_iter()
                    .filter(|v| v.ty() == b"enum_variant")
                    .filter_map(|v| v.field(b"body"))
                    .collect();
                Some((name, payloads))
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
                Self::Rust => (
                    kind == b"scoped_type_identifier",
                    kind == b"type_identifier",
                ),
                Self::Dart => (false, kind == b"type_identifier"),
            };
            if whole || name {
                out.push(n.start()..n.end());
                continue;
            }
            match (self, kind) {
                // An annotation or attribute on a type is no type it holds.
                (Self::Java, b"marker_annotation" | b"annotation")
                | (Self::CSharp, b"attribute_list")
                | (Self::Rust, b"attribute_item" | b"field_identifier") => {}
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

    // Comments, attribute strings and discriminants in a Rust payload name
    // no type; the element types do.
    #[test]
    fn rust_payloads_read_only_their_types() {
        let src = "struct Customer;\nstruct Order(/* Customer */ i32, #[serde(rename = \"Customer\")] Invoice, Vec<Line>);\nenum Event {\n    // Customer\n    Paid(Invoice),\n    Moved { to: Address, note: &'static str },\n    Code = 3,\n}\nstruct Plain { a: Customer }\n";
        let mut want = vec![
            row(&["Event"], &["Invoice", "Address"]),
            row(&["Order"], &["Invoice", "Vec", "Line"]),
        ];
        want.sort();
        assert_eq!(types_of("Rust", "a.rs", src), want);
    }

    // A brace initializer or a function type is part of no regex's field
    // shape; the tree reads both, and an initializer names no type.
    #[test]
    fn dart_fields_read_their_types_from_the_tree() {
        let src = "class Bean {}\nclass Other {}\nclass Holder {\n  Map<String, Bean> byName = {};\n  void Function(Bean) cb;\n  int count = Other.zero;\n  void run(Other o) {}\n}\n";
        let got = types_of("Dart", "a.dart", src);
        assert_eq!(
            got,
            vec![
                row(&["Bean"], &[]),
                row(&["Holder"], &["Map", "String", "Bean", "Bean", "int"]),
                row(&["Other"], &[]),
            ]
        );
    }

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

    fn constants_of(language: &str, path: &str, src: &str) -> Vec<String> {
        let file = File {
            path: path.into(),
            language: language.into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let mut out: Vec<_> = constants(&file, None)
            .unwrap()
            .into_iter()
            .map(|r| src[r].to_string())
            .collect();
        out.sort();
        out
    }

    // A constant earlier on the line marks nothing after it.
    #[test]
    fn constants_carry_their_own_modifiers() {
        let ts = "export const A = 1; export let mutable = 2;\nconst B = 3, C = 4;\nfunction f() { const local = 5; }\n";
        assert_eq!(constants_of("TypeScript", "a.ts", ts), ["A", "B", "C"]);
        let go = "package m\n\nconst A = 1; var b = 2\nconst (\n\tC = iota\n\tD\n)\nfunc f() { const local = 1 }\n";
        assert_eq!(constants_of("Go", "m.go", go), ["A", "C", "D"]);
        let java = "class K { static final int A = 1; static int b = 2; final int c = 3; public static final String D = \"d\"; }\n";
        assert_eq!(constants_of("Java", "K.java", java), ["A", "D"]);
        let cs = "class K { const int A = 1; static int b = 2; static readonly int C = 3; readonly int d = 4; }\n";
        assert_eq!(constants_of("C#", "K.cs", cs), ["A", "C"]);
        let php = "<?php\nclass K { const A = 1; public $b = 2; const C = 3, D = 4; }\nenum E: string { case X = 'x'; private const L = 'l'; }\n";
        assert_eq!(constants_of("PHP", "K.php", php), ["A", "C", "D", "L"]);
    }

    #[test]
    fn bases_name_their_types_without_arguments() {
        let read = |language: &str, path: &str, src: &str| -> Vec<(String, Vec<String>)> {
            let file = File {
                path: path.into(),
                language: language.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            let mut out: Vec<_> = bases(&file, None)
                .unwrap()
                .into_iter()
                .map(|o| {
                    (
                        src[o.name].to_string(),
                        o.bases.into_iter().map(|r| src[r].to_string()).collect(),
                    )
                })
                .collect();
            out.sort();
            out
        };
        let java = "class A extends Base<String> implements I, p.J {}\ninterface I extends K {}\nclass Plain {}\n";
        assert_eq!(
            read("Java", "A.java", java),
            [
                (
                    "A".to_string(),
                    vec!["Base".to_string(), "I".into(), "p.J".into()]
                ),
                ("I".to_string(), vec!["K".to_string()]),
                ("Plain".to_string(), vec![]),
            ]
        );
        let cs = "class A : Base<int>, IThing, N.IOther {}\n";
        assert_eq!(
            read("C#", "A.cs", cs),
            [(
                "A".to_string(),
                vec!["Base".to_string(), "IThing".into(), "N.IOther".into()]
            )]
        );
        let php = "<?php\nclass A extends Base implements I, J {}\n";
        assert_eq!(
            read("PHP", "A.php", php),
            [(
                "A".to_string(),
                vec!["Base".to_string(), "I".into(), "J".into()]
            )]
        );
    }

    // A base-list parse past its budget answers None, which the lookup
    // treats as an unknown base.
    #[test]
    fn bases_time_out_to_none() {
        let mut src = String::new();
        for i in 0..2000 {
            src.push_str(&format!("class A{i} extends B{i} {{}}\n"));
        }
        let file = File {
            path: "A.java".into(),
            language: "Java".into(),
            content: src.into_bytes(),
            ..Default::default()
        };
        assert!(bases(&file, Some(&(1, "1us".into()))).is_none());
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
