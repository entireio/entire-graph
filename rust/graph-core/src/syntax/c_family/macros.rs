//! Arguments of a file's own declaration macros. A macro argument is a token
//! sequence, not an expression, so `DECL(make, void, void *, int *)` reads to
//! the grammar as a call with incomplete products, and the error can swallow
//! the declaration that follows. Everything here is decided from parse trees:
//! the file's `#define` and `#undef` nodes in source order, the macro body
//! parsed as a declaration, and each argument parsed as a parameter type.
//! Only an argument whose parameter the body uses as a type alone is masked,
//! so an argument that stands for a value keeps its parse error.
use super::*;
use std::collections::HashMap;
use std::ops::Range;

// Tokens in source order. Comments are dropped, and a string or character
// literal is one token, so neither can open or split an argument.
enum Token {
    Leaf(Range<usize>),
    // A function-like macro defined here, with the parameters its body uses
    // only as types, when the body is a declaration.
    Define(usize, Vec<u8>, Option<Types>),
    Undefine(usize, Vec<u8>),
}

// Per parameter, whether the body uses it only as a type. The last flag of a
// variadic macro covers every argument from its position on.
struct Types {
    params: Vec<bool>,
    variadic: bool,
}

impl Types {
    fn masks(&self, index: usize) -> bool {
        let last = self.params.len().saturating_sub(1);
        let index = if self.variadic {
            index.min(last)
        } else {
            index
        };
        self.params.get(index) == Some(&true)
    }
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
                    let types = n
                        .field(b"value")
                        .and_then(|value| type_parameters(n, value, src, grammar));
                    out.push(Token::Define(n.start(), name.text(src).to_vec(), types));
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
        // Nothing the preprocessor removes is defined or used.
        stack.extend(
            children
                .into_iter()
                .rev()
                .filter(|c| !test.contains(&c.start()) && !disabled(n, *c, src)),
        );
    }
}

fn parse_clean(grammar: *const c_void, snippet: &[u8]) -> Option<Tree> {
    let tree = Parser::new(grammar).parse(snippet)?;
    (!unsafe { ts_tree_root_node(tree.0) }.has_error()).then_some(tree)
}

// The macro body parsed alone must be one declaration whose declarator chain
// ends at one of the macro's parameters. Each parameter is then marked when
// every use of it in the body is a type: the type of the declaration or of a
// parameter. A parameter used as a name or value, or not used at all, is not
// marked; so is one used inside an initializer or array size, such as in a
// cast or `sizeof(t)`, which with `t` undeclared parses as an expression.
fn type_parameters(def: Node, value: Node, src: &[u8], grammar: *const c_void) -> Option<Types> {
    // The body names the arguments of `...` as `__VA_ARGS__`.
    let params: Vec<&[u8]> = def
        .field(b"parameters")?
        .all_children()
        .into_iter()
        .filter_map(|p| match p.ty() {
            b"identifier" => Some(p.text(src)),
            b"..." => Some(&b"__VA_ARGS__"[..]),
            _ => None,
        })
        .collect();
    let variadic = params.last() == Some(&&b"__VA_ARGS__"[..]);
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
            params
                .iter()
                .position(|p| *p == name)
                .filter(|_| declares)?;
            break;
        }
        declares |= n.ty() != b"parenthesized_declarator";
        n = n.field(b"declarator").or_else(|| {
            n.children()
                .into_iter()
                .find(|c| c.ty().ends_with(b"declarator") || c.ty() == b"identifier")
        })?;
    }
    if n.ty() != b"identifier" {
        return None;
    }
    // None: unused so far. A parameter's first non-type use settles it.
    // Everything under an expression or initializer list is a value, even a
    // type inside a cast there. Literals hold no parameters.
    let mut uses: Vec<Option<bool>> = vec![None; params.len()];
    let mut stack = vec![(root, root, false)];
    while let Some((parent, n, value)) = stack.pop() {
        let ty = n.ty();
        if matches!(
            ty,
            b"string_literal" | b"char_literal" | b"concatenated_string"
        ) {
            continue;
        }
        let value = value
            || ty.ends_with(b"_expression")
            || matches!(
                ty,
                b"initializer_list" | b"argument_list" | b"bitfield_clause"
            );
        let children = n.all_children();
        if children.is_empty() {
            let name = n.text(&snippet);
            if let Some(i) = params.iter().position(|p| *p == name) {
                let typed = !value
                    && ty == b"type_identifier"
                    && matches!(
                        parent.ty(),
                        b"declaration"
                            | b"parameter_declaration"
                            | b"optional_parameter_declaration"
                            | b"variadic_parameter_declaration"
                    )
                    && parent.field(b"type").is_some_and(|t| t.id == n.id);
                uses[i] = Some(uses[i].unwrap_or(true) && typed);
            }
            continue;
        }
        stack.extend(children.into_iter().map(|c| (n, c, value)));
    }
    Some(Types {
        params: uses.into_iter().map(|u| u == Some(true)).collect(),
        variadic,
    })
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
/// the same bytes before masking hid the preprocessor lines, if it did. Only
/// an argument whose parameter the body uses as a type alone is replaced, so
/// a malformed name or value stays an error, and a call after `#undef` is
/// left to the grammar.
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
        .any(|t| matches!(t, Token::Define(_, _, Some(types)) if types.params.contains(&true)))
    {
        return Vec::new();
    }
    tokens(root, src, grammar, false, &mut all);
    all.sort_by_key(Token::start);
    let mut active = HashMap::<&[u8], &Types>::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        match &all[i] {
            Token::Define(_, name, types) => {
                active.remove(name.as_slice());
                if let Some(types) = types {
                    active.insert(name, types);
                }
            }
            Token::Undefine(_, name) => {
                active.remove(name.as_slice());
            }
            Token::Leaf(name) => {
                let open =
                    matches!(all.get(i + 1), Some(Token::Leaf(r)) if &src[r.clone()] == b"(");
                if let Some(&types) = active.get(&src[name.clone()]).filter(|_| open) {
                    let (args, end) = arguments(&all, i + 2, src);
                    for (index, arg) in args.into_iter().enumerate() {
                        let Some(arg) = arg else { continue };
                        if types.masks(index)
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
