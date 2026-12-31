//! Method calls on a value taken out of a collection: the variable of a
//! `for` loop (`for x in &xs { x.m() }`) and an element (`xs[0].m()`). The
//! collection is a parameter, an annotated `let`, or a field of `self`
//! whose struct the file declares, and its written type names what it
//! holds. The nearest binding of a name decides; one whose type is not
//! written hides an outer one and gives no type.
use super::*;

/// The standard collections that iterate, and index where they can, by one
/// type argument.
const COLLECTIONS: &[&str] = &[
    "Vec",
    "VecDeque",
    "HashSet",
    "BTreeSet",
    "BinaryHeap",
    "LinkedList",
];

/// What a collection type holds, with the collection's own path where it
/// has to name the standard one.
struct Held {
    scope: usize,
    segments: Vec<String>,
    collection: Option<(usize, Vec<String>)>,
}

enum Source {
    /// A variable, read at an offset.
    Name(String, usize),
    /// A field of `Self`, which names this type.
    Field((usize, Vec<String>), String),
}

struct Local {
    span: Range<usize>,
    name: String,
    /// What it holds when it is a collection.
    held: Option<Held>,
    /// The collection a loop takes it from.
    taken: Option<Taken>,
}

/// A collection a loop runs over, with the method that iterates it.
struct Taken(Source, Option<String>);

#[derive(Default)]
pub(super) struct Collections {
    locals: Vec<Local>,
    fields: Vec<(usize, String, Held)>,
    calls: Vec<(Source, bool, Pending)>,
}

impl Collections {
    /// Record what one node declares or calls. `cx` is the node's context.
    pub(super) fn visit(&mut self, n: Node, src: &[u8], cx: &Context) {
        let rest = n.end()..cx.end;
        let whole = cx.closure.clone().or_else(|| cx.function.clone());
        match n.ty() {
            b"let_declaration" => {
                let held = n.field(b"type").and_then(|t| held_by(t, src, cx));
                self.bind(n.field(b"pattern"), src, &rest, held, None);
            }
            b"parameter" => {
                let held = n.field(b"type").and_then(|t| held_by(t, src, cx));
                let span = whole.unwrap_or(rest);
                self.bind(n.field(b"pattern"), src, &span, held, None);
            }
            b"closure_parameters" => {
                let span = whole.unwrap_or(rest);
                for p in n.children() {
                    if p.ty() != b"parameter" {
                        self.bind(Some(p), src, &span, None, None);
                    }
                }
            }
            b"let_condition" => self.bind(n.field(b"pattern"), src, &rest, None, None),
            b"match_arm" => {
                self.bind(n.field(b"pattern"), src, &(n.start()..n.end()), None, None);
            }
            b"for_expression" => {
                let Some(body) = n.field(b"body") else { return };
                let taken = n.field(b"value").and_then(|v| collection(v, src, cx));
                let span = body.start()..body.end();
                self.bind(n.field(b"pattern"), src, &span, None, taken);
            }
            b"struct_item" => {
                let mut cx = cx.clone();
                cx.generics.extend(type_parameters(n, src));
                let list = n.field(b"body").map(Node::children).unwrap_or_default();
                for f in list {
                    let held = f.field(b"type").and_then(|t| held_by(t, src, &cx));
                    let name = f.field(b"name").and_then(|t| text(t, src));
                    if let Some((name, held)) = name.zip(held) {
                        self.fields.push((n.end(), name, held));
                    }
                }
            }
            b"call_expression" => {
                if let Some(found) = call(n, src, cx) {
                    self.calls.push(found);
                }
            }
            _ => {}
        }
    }

    // A plain name takes `held` and `taken`; the names inside any other
    // pattern are bound to something unknown.
    fn bind(
        &mut self,
        pattern: Option<Node>,
        src: &[u8],
        span: &Range<usize>,
        held: Option<Held>,
        taken: Option<Taken>,
    ) {
        let Some(mut pattern) = pattern else { return };
        while matches!(pattern.ty(), b"mut_pattern" | b"reference_pattern") {
            let inner = pattern.children().into_iter();
            let Some(inner) = inner.filter(|c| c.ty() != b"mutable_specifier").last() else {
                return;
            };
            pattern = inner;
        }
        if pattern.ty() == b"identifier" {
            if let Some(name) = text(pattern, src) {
                self.locals.push(Local {
                    span: span.clone(),
                    name,
                    held,
                    taken,
                });
            }
            return;
        }
        let mut stack = vec![pattern];
        while let Some(n) = stack.pop() {
            if matches!(n.ty(), b"identifier" | b"shorthand_field_identifier") {
                if let Some(name) = text(n, src) {
                    self.locals.push(Local {
                        span: span.clone(),
                        name,
                        held: None,
                        taken: None,
                    });
                }
            }
            stack.extend(n.children());
        }
    }

    /// The calls whose receiver's type is known, each with that type as a
    /// path in its scope.
    pub(super) fn finish(self, scopes: &Scopes<'_>) -> Vec<Pending> {
        let mut by_name: HashMap<&str, Vec<&Local>> = HashMap::new();
        for local in &self.locals {
            by_name.entry(&local.name).or_default().push(local);
        }
        let visible = |name: &str, at: usize| {
            by_name
                .get(name)?
                .iter()
                .filter(|l| l.span.contains(&at))
                .max_by_key(|l| l.span.start)
        };
        let held = |source: &Source| match source {
            Source::Name(name, at) => visible(name, *at)?.held.as_ref(),
            Source::Field((scope, path), field) => {
                let TypeRef::Here { end, .. } = scopes.type_at(*scope, path)? else {
                    return None;
                };
                let mut found = self
                    .fields
                    .iter()
                    .filter(|(of, name, _)| *of == end && name == field);
                found.next().map(|(.., held)| held)
            }
        };
        let mut out = Vec::new();
        for (source, element, mut pending) in self.calls {
            let mut by = None;
            let found = match (&source, element) {
                (_, true) => held(&source),
                (Source::Name(name, at), false) => visible(name, *at)
                    .and_then(|l| l.taken.as_ref())
                    .and_then(|t| {
                        by = t.1.clone();
                        held(&t.0)
                    }),
                _ => None,
            };
            let Some(found) = found.filter(|h| {
                h.collection
                    .as_ref()
                    .is_none_or(|(scope, path)| scopes.standard(*scope, path))
            }) else {
                continue;
            };
            pending.scope = found.scope;
            pending.segments = found.segments.clone();
            let name = found.collection.as_ref().and_then(|(_, path)| path.last());
            pending.chain.iterated = name.cloned().zip(by);
            out.push(pending);
        }
        out
    }
}

// `x.m()` and `xs[i].m()`, with whether the source is a collection the
// receiver is an element of.
fn call(call: Node, src: &[u8], cx: &Context) -> Option<(Source, bool, Pending)> {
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
    let receiver = callee.field(b"value")?;
    let (source, element) = match receiver.ty() {
        b"identifier" => (Source::Name(text(receiver, src)?, receiver.start()), false),
        b"index_expression" => {
            let parts = receiver.children();
            let [base, index] = parts.as_slice() else {
                return None;
            };
            // A range takes a slice, not an element.
            if index.ty() == b"range_expression" {
                return None;
            }
            (place(*base, src, cx)?, true)
        }
        _ => return None,
    };
    let pending = Pending {
        chain: Chain {
            method: method.start()..method.end(),
            name: raw_text(method, src)?,
            call: callee.start()..callee.end(),
            ty: Owner::Unknown,
            built: Built::Literal,
            function: cx.function.clone(),
            iterated: None,
        },
        scope: cx.scope,
        segments: Vec::new(),
    };
    Some((source, element, pending))
}

// The collection a loop runs over: a place, borrowed or through the
// iterators that yield its elements.
fn collection(mut value: Node, src: &[u8], cx: &Context) -> Option<Taken> {
    let mut by = None;
    for _ in 0..LIMIT {
        value = match value.ty() {
            b"reference_expression" => value.field(b"value")?,
            b"parenthesized_expression" => value.children().into_iter().next()?,
            b"call_expression" => {
                let callee = value.field(b"function")?;
                let name = raw_text(callee.field(b"field")?, src)?;
                if callee.ty() != b"field_expression"
                    || !matches!(name.as_str(), "iter" | "iter_mut" | "into_iter")
                {
                    return None;
                }
                by = Some(name);
                callee.field(b"value")?
            }
            _ => return Some(Taken(place(value, src, cx)?, by)),
        };
    }
    None
}

fn place(n: Node, src: &[u8], cx: &Context) -> Option<Source> {
    match n.ty() {
        b"identifier" => Some(Source::Name(text(n, src)?, n.start())),
        b"field_expression" if n.field(b"value")?.ty() == b"self" => Some(Source::Field(
            cx.self_path.clone()?,
            text(n.field(b"field")?, src)?,
        )),
        _ => None,
    }
}

// What the written collection type `ty` holds, when that is a plain type or
// a reference to one.
fn held_by(mut ty: Node, src: &[u8], cx: &Context) -> Option<Held> {
    let unreferenced = |mut ty: Node| {
        for _ in 0..LIMIT {
            if ty.ty() != b"reference_type" {
                return Some(ty);
            }
            ty = ty.field(b"type")?;
        }
        None
    };
    ty = unreferenced(ty)?;
    let (element, collection) = match ty.ty() {
        b"array_type" => (ty.field(b"element")?, None),
        b"generic_type" => {
            let path = segments(ty, src)?;
            if !path
                .last()
                .is_some_and(|name| COLLECTIONS.contains(&name.as_str()))
            {
                return None;
            }
            let args = ty.field(b"type_arguments")?.children();
            (*args.first()?, Some((cx.scope, path)))
        }
        _ => return None,
    };
    let (scope, segments) = type_scope(segments(unreferenced(element)?, src)?, cx)?;
    Some(Held {
        scope,
        segments,
        collection,
    })
}
