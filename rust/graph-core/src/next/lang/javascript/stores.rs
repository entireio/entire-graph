// Follow const aliases with the same lexical scope boundaries used for
// namespace calls. Initializer and use may fall in different scopes.
use super::{text, Node, Span};
use crate::model::{Symbol, VueDeclaration};
use std::collections::HashMap;

#[derive(Clone, Default)]
pub(crate) struct Access {
    pub root: String,
    pub member: String,
    pub pos: usize,
    deferred_end: Option<usize>,
    pub factory: bool,
    pub call: bool,
    refs: String,
}
fn source(n: Node, src: &[u8]) -> Option<Access> {
    let factory = n.ty() == b"call_expression";
    let root = if factory { n.field(b"function")? } else { n };
    matches!(root.ty(), b"identifier" | b"shorthand_property_identifier").then(|| Access {
        root: text(src, root).into(),
        pos: root.start(),
        factory,
        ..Default::default()
    })
}

#[derive(Default)]
pub(crate) struct Stores<'a> {
    pub factories: HashMap<String, &'a Symbol>,
    pub handled: HashMap<String, std::collections::HashSet<String>>,
    pub uses: Vec<Access>,
    deferred: Vec<usize>,
    invoked_end: Option<usize>,
    pub refs: std::collections::HashSet<String>,
    locals: HashMap<String, Vec<(Access, isize)>>,
    scopes: HashMap<String, Vec<Span>>,
}
impl<'a> Stores<'a> {
    pub(super) fn bind(&mut self, n: Node, src: &[u8], scope: Span) {
        let (Some(name), Some(mut init)) = (
            n.field(b"name"),
            n.field(b"value").and_then(|v| source(v, src)),
        ) else {
            return;
        };
        if init.factory && self.refs.contains(&init.root) {
            let Some(args) = n.field(b"value").and_then(|v| v.field(b"arguments")) else {
                return;
            };
            let args = args.children();
            if args.len() != 1 {
                return;
            }
            let Some(mut inner) = source(args[0], src) else {
                return;
            };
            inner.refs = init.root;
            init = inner
        }
        init.deferred_end = self.deferred.last().copied();
        if init.factory && !self.factories.contains_key(&init.root)
            || !init.factory && init.deferred_end.is_none() && !self.locals.contains_key(&init.root)
        {
            return;
        }
        let mut add = |local: &str, member: &str| {
            init.member = member.into();
            self.locals
                .entry(local.into())
                .or_default()
                .push((init.clone(), scope.0));
        };
        if name.ty() == b"identifier" {
            add(text(src, name), "")
        }
        if name.ty() == b"object_pattern" {
            for item in name.children() {
                if item.ty() == b"shorthand_property_identifier_pattern" {
                    add(text(src, item), text(src, item))
                } else if item.ty() == b"pair_pattern" {
                    if let (Some(k), Some(v)) = (
                        item.field(b"key")
                            .filter(|k| k.ty() == b"property_identifier"),
                        item.field(b"value").filter(|v| v.ty() == b"identifier"),
                    ) {
                        add(text(src, v), text(src, k))
                    }
                }
            }
        }
    }
    pub(super) fn visit(&mut self, n: Node, p: Node, src: &[u8]) {
        // An inner function can capture a binding initialized after its body.
        // Within that body, and in immediately invoked expressions, order still matters.
        while self.deferred.last().is_some_and(|&end| n.start() >= end) {
            self.deferred.pop();
        }
        let mut u = match n.ty() {
            b"call_expression" | b"new_expression" => {
                let mut callee = n.field(if n.ty() == b"new_expression" {
                    b"constructor"
                } else {
                    b"function"
                });
                while let Some(node) = callee.filter(|v| v.ty() == b"parenthesized_expression") {
                    callee = node.children().first().copied();
                }
                if let Some(f) = callee.filter(|f| {
                    matches!(
                        f.ty(),
                        b"arrow_function" | b"function_expression" | b"function"
                    )
                }) {
                    self.invoked_end = Some(f.end());
                }
                return;
            }
            b"function_declaration"
            | b"generator_function_declaration"
            | b"function"
            | b"function_expression"
            | b"generator_function"
            | b"arrow_function"
            | b"method_definition" => {
                if self.invoked_end.take() != Some(n.end()) {
                    self.deferred.push(n.end());
                }
                return;
            }
            b"member_expression" | b"subscript_expression" => {
                let Some(mut u) = n.field(b"object").and_then(|o| source(o, src)) else {
                    return;
                };
                if let Some(k) = n
                    .field(b"property")
                    .filter(|k| k.ty() == b"property_identifier")
                {
                    u.member = text(src, k).into()
                } else if let Some(k) = n
                    .field(b"index")
                    .filter(|k| k.ty() == b"string" && k.end() > k.start() + 2)
                {
                    u.member =
                        String::from_utf8_lossy(&src[k.start() + 1..k.end() - 1]).into_owned()
                } else {
                    return;
                }
                u
            }
            b"identifier" | b"shorthand_property_identifier" => {
                let Some(binding) = source(n, src) else {
                    return;
                };
                binding
            }
            _ => return,
        };
        let factory = self.factories.contains_key(&u.root);
        u.deferred_end = self.deferred.last().copied();
        if u.deferred_end.is_none() && !factory && !self.locals.contains_key(&u.root) {
            return;
        }
        u.call = p.ty() == b"call_expression"
            && p.field(b"function").is_some_and(|f| f.start() == n.start());
        if matches!(n.ty(), b"identifier" | b"shorthand_property_identifier") {
            match p.ty() {
                b"import_specifier"
                | b"import_clause"
                | b"pair_pattern"
                | b"formal_parameters"
                | b"required_parameter"
                | b"optional_parameter"
                | b"function_declaration"
                | b"member_expression"
                | b"subscript_expression"
                | b"catch_clause"
                | b"object_pattern"
                | b"rest_pattern" => return,
                b"variable_declarator" | b"arrow_function"
                    if p.children().first().is_some_and(|c| c.start() == n.start()) =>
                {
                    return
                }
                _ => {}
            }
            if factory && !u.call {
                return;
            }
            u.factory = factory
        }
        self.uses.push(u);
    }
    pub(super) fn scopes(&mut self, hidden: &[(&str, Span, Option<usize>)]) {
        for &(name, span, _) in hidden {
            if self.factories.contains_key(name)
                || self.locals.contains_key(name)
                || self.refs.contains(name)
            {
                self.scopes.entry(name.into()).or_default().push(span)
            }
        }
    }
    pub(crate) fn pinia(&self, name: &str) -> bool {
        matches!(
            self.factories.get(name).and_then(|s| s.vue.as_deref()),
            Some(VueDeclaration::Factory { pinia: true, .. })
        )
    }
    pub(crate) fn setup_local(&self, name: &str, range: &std::ops::Range<usize>) -> bool {
        self.locals.get(name).is_some_and(|bindings| {
            bindings
                .iter()
                .any(|(b, scope)| *scope < 0 && range.contains(&b.pos))
        })
    }
    pub(crate) fn target(
        &self,
        access: &Access,
        records: &HashMap<(&str, usize), &'a Symbol>,
    ) -> Option<&'a Symbol> {
        let mut u = access.clone();
        for _ in 0..=self.locals.len() {
            let scope = self
                .scopes
                .get(&u.root)
                .into_iter()
                .flatten()
                .filter(|b| b.contains(u.pos))
                .map(|b| b.0)
                .max();
            if self
                .scopes
                .get(&u.refs)
                .is_some_and(|scopes| scopes.iter().any(|b| b.contains(u.pos)))
            {
                return None;
            }
            if u.factory {
                if scope.is_some() {
                    return None;
                }
                let factory = *self.factories.get(&u.root)?;
                let VueDeclaration::Factory { pinia, members } = factory.vue.as_deref()? else {
                    return None;
                };
                if u.member.is_empty() {
                    return pinia.then_some(factory);
                }
                return records
                    .get(&(factory.file_path.as_str(), *members.get(&u.member)?))
                    .copied();
            }
            let mut choices = self.locals.get(&u.root)?.iter().filter(|(b, s)| {
                Some(*s) == scope
                    && (b.pos < u.pos || u.deferred_end.is_some_and(|end| b.pos >= end))
            });
            let mut next = choices.next()?.0.clone();
            if choices.next().is_some()
                || !next.member.is_empty() && !u.member.is_empty() && u.member != "value"
            {
                return None;
            }
            if next.member.is_empty() {
                next.member = u.member
            }
            if next.factory && next.member.is_empty() {
                return None;
            }
            u = next
        }
        None
    }
}
