//! Evaluate the export surface of module specifications in declaration order.
//! These names restrict type lookup. They never supply its symbol targets.
use super::{Exports, Node, NESTING};
use std::collections::HashMap;
use std::sync::Arc;

type Surface = Arc<Exports>;

pub(super) fn specification(node: Node) -> Option<Node> {
    node.children().into_iter().find(|c| {
        matches!(
            c.ty(),
            b"signature"
                | b"module_type_path"
                | b"parenthesized_module_type"
                | b"module_type_of"
                | b"module_type_constraint"
                | b"functor_type"
        )
    })
}

fn expression(node: Node) -> Option<Node> {
    node.children().into_iter().find(|c| {
        matches!(
            c.ty(),
            b"structure"
                | b"module_path"
                | b"parenthesized_module_expression"
                | b"typed_module_expression"
        )
    })
}

pub(super) fn unknown() -> Surface {
    Arc::new(Exports {
        incomplete: true,
        ..Exports::default()
    })
}

// A local open affects subsequent specifications, but does not export names.
#[derive(Default)]
struct Scope {
    visible: Exports,
    exported: Exports,
}

impl Exports {
    fn include(&mut self, source: &Exports) {
        if source.incomplete {
            // An unknown provider may shadow earlier names.
            self.modules.clear();
            self.specs.clear();
            self.incomplete = true;
        }
        self.types.extend(source.types.iter().cloned());
        self.modules.extend(source.modules.clone());
        self.specs.extend(source.specs.clone());
    }

    fn remove(&mut self, path: &str, module: bool) {
        let mut target = self;
        let mut parts = path.split('.').peekable();
        while let Some(name) = parts.next() {
            if parts.peek().is_none() {
                if module {
                    target.modules.remove(name);
                } else {
                    target.types.remove(name);
                }
                break;
            }
            let Some(child) = target.modules.get_mut(name) else {
                break;
            };
            target = Arc::make_mut(child);
        }
    }
}

struct Signatures<F> {
    text: F,
    scopes: Vec<Scope>,
    limits: HashMap<usize, Surface>,
}

pub(super) fn index(root: Node, text: impl Fn(Node) -> String + Copy) -> HashMap<usize, Surface> {
    let mut index = Signatures {
        text,
        scopes: Vec::new(),
        limits: HashMap::new(),
    };
    index.read(root, 0);
    index.limits
}

impl<F: Fn(Node) -> String + Copy> Signatures<F> {
    fn lookup(&self, path: &str, spec: bool) -> Option<Surface> {
        let mut parts = path.split('.').peekable();
        let mut found: Option<Surface> = None;
        while let Some(name) = parts.next() {
            let is_spec = spec && parts.peek().is_none();
            let get = |e: &Exports| {
                if is_spec {
                    e.specs.get(name).cloned()
                } else {
                    e.modules.get(name).cloned()
                }
            };
            found = Some(if let Some(parent) = found {
                get(&parent)?
            } else {
                self.scopes.iter().rev().find_map(|scope| {
                    get(&scope.visible).or_else(|| scope.visible.incomplete.then(unknown))
                })?
            });
        }
        found
    }

    fn read(&mut self, node: Node, depth: usize) -> Surface {
        if depth >= NESTING || node.has_error() {
            return unknown();
        }
        let text = self.text;
        let next = depth + 1;
        match node.ty() {
            b"module_type_path" | b"module_path" => self
                .lookup(&text(node), node.ty() == b"module_type_path")
                .unwrap_or_else(unknown),
            b"parenthesized_module_type" | b"include_module_type" => {
                specification(node).map_or_else(unknown, |s| self.read(s, next))
            }
            b"module_type_of"
            | b"parenthesized_module_expression"
            | b"open_module"
            | b"include_module" => {
                expression(node).map_or_else(unknown, |body| self.read(body, next))
            }
            b"module_binding" | b"typed_module_expression" | b"functor" | b"functor_type" => {
                self.binding(node, next)
            }
            b"module_type_definition" => node
                .field(b"body")
                .map_or_else(unknown, |b| self.read(b, next)),
            b"module_type_constraint" => {
                let Some(base) = specification(node) else {
                    return unknown();
                };
                let mut out = self.read(base, next);
                for clause in node.children() {
                    // Equality refines an export. Only destructive substitution removes it.
                    if !matches!(clause.ty(), b"constrain_type" | b"constrain_module")
                        || !clause.all_children().iter().any(|c| c.ty() == b":=")
                    {
                        continue;
                    }
                    let Some(path) = clause.children().into_iter().find(|n| {
                        matches!(
                            n.ty(),
                            b"type_constructor_path" | b"type_constructor" | b"module_path"
                        )
                    }) else {
                        return unknown();
                    };
                    Arc::make_mut(&mut out).remove(&text(path), clause.ty() == b"constrain_module");
                }
                out
            }
            b"signature" | b"structure" | b"compilation_unit" => self.items(node, next),
            _ => unknown(),
        }
    }

    // Each parameter is visible to later parameters, the result specification
    // and the body. Even an unknown signature must hide an outer module.
    fn binding(&mut self, node: Node, depth: usize) -> Surface {
        self.scopes.push(Scope::default());
        for param in node
            .children()
            .into_iter()
            .filter(|p| p.ty() == b"module_parameter")
        {
            if let Some(name) = param.child(b"module_name") {
                let exports = specification(param).map_or_else(unknown, |s| self.read(s, depth));
                if let Some(scope) = self.scopes.last_mut() {
                    scope.visible.modules.insert((self.text)(name), exports);
                }
            }
        }
        let spec = specification(node).map(|s| {
            let exports = self.read(s, depth);
            self.limits.insert(s.start(), exports.clone());
            exports
        });
        // Even a sealed implementation can contain further ascriptions.
        let body = node
            .field(b"body")
            .or_else(|| expression(node))
            .filter(|_| node.ty() != b"functor_type")
            .map(|b| self.read(b, depth));
        self.scopes.pop();
        spec.or(body).unwrap_or_else(unknown)
    }

    fn items(&mut self, node: Node, depth: usize) -> Surface {
        self.scopes.push(Scope::default());
        let text = self.text;
        for item in node.children() {
            let mut exports = Exports::default();
            match item.ty() {
                b"type_definition" | b"class_definition" | b"class_type_definition" => {
                    for binding in item.children() {
                        if let Some(name) = binding.field(b"name") {
                            exports.types.insert(text(name));
                        }
                    }
                }
                b"module_type_definition" => {
                    if let Some(name) = item
                        .field(b"name")
                        .or_else(|| item.child(b"module_type_name"))
                    {
                        exports.specs.insert(text(name), self.read(item, depth));
                    }
                }
                b"module_definition" => {
                    for binding in item
                        .children()
                        .into_iter()
                        .filter(|b| b.ty() == b"module_binding")
                    {
                        if let Some(name) = binding.field(b"name") {
                            exports
                                .modules
                                .insert(text(name), self.read(binding, depth));
                        }
                    }
                }
                b"include_module_type" | b"include_module" | b"open_module" => {
                    exports.include(&self.read(item, depth))
                }
                b"extension" | b"item_extension" => exports.incomplete = true,
                _ => continue,
            }
            if let Some(scope) = self.scopes.last_mut() {
                scope.visible.include(&exports);
                if item.ty() != b"open_module" {
                    scope.exported.include(&exports);
                }
            }
        }
        self.scopes
            .pop()
            .map_or_else(unknown, |s| Arc::new(s.exported))
    }
}
