//! The code of a file in which only real calls with a receiver can be read.
//! The syntax tree decides: comments and the text of strings, regular
//! expressions and heredocs are blanked (the code of an interpolation stays),
//! and every member operator (`.`, `::`, `->`) that is not the operator of a
//! call with a receiver is blanked, so `Widget.tally(` survives only where
//! the tree has that call. A top-level statement that holds a syntax error is
//! blanked whole. Offsets and line breaks are unchanged.
use super::*;

// Byte layout of the top-level scan. The family specifies which call
// heads to keep and how an alternate view must be prepared.
#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub(super) callee: fn(Node) -> Option<Node>,
    pub(super) name: Option<&'static [u8]>,
    pub(super) mask: Option<fn(&str, &[u8]) -> Vec<u8>>,
    pub(super) php_strings: bool,
    pub(super) generic_calls: bool,
}

impl Policy {
    pub(super) const fn new(callee: fn(Node) -> Option<Node>) -> Self {
        Self {
            callee,
            name: None,
            mask: None,
            php_strings: false,
            generic_calls: false,
        }
    }
}

pub(super) fn navigation(n: Node) -> Option<Node> {
    (n.ty() == b"call_expression")
        .then(|| n.children().into_iter().next())?
        .filter(|f| f.ty() == b"navigation_expression")
}

pub(super) fn field(n: Node) -> Option<Node> {
    (n.ty() == b"call_expression")
        .then(|| {
            n.field(b"function")
                .or_else(|| n.children().into_iter().next())
        })?
        .filter(|f| f.ty() == b"field_expression")
}

// PHP's declaration and scope views both replace enum constants with
// synthetic cases. Restore the same parser input before applying the
// blanking map. The unmodified source remains the change-key input.
fn projected_input(file: &File) -> std::borrow::Cow<'_, [u8]> {
    let src = &file.content;
    if file.language == "PHP" && src.windows(4).any(|s| s.eq_ignore_ascii_case(b"enum")) {
        return mask::php(src).into();
    }
    src.as_slice().into()
}

// Only blanking changes between these two views. Keep one bit per source
// byte until the ordered reader needs to reconstruct its scan buffer.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Mask(Box<[u8]>);

pub(super) fn project(file: &mut File, tree: &Tree, policy: Policy) {
    let src = projected_input(file);
    let text = from_tree(tree, policy, &src);
    let mut bits = vec![0u8; src.len().div_ceil(8)];
    for (i, (before, after)) in src.iter().zip(text).enumerate() {
        if *before != after {
            bits[i / 8] |= 1 << (i % 8);
        }
    }
    file.facts.get_or_insert_with(Default::default).receivers = Some(Mask(bits.into_boxed_slice()));
}

pub(crate) fn read(file: &File) -> Option<Vec<u8>> {
    let src = &file.content;
    if let Some(Mask(bits)) = file.facts.as_ref().and_then(|f| f.receivers.as_ref()) {
        let mut out = projected_input(file).into_owned();
        for (i, b) in out.iter_mut().enumerate() {
            if bits[i / 8] & (1 << (i % 8)) != 0 {
                *b = b' ';
            }
        }
        return Some(out);
    }
    let path = &file.path;
    let policy = families::lookup(&file.language)?.1.receivers?;
    let (lang, grammar) = grammar_for(&file.language, path, false, false)?;
    let masked = match policy.mask {
        Some(mask) => std::borrow::Cow::Owned(mask(path, src)),
        None => module_sites::masked(lang, src),
    };
    if masked.len() != src.len() {
        return None;
    }
    let mut parser = Parser::new(grammar);
    let tree = parser.parse(&masked)?;
    Some(from_tree(&tree, policy, &masked))
}

fn from_tree(tree: &Tree, policy: Policy, src: &[u8]) -> Vec<u8> {
    let root = unsafe { ts_tree_root_node(tree.0) };
    // The output starts from the bytes the tree was read from: a language
    // mask can blank a construct the grammar cannot read (Swift multi-line
    // strings), and the tree's literal then covers only what is left.

    let mut out = src.to_vec();
    let mut keep = vec![false; src.len()];
    visit(root, policy, src, &mut out, &mut keep);
    for (i, b) in out.iter_mut().enumerate() {
        if !matches!(*b, b'.' | b':' | b'-' | b'>' | b'?' | b'&') || !operator_byte(src, i) {
            continue;
        }
        // A safe-navigation mark (`&.`, `?.`, `?->`) reads as the plain
        // operator; any operator outside a call with a receiver is blanked.
        if !keep[i] || matches!(*b, b'?' | b'&') {
            *b = b' ';
        }
    }
    // Code in a statement the parser could not read is not guessed at.
    for n in root.children() {
        if n.has_error() || n.ty() == b"ERROR" {
            blank(&mut out, n.start(), n.end());
        }
    }
    out
}

// A byte of a member operator in code: `.`, `&.`, `?.`, `::`, `->`, `?->`.
fn operator_byte(src: &[u8], i: usize) -> bool {
    let at = |j: usize| src.get(j).copied().unwrap_or(0);
    match at(i) {
        b'.' => !(at(i + 1).is_ascii_digit() && i > 0 && at(i - 1).is_ascii_digit()),
        b':' => at(i + 1) == b':' || (i > 0 && at(i - 1) == b':'),
        b'-' => at(i + 1) == b'>',
        b'>' => i > 0 && at(i - 1) == b'-',
        b'?' => matches!(at(i + 1), b'.' | b'-'),
        b'&' => at(i + 1) == b'.',
        _ => false,
    }
}

fn blank(out: &mut [u8], start: usize, end: usize) {
    let len = out.len();
    for b in &mut out[start.min(len)..end.min(len)] {
        if *b != b'\n' && *b != b'\r' {
            *b = b' ';
        }
    }
}

fn comment(ty: &[u8]) -> bool {
    ty.windows(7).any(|w| w == b"comment")
}

// String-like literals whose text is not code.
fn literal(ty: &[u8]) -> bool {
    let has = |s: &[u8]| ty.windows(s.len()).any(|w| w == s);
    (has(b"string") || has(b"regex") || has(b"heredoc") || has(b"nowdoc")) && !interpolation(ty)
}

// The code inside a string: `#{...}`, `${...}`, `\(...)`, `{...}`, `$(...)`.
fn interpolation(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"interpolation"
            | b"interpolated_expression"
            | b"interpolated_identifier"
            | b"interpolation_expression"
            | b"string_interpolation"
    )
}

// The walk is iterative: deeply nested sources must not exhaust the stack.
// A node is read as code, or (inside a literal) searched for the code of
// its interpolations.
fn visit(root: Node, policy: Policy, src: &[u8], out: &mut [u8], keep: &mut [bool]) {
    let mut stack = vec![(root, 0usize, false)];
    while let Some((n, depth, in_literal)) = stack.pop() {
        if depth >= LIMIT as usize {
            continue;
        }
        if in_literal {
            for c in n.children() {
                let php_code = policy.php_strings
                    && n.ty() == b"encapsed_string"
                    && !literal(c.ty())
                    && !matches!(
                        c.ty(),
                        b"escape_sequence" | b"string_content" | b"string_value"
                    );
                if php_code {
                    out[c.start()..c.end()].copy_from_slice(&src[c.start()..c.end()]);
                    stack.push((c, depth + 1, false));
                } else if interpolation(c.ty()) {
                    // Only the expressions: a delimiter such as `#{` would
                    // read as a comment to the resolver's own masking.
                    for e in c.children() {
                        out[e.start()..e.end()].copy_from_slice(&src[e.start()..e.end()]);
                        stack.push((e, depth + 2, false));
                    }
                } else {
                    stack.push((c, depth + 1, true));
                }
            }
            continue;
        }
        let ty = n.ty();
        if comment(ty) {
            blank(out, n.start(), n.end());
            continue;
        }
        if literal(ty) {
            blank(out, n.start(), n.end());
            stack.push((n, depth + 1, true));
            continue;
        }
        if policy.generic_calls {
            if let Some((name, generics, dot_end)) = swift_generic_call(n) {
                blank(out, generics.0, generics.1);
                for b in &mut keep[name..dot_end] {
                    *b = true;
                }
            }
        }
        if let Some(callee) = (policy.callee)(n) {
            // Generic arguments of a type receiver, as in `Box<Int>.make()`,
            // are not part of the name the call is resolved by.
            if policy.generic_calls {
                if let Some(args) = callee.find(&[b"type_arguments"]) {
                    blank(out, args.start(), args.end());
                }
            }
            // Only the receiver, the operator and the method name: arguments
            // are read on their own.
            let name = policy.name.and_then(|key| callee.field(key));
            let end = name.map_or(callee.end(), |n| n.end()).min(keep.len());
            for b in &mut keep[callee.start()..end] {
                *b = true;
            }
        }
        stack.extend(n.children().into_iter().map(|c| (c, depth + 1, false)));
    }
}

#[path = "../lang/swift/receiver_view.rs"]
mod swift_receiver_view;
use self::swift_receiver_view::swift_generic_call;

#[cfg(test)]
mod tests {
    // Deeply nested sources must not exhaust a small thread stack (the
    // Windows default is 1 MiB), as a recursive walk did.
    #[test]
    fn deep_nesting_fits_a_small_stack() {
        let depth = 6000;
        let src = format!("x = {}1{}\nw.go()\n", "(".repeat(depth), ")".repeat(depth));
        let ruby = format!("x = {}1{}\nW.go\n", "[".repeat(depth), "]".repeat(depth));
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                for (lang, path, text) in [("Python", "a.py", &src), ("Ruby", "a.rb", &ruby)] {
                    let out = super::read(&crate::model::File {
                        path: path.into(),
                        language: lang.into(),
                        content: text.as_bytes().to_vec(),
                        ..Default::default()
                    });
                    assert!(out.is_some_and(|o| o.len() == text.len()), "{lang}");
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
