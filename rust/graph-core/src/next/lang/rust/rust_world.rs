//! The types, traits and `impl` blocks of a repository's Rust files, matched
//! across files: which declaration a path names, following imports and
//! re-exports, which methods a type or a trait bound gives, and which types
//! implement a trait. Built on first use, once per run; every answer that
//! could name more than one declaration is no answer.
use super::*;
#[path = "included.rs"]
mod included;
use crate::syntax::rust_receivers::places::{
    collection_method, integer_method, Argument, Holder, Index, Integer, IntegerResult,
    IteratorScope, Member as Declared, Name, Origin, Part, Shape, Site, Step, Takes, Ty, Value,
};
use crate::syntax::rust_receivers::{Facts, Root, TypeRef};
use included::Included;
use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

/// A symbol, by its file's and its own position in the inventory.
pub(super) type At = (u32, u32);

/// Past this many implementations a call is left at the trait's method, as
/// interface calls of other languages are.
const FANOUT_CAP: usize = 8;
/// Supertraits one bound is followed through, and `impl` blocks for a smart
/// pointer or for other type arguments one call is matched with.
const MAX_TRAITS: usize = 256;
/// Modules one name is followed through.
const MAX_MODULES: usize = 64;
/// Parts of one type that are read: type arguments can multiply at each call.
const MAX_PARTS: usize = 256;
/// Bindings one receiver is followed through.
const MAX_BINDINGS: u32 = 16;

/// A pointer that stands for a dereference: of the one it holds, or of a
/// reference to that.
const DEREF: &str = "*";

/// Traits without methods: a bound on one supplies no call.
const MARKERS: &[&str] = &[
    "RefUnwindSafe",
    "Send",
    "Sized",
    "Sync",
    "Unpin",
    "UnwindSafe",
];

/// What the standard library's traits without type-specific methods supply,
/// with what their supertraits and blanket implementations add.
fn standard_methods(of: &str) -> Option<&'static [&'static str]> {
    Some(match of {
        "Any" => &["type_id"],
        "AsMut" => &["as_mut"],
        "AsRef" => &["as_ref"],
        "Binary" | "Debug" | "LowerExp" | "LowerHex" | "Octal" | "Pointer" | "UpperExp"
        | "UpperHex" => &["fmt"],
        "Borrow" => &["borrow"],
        "BorrowMut" => &["borrow", "borrow_mut"],
        "Clone" | "Copy" => &["clone", "clone_from", "to_owned"],
        "Default" => &["default"],
        "Deref" => &["deref"],
        "DerefMut" => &["deref", "deref_mut"],
        "Display" => &["fmt", "to_string"],
        "Drop" => &["drop"],
        "Eq" | "PartialEq" => &["eq", "ne"],
        "Error" => &[
            "cause",
            "description",
            "fmt",
            "provide",
            "source",
            "to_string",
        ],
        "Extend" => &["extend"],
        "From" => &["from"],
        "FromStr" => &["from_str"],
        "Future" | "IntoFuture" => &["into_future", "poll"],
        "Hash" => &["hash", "hash_slice"],
        "Into" => &["into"],
        "IntoIterator" => &["into_iter"],
        "Ord" => &[
            "clamp",
            "cmp",
            "eq",
            "ge",
            "gt",
            "le",
            "lt",
            "max",
            "min",
            "ne",
            "partial_cmp",
        ],
        "PartialOrd" => &["eq", "ge", "gt", "le", "lt", "ne", "partial_cmp"],
        "ToOwned" => &["clone_into", "to_owned"],
        "ToString" => &["to_string"],
        "TryFrom" => &["try_from"],
        "TryInto" => &["try_into"],
        _ => return None,
    })
}

/// Whether a trait this repository does not declare may supply a method:
/// one of its own when it is known, any common standard name when not.
fn outside_supplies(of: &str, method: &str) -> bool {
    match standard_methods(of) {
        Some(methods) => methods.contains(&method),
        None => !MARKERS.contains(&of) && STANDARD_METHODS.contains(&method),
    }
}

/// Method names of common standard traits. Beside a bound neither this
/// repository nor `standard_methods` declares, a call of one of these may
/// be that trait's.
const STANDARD_METHODS: &[&str] = &[
    "add",
    "as_any",
    "as_mut",
    "as_ref",
    "borrow",
    "borrow_mut",
    "by_ref",
    "bytes",
    "call",
    "chain",
    "clone",
    "clone_from",
    "cloned",
    "cmp",
    "collect",
    "count",
    "default",
    "deref",
    "deref_mut",
    "description",
    "div",
    "drop",
    "enumerate",
    "eq",
    "extend",
    "filter",
    "find",
    "finish",
    "flush",
    "fmt",
    "fold",
    "from",
    "from_str",
    "ge",
    "gt",
    "hash",
    "index",
    "index_mut",
    "into",
    "into_iter",
    "last",
    "le",
    "len",
    "lt",
    "map",
    "max",
    "min",
    "mul",
    "ne",
    "neg",
    "next",
    "next_back",
    "not",
    "nth",
    "partial_cmp",
    "poll",
    "provide",
    "read",
    "read_exact",
    "read_to_end",
    "read_to_string",
    "rem",
    "rev",
    "seek",
    "size_hint",
    "skip",
    "source",
    "sub",
    "sum",
    "take",
    "to_owned",
    "to_string",
    "try_from",
    "try_into",
    "type_id",
    "write",
    "write_all",
    "write_fmt",
    "write_str",
    "zip",
];

// Track declaration slots, not just type names. A default may refer to
// the same type with that slot supplied explicitly.
#[derive(Default)]
struct Expansion {
    active: Vec<(At, usize)>,
    parts: usize,
}

/// A trait a bound names, and its declaration in this repository, if any.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Bound {
    name: String,
    at: Option<At>,
    /// Ordered argument patterns, including references to impl parameters.
    arguments: Vec<Option<Key>>,
}

// One environment per candidate. A trait argument gives a structural
// identity. Receiver slots also carry the full value needed for bounds
// and return type substitution.
#[derive(Default, Clone)]
struct Bindings {
    arguments: HashMap<Key, Key>,
    values: HashMap<String, Val>,
}

impl Bindings {
    // A receiver's own bounds can determine a parameter that was not
    // supplied by the trait or the other receiver slots.
    fn argument(&self, index: usize, name: &str) -> Option<Key> {
        if let Some(value) = self.values.get(name) {
            return value.argument_key();
        }
        let Some(key) = self.arguments.get(&Key::Impl(name.into())) else {
            return Some(Key::Parameter(index, name.into()));
        };
        let mut left = MAX_PARTS;
        key.resolved(&self.arguments, &mut left)
    }

    fn constraints(&self, bounds: &[Bound]) -> Option<Vec<Bound>> {
        bounds
            .iter()
            .map(|b| {
                b.specialize(|i, name| {
                    let mut left = MAX_PARTS;
                    Key::Parameter(i, name.into()).resolved(&self.arguments, &mut left)
                })
            })
            .collect()
    }
}

impl Bound {
    fn external_marker(&self) -> bool {
        self.at.is_none() && MARKERS.contains(&self.name.as_str())
    }

    // Only receiver-relative Self remains here. A caller's explicit
    // Self was resolved in its own scope before candidate selection.
    fn on_receiver(&self, pattern: &Val) -> std::borrow::Cow<'_, Bound> {
        if !self
            .arguments
            .iter()
            .flatten()
            .any(|k| k.contains(&Key::SelfType))
        {
            return std::borrow::Cow::Borrowed(self);
        }
        let receiver = pattern.structural_key(true);
        let mut bound = self.clone();
        let mut left = MAX_PARTS;
        let bindings = receiver.map(|key| HashMap::from([(Key::SelfType, key)]));
        for arg in &mut bound.arguments {
            if let Some(key) = arg.as_ref().filter(|k| k.contains(&Key::SelfType)) {
                *arg = bindings.as_ref().and_then(|b| key.resolved(b, &mut left));
            }
        }
        std::borrow::Cow::Owned(bound)
    }

    fn agrees(&self, arguments: &[Option<Key>]) -> bool {
        self.fit(arguments, &mut Bindings::default()) == Fit::Yes
    }

    fn fit(&self, arguments: &[Option<Key>], bindings: &mut Bindings) -> Fit {
        if self.arguments.len() != arguments.len() {
            return Fit::No;
        }
        self.arguments
            .iter()
            .zip(arguments)
            .map(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => a.fit(b, &mut bindings.arguments),
                _ => Fit::Unknown,
            })
            .min()
            .unwrap_or(Fit::Yes)
    }
}

/// A type as far as the repository tells.
#[derive(Clone, Debug, PartialEq)]
enum Val {
    Type(At, Rc<[Val]>),
    Composite(Shape, Rc<[Val]>),
    /// A named type this repository does not declare.
    Foreign(String, Rc<[Val]>),
    Bounds {
        traits: Vec<Bound>,
        param: Option<String>,
        dynamic: bool,
        allows_unsized: bool,
    },
    Held(Holder, Box<Val>),
    /// Scalar identity selects a specialization. Bounds supply methods on
    /// the scalar itself after a field or return type is instantiated.
    Primitive(String, Vec<Bound>),
    Literal(String),
    Unknown,
}

impl Val {
    fn unborrow(self) -> Self {
        self.receiver().0
    }

    // Method lookup may dereference several layers before selecting the
    // collection. The nearest reference determines its IntoIterator item.
    fn receiver(mut self) -> (Self, Option<bool>) {
        let mut borrow = None;
        while let Self::Composite(Shape::Reference { mutable }, items) = self {
            borrow = Some(mutable);
            self = items.first().cloned().unwrap_or(Self::Unknown);
        }
        (self, borrow)
    }

    // Both a range subscript and get(range) project a slice, even
    // when the input was an array or vector. get adds its own borrow.
    fn range_slice(self) -> Option<Self> {
        let mut ty = self;
        while let Self::Held(Holder::Pointer { .. }, inner) = ty {
            ty = inner.unborrow();
        }
        let Self::Held(Holder::Many("[]" | "Vec"), item) = ty.projection() else {
            return None;
        };
        Some(Self::Composite(Shape::Slice, vec![*item].into()))
    }

    fn iteration_item(self, borrow: Option<bool>) -> Option<Self> {
        match self.projection() {
            iter @ Self::Foreign(..) => iter.iterator_item(),
            Self::Held(Holder::Many(_), item) => Some(match borrow {
                Some(mutable) => item.borrowed(mutable),
                None => *item,
            }),
            _ => None,
        }
    }

    // Keep the concrete type until consumption. Two adapters with identical
    // items can have different extension methods, even later in a chain.
    fn collection_iterator(&self, borrow: Option<bool>, drain: bool) -> Option<Self> {
        let kind = self.collection()?;
        let (_, args) = self.shape_and_args()?;
        let module = match kind {
            "[]" if borrow.is_none() => "array",
            "[]" => "slice",
            "Vec" if borrow.is_some() => "slice",
            "Vec" => "vec",
            "VecDeque" => "collections::vec_deque",
            "LinkedList" => "collections::linked_list",
            "HashSet" => "collections::hash_set",
            "BTreeSet" => "collections::btree_set",
            "BinaryHeap" => "collections::binary_heap",
            _ => return None,
        };
        let name = match borrow {
            Some(false) => "Iter",
            Some(true) => "IterMut",
            None if drain => "Drain",
            None => "IntoIter",
        };
        // Borrowed iterators carry the element, never the array length or
        // hasher. Owned ones keep the length or a non-default allocator.
        let mut params = vec![args.first()?.clone()];
        if borrow.is_none() {
            let slot = if kind == "HashSet" { 2 } else { 1 };
            params.extend(args.get(slot).cloned());
        }
        Some(Self::Foreign(
            format!("std::{module}::{name}"),
            params.into(),
        ))
    }

    fn iterator_item(&self) -> Option<Self> {
        if let Self::Composite(Shape::Reference { mutable: true }, args) = self {
            return args.first()?.iterator_item();
        }
        let Self::Foreign(path, args) = self else {
            return None;
        };
        let first = args.first()?;
        let (module, name) = path.rsplit_once("::")?;
        if module == "std::iter" {
            let item = first.iterator_item()?;
            return match name {
                "Enumerate" => Some(Self::Composite(
                    Shape::Tuple,
                    vec![Self::Primitive("usize".into(), Vec::new()), item].into(),
                )),
                "Copied" | "Cloned" => {
                    let Self::Composite(Shape::Reference { mutable: false }, args) = item else {
                        return None;
                    };
                    args.first().cloned()
                }
                "Rev" | "Take" => Some(item),
                _ => None,
            };
        }
        match (module, name) {
            (
                "std::slice" | "std::collections::vec_deque" | "std::collections::linked_list",
                "IterMut",
            ) => Some(first.clone().borrowed(true)),
            (
                "std::slice"
                | "std::collections::vec_deque"
                | "std::collections::linked_list"
                | "std::collections::btree_set"
                | "std::collections::hash_set"
                | "std::collections::binary_heap",
                "Iter",
            ) => Some(first.clone().borrowed(false)),
            (
                "std::vec"
                | "std::collections::vec_deque"
                | "std::collections::hash_set"
                | "std::collections::binary_heap",
                "Drain" | "IntoIter",
            )
            | (
                "std::array" | "std::collections::linked_list" | "std::collections::btree_set",
                "IntoIter",
            ) => Some(first.clone()),
            _ => None,
        }
    }

    fn deref_source(&self) -> &Self {
        // Pin<P> dereferences to P::Target, not P.
        let mut ty = self;
        while let Self::Held(
            Holder::Pointer {
                name: "Pin",
                standard: true,
            },
            inner,
        ) = ty
        {
            ty = inner;
        }
        ty
    }

    fn pointer_target(&self) -> Option<&Self> {
        match self.deref_source() {
            Self::Composite(Shape::Reference { .. }, items) => items.first(),
            Self::Held(Holder::Pointer { .. }, inner) => Some(inner),
            _ => None,
        }
    }

    fn is_string(&self) -> bool {
        matches!(self, Self::Foreign(name, args) if name == "String" && args.is_empty())
    }

    fn deref_target(&self, mutable: bool) -> Option<Self> {
        let ty = self.deref_source();
        match ty {
            Self::Composite(Shape::Reference { mutable: writable }, items)
                if !mutable || *writable =>
            {
                items.first().cloned()
            }
            _ if ty.is_string() => Some(Self::Primitive("str".into(), Vec::new())),
            _ => {
                let (Shape::Wrapper(holder), args) = ty.shape_and_args()? else {
                    return None;
                };
                let item = args.first()?.clone();
                match holder {
                    Holder::Many("Vec") => Some(Self::Composite(Shape::Slice, vec![item].into())),
                    Holder::Pointer {
                        name: "Box" | "RefMut" | "MutexGuard" | "RwLockWriteGuard",
                        standard: true,
                    } => Some(item),
                    Holder::Pointer {
                        name: "Rc" | "Arc" | "Ref" | "RwLockReadGuard",
                        standard: true,
                    } if !mutable => Some(item),
                    _ => None,
                }
            }
        }
    }

    // Only the standard wrappers have these trailing defaults. Keep the
    // compact representation for projection and repeated parameter equality.
    fn wrapper_defaults(holder: Holder) -> &'static [&'static str] {
        const GLOBAL: &str = "std::alloc::Global";
        match holder {
            Holder::Many("HashSet") => &["std::hash::RandomState", GLOBAL],
            Holder::Many("Vec" | "VecDeque" | "BTreeSet" | "BinaryHeap" | "LinkedList")
            | Holder::Pointer {
                name: "Box" | "Rc" | "Arc",
                standard: true,
            } => &[GLOBAL],
            _ => &[],
        }
    }

    fn wrapper(holder: Holder, mut args: Vec<Self>) -> Self {
        let defaults = Self::wrapper_defaults(holder);
        while let [_, rest @ .., Self::Foreign(path, params)] = args.as_slice() {
            if !params.is_empty() || defaults.get(rest.len()) != Some(&path.as_str()) {
                break;
            }
            args.pop();
        }
        if args.len() == 1 {
            Self::Held(holder, Box::new(args.remove(0)))
        } else {
            Self::Composite(Shape::Wrapper(holder), args.into())
        }
    }

    fn shape_and_args(&self) -> Option<(Shape, &[Self])> {
        match self {
            Self::Held(h, item) => Some((Shape::Wrapper(*h), std::slice::from_ref(item.as_ref()))),
            Self::Composite(shape, args) => Some((*shape, args)),
            _ => None,
        }
    }

    // Bind and check the same slots at the wider written arity. Only
    // declared defaults can fill a missing argument. Nested comparisons
    // continue to consume the caller's matching budget.
    fn matching_parts<'a>(&'a self, other: &'a Self) -> Option<(Cow<'a, [Self]>, Cow<'a, [Self]>)> {
        let (shape, left) = self.shape_and_args()?;
        let (other, right) = other.shape_and_args()?;
        if shape != other {
            return None;
        }
        let arity = left.len().max(right.len());
        let align = |args: &'a [Self]| {
            if args.len() == arity {
                return Some(Cow::Borrowed(args));
            }
            let Shape::Wrapper(holder) = shape else {
                return None;
            };
            let missing =
                Self::wrapper_defaults(holder).get(args.len().checked_sub(1)?..arity - 1)?;
            let mut expanded = args.to_vec();
            expanded.extend(
                missing
                    .iter()
                    .map(|name| Self::Foreign((*name).into(), Rc::default())),
            );
            Some(Cow::Owned(expanded))
        };
        Some((align(left)?, align(right)?))
    }

    fn collection(&self) -> Option<&'static str> {
        match self {
            Self::Held(Holder::Many(name), _)
            | Self::Composite(Shape::Wrapper(Holder::Many(name)), _) => Some(name),
            Self::Composite(Shape::Array | Shape::Slice, _) => Some("[]"),
            _ => None,
        }
    }

    fn borrowed(self, mutable: bool) -> Self {
        Self::Composite(Shape::Reference { mutable }, vec![self].into())
    }

    // Identify the underlying sequence for evidence and index checks only.
    // Method selection still tests the original receiver, including borrows.
    fn method_base(&self) -> &Self {
        let mut base = self;
        loop {
            match base {
                Self::Composite(Shape::Reference { .. }, args) if !args.is_empty() => {
                    base = &args[0]
                }
                Self::Held(Holder::Pointer { .. }, inner) => base = inner,
                _ => return base,
            }
        }
    }

    fn mutable_iterator(&self) -> bool {
        matches!(
            self.collection(),
            Some("[]" | "Vec" | "VecDeque" | "LinkedList")
        )
    }

    // The standard IntoIterator implementations take the collection by
    // value or one reference to it. Unsized slices require a reference.
    fn into_iter_receiver(&self, collection: &Self) -> bool {
        match self {
            Self::Composite(Shape::Reference { mutable }, inner) => {
                inner.first() == Some(collection) && (!mutable || collection.mutable_iterator())
            }
            Self::Composite(Shape::Slice, _) => false,
            _ => self == collection,
        }
    }

    // Rust tries each dereference, then shared and mutable borrows of it.
    // An inherent method wins a tie. Another trait at the same receiver
    // as a standard trait can make the call ambiguous.
    fn method_candidates(
        &self,
        collection: &Self,
        name: &str,
        legacy_array: bool,
        takes: Takes,
        trait_method: bool,
    ) -> Vec<Self> {
        let owners = collection_method(name).map_or(&[][..], |(_, owners)| owners);
        let standard = match collection {
            Self::Held(Holder::Many("Vec"), item) if owners.contains(&"[]") => {
                Self::Composite(Shape::Slice, vec![(**item).clone()].into())
            }
            Self::Composite(Shape::Array, items) if takes != Takes::Value && !trait_method => {
                let Some(item) = items.first() else {
                    return Vec::new();
                };
                Self::Composite(Shape::Slice, vec![item.clone()].into())
            }
            Self::Composite(Shape::Wrapper(Holder::Many("Vec")), items)
                if owners.contains(&"[]") =>
            {
                let Some(item) = items.first() else {
                    return Vec::new();
                };
                Self::Composite(Shape::Slice, vec![item.clone()].into())
            }
            _ => collection.clone(),
        };
        let target = if takes == Takes::Value {
            standard.clone()
        } else {
            standard.clone().borrowed(takes == Takes::Mut)
        };
        let mut candidates = Vec::new();
        let mut current = self;
        // The dereference markers preserve original layers for qualified
        // dispatch. Dot lookup starts after the explicit adjustments.
        let mut explicit = 0;
        while let Self::Held(Holder::Pointer { name: DEREF, .. }, pointer) = current {
            explicit += 1;
            current = pointer;
        }
        for _ in 0..explicit {
            let Some(target) = current.pointer_target() else {
                return candidates;
            };
            current = target;
        }
        loop {
            for candidate in [
                current.clone(),
                current.clone().borrowed(false),
                current.clone().borrowed(true),
            ] {
                if name == "into_iter" && collection.collection().is_some() {
                    if candidate.into_iter_receiver(collection)
                        && !(legacy_array && candidate == *collection)
                    {
                        candidates.push(candidate);
                        return candidates;
                    }
                } else if candidate == target {
                    if trait_method {
                        candidates.push(candidate);
                    }
                    return candidates;
                }
                candidates.push(candidate);
            }
            match current.pointer_target() {
                Some(target) => current = target,
                None if current != &standard => current = &standard,
                None => break,
            }
        }
        candidates
    }

    // Element and unwrap operations see the first argument. Matching an
    // implementation must still see the whole type, including length or error.
    fn projection(self) -> Self {
        if let Self::Composite(shape, items) = &self {
            let holder = match shape {
                Shape::Array | Shape::Slice => Holder::Many("[]"),
                Shape::Wrapper(h) => *h,
                _ => return self,
            };
            if let Some(first) = items.first() {
                return Self::Held(holder, Box::new(first.clone()));
            }
        }
        self
    }

    // Only the outer name is an index key. An argument compared with
    // a written bound must keep every type and const slot.
    fn argument_key(&self) -> Option<Key> {
        self.structural_key(false)
    }

    fn structural_key(&self, pattern: bool) -> Option<Key> {
        let application = |base: Key, args: &[Val]| {
            if args.is_empty() {
                return base;
            }
            Key::Composite(
                Shape::Application,
                std::iter::once(Some(base))
                    .chain(args.iter().map(|a| a.structural_key(pattern)))
                    .collect(),
            )
        };
        let wrapper = |h: Holder, args: &[Val]| {
            let name = match h {
                Holder::Pointer { name: n, .. }
                | Holder::Maybe(n)
                | Holder::Many(n)
                | Holder::Lock(n) => n,
                Holder::Cell => "RefCell",
            };
            let path = match name {
                "Arc" | "Mutex" | "RwLock" => format!("std::sync::{name}"),
                "Rc" => "std::rc::Rc".into(),
                "RefCell" | "Ref" | "RefMut" => format!("std::cell::{name}"),
                "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard" => {
                    format!("std::sync::{name}")
                }
                "Pin" => "std::pin::Pin".into(),
                "VecDeque" | "HashSet" | "BTreeSet" | "BinaryHeap" | "LinkedList" => {
                    format!("std::collections::{name}")
                }
                _ => name.into(),
            };
            application(Key::Foreign(path), args)
        };
        Some(match self {
            Val::Bounds {
                param: Some(name), ..
            } if pattern => Key::Impl(name.clone()),
            Val::Type(at, args) => application(Key::Type(*at), args),
            Val::Foreign(name, args) => application(Key::Foreign(name.clone()), args),
            Val::Primitive(name, _) => Key::Foreign(name.clone()),
            Val::Literal(n) => Key::Literal(n.clone()),
            Val::Held(h, inner) => wrapper(*h, std::slice::from_ref(inner)),
            Val::Composite(Shape::Wrapper(h), args) => wrapper(*h, args),
            Val::Composite(shape, items) => Key::Composite(
                *shape,
                items.iter().map(|a| a.structural_key(pattern)).collect(),
            ),
            _ => return None,
        })
    }

    fn key(&self) -> Option<Key> {
        match self {
            Val::Type(at, _) => Some(Key::Type(*at)),
            Val::Foreign(name, _) | Val::Primitive(name, _) => Some(Key::Foreign(name.clone())),
            _ => None,
        }
    }

    // Equality of two unresolved slots does not establish type identity.
    fn has_unknown(&self) -> bool {
        match self {
            Val::Unknown => true,
            Val::Composite(_, items) | Val::Type(_, items) | Val::Foreign(_, items) => {
                items.iter().any(Val::has_unknown)
            }
            Val::Held(_, held) => held.has_unknown(),
            _ => false,
        }
    }

    /// The number of its parts, counted up to `limit`.
    fn parts(&self, limit: usize) -> usize {
        if limit == 0 {
            return 1;
        }
        match self {
            Val::Composite(_, arguments) | Val::Type(_, arguments) | Val::Foreign(_, arguments) => {
                arguments
                    .iter()
                    .fold(1, |n, a| if n > limit { n } else { n + a.parts(limit - n) })
            }
            Val::Bounds { traits, .. } => 1 + traits.len(),
            Val::Held(_, held) => 1 + held.parts(limit - 1),
            Val::Primitive(_, bounds) => 1 + bounds.len(),
            Val::Literal(_) | Val::Unknown => 1,
        }
    }

    fn within_limit(self) -> Val {
        if self.parts(MAX_PARTS) > MAX_PARTS {
            Val::Unknown
        } else {
            self
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    SelfType,
    Type(At),
    Composite(Shape, Vec<Option<Key>>),
    Parameter(usize, String),
    // Impl parameters live in a separate scope even when a caller
    // uses exactly the same names and positions.
    Impl(String),
    Inferred,
    Foreign(String),
    Literal(String),
}

impl Key {
    fn indexable(&self) -> bool {
        match self {
            Self::SelfType | Self::Parameter(..) | Self::Impl(_) | Self::Inferred => false,
            Self::Composite(_, parts) => parts
                .iter()
                .all(|p| p.as_ref().is_some_and(Self::indexable)),
            Self::Foreign(path) => path.starts_with("std::") || !path.contains("::"),
            _ => true,
        }
    }

    // Follow substitutions through nested arguments, bounding expansion
    // even when a parameter occurs many times.
    fn resolved(&self, bindings: &HashMap<Key, Key>, left: &mut usize) -> Option<Key> {
        *left = left.checked_sub(1)?;
        match self {
            Self::SelfType | Self::Impl(_) | Self::Parameter(..) if bindings.contains_key(self) => {
                bindings.get(self)?.resolved(bindings, left)
            }
            Self::Composite(shape, parts) => {
                let mut resolved = Vec::new();
                for part in parts {
                    resolved.push(Some(part.as_ref()?.resolved(bindings, left)?));
                }
                Some(Self::Composite(*shape, resolved))
            }
            _ => Some(self.clone()),
        }
    }

    fn contains(&self, variable: &Key) -> bool {
        match self {
            Self::Composite(_, parts) => parts.iter().flatten().any(|p| p.contains(variable)),
            _ => self == variable,
        }
    }

    fn fit(&self, other: &Self, bindings: &mut HashMap<Key, Key>) -> Fit {
        match (self, other) {
            (Self::Inferred, key) | (key, Self::Inferred) => {
                let mut left = MAX_PARTS;
                if key.resolved(bindings, &mut left).is_some() {
                    Fit::Yes
                } else {
                    Fit::Unknown
                }
            }
            (value, var @ (Self::Impl(_) | Self::Parameter(..)))
            | (var @ (Self::Impl(_) | Self::Parameter(..)), value) => {
                let mut left = MAX_PARTS;
                let (Some(var), Some(value)) = (
                    var.resolved(bindings, &mut left),
                    value.resolved(bindings, &mut left),
                ) else {
                    return Fit::Unknown;
                };
                if var == value {
                    return Fit::Yes;
                }
                if !matches!(var, Self::Impl(_) | Self::Parameter(..)) {
                    return var.fit(&value, bindings);
                }
                // A finite type cannot contain itself.
                if value.contains(&var) {
                    return Fit::No;
                }
                bindings.insert(var, value);
                Fit::Yes
            }
            (Self::Foreign(a), Self::Foreign(b)) => foreign_fit(a, b),
            (Self::Composite(x, a), Self::Composite(y, b)) if x == y && a.len() == b.len() => a
                .iter()
                .zip(b)
                .map(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => a.fit(b, bindings),
                    _ => Fit::Unknown,
                })
                .min()
                .unwrap_or(Fit::Yes),
            _ if self == other => Fit::Yes,
            _ => Fit::No,
        }
    }
}

// Keep the path selected by imports, including module aliases. A bare
// prelude name and its defining path denote the same standard type.
// Unresolved names and competing globs do not establish identity.
fn foreign_type(name: &Name) -> Option<String> {
    if name.ty.is_none()
        && name.plain
        && matches!(
            name.name.as_str(),
            "String" | "Vec" | "Box" | "Option" | "Result"
        )
    {
        return Some(name.name.clone());
    }
    let TypeRef::Elsewhere {
        name: item,
        module: (Root::Crate(root), path),
        exact: false,
    } = name.ty.as_ref()?
    else {
        return None;
    };
    let standard = matches!(root.as_str(), "std" | "core" | "alloc");
    let root = if standard { "std" } else { root.as_str() };
    let mut parts = vec![root];
    parts.extend(path.iter().map(String::as_str));
    parts.push(item);
    // The collections module also exports the types of its submodules.
    // Retain the module for other items, e.g. hash_map::Iter vs btree_map::Iter.
    match parts.as_slice() {
        ["std", "string", "String"]
        | ["std", "vec", "Vec"]
        | ["std", "boxed", "Box"]
        | ["std", "option", "Option"]
        | ["std", "result", "Result"] => Some(item.clone()),
        ["std", "collections", "hash_map", "RandomState" | "DefaultHasher"] => {
            Some(format!("std::hash::{item}"))
        }
        ["std", "collections", "hash_map", "HashMap"]
        | ["std", "collections", "hash_set", "HashSet"]
        | ["std", "collections", "btree_map", "BTreeMap"]
        | ["std", "collections", "btree_set", "BTreeSet"]
        | ["std", "collections", "vec_deque", "VecDeque"]
        | ["std", "collections", "linked_list", "LinkedList"]
        | ["std", "collections", "binary_heap", "BinaryHeap"] => {
            Some(format!("std::collections::{item}"))
        }
        _ => Some(parts.join("::")),
    }
}

// Two spellings outside the inventory may be reexports of one type.
// Only known standard types can disprove each other by path alone.
fn foreign_fit(a: &str, b: &str) -> Fit {
    let standard = |path: &str| path.starts_with("std::") || !path.contains("::");
    if a == b {
        Fit::Yes
    } else if standard(a) && standard(b) {
        Fit::No
    } else {
        Fit::Unknown
    }
}

// Parameters can occur anywhere in a default or supertrait argument.
// Bound expansion since each step can duplicate an earlier argument.
fn fill_argument(
    slot: &mut Option<Key>,
    mut sub: Option<&dyn Fn(usize, &str) -> Option<Key>>,
    left: &mut usize,
) -> Option<()> {
    *left = left.checked_sub(1)?;
    if let (Some(Key::Parameter(i, name)), Some(source)) = (&*slot, sub) {
        *slot = source(*i, name);
        // Count inserted parts without substituting them a second time.
        sub = None;
    }
    if let Some(Key::Composite(_, items)) = slot {
        for item in items {
            fill_argument(item, sub, left)?;
        }
    }
    Some(())
}

impl Bound {
    fn specialize(&self, lookup: impl Fn(usize, &str) -> Option<Key>) -> Option<Bound> {
        let mut bound = self.clone();
        let mut left = MAX_PARTS;
        for arg in &mut bound.arguments {
            fill_argument(arg, Some(&lookup), &mut left)?;
        }
        Some(bound)
    }
}

struct Trait {
    at: At,
    supers: Vec<Bound>,
    inputs: HashMap<String, usize>,
    methods: HashMap<String, At>,
    /// The methods of `impl dyn Tr`, which a trait object answers first.
    inherent: HashMap<String, Vec<(Vec<Bound>, At)>>,
    impls: Vec<usize>,
    /// Whether an `impl<T> Tr for T` implements it for unnamed types.
    blanket: bool,
    /// Receivers without a nominal type key, including bounded blankets.
    patterns: Vec<(Rc<Val>, Vec<Option<Key>>)>,
}

struct Impl {
    /// The trait, by position, or the name of one not declared here.
    of: Option<Result<usize, String>>,
    receiver: Rc<Val>,
    /// The type arguments of the trait.
    arguments: Vec<Option<Key>>,
    on: Rc<[Val]>,
    methods: HashMap<String, At>,
}

#[derive(Default)]
struct Traits {
    all: Vec<Trait>,
    by_symbol: HashMap<At, usize>,
    impls: Vec<Impl>,
    /// What the `impl` blocks of each type give each method name: its own
    /// method, or else those of its traits.
    given: HashMap<At, HashMap<String, Given>>,
    /// Trait impl indices for each type, including distinct specializations.
    implemented: HashMap<Key, Vec<usize>>,
    /// The `impl` blocks of each trait, for every type and for each.
    groups: HashMap<(usize, Option<Key>), Group>,
    /// Pointer implementations indexed by wrapper and nominal pointee
    /// when present. The complete pattern decides applicability.
    pointers: HashMap<(&'static str, Option<At>), Vec<usize>>,
    // Unique inherent constants by resolved nominal owner and value name.
    constants: HashMap<At, HashMap<String, Option<Rc<Val>>>>,
    /// Visible candidates must be checked before projecting a standard result.
    competitors: HashMap<String, Vec<(usize, Rc<Val>)>>,
    /// The `impl` of each method.
    owner: HashMap<At, usize>,
    /// The trait of each method a trait declares, by symbol id.
    declared: HashMap<String, usize>,
    /// How each method takes its receiver.
    takes: HashMap<At, Takes>,
    /// Pointer layers around Self in an explicitly typed first parameter.
    receivers: HashMap<At, Vec<&'static str>>,
}

#[test]
fn rust_dot_eligibility_requires_positive_receiver_evidence() {
    let mut traits = Traits::default();
    let method = (0, 0);
    assert_eq!(traits.receiver(method), None);
    for takes in [
        Takes::None,
        Takes::Value,
        Takes::Shared,
        Takes::Mut,
        Takes::Pointer,
    ] {
        traits.takes.insert(method, takes);
        assert_eq!(traits.receiver(method), Some(takes != Takes::None));
    }
}

#[test]
fn rust_dot_eligibility_leaves_missing_impl_facts_to_the_name_pass() {
    // The declaration scan found a method in another file, but that file
    // supplied no receiver facts. Model the post-parse state deterministically.
    let inv = Inventory::default();
    let registry = modules::RustRegistry::new(&inv);
    let ty = (0, 0);
    let method = (1, 0);
    for (takes, expected) in [
        (None, Call::Undecided),
        (Some(Takes::None), Call::Nothing),
        (
            Some(Takes::Shared),
            Member::Own(method).call(Through::Parameter),
        ),
    ] {
        let world = World::default();
        let mut traits = Traits::default();
        traits
            .given
            .entry(ty)
            .or_default()
            .entry("go".into())
            .or_default()
            .of_traits
            .push(method);
        if let Some(takes) = takes {
            traits.takes.insert(method, takes);
        }
        world.traits.get_or_init(|| traits);
        let resolver = Resolver {
            inv: &inv,
            registry: &registry,
            world: &world,
            facts: &|_| None,
        };
        assert_eq!(
            resolver
                .value_method(ty, &[], "go")
                .call(Through::Parameter),
            expected
        );
    }
}

impl Traits {
    // None means there is no parameter evidence. Only Some(false)
    // establishes that the function is receiverless.
    fn receiver(&self, method: At) -> Option<bool> {
        self.takes.get(&method).map(|t| *t != Takes::None)
    }

    fn take(&mut self, written: &[Declared], methods: &HashMap<String, At>) {
        for (name, _, takes) in written {
            if let Some(&method) = methods.get(name) {
                self.takes.entry(method).or_insert(*takes);
            }
        }
    }
}

#[derive(Default)]
struct Given {
    /// One for each type the `impl` blocks give the type's parameters.
    own: Vec<At>,
    of_traits: Vec<At>,
}

/// The `impl` blocks of one trait, by the first type argument they give it.
#[derive(Default)]
struct Group {
    all: Vec<usize>,
    by: HashMap<Option<Key>, Vec<usize>>,
}

impl Group {
    fn add(&mut self, index: usize, arguments: &[Option<Key>]) {
        // An unresolved argument or a possible reexport needs a structural
        // comparison. Use the same criterion when looking up a bound.
        let first = arguments.first().cloned().flatten().filter(Key::indexable);
        self.all.push(index);
        self.by.entry(first).or_default().push(index);
    }

    /// Those the first type argument of a bound does not rule out.
    fn near(&self, bound: &Bound) -> impl Iterator<Item = usize> + '_ {
        let of = |key: &Option<Key>| self.by.get(key).map_or(&[][..], Vec::as_slice);
        let (known, open) = match bound.arguments.first() {
            Some(first @ Some(key)) if key.indexable() => (of(first), of(&None)),
            _ => (&self.all[..], &[][..]),
        };
        known.iter().chain(open).copied()
    }
}

/// What a call through a trait reaches.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Reach {
    /// The trait's own method, or the one of its `impl dyn Tr`.
    pub method: At,
    /// The implementations, unless there are too many to name.
    pub implementations: Vec<At>,
    /// The bounds that name the trait, with the type arguments they give it.
    asked: Vec<Bound>,
}

/// How a receiver's type was found, for the relation's confidence.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Through {
    Own,
    Parameter,
    Local,
    Field,
    /// A collection carries an explicit element type that the
    /// ordinary call-chain pass cannot infer from a method name.
    Element,
    /// A resolved factory that a name-only chain cannot identify.
    Factory {
        assigned: bool,
    },
    /// An unwrapped value or a call's result.
    Result,
    /// A type parameter before `::`.
    Path,
    /// The type or trait itself before `::`.
    Named,
}

/// What a call site calls.
#[derive(Debug, PartialEq)]
pub(super) enum Call {
    /// Nothing the declarations decide.
    Undecided,
    /// No declaration of this repository.
    Nothing,
    /// The one method of a known type, or a trait's default for it.
    Method {
        method: At,
        inherited: bool,
        through: Through,
    },
    Trait(Reach, Through),
}

/// Conjunction takes the minimum and alternative proofs the maximum.
/// An external requirement can preserve a unique target, but cannot
/// establish priority over a competing method.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    No,
    Unknown,
    External,
    Yes,
}

/// What a type's `impl` blocks and traits give a method name.
#[derive(Clone, Copy)]
enum Member {
    Missing,
    /// A constraint prevents choosing between plausible declarations.
    Uncertain,
    /// More than one declaration.
    Several,
    /// The method of an `impl`.
    Own(At),
    /// A trait's default method.
    Inherited(At),
}

impl Member {
    fn call(self, through: Through) -> Call {
        let (method, inherited) = match self {
            Member::Missing | Member::Uncertain => return Call::Nothing,
            Member::Several => return Call::Undecided,
            Member::Own(method) => (method, false),
            Member::Inherited(method) => (method, true),
        };
        Call::Method {
            method,
            inherited,
            through,
        }
    }
}

#[derive(Default)]
struct Files {
    paths: HashMap<String, u32>,
    /// The crate and module path of each Rust file, when known.
    places: HashMap<u32, (String, Vec<String>)>,
    modules: HashMap<(String, Vec<String>), Vec<u32>>,
    types: HashMap<String, Vec<At>>,
    ids: HashMap<String, At>,
}

/// The arguments of `Resolver::declaration`.
type ReachKey = (Vec<Bound>, bool, bool, Access, String);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Access {
    Path,
    Dot(Option<Key>),
}

// A missing edition leaves two possible array dot-call desugarings.
// Keep a single choice throughout an expression, including its indices.
struct Evaluation {
    remaining: usize,
    legacy: bool,
    unknown_edition: bool,
}

/// One run's answers.
#[derive(Default)]
pub(super) struct World {
    files: OnceCell<Files>,
    included: OnceCell<Included>,
    types: RefCell<HashMap<(u32, TypeRef), Found>>,
    values: RefCell<HashMap<(u32, usize), Rc<Val>>>,
    traits: OnceCell<Traits>,
    reach: RefCell<HashMap<ReachKey, Option<Reach>>>,
    implementations: RefCell<HashMap<String, Vec<At>>>,
    methods: RefCell<HashMap<(At, String), Member>>,
}

/// The world with what it reads: the inventory, the crates of its manifests
/// and the facts of a file by its path.
pub(super) struct Resolver<'r> {
    pub inv: &'r Inventory,
    pub registry: &'r modules::RustRegistry,
    pub world: &'r World,
    pub facts: &'r dyn Fn(&str) -> Option<Rc<Facts>>,
}

/// Whether a name was found once, or could mean several declarations.
type Found = Result<Option<At>, ()>;

impl<'r> Resolver<'r> {
    pub(super) fn symbol(&self, at: At) -> &'r Symbol {
        &self.inv.files[at.0 as usize].symbols[at.1 as usize]
    }

    fn path(&self, file: u32) -> &'r str {
        &self.inv.files[file as usize].path
    }

    fn files(&self) -> &'r Files {
        self.world.files.get_or_init(|| {
            let mut out = Files::default();
            for (i, f) in self.inv.files.iter().enumerate() {
                let i = i as u32;
                if f.language != "Rust" || f.skip {
                    continue;
                }
                out.paths.insert(f.path.clone(), i);
                if let Some(place) = self.registry.place(&f.path) {
                    out.modules.entry(place.clone()).or_default().push(i);
                    out.places.insert(i, place);
                }
                for (j, s) in f.symbols.iter().enumerate().filter(|(_, s)| is_type(s)) {
                    let name = s.name.strip_prefix("r#").unwrap_or(&s.name);
                    let at = (i, j as u32);
                    out.types.entry(name.to_owned()).or_default().push(at);
                    out.ids.insert(s.id.as_str().to_owned(), at);
                }
            }
            out
        })
    }

    pub(super) fn file(&self, path: &str) -> Option<u32> {
        self.files().paths.get(path).copied()
    }

    fn krate(&self, file: u32, root: &Root) -> Option<String> {
        match root {
            Root::Own => self.files().places.get(&file).map(|p| p.0.clone()),
            Root::Crate(head) => self.registry.crate_named(self.path(file), head),
        }
    }

    /// The type symbol a path written in `file` names. A type of another
    /// file is found by its crate and module path, through the imports of
    /// the modules on the way, or else, for a path that names that module,
    /// as the one Rust type of that name outside `file`; when several
    /// remain, none. A path into a crate this repository does not declare
    /// names nothing.
    pub(super) fn type_symbol(&self, file: u32, ty: &TypeRef) -> Option<At> {
        self.lookup_type(file, ty).ok().flatten()
    }

    // Preserve ambiguity and budget failures separately from an absent type.
    fn lookup_type(&self, file: u32, ty: &TypeRef) -> Found {
        let key = (file, ty.clone());
        if let Some(found) = self.world.types.borrow().get(&key) {
            return *found;
        }
        let found = self.follow(file, ty, &mut HashSet::new());
        self.world.types.borrow_mut().insert(key, found);
        found
    }

    fn follow(
        &self,
        file: u32,
        ty: &TypeRef,
        seen: &mut HashSet<(String, Vec<String>, String)>,
    ) -> Found {
        fn one(mut found: impl Iterator<Item = At>) -> Found {
            match (found.next(), found.next()) {
                (Some(_), Some(_)) => Err(()),
                (found, _) => Ok(found),
            }
        }
        let types = &self.files().types;
        let named = |name: &str| types.get(name).into_iter().flatten().copied();
        match ty {
            TypeRef::Here { name, end } => {
                one(named(name).filter(|&s| s.0 == file && self.symbol(s).source_end_byte == *end))
            }
            TypeRef::Elsewhere {
                name,
                module: (root, path),
                exact,
            } => {
                // A binary may include a module whose library namesake is
                // also in the inventory. Resolve the explicit module first.
                if let (Root::Own, [module]) = (root, path.as_slice()) {
                    if let Some(target) = self.included_module(file, module)? {
                        return one(named(name).filter(|s| s.0 == target));
                    }
                }
                let Some(krate) = self.krate(file, root) else {
                    return Ok(None);
                };
                let found = self.supplied(file, &krate, path, name, seen)?;
                if found.is_some() || *exact {
                    return Ok(found);
                }
                // Declared under a path attribute or by a macro: the one
                // Rust type of that name outside this file, within the
                // named crate for a path into another package, which may
                // re-export a dependency's namesake.
                let only = one(named(name).filter(|&s| {
                    s.0 != file
                        && (*root == Root::Own
                            || self.files().places.get(&s.0).is_some_and(|p| p.0 == krate))
                }))?;
                // The path may as well lead back to a type of this file.
                let is_trait = |s: At| self.symbol(s).kind == "trait";
                let back = |only| named(name).any(|s| s.0 == file && is_trait(s) == is_trait(only));
                if only.is_some_and(back) {
                    return Err(());
                }
                Ok(only)
            }
            TypeRef::Among { name, modules } => {
                let modules = modules
                    .iter()
                    .filter_map(|(root, path)| Some((self.krate(file, root)?, path)));
                self.among(file, modules, name, seen)
            }
        }
    }

    // The one type several glob-imported modules supply under a name.
    fn among<'p>(
        &self,
        from: u32,
        modules: impl Iterator<Item = (String, &'p Vec<String>)>,
        name: &str,
        seen: &mut HashSet<(String, Vec<String>, String)>,
    ) -> Found {
        let mut found = None;
        for (krate, path) in modules {
            match (found, self.supplied(from, &krate, path, name, seen)?) {
                (Some(a), Some(b)) if a != b => return Err(()),
                (None, next) => found = next,
                _ => {}
            }
        }
        Ok(found)
    }

    // The type module `path` of `krate` declares or imports under `name`,
    // for a path or a glob import written in file `from`: a private import
    // is seen only in its module and those inside it.
    fn supplied(
        &self,
        from: u32,
        krate: &str,
        path: &[String],
        name: &str,
        seen: &mut HashSet<(String, Vec<String>, String)>,
    ) -> Found {
        if seen.len() >= MAX_MODULES {
            return Err(());
        }
        if !seen.insert((krate.to_owned(), path.to_vec(), name.to_owned())) {
            return Ok(None);
        }
        let files = self.files();
        // Only a file whose module the path leads through is parsed.
        let mut declared = files
            .types
            .get(name)
            .into_iter()
            .flatten()
            .filter(|s| {
                files.places.get(&s.0).is_some_and(|(k, module)| {
                    k == krate
                        && path.starts_with(module)
                        && (self.facts)(self.path(s.0)).is_some_and(|facts| {
                            facts
                                .inline_path(self.symbol(**s).source_end_byte)
                                .is_some_and(|inline| path[module.len()..] == *inline)
                        })
                })
            })
            .copied();
        match (declared.next(), declared.next()) {
            (Some(_), Some(_)) => return Err(()),
            (Some(ty), None) => return Ok(Some(ty)),
            _ => {}
        }
        let holder = (0..=path.len()).rev().find_map(|n| {
            let at = files.modules.get(&(krate.to_owned(), path[..n].to_vec()))?;
            Some((at, &path[n..]))
        });
        let Some((holders, inline)) = holder else {
            return Ok(None);
        };
        let mut found = None;
        for &file in holders {
            let Some(facts) = (self.facts)(self.path(file)) else {
                continue;
            };
            let inside = self.inside(file, from, krate, path);
            if facts
                .places
                .integer_shadows
                .get(inline)
                .and_then(|aliases| aliases.get(name))
                .is_some_and(|exported| *exported || inside)
            {
                return Err(());
            }
            let Some(imports) = facts.imports(inline) else {
                // The path may lead through a module imported under a name.
                let outer = path.len() - inline.len();
                let next = (0..inline.len()).rev().find_map(|n| {
                    let imports = facts.imports(&inline[..n])?;
                    let (root, module) = imports.modules.get(&inline[n])?;
                    let seen = imports.exported.contains(&inline[n])
                        || self.inside(file, from, krate, &path[..outer + n]);
                    let krate = self.krate(file, root).filter(|_| seen)?;
                    Some((krate, [module, &inline[n + 1..]].concat()))
                });
                if let Some((krate, module)) = next {
                    match (found, self.supplied(from, &krate, &module, name, seen)?) {
                        (Some(a), Some(b)) if a != b => return Err(()),
                        (None, next) => found = next,
                        _ => {}
                    }
                }
                continue;
            };
            let next = match imports.names.get(name) {
                Some(_) if !inside && !imports.exported.contains(name) => None,
                Some(ty) => self.follow(file, ty, seen)?,
                None => {
                    let modules = imports
                        .globs
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| inside || imports.exported_globs.contains(i))
                        .filter_map(|(_, (root, path))| Some((self.krate(file, root)?, path)));
                    self.among(file, modules, name, seen)?
                }
            };
            match (found, next) {
                (Some(a), Some(b)) if a != b => return Err(()),
                (None, next) => found = next,
                _ => {}
            }
        }
        Ok(found)
    }

    // Whether file `from` sees the private imports of module `path`, which
    // `file` holds.
    fn inside(&self, file: u32, from: u32, krate: &str, path: &[String]) -> bool {
        let place = self.files().places.get(&from);
        file == from || place.is_none_or(|(k, module)| k == krate && module.starts_with(path))
    }

    fn argument_key(&self, file: u32, a: &Argument, expansion: &mut Expansion) -> Option<Key> {
        let (base, args) = match a {
            Argument::Composite(Shape::Application, items) => {
                let (first, args) = items.split_first()?;
                (first.as_ref()?, args)
            }
            _ => (a, &[][..]),
        };
        let mut key = match base {
            Argument::Composite(shape, items) => Key::Composite(
                *shape,
                items
                    .iter()
                    .map(|item| self.argument_key(file, item.as_ref()?, expansion))
                    .collect(),
            ),
            Argument::SelfType => Key::SelfType,
            Argument::Owner(end) => {
                let facts = (self.facts)(self.path(file))?;
                self.argument_key(file, facts.places.owners.get(end)?, expansion)?
            }
            Argument::Inferred => Key::Inferred,
            Argument::Parameter(i, name) => Key::Parameter(*i, name.clone()),
            Argument::Primitive(name) => Key::Foreign(name.clone()),
            Argument::Literal(value) => Key::Literal(value.clone()),
            Argument::Named(name) => {
                match name.ty.as_ref().and_then(|ty| self.type_symbol(file, ty)) {
                    Some(at)
                        if matches!(
                            self.symbol(at).kind.as_str(),
                            "struct" | "enum" | "union" | "type"
                        ) =>
                    {
                        Key::Type(at)
                    }
                    Some(_) => return None,
                    None => Key::Foreign(foreign_type(name)?),
                }
            }
        };
        // Resolve the head of an application only after reading its
        // explicit slots. Wrap<u16> must never first become Wrap<u8>.
        let mut arguments: Vec<_> = args
            .iter()
            .map(|a| self.argument_key(file, a.as_ref()?, expansion))
            .collect();
        if let Key::Type(at) = key {
            self.complete_arguments(at, &mut arguments, false, expansion);
        }
        if !arguments.is_empty() {
            arguments.insert(0, Some(key));
            key = Key::Composite(Shape::Application, arguments);
        }
        Some(key)
    }

    fn bound(&self, file: u32, name: &Name, infer: bool) -> Bound {
        let at = name.ty.as_ref().and_then(|ty| self.type_symbol(file, ty));
        let at = at.filter(|&at| self.symbol(at).kind == "trait");
        // A path into another crate names that crate's trait, not the
        // standard one of its name.
        let other = match &name.ty {
            Some(TypeRef::Elsewhere {
                module: (Root::Crate(head), _),
                exact: false,
                ..
            }) => !matches!(head.as_str(), "std" | "core" | "alloc"),
            Some(TypeRef::Elsewhere { exact: false, .. } | TypeRef::Here { .. }) => true,
            None => !name.plain,
            _ => false,
        };
        let mut expansion = Expansion::default();
        let mut arguments: Vec<_> = name
            .arguments
            .iter()
            .map(|a| self.argument_key(file, a.as_ref()?, &mut expansion))
            .collect();
        if let Some(at) = at {
            self.complete_arguments(at, &mut arguments, infer, &mut expansion);
        }
        Bound {
            name: if at.is_none() && other {
                format!("::{}", name.name)
            } else {
                name.name.clone()
            },
            at,
            arguments,
        }
    }

    fn complete_arguments(
        &self,
        at: At,
        arguments: &mut Vec<Option<Key>>,
        infer: bool,
        expansion: &mut Expansion,
    ) {
        let Some(facts) = (self.facts)(self.path(at.0)) else {
            return;
        };
        let end = self.symbol(at).source_end_byte;
        let Some(defaults) = facts.places.argument_defaults.get(&end) else {
            return;
        };
        for default in defaults.iter().skip(arguments.len()) {
            if infer {
                arguments.push(Some(Key::Inferred));
                continue;
            }
            let slot = (at, arguments.len());
            if expansion.active.len() >= MAX_BINDINGS as usize
                || expansion.active.contains(&slot)
                || expansion.parts >= MAX_PARTS
            {
                arguments.push(None);
                return;
            }
            expansion.active.push(slot);
            let mut key = default
                .as_ref()
                .and_then(|a| self.argument_key(at.0, a, expansion));
            expansion.active.pop();
            let earlier = |i: usize, _: &str| arguments.get(i).cloned().flatten();
            let mut left = MAX_PARTS - expansion.parts;
            if fill_argument(&mut key, Some(&earlier), &mut left).is_none() {
                key = None;
            }
            expansion.parts = MAX_PARTS - left;
            arguments.push(key);
        }
    }

    fn value(&self, file: u32, facts: &Facts, index: usize) -> Rc<Val> {
        if let Some(found) = self.world.values.borrow().get(&(file, index)) {
            return found.clone();
        }
        let mut defaults_left = MAX_BINDINGS;
        let found = Rc::new(
            self.read(file, facts, facts.places.ty(index), &mut defaults_left)
                .within_limit(),
        );
        let mut values = self.world.values.borrow_mut();
        values.insert((file, index), found.clone());
        found
    }

    fn read(&self, file: u32, facts: &Facts, ty: &Ty, defaults_left: &mut u32) -> Val {
        match ty {
            Ty::Named(name, arguments) => {
                let at = match &name.ty {
                    Some(reference) => match self.lookup_type(file, reference) {
                        Ok(None)
                            if name.plain
                                && arguments.is_empty()
                                && Integer::primitive(&name.name).is_some()
                                && matches!(
                                    reference,
                                    TypeRef::Elsewhere { exact: true, .. } | TypeRef::Among { .. }
                                ) =>
                        {
                            return Val::Primitive(name.name.clone(), Vec::new());
                        }
                        other => other.ok().flatten(),
                    },
                    None => None,
                };
                match at {
                    Some(at) if self.symbol(at).kind == "trait" => Val::Bounds {
                        traits: vec![self.bound(file, name, name.arguments.is_empty())],
                        allows_unsized: false,
                        param: None,
                        dynamic: false,
                    },
                    Some(at) => {
                        let mut args: Vec<_> = arguments
                            .iter()
                            .map(|a| self.read(file, facts, a, defaults_left))
                            .collect();
                        self.fill_defaults(at, &mut args, defaults_left);
                        Val::Type(at, args.into())
                    }
                    None => foreign_type(name).map_or(Val::Unknown, |path| {
                        Val::Foreign(
                            path,
                            arguments
                                .iter()
                                .map(|a| self.read(file, facts, a, defaults_left))
                                .collect(),
                        )
                    }),
                }
            }
            Ty::Bounds {
                traits,
                param,
                dynamic,
                allows_unsized,
            } => Val::Bounds {
                allows_unsized: *allows_unsized,
                traits: traits.iter().map(|t| self.bound(file, t, false)).collect(),
                param: param.clone(),
                dynamic: *dynamic,
            },
            Ty::Composite(shape, items) => Val::Composite(
                *shape,
                items
                    .iter()
                    .map(|item| self.read(file, facts, item, defaults_left))
                    .collect(),
            ),
            Ty::Held(holder, _, args) => match args.as_slice() {
                [held] => Val::Held(
                    *holder,
                    Box::new(self.read(file, facts, held, defaults_left)),
                ),
                _ => Val::wrapper(
                    *holder,
                    args.iter()
                        .map(|a| self.read(file, facts, a, defaults_left))
                        .collect(),
                ),
            },
            // Share the expansion bound with defaults across the whole
            // type. Following an alias never restarts value resolution.
            Ty::Alias(slot) => {
                if *defaults_left == 0 {
                    return Val::Unknown;
                }
                *defaults_left -= 1;
                self.read(file, facts, facts.places.ty(*slot), defaults_left)
            }
            Ty::Same(own) => (*self.value(file, facts, *own)).clone(),
            Ty::Primitive(name) => Val::Primitive(name.clone(), Vec::new()),
            Ty::Literal(value) => Val::Literal(value.clone()),
            Ty::Unknown => Val::Unknown,
        }
    }

    // Defaults can refer to earlier parameters, including defaulted ones.
    // Limit expansion across the whole type in case declarations cycle.
    fn fill_defaults(&self, at: At, args: &mut Vec<Val>, left: &mut u32) {
        let Some(facts) = (self.facts)(self.path(at.0)) else {
            return;
        };
        let Some((params, defaults)) = facts.places.defaults(self.symbol(at).source_end_byte)
        else {
            return;
        };
        while let Some(&Some(index)) = defaults.get(args.len()) {
            if *left == 0 {
                args.push(Val::Unknown);
                break;
            }
            *left -= 1;
            let default = self.read(at.0, &facts, facts.places.ty(index), left);
            let given = params.iter().cloned().zip(args.iter().cloned()).collect();
            args.push(substitute(&default, &given).within_limit());
        }
    }

    fn traits(&self) -> &'r Traits {
        self.world.traits.get_or_init(|| {
            let mut out = Traits::default();
            let mut projected_calls = HashSet::new();
            let mut typed_receivers = HashMap::new();
            let mut files = Vec::new();
            for (i, f) in self.inv.files.iter().enumerate() {
                if f.language != "Rust" || f.skip {
                    continue;
                }
                let Some(facts) = (self.facts)(&f.path) else {
                    continue;
                };
                projected_calls.extend(facts.places.projected_calls.iter().cloned());
                let macros = &facts.places.macro_receivers;
                if facts.places.traits.is_empty()
                    && facts.places.impls.is_empty()
                    && macros.is_empty()
                {
                    continue;
                }
                let i = i as u32;
                let mut ends = HashMap::new();
                for (j, s) in f.symbols.iter().enumerate() {
                    if matches!(s.kind.as_str(), "method" | "function") || s.kind == "trait" {
                        let at = (i, j as u32);
                        ends.insert((s.source_end_byte, s.name.as_str()), at);
                        if let Some(&takes) = macros.get(&s.source_end_byte) {
                            out.takes.insert(at, takes);
                        }
                    }
                }
                let traits = f
                    .symbols
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.kind == "trait");
                let by_end: HashMap<_, _> = traits
                    .map(|(j, s)| (s.source_end_byte, (i, j as u32)))
                    .collect();
                for t in &facts.places.traits {
                    let Some(&at) = by_end.get(&t.end) else {
                        continue;
                    };
                    let methods = members(&t.methods, &ends);
                    out.take(&t.methods, &methods);
                    for (name, first) in &t.first_types {
                        let mut ty = first;
                        let Some(&method) = methods.get(name) else {
                            continue;
                        };
                        // Dot lookup compares the entire declared receiver at
                        // each adjustment, including a borrow outside a pointer.
                        if out.takes.get(&method) == Some(&Takes::Pointer) {
                            let mut left = MAX_BINDINGS;
                            typed_receivers.insert(method, self.read(i, &facts, first, &mut left));
                        }
                        // Qualified calls already consume outer references.
                        while let Ty::Composite(Shape::Reference { .. }, items) = ty {
                            let [inner] = items.as_slice() else { break };
                            ty = inner;
                        }
                        let mut pointers = Vec::new();
                        while let Ty::Held(Holder::Pointer { name: pointer, .. }, _, held) = ty {
                            pointers.push(*pointer);
                            let [inner] = held.as_slice() else { break };
                            ty = inner;
                        }
                        if matches!(ty, Ty::Same(_)) {
                            out.receivers.insert(method, pointers);
                        }
                    }
                    for &m in methods.values() {
                        let id = self.symbol(m).id.as_str().to_owned();
                        out.declared.insert(id, out.all.len());
                    }
                    out.by_symbol.insert(at, out.all.len());
                    out.all.push(Trait {
                        at,
                        inputs: t.inputs.clone(),
                        supers: t.supers.iter().map(|s| self.bound(i, s, false)).collect(),
                        methods,
                        inherent: HashMap::new(),
                        impls: Vec::new(),
                        blanket: false,
                        patterns: Vec::new(),
                    });
                }
                files.push((i, facts, ends));
            }
            for (i, facts, ends) in files {
                for im in &facts.places.impls {
                    let ty = self.value(i, &facts, im.ty);
                    if let Val::Type(at, args) = &*ty {
                        for (name, slot) in &im.constants {
                            // Do not treat a specialized impl as covering all arguments.
                            let declared = args.is_empty().then(|| self.value(i, &facts, *slot));
                            out.constants
                                .entry(*at)
                                .or_default()
                                .entry(name.clone())
                                .and_modify(|v| *v = None)
                                .or_insert(declared);
                        }
                    }
                    let mut arguments = Vec::new();
                    let of = im.of.as_ref().map(|name| {
                        let bound = self.bound(i, name, false);
                        let at = bound.at.and_then(|at| out.by_symbol.get(&at).copied());
                        arguments = bound.on_receiver(&ty).into_owned().arguments;
                        let mut left = MAX_PARTS;
                        for arg in &mut arguments {
                            if fill_argument(
                                arg,
                                Some(&|_, name| Some(Key::Impl(name.into()))),
                                &mut left,
                            )
                            .is_none()
                            {
                                *arg = None;
                            }
                        }
                        at.ok_or(bound.name)
                    });
                    let methods = members(&im.methods, &ends);
                    out.take(&im.methods, &methods);
                    // Keep non-nominal impls before the nominal index filters
                    // them out. A default method can also supply the iterator.
                    if let Some(Ok(trait_id)) =
                        of.as_ref().filter(|_| !matches!(&*ty, Val::Type(..)))
                    {
                        let defaults = out.all[*trait_id]
                            .methods
                            .iter()
                            .filter(|(name, _)| !methods.contains_key(*name));
                        for (name, &method) in methods.iter().chain(defaults) {
                            if projected_calls.contains(name) && out.receiver(method) != Some(false)
                            {
                                // Match the method's receiver, including references
                                // both in the impl target and on the self parameter.
                                let mut receiver = (*ty).clone();
                                for &mutable in im.references.iter().rev() {
                                    receiver = receiver.borrowed(mutable);
                                }
                                receiver = match out.takes.get(&method) {
                                    Some(Takes::Shared) => receiver.borrowed(false),
                                    Some(Takes::Mut) => receiver.borrowed(true),
                                    Some(Takes::Value) => receiver,
                                    Some(Takes::Pointer) => {
                                        let declaration = out.all[*trait_id].methods.get(name);
                                        declaration.and_then(|at| typed_receivers.get(at)).map_or(
                                            Val::Unknown,
                                            |pattern| {
                                                substitute(
                                                    pattern,
                                                    &HashMap::from([("Self".into(), receiver)]),
                                                )
                                                .within_limit()
                                            },
                                        )
                                    }
                                    Some(Takes::None) => continue,
                                    None => Val::Unknown,
                                };
                                out.competitors
                                    .entry(name.clone())
                                    .or_default()
                                    .push((*trait_id, Rc::new(receiver)));
                            }
                        }
                    }
                    // A name the file neither declares nor imports by name,
                    // as in one that `include!`s the declaration, or one of
                    // this crate no module leads to: the type its methods
                    // were given by name.
                    let unnamed = |ty: &TypeRef| {
                        !matches!(
                            ty,
                            TypeRef::Elsewhere {
                                exact: false,
                                module: (Root::Crate(_), _),
                                ..
                            }
                        )
                    };
                    let named = match (&*ty, facts.places.ty(im.ty)) {
                        (Val::Unknown, Ty::Named(name, _))
                            if name.ty.as_ref().is_none_or(unnamed) =>
                        {
                            methods
                                .values()
                                .next()
                                .and_then(|&m| self.files().ids.get(&*self.symbol(m).container_id))
                                .copied()
                        }
                        _ => None,
                    };
                    let mut on = Rc::default();
                    let mut pointer = None;
                    if let Some(Ok(t)) = of {
                        if matches!(
                            &*ty,
                            Val::Composite(..) | Val::Held(..) | Val::Bounds { param: Some(_), .. }
                        ) {
                            out.all[t].patterns.push((ty.clone(), arguments.clone()));
                        }
                    }
                    let key = match &*ty {
                        Val::Primitive(..) => ty.key(),
                        Val::Unknown => named.map(Key::Type),
                        Val::Foreign(name, arguments) => {
                            on = arguments.clone();
                            Some(Key::Foreign(name.clone()))
                        }
                        Val::Type(at, arguments) => {
                            on = arguments.clone();
                            Some(Key::Type(*at))
                        }
                        // `impl<T: X> Tr for T` and `for &T`.
                        Val::Bounds { param: Some(_), .. } => {
                            if let Some(Ok(of)) = of {
                                out.all[of].blanket = true;
                            }
                            continue;
                        }
                        Val::Bounds { traits, .. } if of.is_none() => {
                            let first = traits.iter().find_map(|t| t.at);
                            if let Some(&t) = first.and_then(|at| out.by_symbol.get(&at)) {
                                for (name, method) in methods {
                                    out.all[t]
                                        .inherent
                                        .entry(name)
                                        .or_default()
                                        .push((traits.clone(), method));
                                }
                            }
                            continue;
                        }
                        Val::Held(Holder::Pointer { name, .. }, held) => {
                            pointer = Some((
                                *name,
                                match &**held {
                                    Val::Type(at, _) => Some(*at),
                                    _ => None,
                                },
                            ));
                            None
                        }
                        _ => None,
                    };
                    let index = out.impls.len();
                    for &m in methods.values() {
                        out.owner.insert(m, index);
                    }
                    if let Some(Ok(of)) = of {
                        out.all[of].impls.push(index);
                        let group = out.groups.entry((of, None)).or_default();
                        group.add(index, &arguments);
                        if key.is_some() {
                            let group = out.groups.entry((of, key.clone())).or_default();
                            group.add(index, &arguments);
                        }
                    }
                    if let Some(key) = pointer {
                        out.pointers.entry(key).or_default().push(index);
                    }
                    if let Some(Key::Type(at)) = &key {
                        let given = out.given.entry(*at).or_default();
                        for (name, &method) in &methods {
                            let given = given.entry(name.clone()).or_default();
                            if of.is_some() {
                                given.of_traits.push(method);
                            } else if given.own.len() <= MAX_TRAITS
                                && !given.own.iter().any(|m| {
                                    // A variant under another `cfg`.
                                    let i = out.owner.get(m).and_then(|&i| out.impls.get(i));
                                    i.is_some_and(|i| {
                                        i.on == on && !on.iter().any(Val::has_unknown)
                                    })
                                })
                            {
                                given.own.push(method);
                            }
                        }
                    }
                    if let (Some(key), Some(Ok(_))) = (&key, &of) {
                        out.implemented.entry(key.clone()).or_default().push(index);
                    }
                    out.impls.push(Impl {
                        of,
                        receiver: ty,
                        arguments,
                        on,
                        methods,
                    });
                }
            }
            // The methods of an `impl` a macro's arguments hold are symbols
            // the walk did not see. Whether one is its type's own or a
            // trait's is not told.
            for (i, f) in self.inv.files.iter().enumerate() {
                if f.language != "Rust" || f.skip {
                    continue;
                }
                for (j, s) in f.symbols.iter().enumerate() {
                    let at = (i as u32, j as u32);
                    if s.kind != "method" || out.owner.contains_key(&at) {
                        continue;
                    }
                    let ty = self.files().ids.get(&*s.container_id);
                    let ty = ty.filter(|&&ty| self.symbol(ty).kind != "trait");
                    if let Some(&ty) = ty {
                        let given = out.given.entry(ty).or_default();
                        let given = given.entry(s.name.clone()).or_default();
                        given.of_traits.push(at);
                    }
                }
            }
            out
        })
    }

    /// Bind parameters once for the whole pattern, including nested holders.
    fn matches_arguments(&self, pattern: &[Val], actual: &[Val], budget: &mut usize) -> Fit {
        self.match_args(pattern, actual, &mut Bindings::default(), budget)
    }

    fn match_args(
        &self,
        pattern: &[Val],
        actual: &[Val],
        bindings: &mut Bindings,
        budget: &mut usize,
    ) -> Fit {
        // A bound on T can mention N even in Store<T, N>. Bind all
        // positions before testing the first one.
        if bindings.values.is_empty() && pattern.len() > 1 {
            let mut left = *budget;
            for (p, v) in pattern.iter().zip(actual) {
                collect_bindings(p, v, &mut bindings.values, &mut left);
            }
        }
        let mut fit = Fit::Yes;
        for i in 0..pattern.len().max(actual.len()) {
            let expected = pattern.get(i).unwrap_or(&Val::Unknown);
            let value = actual.get(i).unwrap_or(&Val::Unknown);
            fit = fit.min(self.match_value(expected, value, bindings, budget));
            if fit == Fit::No {
                break;
            }
        }
        fit
    }

    fn match_value(
        &self,
        expected: &Val,
        value: &Val,
        bindings: &mut Bindings,
        budget: &mut usize,
    ) -> Fit {
        if *budget == 0 {
            return Fit::Unknown;
        }
        *budget -= 1;
        if let Some((left, right)) = expected.matching_parts(value) {
            return self.match_args(&left, &right, bindings, budget);
        }
        match (expected, value) {
            (
                Val::Bounds {
                    traits,
                    param: Some(p),
                    allows_unsized,
                    ..
                },
                _,
            ) => {
                let key = Key::Impl(p.clone());
                if bindings.arguments.contains_key(&key) {
                    let Some(actual) = value.argument_key() else {
                        return Fit::Unknown;
                    };
                    let fit = actual.fit(&key, &mut bindings.arguments);
                    if fit != Fit::Yes {
                        return fit;
                    }
                }
                if let Some(prev) = bindings.values.get(p) {
                    if prev.has_unknown() || value.has_unknown() {
                        return Fit::Unknown;
                    }
                    if let (Val::Foreign(a, _), Val::Foreign(b, _)) = (prev, value) {
                        if foreign_fit(a, b) == Fit::Unknown {
                            return Fit::Unknown;
                        }
                    }
                    if prev != value
                        && !matches!((prev, value), (Val::Primitive(a,_), Val::Primitive(b,_)) if a == b)
                    {
                        return Fit::No;
                    }
                } else {
                    bindings.values.insert(p.clone(), value.clone());
                }
                if traits.is_empty() {
                    return self.meets(value, traits, *allows_unsized, budget);
                }
                let required = traits
                    .iter()
                    .map(|b| b.specialize(|i, name| bindings.argument(i, name)))
                    .collect::<Option<Vec<_>>>();
                required.map_or(Fit::Unknown, |bounds| {
                    self.meets(value, &bounds, *allows_unsized, budget)
                })
            }
            (Val::Primitive(a, _), Val::Primitive(b, _)) if a == b => Fit::Yes,
            (Val::Foreign(a, left), Val::Foreign(b, right)) => match foreign_fit(a, b) {
                Fit::Yes => self.match_args(left, right, bindings, budget),
                other => other,
            },
            (Val::Type(a, left), Val::Type(b, right)) if a == b => {
                self.match_args(left, right, bindings, budget)
            }
            (
                Val::Bounds {
                    dynamic: true,
                    traits: a,
                    ..
                },
                Val::Bounds {
                    dynamic: true,
                    traits: b,
                    ..
                },
            ) if a.len() == b.len() && a.iter().all(|t| b.contains(t)) => Fit::Yes,
            (Val::Unknown, _) | (_, Val::Unknown) => Fit::Unknown,
            _ if expected == value => Fit::Yes,
            _ => Fit::No,
        }
    }

    // Bind the trait first so even a bound on the first receiver slot
    // can use a later parameter, or one supplied only by the trait.
    fn impl_fit(
        &self,
        bound: &Bound,
        arguments: &[Option<Key>],
        pattern: &Val,
        value: &Val,
        budget: &mut usize,
    ) -> Fit {
        let mut bindings = Bindings::default();
        let fit = bound.on_receiver(pattern).fit(arguments, &mut bindings);
        if fit == Fit::No {
            return fit;
        }
        fit.min(self.match_value(pattern, value, &mut bindings, budget))
    }

    /// A missing local bound rules out an impl even if a different bound
    /// is external. Any one matching implementation proves a local bound.
    fn meets(
        &self,
        value: &Val,
        required: &[Bound],
        unsized_parameter: bool,
        budget: &mut usize,
    ) -> Fit {
        if let Val::Bounds {
            traits,
            dynamic,
            param,
            allows_unsized,
        } = value
        {
            return match self.bounds_meet(
                traits,
                *dynamic || *allows_unsized,
                param.as_deref(),
                required,
                unsized_parameter,
            ) {
                Some(true) => Fit::Yes,
                Some(false) => Fit::No,
                None => Fit::Unknown,
            };
        }
        let traits = self.traits();
        let mut fit = Fit::Yes;
        for bound in required.iter().filter(|b| !b.external_marker()) {
            let Some(&t) = bound.at.and_then(|at| traits.by_symbol.get(&at)) else {
                fit = fit.min(Fit::External);
                continue;
            };
            let group = value
                .key()
                .and_then(|key| traits.groups.get(&(t, Some(key))));
            let mut found = if matches!(value, Val::Unknown) {
                Fit::Unknown
            } else {
                Fit::No
            };
            for (pattern, arguments) in &traits.all[t].patterns {
                if *budget == 0 {
                    return Fit::Unknown;
                }
                *budget -= 1;
                found = found.max(self.impl_fit(bound, arguments, pattern, value, budget));
                if found == Fit::Yes {
                    break;
                }
            }
            if found == Fit::Yes {
                continue;
            }
            // A foreign receiver itself may be reached through a reexport.
            let candidates: Box<dyn Iterator<Item = usize>> = match group {
                _ if matches!(value, Val::Foreign(..)) => {
                    Box::new(traits.all[t].impls.iter().copied())
                }
                Some(g) => Box::new(g.near(bound)),
                None => Box::new(std::iter::empty()),
            };
            for i in candidates {
                if *budget == 0 {
                    return Fit::Unknown;
                }
                *budget -= 1;
                let im = &traits.impls[i];
                found = found.max(self.impl_fit(bound, &im.arguments, &im.receiver, value, budget));
                if found == Fit::Yes {
                    break;
                }
            }
            fit = fit.min(found);
            if fit == Fit::No {
                break;
            }
        }
        fit
    }

    fn type_method(&self, ty: At, arguments: &[Val], name: &str) -> Member {
        self.select_method(ty, arguments, name, false)
            .unwrap_or(Member::Several)
    }

    fn value_method(&self, ty: At, arguments: &[Val], name: &str) -> Member {
        let find = || {
            self.select_method(ty, arguments, name, true)
                .unwrap_or(Member::Several)
        };
        // Only argument-free receivers share a (type, name) cache entry.
        if !arguments.is_empty() {
            return find();
        }
        let key = (ty, name.to_owned());
        if let Some(&found) = self.world.methods.borrow().get(&key) {
            return found;
        }
        let found = find();
        self.world.methods.borrow_mut().insert(key, found);
        found
    }

    /// Paths prefer inherent functions. Dot calls also consider how each
    /// applicable method takes its receiver. An unknown constraint leaves
    /// the call undecided.
    fn select_method(&self, ty: At, arguments: &[Val], name: &str, dot: bool) -> Option<Member> {
        let traits = self.traits();
        let given = traits.given.get(&ty).and_then(|g| g.get(name));
        let takes = |m: At| traits.takes.get(&m).copied();
        let mut budget = MAX_TRAITS;
        let mut applies = |i: usize| {
            budget = budget.checked_sub(1)?;
            Some(self.matches_arguments(&traits.impls[i].on, arguments, &mut budget))
        };
        let mut uncertain = false;
        let mut own = None;
        for &m in given.into_iter().flat_map(|g| &g.own) {
            if dot && !traits.receiver(m)? {
                continue;
            }
            let fit = applies(*traits.owner.get(&m)?)?;
            if fit == Fit::Unknown {
                uncertain = true;
                continue;
            }
            if fit != Fit::No && own.replace((m, fit)).is_some() {
                return Some(Member::Several);
            }
        }
        if let Some((m, Fit::Yes)) = own {
            if !dot || takes(m) == Some(Takes::Pointer) {
                return Some(Member::Own(m));
            }
        }
        // A matching inherent specialization rules out other inherent
        // definitions of the same method. An uncertain one cannot give
        // priority to a competing trait.
        if uncertain && !matches!(own, Some((_, Fit::Yes))) {
            return Some(Member::Uncertain);
        }
        let relevant = |m| {
            Some(
                !dot || traits.receiver(m)?
                    && own.is_none_or(|(o, fit)| fit != Fit::Yes || takes(m) < takes(o)),
            )
        };
        let mut other = None;
        let mut proven = None;
        let mut possible = Vec::new();
        let mut consider = |i: Option<usize>, member| {
            if let Some(i) = i {
                match applies(i)? {
                    Fit::No => return Some(false),
                    Fit::Unknown => {
                        possible.push(i);
                        return Some(false);
                    }
                    Fit::Yes => proven = Some(&traits.impls[i]),
                    Fit::External => {}
                }
            }
            Some(other.replace(member).is_some())
        };
        for &m in given.into_iter().flat_map(|g| &g.of_traits) {
            let owner = traits.owner.get(&m).copied();
            if relevant(m)? && consider(owner, Member::Own(m))? {
                return Some(Member::Several);
            }
        }
        for &i in traits.implemented.get(&Key::Type(ty)).into_iter().flatten() {
            let im = &traits.impls[i];
            let Some(Ok(t)) = im.of else { continue };
            let Some(&m) = traits.all[t].methods.get(name) else {
                continue;
            };
            if !im.methods.contains_key(name)
                && !self.symbol(m).bodyless
                && relevant(m)?
                && consider(Some(i), Member::Inherited(m))?
            {
                return Some(Member::Several);
            }
        }
        // Rust permits only one impl of the same trait specialization for
        // a type. An exact match rules out uncertain alternatives for that
        // specialization, but cannot rule out a different trait.
        for i in possible {
            let im = &traits.impls[i];
            if !proven.is_some_and(|p| {
                matches!(p.of, Some(Ok(_)))
                    && im.of == p.of
                    && im.arguments == p.arguments
                    && !p.arguments.contains(&None)
            }) {
                return Some(Member::Uncertain);
            }
        }
        Some(match (own, other) {
            (Some((_, Fit::External)), Some(_)) => Member::Uncertain,
            (Some(_), Some(_)) => Member::Several,
            (Some((m, _)), None) => Member::Own(m),
            (None, m) => m.unwrap_or(Member::Missing),
        })
    }

    /// The method the `impl` blocks for a smart pointer itself give a name:
    /// Rust takes it before one of the type the pointer holds. `Several`
    /// when which applies is not told.
    fn pointer_method(&self, pointer: &'static str, held: &Val, name: &str) -> Option<Member> {
        let ty = match held {
            Val::Type(at, _) => Some(*at),
            _ => None,
        };
        let traits = self.traits();
        let mut budget = MAX_TRAITS;
        let impls = [ty, None]
            .into_iter()
            .take(1 + usize::from(ty.is_some()))
            .flat_map(|held| {
                traits
                    .pointers
                    .get(&(pointer, held))
                    .into_iter()
                    .flatten()
                    .map(|&index| &traits.impls[index])
            });
        let mut found = None;
        for (i, im) in impls.enumerate() {
            if i == MAX_TRAITS {
                return Some(Member::Several);
            }
            // An associated function neither wins a dot call nor competes
            // with a method on this pointer or a later dereference.
            let given = if let Some(&m) = im.methods.get(name) {
                if traits.receiver(m) != Some(true) {
                    continue;
                }
                Member::Own(m)
            } else {
                let Some(Ok(t)) = im.of else { continue };
                let Some(&m) = traits.all[t].methods.get(name) else {
                    continue;
                };
                if traits.receiver(m) != Some(true) || self.symbol(m).bodyless {
                    continue;
                }
                Member::Inherited(m)
            };
            let Val::Held(_, pattern) = &*im.receiver else {
                continue;
            };
            match self.match_value(pattern, held, &mut Bindings::default(), &mut budget) {
                Fit::Yes if found.is_none() => found = Some(given),
                Fit::No => {}
                _ => return Some(Member::Several),
            }
        }
        found
    }

    /// Visit each distinct specialization once, including diamonds and cycles.
    fn expanded_bounds(&self, bounds: &[Bound]) -> Option<Vec<Bound>> {
        let traits = self.traits();
        let mut seen = HashSet::new();
        let mut stack = bounds.to_vec();
        let mut out = Vec::new();
        while let Some(bound) = stack.pop() {
            if !seen.insert(bound.clone()) {
                continue;
            }
            if seen.len() > MAX_TRAITS {
                return None;
            }
            if let Some(&t) = bound.at.and_then(|at| traits.by_symbol.get(&at)) {
                let supers = &traits.all[t].supers;
                if stack.len() + supers.len() > MAX_TRAITS {
                    return None;
                }
                for parent in supers {
                    stack
                        .push(parent.specialize(|i, _| bound.arguments.get(i).cloned().flatten())?);
                }
            }
            out.push(bound);
        }
        Some(out)
    }

    /// Whether bounds on a receiver imply those required by an impl.
    fn bounds_meet(
        &self,
        bounds: &[Bound],
        dynamic: bool,
        param: Option<&str>,
        required: &[Bound],
        unsized_parameter: bool,
    ) -> Option<bool> {
        // The `Self` of a trait may be a `dyn Tr` too.
        if (dynamic || param == Some("Self")) && !unsized_parameter {
            return Some(false);
        }
        let traits = self.traits();
        let position = |b: &Bound| traits.by_symbol.get(&b.at?).copied();
        let known = self.expanded_bounds(bounds)?;
        // A trait of another crate may ask for more, as `Copy` does for
        // `Clone`.
        let outside = known.iter().any(|b| b.at.is_none() && !b.external_marker());
        let mut told = Some(true);
        for b in required.iter().filter(|b| !b.external_marker()) {
            let given = known
                .iter()
                .any(|k| k.name == b.name && k.at == b.at && k.agrees(&b.arguments));
            if given {
                continue;
            }
            match position(b) {
                Some(t) if !traits.all[t].blanket => return Some(false),
                None if !outside => return Some(false),
                _ => told = None,
            }
        }
        told
    }

    /// What a call of `name` on a value known only by its trait bounds
    /// reaches. Exactly one trait of this repository among the bounds and
    /// their supertraits must declare it, and no other bound may be the one
    /// that supplies a standard method, unless the value is the `Self` of the
    /// trait that declares the method.
    fn reach(
        &self,
        bounds: &[Bound],
        dynamic: bool,
        param: Option<&str>,
        name: &str,
        access: Access,
    ) -> Option<Reach> {
        let own = param == Some("Self");
        let key = (
            bounds.to_vec(),
            dynamic,
            own,
            access.clone(),
            name.to_owned(),
        );
        if let Some(found) = self.world.reach.borrow().get(&key) {
            return found.clone();
        }
        let found = self
            .declaration(bounds, dynamic, own, name, access)
            .map(|mut reach| {
                reach.implementations = self.implemented(&reach, name, bounds, None);
                reach
            });
        self.world.reach.borrow_mut().insert(key, found.clone());
        found
    }

    fn declaration(
        &self,
        bounds: &[Bound],
        dynamic: bool,
        own: bool,
        name: &str,
        access: Access,
    ) -> Option<Reach> {
        let traits = self.traits();
        let position = |b: &Bound| traits.by_symbol.get(&b.at?).copied();
        // A receiverless function participates in T::f, never in x.f().
        let applicable =
            |method: At| access == Access::Path || traits.receiver(method) == Some(true);
        let mut object_method = None;
        if dynamic {
            let inherent = bounds.iter().find_map(position);
            if let Some(candidates) = inherent.and_then(|t| traits.all[t].inherent.get(name)) {
                // Auto traits are part of the object type. The order of
                // those bounds is immaterial.
                let mut matching = candidates.iter().filter(|(of, m)| {
                    applicable(*m)
                        && of.len() == bounds.len()
                        && of.iter().all(|b| bounds.contains(b))
                });
                if let Some(&(_, method)) = matching.next() {
                    if matching.next().is_some()
                        || bounds.iter().any(|b| b.arguments.contains(&None))
                    {
                        return None;
                    }
                    object_method = Some(method);
                }
            }
        }
        let mut outside = false;
        let mut seen = HashSet::new();
        let mut declaring: Vec<(usize, At)> = Vec::new();
        let mut asked: Vec<&Bound> = Vec::new();
        let expanded = self.expanded_bounds(bounds)?;
        for bound in &expanded {
            let Some(t) = position(bound) else {
                outside |= outside_supplies(&bound.name, name);
                continue;
            };
            if let Some(&method) = traits.all[t].methods.get(name).filter(|&&m| applicable(m)) {
                asked.push(bound);
                if seen.insert(t) {
                    declaring.push((t, method));
                }
            }
        }
        if let Some(method) = object_method {
            // An inherent method and a trait method on the same object
            // cannot be disambiguated by dot syntax.
            return (declaring.is_empty() && !outside).then(|| Reach {
                method,
                implementations: Vec::new(),
                asked: Vec::new(),
            });
        }
        let [(of, method)] = declaring[..] else {
            return None;
        };
        let declared = own && bounds.first().and_then(position) == Some(of);
        if outside && !declared {
            return None;
        }
        // Two specializations can declare the same method. Its first
        // argument can select one, but the receiver must satisfy both.
        let multiple = asked.len() > 1;
        if multiple && asked.iter().any(|b| !b.agrees(&asked[0].arguments)) {
            let Access::Dot(key) = access else {
                return None;
            };
            let slot = *traits.all[of].inputs.get(name)?;
            // The declaration is unique even when the argument cannot
            // prove which specialization the caller uses.
            let mut uncertain = false;
            asked.retain(|b| {
                let fit = match (key.as_ref(), b.arguments.get(slot).and_then(Option::as_ref)) {
                    (Some(value), Some(expected)) => value.fit(expected, &mut HashMap::new()),
                    _ => Fit::Unknown,
                };
                uncertain |= fit == Fit::Unknown;
                fit == Fit::Yes
            });
            if uncertain || asked.len() > 1 {
                asked.clear();
            } else if asked.is_empty() {
                return None;
            }
        }
        Some(Reach {
            method,
            implementations: Vec::new(),
            asked: asked.into_iter().cloned().collect(),
        })
    }

    // All bounds must hold for one and the same receiver. A generic impl
    // can also be witnessed by a specialization of a required trait.
    fn satisfies(&self, candidate: &Impl, required: &[Bound], bindings: &Bindings) -> bool {
        if required.is_empty() {
            return true;
        }
        let Some(constraints) = bindings.constraints(required) else {
            return false;
        };
        let required = constraints.as_slice();
        let mut budget = MAX_TRAITS;
        let receiver = &*candidate.receiver;
        if self.meets(receiver, required, false, &mut budget) == Fit::Yes {
            return true;
        }
        let Some(key) = receiver.key() else {
            return false;
        };
        let traits = self.traits();
        for bound in required {
            let Some(&t) = bound.at.and_then(|at| traits.by_symbol.get(&at)) else {
                continue;
            };
            let group = traits.groups.get(&(t, Some(key.clone())));
            for i in group.into_iter().flat_map(|g| g.near(bound)) {
                if budget == 0 {
                    return false;
                }
                budget -= 1;
                let witness = &traits.impls[i];
                if !bound
                    .on_receiver(&witness.receiver)
                    .agrees(&witness.arguments)
                {
                    continue;
                }
                // Each pattern can fix slots left open by the other. Use
                // separate binding maps, then validate every constraint
                // against the same proposed receiver.
                let partial = specialize_receiver(receiver, &witness.receiver, &mut budget);
                let common = specialize_receiver(&witness.receiver, &partial, &mut budget);
                if self.match_value(receiver, &common, &mut bindings.clone(), &mut budget)
                    == Fit::Yes
                    && self.meets(&common, required, false, &mut budget) == Fit::Yes
                {
                    return true;
                }
            }
        }
        false
    }

    /// The implementations of a trait's method, by its id: none for any
    /// other method.
    pub(super) fn implementations(&self, id: &str) -> Vec<At> {
        if let Some(found) = self.world.implementations.borrow().get(id) {
            return found.clone();
        }
        let found = self.find_implementations(id);
        let mut cache = self.world.implementations.borrow_mut();
        cache.insert(id.to_owned(), found.clone());
        found
    }

    fn find_implementations(&self, id: &str) -> Vec<At> {
        let traits = self.traits();
        let Some(&t) = traits.declared.get(id) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for i in traits.all[t].impls.iter().map(|&i| &traits.impls[i]) {
            let method = i.methods.iter().find(|(name, _)| {
                let own = traits.all[t].methods.get(*name);
                own.is_some_and(|&m| self.symbol(m).id.as_str() == id)
            });
            if let Some((_, &m)) = method {
                found.push(m);
                if found.len() > FANOUT_CAP {
                    return Vec::new();
                }
            }
        }
        found
    }

    // Select the declaration before considering the receiver. A bound
    // with a namesake method restricts Self but cannot change the trait.
    fn implemented(
        &self,
        reach: &Reach,
        name: &str,
        bounds: &[Bound],
        receiver: Option<&Val>,
    ) -> Vec<At> {
        let traits = self.traits();
        let Some(&of) = traits.declared.get(self.symbol(reach.method).id.as_str()) else {
            return Vec::new();
        };
        let position = |b: &Bound| traits.by_symbol.get(&b.at?).copied();
        let mut constraints = bounds.to_vec();
        let mut specializations = Vec::new();
        let concrete = match receiver {
            Some(Val::Bounds { traits: actual, .. }) => {
                let Some(expanded) = self.expanded_bounds(actual) else {
                    return Vec::new();
                };
                for bound in expanded {
                    if position(&bound) == Some(of) {
                        specializations.push(bound.clone());
                    }
                    if !constraints.contains(&bound) {
                        constraints.push(bound);
                    }
                }
                None
            }
            Some(Val::Unknown) => return Vec::new(),
            other => other,
        };
        // Distinct specializations of the selected trait must all hold
        // on the same receiver, even if the call chooses just one.
        let multiple = constraints
            .iter()
            .filter(|b| position(b) == Some(of))
            .count()
            > 1;
        constraints.retain(|b| position(b).is_some_and(|t| t != of || multiple));
        let key = concrete.and_then(Val::key);
        let Some(group) = traits.groups.get(&(of, key)) else {
            return Vec::new();
        };
        let near: Box<dyn Iterator<Item = usize>> = match &reach.asked[..] {
            [bound] => Box::new(group.near(bound)),
            _ => Box::new(group.all.iter().copied()),
        };
        let mut found = Vec::new();
        let mut external = None;
        let mut uncertain = false;
        let mut budget = MAX_TRAITS;
        for im in near.map(|i| &traits.impls[i]) {
            let Some(&method) = im.methods.get(name) else {
                continue;
            };
            if traits.receiver(reach.method) != traits.receiver(method) {
                continue;
            }
            let Some(mut bindings) = reach.asked.iter().find_map(|bound| {
                let mut env = Bindings::default();
                let fit = bound.on_receiver(&im.receiver).fit(&im.arguments, &mut env);
                uncertain |= fit == Fit::Unknown;
                if fit != Fit::Yes {
                    return None;
                }
                if specializations.is_empty() {
                    return Some(env);
                }
                specializations.iter().find_map(|actual| {
                    let mut trial = env.clone();
                    (actual
                        .on_receiver(&im.receiver)
                        .fit(&im.arguments, &mut trial)
                        == Fit::Yes)
                        .then_some(trial)
                })
            }) else {
                continue;
            };
            if let Some(value) = concrete {
                if budget == 0 {
                    return Vec::new();
                }
                budget -= 1;
                let mut fit = self.match_value(&im.receiver, value, &mut bindings, &mut budget);
                if fit != Fit::No && !constraints.is_empty() {
                    let Some(required) = bindings.constraints(&constraints) else {
                        return Vec::new();
                    };
                    fit = fit.min(self.meets(value, &required, false, &mut budget));
                }
                match fit {
                    Fit::No => continue,
                    Fit::Unknown => {
                        uncertain = true;
                        continue;
                    }
                    Fit::External => {
                        uncertain |= external.replace(method).is_some();
                        continue;
                    }
                    Fit::Yes => {}
                }
            } else if !self.satisfies(im, &constraints, &bindings) {
                continue;
            }
            found.push(method);
            if found.len() > FANOUT_CAP {
                return Vec::new();
            }
        }
        // An outside obligation preserves a unique inferred target, but
        // does not decide between competing implementations.
        if found.is_empty() && !uncertain {
            found.extend(external);
        }
        found.sort_by(|&a, &b| self.symbol(a).id.cmp(&self.symbol(b).id));
        found
    }

    /// The default method a trait gives the type with this symbol id.
    pub(super) fn default_method(&self, id: &str, name: &str) -> Option<At> {
        let &ty = self.files().ids.get(id)?;
        match self.type_method(ty, &[], name) {
            Member::Inherited(method) => Some(method),
            _ => None,
        }
    }

    /// What the method call or path call at a site reaches.
    pub(super) fn call(&self, file: u32, facts: &Facts, site: &Site) -> Call {
        let Some((ty, mut through)) = self.evaluate(file, facts, &site.value, 0) else {
            return Call::Undecided;
        };
        if site.own {
            through = Through::Own;
        } else if through == Through::Local && site.parameter {
            through = Through::Parameter;
        }
        if site.path {
            return self.path_call(file, facts, site, ty);
        }
        let mut ty = ty;
        let mut skip = false;
        let mut through_guard = false;
        while let Val::Held(Holder::Pointer { name: pointer, .. }, held) = ty {
            through_guard = guard_pointer(pointer);
            if pointer == DEREF {
                skip = true;
                ty = *held;
                continue;
            }
            // Select on the intact layer. An explicit dereference skips
            // that layer, leaving competing nominal trait methods open.
            if !skip && pointer_answers(pointer, &site.name) {
                return if through == Through::Result && matches!(*held, Val::Type(..)) {
                    Call::Undecided
                } else {
                    Call::Nothing
                };
            }
            if let Some(member) = self.pointer_method(pointer, &held, &site.name) {
                if !skip {
                    return match member {
                        Member::Several => Call::Nothing,
                        _ => member.call(through),
                    };
                }
                if matches!(*held, Val::Type(..)) {
                    return Call::Nothing;
                }
            }
            skip = false;
            ty = held.unborrow();
        }
        match ty {
            ref primitive @ Val::Primitive(_, ref bounds) if !bounds.is_empty() => {
                let input = site
                    .argument
                    .as_ref()
                    .and_then(|a| self.evaluate(file, facts, a, 0)?.0.argument_key());
                self.declaration(bounds, false, false, &site.name, Access::Dot(input))
                    .map_or_else(
                        || self.unreached(bounds),
                        |mut reach| {
                            reach.implementations =
                                self.implemented(&reach, &site.name, bounds, Some(primitive));
                            Call::Trait(reach, through)
                        },
                    )
            }
            Val::Bounds {
                traits,
                dynamic,
                param,
                ..
            } => {
                let input = site
                    .argument
                    .as_ref()
                    .and_then(|a| self.evaluate(file, facts, a, 0)?.0.argument_key());
                self.reach(
                    &traits,
                    dynamic,
                    param.as_deref(),
                    &site.name,
                    Access::Dot(input),
                )
                .map_or_else(|| self.unreached(&traits), |r| Call::Trait(r, through))
            }
            // The chain passes handle concrete methods, but lose the type
            // arguments needed to choose an inherited default.
            // A guard's target is already known here. The chain passes
            // cannot reconstruct it from a library borrow or lock result.
            Val::Type(at, arguments) if through == Through::Result && !through_guard => {
                match self.value_method(at, &arguments, &site.name) {
                    member @ Member::Inherited(_) => member.call(through),
                    _ => Call::Undecided,
                }
            }
            Val::Type(at, arguments) => self.value_method(at, &arguments, &site.name).call(through),
            _ => Call::Undecided,
        }
    }

    // A call no bound decides. A trait of this repository its file's path
    // does not lead to, as in a file two crates share, leaves it open.
    fn unreached(&self, bounds: &[Bound]) -> Call {
        let types = &self.files().types;
        let open = bounds.iter().filter(|b| b.at.is_none()).any(|b| {
            let mut named = types.get(&b.name).into_iter().flatten();
            named.any(|&at| self.symbol(at).kind == "trait")
        });
        if open {
            Call::Undecided
        } else {
            Call::Nothing
        }
    }

    // `T::make()`, `Tr::load(x)` and `Self::load()`.
    fn path_call(&self, file: u32, facts: &Facts, site: &Site, ty: Val) -> Call {
        match ty {
            Val::Bounds {
                traits,
                param,
                dynamic,
                ..
            } => {
                let own = param.as_deref();
                let through = match own {
                    None | Some("Self") => Through::Named,
                    Some(_) => Through::Path,
                };
                if param.is_some() || dynamic {
                    return match self.reach(&traits, dynamic, own, &site.name, Access::Path) {
                        Some(reach) => Call::Trait(reach, through),
                        None if through == Through::Path => self.unreached(&traits),
                        None => Call::Undecided,
                    };
                }
                let Some(mut reach) =
                    self.declaration(&traits, false, false, &site.name, Access::Path)
                else {
                    return Call::Undecided;
                };
                // In <Pointer<T> as Trait>::f the path supplies Self, even
                // when f has no receiver. Never infer it from an argument.
                if let Some(index) = site.qualified_self {
                    let receiver = self.value(file, facts, index);
                    reach.implementations =
                        self.implemented(&reach, &site.name, &traits, Some(&receiver));
                    return Call::Trait(reach, through);
                }
                let declared = self.traits();
                let pointers = declared.receivers.get(&reach.method);
                let takes = declared
                    .takes
                    .get(&reach.method)
                    .copied()
                    .unwrap_or_default();
                // Tr::make(x) need not be a call on x.
                let value = site
                    .argument
                    .as_ref()
                    .filter(|_| pointers.is_some() || takes != Takes::None)
                    .and_then(|a| self.evaluate(file, facts, a, 0));
                let mut receiver = value.as_ref().map(|(v, _)| v);
                if takes == Takes::Pointer && pointers.is_none() {
                    return Call::Trait(reach, through);
                }
                // Strip only the wrappers declared around Self.
                for pointer in pointers.into_iter().flatten() {
                    match receiver {
                        Some(Val::Held(Holder::Pointer { name: actual, .. }, held))
                            if actual == pointer =>
                        {
                            receiver = Some(held)
                        }
                        None => break,
                        _ => return Call::Trait(reach, through),
                    }
                }
                reach.implementations = self.implemented(&reach, &site.name, &traits, receiver);
                Call::Trait(reach, through)
            }
            // The passes that read a path bind a type's own function.
            Val::Type(at, arguments) => match self.type_method(at, &arguments, &site.name) {
                member @ Member::Inherited(_) => member.call(Through::Named),
                // A conditional item may have no ordinary impl record for
                // the path pass. A unique associated function is callable
                // by its type even though it is ineligible for dot syntax.
                member @ Member::Own(m)
                    if !self.traits().owner.contains_key(&m)
                        && self.traits().takes.get(&m) == Some(&Takes::None) =>
                {
                    member.call(Through::Named)
                }
                _ => Call::Undecided,
            },
            _ => Call::Undecided,
        }
    }

    fn evaluate(
        &self,
        file: u32,
        facts: &Facts,
        value: &Value,
        depth: u32,
    ) -> Option<(Val, Through)> {
        // Each interpretation gets one bounded traversal of the complete
        // expression. Neither an operand nor an alias can start a retry.
        for legacy in [false, true] {
            let mut budget = Evaluation {
                remaining: MAX_PARTS,
                legacy,
                unknown_edition: false,
            };
            if let Some((ty, through)) =
                self.receiver_value(file, facts, value, depth, &mut budget, false)
            {
                return Some((ty.unborrow(), through));
            }
            if !budget.unknown_edition {
                break;
            }
        }
        None
    }

    // Keep borrows through aliases until the method lookup that needs them.
    fn receiver_value(
        &self,
        file: u32,
        facts: &Facts,
        value: &Value,
        depth: u32,
        budget: &mut Evaluation,
        as_index: bool,
    ) -> Option<(Val, Through)> {
        budget.remaining = budget.remaining.checked_sub(1)?;
        if depth > MAX_BINDINGS {
            return None;
        }
        let (mut ty, mut through) = match facts.places.origin(value)? {
            Origin::Returned {
                ty: index,
                qualified,
            } => {
                // Primitive returns can prove an index without becoming
                // declared method receivers.
                let result = self.value(file, facts, index);
                if !as_index {
                    let base = (*result).clone().unborrow();
                    if !matches!(base, Val::Type(..))
                        && base.collection().is_none()
                        && base.iterator_item().is_none()
                    {
                        return None;
                    }
                }
                // The chain pass loses borrows and may pick a namesake
                // outside the selected module. Keep the resolved factory.
                let through =
                    if qualified || matches!(value.steps.first(), Some(Step::Borrow { .. })) {
                        Through::Factory {
                            assigned: depth > 0,
                        }
                    } else {
                        Through::Result
                    };
                ((*result).clone(), through)
            }
            Origin::Index(Index::Results(arms)) if !as_index => {
                // An ordinary receiver needs the same concrete type on every
                // value-producing exit. Never borrow the type of just one arm.
                let mut result = None;
                for arm in arms {
                    let Index::Place(place) = arm else {
                        return None;
                    };
                    let (ty, _) =
                        self.receiver_value(file, facts, place, depth + 1, budget, false)?;
                    if ty.has_unknown() || result.as_ref().is_some_and(|prev| prev != &ty) {
                        return None;
                    }
                    result = Some(ty);
                }
                (result?, Through::Local)
            }
            Origin::Index(index) => {
                if !as_index {
                    return None;
                }
                let Integer::Typed(name) =
                    self.integer(file, facts, index, depth + 1, budget, false)?
                else {
                    return None;
                };
                (Val::Primitive(name.into(), Vec::new()), Through::Local)
            }
            Origin::Type(index) => ((*self.value(file, facts, index)).clone(), Through::Local),
            Origin::Value(value) => {
                self.receiver_value(file, facts, value, depth + 1, budget, as_index)?
            }
        };
        for step in &value.steps {
            if let Step::Borrow { mutable } = step {
                ty = ty.borrowed(*mutable);
                continue;
            }
            if *step == Step::Deref {
                // Method lookup keeps pointer layers to check competing
                // methods. An index needs the value of each explicit *.
                if as_index {
                    ty = match ty {
                        Val::Composite(Shape::Pointer { .. }, args) => args.first()?.clone(),
                        _ => ty.deref_target(false)?,
                    };
                } else if let Val::Composite(Shape::Reference { .. }, inner) = &ty {
                    ty = inner.first()?.clone();
                } else if matches!(ty, Val::Held(Holder::Pointer { .. }, _)) {
                    ty = Val::Held(
                        Holder::Pointer {
                            name: DEREF,
                            standard: false,
                        },
                        Box::new(ty),
                    );
                }
                continue;
            }
            if !matches!(
                step,
                Step::Call(..)
                    | Step::Get(..)
                    | Step::Element
                    | Step::IntoIter(_)
                    | Step::Binding { .. }
            ) {
                ty = ty.unborrow();
            }
            // Deques implement Index only for usize. A slice or vector
            // also accepts a range, so require positive position evidence.
            if let Step::Index(i) = step {
                let deque = ty.method_base().collection() == Some("VecDeque");
                match facts.places.index(*i) {
                    Index::Range => {
                        ty = ty.range_slice()?;
                        continue;
                    }
                    idx if deque || self.position(file, facts, idx, depth, budget) => (),
                    _ => return None,
                }
            }
            // A verified collection projection carries its element type
            // through the optional result. A name-only chain cannot tell
            // whether the collection or an extension supplied the method.
            let projected = match step {
                Step::Get(..) => true,
                Step::Call(name, _) => collection_method(name).is_some(),
                _ => false,
            };
            let element = matches!(step, Step::Element | Step::Index(_))
                || projected && ty.method_base().collection().is_some()
                // A successful adapter or next/last step establishes element
                // provenance just like a collection lookup, even after by_ref.
                || matches!(step, Step::Call(..)) && ty.iterator_item().is_some()
                || matches!(ty, Val::Composite(Shape::Array | Shape::Slice, _))
                || through == Through::Element && matches!(ty, Val::Held(Holder::Maybe(_), _));
            let (next, result) = self.step(file, facts, ty, step, depth, budget, as_index)?;
            ty = next;
            through = if element {
                Through::Element
            } else if result || through == Through::Result {
                Through::Result
            } else {
                Through::Field
            };
        }
        Some((ty, through))
    }

    // Resolve projected index operands with the same field types,
    // tuple slots and substitutions used for ordinary method receivers.
    fn position(
        &self,
        file: u32,
        facts: &Facts,
        index: &Index,
        depth: u32,
        budget: &mut Evaluation,
    ) -> bool {
        matches!(
            self.integer(file, facts, index, depth, budget, false),
            Some(Integer::Inferred | Integer::Typed("usize"))
        )
    }

    fn integer(
        &self,
        file: u32,
        facts: &Facts,
        index: &Index,
        depth: u32,
        budget: &mut Evaluation,
        operand: bool,
    ) -> Option<Integer> {
        match index {
            Index::Integer(ty) => Some(*ty),
            // Integer operators also accept borrowed operands. A subscript
            // itself needs a value, so only an explicit * removes a borrow.
            Index::Borrowed(inner) if operand => {
                self.integer(file, facts, inner, depth, budget, false)
            }
            Index::Results(arms) => {
                let mut result = Integer::Inferred;
                for arm in arms {
                    result =
                        result.common(self.integer(file, facts, arm, depth, budget, operand)?)?;
                }
                Some(result)
            }
            Index::Place(value) => {
                let (ty, _) = self.receiver_value(file, facts, value, depth + 1, budget, true)?;
                let Val::Primitive(name, _) = (if operand { ty.unborrow() } else { ty }) else {
                    return None;
                };
                Integer::primitive(&name)
            }
            Index::Unary { negate, operand } => {
                // Built-in ! preserves any integer type. Unary minus
                // requires a signed integer, for example a shift count.
                let ty = self.integer(file, facts, operand, depth, budget, true)?;
                (!negate || matches!(ty, Integer::Typed(name) if name.starts_with('i')))
                    .then_some(ty)
            }
            Index::Arithmetic { shift, operands } => {
                // Primitive shifts accept any integer count and keep the
                // left type. Other built-in operators need matching types.
                // An overloaded operator can return an unrelated type.
                let left = self.integer(file, facts, &operands[0], depth, budget, true)?;
                let right = self.integer(file, facts, &operands[1], depth, budget, true)?;
                if *shift {
                    Some(left)
                } else {
                    left.common(right)
                }
            }
            _ => None,
        }
    }

    // One step from a value, and whether more than a field was read.
    fn step(
        &self,
        file: u32,
        facts: &Facts,
        mut ty: Val,
        step: &Step,
        depth: u32,
        budget: &mut Evaluation,
        as_index: bool,
    ) -> Option<(Val, bool)> {
        if let Step::Call(name, scope) = step {
            let visible = facts.places.iterator_scopes.get(scope);
            // Only dot syntax on an owned array skips the by-value impl before 2021.
            let legacy_array = name == "into_iter"
                && matches!(ty, Val::Composite(Shape::Array, _))
                && self
                    .registry
                    .array_borrows(self.path(file))
                    .unwrap_or_else(|| {
                        budget.unknown_edition = true;
                        budget.legacy
                    });
            return Some((
                self.returned(file, ty, name, false, visible, as_index, legacy_array)?,
                true,
            ));
        }
        // Associated items use the resolved integer owner. Only the final
        // value is tested as a position, so a bit count can still be a shift.
        if as_index && matches!(&ty, Val::Primitive(n, _) if Integer::primitive(n).is_some()) {
            match step {
                Step::Constant(name) => {
                    return Some((
                        match name.as_str() {
                            "MIN" | "MAX" => ty,
                            "BITS" => Val::Primitive("u32".into(), Vec::new()),
                            _ => return None,
                        },
                        false,
                    ))
                }
                Step::Path(name) => match name.as_str() {
                    "from" | "default" | "from_be" | "from_le" | "from_be_bytes"
                    | "from_le_bytes" | "from_ne_bytes" | "min_value" | "max_value" => {
                        return Some((ty, true))
                    }
                    "try_from" => {
                        return Some((Val::Held(Holder::Maybe("Result"), Box::new(ty)), true))
                    }
                    _ => (),
                },
                _ => (),
            }
        }
        if let Step::Path(name) = step {
            return Some((
                self.returned(file, ty, name, true, None, as_index, false)?,
                true,
            ));
        }
        if let (Step::Constant(name), Val::Type(at, _)) = (step, &ty) {
            let constant = self.traits().constants.get(at)?.get(name)?.as_ref()?;
            return Some(((**constant).clone(), false));
        }
        if let Step::Get(name, i, scope) = step {
            let visible = facts.places.iterator_scopes.get(scope);
            let result = self.returned(file, ty.clone(), name, false, visible, as_index, false)?;
            // Of the methods of a sequence, these two take a range or an index.
            let held = ty.method_base();
            if matches!(held.collection(), Some("Vec" | "[]")) {
                match facts.places.index(*i) {
                    Index::Range => {
                        return Some((
                            Val::Held(
                                Holder::Maybe("Option"),
                                Box::new(held.clone().range_slice()?.borrowed(name == "get_mut")),
                            ),
                            true,
                        ))
                    }
                    idx if self.position(file, facts, idx, depth, budget) => (),
                    _ => return None,
                }
            }
            return Some((result, true));
        }
        let (base, borrow) = ty.receiver();
        ty = base;
        while let Val::Held(Holder::Pointer { .. }, held) = ty {
            ty = held.unborrow();
        }
        if matches!(step, Step::Element | Step::IntoIter(_)) {
            if let Step::IntoIter(i) = step {
                if !facts.places.is_standard(*i) {
                    return None;
                }
                let iter = if ty.iterator_item().is_some() {
                    if borrow == Some(true) {
                        ty.borrowed(true)
                    } else {
                        ty
                    }
                } else {
                    ty.collection_iterator(borrow, false)?
                };
                return Some((iter, true));
            }
            return Some((ty.iteration_item(borrow)?, true));
        }
        if let Step::Binding { part, implicit } = step {
            let value = match (part, ty.projection()) {
                (Part::Tuple(i), Val::Composite(Shape::Tuple, fields)) => fields.get(*i)?.clone(),
                (Part::Payload(expected), Val::Held(Holder::Maybe(holder), item))
                    if *expected == holder =>
                {
                    *item
                }
                _ => return None,
            };
            let bound = match borrow {
                Some(mutable) if *implicit => value.borrowed(mutable),
                _ => value,
            };
            return Some((bound, matches!(part, Part::Payload(_))));
        }
        match (step, ty.projection()) {
            (Step::Field(name), Val::Composite(Shape::Tuple, fields)) => {
                Some((fields.get(name.parse::<usize>().ok()?)?.clone(), false))
            }
            (Step::Field(name), Val::Type(at, arguments)) => {
                let facts = (self.facts)(self.path(at.0))?;
                let end = self.symbol(at).source_end_byte;
                let (field, params) = facts.places.field(end, name)?;
                let given = params.iter().cloned().zip(arguments.iter().cloned());
                let given = given.collect();
                let field = self.value(at.0, &facts, field);
                Some((substitute(&field, &given).within_limit(), false))
            }
            (Step::Index(_), Val::Held(Holder::Many("[]" | "Vec" | "VecDeque"), held))
            | (Step::Unwrap, Val::Held(Holder::Maybe(_), held)) => Some((*held, true)),
            _ => None,
        }
    }

    // The type of the result of calling `name` on a value, or of a type
    // before `::` for a path.
    fn returned(
        &self,
        file: u32,
        mut ty: Val,
        name: &str,
        path: bool,
        visible: Option<&IteratorScope>,
        as_index: bool,
        legacy_array: bool,
    ) -> Option<Val> {
        let traits = self.traits();
        let competitors = traits
            .competitors
            .get(name)
            .zip(visible)
            .map(|(patterns, scope)| (patterns, scope, ty.clone()));
        // Every assumed method result, including intermediate adapters,
        // must first win lookup at its actual adjusted receiver.
        let selected = |ty: &Val, takes: Takes, trait_method: bool| {
            if let Some((patterns, visible, receiver)) = &competitors {
                let candidates =
                    receiver.method_candidates(ty, name, legacy_array, takes, trait_method);
                let mut budget = MAX_TRAITS;
                for (id, pattern) in *patterns {
                    let available = |ty: &TypeRef| {
                        self.type_symbol(file, ty)
                            .and_then(|at| traits.by_symbol.get(&at))
                            == Some(id)
                    };
                    if !visible.incomplete
                        && !visible.names.iter().any(available)
                        && !visible.globs.iter().any(|module| {
                            let at = traits.all[*id].at;
                            available(&TypeRef::Elsewhere {
                                name: self.symbol(at).name.clone(),
                                module: module.clone(),
                                exact: true,
                            })
                        })
                    {
                        continue;
                    }
                    if candidates.iter().any(|candidate| {
                        self.match_value(pattern, candidate, &mut Bindings::default(), &mut budget)
                            != Fit::No
                    }) {
                        return None;
                    }
                }
            }
            Some(())
        };
        // A method returns a real borrow of the target. Only an explicit
        // dereference at a dispatch site needs the original pointer layer.
        let access = |owner: &Val, mutable: bool, inherent: bool| {
            selected(
                owner,
                if mutable { Takes::Mut } else { Takes::Shared },
                !inherent,
            )?;
            Some(owner.deref_target(mutable)?.borrowed(mutable))
        };
        let (base, borrow) = ty.receiver();
        ty = base;
        let mut dereferenced = false;
        while let Val::Held(
            holder @ Holder::Pointer {
                name: pointer,
                standard,
            },
            ref held,
        ) = ty
        {
            match name {
                "clone" if matches!(pointer, "Box" | "Rc" | "Arc" | "Pin") => {
                    selected(&ty, Takes::Shared, true)?;
                    return Some(ty);
                }
                "as_ref" | "as_mut" if matches!(pointer, "Box" | "Rc" | "Arc" | "Pin") => {
                    let reference = access(&ty, name == "as_mut", pointer == "Pin")?;
                    return Some(if pointer == "Pin" {
                        Val::Held(holder, Box::new(reference))
                    } else {
                        reference
                    });
                }
                "get_ref" | "get_mut" | "into_ref" if pointer == "Pin" && standard => {
                    let Val::Composite(Shape::Reference { mutable }, _) = held.as_ref() else {
                        return None;
                    };
                    if *mutable != (name != "get_ref") {
                        return None;
                    }
                    selected(&ty, Takes::Value, false)?;
                    return Some(if name == "into_ref" {
                        Val::Held(holder, Box::new(ty.deref_target(false)?.borrowed(false)))
                    } else {
                        (**held).clone()
                    });
                }
                "deref" | "deref_mut" if standard => {
                    return access(&ty, name == "deref_mut", false)
                }
                _ => {}
            }
            let Val::Held(_, held) = ty else { return None };
            dereferenced |= pointer == DEREF;
            let bounds = matches!(*held, Val::Bounds { .. });
            if !(bounds && dereferenced) && self.pointer_method(pointer, &held, name).is_some() {
                return None;
            }
            ty = held.unborrow();
        }
        if ty.collection() == Some("Vec") {
            match name {
                "as_slice" | "as_mut_slice" => return access(&ty, name == "as_mut_slice", true),
                "deref" | "deref_mut" => return access(&ty, name == "deref_mut", false),
                _ => {}
            }
        }
        let some = |v| Val::Held(Holder::Maybe("Option"), Box::new(v));
        if let (true, Val::Primitive(owner, _)) = (as_index, &ty) {
            if let Some(result) = integer_method(owner, name) {
                selected(&ty, Takes::Value, false)?;
                return Some(match result {
                    IntegerResult::Same => ty,
                    IntegerResult::Checked => some(ty),
                    IntegerResult::Overflowing => Val::Composite(
                        Shape::Tuple,
                        vec![ty, Val::Primitive("bool".into(), Vec::new())].into(),
                    ),
                    IntegerResult::Count => Val::Primitive("u32".into(), Vec::new()),
                    IntegerResult::CheckedCount => some(Val::Primitive("u32".into(), Vec::new())),
                    IntegerResult::Unsigned => {
                        Val::Primitive(format!("u{}", &owner[1..]), Vec::new())
                    }
                    IntegerResult::Signed => {
                        Val::Primitive(format!("i{}", &owner[1..]), Vec::new())
                    }
                });
            }
        }
        // String owns len; select it before considering methods on str.
        if ty.is_string() || matches!(&ty, Val::Primitive(kind, _) if kind == "str") {
            match name {
                "len" => {
                    selected(&ty, Takes::Shared, false)?;
                    return Some(Val::Primitive("usize".into(), Vec::new()));
                }
                "as_str" | "as_mut_str" if ty.is_string() => {
                    return access(&ty, name == "as_mut_str", true)
                }
                "deref" | "deref_mut" if ty.is_string() => {
                    return access(&ty, name == "deref_mut", false)
                }
                _ => {}
            }
        }
        if let Some(item) = ty.iterator_item() {
            // Iterator is implemented for &mut I as well as I. Consuming
            // adapters keep that reference as part of their concrete type.
            let iter = if borrow == Some(true) {
                ty.clone().borrowed(true)
            } else {
                ty.clone()
            };
            let adapter =
                |kind: &str| Val::Foreign(format!("std::iter::{kind}"), vec![iter.clone()].into());
            let (takes, result) = match name {
                "next" => (Takes::Mut, some(item)),
                "last" => (Takes::Value, some(item)),
                "by_ref" => (Takes::Mut, ty.clone().borrowed(true)),
                "clone" => (Takes::Shared, ty.clone()),
                "into_iter" => (Takes::Value, iter.clone()),
                "len" => (Takes::Shared, Val::Primitive("usize".into(), Vec::new())),
                "rev" => (Takes::Value, adapter("Rev")),
                "take" => (Takes::Value, adapter("Take")),
                "enumerate" => (Takes::Value, adapter("Enumerate")),
                "copied" => (Takes::Value, adapter("Copied")),
                "cloned" => (Takes::Value, adapter("Cloned")),
                _ => return None,
            };
            selected(if takes == Takes::Value { &iter } else { &ty }, takes, true)?;
            return Some(result);
        }
        if let (Some(kind), Some((takes, owners))) = (ty.collection(), collection_method(name)) {
            if !owners.is_empty()
                && !owners.contains(&kind)
                && !(kind == "Vec" && owners.contains(&"[]"))
            {
                return None;
            }
            selected(&ty, takes, name == "into_iter")?;
            if matches!(name, "iter" | "iter_mut" | "into_iter" | "drain") {
                let mode = match name {
                    "iter" => Some(false),
                    "iter_mut" => Some(true),
                    "into_iter" if legacy_array || !ty.into_iter_receiver(&ty) => {
                        Some(borrow.unwrap_or(false))
                    }
                    "into_iter" => borrow,
                    _ => None,
                };
                return ty.collection_iterator(mode, name == "drain");
            }
            let Val::Held(_, item) = ty.projection() else {
                return None;
            };
            return Some(match name {
                "len" => Val::Primitive("usize".into(), Vec::new()),
                "remove" | "swap_remove" => *item,
                "pop" | "pop_back" | "pop_front" => some(*item),
                _ => some(item.borrowed(takes == Takes::Mut)),
            });
        }
        let (method, given) = match &ty {
            Val::Held(..) | Val::Composite(Shape::Wrapper(_) | Shape::Array | Shape::Slice, _) => {
                let Val::Held(holder, held) = ty.clone().projection() else {
                    return None;
                };
                // Guards dereference to the item, but are not themselves
                // usable as indices. Keep their identity through unwrap.
                let guard = |name| {
                    Val::Held(
                        Holder::Pointer {
                            name,
                            standard: true,
                        },
                        held.clone(),
                    )
                };
                let (takes, trait_method, result) = match (holder, name) {
                    (_, "clone") => (Takes::Shared, true, ty.clone()),
                    (Holder::Many("Vec" | "[]"), "as_ref" | "as_mut") => {
                        let mutable = name == "as_mut";
                        (
                            if mutable { Takes::Mut } else { Takes::Shared },
                            true,
                            ty.clone().range_slice()?.borrowed(mutable),
                        )
                    }
                    (Holder::Maybe(_), "as_ref" | "as_mut" | "as_deref" | "as_deref_mut") => {
                        let mutable = matches!(name, "as_mut" | "as_deref_mut");
                        let item = if matches!(name, "as_deref" | "as_deref_mut") {
                            held.deref_target(mutable)?
                        } else {
                            *held
                        };
                        (
                            if mutable { Takes::Mut } else { Takes::Shared },
                            false,
                            Val::Held(holder, Box::new(item.borrowed(mutable))),
                        )
                    }
                    (Holder::Maybe(_), "copied" | "cloned") => {
                        let Val::Composite(Shape::Reference { .. }, items) = *held else {
                            return None;
                        };
                        (
                            Takes::Value,
                            false,
                            Val::Held(holder, Box::new(items.first()?.clone())),
                        )
                    }
                    (Holder::Maybe("Option"), "take") => (Takes::Mut, false, ty.clone()),
                    (Holder::Maybe(_), "expect" | "unwrap" | "unwrap_or" | "unwrap_or_else") => {
                        (Takes::Value, false, *held)
                    }
                    (Holder::Maybe("Result"), "ok") => (Takes::Value, false, some(*held)),
                    (Holder::Maybe("Option"), "ok_or" | "ok_or_else") => (
                        Takes::Value,
                        false,
                        Val::Composite(
                            Shape::Wrapper(Holder::Maybe("Result")),
                            vec![*held, Val::Unknown].into(),
                        ),
                    ),
                    (Holder::Cell, "borrow") => (Takes::Shared, false, guard("Ref")),
                    (Holder::Cell, "borrow_mut") => (Takes::Shared, false, guard("RefMut")),
                    (Holder::Cell, "get_mut") => (Takes::Mut, false, held.borrowed(true)),
                    (Holder::Cell, "into_inner") => (Takes::Value, false, *held),
                    (Holder::Lock("Mutex"), "lock")
                    | (Holder::Lock("RwLock"), "read" | "write") => {
                        let guard = guard(match name {
                            "lock" => "MutexGuard",
                            "read" => "RwLockReadGuard",
                            _ => "RwLockWriteGuard",
                        });
                        (
                            Takes::Shared,
                            false,
                            Val::Held(Holder::Maybe("Result"), Box::new(guard)),
                        )
                    }
                    _ => return None,
                };
                selected(&ty, takes, trait_method)?;
                return Some(result);
            }
            Val::Type(at, arguments) => {
                // An associated function is reached through a path alone.
                let member = if path {
                    self.type_method(*at, arguments, name)
                } else {
                    self.value_method(*at, arguments, name)
                };
                let (Member::Own(method) | Member::Inherited(method)) = member else {
                    return None;
                };
                // Bind from the whole impl pattern, including nested and
                // reordered parameters, exactly as for method selection.
                let mut given = Bindings::default();
                if let Some(&i) = traits.owner.get(&method) {
                    let mut budget = MAX_TRAITS;
                    if self.match_args(&traits.impls[i].on, arguments, &mut given, &mut budget)
                        < Fit::External
                    {
                        return None;
                    }
                }
                (method, given.values)
            }
            Val::Bounds {
                traits,
                dynamic,
                param,
                ..
            } => (
                self.reach(
                    traits,
                    *dynamic,
                    param.as_deref(),
                    name,
                    if path {
                        Access::Path
                    } else {
                        Access::Dot(None)
                    },
                )?
                .method,
                HashMap::<String, Val>::new(),
            ),
            _ => return None,
        };
        let mut given = given;
        given.insert("Self".to_owned(), ty.clone());
        let facts = (self.facts)(self.path(method.0))?;
        let result = facts.places.returned(self.symbol(method).source_end_byte)?;
        Some(substitute(&self.value(method.0, &facts, result), &given).within_limit())
    }
}

fn guard_pointer(name: &str) -> bool {
    matches!(
        name,
        "Ref" | "RefMut" | "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard"
    )
}

// Whether a smart pointer itself has a method of the name, which a call on it
// runs before one of the value it holds. `Rc::get_mut(&mut x)` and the like
// are no methods.
fn pointer_answers(pointer: &str, name: &str) -> bool {
    // Guards forward ordinary methods such as clone and eq to the
    // protected value. Keep the guard's own and blanket implementations.
    if guard_pointer(pointer) {
        return match name {
            "deref_mut" => !matches!(pointer, "Ref" | "RwLockReadGuard"),
            "deref" | "fmt" | "to_string" | "type_id" | "borrow" | "borrow_mut" | "into"
            | "try_into" => true,
            _ => false,
        };
    }
    let holds = match name {
        "get_mut" | "get_ref" | "into_ref" | "set" => pointer == "Pin",
        "as_mut" | "deref_mut" => matches!(pointer, "Box" | "Pin"),
        "borrow_mut" => pointer == "Box",
        "as_ptr" => false,
        _ => matches!(pointer, "Box" | "Rc" | "Arc" | "Pin"),
    };
    holds && full_calls::rust_pointer_method(name)
}

fn collect_bindings(
    pattern: &Val,
    other: &Val,
    given: &mut HashMap<String, Val>,
    budget: &mut usize,
) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    match (pattern, other) {
        // Keep an unreadable slot occupied. Only a genuinely free
        // parameter can be inferred from the other bounds.
        (_, Val::Bounds { param: Some(_), .. }) => {}
        (
            Val::Bounds {
                param: Some(name), ..
            },
            value,
        ) => {
            given.insert(name.clone(), value.clone());
        }
        (Val::Foreign(a, left), Val::Foreign(b, right)) if a == b => {
            for (p, v) in left.iter().zip(right.iter()) {
                collect_bindings(p, v, given, budget);
            }
        }
        (Val::Type(a, left), Val::Type(b, right)) if a == b => {
            for (p, v) in left.iter().zip(right.iter()) {
                collect_bindings(p, v, given, budget);
            }
        }
        _ => {
            if let Some((left, right)) = pattern.matching_parts(other) {
                for (p, v) in left.iter().zip(right.iter()) {
                    collect_bindings(p, v, given, budget);
                }
            }
        }
    }
}

// Propose substitutions from the concrete positions of another pattern.
// The regular matcher checks repeated parameters, bounds and incompatible
// types afterwards, so a partial assignment alone never proves a match.
fn specialize_receiver(pattern: &Val, other: &Val, budget: &mut usize) -> Val {
    let mut given = HashMap::new();
    collect_bindings(pattern, other, &mut given, budget);
    substitute(pattern, &given).within_limit()
}

// Each type parameter replaced by the type given for it. One that is itself
// a parameter, or unknown, keeps the bounds of both.
fn substitute(ty: &Val, given: &HashMap<String, Val>) -> Val {
    match ty {
        // A field or method can expose dyn Trait<Self>. Its lexical
        // owner may itself have parameters supplied by this access.
        Val::Bounds {
            traits,
            param: None,
            dynamic,
            allows_unsized,
        } if !given.is_empty() => {
            let mut instantiated = Vec::with_capacity(traits.len());
            for bound in traits {
                let Some(bound) = bound.specialize(|i, name| match given.get(name) {
                    None | Some(Val::Bounds { param: Some(_), .. }) => {
                        Some(Key::Parameter(i, name.into()))
                    }
                    Some(value) => value.argument_key(),
                }) else {
                    return Val::Unknown;
                };
                instantiated.push(bound);
            }
            Val::Bounds {
                traits: instantiated,
                param: None,
                dynamic: *dynamic,
                allows_unsized: *allows_unsized,
            }
        }
        Val::Bounds {
            traits,
            param: Some(param),
            dynamic,
            allows_unsized,
        } => match given.get(param) {
            Some(Val::Primitive(name, more)) => {
                let mut all = more.clone();
                all.extend(traits.iter().filter(|t| !more.contains(t)).cloned());
                Val::Primitive(name.clone(), all)
            }
            Some(Val::Bounds {
                traits: more,
                param,
                dynamic,
                allows_unsized,
            }) => {
                let mut all = more.clone();
                all.extend(traits.iter().filter(|t| !more.contains(t)).cloned());
                Val::Bounds {
                    traits: all,
                    allows_unsized: *allows_unsized,
                    param: param.clone(),
                    dynamic: *dynamic,
                }
            }
            None | Some(Val::Unknown) => Val::Bounds {
                traits: traits.clone(),
                allows_unsized: *allows_unsized,
                param: Some(param.clone()),
                dynamic: *dynamic,
            },
            Some(other) => other.clone(),
        },
        Val::Composite(Shape::Wrapper(h), items) => Val::wrapper(
            *h,
            items.iter().map(|item| substitute(item, given)).collect(),
        ),
        Val::Composite(shape, items) => Val::Composite(
            *shape,
            items.iter().map(|item| substitute(item, given)).collect(),
        ),
        Val::Foreign(name, arguments) => Val::Foreign(
            name.clone(),
            arguments.iter().map(|a| substitute(a, given)).collect(),
        ),
        Val::Type(at, arguments) => Val::Type(
            *at,
            arguments.iter().map(|a| substitute(a, given)).collect(),
        ),
        Val::Held(holder, held) => Val::Held(*holder, Box::new(substitute(held, given))),
        other => other.clone(),
    }
}

// The symbols of the function items a trait or `impl` declares.
fn members(declared: &[Declared], ends: &HashMap<(usize, &str), At>) -> HashMap<String, At> {
    let mut out = HashMap::new();
    for (name, end, _) in declared {
        if let Some(&at) = ends.get(&(*end, name.as_str())) {
            out.entry(name.clone()).or_insert(at);
        }
    }
    out
}

/// The Rust files read before the call passes, which take them over: each
/// file is parsed once, and one that cannot be is reported once.
#[derive(Default)]
pub(crate) struct Parsed {
    pub facts: HashMap<String, Option<Rc<Facts>>>,
    pub failures: BTreeMap<String, Diagnostic>,
}

/// Parse a Rust file for its facts.
pub(super) fn read_facts(
    f: &File,
    timeout: Option<&(u64, String)>,
    registry: &modules::RustRegistry,
) -> Result<Rc<Facts>, Diagnostic> {
    #[cfg(test)]
    RUST_FACT_PARSES.lock().unwrap().push(f.path.clone());
    let source = String::from_utf8_lossy(&f.content);
    let module = registry.place(&f.path).map(|(_, module)| module);
    let workspace = |head: &str| registry.declares_crate(&f.path, head);
    crate::syntax::rust_receivers::facts(f, &source, timeout, module, &workspace)
        .map(Rc::new)
        .map_err(|mut d| {
            d.effect_on_semantic_completeness = "relation-phase scope parse failed; Rust method calls on a struct literal or an associated call's result that depend on this file are resolved by the receiver's name, and the methods it declares for a type name with several declarations are left to the name".into();
            d
        })
}

/// The Rust files parsed for their facts, by path, for a test that counts
/// them.
#[cfg(test)]
pub(crate) static RUST_FACT_PARSES: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

/// The declaration of the type each `impl` names, for methods whose type
/// name more than one Rust declaration has: `methods` are their positions.
/// The type is the one the path resolves to from the file of the `impl`; a
/// path that names no one declaration gives none.
pub(crate) fn owners(
    inv: &Inventory,
    methods: &[(usize, usize)],
    parsed: &mut Parsed,
) -> HashMap<(usize, usize), At> {
    let registry = modules::RustRegistry::new(inv);
    let world = World::default();
    let parsed = RefCell::new(parsed);
    let files: HashMap<&str, &File> = inv
        .files
        .iter()
        .filter(|f| f.language == "Rust")
        .map(|f| (f.path.as_str(), f))
        .collect();
    let facts = |path: &str| {
        if let Some(found) = parsed.borrow().facts.get(path) {
            return found.clone();
        }
        let found = files.get(path).and_then(|f| {
            let read = read_facts(f, inv.scope_timeout.as_ref(), &registry);
            read.map_err(|d| parsed.borrow_mut().failures.insert(path.to_owned(), d))
                .ok()
        });
        let mut parsed = parsed.borrow_mut();
        parsed.facts.insert(path.to_owned(), found.clone());
        found
    };
    let resolver = Resolver {
        inv,
        registry: &registry,
        world: &world,
        facts: &facts,
    };
    let mut out = HashMap::new();
    let mut last: Option<(usize, HashMap<(usize, String), At>)> = None;
    for &(fi, si) in methods {
        if last.as_ref().is_none_or(|(file, _)| *file != fi) {
            let mut found = HashMap::new();
            if let Some(facts) = facts(&inv.files[fi].path) {
                for im in &facts.places.impls {
                    let Ty::Named(name, _) = facts.places.ty(im.ty) else {
                        continue;
                    };
                    let Some(ty) = &name.ty else { continue };
                    if let Some(at) = resolver.type_symbol(fi as u32, ty) {
                        for (method, end, _) in &im.methods {
                            found.insert((*end, method.clone()), at);
                        }
                    }
                }
            }
            last = Some((fi, found));
        }
        let s = &inv.files[fi].symbols[si];
        if let Some((_, found)) = &last {
            if let Some(&at) = found.get(&(s.source_end_byte, s.name.clone())) {
                out.insert((fi, si), at);
            }
        }
    }
    out
}
