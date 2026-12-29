//! Identifier uses that a local binding hides, read from the parse tree. A
//! constant read must name the module-level binding, so a parameter, a local
//! declaration at any pattern depth, a function or class declaration, or a
//! catch parameter of the same name in a scope around the use hides it.
//!
//! Two linear passes over the tree. The first records, for every scope, the
//! names declared in it and from which byte each is in force: the whole
//! scope for a parameter, and for JavaScript, whose `let` and `const` hide
//! even earlier uses in their block, and Python, whose assignments make a
//! name local to the whole function; from the end of the declaration in Go,
//! and from the declared name in Java and C#. A Python class body runs in
//! order, so its names are in force from the end of the statement that binds
//! them, and only in the body itself: its methods do not see them. The
//! second pass walks the uses with the stack of the scopes around them that
//! declare anything. Scopes nested deeper than the walk limit are not
//! entered.
use super::*;
use std::collections::{HashMap, HashSet};

// How deep the walks follow nested scopes, as the other scope walks do.
const DEPTH: usize = LIMIT as usize;

/// The start offsets of identifiers whose name `wanted` accepts and that a
/// local binding hides, including the declaring identifiers themselves,
/// and, in JavaScript and TypeScript, the names an import or an export list
/// declares rather than reads (`export default LIMIT` too). Empty when the
/// language has no rules here; None when the file does not parse within
/// `timeout_us`, the relation phase's scope budget.
#[cfg(test)]
pub(crate) fn hidden(
    file: &File,
    wanted: &dyn Fn(&str) -> bool,
    timeout_us: Option<u64>,
) -> Option<HashSet<usize>> {
    scope(file, wanted, timeout_us).map(|s| s.hidden)
}

/// What the scope table reads from one file.
pub(crate) struct Scope {
    /// The uses a local binding hides, as `hidden` returns them.
    pub(crate) hidden: HashSet<usize>,
    /// The start offsets of identifiers in expression position, the only
    /// places a constant can be read: not an attribute name, a property
    /// key, a label, a type position, a member name after `.`, a call's
    /// name, a named argument or an object initializer's member. None when
    /// the language has no rules here.
    pub(crate) reads: Option<HashSet<usize>>,
}

/// As `hidden`, with the identifiers in expression position.
pub(crate) fn scope(
    file: &File,
    wanted: &dyn Fn(&str) -> bool,
    timeout_us: Option<u64>,
) -> Option<Scope> {
    let Some(lang) = Lang::of(file) else {
        return Some(Scope {
            hidden: HashSet::new(),
            reads: None,
        });
    };
    let src = &file.content;
    let tree = parse(file, lang, timeout_us)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let name_of = |n: Node| std::str::from_utf8(n.text(src)).ok().filter(|t| wanted(t));
    // Pass 1: the names each scope declares, and from which byte.
    let mut declared: HashMap<usize, HashMap<&str, usize>> = HashMap::new();
    // The declaring identifiers themselves, which never read anything.
    let mut sites = HashSet::new();
    // Module-level declaring identifiers, which no scope holds: never
    // reads, though no local binding hides them.
    let mut top_sites = HashSet::new();
    // Names a Python function declares `global` or `nonlocal`, which its
    // assignments do not make local.
    let mut freed: Vec<(usize, &str)> = Vec::new();
    let mut scopes: Vec<Node> = Vec::new();
    let mut functions: Vec<usize> = Vec::new();
    // Each node with its parent, so no lookup walks down from the root.
    let mut stack = vec![(root, false, None::<Node>)];
    while let Some((n, exit, parent)) = stack.pop() {
        #[cfg(test)]
        VISITS.with(|v| v.set(v.get() + 1));
        if exit {
            if functions.last() == Some(&(scopes.len() - 1)) {
                functions.pop();
            }
            scopes.pop();
            continue;
        }
        let scope = lang.scope(n.ty());
        if lang == Lang::Python && matches!(n.ty(), b"global_statement" | b"nonlocal_statement") {
            if let Some(&i) = functions.last() {
                for c in n.children() {
                    if let Some(name) = name_of(c).filter(|_| c.ty() == b"identifier") {
                        freed.push((scopes[i].id as usize, name));
                    }
                }
            }
        }
        let mut bind =
            |target: Node, level: Level, from: usize, scopes: &[Node], functions: &[usize]| {
                let into = match level {
                    Level::Block => scopes.last(),
                    Level::Function => functions.last().map(|&i| &scopes[i]),
                };
                // A declaring name never reads, at module level too.
                if into.is_none() {
                    let mut found = Vec::new();
                    lang.pattern(target, &mut found);
                    top_sites.extend(
                        found
                            .into_iter()
                            .filter(|f| name_of(*f).is_some())
                            .map(|f| f.start()),
                    );
                }
                if let Some(s) = into {
                    // A class body binds a name once the statement has run.
                    let from = if lang.class(s.ty()) {
                        from.max(n.end())
                    } else {
                        from
                    };
                    let mut found = Vec::new();
                    lang.pattern(target, &mut found);
                    for (site, name) in found
                        .into_iter()
                        .filter_map(|f| Some((f.start(), name_of(f)?)))
                    {
                        sites.insert(site);
                        let at = declared
                            .entry(s.id as usize)
                            .or_default()
                            .entry(name)
                            .or_insert(from);
                        *at = (*at).min(from);
                    }
                }
            };
        lang.outer(n, parent, &mut |t, l, from| {
            bind(t, l, from, &scopes, &functions)
        });
        if n.id != root.id {
            if let Some(function) = scope {
                if scopes.len() >= DEPTH {
                    continue;
                }
                scopes.push(n);
                if function {
                    functions.push(scopes.len() - 1);
                }
                stack.push((n, true, parent));
                lang.own(n, &mut |t, l, from| bind(t, l, from, &scopes, &functions));
                // A C# `set`, `init`, `add` or `remove` accessor reads its
                // implicit `value` parameter.
                if lang == Lang::CSharp && n.ty() == b"accessor_declaration" {
                    let head = n.field(b"body").map_or(n.end(), |b| b.start());
                    let keyword = src[n.start()..head]
                        .split(|b: &u8| !(b.is_ascii_alphanumeric() || *b == b'_'))
                        .any(|w| matches!(w, b"set" | b"init" | b"add" | b"remove"));
                    if keyword && wanted("value") {
                        declared
                            .entry(n.id as usize)
                            .or_default()
                            .insert("value", 0);
                    }
                }
            }
        }
        for c in n.children().into_iter().rev() {
            stack.push((c, false, Some(n)));
        }
    }
    for (scope, name) in freed {
        if let Some(d) = declared.get_mut(&scope) {
            d.remove(name);
        }
    }
    // Pass 2: each use against the declaring scopes around it.
    let mut reads = HashSet::new();
    let mut declaring = sites.clone();
    declaring.extend(top_sites);
    let mut out = sites;
    // Each declaring scope, the count of function scopes around a use in
    // it, and whether it is a class body, which only its own body sees.
    struct Enclosing<'a> {
        names: &'a HashMap<&'a str, usize>,
        level: usize,
        class: bool,
        outer_iterable: Option<std::ops::Range<usize>>,
    }
    let mut around = Vec::<Enclosing>::new();
    let mut depth = 0usize;
    let mut functions = 0usize;
    // Go composite-literal keys whose literal type does not show them to be
    // values, and the Java anonymous class bodies around a use, where a
    // bare name may be a member the class inherits.
    let mut keys = HashSet::new();
    let mut anonymous = 0usize;
    // Each node with its parent and grandparent, so no lookup walks down
    // from the root.
    let mut stack = vec![(root, 0u8, None::<Node>, None::<Node>)];
    while let Some((n, exit, parent, grand)) = stack.pop() {
        #[cfg(test)]
        VISITS.with(|v| v.set(v.get() + 1));
        // Bit 1 closes a scope, 2 one that declared something, 4 a
        // function's, 8 leaves an anonymous class body.
        if exit > 0 {
            if exit & 8 != 0 {
                anonymous -= 1;
                continue;
            }
            depth -= 1;
            if exit & 2 != 0 {
                around.pop();
            }
            if exit & 4 != 0 {
                functions -= 1;
            }
            continue;
        }
        let ty = n.ty();
        if lang == Lang::Go && ty == b"literal_value" {
            // Map, array and slice keys are values; a struct's, a named
            // type's or an elided type's may be field names.
            let values = parent.is_some_and(|p| {
                p.ty() == b"composite_literal"
                    && p.field(b"type").is_some_and(|t| {
                        matches!(
                            t.ty(),
                            b"map_type"
                                | b"array_type"
                                | b"slice_type"
                                | b"implicit_length_array_type"
                        )
                    })
            });
            if !values {
                for k in n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"keyed_element")
                {
                    #[cfg(test)]
                    VISITS.with(|v| v.set(v.get() + 1));
                    if let Some(key) = k
                        .children()
                        .first()
                        .and_then(|e| e.children().first().copied())
                    {
                        keys.insert(key.start());
                    }
                }
            }
        }
        if lang == Lang::Java
            && ty == b"class_body"
            && parent.is_some_and(|p| p.ty() == b"object_creation_expression")
        {
            anonymous += 1;
            stack.push((n, 8, parent, grand));
        }
        if lang == Lang::Js && declares_module_names(n) {
            let mut inner = vec![n];
            while let Some(c) = inner.pop() {
                #[cfg(test)]
                VISITS.with(|v| v.set(v.get() + 1));
                if lang.reference(c.ty()) && name_of(c).is_some() {
                    out.insert(c.start());
                }
                inner.extend(c.children());
            }
            continue;
        }
        if lang.reference(ty) {
            if let Some(name) = name_of(n) {
                let at = n.start();
                if !declaring.contains(&at)
                    && anonymous == 0
                    && !keys.contains(&at)
                    && lang.expression(n, parent, grand)
                {
                    reads.insert(at);
                }
                if around.iter().any(|scope| {
                    (!scope.class || scope.level == functions)
                        && !scope
                            .outer_iterable
                            .as_ref()
                            .is_some_and(|r| r.contains(&at))
                        && scope.names.get(name).is_some_and(|&from| from <= at)
                }) {
                    out.insert(at);
                }
            }
            continue;
        }
        if let Some(function) = lang.scope(ty).filter(|_| n.id != root.id) {
            if depth >= DEPTH {
                continue;
            }
            depth += 1;
            let mut exit = 1;
            if function {
                functions += 1;
                exit |= 4;
            }
            if let Some(d) = declared.get(&(n.id as usize)) {
                // Only the first iterable of a comprehension executes
                // outside its scope, even when the target has the same name.
                let outer_iterable = if lang == Lang::Python && !function {
                    n.children()
                        .into_iter()
                        .find(|c| c.ty() == b"for_in_clause")
                        .and_then(|c| c.field(b"right"))
                        .map(|expr| expr.start()..expr.end())
                } else {
                    None
                };
                around.push(Enclosing {
                    names: d,
                    level: functions,
                    class: lang.class(ty),
                    outer_iterable,
                });
                exit |= 2;
            }
            stack.push((n, exit, parent, grand));
        }
        for c in n.children().into_iter().rev() {
            stack.push((c, 0, Some(n), parent));
        }
    }
    let reads = Some(reads);
    Some(Scope { hidden: out, reads })
}

// The names a C# variable declaration declares, each from its name.
fn csharp_declarators(v: Node, bind: &mut dyn FnMut(Node, Level, usize)) {
    for d in v.children() {
        if d.ty() == b"variable_declarator" {
            if let Some(name) = d
                .field(b"name")
                .or_else(|| d.children().into_iter().find(|c| c.ty() == b"identifier"))
            {
                bind(name, Level::Block, name.start());
            }
        }
    }
}

// Where a loop's body starts, from which its variable is in force.
fn body_start(n: Node) -> usize {
    n.field(b"body").map_or(n.end(), |b| b.start())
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
    // The innermost function scope: a JavaScript `var`, a Python local.
    Function,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Js,
    Go,
    Java,
    CSharp,
    Python,
}

/// The package a Go file's `package` clause names, read from its tree:
/// None when the parse runs out of `timeout_us`, Some(None) when the file
/// names no package.
pub(crate) fn go_package(file: &File, timeout_us: Option<u64>) -> Option<Option<String>> {
    if file.language != "Go" {
        return Some(None);
    }
    let tree = parse(file, Lang::Go, timeout_us)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let name = root
        .children()
        .into_iter()
        .find(|n| n.ty() == b"package_clause")
        .and_then(|clause| clause.children().into_iter().next())
        .and_then(|name| std::str::from_utf8(name.text(&file.content)).ok())
        .map(str::to_owned);
    Some(name)
}

/// The file's tree as the scope table reads it, for Go, JavaScript,
/// TypeScript, Vue, Java and C#; None for another language or a parse that
/// runs out of `timeout_us`.
pub(super) fn tree(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
    let lang = Lang::of(file).filter(|l| *l != Lang::Python)?;
    parse(file, lang, timeout_us)
}

/// A Python file's tree, or None when it runs out of `timeout_us`.
pub(super) fn python_tree(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
    parse(file, Lang::Python, timeout_us)
}

fn parse(file: &File, lang: Lang, timeout_us: Option<u64>) -> Option<Tree> {
    let src = &file.content;
    let masked;
    let (grammar, input): (*const c_void, &[u8]) = unsafe {
        match lang {
            Lang::Js => return js_scopes::Scan::parse_tree(file, timeout_us),
            Lang::Go => (tree_sitter_go(), src),
            Lang::Python => (tree_sitter_python(), src),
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
    let mut parser = Parser::new(grammar);
    if let Some(micros) = timeout_us {
        // Tree-sitter reads zero as unlimited, even for an expired budget.
        unsafe { ts_parser_set_timeout_micros(parser.0, micros.max(1)) };
    }
    parser.parse(input)
}

impl Lang {
    fn of(file: &File) -> Option<Self> {
        Some(match file.language.as_str() {
            "JavaScript" | "TypeScript" | "Vue" => Self::Js,
            "Go" => Self::Go,
            "Java" => Self::Java,
            "C#" => Self::CSharp,
            "Python" => Self::Python,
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
                    | b"accessor_declaration"
            ),
            Self::Python => matches!(ty, b"function_definition" | b"lambda" | b"class_definition"),
        };
        if function {
            return Some(true);
        }
        let block = match self {
            // A class expression's name is bound inside the class only.
            Self::Js => matches!(
                ty,
                b"statement_block"
                    | b"for_statement"
                    | b"for_in_statement"
                    | b"catch_clause"
                    | b"switch_body"
                    | b"class_static_block"
                    | b"class"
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
                    | b"switch_expression_arm"
                    | b"query_expression"
            ),
            Self::Python => matches!(
                ty,
                b"list_comprehension"
                    | b"set_comprehension"
                    | b"dictionary_comprehension"
                    | b"generator_expression"
            ),
        };
        block.then_some(false)
    }

    // Whether an identifier stands in expression position, where a value is
    // read, by the node and field that hold it.
    fn expression(self, n: Node, parent: Option<Node>, grand: Option<Node>) -> bool {
        let Some(parent) = parent else {
            return true;
        };
        let is = |field: &[u8]| parent.field(field).is_some_and(|c| c.id == n.id);
        let first = || parent.children().first().is_some_and(|c| c.id == n.id);
        match self {
            // Labels, keys, members and attribute names are other node kinds;
            // a pattern's shorthand name binds.
            // `typeof X` in a type names a type, not a run-time read.
            Self::Js => {
                n.ty() != b"shorthand_property_identifier_pattern"
                    && !matches!(
                        parent.ty(),
                        b"jsx_opening_element"
                            | b"jsx_closing_element"
                            | b"jsx_self_closing_element"
                            | b"type_query"
                    )
            }
            // Composite literal keys are decided at their literal.
            Self::Go => true,
            Self::Java => match parent.ty() {
                b"field_access" => !is(b"field"),
                b"method_invocation" => !is(b"name"),
                b"labeled_statement" | b"break_statement" | b"continue_statement" => false,
                b"marker_annotation" | b"annotation" => !is(b"name"),
                b"method_reference" => first(),
                _ => true,
            },
            Self::CSharp => {
                if is(b"type") || is(b"returns") {
                    return false;
                }
                match parent.ty() {
                    b"member_access_expression" => !is(b"name"),
                    b"invocation_expression" => !is(b"function"),
                    // `F(Limit: 2)` names a parameter.
                    b"argument" => !is(b"name"),
                    // `{ Limit: 3 }` in a property pattern and `[A(Limit = 2)]`
                    // name members: the key before the pattern or value.
                    b"subpattern" | b"attribute_argument" => {
                        !(first() && parent.children().len() > 1)
                    }
                    b"qualified_name"
                    | b"generic_name"
                    | b"type_argument_list"
                    | b"array_type"
                    | b"nullable_type"
                    | b"pointer_type"
                    | b"ref_type"
                    | b"base_list"
                    | b"type_parameter_constraint"
                    | b"attribute"
                    | b"name_colon"
                    | b"name_equals"
                    | b"labeled_statement"
                    | b"goto_statement"
                    | b"tuple_element"
                    | b"typeof_expression" => false,
                    // `new T { Limit = 1 }` and `new { Limit = 1 }` name members.
                    b"assignment_expression" if is(b"left") => {
                        !grand.is_some_and(|p| p.ty() == b"initializer_expression")
                    }
                    b"anonymous_object_creation_expression" => false,
                    _ => true,
                }
            }
            Self::Python => !matches!(parent.ty(), b"global_statement" | b"nonlocal_statement"),
        }
    }

    // Whether a scope is a Python class body.
    fn class(self, ty: &[u8]) -> bool {
        self == Self::Python && ty == b"class_definition"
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
    // opens its own scope, with the byte from which each is in force.
    fn outer(self, n: Node, parent: Option<Node>, bind: &mut dyn FnMut(Node, Level, usize)) {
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
                                bind(name, level, 0);
                            }
                        }
                    }
                }
                // A TypeScript enum or namespace is a value of its name.
                b"function_declaration"
                | b"generator_function_declaration"
                | b"class_declaration"
                | b"abstract_class_declaration"
                | b"enum_declaration"
                | b"internal_module" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block, 0);
                    }
                }
                _ => {}
            },
            // A Go name is in force after its declaration: `n := LIMIT;
            // LIMIT := 2` reads the package constant first.
            Self::Go => match ty {
                b"short_var_declaration" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block, n.end());
                    }
                }
                b"var_spec" | b"const_spec" => {
                    for c in n.children() {
                        if c.ty() == b"identifier" {
                            bind(c, Level::Block, n.end());
                        }
                    }
                }
                b"range_clause" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block, n.end());
                    }
                }
                // `case v := <-ch:` in a select binds in its case.
                b"receive_statement" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block, n.end());
                    }
                }
                _ => {}
            },
            Self::Java => match ty {
                b"local_variable_declaration" => {
                    for d in n.children() {
                        if d.ty() == b"variable_declarator" {
                            if let Some(name) = d.field(b"name") {
                                bind(name, Level::Block, name.start());
                            }
                        }
                    }
                }
                // A pattern variable, `o instanceof Other c`, from its name.
                b"instanceof_expression" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block, name.start());
                    }
                }
                b"type_pattern" | b"record_pattern_component" => {
                    for c in n.children() {
                        if c.ty() == b"identifier" {
                            bind(c, Level::Block, c.start());
                        }
                    }
                }
                _ => {}
            },
            Self::CSharp => match ty {
                b"local_declaration_statement" => {
                    for v in n.children() {
                        if v.ty() == b"variable_declaration" {
                            csharp_declarators(v, bind);
                        }
                    }
                }
                // A `for` initializer or a `using` resource, in force in the
                // statement's own scope.
                b"variable_declaration"
                    if parent.is_some_and(|p| {
                        matches!(p.ty(), b"for_statement" | b"using_statement")
                    }) =>
                {
                    csharp_declarators(n, bind)
                }
                // Pattern, out and deconstruction variables, from the list
                // both scope tables share. A `foreach` target binds from the
                // loop body, below.
                _ if !(n.ty() == b"tuple_pattern"
                    && parent.is_some_and(|p| p.ty() == b"foreach_statement"))
                    && !csharp_patterns::declares(n).is_empty() =>
                {
                    for name in csharp_patterns::declares(n) {
                        bind(name, Level::Block, name.start());
                    }
                }
                // A local function is callable anywhere in its block.
                b"local_function_statement" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block, 0);
                    }
                }
                _ => {}
            },
            // An assignment anywhere in a Python function makes the name
            // local to all of it, as do nested definitions and loop targets;
            // in a class body, from the end of the statement.
            Self::Python => match ty {
                // An import binds its alias, or the first name it imports,
                // as a local of the function around it.
                b"import_statement" | b"import_from_statement" => {
                    let module = n.field(b"module_name").map(|m| m.id);
                    for c in n.children() {
                        if Some(c.id) == module {
                            continue;
                        }
                        let name = match c.ty() {
                            b"aliased_import" => c.field(b"alias"),
                            b"dotted_name" => {
                                c.children().into_iter().find(|i| i.ty() == b"identifier")
                            }
                            _ => None,
                        };
                        if let Some(name) = name {
                            bind(name, Level::Function, 0);
                        }
                    }
                }
                b"assignment" | b"augmented_assignment" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Function, 0);
                    }
                }
                // `with cm as name`, `except E as name` and `name := value`
                // bind too.
                b"as_pattern" => {
                    if let Some(alias) = n.field(b"alias").or_else(|| {
                        let parts = n.children();
                        parts
                            .iter()
                            .copied()
                            .find(|c| c.ty() == b"as_pattern_target")
                            .or_else(|| parts.into_iter().rev().find(|c| c.ty() == b"identifier"))
                    }) {
                        for c in std::iter::once(alias).chain(alias.children()) {
                            if c.ty() == b"identifier" {
                                bind(c, Level::Function, 0);
                            }
                        }
                    }
                }
                b"except_clause" => {
                    if let Some(name) = n.field(b"alias") {
                        bind(name, Level::Function, 0);
                    }
                }
                // A match capture: a pattern that is one bare name, a
                // keyword pattern's value, a splat, or a case's `as` name.
                // A dotted name is a value pattern.
                b"case_pattern" | b"keyword_pattern" | b"splat_pattern" => {
                    for c in n.children() {
                        let name = match c.ty() {
                            b"dotted_name" if n.ty() != b"splat_pattern" => {
                                let parts = c.children();
                                (parts.len() == 1).then(|| parts[0])
                            }
                            b"identifier" if n.ty() == b"splat_pattern" => Some(c),
                            _ => None,
                        };
                        if let Some(name) = name.filter(|p| p.ty() == b"identifier") {
                            bind(name, Level::Function, 0);
                        }
                    }
                }
                b"named_expression" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Function, 0);
                    }
                }
                b"for_in_clause" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block, 0);
                    }
                }
                b"for_statement" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Function, 0);
                    }
                }
                b"function_definition" | b"class_definition" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Function, 0);
                    }
                }
                _ => {}
            },
        }
    }

    // Bindings a scope node makes inside itself, in force for all of it:
    // parameters, a catch parameter, a loop variable, a function
    // expression's own name.
    fn own(self, n: Node, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();
        let params = |n: Node, bind: &mut dyn FnMut(Node, Level, usize)| {
            for key in [&b"parameters"[..], b"parameter"] {
                if let Some(p) = n.field(key) {
                    bind(p, Level::Block, 0);
                }
            }
        };
        match self {
            Self::Js => match ty {
                b"function_expression" | b"function" | b"generator_function" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block, 0);
                    }
                    params(n, bind);
                }
                b"function_declaration"
                | b"generator_function_declaration"
                | b"arrow_function"
                | b"method_definition" => params(n, bind),
                b"catch_clause" => {
                    if let Some(p) = n.field(b"parameter") {
                        bind(p, Level::Block, 0);
                    }
                }
                b"class" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block, 0);
                    }
                }
                // `var` binds for the whole function, `let` and `const` for
                // the loop.
                b"for_in_statement" if n.field(b"kind").is_some() => {
                    let level = if n.field(b"kind").is_some_and(|k| k.ty() == b"var") {
                        Level::Function
                    } else {
                        Level::Block
                    };
                    if let Some(left) = n.field(b"left") {
                        bind(left, level, 0);
                    }
                }
                _ => {}
            },
            Self::Go => {
                // `switch v := x.(type)` binds v in every case.
                if ty == b"type_switch_statement" {
                    if let Some(alias) = n.field(b"alias") {
                        bind(alias, Level::Block, alias.end());
                    }
                }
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
                                            bind(c, Level::Block, 0);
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
                                bind(name, Level::Block, 0);
                            }
                        }
                    }
                }
                // The iterable is read before the loop variable exists.
                b"enhanced_for_statement" => {
                    if let Some(name) = n.field(b"name") {
                        bind(name, Level::Block, body_start(n));
                    }
                }
                b"try_with_resources_statement" => {
                    if let Some(list) = n.field(b"resources") {
                        for r in list.children() {
                            if let Some(name) = r.field(b"name") {
                                bind(name, Level::Block, name.start());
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
                            bind(c, Level::Block, 0);
                        }
                    }
                }
                b"catch_clause" => {
                    for c in n.children() {
                        if c.ty() == b"catch_declaration" {
                            if let Some(name) = c.field(b"name") {
                                bind(name, Level::Block, 0);
                            }
                        }
                    }
                }
                b"foreach_statement" => {
                    if let Some(left) = n.field(b"left") {
                        bind(left, Level::Block, body_start(n));
                    }
                }
                _ => {}
            },
            Self::Python => {
                if matches!(ty, b"function_definition" | b"lambda") {
                    params(n, bind);
                }
            }
        }
    }

    // The binding identifiers of a declaration target: a name, a parameter
    // list, or a destructuring pattern at any depth. Default values and
    // types are uses, never bindings.
    fn pattern(self, n: Node, out: &mut Vec<Node>) {
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            match n.ty() {
                // The TypeScript and TSX grammars name a class with a type
                // identifier; JSX files parse with the TSX grammar.
                b"identifier"
                | b"type_identifier"
                | b"shorthand_property_identifier_pattern"
                | b"implicit_parameter" => out.push(n),
                b"pair_pattern" => stack.extend(n.field(b"value")),
                b"assignment_pattern" | b"object_assignment_pattern" => {
                    stack.extend(n.field(b"left"))
                }
                b"required_parameter" | b"optional_parameter" => stack.extend(n.field(b"pattern")),
                b"default_parameter" | b"typed_default_parameter" => stack.extend(n.field(b"name")),
                b"typed_parameter" | b"list_splat_pattern" | b"dictionary_splat_pattern" => {
                    stack.extend(n.children().into_iter().find(|c| c.ty() == b"identifier"))
                }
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
                | b"parameters"
                | b"lambda_parameters"
                | b"inferred_parameters"
                | b"expression_list"
                | b"pattern_list"
                | b"tuple_pattern"
                | b"list_pattern" => stack.extend(n.children()),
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
        let mut out: Vec<_> = hidden(&file, &|n| n == name, None)
            .unwrap()
            .into_iter()
            .collect();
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

    // A `with` alias, an `except` alias and a walrus target bind in their
    // function.
    #[test]
    fn python_with_except_and_walrus_bind_in_their_function() {
        let src = "def tracked(f):\n    return f\n\ndef w(cm):\n    with cm as tracked:\n        @tracked\n        def a():\n            pass\n\ndef e():\n    try:\n        pass\n    except ValueError as tracked:\n        @tracked\n        def b():\n            pass\n\ndef n(x):\n    if (tracked := x):\n        @tracked\n        def c():\n            pass\n\ndef plain():\n    @tracked\n    def d():\n        pass\n";
        let got = hidden_in("Python", "a.py", src, "tracked");
        // Line 25 reads the module function.
        let want = uses_on(src, "tracked", &[5, 6, 13, 14, 19, 20]);
        assert_eq!(got, want);
    }

    // Match captures bind in their function; a dotted value pattern does not.
    #[test]
    fn python_match_captures_bind_in_their_function() {
        let src = "def tracked(f):\n    return f\n\ndef m(x):\n    match x:\n        case {\"d\": tracked}:\n            @tracked\n            def a():\n                pass\n\ndef plain(x):\n    match x:\n        case mod.tracked:\n            pass\n    @tracked\n    def b():\n        pass\n";
        let got = hidden_in("Python", "a.py", src, "tracked");
        // Line 15 reads the module function: line 13 is a value pattern.
        let want = uses_on(src, "tracked", &[6, 7]);
        assert_eq!(got, want);
    }

    // A function-local import binds for the whole function; a module-level
    // one binds nothing here.
    #[test]
    fn python_local_imports_bind_in_their_function() {
        let src = "import os\ndef tracked(f):\n    return f\n\ndef outer():\n    from functools import lru_cache as tracked\n    @tracked\n    def inner():\n        pass\n\ndef plain():\n    @tracked\n    def inner():\n        pass\n";
        let got = hidden_in("Python", "a.py", src, "tracked");
        // Line 6 declares the alias and line 7 reads it; line 12 reads the
        // module function.
        let want = uses_on(src, "tracked", &[6, 7]);
        assert_eq!(got, want);
    }

    // A `var` loop variable binds for the whole function.
    #[test]
    fn javascript_var_loop_variables_bind_for_the_function() {
        let src = "const LIMIT = 1;\nfunction f(xs) { for (var LIMIT of xs) {} return LIMIT; }\nfunction g(xs) { for (let LIMIT of xs) {} return LIMIT; }\n";
        let got = hidden_in("JavaScript", "a.js", src, "LIMIT");
        let mut want = uses_on(src, "LIMIT", &[2]);
        want.push(uses_on(src, "LIMIT", &[3])[0]);
        want.sort();
        assert_eq!(got, want);
    }

    // A name a function declares global or nonlocal stays the outer one,
    // whatever the function later assigns to it.
    #[test]
    fn python_global_and_nonlocal_names_stay_outer() {
        let src = "def tracked(f):\n    return f\n\n\ndef outer():\n    global tracked\n\n    @tracked\n    def inner():\n        pass\n    tracked = inner\n\n\ndef shadow():\n    @tracked\n    def inner():\n        pass\n    tracked = inner\n\n\ndef enclosing():\n    tracked = 1\n\n    def middle():\n        nonlocal tracked\n\n        @tracked\n        def inner():\n            pass\n        tracked = inner\n";
        let got = hidden_in("Python", "a.py", src, "tracked");
        // Line 8 reads the module function; line 15 a local of `shadow`,
        // lines 25 and 27 the local of `enclosing`. Lines 11, 18, 22 and 30
        // assign.
        let want = uses_on(src, "tracked", &[11, 15, 18, 22, 25, 27, 30]);
        assert_eq!(got, want);
    }

    // The package clause is read from the tree, past comments and a
    // byte-order mark.
    #[test]
    fn go_package_comes_from_the_tree() {
        let read = |src: &str| {
            let file = File {
                path: "p.go".into(),
                language: "Go".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            go_package(&file, None).unwrap()
        };
        assert_eq!(
            read("// doc\n/* more */\npackage p_test\n").as_deref(),
            Some("p_test")
        );
        assert_eq!(read("\u{feff}package p\n").as_deref(), Some("p"));
        assert_eq!(read("func f() {}\n"), None);
        // A parse out of time is told apart from a file with no clause.
        let mut big = String::from("package p\n");
        for i in 0..20000 {
            big.push_str(&format!("func f{i}() {{}}\n"));
        }
        let file = File {
            path: "p.go".into(),
            language: "Go".into(),
            content: big.into_bytes(),
            ..Default::default()
        };
        assert_eq!(go_package(&file, Some(1)), None);
    }

    // A select case's receive and a type switch's alias bind in their case.
    #[test]
    fn go_receive_and_type_switch_aliases_hide() {
        let go = "package m\n\nconst Limit = 1\n\nfunc r(ch chan int) int {\n\tselect {\n\tcase Limit := <-ch:\n\t\treturn Limit\n\t}\n\treturn Limit\n}\n\nfunc s(x any) any {\n\tswitch Limit := x.(type) {\n\tcase int:\n\t\treturn Limit\n\t}\n\treturn Limit\n}\n";
        let got = hidden_in("Go", "m.go", go, "Limit");
        // Lines 10 and 18 read the constant after each statement.
        let want = uses_on(go, "Limit", &[7, 8, 14, 16]);
        assert_eq!(got, want);
    }

    // A setter's implicit `value` hides a constant of that name; a getter
    // has none.
    #[test]
    fn csharp_setters_bind_their_implicit_value() {
        let cs = "class C {\n  const int value = 1;\n  int P {\n    get { return value; }\n    set { Use(value); }\n  }\n  event System.Action E { add { Use(value); } remove { Use(value); } }\n}\n";
        let got = hidden_in("C#", "C.cs", cs, "value");
        let want = uses_on(cs, "value", &[5, 7]);
        assert_eq!(got, want);
    }

    // A loop variable is not in force in the iterable it ranges over, nor a
    // resource in the resources before it.
    #[test]
    fn java_and_csharp_loop_variables_start_at_the_body() {
        let java = "class Box {\n  static final int LIMIT = 3;\n  void e() {\n    for (int LIMIT : new int[]{LIMIT}) {\n      use(LIMIT);\n    }\n  }\n  void t() throws Exception {\n    try (Res a = open(LIMIT); Res LIMIT = open(2)) {\n      use(LIMIT);\n    }\n  }\n}\n";
        let got = hidden_in("Java", "Box.java", java, "LIMIT");
        let l4 = uses_on(java, "LIMIT", &[4]);
        let l9 = uses_on(java, "LIMIT", &[9]);
        let mut want = vec![l4[0], l9[1]];
        want.extend(uses_on(java, "LIMIT", &[5, 10]));
        want.sort();
        assert_eq!(got, want);

        let cs = "class Box {\n  const int LIMIT = 3;\n  void e() {\n    foreach (var LIMIT in new[] { LIMIT }) {\n      Use(LIMIT);\n    }\n  }\n  void f() {\n    for (int LIMIT = 0; LIMIT < 3; LIMIT++) {}\n    using (var LIMIT = Open()) { Use(LIMIT); }\n    Use(LIMIT);\n  }\n}\n";
        let got = hidden_in("C#", "Box.cs", cs, "LIMIT");
        // Line 11 reads the constant after the loop and the using.
        let l4 = uses_on(cs, "LIMIT", &[4]);
        let mut want = vec![l4[0]];
        want.extend(uses_on(cs, "LIMIT", &[5, 9, 10]));
        assert_eq!(got, want);
    }

    // A class body binds in order and only for itself; a function's locals
    // reach its nested functions.
    #[test]
    fn python_class_bodies_bind_in_order_and_only_for_themselves() {
        let src = "def log(f):\n    return f\n\n\nclass C:\n    @log\n    def log(self):\n        pass\n\n    def m(self):\n        @log\n        def inner():\n            pass\n\n    @log\n    def n(self):\n        pass\n\n\ndef outer(log):\n    def nested():\n        return log\n";
        let got = hidden_in("Python", "a.py", src, "log");
        // Line 7 and line 20 declare; line 15 runs after the method `log`;
        // line 22 reads `outer`'s parameter. Lines 6 and 11 read the module
        // function.
        let want = uses_on(src, "log", &[7, 15, 20, 22]);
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

    // Deciding expression positions reads each node's parent from the walk
    // itself: no lookup walks down from the root, however deep the source.
    #[test]
    fn expression_positions_need_no_parent_lookups() {
        let depth = 2000;
        let cases = [
            (
                "JavaScript",
                "a.js",
                format!(
                    "const Y = 1;\nconst x = {}Y{};\n",
                    "[".repeat(depth),
                    ", Y]".repeat(depth)
                ),
            ),
            (
                "Go",
                "m.go",
                format!(
                    "package m\n\nconst Y = 1\n\nvar x = {}Y{}\n",
                    "f(".repeat(depth),
                    ", Y)".repeat(depth)
                ),
            ),
            (
                "Java",
                "A.java",
                format!(
                    "class A {{ static final int Y = 1; int x = {}Y{}; }}\n",
                    "f(".repeat(depth),
                    ", Y)".repeat(depth)
                ),
            ),
            (
                "C#",
                "A.cs",
                format!(
                    "class A {{ const int Y = 1; int x = {}Y{}; }}\n",
                    "F(".repeat(depth),
                    ", Y)".repeat(depth)
                ),
            ),
        ];
        for (language, path, src) in cases {
            let file = File {
                path: path.into(),
                language: language.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            super::super::extra::PARENT_CALLS.with(|c| c.set(0));
            VISITS.with(|v| v.set(0));
            let scope = scope(&file, &|n| n == "Y", None).unwrap();
            assert!(scope.reads.is_some_and(|r| r.len() > depth), "{language}");
            assert_eq!(
                super::super::extra::PARENT_CALLS.with(|c| c.get()),
                0,
                "{language}"
            );
            // Two passes, each visiting a node and closing its scopes.
            let visits = VISITS.with(|v| v.get());
            assert!(visits < 2 * 8 * (depth + 16) * 2, "{language}: {visits}");
        }
    }

    // The walk inside a module statement and the scan of a literal's keys
    // count as visits, and stay one per node.
    #[test]
    fn module_statements_and_literal_keys_cost_one_visit_per_node() {
        let n = 20000;
        let names: Vec<String> = (0..n).map(|i| format!("X{i}")).collect();
        let js = format!("export {{ {} }};\n", names.join(", "));
        let keys: Vec<String> = (0..n).map(|i| format!("K{i}: 1")).collect();
        let go = format!("package m\n\nvar s = S{{{}}}\n", keys.join(", "));
        for (language, path, src) in [("JavaScript", "a.js", js), ("Go", "m.go", go)] {
            let file = File {
                path: path.into(),
                language: language.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            VISITS.with(|v| v.set(0));
            let _ = scope(&file, &|_| true, None).unwrap();
            let visits = VISITS.with(|v| v.get());
            assert!(visits <= 2 * 6 * n + 64, "{language}: {visits}");
        }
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
        VISITS.with(|v| v.set(0));
        assert!(hidden(&file, &|n| n == "X", None).unwrap().is_empty());
        let nodes = VISITS.with(|v| v.get());
        // Two passes, each visiting every node once.
        assert!(nodes <= 2 * 4 * 20000 + 64, "{nodes} visits");
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
