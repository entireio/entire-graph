//! Identifier uses that a local binding hides, read from the parse tree. A
//! constant read must name the module-level binding, so a parameter, a local
//! declaration at any pattern depth, a function or class declaration, or a
//! catch parameter of the same name in any scope around the use hides it.
//!
//! Two linear passes over the tree. The first records, for every scope, the
//! names declared in it, so a declaration later in its block still hides an
//! earlier use (hoisting and the temporal dead zone alike). The second walks
//! the uses with the stack of scopes around them and checks each name once
//! per enclosing scope. Only names the caller asks about are recorded.
use super::*;
use std::collections::{HashMap, HashSet};

/// The start offsets of identifiers named in `names` that a local binding
/// hides, including the declaring identifiers themselves, and, in
/// JavaScript and TypeScript, the names an import or an export list
/// declares rather than reads (`export default LIMIT` too). None when the
/// language has no rules here or the file does not parse.
pub(crate) fn hidden(file: &File, names: &HashSet<&str>) -> Option<HashSet<usize>> {
    let lang = Lang::of(file)?;
    let src = &file.content;
    let tree = parse(file, lang)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let wanted = |n: Node| {
        std::str::from_utf8(n.text(src))
            .ok()
            .filter(|t| names.contains(t))
    };
    // Pass 1: the names each scope declares, keyed by the scope node.
    let mut declared: HashMap<usize, HashSet<&str>> = HashMap::new();
    let mut scopes: Vec<(Node, bool)> = Vec::new();
    let mut stack = vec![(root, false)];
    while let Some((n, exit)) = stack.pop() {
        #[cfg(test)]
        VISITS.with(|v| v.set(v.get() + 1));
        if exit {
            scopes.pop();
            continue;
        }
        let ty = n.ty();
        let scope = lang.scope(ty);
        // A declaration's own name binds in the scope around it.
        let mut bind = |target: Node, level: Level, scopes: &[(Node, bool)]| {
            let into = match level {
                Level::Block => scopes.last(),
                Level::Function => scopes.iter().rev().find(|s| s.1),
            };
            if let Some(&(s, _)) = into {
                let mut found = Vec::new();
                lang.pattern(target, &mut found);
                for name in found.into_iter().filter_map(wanted) {
                    declared.entry(s.id as usize).or_default().insert(name);
                }
            }
        };
        lang.outer(n, &mut |t, l| bind(t, l, &scopes));
        if n.id != root.id {
            if let Some(function) = scope {
                scopes.push((n, function));
                stack.push((n, true));
                lang.own(n, &mut |t, l| bind(t, l, &scopes));
            }
        }
        for c in n.children().into_iter().rev() {
            stack.push((c, false));
        }
    }
    // Pass 2: each use against the scopes around it.
    let mut out = HashSet::new();
    let mut around: Vec<usize> = Vec::new();
    let mut stack = vec![(root, false)];
    while let Some((n, exit)) = stack.pop() {
        #[cfg(test)]
        VISITS.with(|v| v.set(v.get() + 1));
        if exit {
            around.pop();
            continue;
        }
        let ty = n.ty();
        if lang == Lang::Js && declares_module_names(n) {
            let mut inner = vec![n];
            while let Some(c) = inner.pop() {
                if lang.reference(c.ty()) && wanted(c).is_some() {
                    out.insert(c.start());
                }
                inner.extend(c.children());
            }
            continue;
        }
        if lang.reference(ty) {
            if let Some(name) = wanted(n) {
                if around
                    .iter()
                    .any(|s| declared.get(s).is_some_and(|d| d.contains(name)))
                {
                    out.insert(n.start());
                }
            }
            continue;
        }
        if n.id != root.id && lang.scope(ty).is_some() {
            around.push(n.id as usize);
            stack.push((n, true));
        }
        for c in n.children().into_iter().rev() {
            stack.push((c, false));
        }
    }
    Some(out)
}

// An import, an export list or re-export, or `export default NAME`: module
// statements that name bindings without reading them.
fn declares_module_names(n: Node) -> bool {
    match n.ty() {
        b"import_statement" => true,
        b"export_statement" => {
            n.field(b"source").is_some()
                || n.children().into_iter().any(|c| c.ty() == b"export_clause")
                || n.field(b"value").is_some_and(|v| v.ty() == b"identifier")
        }
        _ => false,
    }
}

#[derive(Clone, Copy)]
enum Level {
    // The innermost scope, a block.
    Block,
    // The innermost function scope, for a JavaScript `var`.
    Function,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Js,
    Go,
    Java,
    CSharp,
}

fn parse(file: &File, lang: Lang) -> Option<Tree> {
    let src = &file.content;
    let masked;
    let (grammar, input): (*const c_void, &[u8]) = unsafe {
        match lang {
            Lang::Js => return js_scopes::Scan::parse_tree(file, None),
            Lang::Go => (tree_sitter_go(), src),
            Lang::Java => {
                masked = mask::java(src);
                (tree_sitter_java(), &masked)
            }
            Lang::CSharp => {
                masked = mask::csharp(src);
                (tree_sitter_c_sharp(), &masked)
            }
        }
    };
    Parser::new(grammar).parse(input)
}

impl Lang {
    fn of(file: &File) -> Option<Self> {
        Some(match file.language.as_str() {
            "JavaScript" | "TypeScript" | "Vue" => Self::Js,
            "Go" => Self::Go,
            "Java" => Self::Java,
            "C#" => Self::CSharp,
            _ => return None,
        })
    }

    // Whether a node opens a scope, and whether that scope is a function's.
    fn scope(self, ty: &[u8]) -> Option<bool> {
        let function = match self {
            Self::Js => matches!(
                ty,
                b"function_declaration"
                    | b"generator_function_declaration"
                    | b"function_expression"
                    | b"function"
                    | b"generator_function"
                    | b"arrow_function"
                    | b"method_definition"
            ),
            Self::Go => matches!(
                ty,
                b"function_declaration" | b"method_declaration" | b"func_literal"
            ),
            Self::Java => matches!(
                ty,
                b"method_declaration" | b"constructor_declaration" | b"lambda_expression"
            ),
            Self::CSharp => matches!(
                ty,
                b"method_declaration"
                    | b"constructor_declaration"
                    | b"local_function_statement"
                    | b"lambda_expression"
                    | b"anonymous_method_expression"
            ),
        };
        if function {
            return Some(true);
        }
        let block = match self {
            Self::Js => matches!(
                ty,
                b"statement_block"
                    | b"for_statement"
                    | b"for_in_statement"
                    | b"catch_clause"
                    | b"switch_body"
                    | b"class_static_block"
            ),
            Self::Go => matches!(
                ty,
                b"block"
                    | b"if_statement"
                    | b"for_statement"
                    | b"expression_switch_statement"
                    | b"type_switch_statement"
                    | b"select_statement"
                    | b"expression_case"
                    | b"type_case"
                    | b"default_case"
                    | b"communication_case"
            ),
            Self::Java => matches!(
                ty,
                b"block"
                    | b"for_statement"
                    | b"enhanced_for_statement"
                    | b"catch_clause"
                    | b"try_with_resources_statement"
                    | b"switch_block"
            ),
            Self::CSharp => matches!(
                ty,
                b"block"
                    | b"for_statement"
                    | b"foreach_statement"
                    | b"catch_clause"
                    | b"using_statement"
                    | b"switch_section"
            ),
        };
        block.then_some(false)
    }

    fn reference(self, ty: &[u8]) -> bool {
        match self {
            // A pattern's shorthand name is its own declaration site.
            Self::Js => matches!(
                ty,
                b"identifier"
                    | b"shorthand_property_identifier"
                    | b"shorthand_property_identifier_pattern"
            ),
            _ => ty == b"identifier",
        }
    }

    // Bindings a node makes in the scopes around it, seen before the node
    // opens its own scope: a variable, function or class declaration.
    fn outer(self, n: Node, bind: &mut dyn FnMut(Node, Level)) {
        let ty = n.ty();
        match self {
            Self::Js => match ty {
                b"lexical_declaration" | b"variable_declaration" => {
                    let level = if ty == b"variable_declaration" {
                        Level::Function
                    } else {
                        Level::Block
                    };
                    for d in n.children() {
                        if d.ty() == b"variable_declarator" {
                            if let Some(name) = d.field(b"name") {
                                bind(name, level);
                            }
                        }
                    }
                }
                b"function_declaration"
                | b"generator_function_declaration"
                | b"class_declaration"
                | b"abstract_class_declaration" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block);
                    }
                }
                _ => {}
            },
            Self::Go => match ty {
                b"short_var_declaration" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block);
                    }
                }
                b"var_spec" | b"const_spec" => {
                    for c in n.children() {
                        if c.ty() == b"identifier" {
                            bind(c, Level::Block);
                        }
                    }
                }
                b"range_clause" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block);
                    }
                }
                _ => {}
            },
            Self::Java => {
                if ty == b"local_variable_declaration" {
                    for d in n.children() {
                        if d.ty() == b"variable_declarator" {
                            if let Some(name) = d.field(b"name") {
                                bind(name, Level::Block);
                            }
                        }
                    }
                }
            }
            Self::CSharp => match ty {
                b"local_declaration_statement" => {
                    for v in n.children() {
                        if v.ty() == b"variable_declaration" {
                            for d in v.children() {
                                if d.ty() == b"variable_declarator" {
                                    if let Some(name) = d.field(b"name").or_else(|| {
                                        d.children().into_iter().find(|c| c.ty() == b"identifier")
                                    }) {
                                        bind(name, Level::Block);
                                    }
                                }
                            }
                        }
                    }
                }
                b"declaration_expression" | b"local_function_statement" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block);
                    }
                }
                _ => {}
            },
        }
    }

    // Bindings a scope node makes inside itself: parameters, a catch
    // parameter, a loop variable, a function expression's own name.
    fn own(self, n: Node, bind: &mut dyn FnMut(Node, Level)) {
        let ty = n.ty();
        let params = |n: Node, bind: &mut dyn FnMut(Node, Level)| {
            for key in [&b"parameters"[..], b"parameter"] {
                if let Some(p) = n.field(key) {
                    bind(p, Level::Block);
                }
            }
        };
        match self {
            Self::Js => match ty {
                b"function_expression" | b"function" | b"generator_function" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block);
                    }
                    params(n, bind);
                }
                b"function_declaration"
                | b"generator_function_declaration"
                | b"arrow_function"
                | b"method_definition" => params(n, bind),
                b"catch_clause" => {
                    if let Some(p) = n.field(b"parameter") {
                        bind(p, Level::Block);
                    }
                }
                b"for_in_statement" if n.field(b"kind").is_some() => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block);
                    }
                }
                _ => {}
            },
            Self::Go => {
                if matches!(
                    ty,
                    b"function_declaration" | b"method_declaration" | b"func_literal"
                ) {
                    for key in [&b"receiver"[..], b"parameters", b"result"] {
                        if let Some(list) = n.field(key) {
                            for p in list.children() {
                                if matches!(
                                    p.ty(),
                                    b"parameter_declaration" | b"variadic_parameter_declaration"
                                ) {
                                    for c in p.children() {
                                        if c.ty() == b"identifier" {
                                            bind(c, Level::Block);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Self::Java => match ty {
                b"method_declaration" | b"constructor_declaration" | b"lambda_expression" => {
                    params(n, bind)
                }
                b"catch_clause" => {
                    for c in n.children() {
                        if c.ty() == b"catch_formal_parameter" {
                            if let Some(name) = c.field(b"name") {
                                bind(name, Level::Block);
                            }
                        }
                    }
                }
                b"enhanced_for_statement" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block);
                    }
                }
                b"try_with_resources_statement" => {
                    if let Some(list) = n.field(b"resources") {
                        for r in list.children() {
                            if let Some(name) = r.field(b"name") {
                                bind(name, Level::Block);
                            }
                        }
                    }
                }
                _ => {}
            },
            Self::CSharp => match ty {
                b"method_declaration"
                | b"constructor_declaration"
                | b"local_function_statement"
                | b"lambda_expression"
                | b"anonymous_method_expression" => {
                    params(n, bind);
                    for c in n.children() {
                        if matches!(c.ty(), b"parameter_list" | b"implicit_parameter") {
                            bind(c, Level::Block);
                        }
                    }
                }
                b"catch_clause" => {
                    for c in n.children() {
                        if c.ty() == b"catch_declaration" {
                            if let Some(name) = c.field(b"name") {
                                bind(name, Level::Block);
                            }
                        }
                    }
                }
                b"foreach_statement" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block);
                    }
                }
                _ => {}
            },
        }
    }

    // The binding identifiers of a declaration target: a name, a parameter
    // list, or a destructuring pattern at any depth. Default values and
    // types are uses, never bindings.
    fn pattern(self, n: Node, out: &mut Vec<Node>) {
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            match n.ty() {
                b"identifier"
                | b"shorthand_property_identifier_pattern"
                | b"implicit_parameter" => out.push(n),
                b"pair_pattern" => stack.extend(n.field(b"value")),
                b"assignment_pattern" | b"object_assignment_pattern" => {
                    stack.extend(n.field(b"left"))
                }
                b"required_parameter" | b"optional_parameter" => stack.extend(n.field(b"pattern")),
                b"formal_parameter"
                | b"parameter"
                | b"spread_parameter"
                | b"variable_declarator"
                    if self != Self::Js =>
                {
                    stack.extend(n.field(b"name").or_else(|| {
                        n.children()
                            .into_iter()
                            .rev()
                            .find(|c| c.ty() == b"identifier")
                    }))
                }
                b"object_pattern"
                | b"array_pattern"
                | b"rest_pattern"
                | b"formal_parameters"
                | b"parameter_list"
                | b"inferred_parameters"
                | b"expression_list"
                | b"tuple_pattern" => stack.extend(n.children()),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden_in(language: &str, path: &str, src: &str, name: &str) -> Vec<usize> {
        let file = File {
            path: path.into(),
            language: language.into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let names = HashSet::from([name]);
        let mut out: Vec<_> = hidden(&file, &names).unwrap().into_iter().collect();
        out.sort();
        out
    }

    // The byte offsets of every whole-word `name` in `src` from line `from`.
    fn uses_on(src: &str, name: &str, lines: &[usize]) -> Vec<usize> {
        let mut out = Vec::new();
        let mut offset = 0;
        for (i, line) in src.split_inclusive('\n').enumerate() {
            if lines.contains(&(i + 1)) {
                for (at, _) in line.match_indices(name) {
                    let b = line.as_bytes();
                    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
                    if (at == 0 || !word(b[at - 1]))
                        && !b.get(at + name.len()).copied().is_some_and(word)
                    {
                        out.push(offset + at);
                    }
                }
            }
            offset += line.len();
        }
        out
    }

    #[test]
    fn javascript_binding_forms_hide_and_controls_stay_free() {
        let src = "const LIMIT = 1;\n\
function p(LIMIT) { return LIMIT; }\n\
function d({ a: { LIMIT } }) { return LIMIT; }\n\
function l() { { let LIMIT = 2; use(LIMIT); } return LIMIT; }\n\
function v() { if (x) { var LIMIT = 2; } return LIMIT; }\n\
function f() { function LIMIT() {} return LIMIT; }\n\
function c() { class LIMIT {} return LIMIT; }\n\
function t() { try { x(); } catch (LIMIT) { return LIMIT; } }\n\
function o(o) { const { a: { LIMIT } } = o; return LIMIT; }\n\
const q = (LIMIT) => LIMIT;\n\
function r() { for (const LIMIT of xs) { use(LIMIT); } return LIMIT; }\n\
const s = (xs) => xs.concat([LIMIT]);\n\
const u = (x) => f([LIMIT], { a: 1 });\n\
function w() { return { LIMIT }; }\n";
        let got = hidden_in("JavaScript", "a.js", src, "LIMIT");
        // Line 4's return, line 11's return and lines 12 to 14 read the constant.
        let mut want = uses_on(src, "LIMIT", &[2, 3, 5, 6, 7, 8, 9, 10]);
        let l4 = uses_on(src, "LIMIT", &[4]);
        want.extend(&l4[..2]);
        let l11 = uses_on(src, "LIMIT", &[11]);
        want.extend(&l11[..2]);
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn go_java_and_csharp_binding_forms_hide() {
        let go = "package m\n\nconst LIMIT = 1\n\nfunc p(LIMIT int) int { return LIMIT }\nfunc s() int { LIMIT := 2; return LIMIT }\nfunc g() int {\n\tvar (\n\t\tLIMIT int\n\t)\n\treturn LIMIT\n}\nfunc r(xs []int) { for _, LIMIT := range xs { use(LIMIT) } }\nfunc free() int { return LIMIT }\n";
        let got = hidden_in("Go", "m.go", go, "LIMIT");
        let want = uses_on(go, "LIMIT", &[5, 6, 9, 11, 13]);
        assert_eq!(got, want);

        let java = "class Box {\n  static final int LIMIT = 3;\n  int p(int LIMIT) { return LIMIT; }\n  int l() { int LIMIT = 2; return LIMIT; }\n  int e(int[] xs) { for (int LIMIT : xs) { return LIMIT; } return 0; }\n  int c() { try { x(); } catch (Exception LIMIT) { return 1; } return LIMIT; }\n  int read() { return LIMIT; }\n}\n";
        let got = hidden_in("Java", "Box.java", java, "LIMIT");
        let mut want = uses_on(java, "LIMIT", &[3, 4, 5]);
        want.push(uses_on(java, "LIMIT", &[6])[0]);
        want.sort();
        assert_eq!(got, want);

        let cs = "class Box {\n  const int Limit = 3;\n  int P(int Limit) { return Limit; }\n  int L() { var Limit = 2; return Limit; }\n  int F(int[] xs) { foreach (var Limit in xs) { return Limit; } return 0; }\n  int Read() { return Limit; }\n}\n";
        let got = hidden_in("C#", "Box.cs", cs, "Limit");
        let want = uses_on(cs, "Limit", &[3, 4, 5]);
        assert_eq!(got, want);
    }

    // Nested arrays open no scope: the walk visits each node a fixed number
    // of times, however deep or long the literal is.
    #[test]
    fn nested_array_literals_cost_one_visit_per_node() {
        let mut src = String::from("const X = 1;\nexport const T = [");
        for _ in 0..20000 {
            src.push_str("[X],");
        }
        src.push_str("];\n");
        let file = File {
            path: "t.ts".into(),
            language: "TypeScript".into(),
            content: src.into_bytes(),
            ..Default::default()
        };
        let names = HashSet::from(["X"]);
        VISITS.with(|v| v.set(0));
        assert!(hidden(&file, &names).unwrap().is_empty());
        let nodes = VISITS.with(|v| v.get());
        // Two passes, each visiting every node once.
        assert!(nodes <= 2 * 4 * 20000 + 64, "{nodes} visits");
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
