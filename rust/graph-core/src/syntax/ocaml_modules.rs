//! The modules an OCaml implementation declares, read from its syntax tree,
//! so a qualified call such as `Square.make 1` can bind inside the file.
use super::*;
use std::ops::Range;

/// What an OCaml implementation's syntax tree says about its own modules.
#[derive(Default)]
pub(crate) struct Modules {
    /// The modules declared as items of the file or of a declared module's
    /// structure, the body of a functor included. A module inside a functor
    /// argument, a first-class module, a constrained module expression or a
    /// signature declares nothing in scope and is not listed.
    pub declared: Vec<Module>,
    /// Where something other than a module definition can bind a module
    /// name: an `open` or `include` from itself to the end of its scope, a
    /// local open, a `let module`, a `(module M : S)` pattern and a functor
    /// parameter in its functor.
    pub rebinds: Vec<Range<usize>>,
}

pub(crate) struct Module {
    pub name: String,
    /// The whole `module_definition`, the span of its symbol.
    pub range: Range<usize>,
    /// The start of the declared module whose structure holds this one.
    pub owner: Option<usize>,
    /// `module M = struct ... end`: its own members are what `M.member`
    /// names. False for an alias, a functor, a functor application, a
    /// constrained expression or a member of a `module rec ... and` group.
    pub structure: bool,
    /// Each `include` among the structure's own items: its start, and its
    /// module path when it includes a plain path.
    pub includes: Vec<(usize, Option<String>)>,
}

/// None when the tree has an error, so no module of the file is known.
pub(crate) fn read(src: &[u8]) -> Option<Modules> {
    let masked = module_sites::masked(Language::OCaml, src);
    let mut parser = Parser::new(unsafe { tree_sitter_ocaml() });
    let tree = parser.parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let text = |n: Node| -> String {
        String::from_utf8_lossy(n.text(&masked))
            .split_whitespace()
            .collect()
    };
    let mut out = Modules::default();
    // Declarations: the items of the file, then of each declared structure,
    // with the index of the declared module that holds them.
    let mut items = vec![(root, None::<usize>)];
    while let Some((container, owner)) = items.pop() {
        for n in container.children() {
            match n.ty() {
                b"include_module" => {
                    if let Some(owner) = owner {
                        let path = n
                            .children()
                            .into_iter()
                            .find(|c| c.ty() == b"module_path")
                            .map(text);
                        out.declared[owner].includes.push((n.start(), path));
                    }
                }
                b"module_definition" => {
                    let bindings: Vec<_> = n
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"module_binding")
                        .collect();
                    for &binding in &bindings {
                        let Some(name) = binding.field(b"name").map(text) else {
                            continue;
                        };
                        let body = binding.field(b"body");
                        // `module Square = Square` names what was in scope.
                        if body.is_some_and(|b| b.ty() == b"module_path" && text(b) == name) {
                            continue;
                        }
                        let functor = binding
                            .children()
                            .iter()
                            .any(|c| c.ty() == b"module_parameter");
                        let structure = bindings.len() == 1
                            && !functor
                            && body.is_some_and(|b| b.ty() == b"structure");
                        out.declared.push(Module {
                            name,
                            range: n.start()..n.end(),
                            owner: owner.map(|i| out.declared[i].range.start),
                            structure,
                            includes: Vec::new(),
                        });
                        // A functor's body holds its own declarations.
                        let mut body = body;
                        while let Some(b) = body.filter(|b| b.ty() == b"functor") {
                            body = b.field(b"body");
                        }
                        if let Some(b) = body.filter(|b| b.ty() == b"structure") {
                            items.push((b, Some(out.declared.len() - 1)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"open_module" | b"include_module" => {
                out.rebinds
                    .push(n.start()..n.parent().map_or(n.end(), Node::end));
            }
            b"module_parameter" => {
                let scope = n.parent().map_or(n.end(), Node::end);
                out.rebinds.push(n.start()..scope);
            }
            b"let_open_expression"
            | b"let_open_class_expression"
            | b"local_open_expression"
            | b"local_open_pattern"
            | b"let_module_expression"
            | b"package_pattern" => {
                out.rebinds.push(n.start()..n.end());
            }
            _ => {}
        }
        stack.extend(n.children());
    }
    Some(out)
}
