//! Declaration tokens for the opt-in export. Match only type positions,
//! never search the signature or body for a target's spelling.
use super::*;
use std::collections::HashMap;

#[derive(Debug, PartialEq)]
pub(crate) struct TypeToken {
    pub kind: &'static str,
    pub start: u32,
    pub end: u32,
    pub qualifier: Option<(u32, u32)>,
    pub line: u32,
    pub column: u32,
}

impl TypeToken {
    pub(in crate::syntax) fn new(
        node: Node,
        kind: &'static str,
        qualifier: Option<(u32, u32)>,
    ) -> Self {
        let point = unsafe { ts_node_start_point(node) };
        Self {
            kind,
            start: node.start() as u32,
            end: node.end() as u32,
            qualifier,
            line: point.row,
            column: point.column,
        }
    }
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Index(HashMap<u32, Vec<TypeToken>>);

impl Index {
    pub(crate) fn get(&self, start: usize) -> Option<&[TypeToken]> {
        self.0.get(&(start as u32)).map(Vec::as_slice)
    }

    pub(super) fn collect(&mut self, root: Node, src: &[u8], lang: Language) {
        if !matches!(
            lang,
            Language::Python
                | Language::Rust
                | Language::TypeScript
                | Language::JavaScript
                | Language::CSharp
                | Language::Java
                | Language::Php
        ) {
            return;
        }
        if lang == Language::Rust {
            self.rust_impls(root, src);
        }
        let mut todo = vec![root];
        while let Some(node) = todo.pop() {
            match node.ty() {
                b"class_definition"
                | b"class_declaration"
                | b"abstract_class_declaration"
                | b"interface_declaration"
                | b"trait_item"
                | b"struct_declaration"
                | b"record_declaration" => {
                    if let Some(bases) = node.field(b"superclasses") {
                        // Python's other class arguments (keywords, factory
                        // calls and expressions) are not names of bases.
                        for entry in bases.children() {
                            self.add(node, entry, "EXTENDS");
                        }
                    }
                    for clause in node.children() {
                        match clause.ty() {
                            b"class_heritage" => {
                                for part in clause.children() {
                                    match part.ty() {
                                        b"extends_clause" => self.add(node, part, "EXTENDS"),
                                        b"implements_clause" => self.add(node, part, "IMPLEMENTS"),
                                        b"identifier" => self.add(node, part, "EXTENDS"),
                                        _ => {}
                                    }
                                }
                            }
                            b"superclass"
                            | b"extends_interfaces"
                            | b"extends_type_clause"
                            | b"base_list"
                            | b"base_clause"
                            | b"trait_bounds" => self.add(node, clause, "EXTENDS"),
                            b"super_interfaces" | b"class_interface_clause" => {
                                self.add(node, clause, "IMPLEMENTS")
                            }
                            _ => {}
                        }
                    }
                }
                b"method_declaration"
                | b"function_definition"
                | b"function_item"
                | b"function_signature_item"
                | b"function_declaration"
                | b"method_definition"
                | b"method_signature"
                | b"abstract_method_signature"
                | b"constructor_declaration" => {
                    if let Some(params) = node.field(b"parameters") {
                        for param in params.children() {
                            if let Some(ty) = param.field(b"type") {
                                self.add(node, ty, "PARAM_TYPE");
                            }
                        }
                    }
                    if let Some(ty) = node
                        .field(b"return_type")
                        .or_else(|| node.field(b"returns"))
                        .or_else(|| node.field(b"type"))
                    {
                        self.add(node, ty, "RETURNS_TYPE");
                    }
                }
                _ => {}
            }
            todo.extend(node.children());
        }
        for tokens in self.0.values_mut() {
            // Return types can precede parameters, e.g. in Java and C#.
            tokens.sort_unstable_by_key(|t| t.start);
        }
    }

    // Rust implements a trait outside the type's declaration. Only join a
    // direct `impl Trait for Type` to a unique top-level declaration in
    // the same module. The ordinary resolver may also see text in comments.
    fn rust_impls(&mut self, root: Node, src: &[u8]) {
        let mut owners = HashMap::new();
        let items = root.children();
        for &item in &items {
            if matches!(
                item.ty(),
                b"struct_item" | b"enum_item" | b"type_item" | b"union_item"
            ) {
                if let Some(name) = item.field(b"name") {
                    owners
                        .entry(name.text(src))
                        .and_modify(|e| *e = None)
                        .or_insert(Some(item));
                }
            }
        }
        for item in items.into_iter().filter(|n| n.ty() == b"impl_item") {
            if let (Some(ty), Some(base)) = (item.field(b"type"), item.field(b"trait")) {
                if ty.ty() == b"type_identifier" && base.ty() == b"type_identifier" {
                    if let Some(&Some(owner)) = owners.get(ty.text(src)) {
                        self.add(owner, base, "IMPLEMENTS");
                    }
                }
            }
        }
    }

    // Follow only transparent wrappers. In particular, qualified paths,
    // attributes, default values, type arguments of bases and expressions
    // cannot be joined to a simple name without further binding evidence.
    fn add(&mut self, owner: Node, ty: Node, kind: &'static str) {
        let base = matches!(kind, "EXTENDS" | "IMPLEMENTS");
        let mut stack = vec![ty];
        while let Some(node) = stack.pop() {
            match node.ty() {
                b"identifier" | b"type_identifier" | b"name" => {
                    self.0
                        .entry(owner.start() as u32)
                        .or_default()
                        .push(TypeToken::new(node, kind, None));
                }
                b"superclass"
                | b"extends_interfaces"
                | b"extends_type_clause"
                | b"base_list"
                | b"base_clause"
                | b"super_interfaces"
                | b"class_interface_clause"
                | b"extends_clause"
                | b"implements_clause"
                | b"type_list"
                | b"trait_bounds"
                | b"generic_type"
                | b"generic_name"
                | b"named_type"
                | b"type"
                | b"type_annotation"
                | b"reference_type"
                | b"array_type"
                | b"nullable_type"
                | b"optional_type"
                | b"pointer_type"
                | b"union_type"
                | b"intersection_type"
                | b"parenthesized_type" => stack.extend(node.children().into_iter().rev()),
                b"type_arguments" | b"type_argument_list" | b"type_parameter" if !base => {
                    stack.extend(node.children().into_iter().rev())
                }
                _ => {}
            }
        }
    }
}
