//! Each EJS view has its own lexical environment. Keep only offsets of
//! proven direct calls while the matching JavaScript tree is alive.
use super::{remove_reassigned, text, visit_bindings, write_target, Node, Span};
use crate::syntax::{parse_tree, ts_tree_root_node, ParseMode};
use std::collections::HashMap;

pub(crate) fn parse(
    path: &str,
    src: &[u8],
    calls: &mut Vec<(usize, usize, usize)>,
    server: bool,
) -> crate::model::Parsed {
    let mut tree = None;
    let mut parsed = parse_tree(path, "JavaScript", src, ParseMode::Source, Some(&mut tree));
    let Some(tree) = tree.filter(|_| parsed.failures.is_empty()) else {
        return parsed;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if server && src.windows(7).any(|part| part == b"include") {
        parsed.module_sites = includes(root, src);
    }
    let functions: Vec<_> = root
        .children()
        .into_iter()
        .filter(|node| node.ty() == b"function_declaration")
        .collect();
    if functions.is_empty() {
        return parsed;
    }
    let mut targets = HashMap::new();
    for f in &functions {
        if let Some(name) = f.field(b"name") {
            targets.insert(text(src, name).to_owned(), f.start());
        }
    }
    let mut classes = class_members(root, src);
    for (name, class) in &classes {
        targets.insert(name.clone(), class.start);
    }
    // A second program-level declaration, assignment or shadowing binding
    // can change the result of a bare identifier call. Ignore ambiguous uses.
    let mut shadows = HashMap::<_, Vec<Span>>::new();
    visit_bindings(root, src, true, |name, scope, decl| {
        if let Some(&at) = targets.get(name) {
            if scope.0 >= 0 {
                shadows.entry(name).or_default().push(scope);
            } else if decl != Some(at) {
                targets.remove(name);
            }
        }
    });
    remove_reassigned(root, src, &mut targets);
    if !classes.is_empty() {
        // A property write can replace a method without replacing its class.
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            stack.extend(n.children());
            let write = write_target(n).or_else(|| {
                (n.ty() == b"unary_expression"
                    && n.field(b"operator").is_some_and(|op| op.ty() == b"delete"))
                .then(|| n.field(b"argument"))
                .flatten()
            });
            if let Some(mut id) = write.and_then(|lhs| lhs.field(b"object")) {
                while let Some(object) = id.field(b"object") {
                    id = object;
                }
                if classes.remove(text(src, id)).is_some() {
                    targets.remove(text(src, id));
                }
            }
        }
    }
    let mut instances = HashMap::new();
    for owner in functions {
        let mut stack: Vec<_> = owner.field(b"body").into_iter().collect();
        while let Some(node) = stack.pop() {
            // Never attribute a nested callable's body to the outer function.
            if matches!(
                node.ty(),
                b"function_declaration"
                    | b"generator_function_declaration"
                    | b"function"
                    | b"function_expression"
                    | b"generator_function"
                    | b"arrow_function"
                    | b"method_definition"
                    | b"class"
                    | b"class_declaration"
                    | b"with_statement"
            ) {
                continue;
            }
            let children = node.children();
            if !classes.is_empty() && node.ty() == b"statement_block" {
                for pair in children.windows(2) {
                    if let Some((at, class)) = fresh_instance(pair[0], pair[1], src) {
                        instances.insert(at, class);
                    }
                }
            }
            stack.extend(children.into_iter().rev());
            if node.ty() != b"call_expression" {
                continue;
            }
            let Some(callee) = node.field(b"function") else {
                continue;
            };
            let (id, property) = match callee.ty() {
                b"identifier" => (callee, None),
                b"member_expression" => {
                    let (Some(id), Some(property)) =
                        (callee.field(b"object"), callee.field(b"property"))
                    else {
                        continue;
                    };
                    if id.ty() != b"identifier" || property.ty() != b"property_identifier" {
                        continue;
                    }
                    (id, Some(property))
                }
                _ => continue,
            };
            let instance = instances.remove(&node.start());
            let id = instance.unwrap_or(id);
            let name = text(src, id);
            let Some(&at) = targets.get(name) else {
                continue;
            };
            if shadows
                .get(name)
                .is_some_and(|scopes| scopes.iter().any(|s| s.contains(id.start())))
            {
                continue;
            }
            let (to, line) = if let Some(property) = property {
                let Some(class) = classes.get(name) else {
                    continue;
                };
                let members = if instance.is_some() {
                    &class.instance
                } else {
                    &class.statics
                };
                let Some(&method) = members.get(text(src, property)) else {
                    continue;
                };
                (method, property.start_line())
            } else {
                if classes.contains_key(name) {
                    continue;
                }
                (at, id.start_line())
            };
            calls.push((owner.start(), to, line));
        }
    }
    parsed
}

// Bind only a fresh receiver used directly in the next statement. No
// assignment, intervening call or nested scope can change its value.
fn fresh_instance(decl: Node, next: Node, src: &[u8]) -> Option<(usize, Node)> {
    if decl.ty() != b"lexical_declaration"
        || !matches!(next.ty(), b"return_statement" | b"expression_statement")
    {
        return None;
    }
    let [var] = decl.children()[..] else {
        return None;
    };
    let name = var.field(b"name").filter(|n| n.ty() == b"identifier")?;
    let init = var
        .field(b"value")
        .filter(|n| n.ty() == b"new_expression")?;
    let class = init
        .field(b"constructor")
        .filter(|n| n.ty() == b"identifier")?;
    let [call] = next.children()[..] else {
        return None;
    };
    if call.ty() != b"call_expression" {
        return None;
    }
    let object = call.field(b"function")?.field(b"object")?;
    (object.ty() == b"identifier" && object.text(src) == name.text(src))
        .then_some((call.start(), class))
}

#[derive(Default)]
struct Class {
    start: usize,
    statics: HashMap<String, usize>,
    instance: HashMap<String, usize>,
}

/// Only simple declarations in this script view qualify.
/// Unsupported instance methods block instance lookup without hiding
/// otherwise unambiguous static methods on the class itself.
fn class_members(root: Node, src: &[u8]) -> HashMap<String, Class> {
    let mut classes = HashMap::new();
    'class: for decl in root
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"class_declaration")
    {
        let (Some(name), Some(body)) = (decl.field(b"name"), decl.field(b"body")) else {
            continue;
        };
        let mut class = Class {
            start: decl.start(),
            ..Class::default()
        };
        // A constructor or custom base can return a different object.
        let mut direct = decl.child(b"class_heritage").is_none();
        for method in body.children() {
            if method.ty() == b"comment" {
                continue;
            }
            if method.ty() != b"method_definition" {
                continue 'class;
            }
            let parts = method.all_children();
            let is_static = parts.iter().any(|n| n.ty() == b"static");
            let simple = method.field(b"name").filter(|k| {
                k.ty() == b"property_identifier"
                    && !parts
                        .iter()
                        .any(|n| matches!(n.ty(), b"get" | b"set" | b"decorator"))
            });
            let Some(key) = simple else {
                if is_static {
                    continue 'class;
                }
                direct = false;
                continue;
            };
            let members = if is_static {
                &mut class.statics
            } else {
                direct &= text(src, key) != "constructor";
                &mut class.instance
            };
            if members
                .insert(text(src, key).to_owned(), method.start())
                .is_some()
            {
                if is_static {
                    continue 'class;
                }
                direct = false;
            }
        }
        if !direct {
            class.instance.clear();
        }
        if !class.statics.is_empty() || !class.instance.is_empty() {
            classes.insert(text(src, name).to_owned(), class);
        }
    }
    classes
}

// The EJS loader first resolves a relative include beside the calling
// template. Absolute roots, custom views paths and dynamic loaders are
// runtime options. Only retain the ordinary server-side helper here.
fn includes(root: Node, src: &[u8]) -> Option<Box<crate::syntax::module_sites::Sites>> {
    use crate::syntax::{
        bash_scopes::Base,
        module_sites::{Import, Sites},
    };
    let mut helper = HashMap::from([("include".to_owned(), 0)]);
    visit_bindings(root, src, true, |name, _, _| {
        helper.remove(name);
    });
    remove_reassigned(root, src, &mut helper);
    if helper.is_empty() {
        return None;
    }
    let mut sites = Sites::default();
    let mut stack = vec![(root, false)];
    while let Some((node, in_function)) = stack.pop() {
        if node.ty() == b"with_statement" {
            continue;
        }
        let deferred = in_function
            || matches!(
                node.ty(),
                b"function_declaration"
                    | b"generator_function_declaration"
                    | b"function_expression"
                    | b"generator_function"
                    | b"arrow_function"
                    | b"method_definition"
            );
        stack.extend(
            node.children()
                .into_iter()
                .rev()
                .map(|child| (child, deferred)),
        );
        if node.ty() != b"call_expression"
            || !node.field(b"function").is_some_and(|callee| {
                callee.ty() == b"identifier" && callee.text(src) == b"include"
            })
        {
            continue;
        }
        let Some(literal) = node
            .field(b"arguments")
            .and_then(|args| args.children().into_iter().find(|n| n.ty() != b"comment"))
            .filter(|arg| arg.ty() == b"string")
        else {
            continue;
        };
        let raw = text(src, literal);
        let Some(path) = raw.get(1..raw.len().saturating_sub(1)) else {
            continue;
        };
        if path.is_empty()
            || path.starts_with('/')
            || path.ends_with('/')
            || path.contains(['\\', ':', '\n', '\r'])
            || matches!(path.rsplit('/').next(), Some("." | ".."))
        {
            continue;
        }
        let spec = match std::path::Path::new(path).extension() {
            None => format!("{path}.ejs"),
            Some(ext) if ext.eq_ignore_ascii_case("ejs") => path.into(),
            _ => continue,
        };
        sites.imports.push(Import {
            spec,
            instance_path: None,
            deferred: deferred.then(|| crate::syntax::import_context::Site {
                reason: crate::syntax::import_context::Reason::Function,
                line: node.start_line(),
            }),
            filters: vec![],
            alias: String::new(),
            scope: 0..src.len(),
            base: Base::Caller,
            child_shell: false,
            runner: None,
        });
    }
    (!sites.imports.is_empty()).then(|| Box::new(sites))
}
