//! Calls and visible bindings from the C++ tree and Objective-C blocks.
//! All offsets refer to the original .mm file, including sites nested in sends.
use super::*;
use std::ops::Range;

struct Binding<'a> {
    name: String,
    ty: Option<&'a str>,
    visible: Range<usize>,
    global: bool,
}

/// A conservative equality check for pairing a declaration with a
/// definition. Parameter names and default values can differ. A complex
/// declarator we cannot compare does not license a match by spelling.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Parameters {
    types: Vec<String>,
    qualifiers: Vec<String>,
}

fn parameters(mut d: Node, src: &[u8]) -> Option<Parameters> {
    while d.ty() != b"function_declarator" {
        d = d.field(b"declarator")?;
    }
    let list = d.field(b"parameters")?;
    if list.has_error() {
        return None;
    }
    let mut types = Vec::new();
    for p in list.all_children() {
        match p.ty() {
            b"(" | b")" | b"comment" | b"," => continue,
            b"parameter_declaration" | b"optional_parameter_declaration" => {}
            _ => return None,
        }
        let mut parts = vec![text(p.field(b"type")?, src)];
        parts.extend(
            p.children()
                .into_iter()
                .filter(|n| n.ty() == b"type_qualifier")
                .map(|n| text(n, src)),
        );
        let mut declarator = p.field(b"declarator");
        while let Some(n) = declarator {
            match n.ty() {
                b"identifier" => break,
                b"pointer_declarator"
                | b"abstract_pointer_declarator"
                | b"reference_declarator"
                | b"abstract_reference_declarator" => {}
                _ => return None,
            }
            parts.extend(
                n.all_children()
                    .into_iter()
                    .filter(|t| matches!(t.ty(), b"*" | b"&" | b"&&" | b"type_qualifier"))
                    .map(|t| text(t, src)),
            );
            declarator = n.field(b"declarator").or_else(|| {
                n.children()
                    .into_iter()
                    .find(|c| c.ty().ends_with(b"declarator"))
            });
        }
        if parts != ["void"] {
            types.push(parts.join(" "));
        }
    }
    let qualifiers = d
        .children()
        .into_iter()
        .filter(|n| matches!(n.ty(), b"type_qualifier" | b"ref_qualifier"))
        .map(|n| text(n, src).into())
        .collect();
    Some(Parameters { types, qualifiers })
}

fn bindings<'a>(n: Node, end: usize, global: bool, src: &'a [u8], out: &mut Vec<Binding<'a>>) {
    let ty = n
        .field(b"type")
        .filter(|c| {
            !c.has_error() && matches!(c.ty(), b"type_identifier" | b"qualified_identifier")
        })
        .map(|c| text(c, src));
    for d in declarators(n) {
        // The inner declarator distinguishes a callback variable (which
        // shadows a free function) from a prototype for that function.
        if let Some((name, false)) = binding(d, src, false) {
            let name_end = d.field(b"declarator").unwrap_or(d).end();
            out.push(Binding {
                name,
                ty,
                visible: name_end..end,
                global,
            });
        }
    }
}

fn call(
    n: Node,
    src: &[u8],
    values: &[Binding<'_>],
    facts: &Facts,
    scope: &str,
    initializer: bool,
) -> Option<Call> {
    let callee = n.field(b"function")?;
    if n.has_error() {
        return None;
    }
    let visible = |name: &str| {
        values
            .iter()
            .rev()
            .find(|v| v.name == name && v.visible.contains(&n.start()))
    };
    let (token, owner) = match callee.ty() {
        b"identifier" => {
            let name = text(callee, src);
            if visible(name).is_some() || facts.objc.binding(name, n.start()).is_some() {
                return None;
            }
            (callee, None)
        }
        b"qualified_identifier" => {
            // Each scope operator introduces another qualified node. The
            // final identifier alone supplies the name and measured site.
            let mut name = callee;
            let mut owners = Vec::new();
            while name.ty() == b"qualified_identifier" {
                let owner = name.field(b"scope")?;
                owners.push(text(owner, src));
                name = name.field(b"name")?;
            }
            (name, Some(owners.join("::")))
        }
        b"field_expression" => {
            let receiver = callee.field(b"argument")?;
            let ty = match receiver.ty() {
                b"this" if !scope.is_empty() => scope,
                b"identifier" => {
                    let name = text(receiver, src);
                    // The two trees share a lexical scope. A C++ local
                    // shadows a method parameter, which in turn shadows
                    // an instance variable or a file-level C++ object.
                    let native = visible(name);
                    let objc = facts.objc.binding(name, n.start());
                    if let Some(local) = native.filter(|v| !v.global) {
                        local.ty?
                    } else if let Some((class, true)) = objc {
                        class?
                    } else {
                        let field = facts
                            .objc
                            .method(n.start())
                            .filter(|(_, class_side)| !class_side)
                            .and_then(|(class, _)| facts.ivars.get(class)?.get(name));
                        field
                            .map(String::as_str)
                            .or_else(|| native?.ty)
                            .or_else(|| objc?.0)?
                    }
                }
                _ => return None,
            };
            (callee.field(b"field")?, Some(ty.to_owned()))
        }
        _ => return None,
    };
    if !matches!(token.ty(), b"identifier" | b"field_identifier") {
        return None;
    }
    Some(Call {
        at: token.start(),
        name: text(token, src).into(),
        owner,
        initializer,
    })
}

pub(super) fn native_calls(
    root: Node,
    src: &[u8],
    blocks: &HashMap<usize, Node>,
    facts: &mut Facts,
) {
    let source = String::from_utf8_lossy(src);
    let mut values: Vec<Binding<'_>> = Vec::new();
    let mut stack = vec![(root, root.end(), std::rc::Rc::<str>::from(""), false, true)];
    while let Some((n, mut end, mut scope, mut initializer, mut global)) = stack.pop() {
        while values.last().is_some_and(|v| v.visible.end <= n.start()) {
            values.pop();
        }
        let n = if n.ty() == b"number_literal" {
            blocks.get(&n.start()).copied().unwrap_or(n)
        } else {
            n
        };
        match n.ty() {
            b"namespace_definition" | b"class_specifier" | b"struct_specifier" => {
                end = n.end();
                global = false; // An unnamed namespace has internal linkage too.
                if let Some(name) = n.field(b"name") {
                    let name = text(name, src);
                    scope = if scope.is_empty() {
                        name.into()
                    } else {
                        format!("{scope}::{name}").into()
                    };
                }
            }
            b"function_definition" => {
                end = n.end();
                if let Some(key) = n.field(b"declarator").and_then(|d| parameters(d, src)) {
                    facts.parameters.insert(n.start(), key);
                }
                if let Some(qualified) = linkage::definition(n, src) {
                    if let Some((owner, _)) = qualified.rsplit_once("::") {
                        scope = owner.into();
                    }
                }
                if !scope.is_empty() {
                    facts.scopes.insert(n.start(), scope.to_string());
                } else if global && !internal_linkage(n, src) {
                    facts.exported.insert(n.start());
                }
                global = false;
                if facts.objc.sends_in(n.start()..end).next().is_some() {
                    facts.objc.function_parameters(n, &source);
                }
            }
            b"compound_statement"
            | b"block_literal"
            | b"for_statement"
            | b"for_range_loop"
            | b"catch_clause"
            | b"if_statement"
            | b"lambda_expression" => {
                global = false;
                end = n.end()
            }
            b"declaration" | b"parameter_declaration" => {
                if n.ty() == b"declaration" && global && !internal_linkage(n, src) {
                    for d in declarators(n) {
                        if let Some((name, true)) = binding(d, src, false) {
                            let key = parameters(d, src);
                            facts
                                .prototypes
                                .entry(name)
                                .and_modify(|old| {
                                    if *old != key {
                                        *old = None;
                                    }
                                })
                                .or_insert(key);
                        }
                    }
                }
                bindings(n, end, global, src, &mut values);
                // Parameters inside a prototype are local to that declaration.
                end = n.end();
            }
            b"field_declaration" => {
                end = n.end();
                facts.scopes.insert(n.start(), scope.to_string());
                if let [decl] = declarators(n).as_slice() {
                    if let Some(key) = parameters(*decl, src) {
                        facts.parameters.insert(n.start(), key);
                    }
                }
            }
            b"init_declarator" => initializer = true,
            b"call_expression" => {
                if let Some(c) = call(n, src, &values, facts, &scope, initializer) {
                    facts.calls.push(c);
                }
            }
            _ => {}
        }
        stack.extend(
            n.children()
                .into_iter()
                .rev()
                .map(|c| (c, end, scope.clone(), initializer, global)),
        );
    }
    facts.calls.sort_by_key(|c| c.at);
}

fn internal_linkage(n: Node, src: &[u8]) -> bool {
    n.children()
        .iter()
        .any(|c| c.ty() == b"storage_class_specifier" && c.text(src) == b"static")
}
