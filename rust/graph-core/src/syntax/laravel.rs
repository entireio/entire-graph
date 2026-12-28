//! Static Laravel registrations. Only the outer call of a fluent chain owns
//! its arguments. In particular a group body must never be visited a second
//! time as a list of top-level registrations.
use super::namespaces::Section;
use super::Node;

#[derive(Debug, Default)]
pub(crate) struct Facts {
    pub routes: Vec<Route>,
    pub includes: Vec<(Group, Loader)>,
    pub unresolved: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Group {
    pub prefix: String,
    pub controller: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Route {
    pub group: Group,
    pub path: String,
    pub action: String,
    pub controller: Option<String>,
    pub kind: &'static str,
    pub verbs: String,
}

#[derive(Debug)]
pub(crate) enum Loader {
    Relative(String),
    Base(String),
    Literal(String),
    Unknown(Option<String>),
}

fn children(node: Node) -> Vec<Node> {
    node.children()
        .into_iter()
        .filter(|n| n.ty() != b"comment")
        .collect()
}

fn args(node: Node) -> Option<Vec<Node>> {
    children(node.field(b"arguments")?)
        .into_iter()
        .map(|arg| match children(arg).as_slice() {
            [value] if arg.ty() == b"argument" => Some(*value),
            _ => None,
        })
        .collect()
}

fn text(n: Node, src: &[u8]) -> &str {
    std::str::from_utf8(n.text(src)).unwrap_or_default()
}

fn literal(n: Node, src: &[u8]) -> Option<String> {
    if !matches!(n.ty(), b"string" | b"encapsed_string") || n.has_error() {
        return None;
    }
    let raw = text(n, src);
    let body = raw.get(1..raw.len().checked_sub(1)?)?;
    if raw.starts_with('"') && body.contains('$') {
        return None;
    }
    Some(body.replace(r"\\", r"\"))
}

fn strings(array: Node, src: &[u8]) -> Option<Vec<String>> {
    if array.ty() != b"array_creation_expression" {
        return None;
    }
    children(array)
        .into_iter()
        .map(|element| match children(element).as_slice() {
            [item] => literal(*item, src),
            _ => None,
        })
        .collect()
}

impl Section {
    fn class(&self, n: Node, src: &[u8]) -> Option<String> {
        if n.ty() != b"class_constant_access_expression" {
            return None;
        }
        let parts = children(n);
        let [owner, constant] = parts.as_slice() else {
            return None;
        };
        if !text(*constant, src).eq_ignore_ascii_case("class")
            || !matches!(owner.ty(), b"name" | b"qualified_name")
        {
            return None;
        }
        let name = text(*owner, src);
        if let Some(full) = name.strip_prefix('\\') {
            return Some(full.to_owned());
        }
        let (first, rest) = name.split_once('\\').unwrap_or((name, ""));
        let qualify = |prefix: &str, local: &str| {
            if local.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix}\\{local}")
            }
        };
        Some(
            if let Some(full) = self
                .imports
                .iter()
                .find(|i| i.binds(n.start(), "type", first))
            {
                qualify(full.name.trim_start_matches('\\'), rest)
            } else if self.name.is_empty() {
                name.to_owned()
            } else {
                qualify(&self.name, name)
            },
        )
    }
}

fn loader(n: Node, src: &[u8]) -> Loader {
    if let Some(path) = literal(n, src) {
        return Loader::Literal(path);
    }
    if n.ty() == b"function_call_expression" {
        if let Some([arg]) = args(n).as_deref() {
            if let Some(path) = literal(*arg, src) {
                if n.field(b"function").is_some_and(|f| {
                    text(f, src)
                        .trim_start_matches('\\')
                        .eq_ignore_ascii_case("base_path")
                }) {
                    return Loader::Base(path);
                }
                // A literal suffix can exclude a false root, but does not
                // establish where a user-defined loader mounts that file.
                return Loader::Unknown(Some(path));
            }
        }
    }
    if n.ty() == b"binary_expression" && n.field(b"operator").is_some_and(|op| op.text(src) == b".")
    {
        if let Some(path) = n.field(b"right").and_then(|v| literal(v, src)) {
            if n.field(b"left")
                .is_some_and(|l| l.text(src).eq_ignore_ascii_case(b"__DIR__"))
                && path.starts_with('/')
            {
                return Loader::Relative(path);
            }
            return Loader::Unknown(Some(path));
        }
    }
    Loader::Unknown(None)
}

fn chain(mut node: Node, src: &[u8]) -> Option<Vec<(String, Node)>> {
    let mut calls = Vec::new();
    loop {
        let name = node.field(b"name")?;
        if name.ty() != b"name" {
            return None;
        }
        calls.push((text(name, src).to_ascii_lowercase(), node));
        match node.ty() {
            b"member_call_expression" => node = node.field(b"object")?,
            b"scoped_call_expression" => {
                let owner = text(node.field(b"scope")?, src).trim_start_matches('\\');
                if !owner.eq_ignore_ascii_case("Route")
                    && !owner.eq_ignore_ascii_case(r"Illuminate\Support\Facades\Route")
                {
                    return None;
                }
                calls.reverse();
                return Some(calls);
            }
            _ => return None,
        }
    }
}

pub(super) fn collect(root: Node, src: &[u8], sections: &[Section]) -> Option<Box<Facts>> {
    if !src.windows(5).any(|w| w.eq_ignore_ascii_case(b"route")) {
        return None;
    }
    let mut facts = Facts::default();
    let mut pending = vec![(root, Group::default())];
    while let Some((node, group)) = pending.pop() {
        match node.ty() {
            b"member_call_expression" | b"scoped_call_expression" => {
                if let Some(calls) = chain(node, src) {
                    let names = sections
                        .iter()
                        .rev()
                        .find(|s| s.span.contains(&node.start()))?;
                    if let Some(body) = facts.registration(&calls, group, names, src) {
                        pending.push(body);
                    }
                    continue;
                }
                // A receiver is part of this chain, not a separate declaration.
                if let Some(arguments) = node.field(b"arguments") {
                    pending.push((arguments, group));
                }
                continue;
            }
            _ => {}
        }
        pending.extend(
            node.children()
                .into_iter()
                .rev()
                .map(|n| (n, group.clone())),
        );
    }
    (!facts.routes.is_empty() || !facts.includes.is_empty() || facts.unresolved)
        .then(|| Box::new(facts))
}

impl Facts {
    fn registration(
        &mut self,
        calls: &[(String, Node)],
        mut group: Group,
        names: &Section,
        src: &[u8],
    ) -> Option<(Node, Group)> {
        let mut known = true;
        for (i, (method, call)) in calls.iter().enumerate() {
            if matches!(
                method.as_str(),
                "middleware" | "name" | "withoutmiddleware" | "where"
            ) {
                continue;
            }
            let values = args(*call)?;
            let first = *values.first()?;
            match method.as_str() {
                "prefix" => {
                    if let Some(value) = literal(first, src) {
                        group.add_prefix(&value);
                    } else {
                        known = false;
                    }
                }
                "controller" => {
                    group.controller = names.class(first, src);
                    known &= group.controller.is_some();
                }
                "group" => {
                    let body = match values.as_slice() {
                        [body] => *body,
                        [options, body] => {
                            known &= group.options(*options, names, src).is_some();
                            *body
                        }
                        _ => return None,
                    };
                    if body.ty() == b"anonymous_function_creation_expression" {
                        if !known {
                            self.unresolved = true;
                            return None;
                        }
                        return Some((body.field(b"body")?, group));
                    }
                    let mut target = loader(body, src);
                    if !known {
                        target = Loader::Unknown(match target {
                            Loader::Relative(path) | Loader::Base(path) | Loader::Literal(path) => {
                                Some(path)
                            }
                            Loader::Unknown(path) => path,
                        });
                    }
                    self.includes.push((group, target));
                    return None;
                }
                "resource" | "apiresource" if known => {
                    self.resource(
                        group,
                        literal(first, src)?,
                        names.class(*values.get(1)?, src)?,
                        method == "apiresource",
                        &calls[i + 1..],
                        src,
                    )?;
                    return None;
                }
                "get" | "post" | "put" | "patch" | "delete" | "options" | "any" | "match"
                    if known =>
                {
                    let (verbs, params) = if method == "match" {
                        let verbs = strings(first, src)?;
                        if verbs.is_empty() || verbs.iter().any(|verb| verb.is_empty()) {
                            return None;
                        }
                        (verbs.join("|").to_ascii_uppercase(), &values[1..])
                    } else {
                        (String::new(), values.as_slice())
                    };
                    let [path, handler] = params else { return None };
                    let path = literal(*path, src)?;
                    let (controller, action, kind) = if handler.ty() == b"array_creation_expression"
                    {
                        let elements = children(*handler);
                        let [class, action] = elements.as_slice() else {
                            return None;
                        };
                        let (classes, actions) = (children(*class), children(*action));
                        let ([class], [action]) = (classes.as_slice(), actions.as_slice()) else {
                            return None;
                        };
                        (
                            Some(names.class(*class, src)?),
                            literal(*action, src)?,
                            "laravel_route_controller_array",
                        )
                    } else if let Some(owner) = names.class(*handler, src) {
                        (Some(owner), "__invoke".into(), "laravel_route_invokable")
                    } else {
                        let value = literal(*handler, src)?;
                        if let Some((owner, action)) = value.split_once('@') {
                            (
                                Some(owner.to_owned()),
                                action.to_owned(),
                                "laravel_route_controller_string",
                            )
                        } else {
                            (None, value, "laravel_route_controller_group")
                        }
                    };
                    self.routes.push(Route {
                        group,
                        path,
                        controller,
                        action,
                        kind,
                        verbs,
                    });
                    return None;
                }
                _ => return None,
            }
        }
        None
    }

    fn resource(
        &mut self,
        group: Group,
        path: String,
        controller: String,
        api: bool,
        tail: &[(String, Node)],
        src: &[u8],
    ) -> Option<()> {
        let mut only = None;
        let mut except = Vec::new();
        for (method, call) in tail {
            if matches!(method.as_str(), "only" | "except") {
                let actions = strings(*args(*call)?.first()?, src)?;
                if method == "only" {
                    only = Some(actions);
                } else {
                    except = actions;
                }
            }
        }
        let name = path.rsplit('/').next()?;
        // Conventional resource parameters are singular, with dashes
        // replaced by underscores. Do not apply inflection to the prefix.
        let param = if let Some(stem) = name.strip_suffix("ies") {
            format!("{stem}y")
        } else {
            name.strip_suffix('s').unwrap_or(name).to_owned()
        }
        .replace('-', "_");
        let item = format!("{path}/{{{param}}}");
        for (action, verbs, uri) in [
            ("index", "GET", path.clone()),
            ("create", "GET", format!("{path}/create")),
            ("store", "POST", path),
            ("show", "GET", item.clone()),
            ("edit", "GET", format!("{item}/edit")),
            ("update", "PUT|PATCH", item.clone()),
            ("destroy", "DELETE", item),
        ] {
            if (api && matches!(action, "create" | "edit"))
                || only
                    .as_ref()
                    .is_some_and(|a| !a.iter().any(|s| s == action))
                || except.iter().any(|s| s == action)
            {
                continue;
            }
            self.routes.push(Route {
                group: group.clone(),
                path: uri,
                action: action.into(),
                controller: Some(controller.clone()),
                kind: "laravel_resource",
                verbs: verbs.into(),
            });
        }
        Some(())
    }
}

impl Group {
    fn add_prefix(&mut self, value: &str) {
        if !self.prefix.is_empty() {
            self.prefix.push('/');
        }
        self.prefix.push_str(value.trim_matches('/'));
    }

    fn options(&mut self, node: Node, names: &Section, src: &[u8]) -> Option<()> {
        if node.ty() != b"array_creation_expression" {
            return None;
        }
        for element in children(node) {
            let pair = children(element);
            let [key, value] = pair.as_slice() else {
                return None;
            };
            match literal(*key, src)?.as_str() {
                "prefix" => self.add_prefix(&literal(*value, src)?),
                "controller" => self.controller = Some(names.class(*value, src)?),
                _ => {}
            }
        }
        Some(())
    }
}
