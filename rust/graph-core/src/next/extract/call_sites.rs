//! Byte ranges for call scans, collected while the declaration
//! parser still owns the syntax tree. Never change declaration text or IDs.
use super::*;
use std::ops::Range;
#[path = "../lang/beam/erlang_sites.rs"]
pub(crate) mod erlang;
#[path = "../lang/lisp/reader.rs"]
pub(crate) mod lisp_reader;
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
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Exclusions {
    Native(Vec<Range<usize>>),
    // Keep language-specific facts off the native vector.
    ScalaCalls(Box<scala::Facts>),
    #[serde(skip)]
    Measured(Box<Validation>),
    // Only a complete walk of the original Go tree can rule out a route
    // pass. Restored byte ranges alone are deliberately inconclusive.
    GoWithoutRoutes(Box<[Range<usize>]>),
    ErlangCalls(Box<erlang::Facts>),
    JuliaDisjoint(Box<[(usize, usize)]>),
    LispReader(Box<lisp_reader::Facts>),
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
            Self::LispReader(facts) => &facts.native,
            Self::GoWithoutRoutes(ranges) => ranges,
            Self::ScalaCalls(_) | Self::ErlangCalls(_) | Self::JuliaDisjoint(_) => &[],
            Self::Measured(facts) => &facts.native,
        }
    }

    pub(crate) fn validation(&self) -> Option<&Validation> {
        match self {
            Self::Native(_)
            | Self::ScalaCalls(_)
            | Self::ErlangCalls(_)
            | Self::JuliaDisjoint(_)
            | Self::LispReader(_)
            | Self::GoWithoutRoutes(_) => None,
            Self::Measured(facts) => Some(facts),
        }
    }

    pub(crate) fn excludes_go_routes(&self) -> bool {
        matches!(self, Self::GoWithoutRoutes(_))
            || self.validation().is_some_and(|facts| facts.no_go_routes)
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Validation {
    native: Vec<Range<usize>>,
    no_go_routes: bool,
    lisp_reader: Option<Box<lisp_reader::Facts>>,
    pub julia_disjoint: Vec<(usize, usize)>,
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

mod policies {
    use super::*;
    include!(concat!(env!("OUT_DIR"), "/call_rules.rs"));
}

type Masks = (Vec<Range<usize>>, bool);

#[derive(Clone, Copy)]
pub(super) struct Rules {
    needed: fn(&[u8]) -> bool,
    collect: fn(Node, &[u8], bool) -> Masks,
    validate: Option<fn(Node, &[u8], &mut Validation)>,
    types: bool,
    replacement: Option<u8>,
    filter: Option<fn(&File, &str) -> String>,
}

impl Default for Rules {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Rules {
    pub(super) const DEFAULT: Self = Self {
        needed: |_| false,
        collect: |_, _, _| (Vec::new(), false),
        validate: None,
        types: false,
        replacement: None,
        filter: None,
    };

    fn validated() -> Self {
        Self {
            validate: Some(|root, _, facts| facts.excluded = trivia(root)),
            ..Self::DEFAULT
        }
    }

    fn typed() -> Self {
        Self {
            types: true,
            ..Self::validated()
        }
    }

    pub(super) fn for_language(language: &str) -> Self {
        policies::rules(language)
    }

    pub(super) fn needed(&self, src: &[u8]) -> bool {
        (self.needed)(src)
    }

    pub(super) fn exclusions(
        &self,
        root: Node,
        src: &[u8],
        clean: bool,
        measured: bool,
    ) -> Exclusions {
        let (native, no_go_routes) = if self.needed(src) {
            (self.collect)(root, src, clean)
        } else {
            (Vec::new(), false)
        };
        if !measured {
            return if no_go_routes {
                Exclusions::GoWithoutRoutes(native.into_boxed_slice())
            } else {
                Exclusions::Native(native)
            };
        }
        let mut facts = Validation {
            native,
            no_go_routes,
            ..Default::default()
        };
        if let Some(validate) = self.validate {
            validate(root, src, &mut facts);
        } else {
            facts.excluded = trivia(root);
        }
        if self.types {
            facts.types.collect(root);
        }
        Exclusions::Measured(Box::new(facts))
    }
}

pub(crate) fn needs_validation(language: &str) -> bool {
    policies::rules(language).validate.is_some()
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

// Infix operators are method calls. Only an ordinary application or a new
// expression can resolve to a construction.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ScalaCall {
    pub name: Range<usize>,
    pub infix: bool,
}

// Depth-first order keeps a binding active through nested lambdas and
// expires it before the next sibling. The tuple is (name, active from, end).
#[derive(Default)]
struct Walk<'a> {
    params: Vec<(&'a [u8], usize, usize)>,
    ranges: Vec<Range<usize>>,
    todo: Vec<Node>,
}

// A visitor may schedule special children itself, or return true to mask
// the complete subtree. The default descent preserves source order.
fn walk<'a>(
    root: Node,
    mut visit: impl FnMut(Node, &mut Vec<Node>, &mut Walk<'a>) -> bool,
) -> Vec<Range<usize>> {
    let mut state = Walk {
        todo: vec![root],
        ..Walk::default()
    };
    while let Some(n) = state.todo.pop() {
        while state
            .params
            .last()
            .is_some_and(|(_, _, end)| *end <= n.start())
        {
            state.params.pop();
        }
        let mut children = n.children();
        if visit(n, &mut children, &mut state) {
            state.ranges.push(n.start()..n.end());
        } else {
            state.todo.extend(children.into_iter().rev());
        }
    }
    state.ranges
}

pub(crate) fn filtered(f: &File, source: &str) -> Option<String> {
    let rules = policies::rules(&f.language);
    if let Some(filter) = rules.filter {
        return Some(filter(f, source));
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
        if let Some(byte) = rules.replacement {
            if excluded.first() == Some(&b' ') {
                excluded[0] = byte;
            }
        }
    }
    String::from_utf8(code).ok()
}

#[path = "../lang/c_family/call_sites.rs"]
mod c_family_call_sites;
pub(super) use self::c_family_call_sites::c_exclusions;

#[path = "../lang/scala/call_sites.rs"]
mod scala_call_sites;
use self::scala_call_sites::scala_callee;
