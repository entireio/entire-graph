//! Parsed Go literals, type names and import bindings.
use super::*;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Imports {
    named: HashMap<String, Option<String>>,
    implicit: Vec<String>,
    pub(crate) dots: HashSet<String>,
}

impl Imports {
    pub(super) fn add(&mut self, alias: Option<&str>, path: String) {
        match alias {
            Some("_") => {}
            Some(".") => {
                self.dots.insert(path);
            }
            Some(name) => self.bind(name.into(), path),
            None => self.implicit.push(path),
        }
    }

    fn bind(&mut self, name: String, path: String) {
        self.named
            .entry(name)
            .and_modify(|entry| *entry = None)
            .or_insert(Some(path));
    }

    // An implicit import is named by the imported package clause. Keep
    // the existing external name only for paths outside the inventory.
    pub(crate) fn bind_packages(&mut self, packages: &HashMap<&str, Option<&str>>) {
        for path in std::mem::take(&mut self.implicit) {
            let name = match packages.get(path.as_str()) {
                Some(Some(name)) => (*name).to_owned(),
                Some(None) => continue,
                None => path
                    .trim_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches(".git")
                    .replace('-', "_"),
            };
            self.bind(name, path);
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<&String> {
        self.named.get(name)?.as_ref()
    }

    pub(crate) fn contains_key(&self, name: &str) -> bool {
        self.named.contains_key(name)
    }
}

#[derive(Debug, Clone, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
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
    // Signatures can also use aliases of unnamed types such as func(*T).
    pub ty: std::ops::Range<usize>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Site {
    pub target: Name,
    pub token: std::ops::Range<usize>,
    pub line: usize,
}

// A method inside an anonymous interface need not have a symbol. Keep
// the enclosing declaration in that case. An alias uses the file fallback.
pub(super) fn owns_header(n: Node, by_offset: &HashMap<usize, &String>) -> bool {
    match n.ty() {
        b"type_alias" => true,
        b"type_spec" | b"method_elem" | b"method_spec" => by_offset.contains_key(&n.start()),
        _ => false,
    }
}

// Array lengths in types and signatures can contain literals, as in
// [len(Flags{})]byte. Stop at the body, where value parameters enter scope.
pub(super) fn header<'a>(
    decl: Node,
    owner: usize,
    by_offset: &'a HashMap<usize, &'a String>,
) -> impl Iterator<Item = (Node, usize)> + 'a {
    let mut pending = vec![(decl, owner)];
    std::iter::from_fn(move || {
        while let Some((node, mut owner)) = pending.pop() {
            if node.ty() == b"block" {
                continue;
            }
            if owns_header(node, by_offset) {
                owner = node.start();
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
    pub(super) fn type_alias(&mut self, spec: Node, file: &str, src: &str) {
        let (Some(name), Some(ty)) = (spec.field(b"name"), spec.field(b"type")) else {
            return;
        };
        let mut scope = Scope::default();
        scope.bind_type_parameters(spec, src);
        self.aliases
            .entry(src[name.start()..name.end()].into())
            .or_default()
            .push(Alias {
                file: file.into(),
                target: alias_target(spec, src, &scope),
                ty: ty.start()..ty.end(),
            });
    }
}

pub(super) fn header_literals(
    decl: Node,
    src: &str,
    by_offset: &HashMap<usize, &String>,
    record: &mut impl FnMut(usize, Site),
) {
    let mut scope = Scope::default();
    scope.bind_type_parameters(decl, src);
    for (literal, owner) in header(decl, decl.start(), by_offset) {
        if let Some(site) = site(literal, src, &scope) {
            record(owner, site);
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

// A recovered import may be missing a delimiter. Strip matching quotes
// before decoding so a truncated UTF-8 token never needs a byte slice.
pub(crate) fn unquote(token: &str) -> Option<String> {
    if let Some(raw) = token.strip_prefix('`') {
        return Some(raw.strip_suffix('`')?.replace('\r', ""));
    }
    let body = token.strip_prefix('"')?.strip_suffix('"')?;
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

#[test]
fn incomplete_go_strings_are_not_import_paths() {
    for token in ["\"", "\"é", "`桜", "\"path`", "`path\"", "", "x"] {
        assert_eq!(unquote(token), None, "{token:?}");
    }
    assert_eq!(unquote("\"é\"").as_deref(), Some("é"));
    assert_eq!(unquote("`桜`").as_deref(), Some("桜"));
}
