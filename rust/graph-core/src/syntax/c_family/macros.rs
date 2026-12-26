//! Arguments of a file's own declaration macros. A macro argument is a token
//! sequence, not an expression, so `DECL(make, void, void *, int *)` reads to
//! the grammar as a call with incomplete products, and the error can swallow
//! the declaration that follows. Everything here is decided from parse trees:
//! the file's `#define` and `#undef` nodes in source order, the macro body
//! parsed as a declaration, and each argument parsed as a parameter type.
//! Only an argument whose parameter the body uses as a type alone is masked,
//! so an argument that stands for a value keeps its parse error. A call is
//! recovered only when it is a whole item where a declaration may stand and
//! every definition that may be in effect there accepts its argument count
//! and takes a type in the same positions.
use super::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

// Tokens in source order. Comments are dropped, and a string or character
// literal is one token, so neither can open or split an argument.
enum Token {
    Leaf(Range<usize>),
    // A function-like macro defined here, with the parameters its body uses
    // only as types, when the body is a declaration.
    Define(usize, Vec<u8>, Option<Types>),
    Undefine(usize, Vec<u8>),
    // A conditional the preprocessor keeps: it opens, each branch starts
    // with what is known of its condition, and it closes after `#endif`.
    // The body of a branch the preprocessor removes is not visited.
    Open(usize),
    Branch(usize, Condition),
    Close(usize),
}

// What is known of a branch's condition. `#else` is taken when reached.
#[derive(Clone, Copy, PartialEq)]
enum Condition {
    Taken,
    Skipped,
    Unknown,
}

// Per parameter, whether the body uses it only as a type. The last flag of a
// variadic macro covers every argument from its position on.
struct Types {
    params: Vec<bool>,
    variadic: bool,
}

impl Types {
    // Whether a call with `args` arguments fits: as many as there are
    // parameters, or for a variadic macro at least the named ones. An empty
    // argument list is one empty argument unless the macro takes none.
    fn fits(&self, args: usize) -> bool {
        let args = if args == 0 {
            self.params.len().min(1)
        } else {
            args
        };
        if self.variadic {
            args + 1 >= self.params.len()
        } else {
            args == self.params.len()
        }
    }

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
            Token::Define(at, ..)
            | Token::Undefine(at, _)
            | Token::Open(at)
            | Token::Branch(at, _)
            | Token::Close(at) => *at,
        }
    }

    // At one offset a conditional closes before the next one opens, and
    // opens before its first branch starts.
    fn order(&self) -> (usize, u8) {
        let rank = match self {
            Token::Close(_) => 0,
            Token::Open(_) => 1,
            Token::Branch(..) => 2,
            _ => 3,
        };
        (self.start(), rank)
    }
}

// The leaves of a tree, or with `directives` its macro definitions and the
// structure of its conditionals.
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
                if let Some(name) = n
                    .field(b"argument")
                    .filter(|_| directives && undef)
                    .and_then(|arg| first_identifier(arg.text(src), grammar))
                {
                    out.push(Token::Undefine(n.start(), name.to_vec()));
                }
                continue;
            }
            _ => {}
        }
        let conditional = ty.starts_with(b"preproc_if") || ty.starts_with(b"preproc_el");
        if ty.starts_with(b"preproc_") && !conditional {
            continue;
        }
        if conditional && directives {
            // The same literal conditions `disabled` decides.
            let condition = match ty {
                b"preproc_else" => Condition::Taken,
                b"preproc_if" | b"preproc_elif" => {
                    match n
                        .field(b"condition")
                        .and_then(|c| literal_condition(c, src))
                    {
                        Some(true) => Condition::Taken,
                        Some(false) => Condition::Skipped,
                        None => Condition::Unknown,
                    }
                }
                _ => Condition::Unknown,
            };
            if ty.starts_with(b"preproc_if") {
                out.push(Token::Open(n.start()));
                out.push(Token::Close(n.end()));
            }
            out.push(Token::Branch(n.start(), condition));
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

// The name a directive argument the grammar reads as one text node starts
// with: the argument parsed alone, its first token past comments and line
// continuations, when that token is an identifier.
fn first_identifier(arg: &[u8], grammar: *const c_void) -> Option<&[u8]> {
    let tree = Parser::new(grammar).parse(arg)?;
    let mut n = unsafe { ts_tree_root_node(tree.0) };
    for _ in 0..LIMIT {
        let children = n.all_children();
        if children.is_empty() {
            return matches!(
                n.ty(),
                b"identifier" | b"type_identifier" | b"primitive_type"
            )
            .then(|| &arg[n.start()..n.end()]);
        }
        n = children
            .into_iter()
            .find(|c| c.ty() != b"comment" && c.end() > c.start())?;
    }
    None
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
    // The body names the arguments of `...` as `__VA_ARGS__`, and those of
    // a named variadic parameter `rest...` as `rest`. The C grammar reads
    // that `...` as an error node, the Objective-C grammar as a token.
    let mut params: Vec<&[u8]> = Vec::new();
    let mut variadic = false;
    let mut named = false;
    for p in def.field(b"parameters")?.all_children() {
        match p.ty() {
            b"identifier" => params.push(p.text(src)),
            b"..." | b"ERROR" if p.text(src) == b"..." => {
                if !named {
                    params.push(b"__VA_ARGS__");
                }
                variadic = true;
            }
            _ => {}
        }
        named = p.ty() == b"identifier";
    }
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
    replay(root, src, grammar, directives).0
}

// At most this many declaration macros are tracked as possibly in effect for
// one name. Past that the name may as well be anything, so calls to it are
// not recovered.
const POSSIBLE: usize = 16;

// Closing a conditional merges each name it changed into the one around it,
// so a change is merged once per enclosing conditional. With conditionals
// nested deeper than this nothing in the file is recovered, which keeps the
// replay linear in the tokens.
const DEPTH: usize = 32;

// The replay takes at most this many steps. Past them nothing in the file is
// recovered, as if it had no declaration macros. Each step is bounded by a
// constant and the steps are linear in the tokens, so only a file far beyond
// any real header reaches this.
const BUDGET: usize = 1 << 26;

// The ranges to mask, and the steps the replay took.
fn replay(
    root: Node,
    src: &[u8],
    grammar: *const c_void,
    directives: Option<(Node, &[u8])>,
) -> (Vec<Range<usize>>, usize) {
    let mut all = Vec::new();
    let (directive_root, directive_src) = directives.unwrap_or((root, src));
    tokens(directive_root, directive_src, grammar, true, &mut all);
    if !all
        .iter()
        .any(|t| matches!(t, Token::Define(_, _, Some(types)) if types.params.contains(&true)))
    {
        return (Vec::new(), all.len());
    }
    tokens(root, src, grammar, false, &mut all);
    all.sort_by_key(Token::order);
    let calls = declaration_calls(root);
    let mut replay = Replay {
        steps: all.len(),
        ..Replay::default()
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        if replay.steps > BUDGET {
            return (Vec::new(), replay.steps);
        }
        replay.steps += 1;
        match &all[i] {
            Token::Define(_, name, types) => {
                replay.set(name, types.as_ref().map(|_| vec![i]));
            }
            Token::Undefine(_, name) => replay.set(name, None),
            Token::Open(_) if replay.frames.len() == DEPTH => {
                return (Vec::new(), replay.steps);
            }
            Token::Open(_) => replay.frames.push(Frame {
                start: replay.undo.len(),
                ..Frame::default()
            }),
            Token::Branch(_, condition) => {
                replay.end_branch();
                if let Some(frame) = replay.frames.last_mut() {
                    frame.counts = *condition != Condition::Skipped && !frame.exhaustive;
                    frame.exhaustive |= *condition == Condition::Taken;
                }
            }
            Token::Close(_) => replay.close(),
            Token::Leaf(name) => {
                let open =
                    matches!(all.get(i + 1), Some(Token::Leaf(r)) if &src[r.clone()] == b"(");
                // Every definition that may be in effect, when each is a
                // declaration macro.
                let definitions = replay
                    .state
                    .get(&src[name.clone()])
                    .filter(|_| open)
                    .and_then(|bound| {
                        replay.steps += bound.len();
                        bound
                            .iter()
                            .map(|&at| definition(&all, at))
                            .collect::<Option<Vec<_>>>()
                    });
                if let Some(definitions) = definitions {
                    let (args, end) = arguments(&all, i + 2, src);
                    replay.steps += end - i;
                    if let Some(args) = args.filter(|_| calls.contains(&name.start)) {
                        out.extend(recovered(&definitions, args, src, grammar));
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    (out, replay.steps)
}

// The start of the macro name of each call that is a whole item where a
// declaration may stand: a file, a linkage block, a block of statements, a
// struct or union body, or the body of an Objective-C interface,
// implementation or protocol, and a conditional or Objective-C wrapper inside
// one. A call inside an expression, a condition, an initializer, another
// call or a statement that is not in a block is left to the grammar.
fn declaration_calls(root: Node) -> HashSet<usize> {
    let mut out = HashSet::new();
    let mut stack = vec![(root, false)];
    while let Some((n, inside)) = stack.pop() {
        let holds = match n.ty() {
            b"translation_unit"
            | b"declaration_list"
            | b"compound_statement"
            | b"field_declaration_list"
            | b"class_interface"
            | b"class_implementation"
            | b"protocol_declaration"
            | b"instance_variables" => true,
            b"preproc_if"
            | b"preproc_ifdef"
            | b"preproc_else"
            | b"preproc_elif"
            | b"preproc_elifdef"
            | b"instance_variable"
            | b"implementation_definition" => inside,
            _ => false,
        };
        for c in n.children() {
            if let Some(at) = declaration_call(c).filter(|_| holds) {
                out.insert(at);
            }
            stack.push((c, holds));
        }
    }
    out
}

// The macro name of an item that is one call: `D(...);` or `D(...) = v;` as
// a statement, or a declaration whose type is the call and which declares
// nothing besides it.
fn declaration_call(item: Node) -> Option<usize> {
    let named = |n: Node| {
        n.children()
            .into_iter()
            .filter(|c| c.ty() != b"comment")
            .collect::<Vec<_>>()
    };
    let name = match item.ty() {
        b"expression_statement" => {
            let [e] = named(item)[..] else {
                return None;
            };
            let call = match e.ty() {
                b"assignment_expression"
                    if e.field(b"operator").is_some_and(|o| o.ty() == b"=") =>
                {
                    e.field(b"left")?
                }
                _ => e,
            };
            (call.ty() == b"call_expression")
                .then(|| call.field(b"function"))
                .flatten()?
        }
        b"declaration" | b"field_declaration" | b"struct_declaration" => {
            // A declarator the grammar inserted as missing is empty.
            let declared = named(item);
            let [t] = declared
                .iter()
                .filter(|c| c.end() > c.start())
                .collect::<Vec<_>>()[..]
            else {
                return None;
            };
            return (t.ty() == b"macro_type_specifier")
                .then(|| declaration_call(*t))
                .flatten();
        }
        b"macro_type_specifier" => *named(item).first()?,
        _ => return None,
    };
    (name.ty() == b"identifier").then(|| name.start())
}

// Per macro name, the declaration macros that may be in effect where the
// replay stands, as indices into the tokens, at most POSSIBLE of them. A name
// not in the map is undefined or may be something else: object-like, a body
// that declares nothing, undefined on some path, or one of too many.
type Bound = Vec<usize>;

// The state is changed in place. Each change made inside a conditional
// records the value it replaced, so ending a branch restores what was in
// effect before it in time proportional to what the branch changed, and
// closing a conditional merges only the names its branches changed.
#[derive(Default)]
struct Replay<'a> {
    state: HashMap<&'a [u8], Bound>,
    // The values changes inside open conditionals replaced, oldest first.
    undo: Vec<(&'a [u8], Option<Bound>)>,
    frames: Vec<Frame<'a>>,
    steps: usize,
}

// One open conditional: where its current branch's changes start in `undo`,
// per name a finished branch that counts changed the union of what those
// branches leave and how many of them changed it, how many such branches
// finished, whether the current branch can be taken, and whether a taken
// branch (`#else` or a true literal) means one always is.
#[derive(Default)]
struct Frame<'a> {
    start: usize,
    after: HashMap<&'a [u8], (Option<Bound>, usize)>,
    branches: usize,
    counts: bool,
    exhaustive: bool,
}

impl<'a> Replay<'a> {
    fn set(&mut self, name: &'a [u8], bound: Option<Bound>) {
        self.steps += 1;
        let old = match bound {
            Some(bound) => self.state.insert(name, bound),
            None => self.state.remove(name),
        };
        if !self.frames.is_empty() {
            self.undo.push((name, old));
        }
    }

    // Ends the innermost conditional's current branch: adds what it leaves
    // to the conditional's result when it counts, then undoes its changes.
    fn end_branch(&mut self) {
        let Some(frame) = self.frames.last_mut() else {
            return;
        };
        let changes = self.undo.split_off(frame.start);
        self.steps += changes.len();
        if frame.counts {
            frame.branches += 1;
            let mut seen = HashSet::new();
            for (name, _) in &changes {
                if !seen.insert(*name) {
                    continue;
                }
                let end = self.state.get(name);
                let joined = match frame.after.remove(name) {
                    Some((after, n)) => (join(after, end, &mut self.steps), n + 1),
                    None => (end.cloned(), 1),
                };
                frame.after.insert(name, joined);
            }
        }
        for (name, old) in changes.into_iter().rev() {
            match old {
                Some(old) => self.state.insert(name, old),
                None => self.state.remove(name),
            };
        }
    }

    // Closes the innermost conditional. A name some path through it leaves
    // unchanged keeps its earlier definitions as possible as well.
    fn close(&mut self) {
        self.end_branch();
        let Some(frame) = self.frames.pop() else {
            return;
        };
        let paths = frame.branches + usize::from(!frame.exhaustive);
        for (name, (bound, changed)) in frame.after {
            let bound = if changed < paths {
                join(bound, self.state.get(name), &mut self.steps)
            } else {
                bound
            };
            self.set(name, bound);
        }
    }
}

// The definitions either side may leave in effect, or None when either may
// leave something else or together they exceed POSSIBLE.
fn join(a: Option<Bound>, b: Option<&Bound>, steps: &mut usize) -> Option<Bound> {
    let (mut a, b) = (a?, b?);
    *steps += a.len() * b.len();
    for &d in b {
        if !a.contains(&d) {
            a.push(d);
        }
    }
    (a.len() <= POSSIBLE).then_some(a)
}

fn definition(all: &[Token], at: usize) -> Option<&Types> {
    match all.get(at) {
        Some(Token::Define(_, _, types)) => types.as_ref(),
        _ => None,
    }
}

// The pointer-type arguments of one call to mask: none unless every
// definition accepts the argument count and takes a type in the same
// positions as the others.
fn recovered(
    definitions: &[&Types],
    args: Vec<Option<Range<usize>>>,
    src: &[u8],
    grammar: *const c_void,
) -> Vec<Range<usize>> {
    let Some((first, rest)) = definitions.split_first() else {
        return Vec::new();
    };
    let agree = definitions.iter().all(|d| d.fits(args.len()))
        && (0..args.len()).all(|index| rest.iter().all(|d| d.masks(index) == first.masks(index)));
    if !agree {
        return Vec::new();
    }
    args.into_iter()
        .enumerate()
        .filter_map(|(index, arg)| arg.filter(|_| first.masks(index)))
        .filter(|arg| src[arg.clone()].contains(&b'*') && pointer_type(&src[arg.clone()], grammar))
        .collect()
}

// Top-level arguments of a call whose "(" precedes `start`, and the index
// after its ")". As in the preprocessor, only parentheses nest, so a comma
// inside braces or brackets separates arguments. An empty argument keeps its
// position as None, `()` has no arguments, and a call that is unbalanced or
// crosses a directive yields None.
fn arguments(
    all: &[Token],
    start: usize,
    src: &[u8],
) -> (Option<Vec<Option<Range<usize>>>>, usize) {
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut current: Option<Range<usize>> = None;
    for (i, token) in all.iter().enumerate().skip(start) {
        let Token::Leaf(r) = token else {
            return (None, i);
        };
        match &src[r.clone()] {
            b"(" => depth += 1,
            b")" if depth == 0 => {
                if current.is_some() || !args.is_empty() {
                    args.push(current);
                }
                return (Some(args), i + 1);
            }
            b")" => depth -= 1,
            b"," if depth == 0 => {
                args.push(current.take());
                continue;
            }
            b";" => return (None, i),
            _ => {}
        }
        current = Some(current.map_or(r.clone(), |c| c.start..r.end));
    }
    (None, all.len())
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

#[cfg(test)]
mod tests {
    use super::*;

    const TYPE: &str = "#define D(name, t) static t *name\n";

    fn steps(grammar: *const c_void, src: &str) -> usize {
        let tree = Parser::new(grammar).parse(src.as_bytes()).unwrap();
        let root = unsafe { ts_tree_root_node(tree.0) };
        replay(root, src.as_bytes(), grammar, None).1
    }

    #[test]
    fn declaration_positions() {
        // Whether the call to D stands where a declaration may, in the
        // tree the grammar gives the source with its error.
        let both = [
            ("D(p, int *);", true),
            ("D(p, int *) = 0;", true),
            ("int f(void) { D(p, int *); return 0; }", true),
            ("int f(int x) { if (x) { D(p, int *); } return 0; }", true),
            ("int f(void) { D(a, int *); D(p, char *); return 0; }", true),
            ("#ifndef H\n#define H\nD(p, int *);\n#endif", true),
            ("#if A\n#elif B\n#else\nD(p, int *);\n#endif", true),
            ("struct S { D(p, int *); int y; };", true),
            ("union U { D(p, int *); };", true),
            ("int f(void) { return D(p, int *); }", false),
            ("int x = D(p, int *);", false),
            ("int f(void) { g(D(p, int *)); return 0; }", false),
            (
                "int f(void) { if (D(p, int *)) return 1; return 0; }",
                false,
            ),
            ("int f(void) { return sizeof(D(p, int *)); }", false),
            ("int f(void) { D(p, int *) + 1; return 0; }", false),
            ("int f(void) { D(p, int *) += 1; return 0; }", false),
            ("int a[D(p, int *)];", false),
            ("int f(void) { for (;;) D(p, int *); }", false),
            (
                "int f(int x) { switch (x) { case 1: D(p, int *); } return 0; }",
                false,
            ),
        ];
        let objc = [
            ("@interface A : B\nD(p, int *);\n@end", true),
            ("@interface A (C)\nD(p, int *);\n@end", true),
            ("@interface A : B { D(p, int *); }\n@end", true),
            ("@implementation A\nD(p, int *);\n@end", true),
            ("@protocol P\nD(p, int *);\n@end", true),
            ("@implementation A\n- (void)m { D(p, int *); }\n@end", true),
            (
                "@implementation A\n- (int)m { return D(p, int *); }\n@end",
                false,
            ),
        ];
        let c = (unsafe { tree_sitter_c() }, &both[..]);
        let o = (
            unsafe { tree_sitter_objc() },
            &[&both[..], &objc[..]].concat()[..],
        );
        for (grammar, cases) in [c, o] {
            for (body, expected) in cases {
                let src = format!("{TYPE}{body}\n");
                let tree = Parser::new(grammar).parse(src.as_bytes()).unwrap();
                let root = unsafe { ts_tree_root_node(tree.0) };
                let at = src.rfind("D(p").unwrap();
                assert_eq!(declaration_calls(root).contains(&at), *expected, "{body}");
            }
        }
    }

    #[test]
    fn replay_steps_grow_linearly() {
        // Each shape with twice the directives takes at most twice the
        // steps, plus a constant.
        let repeat = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<String>();
        let shapes: [(&str, &dyn Fn(usize) -> String); 8] = [
            ("redefined under #ifdef", &|n| {
                format!(
                    "{TYPE}{}D(p, int *);\nint x = ;\n",
                    repeat(n, &|i| format!("#ifdef X{i}\n{TYPE}#endif\n"))
                )
            }),
            ("defined in one branch", &|n| {
                format!(
                    "#ifdef A\n{}#endif\nD(p, int *);\n",
                    repeat(n, &|_| TYPE.into())
                )
            }),
            ("nested #if", &|n| {
                format!(
                    "{}{TYPE}{}D(p, int *);\n",
                    repeat(n, &|i| format!("#ifdef X{i}\n")),
                    repeat(n, &|_| "#endif\n".into())
                )
            }),
            ("nested #if, defined at each level", &|n| {
                format!(
                    "{}{}D(p, int *);\n",
                    repeat(n, &|i| format!("#ifdef X{i}\n{TYPE}")),
                    repeat(n, &|_| "#endif\n".into())
                )
            }),
            ("#undef", &|n| {
                format!(
                    "{TYPE}{}{}D(p, int *);\n",
                    repeat(n, &|_| format!("#undef D\n{TYPE}")),
                    repeat(n, &|i| format!(
                        "#ifdef X{i}\n#undef D\n#else\n{TYPE}#endif\n"
                    ))
                )
            }),
            ("many names in nested conditionals", &|n| {
                format!(
                    "{}{}{}",
                    repeat(n, &|i| format!("#ifdef X{i}\n")),
                    repeat(n, &|i| format!("#define D{i}(name, t) static t *name\n")),
                    repeat(n, &|_| "#endif\n".into())
                )
            }),
            ("many names under one conditional", &|n| {
                format!(
                    "#ifdef A\n{}#endif\n",
                    repeat(n, &|i| format!(
                        "#ifdef X{i}\n#define D{i}(name, t) static t *name\n#endif\n"
                    ))
                )
            }),
            ("many calls", &|n| {
                format!(
                    "{TYPE}{}{}",
                    repeat(15, &|i| format!("#ifdef X{i}\n{TYPE}#endif\n")),
                    repeat(n, &|i| format!("D(p{i}, int *);\n"))
                )
            }),
        ];
        for grammar in unsafe { [tree_sitter_c(), tree_sitter_objc()] } {
            for (shape, src) in &shapes {
                let (small, large) = (steps(grammar, &src(4000)), steps(grammar, &src(8000)));
                assert!(small > 4000, "{shape}: the replay ran ({small} steps)");
                assert!(
                    large <= 2 * small + 1000,
                    "{shape}: {small} steps for 4000, {large} for 8000"
                );
            }
        }
    }
}
