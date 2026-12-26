//! Parsed Go literals, type names and import bindings.
use super::*;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Imports {
    named: HashMap<String, Option<String>>,
    implicit: HashSet<String>,
}

impl Imports {
    pub(super) fn add(&mut self, alias: Option<&str>, path: &str) {
        if let Some(alias) = alias {
            self.named
                .entry(alias.into())
                .and_modify(|entry| *entry = None)
                .or_insert_with(|| Some(path.into()));
        } else {
            self.implicit.insert(path.into());
        }
    }

    pub(crate) fn matches(&self, qualifier: &str, path: &str, package: &str) -> bool {
        match self.named.get(qualifier) {
            Some(bound) => bound.as_deref() == Some(path),
            None => qualifier == package && self.implicit.contains(path),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Name {
    pub qualifier: Option<String>,
    pub name: String,
    pub local: Option<usize>,
}

impl Name {
    pub(super) fn local(name: &str, offset: usize) -> Self {
        Self {
            name: name.into(),
            qualifier: None,
            local: Some(offset),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Alias {
    pub file: String,
    pub target: Option<Name>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Site {
    pub target: Name,
    pub token: std::ops::Range<usize>,
    pub line: usize,
}

// Array lengths in types and signatures can contain literals, as in
// [len(Flags{})]byte. Stop at the body, where value parameters enter scope.
pub(super) fn header(decl: Node) -> impl Iterator<Item = (Node, usize)> {
    let mut pending = vec![(decl, decl.start())];
    std::iter::from_fn(move || {
        while let Some((node, mut owner)) = pending.pop() {
            match node.ty() {
                b"block" => continue,
                b"method_elem" | b"method_spec" => owner = node.start(),
                _ => {}
            }
            pending.extend(node.children().into_iter().rev().map(|n| (n, owner)));
            if node.ty() == b"composite_literal" {
                return Some((node, owner));
            }
        }
        None
    })
}

impl Dispatch {
    // A Go alias has no symbol of its own. Resolve its target in the file
    // where the alias is declared, which can have different import names.
    pub(super) fn literal_alias(&mut self, spec: Node, file: &str, src: &str) {
        let Some(name) = spec.field(b"name") else {
            return;
        };
        let mut scope = Scope::default();
        scope.bind_type_parameters(spec, src);
        self.literal_aliases
            .entry(src[name.start()..name.end()].into())
            .or_default()
            .push(Alias {
                file: file.into(),
                target: alias_target(spec, src, &scope),
            });
    }

    pub(super) fn header_literals(
        &mut self,
        decl: Node,
        id: &str,
        src: &str,
        by_offset: &HashMap<usize, &String>,
    ) {
        let mut scope = Scope::default();
        scope.bind_type_parameters(decl, src);
        for (literal, owner) in header(decl) {
            if let Some(site) = site(literal, src, &scope) {
                let from = by_offset.get(&owner).map_or(id, |s| s.as_str());
                self.literals.entry(from.into()).or_default().push(site);
            }
        }
    }
}

pub(super) fn site(literal: Node, src: &str, bindings: &Scope) -> Option<Site> {
    let (target, name) = type_name(literal.field(b"type")?, src, bindings)?;
    Some(Site {
        target,
        token: name.start()..name.end(),
        line: unsafe { ts_node_start_point(name).row as usize + 1 },
    })
}

pub(super) fn alias_target(spec: Node, src: &str, bindings: &Scope) -> Option<Name> {
    type_name(spec.field(b"type")?, src, bindings).map(|(name, _)| name)
}

fn type_name(mut ty: Node, src: &str, bindings: &Scope) -> Option<(Name, Node)> {
    while ty.ty() == b"parenthesized_type" {
        ty = *children(ty).first()?;
    }
    let ty = if ty.ty() == b"generic_type" {
        ty.field(b"type")?
    } else {
        ty
    };
    // []T{}, map[K]T{} and anonymous structs do not construct their
    // element or field types just because they occur inside this node.
    let (qualifier, name) = match ty.ty() {
        b"type_identifier" => (None, ty),
        b"qualified_type" => (Some(ty.field(b"package")?), ty.field(b"name")?),
        _ => return None,
    };
    let text = |n: Node| &src[n.start()..n.end()];
    let root = text(qualifier.unwrap_or(name));
    for current in bindings.frames() {
        if current.values.contains_key(root) {
            return None;
        }
        if let Some(target) = current.shadow.get(root) {
            // A local type can never be a package qualifier. A type parameter
            // has no concrete declaration to which this use can be bound.
            if qualifier.is_some() {
                return None;
            }
            return Some((target.clone()?, name));
        }
    }
    Some((
        Name {
            qualifier: qualifier.map(|n| text(n).into()),
            name: text(name).into(),
            local: None,
        },
        name,
    ))
}

// Decode a complete quoted Go token from an import or service request.
pub(crate) fn unquote(token: &str) -> Option<String> {
    let body = &token[1..token.len() - 1];
    if token.starts_with(char::from(96)) {
        return Some(body.replace('\r', ""));
    }
    let mut chars = body.chars();
    let mut text = String::new();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            text.push(ch);
            continue;
        }
        let esc = chars.next()?;
        text.push(match esc {
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            '"' | '\\' => esc,
            'x' | 'u' | 'U' | '0'..='7' => {
                let (base, count, mut value) = match esc {
                    'x' => (16, 2, 0),
                    'u' => (16, 4, 0),
                    'U' => (16, 8, 0),
                    _ => (8, 2, esc.to_digit(8)?),
                };
                for _ in 0..count {
                    value = value * base + chars.next()?.to_digit(base)?;
                }
                if count == 2 && value > 255 {
                    return None;
                }
                char::from_u32(value)?
            }
            _ => return None,
        });
    }
    Some(text)
}
