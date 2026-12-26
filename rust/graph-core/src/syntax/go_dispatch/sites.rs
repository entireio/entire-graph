//! Measured-only facts from the declaration tree. Keep no syntax nodes or
//! source copies. Signature and hierarchy resolution run in different passes.
use super::*;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub qualifiers: Vec<u32>,
    pub fields: HashMap<u32, (String, &'static str)>,
    pub types: HashMap<u32, Vec<TypeToken>>,
}

use crate::syntax::call_sites::TypeToken;

impl Facts {
    pub(super) fn declaration(&mut self, decl: Node) {
        match decl.ty() {
            b"function_declaration" | b"method_declaration" | b"method_elem" | b"method_spec" => {
                for (field, kind) in [
                    (b"receiver".as_slice(), "USES_TYPE"),
                    (b"parameters", "PARAM_TYPE"),
                    (b"result", "RETURNS_TYPE"),
                ] {
                    if let Some(node) = decl.field(field) {
                        self.types_in(decl, node, kind);
                    }
                }
            }
            b"type_declaration" => {
                for spec in decl
                    .children()
                    .into_iter()
                    .filter(|n| n.ty() == b"type_spec")
                {
                    let Some(ty) = spec.field(b"type") else {
                        continue;
                    };
                    match ty.ty() {
                        b"struct_type" => {
                            for field in ty.children().into_iter().flat_map(Node::children) {
                                if field.field(b"name").is_none() {
                                    if let Some(t) = field.field(b"type") {
                                        self.types_in(spec, t, "embedded");
                                    }
                                }
                            }
                        }
                        b"interface_type" => {
                            for req in children(ty) {
                                if req.ty() == b"type_elem" {
                                    if let [elem] = children(req).as_slice() {
                                        self.types_in(spec, *elem, "embedded");
                                    }
                                } else {
                                    self.declaration(req);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn types_in(&mut self, owner: Node, node: Node, kind: &'static str) {
        let mut stack = vec![node];
        while let Some(current) = stack.pop() {
            let (token, qualifier) = match current.ty() {
                b"type_identifier" => (current, None),
                b"qualified_type" => {
                    let (Some(pkg), Some(name)) =
                        (current.field(b"package"), current.field(b"name"))
                    else {
                        continue;
                    };
                    (name, Some((pkg.start() as u32, pkg.end() as u32)))
                }
                // Generic arguments do not denote additional embedded bases.
                b"generic_type" if kind == "embedded" => {
                    stack.extend(current.field(b"type"));
                    continue;
                }
                _ => {
                    stack.extend(current.children().into_iter().rev());
                    continue;
                }
            };

            self.types
                .entry(owner.start() as u32)
                .or_default()
                .push(TypeToken::new(token, kind, qualifier));
        }
    }

    pub(super) fn field(&mut self, sel: Node, scope: &Scope, src: &str) {
        let (Some(base), Some(member)) = (sel.field(b"operand"), sel.field(b"field")) else {
            return;
        };
        if base.ty() != b"identifier" {
            return;
        }
        let Some(receiver) = scope.get(&src[base.start()..base.end()]) else {
            return;
        };
        if receiver.root.is_empty()
            || receiver.factory
            || receiver.global
            || !receiver.steps.is_empty()
        {
            return;
        }
        let Some(mut parent) = sel.parent() else {
            return;
        };
        if parent.ty() == b"expression_list" {
            let Some(outer) = parent.parent() else { return };
            parent = outer;
        }
        let contains = |field| {
            parent
                .field(field)
                .is_some_and(|n| n.start() <= sel.start() && sel.end() <= n.end())
        };
        let kind = match parent.ty() {
            b"call_expression" if contains(b"function") => return,
            b"assignment_statement" if contains(b"left") => "WRITES_FIELD",
            b"inc_statement" | b"dec_statement" => "WRITES_FIELD",
            b"unary_expression" if src[parent.start()..sel.start()].trim() == "&" => "ACCESSES",
            _ => "READS_FIELD",
        };
        self.fields
            .insert(member.start() as u32, (receiver.root.clone(), kind));
    }
}
