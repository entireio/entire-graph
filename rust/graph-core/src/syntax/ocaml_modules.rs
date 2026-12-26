//! The modules an OCaml implementation declares and the modules it opens,
//! read from its syntax tree, so a call such as `Square.make 1`, or `make 1`
//! after `open Square`, binds to the module that is in scope.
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
    /// The `open` and `include` items of the file and of each declared
    /// structure. Each brings the names of its module into scope for the
    /// rest of the structure that holds it.
    pub opens: Vec<Open>,
    /// The local opens, `let open M in` and `M.( ... )`, a class's
    /// `let open M in` included.
    pub local_opens: Vec<LocalOpen>,
    /// The local values, each with where it is in effect.
    pub locals: Vec<(String, Range<usize>)>,
    /// Every `struct ... end`: its items are nearer to code inside it than
    /// a local open around it.
    pub structures: Vec<Range<usize>>,
    /// Where something other than an item or a local open can bind any
    /// module name: an `open` or `include` in a structure that declares no
    /// module, such as `include struct ... end`, a local open in a pattern,
    /// and a binder below whose name the tree does not give.
    pub rebinds: Vec<Range<usize>>,
    /// The module name each `let module`, `(module M : S)` pattern and
    /// functor parameter binds, with where it is in effect: the expression,
    /// the binding, function, match case, method or class the pattern is a
    /// parameter of, and the functor.
    pub names: Vec<(String, Range<usize>)>,
}

pub(crate) struct Module {
    pub name: String,
    /// The whole `module_definition`, the span of its symbol.
    pub range: Range<usize>,
    /// The start of the declared module whose structure holds this one.
    pub owner: Option<usize>,
    pub body: Body,
    /// Each `include` among the structure's own items: its start, and its
    /// module path when it includes a plain path.
    pub includes: Vec<(usize, Option<String>)>,
}

/// What a module definition binds its name to.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Body {
    /// `module M = struct ... end`: its own members are what `M.member`
    /// names.
    Structure,
    /// `module M (X : S) = struct ... end` or `functor (X : S) -> ...`: its
    /// structure holds the members of each application.
    Functor,
    /// `module S = Square`: the module path it names.
    Alias(String),
    /// `module M = Make (X)`: the module path of the functor applied.
    Application(String),
    /// Anything else, such as a constrained expression, an unpacked
    /// first-class module or a member of a `module rec ... and` group.
    Other,
}

pub(crate) struct LocalOpen {
    /// The start of the expression, where its module path is looked up.
    pub start: usize,
    /// The code the opened names are in effect for.
    pub scope: Range<usize>,
    /// The module path it opens, when it opens a plain path.
    pub path: Option<String>,
}

pub(crate) struct Open {
    /// The `open` or `include` item.
    pub range: Range<usize>,
    /// The end of the structure the item is in effect for.
    pub scope: usize,
    /// The module path it opens, when it opens a plain path or a functor
    /// application, whose functor path it then is.
    pub path: Option<String>,
    /// `open F (X)` or `include F (X)`: the path names a functor.
    pub applied: bool,
    pub include: bool,
    /// The start of the declared module whose structure holds the item.
    pub owner: Option<usize>,
}

impl Modules {
    /// Whether a structure inside a local open whose scope starts at
    /// `after` holds code at `at`, so its items come before the open.
    pub fn shielded(&self, after: usize, at: usize) -> bool {
        (self.structures.iter()).any(|r| r.start >= after && r.start < at && r.end > at)
    }

    /// Whether something other than an item or a local open, from `after`
    /// on, may bind the module name in code at `at`.
    pub fn rebound(&self, name: &str, after: usize, at: usize) -> bool {
        let holds = |r: &Range<usize>| r.start >= after && r.start < at && r.end > at;
        self.rebinds.iter().any(holds) || self.names.iter().any(|(n, r)| n == name && holds(r))
    }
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
                b"open_module" | b"include_module" => {
                    let target = n
                        .children()
                        .into_iter()
                        .find(|c| matches!(c.ty(), b"module_path" | b"module_application"));
                    let applied = target.is_some_and(|t| t.ty() == b"module_application");
                    let path = target
                        .and_then(|t| if applied { self::applied(t) } else { Some(t) })
                        .map(text);
                    let include = n.ty() == b"include_module";
                    if include && !applied {
                        if let Some(owner) = owner {
                            out.declared[owner].includes.push((n.start(), path.clone()));
                        }
                    } else if include {
                        // A functor's result may hold anything.
                        if let Some(owner) = owner {
                            out.declared[owner].includes.push((n.start(), None));
                        }
                    }
                    out.opens.push(Open {
                        range: n.start()..n.end(),
                        scope: container.end(),
                        path,
                        applied,
                        include,
                        owner: owner.map(|i| out.declared[i].range.start),
                    });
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
                            .any(|c| c.ty() == b"module_parameter")
                            || body.is_some_and(|b| b.ty() == b"functor");
                        let kind = match body {
                            _ if bindings.len() > 1 => Body::Other,
                            Some(_) if functor => Body::Functor,
                            Some(b) if b.ty() == b"structure" => Body::Structure,
                            Some(b) if b.ty() == b"module_path" => Body::Alias(text(b)),
                            Some(b) if b.ty() == b"module_application" => {
                                applied(b).map_or(Body::Other, |f| Body::Application(text(f)))
                            }
                            _ => Body::Other,
                        };
                        out.declared.push(Module {
                            name,
                            range: n.start()..n.end(),
                            owner: owner.map(|i| out.declared[i].range.start),
                            body: kind,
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
    let bound: std::collections::HashSet<usize> = out.opens.iter().map(|o| o.range.start).collect();
    // The name a binder binds is the first module name in it.
    let name = |n: Node| -> Option<String> {
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            if n.ty() == b"module_name" {
                return Some(text(n));
            }
            stack.extend(n.children().into_iter().rev());
        }
        None
    };
    // A binder whose name is known hides that name only.
    let binds = |out: &mut Modules, name: Option<String>, scope: Range<usize>| match name {
        Some(name) => out.names.push((name, scope)),
        None => out.rebinds.push(scope),
    };
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"open_module" | b"include_module"
                if !bound.contains(&n.start())
                    && !n.parent().is_some_and(|p| {
                        matches!(
                            p.ty(),
                            b"let_open_expression" | b"let_open_class_expression"
                        )
                    }) =>
            {
                out.rebinds
                    .push(n.start()..n.parent().map_or(n.end(), Node::end));
            }
            b"module_parameter" => {
                let scope = n.parent().map_or(n.end(), Node::end);
                binds(&mut out, name(n), n.start()..scope);
            }
            // The pattern binds its name in what it is a parameter or a
            // case of, a method of a class included.
            b"package_pattern" => {
                let mut scope = n;
                while let Some(p) = scope.parent() {
                    scope = p;
                    if matches!(
                        p.ty(),
                        b"let_binding"
                            | b"class_binding"
                            | b"class_function"
                            | b"fun_expression"
                            | b"match_case"
                            | b"method_definition"
                    ) {
                        break;
                    }
                }
                binds(&mut out, name(n), n.start()..scope.end());
            }
            b"let_open_expression" | b"let_open_class_expression" | b"local_open_expression" => {
                let open = if n.ty() == b"local_open_expression" {
                    Some(n)
                } else {
                    n.children().into_iter().find(|c| c.ty() == b"open_module")
                };
                let path = open
                    .and_then(|o| o.children().into_iter().find(|c| c.ty() == b"module_path"))
                    .map(text);
                if let Some(scope) = super::call_sites::ocaml::opened_scope(n) {
                    out.local_opens.push(LocalOpen {
                        start: n.start(),
                        scope,
                        path,
                    });
                }
            }
            b"let_module_expression" => binds(&mut out, name(n), n.start()..n.end()),
            b"local_open_pattern" => out.rebinds.push(n.start()..n.end()),
            b"structure" => out.structures.push(n.start()..n.end()),
            _ => {}
        }
        stack.extend(n.children());
    }
    out.opens.sort_by_key(|o| o.range.start);
    out.locals = super::call_sites::ocaml::locals(root, &masked);
    Some(out)
}

/// The functor of an application, `Make` in `Make (A) (B)`, when it is a
/// plain module path.
fn applied(mut n: Node) -> Option<Node> {
    while n.ty() == b"module_application" || n.ty() == b"parenthesized_module_expression" {
        n = if n.ty() == b"module_application" {
            n.field(b"functor")?
        } else {
            n.children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"(" | b")"))?
        };
    }
    (n.ty() == b"module_path").then_some(n)
}
