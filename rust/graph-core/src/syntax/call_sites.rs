//! Byte ranges for call scans, collected while the declaration
//! parser still owns the syntax tree. Never change declaration text or IDs.
use super::*;
use std::ops::Range;
pub(super) mod ocaml;
mod specialists;
mod types;
pub(crate) use types::TypeToken;

// Private validation facts are allocated only on measured exports. Keep
// the native case the size of its existing Vec and its masks unchanged.
#[derive(Debug, PartialEq)]
pub(crate) enum Exclusions {
    Native(Vec<Range<usize>>),
    // The finished call list needs no spare capacity. A slice also keeps
    // the enum the size of the native vector on every file.
    ScalaCalls(Box<[ScalaCall]>),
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

// Rust let bindings enter scope after the initializer. Parameters and
// closure arguments cover their body. Preserve the byte ranges of nested
// functions separately from the local values they may shadow.
fn rust_calls(root: Node, src: &[u8], facts: &mut Validation) {
    let mut locals = std::collections::HashMap::<&[u8], Vec<Range<usize>>>::new();
    let mut stack = vec![(root, root.end())];
    while let Some((node, mut end)) = stack.pop() {
        let mut bind = |pattern: Node, scope: Range<usize>| {
            let mut parts = vec![pattern];
            while let Some(part) = parts.pop() {
                match part.ty() {
                    b"identifier" | b"shorthand_field_identifier" => {
                        locals
                            .entry(part.text(src))
                            .or_default()
                            .push(scope.clone());
                    }
                    b"parameter" => parts.extend(part.field(b"pattern")),
                    _ => parts.extend(part.children()),
                }
            }
        };
        match node.ty() {
            b"block" => end = node.end(),
            b"function_item" | b"closure_expression" => {
                if let Some(name) = node.field(b"name") {
                    facts.excluded.push(name.start()..name.end());
                }
                if let (Some(params), Some(body)) = (node.field(b"parameters"), node.field(b"body"))
                {
                    bind(params, body.start()..body.end());
                }
            }
            b"let_declaration" => {
                if let Some(pattern) = node.field(b"pattern") {
                    bind(pattern, node.end()..end);
                }
            }
            b"let_condition" => {
                // The initializer can still call the outer name. A successful
                // match binds the rest of a let chain and the true branch,
                // never the else branch or code following the loop.
                let Some(pattern) = node.field(b"pattern") else {
                    continue;
                };
                let mut parent = node.parent();
                if parent.is_some_and(|n| n.ty() == b"let_chain") {
                    parent = parent.and_then(Node::parent);
                }
                if let Some(body) = parent.and_then(|n| match n.ty() {
                    b"if_expression" => n.field(b"consequence"),
                    b"while_expression" => n.field(b"body"),
                    _ => None,
                }) {
                    bind(pattern, node.end()..body.end());
                }
            }
            b"for_expression" | b"match_arm" => {
                if let (Some(pattern), Some(body)) = (
                    node.field(b"pattern"),
                    node.field(b"body").or_else(|| node.field(b"value")),
                ) {
                    bind(pattern, body.start()..body.end());
                }
            }
            b"call_expression" => {
                if let Some(mut callee) = node.field(b"function") {
                    if callee.ty() == b"generic_function" {
                        if let Some(function) = callee.field(b"function") {
                            callee = function;
                        }
                    }
                    if callee.ty() == b"identifier" {
                        if let Some(scopes) = locals.get_mut(callee.text(src)) {
                            while scopes
                                .last()
                                .is_some_and(|range| range.end <= callee.start())
                            {
                                scopes.pop();
                            }
                            if scopes
                                .iter()
                                .rev()
                                .any(|range| range.contains(&callee.start()))
                            {
                                facts.bindings.insert(callee.start(), None);
                            }
                        }
                    } else if callee.ty() == b"scoped_identifier" {
                        facts.excluded.push(callee.start()..callee.end());
                    }
                }
            }
            b"line_comment"
            | b"block_comment"
            | b"string_literal"
            | b"raw_string_literal"
            | b"char_literal"
            | b"macro_definition" => {
                facts.excluded.push(node.start()..node.end());
                continue;
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().rev().map(|child| (child, end)));
    }
    facts.excluded.sort_unstable_by_key(|r| r.end);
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

pub(super) fn c_exclusions(root: Node) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut todo = vec![root];
    while let Some(node) = todo.pop() {
        match node.ty() {
            // A definition's parameter types are needed for receiver and
            // field resolution. Only a prototype should be excluded.
            b"function_definition" => todo.extend(node.field(b"body")),
            b"function_declarator" => {
                // In void (*callbacks[n()])(void), n() sizes a local array.
                // Follow only the declarator spine: bounds in a prototype's
                // parameter list are not evaluated. Outer array dimensions
                // come last in the source, so mask backwards around them.
                let mut end = node.end();
                let mut declarator = node.field(b"declarator");
                while let Some(part) = declarator {
                    if part.ty() == b"array_declarator" {
                        if let Some(size) = part.field(b"size") {
                            ranges.push(size.end()..end);
                            end = size.start();
                        }
                    }
                    declarator = if part.ty() == b"parenthesized_declarator" {
                        part.children()
                            .into_iter()
                            .find(|child| child.ty().ends_with(b"declarator"))
                    } else {
                        part.field(b"declarator")
                    };
                }
                ranges.push(node.start()..end);
            }
            b"compound_statement" => {
                // Only a direct return terminates this block. A label can be
                // reached by a jump even if it follows that return.
                let mut dead = false;
                for child in node.children() {
                    if matches!(child.ty(), b"labeled_statement" | b"case_statement")
                        || child.ty().starts_with(b"preproc_")
                    {
                        dead = false;
                    }
                    if dead {
                        // A goto may enter a nested statement. Preserve the
                        // reachable suffix and still scan it for further returns.
                        let mut nested = vec![child];
                        let mut resume = child.end();
                        let mut loops = Vec::new();
                        while let Some(n) = nested.pop() {
                            if matches!(n.ty(), b"labeled_statement" | b"case_statement") {
                                resume = n.start();
                                break;
                            }
                            if matches!(n.ty(), b"while_statement" | b"for_statement") {
                                loops.push(n);
                            }
                            nested.extend(n.children().into_iter().rev());
                        }
                        // A jump into a loop bypasses its initializer but
                        // reaches the update and condition on the back edge.
                        let mut start = child.start();
                        for enclosing in loops.into_iter().filter(|n| n.end() > resume) {
                            for field in [b"condition".as_slice(), b"update"] {
                                if let Some(part) = enclosing.field(field) {
                                    if part.start() >= start && part.end() <= resume {
                                        ranges.push(start..part.start());
                                        start = part.end();
                                    }
                                }
                            }
                        }
                        ranges.push(start..resume);
                        if resume < child.end() {
                            dead = false;
                            todo.push(child);
                        }
                    } else {
                        todo.push(child);
                        dead = child.ty() == b"return_statement";
                    }
                }
            }
            b"return_statement" | b"expression_statement" | b"initializer_list" => (),
            _ => todo.extend(node.children()),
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
        Language::Scala => src.contains(&b'('),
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

fn scala_callee(n: Node, children: &[Node]) -> Option<Node> {
    if n.ty() == b"infix_expression" {
        let op = n.field(b"operator").filter(|op| op.ty() == b"identifier")?;
        // In `this save(1).toInt` the selection belongs to the right
        // operand. Follow only its receiver or callee, never its arguments.
        let mut right = n.field(b"right")?;
        loop {
            right = match right.ty() {
                b"parenthesized_expression" | b"tuple_expression" | b"unit" => return Some(op),
                b"field_expression" => right.field(b"value")?,
                b"call_expression" | b"generic_function" => right.field(b"function")?,
                _ => return None,
            };
        }
    }
    if !matches!(n.ty(), b"instance_expression" | b"call_expression")
        || n.field(b"arguments")?.ty() != b"arguments"
    {
        return None;
    }
    // Unwrap only the head. Type arguments, qualified names, bare type
    // applications and extractor patterns are not direct invocations.
    match n.ty() {
        b"instance_expression" => children.iter().find_map(|c| match c.ty() {
            b"type_identifier" => Some(*c),
            b"generic_type" => c.field(b"type").filter(|t| t.ty() == b"type_identifier"),
            _ => None,
        }),
        b"call_expression" => {
            let head = n.field(b"function")?;
            let name = match head.ty() {
                b"generic_function" => head.field(b"function")?,
                _ => head,
            };
            (name.ty() == b"identifier").then_some(name)
        }
        _ => None,
    }
}

pub(super) fn scala_calls(root: Node) -> Exclusions {
    let mut calls = Vec::new();
    let mut todo = vec![root];
    while let Some(n) = todo.pop() {
        let children = n.children();
        if let Some(name) = scala_callee(n, &children) {
            calls.push(ScalaCall {
                name: name.start()..name.end(),
                infix: n.ty() == b"infix_expression",
            });
        }
        // Recovery nodes can still contain complete invocation subtrees.
        todo.extend(children);
    }
    // Infix operators follow their left operand, which can itself be a
    // call. The resolver searches this list by the callee's byte offset.
    calls.sort_unstable_by_key(|site| site.name.start);
    Exclusions::ScalaCalls(calls.into_boxed_slice())
}

// A syntax quote contains executable islands. Each unquote cancels one
// level of quoting. Leave those islands for the ordinary traversal.
fn syntax_quote(node: Node, ranges: &mut Vec<Range<usize>>, todo: &mut Vec<Node>) {
    let mut stack = vec![(node, 0usize)];
    let mut start = node.start();
    while let Some((n, depth)) = stack.pop() {
        let depth = match n.ty() {
            b"syn_quoting_lit" => depth + 1,
            b"unquoting_lit" | b"unquote_splicing_lit" => depth - 1,
            b"dis_expr" => continue,
            _ => depth,
        };
        if depth == 0 {
            ranges.push(start..n.start());
            start = n.end();
            todo.push(n);
        } else {
            stack.extend(n.children().into_iter().rev().map(|child| (child, depth)));
        }
    }
    ranges.push(start..node.end());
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
                        if part.ty() == b"call_expression"
                            && super::registrations::go_route_callee(part, source).is_some()
                        {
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
                if checked_go.is_some_and(|source| {
                    super::registrations::go_route_callee(n, source).is_some()
                }) {
                    checked_go = None;
                }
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

// The end of the block a Go local belongs to. A package-level var has
// none: it is a package member, which the resolver handles.
fn go_scope_end(n: Node) -> Option<usize> {
    let mut p = n.parent();
    while let Some(node) = p {
        match node.ty() {
            b"source_file" => return None,
            b"block"
            | b"for_statement"
            | b"if_statement"
            | b"expression_switch_statement"
            | b"type_switch_statement"
            | b"select_statement"
            | b"expression_case"
            | b"type_case"
            | b"default_case"
            | b"communication_case"
            | b"func_literal"
            | b"function_declaration"
            | b"method_declaration" => return Some(node.end()),
            _ => p = node.parent(),
        }
    }
    None
}

// Cached Scala declarations contain no call sites. Rebuild the positive
// list through the same bounded timeout retry as an uncached parse.
pub(crate) fn cached_scala(f: &File) -> Parsed {
    parse_mode(&f.path, &f.language, &f.content, ParseMode::Exclusions)
}

// Cached inputs already have symbols. Rebuild only the transient syntax
// ranges, in the same worker pool as newly parsed inputs.
pub(crate) fn restore(f: &mut File, full: bool) {
    let parsed = match f.language.as_str() {
        "C" if full => c_family::parse(f),
        // The inline script and its language come from the component view.
        // The cached file still contains the original markup at this point.
        "Vue" | "Svelte" | "Astro" => crate::parse(f),
        "Python" | "JavaScript" | "TypeScript" | "PHP" | "Kotlin" | "Clojure" | "ClojureScript"
        | "Go" | "Ruby" | "OCaml" => {
            parse_mode(&f.path, &f.language, &f.content, ParseMode::Exclusions)
        }
        _ => return,
    };
    restore_sites(f, parsed);
}

fn restore_sites(f: &mut File, parsed: Parsed) {
    if f.resolution.is_none() {
        f.call_exclusions = parsed.call_exclusions;
    }
    f.import_sites = parsed.import_sites;
    // The host owns cached declaration diagnostics. A timeout while
    // recovering transient sites is new and can leave relations incomplete.
    f.failures.extend(
        parsed
            .failures
            .into_iter()
            .filter(|d| d.code == "E_PARSE_TIMEOUT"),
    );
}

#[test]
fn cached_import_sites_report_recovery_timeouts() {
    let mut file = File::default();
    let mut parsed = Parsed::default();
    for code in ["E_PARSE_ERROR", "E_PARSE_TIMEOUT"] {
        parsed.failures.push(diagnostic(
            "load.ts",
            code,
            "recovering import sites".into(),
        ));
    }
    restore_sites(&mut file, parsed);
    assert_eq!(file.failures.len(), 1);
    assert_eq!(file.failures[0].code, "E_PARSE_TIMEOUT");
    assert_eq!(file.failures[0].file_path, "load.ts");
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scala_relations(src: &str, full: bool) -> Vec<(String, String, String, String)> {
        let mut inv = crate::inventory::fixture_files(&[("Service.scala".into(), src.into())]);
        inv.full = full;
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let file = &mut inv.files[0];
        assert!(file
            .symbols
            .iter()
            .any(|s| s.qualified_name == "Service.save"));
        let cold = std::mem::take(&mut file.call_exclusions);
        file.cached = true;
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(inv.files[0].call_exclusions, cold);
        let mut rows = Vec::new();
        crate::edges::resolve(&inv, &mut |r| {
            rows.push((r.kind, r.from_id, r.to_id, r.resolution));
        });
        rows.sort();
        rows
    }

    #[test]
    fn scala_class_layout_preserves_only_the_real_construction() {
        let inline = include_str!("../../tests/testdata/scala-constructs/inline/Service.scala");
        let multiline =
            include_str!("../../tests/testdata/scala-constructs/multiline/Service.scala");
        for full in [false, true] {
            let rows = scala_relations(inline, full);
            assert_eq!(rows, scala_relations(multiline, full), "full={full}");
            let mut constructs = rows.iter().filter(|r| r.0 == "CONSTRUCTS");
            let Some((_, from, to, resolution)) = constructs.next() else {
                panic!("missing new Service(r): {rows:?}");
            };
            assert!(from.ends_with(":method:Factory.make"), "{from}");
            assert!(to.ends_with(":class:Service"), "{to}");
            assert_eq!(resolution, "exact");
            assert_eq!(constructs.next(), None);
        }
    }

    #[test]
    fn scala_header_defaults_and_extractor_patterns_are_not_method_constructions() {
        let inline =
            include_str!("../../tests/testdata/scala-constructs/defaults-inline/Service.scala");
        let multiline =
            include_str!("../../tests/testdata/scala-constructs/defaults-multiline/Service.scala");
        for full in [false, true] {
            let rows = scala_relations(inline, full);
            assert_eq!(rows, scala_relations(multiline, full), "full={full}");
            let constructs: Vec<_> = rows
                .iter()
                .filter(|r| r.0 == "CONSTRUCTS")
                .map(|r| (r.1.rsplit(':').next(), r.2.rsplit(':').next(), r.3.as_str()))
                .collect();
            assert_eq!(
                constructs,
                [
                    (Some("Box.replace"), Some("Box"), "exact"),
                    (Some("Factory.fresh"), Some("Repo"), "exact"),
                    (Some("Factory.pack"), Some("Box"), "exact"),
                ],
                "full={full}: {rows:?}"
            );
            assert!(
                rows.iter().any(|r| r.0 == "CALLS"
                    && r.1.ends_with(":method:Box.replace")
                    && r.2.ends_with(":method:Box.adjust")),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn scala_infix_and_generic_applications_keep_their_calls() {
        let src = include_str!("../../tests/testdata/scala-constructs/applications/Service.scala");
        for full in [false, true] {
            let rows = scala_relations(src, full);
            let calls: Vec<_> = rows
                .iter()
                .filter(|r| matches!(r.0.as_str(), "CALLS" | "CONSTRUCTS"))
                .map(|(kind, from, to, resolution)| {
                    assert_eq!(resolution, "exact");
                    let short = |id: &String| id.rsplit(':').next().unwrap_or_default().to_owned();
                    format!("{kind} {} -> {}", short(from), short(to))
                })
                .collect();
            assert_eq!(
                calls,
                [
                    "CALLS Service.chained -> Service.save",
                    "CALLS Service.fresh -> Service.save",
                    "CALLS Service.nested -> Service.echo",
                    "CALLS Service.nested -> Service.save",
                    "CALLS Service.pack -> Service.echo",
                    "CALLS Service.run -> Service.save",
                    "CALLS Service.selected -> Service.save",
                    "CALLS Service.typed -> Service.save",
                    "CONSTRUCTS Service.fresh -> Box",
                    "CONSTRUCTS Service.pack -> Box",
                ],
                "full={full}"
            );
        }
    }

    #[test]
    fn scala_recovered_calls_keep_the_parse_failure() {
        let src =
            include_str!("../../tests/testdata/scala-constructs/recovery/Service.scala.fixture");
        for full in [false, true] {
            let mut inv = crate::inventory::fixture_files(&[("Service.scala".into(), src.into())]);
            inv.full = full;
            crate::populate_with_options(&mut inv, 1, false);
            assert_eq!(inv.failures.len(), 1, "{:?}", inv.failures);
            assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
            assert_eq!(inv.failures[0].file_path, "Service.scala");
            assert!(inv.failures[0].detail.contains("error ERROR"));
            let mut calls = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                    assert!(r.from_id.ends_with(":method:Service.incomplete"));
                    calls.push((r.kind, r.to_id));
                }
            });
            calls.sort();
            assert_eq!(calls.len(), 2, "full={full}: {calls:?}");
            assert_eq!(calls[0].0, "CALLS");
            assert!(calls[0].1.ends_with(":method:Service.save"));
            assert_eq!(calls[1].0, "CONSTRUCTS");
            assert!(calls[1].1.ends_with(":class:Box"));
        }
    }

    #[test]
    fn scala_cached_site_timeout_retries_without_replacing_symbols() {
        use crate::timeout_hook::{set, Mode};
        let src =
            include_str!("../../tests/testdata/scala-constructs/defaults-inline/Service.scala");
        for full in [false, true] {
            for (case, mode) in [("transient", Mode::Grouped), ("persistent", Mode::Always)] {
                let path = format!("scala-{case}-{full}/Service.scala");
                let mut inv = crate::inventory::fixture_files(&[
                    (path.clone(), src.into()),
                    ("Other.scala".into(), "class Other".into()),
                ]);
                inv.full = full;
                crate::populate_with_options(&mut inv, 1, false);
                assert!(inv.failures.is_empty(), "{:?}", inv.failures);
                let Some(file) = inv.files.iter_mut().find(|f| f.path == path) else {
                    panic!("missing {path}");
                };
                let cold = std::mem::take(&mut file.call_exclusions);
                let ids: Vec<_> = file.symbols.iter().map(|s| s.id.clone()).collect();
                assert!(!ids.is_empty());
                file.cached = true;
                set(&path, mode);
                crate::populate_with_options(&mut inv, 2, false);
                let Some(file) = inv.files.iter().find(|f| f.path == path) else {
                    panic!("missing cached {path}");
                };
                assert!(file.cached);
                assert!(file.symbols.iter().map(|s| &s.id).eq(&ids));
                if case == "persistent" {
                    assert_eq!(inv.failures.len(), 1, "{:?}", inv.failures);
                    assert_eq!(inv.failures[0].code, "E_PARSE_TIMEOUT");
                    assert_eq!(inv.failures[0].file_path, path);
                    assert!(inv.failures[0]
                        .effect_on_semantic_completeness
                        .contains("direct calls"));
                } else {
                    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
                    assert_eq!(file.call_exclusions, cold);
                }
            }
        }
    }

    #[test]
    fn restored_masks_preserve_live_calls_offsets_and_line_breaks() {
        for (path, language, src, excluded) in [
            (
                "scope.ml",
                "OCaml",
                "let f ghost = (ghost 1, live ghost)",
                "ghost",
            ),
            (
                "unit.rb",
                "Ruby",
                "class Invoice\n  def self.ghost(amount = live())\n  end\nend",
                "ghost",
            ),
            (
                "test.ts",
                "TypeScript",
                "// 😀 import('./ghost')\r\nconst s=\"require('./ghost')\";\nimport('./live');",
                "ghost",
            ),
            (
                "test.clj",
                "Clojure",
                "(defn f [] '(ghost) (live))",
                "ghost",
            ),
            (
                "test.cljs",
                "ClojureScript",
                "(defn f [] #_(ghost) (live))",
                "ghost",
            ),
            (
                "test.php",
                "PHP",
                "<?php function run(){ $x = ghost(...); live(); }",
                "...",
            ),
            (
                "App.kt",
                "Kotlin",
                "class App {\nfun run() { list.forEach { ghost -> ghost() }; live() }\n}\n",
                "ghost()",
            ),
            (
                "unit.c",
                "C",
                "void f(){ live(); return; ghost(); }",
                "ghost",
            ),
        ] {
            for full in [false, true] {
                let mut file = File {
                    path: path.into(),
                    language: language.into(),
                    content: src.into(),
                    ..Default::default()
                };
                let cold = if language == "C" && full {
                    c_family::parse(&file)
                } else {
                    crate::parse(&file)
                };
                file.cached = true;
                restore(&mut file, full);
                if language == "C" && !full {
                    assert!(file.call_exclusions.native().is_empty());
                    continue;
                }
                assert_eq!(file.call_exclusions, cold.call_exclusions, "{path}");
                let code = filtered(&file, src).unwrap();
                assert_eq!(code.len(), src.len());
                assert_eq!(code.find("live"), src.find("live"));
                if language == "Ruby" {
                    assert!(!code.contains("self"), "{path}: {code}");
                }
                assert!(!code.contains(excluded), "{path}: {code}");
                for (i, b) in src.bytes().enumerate() {
                    if matches!(b, b'\r' | b'\n') {
                        assert_eq!(code.as_bytes()[i], b);
                    }
                }
            }
        }
    }

    #[test]
    fn filtered_declines_split_utf8_and_mismatched_source_sizes() {
        let src = "😀xyz\n";
        let mut file = File {
            content: src.into(),
            ..Default::default()
        };
        file.call_exclusions = Exclusions::Native(vec![1..3]);
        assert!(filtered(&file, src).is_none());
        file.call_exclusions = Exclusions::Native(vec![0..4]);
        assert_eq!(filtered(&file, src).as_deref(), Some("    xyz\n"));
        assert!(filtered(&file, "short").is_none());
    }
}
