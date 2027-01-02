//! Objective-C selectors and message sends, read from the syntax tree.
//!
//! A method is named by its full selector: `refresh` for a unary method and
//! `moveLayout:intoGroupType:` for one with keyword parameters. A message send
//! records the same selector together with what its receiver is, so the
//! relation phase can bind `[Cache refresh]` to the class method and
//! `[cache refresh]` to the instance method.
use super::{
    receiver_tree, tree_sitter_objc, tree_sitter_swift, trim, ts_node_is_named, ts_tree_root_node,
    Diagnostic, File, Node, Parser, Tree,
};
use std::ops::Range;

#[path = "objc_declarations.rs"]
pub(super) mod declarations;

/// The full selector of a `method_definition` or `method_declaration`. Each
/// parameter contributes the identifier just before it and a colon; a method
/// without parameters is named by its first identifier. Empty when the tree
/// holds no selector.
pub(super) fn method_selector(n: Node, src: &[u8]) -> Vec<u8> {
    // A comment between selector parts is not part of the selector.
    let mut children = n.children();
    children.retain(|c| c.ty() != b"comment");
    let mut selector = Vec::new();
    let mut keyword = false;
    for (i, child) in children.iter().enumerate() {
        if child.ty() != b"method_parameter" {
            continue;
        }
        keyword = true;
        if let Some(part) = i
            .checked_sub(1)
            .map(|j| children[j])
            .filter(|p| p.ty() == b"identifier")
        {
            selector.extend_from_slice(trim(part.text(src)));
        }
        selector.push(b':');
    }
    if keyword {
        return selector;
    }
    children
        .iter()
        .find(|c| c.ty() == b"identifier")
        .map_or_else(Vec::new, |c| trim(c.text(src)).to_vec())
}

/// The selector of a method header that the declaration walk could not read,
/// such as one inside a region the grammar recovered from. The header alone
/// is parsed as the only method of an implementation. `None` when that parse
/// has an error, so the caller keeps its own reading.
pub(super) fn header_selector(header: &[u8]) -> Option<String> {
    let mut src = b"@implementation R\n".to_vec();
    src.extend_from_slice(header);
    src.extend_from_slice(b" {}\n@end\n");
    let mut parser = Parser::new(unsafe { tree_sitter_objc() });
    let tree = parser.parse(&src)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let mut pending = vec![root];
    while let Some(n) = pending.pop() {
        if n.ty() == b"method_definition" {
            let selector = method_selector(n, &src);
            return (!selector.is_empty()).then(|| String::from_utf8_lossy(&selector).into_owned());
        }
        pending.extend(n.children());
    }
    None
}

// Swift leaves out `With` before a first label that is a preposition, and
// treats a base name ending in one specially. Those selectors are not
// derived here; the words follow Swift's own preposition list.
const PREPOSITIONS: &[&str] = &[
    "above",
    "after",
    "along",
    "alongside",
    "as",
    "at",
    "before",
    "below",
    "by",
    "following",
    "for",
    "from",
    "given",
    "in",
    "including",
    "inside",
    "into",
    "matching",
    "of",
    "on",
    "passing",
    "preceding",
    "since",
    "to",
    "until",
    "using",
    "via",
    "when",
    "with",
    "within",
];

fn preposition(word: &str) -> bool {
    PREPOSITIONS.contains(&word.to_ascii_lowercase().as_str())
}

/// The first node of one of `types` in a Swift tree.
fn swift_declaration(tree: &Tree, types: &[&[u8]]) -> Option<Node> {
    let mut pending = vec![unsafe { ts_tree_root_node(tree.0) }];
    loop {
        let n = pending.pop()?;
        if types.contains(&n.ty()) {
            return Some(n);
        }
        pending.extend(n.children().into_iter().rev());
    }
}

/// A Swift declaration's attributes (`objc`, `objcMembers`, ...) with their
/// nodes, and its other modifier words (`static`, `private`, ...).
fn swift_modifiers(n: Node, src: &[u8]) -> (Vec<(Vec<u8>, Node)>, Vec<Vec<u8>>) {
    let mut attributes = Vec::new();
    let mut words = Vec::new();
    let modifiers = n.children().into_iter().find(|c| c.ty() == b"modifiers");
    for m in modifiers.map(|m| m.children()).unwrap_or_default() {
        if m.ty() == b"attribute" {
            if let Some(name) = m.children().first() {
                attributes.push((trim(name.text(src)).to_vec(), m));
            }
        } else {
            words.push(trim(m.text(src)).to_vec());
        }
    }
    (attributes, words)
}

/// Whether a Swift type node is, or wraps, a function type, as an optional
/// closure `(() -> Void)?` does.
fn holds_function_type(n: Node) -> bool {
    let mut pending = vec![n];
    for _ in 0..64 {
        let Some(n) = pending.pop() else { break };
        if n.ty() == b"function_type" {
            return true;
        }
        pending.extend(n.children());
    }
    false
}

/// Whether a Swift class declaration is marked `@objcMembers`, which exposes
/// its members to Objective-C without a per-member `@objc`.
pub(crate) fn swift_objc_members(decl: &[u8]) -> bool {
    let mut parser = Parser::new(unsafe { tree_sitter_swift() });
    let Some(tree) = parser.parse(decl) else {
        return false;
    };
    swift_declaration(&tree, &[b"class_declaration"]).is_some_and(|n| {
        swift_modifiers(n, decl)
            .0
            .iter()
            .any(|(name, _)| name == b"objcMembers")
    })
}

/// The Objective-C selector of one Swift method or initializer declaration,
/// and whether it is a type method, read from its syntax tree. A declaration
/// marked `@objc`, or one in an `@objcMembers` class (`implicit`) that is
/// neither private nor `@nonobjc`, has one. An explicit `@objc(name:parts:)`
/// gives the selector; otherwise it follows Swift's naming rule: the base
/// name, the first argument label folded in as `With<Label>` (nothing for
/// `_`), each later label as a part, and for a `throws` method a trailing
/// `error:` part, or `AndReturnError:` without parameters. `None` when the
/// tree does not decide it: no exposure, an `async` method, a preposition
/// that changes the rule, or a declaration that does not parse.
pub(crate) fn swift_selector(decl: &[u8], implicit: bool) -> Option<(String, bool)> {
    let mut src = b"class S {\n".to_vec();
    src.extend_from_slice(decl);
    src.extend_from_slice(b"\n}\n");
    let mut parser = Parser::new(unsafe { tree_sitter_swift() });
    let tree = parser.parse(&src)?;
    let n = swift_declaration(&tree, &[b"function_declaration", b"init_declaration"])?;
    if n.has_error() {
        return None;
    }
    let tokens = n.all_children();
    let (attributes, words) = swift_modifiers(n, &src);
    let class_side = words.iter().any(|w| w == b"static" || w == b"class");
    let objc = attributes.iter().find(|(name, _)| name == b"objc");
    let hidden = attributes.iter().any(|(name, _)| name == b"nonobjc")
        || words.iter().any(|w| w == b"private" || w == b"fileprivate");
    if objc.is_none() && (!implicit || hidden) {
        return None;
    }
    // `@objc(custom:name:)`: the identifiers and colons inside the parentheses.
    let mut explicit = String::new();
    let mut inside = false;
    for t in objc.map(|(_, o)| o.all_children()).unwrap_or_default() {
        match t.ty() {
            b"(" => inside = true,
            b")" => inside = false,
            b":" if inside => explicit.push(':'),
            b"simple_identifier" if inside => {
                explicit.push_str(&String::from_utf8_lossy(trim(t.text(&src))))
            }
            _ if inside => return None,
            _ => {}
        }
    }
    if !explicit.is_empty() {
        return Some((explicit, class_side));
    }
    if tokens.iter().any(|t| t.ty() == b"async") {
        return None;
    }
    let throws = tokens
        .iter()
        .any(|t| t.ty() == b"throws" && trim(t.text(&src)) == b"throws");
    let base = if n.ty() == b"init_declaration" {
        "init".to_owned()
    } else {
        let name = tokens.iter().find(|t| t.ty() == b"simple_identifier")?;
        String::from_utf8_lossy(trim(name.text(&src))).into_owned()
    };
    // A base name whose last camel-case word is a preposition, as in
    // `moveTo(x:)`, follows another rule when the first label is not `_`.
    let tail = base
        .rfind(|c: char| c.is_ascii_uppercase())
        .map_or("", |i| &base[i..]);
    let mut parts: Vec<String> = Vec::new();
    // Whether the last parameter is a closure, and one that may be optional.
    let mut closure = (false, false);
    for param in tokens.iter().filter(|t| t.ty() == b"parameter") {
        let children = param.children();
        let names: Vec<_> = children
            .iter()
            .filter(|c| c.ty() == b"simple_identifier")
            .collect();
        let label = String::from_utf8_lossy(trim(names.first()?.text(&src))).into_owned();
        closure = (
            children.iter().any(|c| c.ty() == b"function_type"),
            children
                .iter()
                .filter(|c| c.ty() == b"optional_type")
                .any(|c| holds_function_type(*c)),
        );
        if label == "_" {
            parts.push(if parts.is_empty() {
                format!("{base}:")
            } else {
                ":".to_owned()
            });
        } else if parts.is_empty() {
            if preposition(&label) || preposition(tail) {
                return None;
            }
            let mut chars = label.chars();
            let head = chars.next()?;
            parts.push(format!(
                "{base}With{}{}:",
                head.to_uppercase(),
                chars.as_str()
            ));
        } else {
            parts.push(format!("{label}:"));
        }
    }
    if throws {
        // The error part goes before a trailing closure. Where that closure
        // is the only parameter, or may be an optional, the rule is not
        // derived here.
        match (parts.len(), closure) {
            (0, _) => parts.push(format!("{base}AndReturnError:")),
            (_, (false, false)) => parts.push("error:".to_owned()),
            (n, (true, false)) if n > 1 => parts.insert(n - 1, "error:".to_owned()),
            _ => return None,
        }
    }
    let selector = if parts.is_empty() {
        base
    } else {
        parts.concat()
    };
    Some((selector, class_side))
}

/// What a message is sent to.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Receiver {
    /// `self`.
    SelfRef,
    /// A plain identifier: a variable, a parameter or a class name.
    Name(String),
    /// Static receiver information from an allocation or the enclosing class.
    Allocated(String),
    /// Unary message to a potential class, pending return type lookup.
    Factory(String, String),
    SelfClass,
    Super,
    /// An arbitrary nested message, call or other expression.
    Other,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Send {
    pub(crate) receiver: Receiver,
    pub(crate) selector: String,
    /// The first selector part, the span a navigation index points at.
    pub(crate) first: Range<usize>,
}

/// A variable or parameter, and the class its declared type points to.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Binding {
    name: String,
    class: Option<String>,
    visible: Range<usize>,
    parameter: bool,
}

/// A method definition: its span, whether it is a class method, and the class
/// whose implementation holds it.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Method {
    span: Range<usize>,
    class_side: bool,
    class: String,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Facts {
    pub(crate) sends: Vec<Send>,
    bindings: Vec<Binding>,
    methods: Vec<Method>,
}

impl Facts {
    /// A C++ method can send messages through pointer parameters. Only the
    /// C++ grammar reliably recognizes the enclosing method definition.
    pub(super) fn function_parameters(&mut self, n: Node, source: &str) {
        let mut declarator = n.field(b"declarator");
        for _ in 0..8 {
            match declarator {
                Some(d) if d.ty() == b"pointer_declarator" => declarator = d.field(b"declarator"),
                _ => break,
            }
        }
        if let Some(params) = declarator
            .filter(|d| d.ty() == b"function_declarator")
            .and_then(|d| d.field(b"parameters"))
        {
            parameters(params, n.start()..n.end(), source, &mut self.bindings);
        }
    }

    /// The innermost binding of `name` visible at `at`: the class its type
    /// points to, and whether it is a parameter. Any binding hides a class of
    /// the same name, even one whose type is not a class pointer.
    pub(crate) fn binding(&self, name: &str, at: usize) -> Option<(Option<&str>, bool)> {
        self.bindings
            .iter()
            .filter(|b| b.name == name && b.visible.contains(&at))
            .min_by_key(|b| b.visible.len())
            .map(|b| (b.class.as_deref(), b.parameter))
    }

    /// The class and side of the method definition enclosing `at`.
    pub(crate) fn method(&self, at: usize) -> Option<(&str, bool)> {
        self.methods
            .iter()
            .filter(|m| m.span.contains(&at))
            .min_by_key(|m| m.span.len())
            .map(|m| (m.class.as_str(), m.class_side))
    }

    /// The sends inside one declaration's byte span, in source order.
    pub(crate) fn sends_in(&self, span: Range<usize>) -> impl Iterator<Item = &Send> {
        let start = self.sends.partition_point(|s| s.first.start < span.start);
        self.sends[start..]
            .iter()
            .take_while(move |s| s.first.start < span.end)
    }
}

fn text(n: Node, source: &str) -> String {
    source
        .get(n.start()..n.end())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// The declared name, whether a pointer declarator led to it, and where
/// the name ends.
fn declarator(mut n: Node, source: &str) -> Option<(String, bool, usize)> {
    let mut pointer = false;
    for _ in 0..16 {
        match n.ty() {
            b"identifier" => return Some((text(n, source), pointer, n.end())),
            b"pointer_declarator" => pointer = true,
            b"init_declarator" | b"parenthesized_declarator" => {}
            _ => return None,
        }
        n = n
            .field(b"declarator")
            .or_else(|| n.children().into_iter().next())?;
    }
    None
}

/// Every declarator in `children` after a `type_identifier`, bound in
/// `visible` but never before the name itself, so an initializer already
/// sees the name it initializes, as in C. A name gets a class only when its
/// declarator is a pointer.
fn declare(
    children: &[Node],
    source: &str,
    visible: Range<usize>,
    parameter: bool,
    out: &mut Vec<Binding>,
) {
    let ty = children
        .iter()
        .find(|c| c.ty() == b"type_identifier")
        .map(|c| text(*c, source));
    for child in children {
        if !matches!(
            child.ty(),
            b"identifier" | b"pointer_declarator" | b"init_declarator"
        ) {
            continue;
        }
        // In a declaration an identifier child can only be a declarator
        // when it follows the type; the type itself is a type_identifier.
        let Some((name, pointer, end)) = declarator(*child, source) else {
            continue;
        };
        out.push(Binding {
            name,
            class: ty.clone().filter(|_| pointer),
            visible: visible.start.max(end)..visible.end,
            parameter,
        });
    }
}

/// The receiver, selector and first selector token of a message expression.
fn send(n: Node, source: &str) -> Option<Send> {
    // Comments may sit between the receiver and selector parts.
    let mut children = n.all_children();
    children.retain(|c| c.ty() != b"comment");
    let mut named = children
        .iter()
        .copied()
        .filter(|c| unsafe { ts_node_is_named(*c) });
    let receiver = named.next()?;
    let receiver_end = receiver.end();
    let receiver = match (receiver.ty(), text(receiver, source).as_str()) {
        (b"identifier", "self") => Receiver::SelfRef,
        (b"identifier", "super") => Receiver::Super,
        (b"identifier", name) => Receiver::Name(name.to_owned()),
        (b"field_expression", "self.class") => Receiver::SelfClass,
        (b"message_expression", _) if !receiver.has_error() => {
            // Require an exact unary message. A factory or an alloc: selector
            // may return an unrelated object and cannot fix the receiver.
            let children = receiver.all_children();
            match children.as_slice() {
                [_, obj, selector, _]
                    if selector.ty() == b"identifier"
                        && text(*selector, source) == "alloc"
                        && (obj.ty() == b"identifier" || text(*obj, source) == "self.class") =>
                {
                    Receiver::Allocated(text(*obj, source))
                }
                [_, obj, selector, _]
                    if text(*obj, source) == "self" && text(*selector, source) == "class" =>
                {
                    Receiver::SelfClass
                }
                [_, obj, selector, _]
                    if obj.ty() == b"identifier" && selector.ty() == b"identifier" =>
                {
                    Receiver::Factory(text(*obj, source), text(*selector, source))
                }
                _ => Receiver::Other,
            }
        }
        _ => Receiver::Other,
    };
    let rest: Vec<Node> = children
        .into_iter()
        .filter(|c| c.start() >= receiver_end)
        .collect();
    let mut selector = String::new();
    let mut first = None;
    let mut keyword = false;
    // After the receiver come `label: argument` pairs, where the label may
    // be missing (`[c a:x :y]`). The node after a colon is its argument, so
    // an identifier there is never a label even when a colon follows it.
    let mut label = None;
    let mut argument = false;
    for child in rest.iter().copied() {
        let colon = child.ty() == b":" && !unsafe { ts_node_is_named(child) };
        if colon {
            keyword = true;
            let part = label.take().unwrap_or(child);
            first.get_or_insert(part.start()..part.end());
            if part.ty() == b"identifier" {
                selector.push_str(&text(part, source));
            }
            selector.push(':');
            argument = true;
        } else if !unsafe { ts_node_is_named(child) } {
            continue;
        } else if argument {
            argument = false;
        } else {
            label = (child.ty() == b"identifier").then_some(child);
        }
    }
    if !keyword {
        // A unary send is the receiver and exactly one identifier.
        let mut parts = rest.iter().filter(|c| unsafe { ts_node_is_named(**c) });
        let (Some(part), None) = (parts.next(), parts.next()) else {
            return None;
        };
        if part.ty() != b"identifier" {
            return None;
        }
        first = Some(part.start()..part.end());
        selector = text(*part, source);
    }
    Some(Send {
        receiver,
        selector,
        first: first?,
    })
}

fn parameters(list: Node, visible: Range<usize>, source: &str, out: &mut Vec<Binding>) {
    for param in list.children() {
        if param.ty() == b"parameter_declaration" {
            declare(&param.children(), source, visible.clone(), true, out);
        }
    }
}

/// Record a method's class and side, and bind its parameters in its body.
fn method(n: Node, children: &[Node], class: &str, source: &str, out: &mut Facts) {
    let class_side = n.all_children().first().is_some_and(|c| c.ty() == b"+");
    if !class.is_empty() {
        out.methods.push(Method {
            span: n.start()..n.end(),
            class_side,
            class: class.to_owned(),
        });
    }
    let body = children
        .iter()
        .find(|c| c.ty() == b"compound_statement")
        .map_or(n.start()..n.end(), |b| b.start()..b.end());
    for param in children.iter().filter(|c| c.ty() == b"method_parameter") {
        let parts = param.children();
        let Some(name) = parts.iter().rev().find(|c| c.ty() == b"identifier") else {
            continue;
        };
        let class = parts
            .iter()
            .find(|c| c.ty() == b"method_type")
            .and_then(|ty| ty.children().into_iter().find(|c| c.ty() == b"type_name"))
            .and_then(|ty| {
                let parts = ty.children();
                let pointer = parts
                    .iter()
                    .any(|c| c.ty() == b"abstract_pointer_declarator");
                let class = parts.iter().find(|c| c.ty() == b"type_identifier")?;
                pointer.then(|| text(*class, source))
            });
        out.bindings.push(Binding {
            name: text(*name, source),
            class,
            visible: body.clone(),
            parameter: true,
        });
    }
}

pub(super) fn project(file: &mut File, tree: &Tree) {
    if let Ok(source) = std::str::from_utf8(&file.content) {
        let root = unsafe { ts_tree_root_node(tree.0) };
        let messages = facts_from_tree(root, source, true);
        file.project(crate::next::Projection::ObjectiveC(Box::new(messages)));
    }
}

/// Message sends, variable bindings and method sides of one Objective-C file.
pub(crate) fn facts(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Facts, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    Ok(facts_from_tree(root, source, true))
}

/// Read the same selectors and scopes when the declaration parser already
/// owns the Objective-C tree. A C++ construct can look like a recovered
/// message, so a mixed-language caller accepts only complete sends.
pub(super) fn facts_from_tree(root: Node, source: &str, accept_recovered: bool) -> Facts {
    let mut out = Facts::default();
    // Each node carries the class whose implementation encloses it and the
    // end of the scope a declaration in it stays visible to: its parent, or
    // the block around a case label.
    let mut pending = vec![(root, String::new(), root.end())];
    while let Some((n, class, parent_end)) = pending.pop() {
        let children = n.children();
        let mut inner = class.clone();
        match n.ty() {
            b"class_implementation" | b"category_implementation" => {
                if let Some(name) = children.iter().find(|c| c.ty() == b"identifier") {
                    inner = text(*name, source);
                }
            }
            b"method_definition" => method(n, &children, &class, source, &mut out),
            b"function_definition" => out.function_parameters(n, source),
            b"block_literal" => {
                if let Some(params) = children.iter().find(|c| c.ty() == b"parameter_list") {
                    parameters(*params, n.start()..n.end(), source, &mut out.bindings);
                }
            }
            b"declaration" => {
                declare(
                    &children,
                    source,
                    n.start()..parent_end,
                    false,
                    &mut out.bindings,
                );
            }
            b"catch_clause" => {
                // `@catch (Err *e)` binds its parameter in the catch body.
                let body = children.iter().find(|c| c.ty() == b"compound_statement");
                let param = children.iter().find(|c| c.ty() == b"type_name");
                if let (Some(body), Some(param)) = (body, param) {
                    declare(
                        &param.children(),
                        source,
                        body.start()..body.end(),
                        false,
                        &mut out.bindings,
                    );
                }
            }
            b"for_statement" => {
                // `for (Cache *c in items)` and `for (id c in items)` declare
                // their element: a type and a declarator before `in`. It is
                // visible in the body after the header, not in `items`. An
                // element without a type reuses an existing variable.
                let all = n.all_children();
                let elements: Vec<Node> = all
                    .iter()
                    .position(|c| c.ty() == b"in" && !unsafe { ts_node_is_named(*c) })
                    .map(|end| {
                        all[..end]
                            .iter()
                            .copied()
                            .filter(|c| unsafe { ts_node_is_named(*c) } && c.ty() != b"comment")
                            .collect()
                    })
                    .filter(|e: &Vec<Node>| e.len() >= 2)
                    .unwrap_or_default();
                let body = n
                    .all_children()
                    .into_iter()
                    .find(|c| c.ty() == b")" && !unsafe { ts_node_is_named(*c) })
                    .map_or(n.end(), |c| c.end());
                declare(&elements, source, body..n.end(), false, &mut out.bindings);
            }
            b"message_expression" if accept_recovered || !n.has_error() => {
                if let Some(send) = send(n, source) {
                    out.sends.push(send);
                }
            }
            _ => {}
        }
        // A case or statement label, an attribute or a preprocessor
        // conditional opens no scope: a declaration under one stays visible
        // to the end of the enclosing block, through later labels and past
        // `#endif`.
        let end = if matches!(
            n.ty(),
            b"case_statement" | b"labeled_statement" | b"attributed_statement"
        ) || n.ty().starts_with(b"preproc_")
        {
            parent_end
        } else {
            n.end()
        };
        pending.extend(children.into_iter().rev().map(|c| (c, inner.clone(), end)));
    }
    out.sends.sort_by_key(|s| s.first.start);
    out
}

#[test]
fn objc_allocation_requires_an_unambiguous_unary_message() {
    let src = r#"@implementation Book
+ (id) make {return [[self alloc] initWithTitle:title];}
+ (id) copy {return [[Book alloc] init];}
- (id) fresh {return [[self.class alloc] init];}
- (id) parent {return [super init];}
- (id) opaque {return [[Book factory] init];}
- (id) different {return [[Book alloc:zone] init];}
@end"#;
    let f = File {
        path: "Book.m".into(),
        language: "Objective-C".into(),
        content: src.as_bytes().to_vec(),
        ..Default::default()
    };
    let facts = facts(&f, src, None).expect("parse Objective-C");
    let got: Vec<_> = facts
        .sends
        .iter()
        .filter(|s| s.selector.starts_with("init"))
        .map(|s| &s.receiver)
        .collect();
    assert_eq!(
        got,
        [
            &Receiver::Allocated("self".into()),
            &Receiver::Allocated("Book".into()),
            &Receiver::Allocated("self.class".into()),
            &Receiver::Super,
            &Receiver::Factory("Book".into(), "factory".into()),
            &Receiver::Other
        ]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn methods(src: &str) -> Vec<(String, String)> {
        let parsed = crate::syntax::parse("C.m", "Objective-C", src.as_bytes());
        parsed
            .entities
            .iter()
            .filter(|e| e.kind == "method")
            .map(|e| (e.name.clone(), e.signature.clone()))
            .collect()
    }

    #[test]
    fn methods_are_named_by_their_full_selector_and_keep_their_side() {
        let found = methods(
            "@implementation Cache\n- (void)refresh { }\n+ (void)refresh { }\n- (void)moveLayout:(int)a intoGroupType:(int)b {}\n- (void)moveLayout:(int)a intoOther:(int)b {}\n- (void)moveLayoutintoGroupType:(int)a {}\n- (void)log:(id)fmt, ... {}\n- (void)a:(int)x :(int)y {}\n@end\n",
        );
        let names: Vec<_> = found.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "Cache.refresh",
                "Cache.refresh",
                "Cache.moveLayout:intoGroupType:",
                "Cache.moveLayout:intoOther:",
                "Cache.moveLayoutintoGroupType:",
                "Cache.log:",
                "Cache.a::",
            ]
        );
        // The signature records the side: `-` instance, `+` class.
        assert!(found[0].1.starts_with("- (void)refresh"), "{found:?}");
        assert!(found[1].1.starts_with("+ (void)refresh"), "{found:?}");
    }

    #[test]
    fn a_recovered_header_is_named_by_the_same_selector() {
        assert_eq!(
            header_selector(b"- (void)moveLayout:(int)a intoGroupType:(int)b").as_deref(),
            Some("moveLayout:intoGroupType:")
        );
        assert_eq!(
            header_selector(b"+ (Cache *)shared").as_deref(),
            Some("shared")
        );
        // A header that does not parse on its own keeps the caller's reading.
        assert_eq!(header_selector(b"- (void)broken:(int"), None);
    }

    #[test]
    fn sends_record_receiver_and_full_selector() {
        let src = "void f(Cache *c, id o) { [Cache refresh]; [c moveLayout:1 intoGroupType:[o size]]; [[Cache alloc] init]; [super go]; }\n";
        let file = File {
            path: "f.m".into(),
            language: "Objective-C".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let facts = facts(&file, src, None).unwrap();
        let sends: Vec<_> = facts
            .sends
            .iter()
            .map(|s| (&s.receiver, s.selector.as_str(), &src[s.first.clone()]))
            .collect();
        assert_eq!(
            sends,
            [
                (&Receiver::Name("Cache".into()), "refresh", "refresh"),
                (
                    &Receiver::Name("c".into()),
                    "moveLayout:intoGroupType:",
                    "moveLayout"
                ),
                (&Receiver::Name("o".into()), "size", "size"),
                (&Receiver::Name("Cache".into()), "alloc", "alloc"),
                (&Receiver::Allocated("Cache".into()), "init", "init"),
                (&Receiver::Super, "go", "go"),
            ]
        );
        let at = src.find("moveLayout").unwrap();
        assert_eq!(facts.binding("c", at), Some((Some("Cache"), true)));
        // `id` points to no class; it still hides a class of that name.
        assert_eq!(facts.binding("o", at), Some((None, true)));
        assert_eq!(facts.binding("Cache", at), None);
    }
}
