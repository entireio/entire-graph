//! Lexical scopes for C# and Rust call sites, read from the syntax tree.
//!
//! A call binds the nearest declaration of its name: a local, parameter or
//! item of an enclosing block, then a member of an enclosing type or module,
//! and only then a file-level import. This module records the first group,
//! with the span each declaration is visible in, and the enclosing types and
//! inline modules, so the import passes can ask whether a nearer scope
//! declares a name before they bind it through an import.
use super::{receiver_tree, ts_tree_root_node, Diagnostic, File, Node};
use std::ops::Range;

/// A type (C#) or an inline module (Rust) that encloses code.
pub(crate) struct Container {
    pub(crate) span: Range<usize>,
    pub(crate) name: String,
    /// Base types named in a C# base list, by their last segment.
    pub(crate) bases: Vec<String>,
    pub(crate) module: bool,
}

#[derive(Default)]
pub(crate) struct Scopes {
    /// A name and the span in which it is visible.
    decls: Vec<(Range<usize>, String)>,
    containers: Vec<Container>,
}

impl Scopes {
    /// Whether a declaration nearer than the file's imports covers `at`.
    pub(crate) fn declares(&self, name: &str, at: usize) -> bool {
        self.decls
            .iter()
            .any(|(span, n)| n == name && span.contains(&at))
    }

    /// Whether a declaration of `name` is visible anywhere in `span`, for
    /// call sites known only by their enclosing function.
    pub(crate) fn declares_in(&self, name: &str, span: &Range<usize>) -> bool {
        self.decls
            .iter()
            .any(|(s, n)| n == name && s.start < span.end && span.start < s.end)
    }

    /// Containers enclosing `at`, innermost first.
    pub(crate) fn enclosing(&self, at: usize) -> impl Iterator<Item = &Container> {
        let mut found: Vec<_> = self
            .containers
            .iter()
            .filter(|c| c.span.contains(&at))
            .collect();
        found.sort_by_key(|c| std::cmp::Reverse(c.span.start));
        found.into_iter()
    }

    /// The type declared by name at a symbol's position in this file.
    pub(crate) fn container(&self, name: &str, at: usize) -> Option<&Container> {
        self.enclosing(at).find(|c| c.name == name && !c.module)
    }
}

pub(crate) fn scopes(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Scopes, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut out = Scopes::default();
    let text = |n: Node| {
        source
            .get(n.start()..n.end())
            .unwrap_or_default()
            .to_owned()
    };
    let mut pending = vec![(root, root.start()..root.end())];
    let csharp = file.language == "C#";
    while let Some((n, block)) = pending.pop() {
        let span = n.start()..n.end();
        // The span a declaration made directly in `n` is visible in.
        let mut inner = block.clone();
        if csharp {
            csharp_node(n, &block, &mut out, &text);
            if matches!(
                n.ty(),
                b"block"
                    | b"for_statement"
                    | b"using_statement"
                    | b"switch_section"
                    | b"catch_clause"
                    | b"foreach_statement"
                    | b"fixed_statement"
                    | b"method_declaration"
                    | b"constructor_declaration"
                    | b"local_function_statement"
                    | b"lambda_expression"
                    | b"anonymous_method_expression"
                    | b"accessor_declaration"
                    | b"operator_declaration"
                    | b"class_declaration"
                    | b"struct_declaration"
                    | b"interface_declaration"
                    | b"record_declaration"
                    | b"delegate_declaration"
            ) {
                inner = span;
            }
        } else {
            rust_node(n, &mut out, &text);
            if matches!(n.ty(), b"block" | b"declaration_list" | b"source_file") {
                inner = span;
            }
        }
        for c in n.children().into_iter().rev() {
            pending.push((c, inner.clone()));
        }
    }
    Ok(out)
}

fn name_of(n: Node) -> Option<Node> {
    n.field(b"name").or_else(|| {
        n.children()
            .into_iter()
            .find(|c| matches!(c.ty(), b"identifier" | b"type_identifier"))
    })
}

fn csharp_node(n: Node, block: &Range<usize>, out: &mut Scopes, text: &dyn Fn(Node) -> String) {
    let span = n.start()..n.end();
    let ty = n.ty();
    let mut declare = |scope: Range<usize>, node: Option<Node>| {
        if let Some(node) = node {
            out.decls.push((scope, text(node)));
        }
    };
    match ty {
        b"class_declaration"
        | b"struct_declaration"
        | b"interface_declaration"
        | b"record_declaration"
        | b"record_struct_declaration" => {
            let bases = n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"base_list")
                .flat_map(|list| list.children())
                .filter_map(|base| {
                    let name = match base.ty() {
                        b"identifier" => base,
                        b"generic_name" => name_of(base)?,
                        b"qualified_name" => *base.children().last()?,
                        _ => return None,
                    };
                    let name = if name.ty() == b"generic_name" {
                        name_of(name)?
                    } else {
                        name
                    };
                    Some(text(name))
                })
                .collect();
            if let Some(name) = name_of(n) {
                out.containers.push(Container {
                    span: span.clone(),
                    name: text(name),
                    bases,
                    module: false,
                });
            }
        }
        b"local_function_statement" => declare(block.clone(), name_of(n)),
        b"parameter" => declare(block.clone(), name_of(n)),
        b"implicit_parameter" => declare(block.clone(), Some(n)),
        b"type_parameter" => declare(block.clone(), name_of(n)),
        b"variable_declarator" => declare(block.clone(), name_of(n)),
        b"catch_declaration" => declare(
            block.clone(),
            n.field(b"name").or_else(|| {
                n.children()
                    .into_iter()
                    .filter(|c| c.ty() == b"identifier")
                    .last()
            }),
        ),
        b"single_variable_designation" => declare(block.clone(), Some(n)),
        _ => {}
    }
    if ty == b"foreach_statement" {
        declare(span, n.field(b"left"));
    }
}

fn rust_node(n: Node, out: &mut Scopes, text: &dyn Fn(Node) -> String) {
    let span = n.start()..n.end();
    let ty = n.ty();
    // Type parameters and parameters are visible in their item.
    if let Some(params) = n.field(b"type_parameters") {
        for p in params.children() {
            if let Some(name) = name_of(p) {
                out.decls.push((span.clone(), text(name)));
            }
        }
    }
    match ty {
        b"function_item" | b"closure_expression" => {
            let params = n.field(b"parameters").or_else(|| {
                n.children()
                    .into_iter()
                    .find(|c| c.ty() == b"closure_parameters")
            });
            for p in params.into_iter().flat_map(|p| p.children()) {
                let pattern = p.field(b"pattern").unwrap_or(p);
                pattern_names(pattern, &mut |name| {
                    out.decls.push((span.clone(), text(name)))
                });
            }
        }
        b"mod_item"
            if n.field(b"body").is_some()
                || n.children().iter().any(|c| c.ty() == b"declaration_list") =>
        {
            if let Some(name) = name_of(n) {
                out.containers.push(Container {
                    span: span.clone(),
                    name: text(name),
                    bases: vec![],
                    module: true,
                });
            }
        }
        _ => {}
    }
    // Items, `use` bindings and `let` patterns declared directly in a block
    // or an inline module body are visible in that whole body.
    if matches!(ty, b"block" | b"declaration_list") {
        let module_body = ty == b"declaration_list";
        for item in n.children() {
            match item.ty() {
                b"struct_item" | b"enum_item" | b"union_item" | b"function_item" | b"mod_item"
                | b"type_item" | b"trait_item" | b"const_item" | b"static_item" => {
                    if let Some(name) = name_of(item) {
                        out.decls.push((span.clone(), text(name)));
                    }
                }
                b"use_declaration" => {
                    use_names(item, &mut |name| out.decls.push((span.clone(), name)), text);
                }
                b"let_declaration" if !module_body => {
                    if let Some(pattern) = item.field(b"pattern") {
                        let scope = item.start()..span.end;
                        pattern_names(pattern, &mut |name| {
                            out.decls.push((scope.clone(), text(name)))
                        });
                    }
                }
                _ => {}
            }
        }
    }
}

// The binding identifiers of a Rust pattern: not paths, types or field names.
fn pattern_names(n: Node, visit: &mut dyn FnMut(Node)) {
    match n.ty() {
        b"identifier" => visit(n),
        b"scoped_identifier" | b"type_identifier" | b"primitive_type" | b"generic_type"
        | b"reference_type" | b"tuple_type" | b"array_type" => {}
        b"field_pattern" => {
            if let Some(p) = n.field(b"pattern") {
                pattern_names(p, visit);
            } else if let Some(name) = n.field(b"name") {
                visit(name);
            }
        }
        _ => {
            for c in n.children() {
                if matches!(c.ty(), b"type_identifier" | b"scoped_type_identifier") {
                    continue;
                }
                pattern_names(c, visit);
            }
        }
    }
}

// The local names a Rust `use` declaration binds: each leaf or its alias.
fn use_names(n: Node, visit: &mut dyn FnMut(String), text: &dyn Fn(Node) -> String) {
    let mut pending = n.children();
    while let Some(c) = pending.pop() {
        match c.ty() {
            b"use_as_clause" => {
                if let Some(alias) = c.field(b"alias") {
                    visit(text(alias));
                }
            }
            b"scoped_identifier" => {
                if let Some(name) = c.field(b"name") {
                    visit(text(name));
                }
            }
            b"identifier" => visit(text(c)),
            b"use_list" | b"scoped_use_list" => pending.extend(c.children()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scopes_of(lang: &str, path: &str, src: &str) -> Scopes {
        let file = File {
            path: path.into(),
            language: lang.into(),
            ..Default::default()
        };
        scopes(&file, src, None).unwrap()
    }

    #[test]
    fn csharp_locals_parameters_and_types() {
        let src = "namespace N { partial class Outer : Base<int>, IThing { class Inner { void Go(int p) { var x = 1; foreach (var y in z) {} Func<int,int> f = q => q; void L() {} Write(); } } } }";
        let s = scopes_of("C#", "a.cs", src);
        let at = src.find("Write();").unwrap();
        for name in ["p", "x", "f", "L"] {
            assert!(s.declares(name, at), "{name}");
        }
        assert!(!s.declares("Write", at));
        let names: Vec<_> = s
            .enclosing(at)
            .map(|c| (c.name.clone(), c.bases.clone()))
            .collect();
        assert_eq!(names[0].0, "Inner");
        assert_eq!(
            names[1],
            ("Outer".into(), vec!["Base".into(), "IThing".into()])
        );
    }

    #[test]
    fn rust_block_items_locals_generics_and_modules() {
        let src = "mod m { mod jobs; fn f() {} }\nimpl<W: Default> Holder<W> { fn run<T>(a: u32, (b, c): (u8, u8)) { let d = 1; struct S; fn h() {} use x::Y; let cl = |z| z; Wrapper::build(); } }\nfn other() { Wrapper::build(); }";
        let s = scopes_of("Rust", "a.rs", src);
        let at = src.find("Wrapper::build();").unwrap();
        for name in ["W", "T", "a", "b", "c", "d", "S", "h", "Y", "cl"] {
            assert!(s.declares(name, at), "{name}");
        }
        assert!(!s.declares("Wrapper", at));
        let in_mod = src.find("fn f").unwrap();
        assert!(s.declares("jobs", in_mod));
        assert_eq!(s.enclosing(in_mod).filter(|c| c.module).count(), 1);
        let other = src.rfind("Wrapper::build").unwrap();
        assert!(!s.declares("S", other) && !s.declares("jobs", other));
    }
}
