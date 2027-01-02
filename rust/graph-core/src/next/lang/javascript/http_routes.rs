//! Frontend HTTP calls and backend route registrations, read from the parse
//! tree of a JavaScript or TypeScript file. A call is `fetch(url[, init])`
//! or `axios.<verb>(url, ...)`; its method is the verb, the init object's
//! literal `method`, or GET when neither states one. A route is
//! `<app>.<verb>("/path", ..., handler)` where `<app>` is a file-level
//! `const` initialised by `express()` and `handler` is a plain name. Only
//! literal text counts: an init object whose method is not a string, or
//! that spreads another object, has no known method and is skipped.
use super::*;
use std::collections::HashMap;

// Source literals may contain credentials or unrelated configuration. Store
// only validated byte ranges in private facts. The exact source is available
// throughout linking, including on a warm extraction hit.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Literal(usize, usize);

#[cfg(test)]
impl From<&str> for Literal {
    fn from(value: &str) -> Self {
        let at = Self::SOURCE.find(value).unwrap();
        Self(at, at + value.len())
    }
}
impl Literal {
    #[cfg(test)]
    pub(crate) const SOURCE: &str = "/api https://h/api /b /users/ ?x=1 /u/x //h/u";

    fn new(src: &[u8], start: usize, end: usize) -> Option<Self> {
        let span = Self(start, end);
        span.read(src)?;
        Some(span)
    }

    pub(crate) fn read(self, src: &[u8]) -> Option<&str> {
        std::str::from_utf8(src.get(self.0..self.1)?).ok()
    }
}

/// One piece of a URL expression, in order.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Part {
    Text(Literal),
    /// A bare name: a constant when it binds to one, else one value.
    Name(String),
    /// Any other interpolated expression: one value.
    Value,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Call {
    pub(crate) start: usize,
    pub(crate) method: String,
    pub(crate) url: Vec<Part>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Route {
    pub(crate) method: String,
    pub(crate) path: Literal,
    pub(crate) handler: String,
    // The app the route is registered on.
    receiver: String,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Facts {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) calls: Vec<Call>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) routes: Vec<Route>,
    /// File-level `const NAME = "literal"`, with whether it is exported.
    #[serde(skip_serializing_if = "HashMap::is_empty", serialize_with = "ordered")]
    pub(crate) constants: HashMap<String, (Literal, bool)>,
    /// Local name to (module specifier, imported name) of a named import.
    #[serde(skip_serializing_if = "HashMap::is_empty", serialize_with = "ordered")]
    pub(crate) imports: HashMap<String, (Literal, String)>,
    /// How many times each name is declared anywhere in the file.
    #[serde(skip_serializing_if = "HashMap::is_empty", serialize_with = "ordered")]
    pub(crate) declared: HashMap<String, usize>,
}

// Only the file-local syntax is cacheable. Even a file with no calls or
// routes may contribute names and imports. Never cache the workspace join.
fn ordered<S: serde::Serializer, T: serde::Serialize>(
    map: &HashMap<String, T>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_unstable_by_key(|(key, _)| *key);
    serializer.collect_map(entries)
}

const HTTP: crate::next::Guard = crate::next::Guard(b"http-projection-v1");

pub(crate) fn cached(file: &File) -> Option<Box<serde_json::value::RawValue>> {
    let crate::next::Projection::Http(facts) = file.projection()? else {
        return None;
    };
    // A custom fetch method or quoted import name can carry arbitrary
    // literal text too. Decline just this optional projection in that case.
    if facts
        .calls
        .iter()
        .any(|c| !VERBS.iter().any(|v| v.eq_ignore_ascii_case(&c.method)))
        || facts
            .imports
            .values()
            .any(|(_, name)| name.starts_with(['\'', '"']))
    {
        return None;
    }
    HTTP.pack(file, facts.as_ref())
}

pub(crate) fn restore(file: &mut File, raw: &serde_json::value::RawValue) {
    if !matches!(file.language.as_str(), "JavaScript" | "TypeScript")
        || !crate::next::registered(&file.language)
    {
        return;
    }
    let Some(facts) = HTTP.unpack::<Facts>(file, raw) else {
        return;
    };
    let valid = |span: Literal| span.read(&file.content).is_some();
    if facts.calls.iter().all(|c| {
        c.start < file.content.len()
            && c.url.iter().all(|p| match p {
                Part::Text(span) => valid(*span),
                _ => true,
            })
    }) && facts.routes.iter().all(|r| valid(r.path))
        && facts.constants.values().all(|(span, _)| valid(*span))
        && facts.imports.values().all(|(span, _)| valid(*span))
    {
        file.project(crate::next::Projection::Http(facts.into()));
    }
}

const VERBS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

fn utf8(n: Node, src: &[u8]) -> Option<String> {
    std::str::from_utf8(n.text(src)).ok().map(str::to_owned)
}

/// The text of a plain string literal without escapes.
fn string(n: Node, src: &[u8]) -> Option<Literal> {
    if n.ty() != b"string" || n.children().iter().any(|c| c.ty() == b"escape_sequence") {
        return None;
    }
    std::str::from_utf8(n.text(src)).ok()?;
    Literal::new(src, n.start() + 1, n.end().checked_sub(1)?)
}

/// The parts of a URL expression: a string, a template, or a `+` chain of
/// them and names. None for anything else.
fn parts(n: Node, src: &[u8], out: &mut Vec<Part>) -> Option<()> {
    match n.ty() {
        b"string" => out.push(Part::Text(string(n, src)?)),
        b"template_string" => {
            let mut at = n.start() + 1;
            for c in n.children() {
                if c.ty() == b"escape_sequence" {
                    return None;
                }
                if c.ty() != b"template_substitution" {
                    continue;
                }
                out.push(Part::Text(Literal::new(src, at, c.start())?));
                let inner = c.children();
                out.push(match inner.as_slice() {
                    [e] if e.ty() == b"identifier" => Part::Name(utf8(*e, src)?),
                    _ => Part::Value,
                });
                at = c.end();
            }
            out.push(Part::Text(Literal::new(src, at, n.end().checked_sub(1)?)?));
        }
        b"identifier" => out.push(Part::Name(utf8(n, src)?)),
        b"binary_expression" => {
            let op = n.field(b"operator")?;
            if op.text(src) != b"+" {
                return None;
            }
            parts(n.field(b"left")?, src, out)?;
            parts(n.field(b"right")?, src, out)?;
        }
        b"parenthesized_expression" => match n.children().as_slice() {
            [e] => parts(*e, src, out)?,
            _ => return None,
        },
        _ => return None,
    }
    Some(())
}

/// Whether `n` is an object literal written in place whose keys are all
/// plain names (no quoted, computed or spread key, no getter or method) and
/// none of them is in `forbidden`.
fn plain_object(n: Node, src: &[u8], forbidden: &[&str]) -> bool {
    n.ty() == b"object"
        && n.children().into_iter().all(|c| {
            let key = match c.ty() {
                b"comment" => return true,
                b"pair" => c.field(b"key").filter(|k| k.ty() == b"property_identifier"),
                b"shorthand_property_identifier" => Some(c),
                _ => None,
            };
            key.and_then(|k| utf8(k, src))
                .is_some_and(|k| !forbidden.contains(&k.as_str()))
        })
}

/// The method an init object states: GET without one, None when it is not
/// a literal object with plain keys or the method is not literal text.
fn init_method(n: Node, src: &[u8]) -> Option<String> {
    if !plain_object(n, src, &[]) {
        return None;
    }
    let mut method = "GET".to_owned();
    for c in n.children() {
        match c.ty() {
            b"pair" => {
                let key = c.field(b"key")?;
                let name = match key.ty() {
                    b"property_identifier" => utf8(key, src)?,
                    b"string" => string(key, src)?.read(src)?.to_owned(),
                    _ => return None,
                };
                if name == "method" {
                    method = string(c.field(b"value")?, src)?
                        .read(src)?
                        .to_ascii_uppercase();
                }
            }
            b"comment" => {}
            b"shorthand_property_identifier" => {
                if c.text(src) == b"method" {
                    return None;
                }
            }
            b"spread_element" => return None,
            // A getter, a method or a computed key named `method` is not a
            // literal property: the method is unknown.
            b"method_definition" => {
                if c.field(b"name")
                    .is_none_or(|k| k.ty() != b"property_identifier" || k.text(src) == b"method")
                {
                    return None;
                }
            }
            _ => {}
        }
    }
    Some(method)
}

fn arguments(n: Node) -> Vec<Node> {
    n.field(b"arguments")
        .map(|a| {
            a.children()
                .into_iter()
                .filter(|c| c.ty() != b"comment")
                .collect()
        })
        .unwrap_or_default()
}

fn call(n: Node, src: &[u8], apps: &[String]) -> (Option<Call>, Option<Route>) {
    let Some(function) = n.field(b"function") else {
        return (None, None);
    };
    let args = arguments(n);
    // A spread among the arguments may hold any URL, init or config.
    if args.iter().any(|a| a.ty() == b"spread_element") {
        return (None, None);
    }
    let mut url = Vec::new();
    if function.ty() == b"identifier" && function.text(src) == b"fetch" {
        let method = match args.as_slice() {
            [_] => Some("GET".to_owned()),
            [_, init] => init_method(*init, src),
            _ => None,
        };
        if let (Some(method), Some(())) =
            (method, args.first().and_then(|a| parts(*a, src, &mut url)))
        {
            return (
                Some(Call {
                    start: n.start(),
                    method,
                    url,
                }),
                None,
            );
        }
        return (None, None);
    }
    if function.ty() != b"member_expression" {
        return (None, None);
    }
    let (Some(object), Some(property)) = (function.field(b"object"), function.field(b"property"))
    else {
        return (None, None);
    };
    let Some(verb) = std::str::from_utf8(property.text(src))
        .ok()
        .filter(|v| VERBS.contains(v))
    else {
        return (None, None);
    };
    if object.ty() != b"identifier" {
        return (None, None);
    }
    let receiver = object.text(src);
    if receiver == b"axios" {
        // The config is the second argument of get and delete, the third of
        // post, put and patch, whose second is the body and may be anything.
        // A config must be an object literal written in place with plain
        // keys, none of which redirects the request; an argument past it
        // gives no edge.
        let config = if matches!(verb, "post" | "put" | "patch") {
            2
        } else {
            1
        };
        if args.len() <= config + 1
            && args.get(config).is_none_or(|a| {
                plain_object(*a, src, &["baseURL", "url", "params", "transformRequest"])
            })
            && args
                .first()
                .and_then(|a| parts(*a, src, &mut url))
                .is_some()
        {
            let method = verb.to_ascii_uppercase();
            return (
                Some(Call {
                    start: n.start(),
                    method,
                    url,
                }),
                None,
            );
        }
        return (None, None);
    }
    if !apps.iter().any(|a| a.as_bytes() == receiver) {
        return (None, None);
    }
    let route = match args.as_slice() {
        [path, .., handler] if handler.ty() == b"identifier" => string(*path, src)
            .filter(|p| p.read(src).is_some_and(|path| path.starts_with('/')))
            .zip(utf8(*handler, src))
            .map(|(path, handler)| Route {
                method: verb.to_ascii_uppercase(),
                path,
                handler,
                receiver: String::from_utf8_lossy(receiver).into_owned(),
            }),
        _ => None,
    };
    (None, route)
}

/// The names a declaration pattern or parameter list binds.
fn bound(n: Node, src: &[u8], declared: &mut HashMap<String, usize>) {
    if matches!(
        n.ty(),
        b"identifier" | b"shorthand_property_identifier_pattern"
    ) {
        if let Some(name) = utf8(n, src) {
            *declared.entry(name).or_default() += 1;
        }
        return;
    }
    if matches!(n.ty(), b"type_annotation" | b"string" | b"number") {
        return;
    }
    // A default value or a pair's key binds nothing.
    let skip: Vec<usize> = [n.field(b"key"), n.field(b"right")]
        .into_iter()
        .chain([n.field(b"value").filter(|_| n.ty() != b"pair_pattern")])
        .flatten()
        .map(|c| c.start())
        .collect();
    for c in n.children() {
        if !skip.contains(&c.start()) {
            bound(c, src, declared);
        }
    }
}

fn relevant(file: &File) -> bool {
    let has = |w: &[u8]| file.content.windows(w.len()).any(|x| x == w);
    has(b"fetch") || has(b"axios") || has(b"express")
}

pub(super) fn project(file: &mut File, tree: &Tree) {
    if relevant(file) {
        let facts = from_tree(&file.content, tree);
        file.project(crate::next::Projection::Http(facts.into()));
    }
}

pub(crate) fn scan(file: &File) -> Option<std::sync::Arc<Facts>> {
    if let Some(crate::next::Projection::Http(facts)) = file.projection() {
        return Some(facts.clone());
    }
    if !matches!(file.language.as_str(), "JavaScript" | "TypeScript") || !relevant(file) {
        return None;
    }
    let tree = local_bindings::tree(file, None)?;
    Some(from_tree(&file.content, &tree).into())
}

fn from_tree(src: &[u8], tree: &Tree) -> Facts {
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    let mut apps = Vec::new();
    // Apps declared with `export`: their routes count for nothing.
    let mut exported_apps: Vec<String> = Vec::new();
    // Whether `axios` is the client package's own default import.
    let mut axios_package = false;
    // File-level declarations: constants, the app, imports.
    for top in root.children() {
        let (decl, exported) = match top.ty() {
            b"export_statement" => match top.field(b"declaration") {
                Some(d) => (d, true),
                None => continue,
            },
            _ => (top, false),
        };
        if decl.ty() == b"import_statement" {
            let Some(source) = decl.field(b"source").and_then(|s| string(s, src)) else {
                continue;
            };
            if source.read(src) == Some("axios")
                && decl.children().into_iter().any(|c| {
                    c.ty() == b"import_clause"
                        && c.children()
                            .into_iter()
                            .any(|i| i.ty() == b"identifier" && i.text(src) == b"axios")
                })
            {
                axios_package = true;
            }
            let mut stack = decl.children();
            while let Some(c) = stack.pop() {
                if c.ty() == b"import_specifier" {
                    let name = c.field(b"name").and_then(|n| utf8(n, src));
                    let alias = c.field(b"alias").and_then(|n| utf8(n, src));
                    if let Some(name) = name {
                        facts
                            .imports
                            .insert(alias.unwrap_or_else(|| name.clone()), (source, name));
                    }
                } else {
                    stack.extend(c.children());
                }
            }
            continue;
        }
        if decl.ty() != b"lexical_declaration" || !decl.text(src).starts_with(b"const") {
            continue;
        }
        for d in decl
            .children()
            .into_iter()
            .filter(|d| d.ty() == b"variable_declarator")
        {
            let (Some(name), Some(value)) = (d.field(b"name"), d.field(b"value")) else {
                continue;
            };
            if name.ty() != b"identifier" {
                continue;
            }
            let Some(name) = utf8(name, src) else {
                continue;
            };
            if let Some(text) = string(value, src) {
                facts.constants.insert(name, (text, exported));
            } else if value.ty() == b"call_expression"
                && value
                    .field(b"function")
                    .is_some_and(|f| f.ty() == b"identifier" && f.text(src) == b"express")
                && arguments(value).is_empty()
            {
                if exported {
                    // An exported app may be mounted under a prefix elsewhere.
                    exported_apps.push(name.clone());
                }
                apps.push(name);
            }
        }
    }
    // The calls of the bare `fetch` client, by start: the others name `axios`.
    let mut fetches = std::collections::HashSet::new();
    // Apps whose routes may be served elsewhere: an app named anywhere but
    // as a declaration or the receiver of a member call (passed to `use` in
    // any form, exported, handed to a function). A `use` with a path prefix
    // anywhere in the file withholds every route of the file.
    let mut mounted = std::collections::HashSet::new();
    let mut prefixed = false;
    // A client configured in the file (`baseURL`, `defaults`, `create`)
    // sends its calls somewhere this table does not read.
    let mut configured = false;
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"property_identifier" | b"shorthand_property_identifier"
                if matches!(n.text(src), b"baseURL" | b"defaults" | b"create") =>
            {
                configured = true;
            }
            b"variable_declarator" => {
                if let Some(name) = n.field(b"name") {
                    bound(name, src, &mut facts.declared)
                }
            }
            b"formal_parameters" | b"catch_clause" => {
                for c in n.children() {
                    if c.ty() != b"statement_block" {
                        bound(c.field(b"pattern").unwrap_or(c), src, &mut facts.declared)
                    }
                }
            }
            b"arrow_function" => {
                if let Some(p) = n.field(b"parameter") {
                    bound(p, src, &mut facts.declared)
                }
            }
            b"function_declaration"
            | b"class_declaration"
            | b"function_expression"
            | b"generator_function_declaration" => {
                if let Some(name) = n.field(b"name") {
                    bound(name, src, &mut facts.declared)
                }
            }
            b"import_specifier" | b"namespace_import" | b"import_clause" => {
                let target = n.field(b"alias").or_else(|| n.field(b"name"));
                match (n.ty(), target) {
                    (b"import_specifier", Some(t)) => bound(t, src, &mut facts.declared),
                    (b"import_clause", _) => {
                        for c in n.children().into_iter().filter(|c| c.ty() == b"identifier") {
                            bound(c, src, &mut facts.declared)
                        }
                    }
                    (b"namespace_import", _) => {
                        for c in n.children() {
                            bound(c, src, &mut facts.declared)
                        }
                    }
                    _ => {}
                }
            }
            b"identifier" if apps.iter().any(|a| a.as_bytes() == n.text(src)) => {
                let parent = n.parent();
                let declared = parent.is_some_and(|p| {
                    p.ty() == b"variable_declarator"
                        && p.field(b"name").is_some_and(|m| m.start() == n.start())
                });
                // Only as the receiver of a member that is called.
                let receiver = parent.is_some_and(|p| {
                    p.ty() == b"member_expression"
                        && p.field(b"object").is_some_and(|m| m.start() == n.start())
                        && p.parent().is_some_and(|c| {
                            c.ty() == b"call_expression"
                                && c.field(b"function").is_some_and(|f| f.start() == p.start())
                        })
                });
                if !declared && !receiver {
                    if let Some(name) = utf8(n, src) {
                        mounted.insert(name);
                    }
                }
            }
            b"call_expression"
                if n.field(b"function")
                    .and_then(|f| f.field(b"property"))
                    .is_some_and(|p| p.text(src) == b"use") =>
            {
                if arguments(n)
                    .first()
                    .is_some_and(|a| matches!(a.ty(), b"string" | b"template_string"))
                {
                    prefixed = true;
                }
                stack.extend(n.children());
                continue;
            }
            b"call_expression" => match call(n, src, &apps) {
                (Some(c), _) => {
                    if n.field(b"function")
                        .is_some_and(|f| f.ty() == b"identifier")
                    {
                        fetches.insert(c.start);
                    }
                    facts.calls.push(c)
                }
                (_, Some(r)) => facts.routes.push(r),
                _ => {}
            },
            _ => {}
        }
        stack.extend(n.children());
    }
    // A client name the file binds itself (a parameter, a local, an import
    // of `fetch`, a second `axios`) may be any function: its calls bind
    // nothing.
    let bound = |name: &str| facts.declared.get(name).copied().unwrap_or(0);
    let fetch = bound("fetch") == 0;
    let axios = axios_package && bound("axios") == 1 && !configured;
    facts.calls.retain(|c| {
        if fetches.contains(&c.start) {
            fetch
        } else {
            axios
        }
    });
    facts.routes.retain(|r| {
        !prefixed && !mounted.contains(&r.receiver) && !exported_apps.contains(&r.receiver)
    });
    facts.calls.sort_by_key(|c| c.start);
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_http_projection_stores_only_literal_spans() {
        let mut file = File {
            path: "entry.js".into(),
            language: "JavaScript".into(),
            content: br#"const api = express();
                api.get('/private/route', handler);
                const unrelated = 'sensitive-unrelated-constant';
                fetch('/sensitive/client');
                fetch(`/private-fragment/${user}`);
            "#
            .to_vec(),
            ..File::default()
        };
        let facts = scan(&file).unwrap();
        assert_eq!(facts.calls.len(), 2);
        assert_eq!(facts.routes.len(), 1);
        file.project(crate::next::Projection::Http(facts));
        let packed = cached(&file).unwrap();
        for literal in ["/private/route", "sensitive", "private-fragment"] {
            assert!(!packed.get().contains(literal));
        }

        file.facts = None;
        restore(&mut file, &packed);
        assert!(file.projection().is_some());
        let restored = scan(&file).unwrap();
        assert_eq!(
            restored.routes[0].path.read(&file.content),
            Some("/private/route")
        );
        let Part::Text(fragment) = restored.calls[1].url[0] else {
            panic!("missing literal")
        };
        assert_eq!(fragment.read(&file.content), Some("/private-fragment/"));

        let mut bad = from_tree(&file.content, &local_bindings::tree(&file, None).unwrap());
        bad.routes[0].path = Literal(0, file.content.len() + 1);
        let data = serde_json::to_string(&bad).unwrap();
        let invalid = serde_json::value::to_raw_value(&(HTTP.stamp(&file, &data), data)).unwrap();
        file.facts = None;
        restore(&mut file, &invalid);
        assert!(file.projection().is_none());

        file.content = br#"fetch('/path', {method: "sensitive-custom-verb"})"#.to_vec();
        let facts = scan(&file).unwrap();
        assert_eq!(facts.calls.len(), 1);
        file.project(crate::next::Projection::Http(facts));
        assert!(cached(&file).is_none());
    }
}
