//! Byte ranges for call scans, collected while the declaration
//! parser still owns the syntax tree. Never change declaration text or IDs.
use super::*;
use std::ops::Range;
#[path = "../lang/functional/sites.rs"]
pub(super) mod ocaml;
#[path = "../lang/scala/sites.rs"]
pub(crate) mod scala;
#[path = "call_sites/specialists.rs"]
mod specialists;
#[path = "call_sites/types.rs"]
mod types;
pub(crate) use types::TypeToken;

// Private validation facts are allocated only on measured exports. Keep
// the native case the size of its existing Vec and its masks unchanged.
#[derive(Debug, PartialEq)]
pub(crate) enum Exclusions {
    Native(Vec<Range<usize>>),
    // Keep language-specific facts off the native vector.
    ScalaCalls(Box<scala::Facts>),
    Measured(Box<Validation>),
    // Only a complete walk of the original Go tree can rule out a route
    // pass. Restored byte ranges alone are deliberately inconclusive.
    GoWithoutRoutes(Box<[Range<usize>]>),
}

impl Default for Exclusions {
    fn default() -> Self {
        Self::Native(Vec::new())
    }
}

impl Exclusions {
    pub(crate) fn native(&self) -> &[Range<usize>] {
        match self {
            Self::Native(ranges) => ranges,
            Self::GoWithoutRoutes(ranges) => ranges,
            Self::ScalaCalls(_) => &[],
            Self::Measured(facts) => &facts.native,
        }
    }

    pub(crate) fn validation(&self) -> Option<&Validation> {
        match self {
            Self::Native(_) | Self::ScalaCalls(_) | Self::GoWithoutRoutes(_) => None,
            Self::Measured(facts) => Some(facts),
        }
    }

    pub(super) fn excludes_go_routes(&self) -> bool {
        matches!(self, Self::GoWithoutRoutes(_))
            || self.validation().is_some_and(|facts| facts.no_go_routes)
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Validation {
    native: Vec<Range<usize>>,
    no_go_routes: bool,
    pub excluded: Vec<Range<usize>>,
    // Only shadowed calls need an override. None means the binding is
    // a parameter, local value, or other unsupported target.
    pub bindings: std::collections::HashMap<usize, Option<usize>>,
    // Parameters have no symbol ID. The lexical scope still distinguishes
    // two same-spelling receivers in a group of calls.
    pub receiver_scopes: std::collections::HashMap<usize, usize>,
    pub go: Option<Box<go_dispatch::sites::Facts>>,
    pub types: types::Index,
    pub specialists: specialists::Index,
}

pub(crate) fn needs_validation(language: &str) -> bool {
    matches!(
        language,
        "Python"
            | "Erlang"
            | "Haskell"
            | "Julia"
            | "OCaml"
            | "Java"
            | "PHP"
            | "C#"
            | "Go"
            | "Elixir"
            | "Lua"
            | "Perl"
            | "R"
            | "Rust"
            | "Rattle"
            | "JavaScript"
            | "TypeScript"
    )
}

pub(super) fn scip_exclusions(root: Node, src: &[u8], lang: Language, clean: bool) -> Exclusions {
    let (native, no_go_routes) = collect(root, src, lang, clean);
    let mut facts = Validation {
        native,
        no_go_routes,
        ..Default::default()
    };
    match lang {
        Language::Go => go_dispatch::validate_calls(root, src, &mut facts),
        Language::JavaScript | Language::TypeScript => {
            js_scopes::validate_calls(root, src, &mut facts)
        }
        Language::Rust => rust_calls(root, src, &mut facts),
        Language::Erlang | Language::Haskell | Language::OCaml | Language::Julia => {
            facts.specialists.collect(root, src, lang, &facts.native)
        }
        _ => facts.excluded = trivia(root),
    }
    facts.types.collect(root, src, lang);
    Exclusions::Measured(Box::new(facts))
}

fn trivia(root: Node) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut todo = vec![root];
    while let Some(n) = todo.pop() {
        let kind = n.ty();
        if kind.ends_with(b"comment")
            || kind.ends_with(b"string")
            || kind.ends_with(b"string_literal")
            // Lua aliases the comment node to its enclosing body.
            || matches!(kind, b"comment_content" | b"function_name" | b"heredoc" | b"sigil" | b"pod" | b"regex")
        {
            ranges.push(n.start()..n.end());
        } else {
            todo.extend(n.all_children().into_iter().rev());
        }
    }
    ranges
}

static IMPORT: std::sync::LazyLock<regex::bytes::Regex> =
    std::sync::LazyLock::new(|| regex::bytes::Regex::new(r"\b(?:require|import)\s*\(").unwrap());

pub(super) fn needed(lang: Language, src: &[u8]) -> bool {
    match lang {
        Language::Clojure | Language::Go | Language::OCaml => true,
        Language::Ruby => src.windows(3).any(|s| s == b"def"),
        // Parse parent-only files too. Linearization needs their declarations.
        Language::Scala => true,
        Language::TypeScript => IMPORT.is_match(src),
        Language::Kotlin => src.windows(2).any(|s| s == b"->"),
        Language::Php => src.windows(3).any(|s| s == b"..."),
        _ => false,
    }
}

// Infix operators are method calls. Only an ordinary application or a new
// expression can resolve to a construction.
#[derive(Debug, PartialEq)]
pub(crate) struct ScalaCall {
    pub name: Range<usize>,
    pub infix: bool,
}

pub(super) fn native_exclusions(root: Node, src: &[u8], lang: Language, clean: bool) -> Exclusions {
    let (ranges, no_go_routes) = collect(root, src, lang, clean);
    if no_go_routes {
        Exclusions::GoWithoutRoutes(ranges.into_boxed_slice())
    } else {
        Exclusions::Native(ranges)
    }
}

fn collect(root: Node, src: &[u8], lang: Language, clean: bool) -> (Vec<Range<usize>>, bool) {
    if !needed(lang, src) {
        return (Vec::new(), false);
    }
    let mut checked_go = if lang == Language::Go && clean {
        std::str::from_utf8(src).ok()
    } else {
        None
    };
    let mut ranges = Vec::new();
    let mut todo = vec![root];
    // Depth-first order keeps a parameter active through nested lambdas,
    // and expires it before scanning the next sibling.
    // (name, active from, scope end). A Go local is active only after its
    // own declaration, so `cb := func() { cb() }` still calls the outer cb.
    let mut params = Vec::<(&[u8], usize, usize)>::new();
    while let Some(n) = todo.pop() {
        if lang == Language::Clojure && n.ty() == b"syn_quoting_lit" {
            syntax_quote(n, &mut ranges, &mut todo);
            continue;
        }
        if checked_go
            .is_some_and(|source| super::registrations::go_route_callee(n, source).is_some())
        {
            checked_go = None;
        }
        // Expire the preceding lambda before a sibling pushes a new binding.
        while params.last().is_some_and(|(_, _, end)| *end <= n.start()) {
            params.pop();
        }
        let children = n.children();
        let exclude = match (lang, n.ty()) {
            (
                Language::Clojure,
                b"quoting_lit" | b"dis_expr" | b"comment" | b"str_lit" | b"regex_lit",
            ) => true,
            (Language::Clojure, b"list_lit") => children
                .iter()
                .find(|c| !matches!(c.ty(), b"comment" | b"dis_expr"))
                .is_some_and(|c| {
                    matches!(
                        c.text(src),
                        b"comment" | b"quote" | b"clojure.core/comment" | b"clojure.core/quote"
                    )
                }),
            (Language::Ruby, b"method" | b"singleton_method") => {
                // Keep calls inside computed receivers and default values.
                // A bare receiver left before the parameter list would turn
                // def Invoice.render() into an apparent Invoice() call.
                if let Some(name) = n.field(b"name") {
                    let mut start = n.start();
                    if n.ty() == b"singleton_method" {
                        // The receiver parentheses are direct children of the
                        // declaration. Parameter parentheses belong to its list.
                        for token in n.all_children() {
                            if token.start() >= name.start() {
                                break;
                            }
                            match token.ty() {
                                b"(" => ranges.push(start..token.start()),
                                b")" => start = token.end(),
                                _ => {}
                            }
                        }
                    }
                    ranges.push(start..name.end());
                }
                false
            }
            (Language::TypeScript, b"comment" | b"string_fragment") => IMPORT.is_match(n.text(src)),
            (Language::Php, b"arguments") => {
                children.iter().any(|c| c.ty() == b"variadic_placeholder")
            }
            (Language::OCaml, _) => ocaml::exclude(n, src, &children, &mut params, &mut ranges),
            (Language::Kotlin, b"lambda_literal") => {
                if let Some(list) = children.iter().find(|c| c.ty() == b"lambda_parameters") {
                    for param in list.children() {
                        for id in param
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"simple_identifier")
                        {
                            params.push((id.text(src), 0, n.end()));
                        }
                    }
                }
                false
            }
            (Language::Kotlin, b"call_expression") => {
                // Only a bare callee can be mistaken for a member call.
                // Retain receiver, declaration and argument text for inference.
                if let Some(callee) = children.first().filter(|c| c.ty() == b"simple_identifier") {
                    if params.iter().any(|&(name, _, _)| name == callee.text(src)) {
                        ranges.push(callee.start()..callee.end());
                    }
                }
                false
            }
            (Language::Go, b"interface_type") => {
                // Exclude method signatures from call sites. Array lengths
                // can still contain expressions, so check actual calls in
                // the pruned subtree before ruling out a route candidate.
                ranges.push(n.start()..n.end());
                if let Some(source) = checked_go {
                    let mut pending = children;
                    while let Some(part) = pending.pop() {
                        if super::registrations::go_route_callee(part, source).is_some() {
                            checked_go = None;
                            break;
                        }
                        pending.extend(part.children());
                    }
                }
                continue;
            }
            (Language::Go, b"function_declaration" | b"method_declaration" | b"func_literal") => {
                // Parameters, the receiver and named results shadow
                // package-level and imported functions in the body.
                for list in children.iter().filter(|c| c.ty() == b"parameter_list") {
                    for param in list.children() {
                        for id in param
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"identifier")
                        {
                            params.push((id.text(src), n.start(), n.end()));
                        }
                    }
                }
                false
            }
            // `switch v := x.(type)` binds v in every case of the switch.
            (Language::Go, b"type_switch_statement") => {
                if let Some(alias) = n.field(b"alias") {
                    // The alias is bound in the case clauses, after the
                    // operand: `switch v := v().(type)` calls the outer v.
                    let from = n.field(b"value").map_or(alias.end(), |value| value.end());
                    for id in alias
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"identifier")
                    {
                        params.push((id.text(src), from, n.end()));
                    }
                }
                false
            }
            (
                Language::Go,
                b"short_var_declaration" | b"var_spec" | b"range_clause" | b"receive_statement",
            ) => {
                let names = if n.ty() == b"var_spec" {
                    children
                        .iter()
                        .filter(|c| c.ty() == b"identifier")
                        .copied()
                        .collect()
                } else {
                    n.field(b"left")
                        .map(|left| {
                            left.children()
                                .into_iter()
                                .filter(|c| c.ty() == b"identifier")
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                };
                if let Some(end) = go_scope_end(n) {
                    for id in names {
                        params.push((id.text(src), n.end(), end));
                    }
                }
                false
            }
            (Language::Go, b"call_expression") => {
                if let Some(callee) = n.field(b"function").filter(|c| c.ty() == b"identifier") {
                    if params
                        .iter()
                        .any(|&(name, from, _)| name == callee.text(src) && from <= callee.start())
                    {
                        ranges.push(callee.start()..callee.end());
                    }
                }
                false
            }
            _ => false,
        };
        if exclude {
            ranges.push(n.start()..n.end())
        } else {
            todo.extend(children.into_iter().rev())
        }
    }
    (ranges, checked_go.is_some())
}

pub(crate) fn filtered(f: &File, source: &str) -> Option<String> {
    if f.language == "SQL" {
        return Some(super::sql::calls(source));
    }
    if f.call_exclusions.native().is_empty() || source.len() != f.content.len() {
        return None;
    }
    let mut code = source.as_bytes().to_vec();
    for range in f.call_exclusions.native() {
        let excluded = &mut code[range.clone()];
        for b in excluded.iter_mut() {
            if !matches!(*b, b'\n' | b'\r') {
                *b = b' ';
            }
        }
        // Retain an argument in `outer local` so masking a shadowed
        // value cannot also erase the call to outer.
        if f.language == "OCaml" && excluded.first() == Some(&b' ') {
            excluded[0] = b'0';
        }
        // A whitespace-only Ruby declaration would let the preceding
        // expression bind to the parameter list across a newline.
        if f.language == "Ruby" && excluded.first() == Some(&b' ') {
            excluded[0] = b';';
        }
    }
    String::from_utf8(code).ok()
}

#[path = "../lang/rust/call_sites.rs"]
mod rust_call_sites;
use self::rust_call_sites::rust_calls;

#[path = "../lang/c_family/call_sites.rs"]
mod c_family_call_sites;
pub(super) use self::c_family_call_sites::c_exclusions;

#[path = "../lang/scala/call_sites.rs"]
mod scala_call_sites;
use self::scala_call_sites::scala_callee;

#[path = "../lang/lisp/call_sites.rs"]
mod lisp_call_sites;
use self::lisp_call_sites::syntax_quote;

#[path = "../lang/go/call_sites.rs"]
mod go_call_sites;
use self::go_call_sites::go_scope_end;
