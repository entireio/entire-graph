//! Rust method calls on a value built in the same expression, read from the
//! syntax tree: a struct literal (`Foo {}.bar()`) or an associated call
//! (`Foo::new().bar()`), seen through parentheses and references
//! (`(&Foo::new()).bar()`), also among the tokens of a macro's arguments.
//! `Self` names the type of the enclosing `impl`;
//! inside a trait, or in a function item nested in a body, it names nothing
//! the tree can tell. The declared return type of every function item is
//! read here too, so an associated call's result has the type its
//! declaration names. Only names and byte ranges leave the tree.
use super::*;
use std::ops::Range;

/// How the receiver is built.
#[derive(Debug, PartialEq)]
pub(crate) enum Built {
    /// A struct literal of the type: the receiver is that type.
    Literal,
    /// A call of the type's associated function of this name: the receiver
    /// is whatever that function returns.
    Call(String),
}

#[derive(Debug, PartialEq)]
pub(crate) struct Chain {
    /// The name of the called method.
    pub method: Range<usize>,
    /// The receiver and method name, `Foo::new().bar`, for evidence.
    pub call: Range<usize>,
    /// The last path segment of the type the receiver is built from. For
    /// `Self`, the type of the enclosing `impl`.
    pub ty: String,
    /// Whether the source spelled the type as `Self`.
    pub self_type: bool,
    pub built: Built,
    /// The innermost function item around the call.
    pub function: Option<Range<usize>>,
}

/// The type a function item declares it returns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Returns {
    /// `Self` (or `&Self`): the type of the enclosing `impl`.
    SelfType,
    /// The last path segment of a declared type, `Foo` for
    /// `crate::m::Foo`, `&Foo` or `Foo<T>`.
    Named(String),
    /// No return type, or one that names no declared type the tree can
    /// tell: `impl Trait`, a tuple, an associated type such as
    /// `Self::Item`, or a type parameter.
    Unknown,
}

/// The chained calls and the function items' return types of one Rust file.
#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// Ordered by the method name's offset.
    pub chains: Vec<Chain>,
    /// Each function item's byte range and declared return type, ordered by
    /// start.
    returns: Vec<(Range<usize>, Returns)>,
}

impl Facts {
    /// The return type of the function item a symbol spans: it ends where
    /// `range` ends and starts inside it (a symbol's range can also cover
    /// the item's attributes and doc comments).
    pub(crate) fn returns(&self, range: Range<usize>) -> Option<&Returns> {
        let i = self.returns.partition_point(|(r, _)| r.start < range.start);
        self.returns[i..]
            .iter()
            .take_while(|(r, _)| r.start < range.end)
            .find(|(r, _)| r.end == range.end)
            .map(|(_, returns)| returns)
    }
}

/// The facts of one Rust file.
pub(crate) fn facts(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Facts, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let src = source.as_bytes();
    let mut out = Facts::default();
    // Each node carries what `Self` names (`None` outside an `impl`, inside
    // a trait or an `impl` of no plain type path, and in a function item
    // nested in a body), the type parameters of the enclosing `impl`,
    // whether it sits directly in an `impl` or trait body (where a function
    // item keeps that `Self`), and the innermost function item around it.
    let mut pending = vec![(root, None::<String>, Vec::new(), false, None)];
    while let Some((n, mut self_type, mut generics, items, mut function)) = pending.pop() {
        let mut inner_items = false;
        match n.ty() {
            b"impl_item" => {
                self_type = n.field(b"type").and_then(|t| type_name(t, src));
                generics = type_parameters(n, src);
            }
            b"trait_item" => {
                self_type = None;
                generics = type_parameters(n, src);
            }
            b"declaration_list" => inner_items = items,
            b"function_item" => {
                if !items {
                    self_type = None;
                    generics.clear();
                }
                function = Some(n.start()..n.end());
                generics.extend(type_parameters(n, src));
                let returns = return_type(n, src, &generics);
                out.returns.push((n.start()..n.end(), returns));
            }
            b"call_expression" => {
                if let Some(chain) = chain(n, src, &self_type, &function) {
                    out.chains.push(chain);
                }
            }
            b"token_tree" => token_chains(n, src, &self_type, &function, &mut out.chains),
            _ => {}
        }
        // Only an `impl` or trait body hands its `Self` to its items.
        let body = matches!(n.ty(), b"impl_item" | b"trait_item");
        for child in n.children().into_iter().rev() {
            let items = inner_items || body && child.ty() == b"declaration_list";
            pending.push((
                child,
                self_type.clone(),
                generics.clone(),
                items,
                function.clone(),
            ));
        }
    }
    out.chains.sort_unstable_by_key(|c| c.method.start);
    out.returns.sort_unstable_by_key(|(r, _)| r.start);
    Ok(out)
}

/// The type a function item declares it returns. A reference returns the
/// referenced type: a method call sees through it.
fn return_type(function: Node, src: &[u8], generics: &[String]) -> Returns {
    let Some(mut ty) = function.field(b"return_type") else {
        return Returns::Unknown;
    };
    while ty.ty() == b"reference_type" {
        let Some(inner) = ty.field(b"type") else {
            return Returns::Unknown;
        };
        ty = inner;
    }
    let Some((path, name)) = path_parts(ty) else {
        return Returns::Unknown;
    };
    // `Self::Item` is an associated type, never a type named `Item`.
    if path.is_some_and(|p| first_segment(p, src).as_deref() == Some("Self")) {
        return Returns::Unknown;
    }
    match text(name, src) {
        Some(name) if name == "Self" => Returns::SelfType,
        Some(name) if !generics.contains(&name) => Returns::Named(name),
        _ => Returns::Unknown,
    }
}

/// The type parameter names a declaration binds.
fn type_parameters(n: Node, src: &[u8]) -> Vec<String> {
    let Some(params) = n.field(b"type_parameters") else {
        return Vec::new();
    };
    params
        .children()
        .into_iter()
        .filter_map(|p| match p.ty() {
            b"type_identifier" => Some(p),
            b"constrained_type_parameter" => p.field(b"left"),
            b"type_parameter" | b"optional_type_parameter" | b"const_parameter" => p.field(b"name"),
            _ => None,
        })
        .filter_map(|name| text(name, src))
        .collect()
}

/// A method call whose receiver is a struct literal or an associated call.
fn chain(
    call: Node,
    src: &[u8],
    self_type: &Option<String>,
    function: &Option<Range<usize>>,
) -> Option<Chain> {
    let mut callee = call.field(b"function")?;
    if callee.ty() == b"generic_function" {
        callee = callee.field(b"function")?;
    }
    if callee.ty() != b"field_expression" {
        return None;
    }
    let method = callee
        .field(b"field")
        .filter(|f| f.ty() == b"field_identifier")?;
    let mut receiver = callee.field(b"value")?;
    // Parentheses and references do not change the receiver's type.
    loop {
        receiver = match receiver.ty() {
            b"parenthesized_expression" => receiver.children().into_iter().next()?,
            b"reference_expression" => receiver.field(b"value")?,
            _ => break,
        };
    }
    let (name, built) = match receiver.ty() {
        b"struct_expression" => {
            let (path, name) = path_parts(receiver.field(b"name")?)?;
            // `Shape::Circle {}` builds an enum variant, never a type of
            // that name; `Self::Circle {}` too.
            if path
                .and_then(|p| last_segment(p, src))
                .is_some_and(|p| crate::unicode::capitalised(&p))
            {
                return None;
            }
            (name, Built::Literal)
        }
        b"call_expression" => {
            let mut function = receiver.field(b"function")?;
            if function.ty() == b"generic_function" {
                function = function.field(b"function")?;
            }
            if function.ty() != b"scoped_identifier" {
                return None;
            }
            let ty = function.field(b"path")?;
            let associated = function.field(b"name")?;
            let (_, name) = path_parts(ty)?;
            (name, Built::Call(text(associated, src)?))
        }
        _ => return None,
    };
    finish(
        text(name, src)?,
        built,
        method.start()..method.end(),
        callee.start()..callee.end(),
        self_type,
        function,
    )
}

/// A chain whose receiver type is spelled `spelled`: `Self`, or a type name
/// by the capitalised convention.
fn finish(
    spelled: String,
    built: Built,
    method: Range<usize>,
    call: Range<usize>,
    self_type: &Option<String>,
    function: &Option<Range<usize>>,
) -> Option<Chain> {
    let (ty, self_type) = if spelled == "Self" {
        (self_type.clone()?, true)
    } else if crate::unicode::capitalised(&spelled) {
        (spelled, false)
    } else {
        // A lowercase segment names a module or a primitive, not a type
        // this repository declares by convention.
        return None;
    };
    Some(Chain {
        method,
        call,
        ty,
        self_type,
        built,
        function: function.clone(),
    })
}

/// The chained calls among the tokens of one token tree: a macro's
/// arguments, which the grammar leaves unparsed. `Foo::new().bar()` there is
/// the tokens `Foo` `::` `new` `(..)` `.` `bar` `(..)`. Nested token trees
/// are read on their own.
fn token_chains(
    tree: Node,
    src: &[u8],
    self_type: &Option<String>,
    function: &Option<Range<usize>>,
    out: &mut Vec<Chain>,
) {
    let tokens = inside(tree);
    for i in 2..tokens.len().saturating_sub(1) {
        let method = tokens[i];
        if method.ty() != b"identifier"
            || tokens[i - 1].ty() != b"."
            || !opens(tokens[i + 1], b'(', src)
        {
            continue;
        }
        let Some((start, spelled, built)) = token_receiver(&tokens[..i - 1], src) else {
            continue;
        };
        let call = tokens[start].start()..method.end();
        if let Some(chain) = finish(
            spelled,
            built,
            method.start()..method.end(),
            call,
            self_type,
            function,
        ) {
            out.push(chain);
        }
    }
}

/// The struct literal or associated call that ends `tokens`, seen through
/// parentheses and references: the index of its first token, the spelling of
/// its type and how it is built.
fn token_receiver(tokens: &[Node], src: &[u8]) -> Option<(usize, String, Built)> {
    let (&last, rest) = tokens.split_last()?;
    let end = rest.len();
    if opens(last, b'{', src) {
        let (start, segments) = token_path(rest, src)?;
        // `Shape::Circle {}` builds an enum variant.
        let variant =
            segments.len() > 1 && crate::unicode::capitalised(&segments[segments.len() - 2]);
        let ty = segments.into_iter().last()?;
        return (!variant && bounded(tokens, start)).then_some((start, ty, Built::Literal));
    }
    if !opens(last, b'(', src) {
        return None;
    }
    if end >= 3 && rest[end - 1].ty() == b"identifier" && rest[end - 2].ty() == b"::" {
        let (start, segments) = token_path(&rest[..end - 2], src)?;
        let associated = text(rest[end - 1], src)?;
        let ty = segments.into_iter().last()?;
        return bounded(tokens, start).then_some((start, ty, Built::Call(associated)));
    }
    // A parenthesized receiver, not the arguments of a call.
    if !bounded(tokens, end) {
        return None;
    }
    let mut inner = inside(last);
    while inner
        .first()
        .is_some_and(|t| matches!(t.ty(), b"&" | b"&&" | b"mutable_specifier"))
    {
        inner.remove(0);
    }
    let (start, ty, built) = token_receiver(&inner, src)?;
    (start == 0).then_some((end, ty, built))
}

/// The path of identifiers joined by `::` that ends `tokens`, from an
/// optional `crate`, `self` or `super` head: the index of its first token
/// and its segments.
fn token_path(tokens: &[Node], src: &[u8]) -> Option<(usize, Vec<String>)> {
    let mut start = tokens.len().checked_sub(1)?;
    if tokens[start].ty() != b"identifier" {
        return None;
    }
    let mut segments = vec![text(tokens[start], src)?];
    while start >= 2 && tokens[start - 1].ty() == b"::" {
        let head = tokens[start - 2];
        match head.ty() {
            b"identifier" => segments.push(text(head, src)?),
            b"crate" | b"self" | b"super" => {
                segments.push(text(head, src)?);
                start -= 2;
                break;
            }
            _ => break,
        }
        start -= 2;
    }
    segments.reverse();
    Some((start, segments))
}

/// Whether the receiver starting at `start` is a whole operand: no member
/// access, path or call name runs into it from the left.
fn bounded(tokens: &[Node], start: usize) -> bool {
    start
        .checked_sub(1)
        .is_none_or(|i| !matches!(tokens[i].ty(), b"." | b"::" | b"identifier"))
}

/// The tokens of a token tree, without its delimiters.
fn inside(tree: Node) -> Vec<Node> {
    let mut tokens = tree.all_children();
    if tokens.len() < 2 {
        return Vec::new();
    }
    tokens.pop();
    tokens.remove(0);
    tokens
}

/// Whether `n` is a token tree opened by `delimiter`.
fn opens(n: Node, delimiter: u8, src: &[u8]) -> bool {
    n.ty() == b"token_tree" && src.get(n.start()) == Some(&delimiter)
}

/// The qualifier and the last segment of a type path: `Foo`, `Self`,
/// `crate::item::Item` or `Foo::<T>`. `None` for any other shape, such as a
/// qualified `<T as Trait>` path.
fn path_parts(n: Node) -> Option<(Option<Node>, Node)> {
    match n.ty() {
        b"identifier" | b"type_identifier" => Some((None, n)),
        b"scoped_identifier" | b"scoped_type_identifier" => {
            Some((n.field(b"path"), n.field(b"name")?))
        }
        b"generic_type" | b"generic_type_with_turbofish" => path_parts(n.field(b"type")?),
        _ => None,
    }
}

fn first_segment(n: Node, src: &[u8]) -> Option<String> {
    match path_parts(n)? {
        (Some(path), _) => first_segment(path, src),
        (None, name) => text(name, src),
    }
}

fn last_segment(n: Node, src: &[u8]) -> Option<String> {
    let (_, name) = path_parts(n)?;
    text(name, src)
}

/// The name of an `impl` target: `Foo`, `Foo<T>` or `module::Foo`.
fn type_name(n: Node, src: &[u8]) -> Option<String> {
    let (_, name) = path_parts(n)?;
    text(name, src).filter(|s| s != "Self")
}

fn text(n: Node, src: &[u8]) -> Option<String> {
    std::str::from_utf8(n.text(src)).ok().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(src: &str) -> Vec<(String, String, bool, String)> {
        let file = File {
            path: "src/lib.rs".into(),
            language: "Rust".into(),
            ..Default::default()
        };
        facts(&file, src, None)
            .unwrap()
            .chains
            .into_iter()
            .map(|c| {
                let built = match c.built {
                    Built::Literal => "{}".to_owned(),
                    Built::Call(f) => format!("::{f}()"),
                };
                (src[c.method].to_owned(), c.ty, c.self_type, built)
            })
            .collect()
    }

    fn row(method: &str, ty: &str, self_type: bool, built: &str) -> (String, String, bool, String) {
        (method.into(), ty.into(), self_type, built.into())
    }

    #[test]
    fn self_names_the_impl_type_in_literals_and_associated_calls() {
        let src = "impl<T> Foo<T> { fn f(&self) { Self {}.bar(); Self::new().baz(); let g = || Self::make::<u8>().qux(); } }";
        assert_eq!(
            read(src),
            [
                row("bar", "Foo", true, "{}"),
                row("baz", "Foo", true, "::new()"),
                row("qux", "Foo", true, "::make()"),
            ]
        );
    }

    #[test]
    fn parentheses_references_and_paths_do_not_hide_the_type() {
        let src = "fn f() { (&Baz::new()).bar(); (&mut (Baz {})).baz(); crate::item::Item::make().only_item(); Foo::<u8>::new().g::<i32>(); }";
        assert_eq!(
            read(src),
            [
                row("bar", "Baz", false, "::new()"),
                row("baz", "Baz", false, "{}"),
                row("only_item", "Item", false, "::make()"),
                row("g", "Foo", false, "::new()"),
            ]
        );
    }

    #[test]
    fn unknown_self_variants_modules_and_other_receivers_are_not_chains() {
        let src = "trait T { fn f() { Self::new().bar(); } }
impl Foo { fn f() { fn inner() { Self::new().bar(); } Self::Circle {}.area(); Shape::Circle {}.area(); } }
impl<T> Trait for &T { fn f() { Self::new().bar(); } }
fn g() { Self {}.bar(); module::make().bar(); x.new().bar(); make().bar(); <T as Tr>::new().bar(); }";
        assert_eq!(read(src), []);
    }

    #[test]
    fn macro_arguments_are_read_from_their_tokens() {
        let src = "impl Foo { fn f(&self) { println!(\"{}\", Self::new().bar()); assert_eq!(Foo {}.baz(), (&Baz::new()).qux(), crate::m::Item::make().only()); } }";
        assert_eq!(
            read(src),
            [
                row("bar", "Foo", true, "::new()"),
                row("baz", "Foo", false, "{}"),
                row("qux", "Baz", false, "::new()"),
                row("only", "Item", false, "::make()"),
            ]
        );
    }

    #[test]
    fn macro_tokens_need_a_whole_receiver() {
        let src = "fn f() { m!(x.Foo::new().bar(), make(Foo {}).baz(), Shape::Circle {}.area(), x.make().bar(), Self::new().bar()); }";
        assert_eq!(read(src), []);
    }

    #[test]
    fn calls_record_their_innermost_function_item() {
        let src = "fn outer() { fn inner() { Foo::new().bar(); } Foo {}.baz(); }";
        let file = File {
            path: "src/lib.rs".into(),
            language: "Rust".into(),
            ..Default::default()
        };
        let found = facts(&file, src, None).unwrap().chains;
        let inner = src.find("fn inner").unwrap();
        assert_eq!(found[0].function.as_ref().unwrap().start, inner);
        assert_eq!(found[1].function, Some(0..src.len()));
        assert_eq!(&src[found[0].call.clone()], "Foo::new().bar");
    }

    #[test]
    fn return_types_come_from_the_declaration() {
        let src = "impl<T> Foo<T> {
 fn a() -> Self { todo!() }
 fn b() -> &'static crate::m::Item { todo!() }
 fn c() -> Wrapper<Self> { todo!() }
 fn d() -> Self::Output { todo!() }
 fn e() -> T { todo!() }
 fn f<U: Clone>(cb: fn() -> Item) -> U { todo!() }
 fn g() -> impl Iterator<Item = Foo> { todo!() }
 fn h() {}
 fn i(cb: fn() -> Other) -> Item { todo!() }
}
fn j() -> Self { todo!() }";
        let file = File {
            path: "src/lib.rs".into(),
            language: "Rust".into(),
            ..Default::default()
        };
        let found = facts(&file, src, None).unwrap();
        let returns = |name: &str| {
            let start = src
                .find(&format!("fn {name}("))
                .or_else(|| src.find(&format!("fn {name}<")))
                .unwrap();
            let (range, _) = found.returns.iter().find(|(r, _)| r.start == start)?;
            found.returns(range.clone())
        };
        let named = |s: &str| Some(Returns::Named(s.into()));
        assert_eq!(returns("a"), Some(&Returns::SelfType));
        assert_eq!(returns("b").cloned(), named("Item"));
        assert_eq!(returns("c").cloned(), named("Wrapper"));
        assert_eq!(returns("d"), Some(&Returns::Unknown));
        assert_eq!(returns("e"), Some(&Returns::Unknown));
        assert_eq!(returns("f"), Some(&Returns::Unknown));
        assert_eq!(returns("g"), Some(&Returns::Unknown));
        assert_eq!(returns("h"), Some(&Returns::Unknown));
        assert_eq!(returns("i").cloned(), named("Item"));
        // `Self` outside an impl names nothing; the walk still records it.
        assert_eq!(returns("j"), Some(&Returns::SelfType));
    }
}
