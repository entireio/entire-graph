//! Arguments of a file's own declaration macros. A macro argument is a token
//! sequence, not an expression, so `DECL(make, void, void *, int *)` reads to
//! the grammar as a call with incomplete products, and the error can swallow
//! the declaration that follows. Everything here is decided from parse trees:
//! the file's `#define` and `#undef` nodes in source order, the macro body
//! parsed as a declaration, and each argument parsed as a parameter type.
use super::*;
use std::collections::HashMap;
use std::ops::Range;

// Tokens in source order. Comments are dropped, and a string or character
// literal is one token, so neither can open or split an argument.
enum Token {
    Leaf(Range<usize>),
    // A function-like macro defined here, with the index of the parameter
    // its body declares, when the body is a declaration.
    Define(usize, Vec<u8>, Option<usize>),
    Undefine(usize, Vec<u8>),
}

impl Token {
    fn start(&self) -> usize {
        match self {
            Token::Leaf(r) => r.start,
            Token::Define(at, ..) | Token::Undefine(at, _) => *at,
        }
    }
}

// The leaves of a tree, or with `directives` its macro definitions only.
fn tokens(root: Node, src: &[u8], grammar: *const c_void, directives: bool, out: &mut Vec<Token>) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let ty = n.ty();
        match ty {
            b"comment" => continue,
            b"string_literal" | b"char_literal" | b"concatenated_string" | b"system_lib_string" => {
                if !directives {
                    out.push(Token::Leaf(n.start()..n.end()));
                }
                continue;
            }
            b"preproc_function_def" => {
                if let Some(name) = n.field(b"name").filter(|_| directives) {
                    let binding = n
                        .field(b"value")
                        .and_then(|value| declared_parameter(n, value, src, grammar));
                    out.push(Token::Define(n.start(), name.text(src).to_vec(), binding));
                }
                continue;
            }
            // An object-like redefinition or an #undef ends a macro's scope.
            b"preproc_def" | b"preproc_undef" => {
                if let Some(name) = n.field(b"name").filter(|_| directives) {
                    out.push(Token::Undefine(n.start(), name.text(src).to_vec()));
                }
                continue;
            }
            b"preproc_call" => {
                let undef = n
                    .field(b"directive")
                    .is_some_and(|d| d.text(src).trim_ascii() == b"#undef");
                if let Some(name) = n.field(b"argument").filter(|_| directives && undef) {
                    out.push(Token::Undefine(
                        n.start(),
                        name.text(src).trim_ascii().to_vec(),
                    ));
                }
                continue;
            }
            _ => {}
        }
        let conditional = ty.starts_with(b"preproc_if") || ty.starts_with(b"preproc_el");
        // Nothing in an `#if 0` block is defined; its #else branch is a sibling.
        if ty == b"preproc_if"
            && n.field(b"condition")
                .is_some_and(|c| c.text(src).trim_ascii() == b"0")
        {
            if let Some(alternative) = n.field(b"alternative") {
                stack.push(alternative);
            }
            continue;
        }
        if ty.starts_with(b"preproc_") && !conditional {
            continue;
        }
        // A conditional's own test is not code in the file.
        let test = [n.field(b"condition"), n.field(b"name")]
            .into_iter()
            .flatten()
            .filter(|_| conditional)
            .map(Node::start)
            .collect::<Vec<_>>();
        let children = n.all_children();
        if children.is_empty() {
            if !directives && n.end() > n.start() {
                out.push(Token::Leaf(n.start()..n.end()));
            }
            continue;
        }
        stack.extend(
            children
                .into_iter()
                .rev()
                .filter(|c| !test.contains(&c.start())),
        );
    }
}

fn parse_clean(grammar: *const c_void, snippet: &[u8]) -> Option<Tree> {
    let tree = Parser::new(grammar).parse(snippet)?;
    (!unsafe { ts_tree_root_node(tree.0) }.has_error()).then_some(tree)
}

// The macro body parsed alone must be one declaration whose declarator chain
// ends at one of the macro's parameters. That parameter is the binding.
fn declared_parameter(def: Node, value: Node, src: &[u8], grammar: *const c_void) -> Option<usize> {
    let params: Vec<&[u8]> = def
        .field(b"parameters")?
        .children()
        .into_iter()
        .map(|p| p.text(src).trim_ascii())
        .collect();
    let snippet = [value.text(src).trim_ascii(), b";"].concat();
    let tree = parse_clean(grammar, &snippet)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let [declaration] = root.children()[..] else {
        return None;
    };
    if declaration.ty() != b"declaration" {
        return None;
    }
    let mut n = declaration.field(b"declarator")?;
    // In C++ `f(x);` declares `x` inside parentheses alone. A declaration
    // macro's name sits under a pointer, function, array or initializer.
    let mut declares = false;
    for _ in 0..LIMIT {
        if n.ty() == b"identifier" {
            let name = n.text(&snippet);
            return params.iter().position(|p| *p == name).filter(|_| declares);
        }
        declares |= n.ty() != b"parenthesized_declarator";
        n = n.field(b"declarator").or_else(|| {
            n.children()
                .into_iter()
                .find(|c| c.ty().ends_with(b"declarator") || c.ty() == b"identifier")
        })?;
    }
    None
}

// An argument is a pointer type when it parses as the type of an unnamed
// parameter. `a * b` names a parameter, so it is not taken for a type.
fn pointer_type(arg: &[u8], grammar: *const c_void) -> bool {
    let snippet = [&b"void f("[..], arg, b");"].concat();
    let Some(tree) = parse_clean(grammar, &snippet) else {
        return false;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let Some(params) = root
        .children()
        .first()
        .and_then(|d| d.field(b"declarator"))
        .and_then(|f| f.field(b"parameters"))
    else {
        return false;
    };
    matches!(
        &params.children()[..],
        [p] if p.ty() == b"parameter_declaration"
            && p.field(b"declarator").is_some_and(|d| d.ty() == b"abstract_pointer_declarator")
    )
}

/// Byte ranges of pointer-type arguments to the file's own declaration
/// macros, each to be replaced by one identifier. `directives` is a tree of
/// the same bytes before masking hid the preprocessor lines, if it did. The
/// argument the body declares keeps its spelling, so a malformed name stays
/// an error, and a call after `#undef` is left to the grammar.
pub(in crate::syntax) fn type_arguments(
    root: Node,
    src: &[u8],
    grammar: *const c_void,
    directives: Option<(Node, &[u8])>,
) -> Vec<Range<usize>> {
    let mut all = Vec::new();
    let (directive_root, directive_src) = directives.unwrap_or((root, src));
    tokens(directive_root, directive_src, grammar, true, &mut all);
    if !all
        .iter()
        .any(|t| matches!(t, Token::Define(_, _, Some(_))))
    {
        return Vec::new();
    }
    tokens(root, src, grammar, false, &mut all);
    all.sort_by_key(Token::start);
    let mut active = HashMap::<&[u8], usize>::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        match &all[i] {
            Token::Define(_, name, binding) => {
                active.remove(name.as_slice());
                if let Some(binding) = binding {
                    active.insert(name, *binding);
                }
            }
            Token::Undefine(_, name) => {
                active.remove(name.as_slice());
            }
            Token::Leaf(name) => {
                let open =
                    matches!(all.get(i + 1), Some(Token::Leaf(r)) if &src[r.clone()] == b"(");
                if let Some(&binding) = active.get(&src[name.clone()]).filter(|_| open) {
                    let (args, end) = arguments(&all, i + 2, src);
                    for (index, arg) in args.into_iter().enumerate() {
                        let Some(arg) = arg else { continue };
                        if index != binding
                            && src[arg.clone()].contains(&b'*')
                            && pointer_type(&src[arg.clone()], grammar)
                        {
                            out.push(arg);
                        }
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

// Top-level arguments of a call whose "(" precedes `start`, and the index
// after its ")". An empty argument keeps its position as None, and an
// unbalanced call yields no arguments.
fn arguments(all: &[Token], start: usize, src: &[u8]) -> (Vec<Option<Range<usize>>>, usize) {
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut current: Option<Range<usize>> = None;
    for (i, token) in all.iter().enumerate().skip(start) {
        let Token::Leaf(r) = token else {
            return (Vec::new(), i);
        };
        match &src[r.clone()] {
            b"(" | b"[" | b"{" => depth += 1,
            b")" if depth == 0 => {
                if current.is_some() || !args.is_empty() {
                    args.push(current);
                }
                return (args, i + 1);
            }
            b")" | b"]" | b"}" => depth = depth.saturating_sub(1),
            b"," if depth == 0 => {
                args.push(current.take());
                continue;
            }
            b";" => return (Vec::new(), i),
            _ => {}
        }
        current = Some(current.map_or(r.clone(), |c| c.start..r.end));
    }
    (Vec::new(), all.len())
}

/// Replaces each range by one identifier, keeping offsets and line breaks.
pub(in crate::syntax) fn apply(masked: &mut [u8], ranges: &[Range<usize>]) {
    for range in ranges {
        let mut first = true;
        for b in &mut masked[range.clone()] {
            if !matches!(*b, b'\r' | b'\n') {
                *b = if first { b'T' } else { b' ' };
                first = false;
            }
        }
    }
}
