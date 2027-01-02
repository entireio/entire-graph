//! What a file declares about the types of its places, for method calls on
//! a value whose declared type is a trait: `&dyn Tr`, `impl Tr`, a type
//! parameter bounded by `Tr`, or a field, return type or collection element
//! of one. A place starts at a parameter, a `let`, a loop variable or
//! `self` and is followed through fields, indexing, unwrapping and method
//! results; its nearest binding decides, and one whose type is not written
//! hides an outer one. The file's traits and `impl` blocks are recorded
//! too: which methods each declares, for which type and under which bounds.
//!
//! Types and names stay as written, resolved to the path the file's scopes
//! give them. Matching them to declarations of other files is the caller's.
use super::*;

/// Types nested deeper than this are not read.
const TYPE_DEPTH: u32 = 12;
/// Fields, calls and unwraps one receiver may be followed through.
const MAX_STEPS: usize = 8;
/// Closed bindings of one name a lookup passes over before it gives up.
const MAX_PASSED: usize = 64;

/// A type or trait name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Name {
    /// The last segment as written.
    pub name: String,
    /// What the path resolves to in its file, when that can be told.
    pub ty: Option<TypeRef>,
    /// Whether it is written alone or under the standard library's crates.
    pub plain: bool,
    /// For a trait: its type arguments, `None` for unsupported arguments.
    pub arguments: Vec<Option<Argument>>,
    scope: usize,
    path: Vec<String>,
}

/// A type argument of a trait.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Argument {
    /// Self of the trait being matched, including a defaulted argument.
    SelfType,
    /// Self of an enclosing item, independent of the candidate impl.
    Owner(usize),
    Inferred,
    Named(Name),
    Composite(Shape, Vec<Option<Argument>>),
    Literal(String),
    /// Index in the declaring trait, for substitution in a supertrait.
    Parameter(usize, String),
    /// `u8`, `str` and the like.
    Primitive(String),
}

/// Structural type identity is kept until an operation actually reads
/// a value through the type (indexing, dereferencing or unwrapping).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Shape {
    Tuple,
    Array,
    Slice,
    Reference { mutable: bool },
    Pointer { mutable: bool },
    Wrapper(Holder),
    Application,
}

/// A standard type that gives access to the value it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Holder {
    /// `Box`, `Rc`, `Arc` or `Pin`, by name: a method call sees through them.
    Pointer { name: &'static str, standard: bool },
    /// `Vec`, slices and other collections of one type.
    Many(&'static str),
    /// `Option` and `Result`: `?` and `unwrap()` give the value.
    Maybe(&'static str),
    /// `RefCell`: `borrow()` gives the value.
    Cell,
    /// `Mutex` and `RwLock`: a lock gives the value in a `Result`.
    Lock(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ty {
    /// A type name with its type arguments.
    Named(Name, Vec<Ty>),
    Composite(Shape, Vec<Ty>),
    /// Any type that implements the traits. `param` is the type parameter
    /// it is written as, `Self` in a trait; `dyn` and `impl` have none.
    Bounds {
        traits: Vec<Name>,
        param: Option<String>,
        dynamic: bool,
        allows_unsized: bool,
    },
    /// A holder of the type. The path is the one the holder is written as,
    /// with its scope, until `finish` has checked that it is the standard
    /// library's.
    Held(Holder, Option<(usize, Vec<String>)>, Vec<Ty>),
    /// A non-generic alias, linked to its definition in the declaring scope.
    Alias(usize),
    /// `Self`: the type at this index.
    Same(usize),
    /// `u8`, `str` and the like, read as type arguments only.
    Primitive(String),
    Literal(String),
    Unknown,
}

/// A literal without a suffix takes its integer type from context.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Integer {
    Inferred,
    Typed(&'static str),
}

impl Integer {
    // An unsuffixed integer can take the type of another operand or arm.
    pub(crate) fn common(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::Inferred, ty) | (ty, Self::Inferred) => Some(ty),
            _ => (self == other).then_some(self),
        }
    }

    pub(crate) fn primitive(name: &str) -> Option<Self> {
        [
            "usize", "u8", "u16", "u32", "u64", "u128", "isize", "i8", "i16", "i32", "i64", "i128",
        ]
        .into_iter()
        .find(|ty| *ty == name)
        .map(Self::Typed)
    }
}

/// Return shapes of inherent, by-value integer methods. A name alone is
/// never a position proof: checked arithmetic still needs its success value,
/// overflow arithmetic its first field, and bit counts have type u32.
#[derive(Clone, Copy)]
pub(crate) enum IntegerResult {
    Same,
    Checked,
    Overflowing,
    Count,
    CheckedCount,
    Unsigned,
    Signed,
}

pub(crate) fn integer_method(owner: &str, name: &str) -> Option<IntegerResult> {
    use IntegerResult::*;
    Integer::primitive(owner)?;
    let signed = owner.starts_with('i');
    // These families share the operation but wrap its result differently.
    if let Some((family, op)) = name.split_once('_') {
        let arithmetic = matches!(op, "add" | "sub" | "mul" | "div" | "pow")
            || (!signed && op == "add_signed")
            || (signed && matches!(op, "add_unsigned" | "sub_unsigned" | "abs"));
        if family == "saturating" && arithmetic {
            return Some(Same);
        }
        if arithmetic
            || matches!(
                op,
                "rem" | "div_euclid" | "rem_euclid" | "neg" | "shl" | "shr"
            )
        {
            match family {
                "wrapping" => return Some(Same),
                "checked" => return Some(Checked),
                "overflowing" => return Some(Overflowing),
                _ => (),
            }
        }
    }
    match name {
        "abs_diff" => Some(Unsigned),
        "unsigned_abs" | "cast_unsigned" if signed => Some(Unsigned),
        "cast_signed" if !signed => Some(Signed),
        "abs" | "signum" | "saturating_neg" if signed => Some(Same),
        "next_power_of_two" | "div_ceil" | "next_multiple_of" if !signed => Some(Same),
        "checked_next_power_of_two" | "checked_next_multiple_of" if !signed => Some(Checked),
        "checked_ilog" | "checked_ilog2" | "checked_ilog10" => Some(CheckedCount),
        "div_euclid" | "rem_euclid" | "pow" | "isqrt" | "midpoint" | "rotate_left"
        | "rotate_right" | "swap_bytes" | "reverse_bits" | "to_be" | "to_le" | "unbounded_shl"
        | "unbounded_shr" => Some(Same),
        "count_ones" | "count_zeros" | "leading_ones" | "leading_zeros" | "trailing_ones"
        | "trailing_zeros" | "ilog" | "ilog2" | "ilog10" => Some(Count),
        _ => None,
    }
}

/// A position selects an element. A range selects a slice. Resolve
/// names after the nearest binding at each use is known.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Index {
    Integer(Integer),
    Borrowed(Box<Index>),
    Block(usize),
    Results(Vec<Index>),
    Diverges,
    // A known variant carries a success value only on the matching arm.
    Variant(&'static str, Option<Box<Index>>),
    Range,
    Name(String, usize, usize),
    Call(String, usize, usize),
    Constructor {
        name: String,
        at: usize,
        scope: usize,
        owner: Option<usize>,
        payload: Option<Box<Index>>,
    },
    Unary {
        negate: bool,
        operand: Box<Index>,
    },
    Arithmetic {
        shift: bool,
        operands: Box<[Index; 2]>,
    },
    Project(Box<Index>, Step),
    Place(Box<Value>),
    Unknown,
}

/// A name in the value namespace, shared by receivers and subscripts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Binding {
    Local(usize),
    Declared(usize),
    Function(usize),
    Other,
}

#[derive(Debug)]
struct ValueItem {
    binding: Binding,
    // None is private, an empty path is public and a path restricts pub(in ...).
    visibility: Option<Vec<String>>,
}

pub(super) fn visibility(n: Node, src: &[u8]) -> Option<Vec<String>> {
    n.children()
        .into_iter()
        .find(|c| c.ty() == b"visibility_modifier")
        .map(|v| {
            v.children()
                .into_iter()
                .find_map(|p| segments(p, src))
                .unwrap_or_default()
        })
}

impl Scope {
    pub(super) fn record_use(&mut self, n: Node, argument: Node, src: &[u8]) {
        let start = self.globs.len();
        let mut anonymous = Vec::new();
        collect_uses(
            argument,
            src,
            &mut self.uses,
            &mut self.globs,
            &mut anonymous,
        );
        let access = visibility(n, src);
        self.anonymous
            .extend(anonymous.into_iter().map(|path| (path, access.clone())));
        if let Some(path) = access {
            self.exported_globs
                .extend((start..self.globs.len()).map(|i| (i, path.clone())));
            let mut names = HashMap::new();
            uses(argument, src, &mut names, &mut Vec::new());
            self.exported
                .extend(names.into_keys().map(|name| (name, path.clone())));
        }
    }
}

impl Scopes<'_> {
    // Revisiting a module on the same wildcard path adds no bindings. Keep
    // other paths open: a cycle can also export a concrete declaration.
    pub(super) fn member(
        &self,
        scope: usize,
        name: &str,
        depth: u8,
        globs: bool,
        from: usize,
    ) -> Option<Found> {
        self.member_via(scope, name, depth, globs, from, &mut Vec::new())
    }

    pub(super) fn glob_source(
        &self,
        scope: usize,
        via: &[usize],
        i: usize,
        depth: u8,
    ) -> Option<Found> {
        let block = &self.scopes[scope];
        via.iter()
            .all(|&from| self.visible(scope, from, block.exported_globs.get(&i), depth))
            .then(|| self.resolve(scope, &block.globs[i], depth + 1, false))
    }

    // Check access at each import edge, in the scope that wrote it.
    pub(super) fn visible(
        &self,
        scope: usize,
        from: usize,
        path: Option<&Vec<String>>,
        depth: u8,
    ) -> bool {
        if self.within(from, scope) {
            return true;
        }
        let Some(path) = path else { return false };
        path.is_empty()
            || path == &["crate"]
            || matches!(self.resolve(scope, path, depth + 1, false), Found::Module(m) if self.within(from, m))
    }
}

impl Index {
    fn read(places: &mut Places, n: Node, src: &[u8], cx: &Context, depth: u32) -> Self {
        if depth >= TYPE_DEPTH {
            return Self::Unknown;
        }
        if let Some((base, step)) = places.projection(n, src, cx, depth + 1) {
            return Self::Project(Box::new(Self::read(places, base, src, cx, depth + 1)), step);
        }
        if let Some(variant) = Self::constructor(places, n, src, cx, depth) {
            return variant;
        }
        if matches!(
            n.ty(),
            b"binary_expression" | b"call_expression" | b"range_expression"
        ) && n
            .children()
            .first()
            .is_some_and(|first| first.ty() == b"break_expression")
        {
            return Self::Diverges;
        }
        let scope = cx.scope;
        let mut child = |node| Self::read(places, node, src, cx, depth + 1);
        match n.ty() {
            b"block" | b"loop_expression" => {
                // Read tails and break operands later, in their lexical scope.
                places.tails.entry(n.start()).or_insert(Self::Unknown);
                Self::Block(n.start())
            }
            b"parenthesized_expression" | b"else_clause" | b"const_block" | b"unsafe_block" => {
                Self::last_child(n).map_or(Self::Unknown, child)
            }
            b"if_expression" => match (n.field(b"consequence"), n.field(b"alternative")) {
                (Some(yes), Some(no)) => Self::Results(vec![child(yes), child(no)]),
                _ => Self::Unknown,
            },
            b"match_expression" => {
                let Some(body) = n.field(b"body") else {
                    return Self::Unknown;
                };
                let mut results = Vec::new();
                for arm in body
                    .children()
                    .into_iter()
                    .filter(|a| a.ty() == b"match_arm")
                {
                    if results.len() >= 4 * MAX_STEPS {
                        return Self::Unknown;
                    }
                    results.push(arm.field(b"value").map_or(Self::Unknown, &mut child));
                }
                Self::Results(results)
            }
            b"return_expression" | b"continue_expression" | b"break_expression" => Self::Diverges,
            b"self" => cx
                .around
                .own
                .map_or(Self::Unknown, |t| Self::place(Root::Type(t))),
            b"unary_expression" => {
                let Some(operand) = n.children().into_iter().next() else {
                    return Self::Unknown;
                };
                let operand = Box::new(child(operand));
                match n.all_children().first().map(|op| op.ty()) {
                    Some(b"!") => Self::Unary {
                        negate: false,
                        operand,
                    },
                    Some(b"-") => Self::Unary {
                        negate: true,
                        operand,
                    },
                    _ => Self::Unknown,
                }
            }
            b"integer_literal" => {
                let Some(token) = text(n, src) else {
                    return Self::Unknown;
                };
                match token.find(['i', 'u']) {
                    Some(i) => Integer::primitive(&token[i..]).map_or(Self::Unknown, Self::Integer),
                    None => Self::Integer(Integer::Inferred),
                }
            }
            b"scoped_identifier" => places
                .value(n, src, cx)
                .map_or(Self::Unknown, |v| Self::Place(Box::new(v))),
            b"range_expression" => Self::Range,
            b"identifier" => {
                text(n, src).map_or(Self::Unknown, |name| Self::Name(name, n.start(), scope))
            }
            b"type_cast_expression" => n.field(b"type").map_or(Self::Unknown, |t| {
                let ty = places.read_type(t, src, cx, 0);
                Self::Place(Box::new(places.declared(ty)))
            }),
            b"binary_expression" => {
                let (Some(l), Some(r)) = (n.field(b"left"), n.field(b"right")) else {
                    return Self::Unknown;
                };
                let Some(shift) = n.all_children().iter().find_map(|op| match op.ty() {
                    b"<<" | b">>" => Some(true),
                    b"+" | b"-" | b"*" | b"/" | b"%" | b"&" | b"|" | b"^" => Some(false),
                    _ => None,
                }) else {
                    return Self::Unknown;
                };
                Self::Arithmetic {
                    shift,
                    operands: Box::new([child(l), child(r)]),
                }
            }
            b"call_expression" => match Places::callee(n) {
                Some(f) if f.ty() == b"scoped_identifier" => places
                    .value(n, src, cx)
                    .map_or(Self::Unknown, |v| Self::Place(Box::new(v))),
                Some(f) if f.ty() == b"identifier" => {
                    text(f, src).map_or(Self::Unknown, |name| Self::Call(name, f.start(), scope))
                }
                _ => Self::Unknown,
            },
            _ => Self::Unknown,
        }
    }

    // Keep the payload expression until the value or type namespace
    // establishes whether this really is a standard variant.
    fn constructor(
        places: &mut Places,
        n: Node,
        src: &[u8],
        cx: &Context,
        depth: u32,
    ) -> Option<Self> {
        let f = match n.ty() {
            b"call_expression" => Places::callee(n)?,
            b"scoped_identifier" => n,
            _ => return None,
        };
        let name = match f.ty() {
            b"identifier" => text(f, src)?,
            b"scoped_identifier" => text(f.field(b"name")?, src)?,
            _ => return None,
        };
        let holder = match name.as_str() {
            "None" if n.ty() == b"scoped_identifier" => "Option",
            "Some" => "Option",
            "Ok" | "Err" => "Result",
            _ => return None,
        };
        let owner = match f.field(b"path") {
            Some(p) => Some(places.standard_path(p, holder, src, cx)?),
            None => None,
        };
        let payload = if name == "None" {
            None
        } else {
            let args = n.field(b"arguments")?.children();
            let [arg] = args.as_slice() else { return None };
            (name != "Err").then(|| Box::new(Self::read(places, *arg, src, cx, depth + 1)))
        };
        Some(Self::Constructor {
            name,
            at: f.start(),
            scope: cx.scope,
            owner,
            payload,
        })
    }

    fn last_child(n: Node) -> Option<Node> {
        n.children()
            .into_iter()
            .rev()
            .find(|c| !matches!(c.ty(), b"line_comment" | b"block_comment"))
    }

    fn label(n: Node) -> Option<Node> {
        n.children().into_iter().find(|c| c.ty() == b"label")
    }

    // A break supplies a value to exactly one enclosing expression.
    // Unlabelled breaks stop at the nearest loop, including for and while.
    fn destination(n: Node, src: &[u8]) -> Option<usize> {
        let label = match Self::label(n) {
            Some(l) => Some(text(l, src)?),
            None => None,
        };
        let mut target = n;
        for _ in 0..LIMIT {
            target = target.parent()?;
            match target.ty() {
                b"function_item"
                | b"closure_expression"
                | b"async_block"
                | b"const_block"
                | b"gen_block" => return None,
                b"block" if label.is_some() => (),
                b"loop_expression" | b"for_expression" | b"while_expression" => (),
                _ => continue,
            }
            if let Some(wanted) = &label {
                if Self::label(target).and_then(|l| text(l, src)).as_ref() != Some(wanted) {
                    continue;
                }
            }
            return Some(target.start());
        }
        None
    }

    // With a prefix operator or parentheses the parser may attach the
    // operand to a binary or call node whose first child is a bare break.
    // Only use a complete operand. A trailing range or other operation
    // must never be mistaken for its left endpoint.
    fn break_value(places: &mut Places, n: Node, src: &[u8], cx: &Context) -> Option<Self> {
        if let Some(v) = Self::last_child(n).filter(|v| v.ty() != b"label") {
            return Some(Self::read(places, v, src, cx, 0));
        }
        let parent = n.parent().filter(|p| p.start() == n.start())?;
        if parent
            .parent()
            .is_some_and(|p| p.start() == n.start() && p.ty() != b"expression_statement")
        {
            return None;
        }
        match parent.ty() {
            b"range_expression" => Some(Self::Range),
            b"call_expression" => {
                let args = parent.field(b"arguments")?;
                if args.all_children().iter().any(|c| c.ty() == b",") {
                    return None;
                }
                Some(Self::read(places, Self::last_child(args)?, src, cx, 0))
            }
            b"binary_expression" => {
                let right = parent.field(b"right")?;
                if right.ty() == b"binary_expression" {
                    return None;
                }
                let operand = Box::new(Self::read(places, right, src, cx, 0));
                let borrow = Step::Borrow { mutable: false };
                match parent.field(b"operator")?.ty() {
                    b"&" => Some(Self::Project(operand, borrow)),
                    b"&&" => Some(Self::Project(
                        Box::new(Self::Project(operand, borrow.clone())),
                        borrow,
                    )),
                    b"*" => Some(Self::Project(operand, Step::Deref)),
                    b"-" => Some(Self::Unary {
                        negate: true,
                        operand,
                    }),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn tail(n: Node) -> Option<Node> {
        let tail = Self::last_child(n)?;
        if tail.ty() != b"expression_statement" {
            return Some(tail);
        }
        // The grammar also wraps a trailing if or match in a statement.
        let value = Self::last_child(tail)?;
        (value.end() == tail.end()
            || matches!(
                value.ty(),
                b"return_expression" | b"continue_expression" | b"break_expression"
            ))
        .then_some(value)
    }

    fn place(root: Root) -> Self {
        Self::Place(Box::new(Value {
            root,
            steps: Vec::new(),
        }))
    }

    fn results(arms: impl Iterator<Item = Self>) -> Self {
        let mut values = Vec::new();
        for arm in arms {
            match arm {
                Self::Diverges => continue,
                Self::Results(inner) => values.extend(inner),
                Self::Unknown => return Self::Unknown,
                value => values.push(value),
            }
        }
        if values.is_empty() {
            Self::Diverges
        } else if values.iter().all(|v| matches!(v, Self::Range)) {
            Self::Range
        } else {
            Self::Results(values)
        }
    }

    // Apply a projection to every possible result before asking for an
    // integer. In particular, a reference or a field can span a branch.
    fn project(self, projection: &Step) -> Self {
        match self {
            Self::Results(values) => {
                Self::results(values.into_iter().map(|v| v.project(projection)))
            }
            // None and Err cannot reach a successful binding, ? or unwrap.
            Self::Variant(holder, payload) if projection.selects_payload(holder) => {
                payload.map_or(Self::Diverges, |i| *i)
            }
            Self::Borrowed(inner)
                if matches!(projection, Step::Binding { .. } | Step::Call(..)) =>
            {
                let value = inner.project(projection);
                if value == Self::Diverges
                    || !matches!(projection, Step::Binding { implicit: true, .. })
                {
                    value
                } else {
                    value.project(&Step::Borrow { mutable: false })
                }
            }
            Self::Integer(_) | Self::Arithmetic { .. } | Self::Unary { .. }
                if matches!(projection, Step::Call(..)) =>
            {
                Self::place(Root::Index(self)).project(projection)
            }
            Self::Range if matches!(projection, Step::Element) => Self::Integer(Integer::Inferred),
            Self::Place(v) => {
                step(*v, projection.clone()).map_or(Self::Unknown, |v| Self::Place(Box::new(v)))
            }
            Self::Borrowed(inner) if *projection == Step::Deref => *inner,
            Self::Integer(_)
            | Self::Arithmetic { .. }
            | Self::Unary { .. }
            | Self::Borrowed(_)
            | Self::Variant(..)
                if matches!(projection, Step::Borrow { .. }) =>
            {
                Self::Borrowed(Box::new(self))
            }
            _ => Self::Unknown,
        }
    }

    // A local keeps its type through assignments. Whether a position
    // is in bounds has no bearing on the type selected by indexing.
    // Share one budget across operands and aliases.
    fn resolve(
        &self,
        places: &Places,
        find: &impl Fn(&str, usize, usize) -> Option<Binding>,
        budget: &mut usize,
    ) -> Self {
        if *budget == 0 {
            return Self::Unknown;
        }
        *budget -= 1;
        let follow = |i: &Index, left: &mut usize| i.resolve(places, find, left);
        match self {
            Self::Block(start) => places
                .tails
                .get(start)
                .map_or(Self::Unknown, |v| follow(v, budget)),
            Self::Results(arms) => Self::results(arms.iter().map(|arm| follow(arm, budget))),
            Self::Project(base, projection) => follow(base, budget).project(projection),
            Self::Unary { negate, operand } => Self::Unary {
                negate: *negate,
                operand: Box::new(follow(operand, budget)),
            },
            Self::Arithmetic { shift, operands } => Self::Arithmetic {
                shift: *shift,
                operands: Box::new([follow(&operands[0], budget), follow(&operands[1], budget)]),
            },
            Self::Constructor {
                name,
                at,
                scope,
                owner,
                payload,
            } => {
                if let Some(slot) = owner {
                    if !places.is_standard(*slot) {
                        return Self::Unknown;
                    }
                } else if find(name, *at, *scope).is_some() {
                    return follow(&Self::Call(name.clone(), *at, *scope), budget);
                }
                let holder = if matches!(name.as_str(), "Some" | "None") {
                    "Option"
                } else {
                    "Result"
                };
                Self::Variant(
                    holder,
                    payload.as_ref().map(|i| Box::new(follow(i, budget))),
                )
            }
            Self::Name(name, at, scope) | Self::Call(name, at, scope) => {
                let call = matches!(self, Self::Call(..));
                let binding = find(name, *at, *scope);
                if let (false, Some(Binding::Local(i))) = (call, binding) {
                    let Some(v) = &places.locals[i].value else {
                        return Self::Unknown;
                    };
                    let root = match &v.root {
                        // A declared place already carries the binding's steps.
                        Root::Type(_) | Root::Qualified(_) => return Self::place(Root::Local(i)),
                        Root::Index(index) => follow(index, budget),
                        Root::Name(n, at, scope) => {
                            follow(&Self::Name(n.clone(), *at, *scope), budget)
                        }
                        Root::Factory(n, at, scope) => {
                            follow(&Self::Call(n.clone(), *at, *scope), budget)
                        }
                        _ => Self::Unknown,
                    };
                    return v.steps.iter().fold(root, Self::project);
                }
                match (call, binding) {
                    (false, None) if name == "None" => Self::Variant("Option", None),
                    (false, Some(Binding::Declared(ty))) => Self::place(Root::Type(ty)),
                    (true, Some(Binding::Function(end))) => places
                        .returned(end)
                        .map_or(Self::Unknown, |ty| Self::place(Root::Returned(ty))),
                    _ => Self::Unknown,
                }
            }
            _ => self.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Part {
    Tuple(usize),
    Payload(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    Field(String),
    /// Match ergonomics apply to destructuring, never to an expression projection.
    Binding {
        part: Part,
        implicit: bool,
    },
    Constant(String),
    /// One round of a loop, including non-indexable collections.
    Element,
    /// Explicit IntoIterator::into_iter, checked against the file's imports.
    IntoIter(usize),
    Index(usize),
    /// Success value of `?`.
    Unwrap,
    /// The result of a method.
    Call(String, usize),
    /// A possible slice or element lookup by method.
    Get(String, usize, usize),
    /// The result of the function a path names in a type: `Type::name(..)`.
    Path(String),
    Borrow {
        mutable: bool,
    },
    Deref,
}

impl Step {
    fn selects_payload(&self, holder: &str) -> bool {
        match self {
            Self::Unwrap => true,
            Self::Binding {
                part: Part::Payload(expected),
                ..
            } => *expected == holder,
            Self::Call(name, _) => matches!(name.as_str(), "unwrap" | "expect"),
            _ => false,
        }
    }
}

fn only_borrows(steps: &[Step]) -> bool {
    steps.iter().all(|s| matches!(s, Step::Borrow { .. }))
}

#[derive(Clone, Debug, PartialEq)]
enum Root {
    Name(String, usize, usize),
    /// A bare function call, pending module and shadow checks.
    Factory(String, usize, usize),
    /// A path whose prefix may name a module or a type.
    Qualified(usize),
    Returned(usize),
    /// An index into `Places::locals`.
    Local(usize),
    /// A literal used as an index, via a local binding.
    Index(Index),
    /// An index into `Places::types`.
    Type(usize),
}

/// A value: where it comes from and the steps that lead to it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Value {
    root: Root,
    pub steps: Vec<Step>,
}

/// What the root of a value is.
pub(crate) enum Origin<'f> {
    Index(&'f Index),
    Returned {
        ty: usize,
        qualified: bool,
    },
    /// The value another binding was given.
    Value(&'f Value),
    /// A declared type, by its index.
    Type(usize),
}

/// A method call `value.name(..)`, or `Path::name(..)` when `path`.
#[derive(Debug)]
pub(crate) struct Site {
    pub method: Range<usize>,
    pub name: String,
    pub call: Range<usize>,
    pub function: Option<Range<usize>>,
    /// The receiver; for a path call, the type or trait the path names.
    pub value: Value,
    pub path: bool,
    /// The explicit Self type in a qualified pointer path.
    pub qualified_self: Option<usize>,
    /// The first argument, including a method argument that selects a bound.
    pub argument: Option<Value>,
    unit: Option<usize>,
    /// Whether the receiver is `self`, or starts at a parameter.
    pub own: bool,
    pub parameter: bool,
}

/// How a method takes its receiver, in the order Rust tries them on a value;
/// a function without one is no method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Takes {
    Value,
    Shared,
    Mut,
    /// `self: Pin<&mut Self>` and the like: only through that pointer.
    Pointer,
    #[default]
    None,
}

/// Receiver and declaring types for the collection projections we model.
/// A vector also reaches slice methods through dereference. An empty
/// owner list denotes an operation shared by all supported collections.
pub(crate) fn collection_method(name: &str) -> Option<(Takes, &'static [&'static str])> {
    use Takes::{Mut, Shared, Value};
    Some(match name {
        "into_iter" => (Value, &[]),
        "len" => (Shared, &[]),
        "iter" => (
            Shared,
            &[
                "[]",
                "VecDeque",
                "LinkedList",
                "BTreeSet",
                "HashSet",
                "BinaryHeap",
            ],
        ),
        "iter_mut" => (Mut, &["[]", "VecDeque", "LinkedList"]),
        "drain" => (Mut, &["Vec", "VecDeque", "HashSet", "BinaryHeap"]),
        "get" => (Shared, &["[]", "VecDeque", "BTreeSet", "HashSet"]),
        "get_mut" => (Mut, &["[]", "VecDeque"]),
        "first" | "last" => (Shared, &["[]", "BTreeSet"]),
        "first_mut" | "last_mut" => (Mut, &["[]"]),
        "pop" => (Mut, &["Vec", "BinaryHeap"]),
        "pop_back" | "pop_front" => (Mut, &["VecDeque", "LinkedList"]),
        "remove" | "swap_remove" => (Mut, &["Vec"]),
        _ => return None,
    })
}

/// A function item directly in a trait or `impl`: its name, its end and its
/// receiver.
pub(crate) type Member = (String, usize, Takes);

/// What a name used alone in a function names, among the function items and
/// values declared in that function.
#[derive(Debug, PartialEq)]
pub(crate) enum Bare {
    /// The function item that ends there.
    Function(usize),
    /// A variable, an import or a constant, or it cannot be told.
    Other,
    /// Nothing in the function: the name is looked up outside.
    Outside,
}

/// The items one name has in the blocks of functions, and what hides them.
#[derive(Debug, Default)]
struct Nested {
    /// The block, and where the item ends when it is a function; by start.
    items: Vec<(Range<usize>, Option<usize>)>,
    /// Where those that are functions end.
    functions: HashSet<usize>,
    /// Where a variable of the name is visible, by start.
    hidden: Vec<Range<usize>>,
    /// Where a pattern writes the name.
    bound: HashSet<usize>,
}

#[derive(Debug)]
pub(crate) struct Trait {
    visibility: Option<Vec<String>>,
    /// Where the declaration ends.
    pub end: usize,
    pub supers: Vec<Name>,
    pub methods: Vec<Member>,
    /// The explicit first parameter, including receivers like self: Arc<Self>.
    pub first_types: HashMap<String, Ty>,
    /// The trait parameter accepted directly after self, as in handle(&self, value: T).
    pub inputs: HashMap<String, usize>,
}

#[derive(Debug)]
pub(crate) struct Impl {
    pub of: Option<Name>,
    /// The implementing type, an index into the types.
    pub ty: usize,
    /// Outer references omitted from the nominal impl index, in source order.
    pub references: Vec<bool>,
    pub constants: Vec<(String, usize)>,
    pub methods: Vec<Member>,
}

/// Ordered type and const parameters of a struct, enum or union, and any fields.
#[derive(Debug)]
struct Declaration {
    end: usize,
    params: Vec<String>,
    defaults: Vec<Option<usize>>,
    fields: Vec<(String, usize)>,
}

#[derive(Debug)]
struct Local {
    scope: usize,
    span: Range<usize>,
    /// The start of the function item it is bound in.
    function: Option<usize>,
    name: String,
    /// Where the name is written, for one the tree has.
    at: usize,
    value: Option<Value>,
    parameter: bool,
}

/// Names available to method lookup at an iterator call. Keep imports
/// by their resolved type so a renamed trait has the same identity.
#[derive(Debug, Default)]
pub(crate) struct IteratorScope {
    pub incomplete: bool,
    pub names: Vec<TypeRef>,
    pub globs: Vec<(super::Root, Vec<String>)>,
}

impl IteratorScope {
    fn collect(&mut self, scopes: &Scopes<'_>, start: usize, traits: &HashMap<usize, &Trait>) {
        let mut at = start;
        let mut left = super::MAX_STEPS;
        loop {
            // A closer block can hide the name without removing the outer
            // trait from method lookup. Start a fresh path for each block.
            self.imports(scopes, at, traits, &mut Vec::new(), &mut left);
            let block = &scopes.scopes[at];
            if self.incomplete || block.module == at {
                break;
            }
            let Some(parent) = block.parent else { break };
            at = parent;
        }
    }

    // Two globs can supply different traits under one spelling. Resolve
    // each candidate where it was bound, before the glob loses its name.
    fn imports(
        &mut self,
        scopes: &Scopes<'_>,
        at: usize,
        traits: &HashMap<usize, &Trait>,
        via: &mut Vec<usize>,
        left: &mut u32,
    ) {
        if via.contains(&at) {
            return;
        }
        if via.len() > usize::from(super::MAX_DEPTH) || *left == 0 {
            self.incomplete = true;
            return;
        }
        *left -= 1;
        let depth = via.len() as u8;
        let block = &scopes.scopes[at];
        // A public glob cannot widen a restricted export from an inner module.
        let visible = |access: Option<&Vec<String>>| {
            scopes.steps.set(0);
            via.iter()
                .all(|&from| scopes.visible(at, from, access, depth))
        };
        for (path, access) in &block.anonymous {
            if visible(access.as_ref()) {
                self.names.extend(scopes.type_at(at, path));
            }
        }
        let declared = block.items.iter().filter_map(|(name, item)| {
            let Item::Type(end) = item else { return None };
            Some((name, traits.get(end)?.visibility.as_ref()))
        });
        let named = block
            .uses
            .keys()
            .map(|name| (name, block.exported.get(name)));
        for (name, access) in declared.chain(named) {
            if !visible(access)
                || via.iter().any(|&parent| {
                    let outer = &scopes.scopes[parent];
                    outer.items.contains_key(name) || outer.uses.contains_key(name)
                })
            {
                continue;
            }
            self.names
                .extend(scopes.type_at(at, std::slice::from_ref(name)));
        }
        for i in 0..block.globs.len() {
            scopes.steps.set(0);
            let Some(source) = scopes.glob_source(at, via, i, depth) else {
                continue;
            };
            match source {
                Found::Module(m) => {
                    via.push(at);
                    self.imports(scopes, m, traits, via, left);
                    via.pop();
                }
                Found::Outside(root, path) => self.globs.push((root, path)),
                // resolve stops before entering another module at the limit.
                // An incomplete search cannot rule out a competing trait.
                Found::Unknown
                    if depth >= super::MAX_DEPTH || scopes.steps.get() > super::MAX_STEPS =>
                {
                    self.incomplete = true;
                }
                _ => {}
            }
            if self.incomplete {
                break;
            }
        }
    }
}

#[derive(Debug)]
struct Qualified {
    scope: usize,
    path: Vec<String>,
    call: bool,
    value: Option<Value>,
}

#[derive(Debug, Default)]
pub(crate) struct Places {
    qualified: Vec<Qualified>,
    standard_paths: Vec<(usize, Vec<String>)>,
    aliases: HashMap<usize, usize>,
    // Lowercase aliases and imports lack a nominal type symbol. Retain
    // whether each possible integer shadow is visible outside its module.
    pub(crate) integer_shadows: HashMap<Vec<String>, HashMap<String, bool>>,
    associated: HashMap<(usize, String), Option<usize>>,
    /// Ordered by the method name's offset.
    pub sites: Vec<Site>,
    pub(crate) included: Option<String>,
    pub(crate) modules: Vec<(String, Option<String>)>,
    pub traits: Vec<Trait>,
    pub impls: Vec<Impl>,
    /// Parameter evidence from item macros, keyed by the end of the body.
    pub macro_receivers: HashMap<usize, Takes>,
    types: Vec<Ty>,
    locals: Vec<Local>,
    /// Subscripts and their enclosing function until name resolution.
    indices: Vec<(Index, Option<usize>)>,
    tails: HashMap<usize, Index>,
    value_items: HashMap<usize, HashMap<String, ValueItem>>,
    variant_values: HashMap<usize, HashMap<String, Binding>>,
    // Derive the method index from the actual dot calls. New projections
    // must participate in lookup without a second list of method names.
    pub(crate) projected_calls: HashSet<String>,
    pub(crate) iterator_scopes: HashMap<usize, IteratorScope>,
    declarations: Vec<Declaration>,
    /// Trait and nominal defaults in argument syntax, keyed by declaration end.
    pub argument_defaults: HashMap<usize, Vec<Option<Argument>>>,
    /// Structural type of an enclosing item in its declaration scope.
    pub owners: HashMap<usize, Argument>,
    /// By name, each with a function item among them after `finish`.
    nested: HashMap<String, Nested>,
    /// Name, offset and whether the site calls the function directly.
    pub(crate) bare_sites: HashMap<usize, Vec<(String, usize, bool)>>,
    /// The declared return type of each function item, by where it ends.
    returns: Vec<(usize, usize)>,
    /// Module functions, including collisions and functions without a return type.
    factories: HashMap<(usize, String), Option<usize>>,
}

#[derive(Clone, Debug)]
struct Generic {
    name: String,
    // Name offset and declared type for a const parameter in this slot.
    constant: Option<(usize, usize)>,
    traits: Vec<Name>,
    allows_unsized: bool,
}

#[derive(Clone, Copy, Debug, Default)]
enum ArgumentScope {
    #[default]
    Unknown,
    Receiver,
    Owner(usize),
}

/// What the walk carries down for this module.
#[derive(Clone, Debug, Default)]
pub(super) struct Around {
    /// The type parameters in scope, with a second entry where a function's
    /// `where` clause bounds one of its `impl`.
    generics: std::rc::Rc<Vec<Generic>>,
    /// The type `self` has.
    own: Option<usize>,
    argument_scope: ArgumentScope,
    closure: Option<Range<usize>>,
    /// The innermost block, empty directly in a module, trait or `impl`.
    block: Range<usize>,
}

impl super::Facts {
    /// Hide nested function items from the enclosing function's name and
    /// path scans. Byte positions still refer to the original source.
    pub(crate) fn mask_nested(
        &self,
        block: &str,
        offset: usize,
        owner: Range<usize>,
    ) -> Option<String> {
        let start = self.returns.partition_point(|(r, _)| r.start < owner.start);
        let mut masked = None;
        let mut covered = offset.max(owner.start);
        // A line-based caller range can contain the outer function's
        // declaration or a sibling on the same line.
        if owner.start < owner.end && owner.start >= offset && owner.end <= offset + block.len() {
            let before = owner.start - offset;
            let after = owner.end - offset;
            if !block[..before].trim().is_empty() || !block[after..].trim().is_empty() {
                let mut bytes = block.as_bytes().to_vec();
                bytes[..before].fill(b' ');
                bytes[after..].fill(b' ');
                masked = Some(bytes);
            }
        }
        for (r, _) in &self.returns[start..] {
            if r.start >= owner.end.min(offset + block.len()) {
                break;
            }
            if r.start < covered || r.end >= owner.end || r.end > offset + block.len() {
                continue;
            }
            let bytes = masked.get_or_insert_with(|| block.as_bytes().to_vec());
            bytes[r.start - offset..r.end - offset].fill(b' ');
            covered = r.end;
        }
        String::from_utf8(masked?).ok()
    }
}

impl Places {
    pub(crate) fn ty(&self, index: usize) -> &Ty {
        self.types.get(index).unwrap_or(&Ty::Unknown)
    }

    /// The root of a value; `None` for a binding whose value is not known.
    pub(crate) fn origin<'a>(&'a self, value: &'a Value) -> Option<Origin<'a>> {
        match value.root {
            Root::Qualified(i) => {
                let resolved = self.qualified.get(i)?.value.as_ref()?;
                match resolved.root {
                    Root::Returned(ty) => Some(Origin::Returned {
                        ty,
                        qualified: true,
                    }),
                    _ => Some(Origin::Value(resolved)),
                }
            }
            Root::Type(ty) => Some(Origin::Type(ty)),
            Root::Local(at) => self.locals.get(at)?.value.as_ref().map(Origin::Value),
            Root::Returned(ty) => Some(Origin::Returned {
                ty,
                qualified: false,
            }),
            Root::Index(ref index) => Some(Origin::Index(index)),
            Root::Name(..) | Root::Factory(..) => None,
        }
    }

    /// The type of a field of the struct whose declaration ends at `end`,
    /// and that struct's type parameters by position.
    pub(crate) fn field(&self, end: usize, name: &str) -> Option<(usize, &[String])> {
        let i = self
            .declarations
            .binary_search_by_key(&end, |s| s.end)
            .ok()?;
        let s = &self.declarations[i];
        let (_, ty) = s.fields.iter().find(|(field, _)| field == name)?;
        Some((*ty, &s.params))
    }

    /// Type parameters and their defaults, in declaration order.
    pub(crate) fn defaults(&self, end: usize) -> Option<(&[String], &[Option<usize>])> {
        let i = self
            .declarations
            .binary_search_by_key(&end, |s| s.end)
            .ok()?;
        let s = &self.declarations[i];
        Some((&s.params, &s.defaults))
    }

    /// The declared return type of the function item that ends at `end`.
    pub(crate) fn returned(&self, end: usize) -> Option<usize> {
        let i = self.returns.binary_search_by_key(&end, |r| r.0).ok()?;
        Some(self.returns[i].1)
    }

    /// What the name written alone at `at` names there.
    pub(crate) fn bare(&self, name: &str, at: usize) -> Bare {
        let Some(nested) = self.nested.get(name) else {
            return Bare::Outside;
        };
        if nested.bound.contains(&at) {
            return Bare::Other;
        }
        // The innermost range that covers `at`, or an error past the limit.
        fn innermost<'n, T>(
            all: &'n [T],
            range: impl Fn(&T) -> &Range<usize>,
            at: usize,
        ) -> Result<Option<&'n T>, ()> {
            let before = &all[..all.partition_point(|x| range(x).start <= at)];
            let mut near = before.iter().rev().take(MAX_PASSED);
            match near.find(|x| range(x).contains(&at)) {
                None if before.len() > MAX_PASSED => Err(()),
                found => Ok(found),
            }
        }
        let item = innermost(&nested.items, |i| &i.0, at);
        let hidden = innermost(&nested.hidden, |r| r, at);
        match (item, hidden) {
            // A variable of the same block or one inside it hides the item;
            // the item of an inner block hides the variable.
            (Ok(Some((block, _))), Ok(Some(hidden))) if hidden.start > block.start => Bare::Other,
            (Ok(Some((block, Some(end)))), Ok(_)) => {
                // Variants of one item under several `cfg`s share the block.
                let last = nested.items.partition_point(|i| i.0.start <= block.start);
                match nested.items[..last].iter().rev().nth(1) {
                    Some((other, _)) if other == block => Bare::Other,
                    _ => Bare::Function(*end),
                }
            }
            (Ok(None), Ok(None)) => Bare::Outside,
            _ => Bare::Other,
        }
    }

    /// Whether the function item of the name that ends at `end` is in a
    /// block.
    pub(crate) fn in_block(&self, name: &str, end: usize) -> bool {
        let nested = self.nested.get(name);
        nested.is_some_and(|n| n.functions.contains(&end))
    }

    /// Record the names a macro's tokens bind: variables whose extent is not
    /// read, in all of them.
    pub(super) fn bound_in(&mut self, tokens: Range<usize>, names: &HashSet<String>) {
        for name in names {
            let nested = self.nested.entry(name.clone()).or_default();
            nested.hidden.push(tokens.clone());
        }
    }

    // An item in a block, visible in all of it.
    fn item(&mut self, name: String, cx: &Context, function: Option<usize>) {
        let nested = self.nested.entry(name).or_default();
        nested.items.push((cx.around.block.clone(), function));
    }

    fn add(&mut self, ty: Ty) -> usize {
        self.types.push(ty);
        self.types.len() - 1
    }

    /// Only literal paths on unconditional, top-level items can name
    /// another source file. The resolver looks them up in the inventory.
    fn root_items(&mut self, root: Node, src: &[u8]) {
        let literal = |n: Node| {
            if n.ty() != b"string_literal" {
                return None;
            }
            let s = std::str::from_utf8(n.text(src))
                .ok()?
                .strip_prefix('"')?
                .strip_suffix('"')?;
            (!s.contains('\\')).then(|| s.to_owned())
        };
        let mut path = None;
        let mut conditional = false;
        for (i, item) in root
            .children()
            .into_iter()
            .filter(|n| !matches!(n.ty(), b"line_comment" | b"block_comment"))
            .enumerate()
        {
            if i == 0 {
                let invocation = if item.ty() == b"expression_statement" {
                    item.children().into_iter().next()
                } else {
                    Some(item)
                };
                if let Some(call) = invocation.filter(|n| {
                    n.ty() == b"macro_invocation"
                        && n.field(b"macro").is_some_and(|m| m.text(src) == b"include")
                }) {
                    if let Some(args) = call
                        .children()
                        .into_iter()
                        .find(|n| n.ty() == b"token_tree")
                    {
                        if let [arg] = &inside(args)[..] {
                            self.included = literal(*arg);
                        }
                    }
                }
            }
            if item.ty() == b"attribute_item" {
                if let Some(attr) = item.children().into_iter().next() {
                    match attr.children().first().map(|n| n.text(src)) {
                        Some(b"path") => {
                            conditional |= path.is_some();
                            path = attr.field(b"value").and_then(literal);
                            conditional |= path.is_none();
                        }
                        Some(b"cfg" | b"cfg_attr") => conditional = true,
                        _ => {}
                    }
                }
                continue;
            }
            if !conditional && item.ty() == b"mod_item" && item.field(b"body").is_none() {
                if let Some(name) = item.field(b"name").and_then(|n| text(n, src)) {
                    self.modules.push((name, path.take()));
                }
            }
            path = None;
            conditional = false;
        }
    }

    /// Update what the walk carries into node `n`, and record the item it
    /// declares.
    pub(super) fn enter(&mut self, n: Node, src: &[u8], cx: &mut Context) {
        match n.ty() {
            b"source_file" => self.root_items(n, src),
            b"type_item" if !cx.items && n.field(b"type_parameters").is_none() => {
                if let Some(t) = n.field(b"type") {
                    let ty = self.read_type(t, src, cx, 0);
                    let slot = self.add(ty);
                    self.aliases.insert(n.end(), slot);
                }
            }
            b"type_item" if cx.items => {
                if let Some((slot, t)) = cx
                    .around
                    .own
                    .and_then(|owner| {
                        let name = text(n.field(b"name")?, src)?;
                        self.associated.get(&(owner, name)).copied().flatten()
                    })
                    .zip(n.field(b"type"))
                {
                    self.types[slot] = self.read_type(t, src, cx, 0);
                }
            }
            b"impl_item" => {
                cx.around.own = None;
                // An impl predicate such as T: Tr<Self> already refers to
                // the enclosing type, even before the type has been read.
                cx.around.argument_scope = ArgumentScope::Owner(n.end());
                cx.around.generics = read_generics(self, n, src, cx, &[], |_, _| {}).into();
                cx.around.argument_scope = ArgumentScope::Unknown;
                if let Some(owner) = n.field(b"type").and_then(|t| trait_argument(t, src, cx, 0)) {
                    self.owners.insert(n.end(), owner);
                }
                let mut ty = n
                    .field(b"type")
                    .map_or(Ty::Unknown, |t| self.read_type(t, src, cx, 0));
                let mut references = Vec::new();
                while let Ty::Composite(Shape::Reference { mutable }, mut items) = ty {
                    references.push(mutable);
                    ty = items.pop().unwrap_or(Ty::Unknown);
                }
                let ty = self.add(ty);
                cx.around.own = Some(ty);
                // `impl !Tr for X` implements nothing.
                if n.all_children().iter().any(|c| c.ty() == b"!") {
                    return;
                }
                cx.around.argument_scope = ArgumentScope::Receiver;
                let of = n.field(b"trait").and_then(|t| name(t, src, cx));
                cx.around.argument_scope = ArgumentScope::Owner(n.end());
                // Only direct declarations belong to this impl. Trait
                // constants require a separate trait selection.
                let mut constants = Vec::new();
                for item in n.field(b"body").into_iter().flat_map(Node::children) {
                    let Some((name, t)) = item
                        .field(b"name")
                        .and_then(|id| text(id, src))
                        .zip(item.field(b"type"))
                    else {
                        continue;
                    };
                    match item.ty() {
                        b"const_item" if n.field(b"trait").is_none() => {
                            let declared = self.read_type(t, src, cx, 0);
                            constants.push((name, self.add(declared)));
                        }
                        b"type_item" if item.field(b"type_parameters").is_none() => {
                            // Self::Item is local to this impl, even if two
                            // traits for the same receiver declare Item.
                            let slot = self.add(Ty::Unknown);
                            self.associated
                                .entry((ty, name))
                                .and_modify(|s| *s = None)
                                .or_insert(Some(slot));
                        }
                        _ => {}
                    }
                }
                self.impls.push(Impl {
                    constants,
                    of,
                    ty,
                    references,
                    methods: members(n, src),
                });
            }
            b"trait_item" => {
                cx.around.argument_scope = ArgumentScope::Unknown;
                let mut slots = Vec::new();
                cx.around.generics = read_generics(self, n, src, cx, &[], |_, parameter| {
                    slots.push(
                        parameter
                            .field(b"default_type")
                            .or_else(|| parameter.field(b"value")),
                    );
                })
                .into();
                cx.around.argument_scope = ArgumentScope::Receiver;
                let defaults = slots
                    .into_iter()
                    .map(|node| trait_argument(node?, src, cx, 0))
                    .collect::<Vec<_>>();
                let Some(mut own) = n.field(b"name").and_then(|t| name(t, src, cx)) else {
                    return;
                };
                // Self inside the trait uses its parameters, not their defaults.
                own.arguments = cx
                    .around
                    .generics
                    .iter()
                    .take(defaults.len())
                    .enumerate()
                    .map(|(i, g)| Some(Argument::Parameter(i, g.name.clone())))
                    .collect();
                let mut supers = n
                    .field(b"bounds")
                    .map(|b| bounds(b, src, cx))
                    .unwrap_or_default();
                for bound in where_bounds(n, src, cx) {
                    if bound.name == "Self" {
                        supers.extend(bound.traits);
                    }
                }
                let ty = self.add(Ty::Bounds {
                    traits: vec![own],
                    param: Some("Self".into()),
                    allows_unsized: true,
                    dynamic: false,
                });
                cx.around.own = Some(ty);
                // The implementor of a trait body is not known here.
                cx.around.argument_scope = ArgumentScope::Unknown;
                if !defaults.is_empty() {
                    self.argument_defaults.insert(n.end(), defaults);
                }
                self.traits.push(Trait {
                    visibility: visibility(n, src),
                    end: n.end(),
                    supers,
                    methods: members(n, src),
                    first_types: first_types(self, n, src, cx),
                    inputs: method_inputs(n, src, cx),
                });
            }
            b"struct_item" | b"union_item" | b"enum_item" => {
                let mut inner = cx.clone();
                inner.around.own = None;
                inner.around.argument_scope = ArgumentScope::Owner(n.end());
                let mut slots = Vec::new();
                inner.around.generics =
                    read_generics(self, n, src, &inner, &[], |name, parameter| {
                        let default = parameter
                            .field(b"default_type")
                            .or_else(|| parameter.field(b"value"));
                        slots.push((name.to_owned(), default));
                    })
                    .into();
                // A field may itself hold a trait object parameterized by Self.
                if let Some(mut owner @ Argument::Named(_)) = n
                    .field(b"name")
                    .and_then(|t| trait_argument(t, src, &inner, 0))
                {
                    if !slots.is_empty() {
                        let mut parts = vec![Some(owner)];
                        parts.extend(
                            slots
                                .iter()
                                .enumerate()
                                .map(|(i, (name, _))| Some(Argument::Parameter(i, name.clone()))),
                        );
                        owner = Argument::Composite(Shape::Application, parts);
                    }
                    self.owners.insert(n.end(), owner);
                }
                // Receiver values also need the full Ty (for fields and
                // projections). Argument keys retain declaration slot indices.
                if slots.iter().any(|(_, default)| default.is_some()) {
                    let arguments = slots
                        .iter()
                        .map(|(_, node)| trait_argument((*node)?, src, &inner, 0))
                        .collect();
                    self.argument_defaults.insert(n.end(), arguments);
                }
                let (params, defaults) = slots
                    .into_iter()
                    .map(|(name, default)| {
                        let default = default.map(|node| {
                            let ty = self.read_type(node, src, &inner, 0);
                            self.add(ty)
                        });
                        (name, default)
                    })
                    .unzip();
                let mut fields = Vec::new();
                // Variants are not positional fields of the enum.
                let list = n
                    .field(b"body")
                    .filter(|_| n.ty() != b"enum_item")
                    .map(Node::children)
                    .unwrap_or_default();
                let mut position = 0;
                for f in list {
                    let (name, ty) = match f.ty() {
                        b"field_declaration" => (
                            f.field(b"name").and_then(|t| text(t, src)),
                            f.field(b"type"),
                        ),
                        b"visibility_modifier"
                        | b"attribute_item"
                        | b"line_comment"
                        | b"block_comment" => continue,
                        _ => {
                            position += 1;
                            (Some((position - 1).to_string()), Some(f))
                        }
                    };
                    if let Some((name, ty)) = name.zip(ty) {
                        let ty = self.read_type(ty, src, &inner, 0);
                        if ty != Ty::Unknown {
                            let ty = self.add(ty);
                            fields.push((name, ty));
                        }
                    }
                }
                self.declarations.push(Declaration {
                    defaults,
                    end: n.end(),
                    params,
                    fields,
                });
            }
            b"function_item" | b"function_signature_item" => {
                if !cx.items && cx.around.block.is_empty() {
                    if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
                        self.factories
                            .entry((cx.scope, name))
                            .and_modify(|end| *end = None)
                            .or_insert(Some(n.end()));
                    }
                }
                if !cx.items {
                    cx.around.own = None;
                    cx.around.argument_scope = ArgumentScope::Unknown;
                    cx.around.generics = Default::default();
                }
                cx.around.closure = None;
                let outer = cx.around.generics.clone();
                cx.around.generics = read_generics(self, n, src, cx, &outer, |_, _| {}).into();
                let asynchronous = n.children().into_iter().any(|c| {
                    c.ty() == b"function_modifiers"
                        && c.all_children().iter().any(|m| m.ty() == b"async")
                });
                if let Some(ty) = n.field(b"return_type").filter(|_| !asynchronous) {
                    let ty = self.read_type(ty, src, cx, 0);
                    if ty != Ty::Unknown {
                        let ty = self.add(ty);
                        self.returns.push((n.end(), ty));
                    }
                }
            }
            b"block" => cx.around.block = n.start()..n.end(),
            b"declaration_list" => cx.around.block = 0..0,
            b"closure_expression" => cx.around.closure = Some(n.start()..n.end()),
            _ => {}
        }
    }

    /// Record what a node binds or calls. `cx` is the node's own context.
    pub(super) fn visit(&mut self, n: Node, src: &[u8], cx: &Context) {
        if n.ty() == b"enum_variant"
            && n.field(b"body")
                .is_none_or(|b| b.ty() == b"ordered_field_declaration_list")
        {
            if let (Some(owner), Some(name)) = (
                n.parent().and_then(Node::parent),
                n.field(b"name").and_then(|t| text(t, src)),
            ) {
                let binding = if n.field(b"body").is_none() {
                    owner.field(b"name").and_then(|id| text(id, src)).map_or(
                        Binding::Other,
                        |name| {
                            let ty = self.named(vec![name], Vec::new(), cx);
                            Binding::Declared(self.add(ty))
                        },
                    )
                } else {
                    Binding::Other
                };
                self.variant_values
                    .entry(owner.end())
                    .or_default()
                    .insert(name, binding);
            }
        }
        // Items bind throughout the block, including before their declaration.
        // Only unit and tuple structs introduce a value constructor.
        if !cx.items
            && (matches!(n.ty(), b"const_item" | b"static_item" | b"function_item")
                || n.ty() == b"struct_item"
                    && n.field(b"body")
                        .is_none_or(|b| b.ty() == b"ordered_field_declaration_list"))
        {
            if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
                let item = match n.ty() {
                    b"function_item" => Binding::Function(n.end()),
                    b"const_item" | b"static_item" => {
                        n.field(b"type").map_or(Binding::Other, |t| {
                            let ty = self.read_type(t, src, cx, 0);
                            Binding::Declared(self.add(ty))
                        })
                    }
                    _ => Binding::Other,
                };
                let visibility = visibility(n, src);
                self.value_items
                    .entry(cx.scope)
                    .or_default()
                    .entry(name)
                    .and_modify(|item| {
                        item.binding = Binding::Other;
                        item.visibility = Some(Vec::new());
                    })
                    .or_insert(ValueItem {
                        binding: item,
                        visibility,
                    });
            }
        }
        // The generic environment already includes the enclosing impl or
        // trait and resets at nested functions. Bind its values in the
        // same lexical scope as this function's ordinary parameters.
        if n.ty() == b"function_item" {
            for generic in cx.around.generics.iter() {
                if let Some((at, ty)) = generic.constant {
                    self.locals.push(Local {
                        scope: cx.scope,
                        function: Some(n.start()),
                        span: n.start()..n.end(),
                        name: generic.name.clone(),
                        at,
                        value: Some(Value {
                            root: Root::Type(ty),
                            steps: Vec::new(),
                        }),
                        parameter: true,
                    });
                }
            }
        }
        let rest = n.end()..cx.around.block.end;
        match n.ty() {
            b"loop_expression" if self.tails.contains_key(&n.start()) => {
                // A loop never falls through. Its body tail is not a result.
                self.tails.insert(n.start(), Index::Results(Vec::new()));
            }
            b"block" if self.tails.contains_key(&n.start()) => {
                if let Some(tail) = Index::tail(n) {
                    let value = Index::read(self, tail, src, cx, 0);
                    let result = if Index::label(n).is_some() {
                        Index::Results(vec![value])
                    } else {
                        value
                    };
                    self.tails.insert(n.start(), result);
                }
            }
            b"break_expression" if !self.tails.is_empty() => {
                let Some(target) = Index::destination(n, src) else {
                    return;
                };
                if !matches!(self.tails.get(&target), Some(Index::Results(_))) {
                    return;
                }
                let value = Index::break_value(self, n, src, cx).unwrap_or(Index::Unknown);
                if let Some(Index::Results(arms)) = self.tails.get_mut(&target) {
                    // Budget distinct proofs. Equal operands already carry
                    // the same type information, including any scope keys.
                    if arms.contains(&value) {
                        return;
                    }
                    if arms.len() >= 4 * MAX_STEPS {
                        self.tails.insert(target, Index::Unknown);
                    } else {
                        arms.push(value);
                    }
                }
            }
            b"let_declaration" => {
                let written = n.field(b"type").map(|t| self.read_type(t, src, cx, 0));
                let value = match written {
                    // `let x: Vec<_> = ..` still names nothing it holds.
                    Some(ty) => Some(self.declared(ty)),
                    None => n.field(b"value").and_then(|v| self.value(v, src, cx)),
                };
                if let Some(pattern) = n.field(b"pattern") {
                    self.bind(pattern, src, cx, &rest, value, false);
                }
            }
            b"parameter" | b"closure_parameters" => {
                let whole = cx.around.closure.clone().or_else(|| cx.function.clone());
                let span = whole.unwrap_or(rest);
                if n.ty() == b"parameter" {
                    let ty = n
                        .field(b"type")
                        .map_or(Ty::Unknown, |t| self.read_type(t, src, cx, 0));
                    let value = self.declared(ty);
                    if let Some(pattern) = n.field(b"pattern") {
                        self.bind(pattern, src, cx, &span, Some(value), true);
                    }
                    return;
                }
                for p in n.children() {
                    if p.ty() != b"parameter" {
                        self.bind(p, src, cx, &span, None, false);
                    }
                }
            }
            // `if let` and `while let`, with several joined by `&&`.
            b"if_expression" | b"while_expression" => {
                let Some(condition) = n.field(b"condition") else {
                    return;
                };
                let end = n
                    .field(b"consequence")
                    .or_else(|| n.field(b"body"))
                    .map_or(condition.end(), Node::end);
                let all = match condition.ty() {
                    b"let_chain" => condition.children(),
                    _ => vec![condition],
                };
                for c in all.into_iter().filter(|c| c.ty() == b"let_condition") {
                    let value = c.field(b"value").and_then(|v| self.value(v, src, cx));
                    if let Some(pattern) = c.field(b"pattern") {
                        self.bind(pattern, src, cx, &(c.end()..end), value, false);
                    }
                }
            }
            b"match_expression" => {
                let value = n.field(b"value").and_then(|v| self.value(v, src, cx));
                let arms = n.field(b"body").map(Node::children).unwrap_or_default();
                for arm in arms.into_iter().filter(|a| a.ty() == b"match_arm") {
                    // The guard after the pattern binds nothing. `_` is no
                    // child of its own.
                    let pattern = arm.field(b"pattern").and_then(|p| {
                        let first = p.children().into_iter().next();
                        first.filter(|c| c.start() == p.start())
                    });
                    if let Some(pattern) = pattern {
                        let span = arm.start()..arm.end();
                        self.bind(pattern, src, cx, &span, value.clone(), false);
                    }
                }
            }
            b"for_expression" => {
                let (Some(body), Some(pattern)) = (n.field(b"body"), n.field(b"pattern")) else {
                    return;
                };
                let value = n
                    .field(b"value")
                    .and_then(|v| self.value(v, src, cx))
                    .and_then(|v| step(v, Step::Element));
                self.bind(pattern, src, cx, &(body.start()..body.end()), value, false);
            }
            b"function_item" if !cx.around.block.is_empty() => {
                if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
                    self.item(name, cx, Some(n.end()));
                }
            }
            // The functions of an `extern` block are items of the block around.
            b"foreign_mod_item" if !cx.around.block.is_empty() => {
                for (name, end, _) in members(n, src) {
                    self.item(name, cx, Some(end));
                }
            }
            b"const_item" | b"static_item" if !cx.around.block.is_empty() => {
                if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
                    self.item(name, cx, None);
                }
            }
            b"use_declaration" if !cx.around.block.is_empty() => {
                for name in imported(n, src) {
                    self.item(name, cx, None);
                }
            }
            b"call_expression" => {
                if let Some(f) = n.field(b"function") {
                    self.bare_site(f, src, cx, true);
                }
                if let Some(args) = n.field(b"arguments") {
                    for arg in args.children() {
                        self.bare_site(arg, src, cx, false);
                    }
                }
                if let Some(site) = self.call(n, src, cx) {
                    self.sites.push(site);
                }
            }
            _ => {}
        }
    }

    fn bare_site(&mut self, mut n: Node, src: &[u8], cx: &Context, direct: bool) {
        let Some(function) = &cx.function else { return };
        if n.ty() == b"generic_function" {
            let Some(f) = n.field(b"function") else {
                return;
            };
            n = f;
        }
        if n.ty() == b"identifier" {
            if let Some(name) = text(n, src) {
                self.bare_sites
                    .entry(function.end)
                    .or_default()
                    .push((name, n.start(), direct));
            }
        }
    }

    /// A macro argument is a token tree, not a call expression. Keep bare
    /// invocations, excluding field and path suffixes and function items.
    pub(super) fn macro_calls(&mut self, args: Node, src: &[u8], cx: &Context) {
        let mut stack = vec![args];
        while let Some(group) = stack.pop() {
            let tokens = inside(group);
            // An item exposed by the declaration pass can still be only
            // tokens here. Match its body end to the method symbol. Only
            // the first parameter list outside generics counts, never a
            // group in a bound or in the return type.
            let mut angles: Option<usize> = None;
            let mut receiver = None;
            for (i, &node) in tokens.iter().enumerate() {
                if let Some(depth) = &mut angles {
                    match node.ty() {
                        b"<" => *depth += 1,
                        b"<<" => *depth += 2,
                        b">" => *depth = depth.saturating_sub(1),
                        b">>" => *depth = depth.saturating_sub(2),
                        b";" => angles = None,
                        _ if *depth == 0 && receiver.is_none() && opens(node, b'(', src) => {
                            receiver = Some(macro_receiver(node).unwrap_or_default());
                        }
                        // A braced macro in the return type is not the body.
                        _ if *depth == 0
                            && opens(node, b'{', src)
                            && !tokens[..i]
                                .iter()
                                .rev()
                                .find(|t| !matches!(t.ty(), b"line_comment" | b"block_comment"))
                                .is_some_and(|t| t.ty() == b"!") =>
                        {
                            if let Some(takes) = receiver {
                                self.macro_receivers.insert(node.end(), takes);
                            }
                            angles = None;
                        }
                        _ => (),
                    }
                } else if node.ty() == b"fn" {
                    angles = Some(0);
                    receiver = None;
                }
                if node.ty() == b"token_tree" {
                    stack.push(node);
                } else if node.ty() == b"identifier"
                    && (i == 0 || !matches!(tokens[i - 1].ty(), b"." | b"::" | b"fn"))
                    && tokens.get(i + 1).is_some_and(|&n| opens(n, b'(', src))
                {
                    self.bare_site(node, src, cx, true);
                }
            }
        }
    }

    fn declared(&mut self, ty: Ty) -> Value {
        Value {
            root: Root::Type(self.add(ty)),
            steps: Vec::new(),
        }
    }

    // A plain name takes `value`, the name in `Some(x)` or `Ok(x)` what the
    // value holds, and the names inside any other pattern nothing.
    fn bind(
        &mut self,
        mut pattern: Node,
        src: &[u8],
        cx: &Context,
        span: &Range<usize>,
        mut value: Option<Value>,
        parameter: bool,
    ) {
        for _ in 0..TYPE_DEPTH {
            let children = pattern.children();
            let inner = match pattern.ty() {
                b"mut_pattern" | b"ref_pattern" | b"reference_pattern" => {
                    // Explicit binding modes and reference patterns override
                    // the implicit borrow of the immediately enclosing part.
                    if let Some(Step::Binding { implicit, .. }) =
                        value.as_mut().and_then(|v| v.steps.last_mut())
                    {
                        *implicit = false;
                    }
                    match pattern.ty() {
                        b"reference_pattern" => value = value.and_then(|v| step(v, Step::Deref)),
                        b"ref_pattern" => {
                            let mutable = children
                                .iter()
                                .any(|c| matches!(c.ty(), b"mut_pattern" | b"mutable_specifier"));
                            value = value.and_then(|v| step(v, Step::Borrow { mutable }));
                        }
                        _ => {}
                    }
                    children
                        .into_iter()
                        .rfind(|c| c.ty() != b"mutable_specifier")
                }
                b"tuple_struct_pattern" => {
                    let variant = pattern
                        .field(b"type")
                        .and_then(|t| segments(t, src))
                        .and_then(|mut path| path.pop());
                    let holder = match variant.as_deref() {
                        Some("Some") => "Option",
                        Some("Ok") => "Result",
                        _ => break,
                    };
                    match children.as_slice() {
                        [_, inner] => {
                            value = value.and_then(|v| {
                                step(
                                    v,
                                    Step::Binding {
                                        part: Part::Payload(holder),
                                        implicit: true,
                                    },
                                )
                            });
                            Some(*inner)
                        }
                        _ => break,
                    }
                }
                _ => break,
            };
            let Some(inner) = inner else { return };
            pattern = inner;
        }
        if pattern.ty() == b"tuple_pattern" && value.is_some() {
            let mut from_start = true;
            let mut position = 0;
            for item in pattern.all_children() {
                match item.ty() {
                    b"(" | b")" | b"," | b"line_comment" | b"block_comment" => continue,
                    b"remaining_field_pattern" | b".." => from_start = false,
                    _ => {}
                }
                let part = value.as_ref().filter(|_| from_start).and_then(|v| {
                    step(
                        v.clone(),
                        Step::Binding {
                            part: Part::Tuple(position),
                            implicit: true,
                        },
                    )
                });
                self.bind(item, src, cx, span, part, parameter);
                position += 1;
            }
            return;
        }
        let plain = pattern.ty() == b"identifier";
        let mut stack = vec![pattern];
        while let Some(n) = stack.pop() {
            if matches!(n.ty(), b"identifier" | b"shorthand_field_identifier") {
                if let Some(name) = text(n, src) {
                    self.locals.push(Local {
                        scope: cx.scope,
                        span: span.clone(),
                        function: cx.function.as_ref().map(|f| f.start),
                        name,
                        at: n.start(),
                        value: value.take().filter(|_| plain),
                        parameter,
                    });
                }
            }
            stack.extend(n.children());
        }
    }

    fn call(&mut self, n: Node, src: &[u8], cx: &Context) -> Option<Site> {
        let mut callee = n.field(b"function")?;
        if callee.ty() == b"generic_function" {
            callee = callee.field(b"function")?;
        }
        let (method, value, path, qualified_self) = match callee.ty() {
            b"field_expression" => {
                let method = callee
                    .field(b"field")
                    .filter(|f| f.ty() == b"field_identifier")?;
                (
                    method,
                    self.value(callee.field(b"value")?, src, cx)?,
                    false,
                    None,
                )
            }
            b"scoped_identifier" => {
                let (value, qualified_self) = self.path_type(callee, src, cx, false)?;
                (callee.field(b"name")?, value, true, qualified_self)
            }
            _ => return None,
        };
        let first = n.field(b"arguments").and_then(|a| {
            a.children()
                .into_iter()
                .find(|n| !matches!(n.ty(), b"line_comment" | b"block_comment"))
        });
        let argument = first
            .filter(|a| path || a.ty() == b"identifier")
            .and_then(|a| self.value(a, src, cx));
        // An unbound identifier can be the constructor of a unit struct.
        let unit = first
            .filter(|a| !path && a.ty() == b"identifier")
            .and_then(|a| {
                let ty = self.named(vec![text(a, src)?], Vec::new(), cx);
                matches!(ty, Ty::Named(..)).then(|| self.add(ty))
            });
        Some(Site {
            method: method.start()..method.end(),
            name: raw_text(method, src)?,
            call: callee.start()..callee.end(),
            function: cx.function.clone(),
            own: !path
                && value.steps.is_empty()
                && callee.field(b"value").is_some_and(|v| v.ty() == b"self"),
            value,
            path,
            qualified_self,
            argument,
            unit,
            parameter: false,
        })
    }

    // The type or trait before the last segment of `T::make`, `Tr::load`,
    // `Self::load` or `<T as Tr>::load`.
    fn path_type(
        &mut self,
        callee: Node,
        src: &[u8],
        cx: &Context,
        projection: bool,
    ) -> Option<(Value, Option<usize>)> {
        let mut path = callee.field(b"path")?;
        if path.ty() == b"bracketed_type" {
            path = path.children().into_iter().next()?;
            if path.ty() == b"qualified_type" {
                let of = name(path.field(b"alias")?, src, cx)?;
                let mut ty = self.read(path.field(b"type")?, src, cx, 0);
                if let Ty::Same(own) = ty {
                    ty = self.ty(own).clone();
                }
                let ty = match ty {
                    Ty::Bounds {
                        param,
                        dynamic,
                        allows_unsized,
                        ..
                    } => Ty::Bounds {
                        allows_unsized,
                        traits: vec![of],
                        param,
                        dynamic,
                    },
                    Ty::Held(Holder::Pointer { .. }, ..) => {
                        let receiver = self.add(ty);
                        let named = Ty::Bounds {
                            allows_unsized: false,
                            traits: vec![of],
                            param: None,
                            dynamic: false,
                        };
                        return Some((self.declared(named), Some(receiver)));
                    }
                    // `<Foo as Tr>::load` names one implementation, which
                    // the name lookup finds.
                    _ => return None,
                };
                return Some((self.declared(ty), None));
            }
            let ty = self.read(path, src, cx, 0);
            return Some((self.declared(ty), None));
        }
        let ty = match path.ty() {
            b"identifier" | b"scoped_identifier" => {
                let path = segments(path, src)?;
                // A projected value may come from a lowercase primitive or
                // alias. Resolve the owner before interpreting its members.
                if !projection && !path.last().is_some_and(crate::unicode::capitalised) {
                    return None;
                }
                self.named(path, Vec::new(), cx)
            }
            b"generic_type" | b"generic_type_with_turbofish" | b"scoped_type_identifier" => {
                let mut ty = self.read(path, src, cx, 0);
                // `Tr::<A>::load`: the trait's arguments pick implementations.
                if let Ty::Named(name, _) = &mut ty {
                    name.arguments = trait_arguments(path, src, cx);
                }
                ty
            }
            _ => return None,
        };
        (ty != Ty::Unknown).then(|| (self.declared(ty), None))
    }

    fn callee(n: Node) -> Option<Node> {
        let f = n.field(b"function")?;
        if f.ty() == b"generic_function" {
            f.field(b"function")
        } else {
            Some(f)
        }
    }

    // Receivers and index operands have the same projections. Read one
    // layer here, leaving the base expression to the caller's type rules.
    fn projection(
        &mut self,
        n: Node,
        src: &[u8],
        cx: &Context,
        depth: u32,
    ) -> Option<(Node, Step)> {
        let subscript = |places: &mut Self, slot| {
            let index = Index::read(places, slot, src, cx, depth);
            places.save_index(index, cx)
        };
        match n.ty() {
            b"reference_expression" => {
                let mutable = n.children().iter().any(|c| c.ty() == b"mutable_specifier");
                Some((n.field(b"value")?, Step::Borrow { mutable }))
            }
            b"unary_expression" if n.all_children().first()?.ty() == b"*" => {
                Some((Index::last_child(n)?, Step::Deref))
            }
            b"try_expression" => Some((Index::last_child(n)?, Step::Unwrap)),
            b"field_expression" => Some((
                n.field(b"value")?,
                Step::Field(text(n.field(b"field")?, src)?),
            )),
            b"index_expression" => {
                let parts = n.children();
                let [base, index] = parts.as_slice() else {
                    return None;
                };
                Some((*base, Step::Index(subscript(self, *index))))
            }
            b"call_expression" => {
                let f = Self::callee(n)?;
                if f.ty() == b"scoped_identifier"
                    && f.field(b"name").and_then(|id| text(id, src)).as_deref() == Some("into_iter")
                {
                    let mut owner = f.field(b"path")?;
                    if owner.ty() == b"bracketed_type" {
                        owner = owner.children().into_iter().next()?.field(b"alias")?;
                    }
                    let i = self.standard_path(owner, "IntoIterator", src, cx)?;
                    let args = n.field(b"arguments")?.children();
                    let [arg] = args.as_slice() else {
                        return None;
                    };
                    return Some((*arg, Step::IntoIter(i)));
                }
                let base = f.field(b"value")?;
                let name = raw_text(f.field(b"field")?, src)?;
                let args = n.field(b"arguments")?.children();
                self.projected_calls.insert(name.clone());
                self.iterator_scopes.entry(cx.scope).or_default();
                let step = match (name.as_str(), args.as_slice()) {
                    ("get" | "get_mut", [slot]) => {
                        Step::Get(name, subscript(self, *slot), cx.scope)
                    }
                    _ => Step::Call(name, cx.scope),
                };
                Some((base, step))
            }
            _ => None,
        }
    }

    fn standard_path(
        &mut self,
        owner: Node,
        expected: &str,
        src: &[u8],
        cx: &Context,
    ) -> Option<usize> {
        let path = segments(owner, src)?;
        if path.last()? != expected
            || !plain_path(&path)
            || cx.around.generics.iter().any(|g| g.name == path[0])
        {
            return None;
        }
        let i = self.standard_paths.len();
        self.standard_paths.push((cx.scope, path));
        Some(i)
    }

    pub(crate) fn is_standard(&self, i: usize) -> bool {
        !self.standard_paths[i].1.is_empty()
    }

    fn save_index(&mut self, index: Index, cx: &Context) -> usize {
        let i = self.indices.len();
        self.indices
            .push((index, cx.function.as_ref().map(|f| f.start)));
        i
    }

    pub(crate) fn index(&self, i: usize) -> &Index {
        &self.indices[i].0
    }

    // Keep the type-based interpretation of an associated item until
    // all module declarations and aliases in this file are available.
    fn qualified(&mut self, n: Node, src: &[u8], cx: &Context, call: bool) -> Option<Root> {
        let value = self.path_type(n, src, cx, true).and_then(|(v, qualified)| {
            if qualified.is_some() {
                return None;
            }
            let name = n.field(b"name")?;
            step(
                v,
                if call {
                    Step::Path(raw_text(name, src)?)
                } else {
                    Step::Constant(text(name, src)?)
                },
            )
        });
        let path = segments(n, src).unwrap_or_default();
        if path.is_empty() && value.is_none() {
            return None;
        }
        let i = self.qualified.len();
        self.qualified.push(Qualified {
            scope: cx.scope,
            path,
            call,
            value,
        });
        Some(Root::Qualified(i))
    }

    // The value an expression gives, when it starts at a name, at `self`,
    // at a cast or at an associated function.
    fn value(&mut self, mut n: Node, src: &[u8], cx: &Context) -> Option<Value> {
        let mut steps = Vec::new();
        for _ in 0..4 * MAX_STEPS {
            if steps.len() > MAX_STEPS {
                return None;
            }
            if let Some((base, projection)) = self.projection(n, src, cx, 0) {
                steps.push(projection);
                n = base;
                continue;
            }
            if let Some(variant) = Index::constructor(self, n, src, cx, 0) {
                steps.reverse();
                return Some(Value {
                    root: Root::Index(variant),
                    steps,
                });
            }
            n = match n.ty() {
                b"parenthesized_expression" => Index::last_child(n)?,
                b"call_expression" => {
                    let callee = Self::callee(n)?;
                    match callee.ty() {
                        // Borrows wrap the result without changing which
                        // function the bare name resolves to.
                        b"identifier" => {
                            steps.reverse();
                            let name = text(callee, src)?;
                            let root = if only_borrows(&steps) {
                                Root::Factory(name, callee.start(), cx.scope)
                            } else {
                                Root::Index(Index::Call(name, callee.start(), cx.scope))
                            };
                            return Some(Value { root, steps });
                        }
                        b"scoped_identifier" => {
                            let root = self.qualified(callee, src, cx, true)?;
                            steps.reverse();
                            return Some(Value { root, steps });
                        }
                        _ => return None,
                    }
                }
                _ => {
                    steps.reverse();
                    let root = match n.ty() {
                        b"scoped_identifier" => self.qualified(n, src, cx, false)?,
                        b"identifier" => Root::Name(text(n, src)?, n.start(), cx.scope),
                        b"self" => Root::Type(cx.around.own?),
                        b"integer_literal" | b"range_expression" | b"binary_expression"
                        | b"unary_expression" | b"if_expression" | b"match_expression"
                        | b"block" | b"loop_expression" | b"const_block" | b"unsafe_block" => {
                            Root::Index(Index::read(self, n, src, cx, 0))
                        }
                        b"type_cast_expression" => {
                            let ty = self.read_type(n.field(b"type")?, src, cx, 0);
                            Root::Type(self.add(ty))
                        }
                        _ => return None,
                    };
                    return Some(Value { root, steps });
                }
            };
        }
        None
    }

    /// The method calls on a name or a field among the tokens of one token
    /// tree of a standard macro: `x.m(..)`, `self.x.m(..)`. A name in
    /// `inner` may be one the macro's own tokens bind.
    pub(super) fn tokens(
        &mut self,
        tokens: &[Node],
        src: &[u8],
        cx: &Context,
        inner: &HashSet<String>,
    ) {
        for i in 2..tokens.len().saturating_sub(1) {
            let method = tokens[i];
            if method.ty() != b"identifier"
                || tokens[i - 1].ty() != b"."
                || !opens(tokens[i + 1], b'(', src)
            {
                continue;
            }
            let mut steps = Vec::new();
            let mut at = i - 2;
            while at >= 2 && tokens[at - 1].ty() == b"." && steps.len() < MAX_STEPS {
                let field = tokens[at];
                match text(field, src) {
                    Some(name) if matches!(field.ty(), b"identifier" | b"integer_literal") => {
                        steps.push(Step::Field(name));
                    }
                    _ => break,
                }
                at -= 2;
            }
            if !bounded(tokens, at) {
                continue;
            }
            let root = match tokens[at].ty() {
                b"identifier" => text(tokens[at], src)
                    .filter(|n| !inner.contains(n))
                    .map(|n| Root::Name(n, tokens[at].start(), cx.scope)),
                b"self" => cx.around.own.map(Root::Type),
                _ => None,
            };
            let (Some(root), Some(name)) = (root, raw_text(method, src)) else {
                continue;
            };
            steps.reverse();
            self.sites.push(Site {
                method: method.start()..method.end(),
                name,
                call: tokens[at].start()..method.end(),
                function: cx.function.clone(),
                own: steps.is_empty() && tokens[at].ty() == b"self",
                value: Value { root, steps },
                path: false,
                qualified_self: None,
                argument: None,
                unit: None,
                parameter: false,
            });
        }
    }

    // The type a path names, with its type arguments.
    fn named(&self, path: Vec<String>, arguments: Vec<Ty>, cx: &Context) -> Ty {
        let Some(last) = path.last() else {
            return Ty::Unknown;
        };
        if path == ["Self"] {
            return cx.around.own.map_or(Ty::Unknown, Ty::Same);
        }
        if path.len() == 2 && path[0] == "Self" && arguments.is_empty() {
            return cx
                .around
                .own
                .and_then(|owner| {
                    self.associated
                        .get(&(owner, last.clone()))
                        .copied()
                        .flatten()
                })
                .map_or(Ty::Unknown, Ty::Alias);
        }
        let bounded = cx.around.generics.iter().filter(|g| g.name == path[0]);
        let mut traits: Option<Vec<Name>> = None;
        let mut allows_unsized = false;
        for g in bounded {
            allows_unsized |= g.allows_unsized;
            traits
                .get_or_insert_default()
                .extend(g.traits.iter().cloned());
        }
        if let Some(traits) = traits {
            // `T::Item` is an associated type, which nothing here follows.
            return if path.len() == 1 {
                Ty::Bounds {
                    traits,
                    param: path.into_iter().next(),
                    allows_unsized,
                    dynamic: false,
                }
            } else {
                Ty::Unknown
            };
        }
        if path[0] == "Self" {
            return Ty::Unknown;
        }
        let holder = standard_holder(last);
        if let Some(holder) = holder.filter(|_| !arguments.is_empty()) {
            return Ty::Held(holder, Some((cx.scope, path)), arguments);
        }
        let name = Name {
            name: last.clone(),
            ty: None,
            plain: plain_path(&path),
            arguments: Vec::new(),
            scope: cx.scope,
            path,
        };
        Ty::Named(name, arguments)
    }

    fn read(&self, ty: Node, src: &[u8], cx: &Context, depth: u32) -> Ty {
        let mut value = self.read_type(ty, src, cx, depth);
        while let Ty::Composite(Shape::Reference { .. }, mut items) = value {
            value = items.pop().unwrap_or(Ty::Unknown);
        }
        value
    }

    fn read_type(&self, ty: Node, src: &[u8], cx: &Context, depth: u32) -> Ty {
        if depth > TYPE_DEPTH {
            return Ty::Unknown;
        }
        let traits = |n: Node| Ty::Bounds {
            traits: bounds(n, src, cx),
            param: None,
            dynamic: true,
            allows_unsized: false,
        };
        match ty.ty() {
            b"primitive_type" => match text(ty, src) {
                Some(name) if Integer::primitive(&name).is_some() => {
                    self.named(vec![name], Vec::new(), cx)
                }
                Some(name) => Ty::Primitive(name),
                None => Ty::Unknown,
            },
            b"parenthesized_expression"
            | b"block"
            | b"integer_literal"
            | b"negative_literal"
            | b"boolean_literal"
            | b"char_literal" => literal(ty, src).map_or(Ty::Unknown, Ty::Literal),
            b"reference_type" | b"pointer_type" | b"unit_type" | b"tuple_type" | b"array_type" => {
                match composite(ty) {
                    Some(Composite::Grouped(inner)) => self.read_type(inner, src, cx, depth + 1),
                    Some(Composite::Parts(shape, items)) => Ty::Composite(
                        shape,
                        items
                            .into_iter()
                            .map(|item| self.read_type(item, src, cx, depth + 1))
                            .collect(),
                    ),
                    None => Ty::Unknown,
                }
            }
            b"identifier" => match text(ty, src) {
                Some(name) if cx.around.generics.iter().any(|g| g.name == name) => {
                    self.named(vec![name], Vec::new(), cx)
                }
                _ => Ty::Unknown,
            },
            b"dynamic_type" | b"bounded_type" => traits(ty),
            b"abstract_type" => match traits(ty) {
                Ty::Bounds { traits, .. } => Ty::Bounds {
                    traits,
                    param: None,
                    dynamic: false,
                    allows_unsized: false,
                },
                other => other,
            },
            b"type_identifier" | b"scoped_type_identifier" => {
                segments(ty, src).map_or(Ty::Unknown, |path| self.named(path, Vec::new(), cx))
            }
            b"generic_type" | b"generic_type_with_turbofish" => {
                let Some(path) = segments(ty, src) else {
                    return Ty::Unknown;
                };
                let arguments = ty
                    .field(b"type_arguments")
                    .map(Node::children)
                    .unwrap_or_default();
                let arguments = arguments
                    .into_iter()
                    .filter(type_argument)
                    .map(|a| self.read_type(a, src, cx, depth + 1))
                    .collect();
                self.named(path, arguments, cx)
            }
            _ => Ty::Unknown,
        }
    }

    // A named import binds its name even when its type is unavailable.
    // A glob needs evidence that its source exports the particular value.
    fn item_at(
        items: &HashMap<usize, HashMap<String, ValueItem>>,
        variants: &HashMap<usize, HashMap<String, Binding>>,
        scopes: &Scopes<'_>,
        scope: usize,
        from: usize,
        name: &str,
        depth: u8,
    ) -> Option<Binding> {
        scopes.steps.set(scopes.steps.get() + 1);
        if depth > super::MAX_DEPTH || scopes.steps.get() > super::MAX_STEPS {
            return Some(Binding::Other);
        }
        if let Some(item) = items.get(&scope).and_then(|values| values.get(name)) {
            return scopes
                .visible(scope, from, item.visibility.as_ref(), depth)
                .then_some(item.binding);
        }
        let block = &scopes.scopes[scope];
        let follow = |module, original: &str| {
            Self::item_at(items, variants, scopes, module, scope, original, depth + 1)
        };
        if let Some(path) = block.uses.get(name) {
            if !scopes.visible(scope, from, block.exported.get(name), depth) {
                return None;
            }
            let Some((original, parent)) = path.as_ref().and_then(|p| p.split_last()) else {
                return Some(Binding::Other);
            };
            let module = if parent.is_empty() {
                block.module
            } else if let Found::Module(m) = scopes.resolve(scope, parent, depth + 1, true) {
                m
            } else {
                return Some(Binding::Other);
            };
            if let Some(binding) = follow(module, original) {
                return Some(binding);
            }
            // Only a known type-only import leaves the value namespace
            // free. A missing, ambiguous or cyclic name hides outer values.
            if !matches!(
                scopes.member(module, original, depth + 1, true, scope),
                Some(Found::Type(_) | Found::Module(_) | Found::Alias(_))
            ) {
                return Some(Binding::Other);
            }
        }
        let mut found = None;
        if block.globs.len() > MAX_PASSED {
            return Some(Binding::Other);
        }
        for i in 0..block.globs.len() {
            let Some(source) = scopes.glob_source(scope, &[from], i, depth) else {
                continue;
            };
            let item = match source {
                Found::Module(m) if m != scope => follow(m, name),
                Found::Type(TypeRef::Here { end, .. }) => {
                    variants.get(&end).and_then(|v| v.get(name)).copied()
                }
                _ => None,
            };
            if let Some(item) = item {
                if found.replace(item).is_some_and(|old| old != item) {
                    return Some(Binding::Other);
                }
            }
        }
        if scopes.steps.get() > super::MAX_STEPS {
            return Some(Binding::Other);
        }
        found
    }

    /// Resolve every name through the file's scopes, and tie each value to
    /// the binding its name reads. Calls on anything else are dropped.
    pub(super) fn finish(&mut self, scopes: &Scopes<'_>) {
        fn resolve(ty: &mut Ty, scopes: &Scopes<'_>, aliases: &HashMap<usize, usize>) {
            match ty {
                Ty::Named(name, arguments) => {
                    let bare = name.path.len() == 1;
                    match name.binding(scopes) {
                        Found::Type(found) => name.ty = Some(found),
                        Found::Alias(end) => {
                            *ty = match aliases.get(&end) {
                                Some(&slot) if arguments.is_empty() => Ty::Alias(slot),
                                _ => Ty::Unknown,
                            };
                            return;
                        }
                        // A same-named module wins in an expression path
                        // (resolved below), but cannot supply a type.
                        Found::Module(_)
                            if bare
                                && arguments.is_empty()
                                && Integer::primitive(&name.name).is_some() =>
                        {
                            *ty = Ty::Primitive(name.name.clone());
                            return;
                        }
                        Found::Outside(super::Root::Crate(root), path)
                            if arguments.is_empty() && !(scopes.workspace)(&root) =>
                        {
                            let primitive = match path.as_slice() {
                                [] if bare => &root,
                                [module, item]
                                    if module == "primitive"
                                        && matches!(root.as_str(), "std" | "core") =>
                                {
                                    item
                                }
                                _ => return,
                            };
                            if Integer::primitive(primitive).is_some() {
                                *ty = Ty::Primitive(primitive.clone());
                            }
                            return;
                        }
                        _ => {}
                    }
                    arguments
                        .iter_mut()
                        .for_each(|a| resolve(a, scopes, aliases));
                    // A renamed standard wrapper was not recognizable until
                    // its import was resolved.
                    if let Some(TypeRef::Elsewhere {
                        name,
                        module: (super::Root::Crate(root), _),
                        exact: false,
                    }) = &name.ty
                    {
                        if STANDARD_CRATES.contains(&root.as_str()) && !(scopes.workspace)(root) {
                            if let Some(holder) =
                                standard_holder(name).filter(|_| !arguments.is_empty())
                            {
                                *ty = Ty::Held(holder, None, std::mem::take(arguments));
                            }
                        }
                    }
                }
                Ty::Composite(_, items) => items
                    .iter_mut()
                    .for_each(|item| resolve(item, scopes, aliases)),
                Ty::Bounds { traits, .. } => traits.iter_mut().for_each(|t| t.resolve(scopes)),
                Ty::Held(holder, wrapper, held) => {
                    let standard = wrapper.take().is_none_or(|(scope, path)| {
                        if !scopes.standard(scope, &path) {
                            return false;
                        }
                        // A foreign namesake need not dereference to, or
                        // iterate over, its first type argument.
                        let known = |expected: &str| match scopes.type_at(scope, &path) {
                            Some(TypeRef::Elsewhere {
                                name,
                                module: (super::Root::Crate(root), _),
                                ..
                            }) => name == expected && STANDARD_CRATES.contains(&root.as_str()),
                            None => path.len() == 1 && matches!(expected, "Vec" | "Box"),
                            _ => false,
                        };
                        match holder {
                            Holder::Many(name) => known(name),
                            Holder::Pointer { name, standard } => {
                                // Preserve ordinary method lookup through external
                                // wrappers. Only a known pointer proves *p's type.
                                *standard = known(name);
                                true
                            }
                            _ => true,
                        }
                    });
                    held.iter_mut().for_each(|a| resolve(a, scopes, aliases));
                    if !standard {
                        *ty = Ty::Unknown;
                    }
                }
                Ty::Alias(_) | Ty::Same(_) | Ty::Primitive(_) | Ty::Literal(_) | Ty::Unknown => {}
            }
        }
        for (i, module) in scopes
            .scopes
            .iter()
            .enumerate()
            .filter(|(i, s)| s.module == *i)
        {
            let aliases = module.items.iter().filter_map(|(name, item)| match item {
                Item::Alias(_, access) => Some((name, access.is_some())),
                _ => None,
            });
            let imports = module
                .uses
                .keys()
                .map(|name| (name, module.exported.contains_key(name)));
            for (name, exported) in aliases.chain(imports) {
                if Integer::primitive(name).is_some() {
                    self.integer_shadows
                        .entry(scopes.path(i))
                        .or_default()
                        .insert(name.clone(), exported);
                }
            }
        }
        let aliases = std::mem::take(&mut self.aliases);
        self.associated.clear();
        self.types
            .iter_mut()
            .for_each(|t| resolve(t, scopes, &aliases));
        for owner in self.owners.values_mut() {
            owner.resolve(scopes);
        }
        for default in self.argument_defaults.values_mut().flatten().flatten() {
            default.resolve(scopes);
        }
        for t in &mut self.traits {
            t.supers.iter_mut().for_each(|s| s.resolve(scopes));
            t.first_types
                .values_mut()
                .for_each(|ty| resolve(ty, scopes, &aliases));
        }
        for i in &mut self.impls {
            i.of.iter_mut().for_each(|t| t.resolve(scopes));
        }
        for (scope, path) in &mut self.standard_paths {
            let standard = scopes.standard(*scope, path)
                && match scopes.type_at(*scope, path) {
                    Some(TypeRef::Elsewhere {
                        name,
                        module: (super::Root::Crate(root), _),
                        ..
                    }) => path.last() == Some(&name) && STANDARD_CRATES.contains(&root.as_str()),
                    None => path.len() == 1,
                    _ => false,
                };
            if !standard {
                path.clear();
            }
        }
        self.declarations.sort_by_key(|s| s.end);
        self.returns.sort_unstable();
        let mut qualified = std::mem::take(&mut self.qualified);
        for q in &mut qualified {
            let path = std::mem::take(&mut q.path);
            let Some((name, prefix)) = path.split_last() else {
                continue;
            };
            let module = match scopes.type_binding(q.scope, prefix) {
                Found::Module(module) => module,
                // The legacy integer modules export only the two limits.
                Found::Outside(super::Root::Crate(root), tail)
                    if !q.call
                        && matches!(name.as_str(), "MIN" | "MAX")
                        && matches!(root.as_str(), "std" | "core")
                        && !(scopes.workspace)(&root)
                        && tail.len() == 1
                        && Integer::primitive(&tail[0]).is_some() =>
                {
                    q.value = Some(self.declared(Ty::Primitive(tail[0].clone())));
                    continue;
                }
                _ => continue,
            };
            // Qualified lookup never falls back to a same-named local.
            let binding = Self::item_at(
                &self.value_items,
                &self.variant_values,
                scopes,
                module,
                q.scope,
                name,
                0,
            );
            let root = match (q.call, binding) {
                (true, Some(Binding::Function(end))) => self.returned(end).map(Root::Returned),
                (false, Some(Binding::Declared(ty))) => Some(Root::Type(ty)),
                _ => None,
            };
            q.value = root.map(|root| Value {
                root,
                steps: Vec::new(),
            });
        }
        self.qualified = qualified;
        self.locals.sort_by_key(|l| l.span.start);
        self.nested
            .retain(|_, n| n.items.iter().any(|(_, function)| function.is_some()));
        for l in &self.locals {
            if let Some(nested) = self.nested.get_mut(&l.name) {
                nested.hidden.push(l.span.clone());
                nested.bound.insert(l.at);
            }
        }
        self.bare_sites.retain(|_, sites| {
            sites.retain(|(name, _, _)| self.nested.contains_key(name));
            !sites.is_empty()
        });
        for nested in self.nested.values_mut() {
            nested.functions = nested.items.iter().filter_map(|i| i.1).collect();
            nested.items.sort_by_key(|(block, _)| block.start);
            nested.hidden.sort_by_key(|r| r.start);
        }
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, l) in self.locals.iter().enumerate() {
            by_name.entry(&l.name).or_default().push(i);
        }
        let local = |name: &str, at: usize, function: Option<usize>| {
            let all = by_name.get(name)?;
            let end = all.partition_point(|&i| self.locals[i].span.start <= at);
            all[..end]
                .iter()
                .rev()
                .take(MAX_PASSED)
                .copied()
                .find(|&i| {
                    let l = &self.locals[i];
                    l.span.contains(&at) && l.function == function
                })
        };
        let find = |name: &str, at: usize, scope: usize, function: Option<usize>| {
            let local = local(name, at, function);
            let mut at = scope;
            for _ in 0..MAX_PASSED {
                if let Some(i) = local.filter(|&i| self.locals[i].scope == at) {
                    return Some(Binding::Local(i));
                }
                scopes.steps.set(0);
                if let Some(item) = Self::item_at(
                    &self.value_items,
                    &self.variant_values,
                    scopes,
                    at,
                    at,
                    name,
                    0,
                ) {
                    return Some(item);
                }
                let block = &scopes.scopes[at];
                // An unresolved glob can hide a prelude variant.
                if matches!(name, "None" | "Some" | "Ok" | "Err") && !block.globs.is_empty() {
                    return Some(Binding::Other);
                }
                if at == block.module {
                    return None;
                }
                at = block.parent?;
            }
            Some(Binding::Other)
        };
        if !self.iterator_scopes.is_empty() {
            let traits = self
                .traits
                .iter()
                .filter(|t| {
                    t.methods
                        .iter()
                        .any(|(name, _, _)| self.projected_calls.contains(name))
                })
                .map(|t| (t.end, t))
                .collect();
            for (&scope, visible) in &mut self.iterator_scopes {
                visible.collect(scopes, scope, &traits);
            }
        }
        let mut indices = std::mem::take(&mut self.indices);
        for (index, function) in &mut indices {
            let mut budget = 4 * MAX_STEPS;
            *index = index.resolve(
                self,
                &|name, at, scope| find(name, at, scope, *function),
                &mut budget,
            );
        }
        self.indices = indices;
        let mut sites = std::mem::take(&mut self.sites);
        let tie = |value: &Value, function: Option<usize>| match &value.root {
            Root::Name(name, at, scope) => match find(name, *at, *scope, function)? {
                Binding::Local(i) if self.locals[i].value.is_some() => Some(Root::Local(i)),
                Binding::Declared(ty) => Some(Root::Type(ty)),
                _ => None,
            },
            Root::Factory(name, at, scope) => {
                if local(name, *at, function).is_some()
                    || !matches!(self.bare(name, *at), Bare::Outside)
                {
                    return None;
                }
                let mut scope = *scope;
                let module = scopes.scopes[scope].module;
                while scope != module {
                    let block = &scopes.scopes[scope];
                    if block.uses.contains_key(name) || !block.globs.is_empty() {
                        return None;
                    }
                    scope = block.parent?;
                }
                let end = (*self.factories.get(&(module, name.clone()))?)?;
                self.returned(end).map(Root::Returned)
            }
            Root::Index(index @ (Index::Block(_) | Index::Results(_))) => {
                let mut budget = 4 * MAX_STEPS;
                Some(Root::Index(index.resolve(
                    self,
                    &|name, at, scope| find(name, at, scope, function),
                    &mut budget,
                )))
            }
            root => Some(root.clone()),
        };
        let roots: Vec<_> = self
            .locals
            .iter()
            .map(|l| l.value.as_ref().and_then(|v| tie(v, l.function)))
            .collect();
        sites.retain_mut(|s| {
            let function = s.function.as_ref().map(|f| f.start);
            s.argument = s.argument.take().and_then(|mut v| {
                v.root = match &v.root {
                    Root::Name(name, at, _) if local(name, *at, function).is_none() => {
                        Root::Type(s.unit?)
                    }
                    _ => tie(&v, function)?,
                };
                Some(v)
            });
            let Some(root) = tie(&s.value, function) else {
                return false;
            };
            if let Root::Local(i) = root {
                s.parameter = self.locals[i].parameter;
            }
            s.value.root = root;
            true
        });
        self.tails = HashMap::new();
        for (l, root) in self.locals.iter_mut().zip(roots) {
            l.value = l.value.take().and_then(|mut v| {
                v.root = root?;
                Some(v)
            });
        }
        sites.sort_by_key(|s| s.method.start);
        self.sites = sites;
    }
}

fn standard_holder(name: &str) -> Option<Holder> {
    match name {
        "Box" => Some(Holder::Pointer {
            name: "Box",
            standard: true,
        }),
        "Rc" => Some(Holder::Pointer {
            name: "Rc",
            standard: true,
        }),
        "Arc" => Some(Holder::Pointer {
            name: "Arc",
            standard: true,
        }),
        "Pin" => Some(Holder::Pointer {
            name: "Pin",
            standard: true,
        }),
        "Vec" => Some(Holder::Many("Vec")),
        "VecDeque" => Some(Holder::Many("VecDeque")),
        "HashSet" => Some(Holder::Many("HashSet")),
        "BTreeSet" => Some(Holder::Many("BTreeSet")),
        "BinaryHeap" => Some(Holder::Many("BinaryHeap")),
        "LinkedList" => Some(Holder::Many("LinkedList")),
        "Option" => Some(Holder::Maybe("Option")),
        "Result" => Some(Holder::Maybe("Result")),
        "Mutex" => Some(Holder::Lock("Mutex")),
        "RwLock" => Some(Holder::Lock("RwLock")),
        "RefCell" => Some(Holder::Cell),
        _ => None,
    }
}

impl Argument {
    fn resolve(&mut self, scopes: &Scopes<'_>) {
        match self {
            Self::Named(name) => name.resolve(scopes),
            Self::Composite(_, items) => items.iter_mut().flatten().for_each(|a| a.resolve(scopes)),
            _ => {}
        }
    }
}

impl Name {
    fn resolve(&mut self, scopes: &Scopes<'_>) {
        if let Found::Type(ty) = self.binding(scopes) {
            self.ty = Some(ty);
        }
    }

    fn binding(&mut self, scopes: &Scopes<'_>) -> Found {
        for argument in self.arguments.iter_mut().flatten() {
            argument.resolve(scopes);
        }
        let path = std::mem::take(&mut self.path);
        let binding = scopes.type_binding(self.scope, &path);
        // A speculative glob candidate for the crate name must not hide
        // a fully qualified primitive. Keep any explicit local binding.
        if matches!(binding, Found::Unknown)
            && matches!(path.as_slice(), [root, module, ty] if matches!(root.as_str(), "std" | "core")
                && module == "primitive" && Integer::primitive(ty).is_some())
            && scopes.steps.get() <= super::MAX_STEPS
        {
            return scopes.resolve(self.scope, &path, 0, false);
        }
        binding
    }
}

fn plain_path(path: &[String]) -> bool {
    path.len() == 1
        || path
            .iter()
            .find(|s| *s != "::")
            .is_some_and(|s| STANDARD_CRATES.contains(&s.as_str()))
}

fn step(mut value: Value, step: Step) -> Option<Value> {
    value.steps.push(step);
    (value.steps.len() <= MAX_STEPS).then_some(value)
}

// Record only plain trait parameters. Associated types or a projection
// do not identify a specialization from the argument alone.
fn method_inputs(n: Node, src: &[u8], cx: &Context) -> HashMap<String, usize> {
    let body = n.field(b"body").map(Node::children).unwrap_or_default();
    body.into_iter()
        .filter_map(|method| {
            let mut params = method
                .field(b"parameters")?
                .children()
                .into_iter()
                .filter(|p| matches!(p.ty(), b"parameter" | b"self_parameter"));
            if params.next()?.ty() != b"self_parameter" {
                return None;
            }
            let ty = params.next()?.field(b"type")?;
            if ty.ty() != b"type_identifier" {
                return None;
            }
            let name = text(ty, src)?;
            let i = cx.around.generics.iter().position(|p| p.name == name)?;
            Some((raw_text(method.field(b"name")?, src)?, i))
        })
        .collect()
}

// The function items a trait or `impl` declares directly.
fn members(n: Node, src: &[u8]) -> Vec<Member> {
    let body = n.field(b"body").map(Node::children).unwrap_or_default();
    body.into_iter()
        .filter(|c| matches!(c.ty(), b"function_item" | b"function_signature_item"))
        .filter_map(|c| {
            let first = c.field(b"parameters")?.children().into_iter().find(|p| {
                !matches!(
                    p.ty(),
                    b"attribute_item" | b"line_comment" | b"block_comment"
                )
            });
            Some((
                raw_text(c.field(b"name")?, src)?,
                c.end(),
                takes(first, src),
            ))
        })
        .collect()
}

// Read typed receivers and associated functions such as fn set(this: *const Self)
// through the same scopes and standard wrapper aliases as their callers.
fn first_types(places: &Places, n: Node, src: &[u8], cx: &Context) -> HashMap<String, Ty> {
    n.field(b"body")
        .map(Node::children)
        .unwrap_or_default()
        .into_iter()
        .filter(|c| matches!(c.ty(), b"function_item" | b"function_signature_item"))
        .filter_map(|method| {
            let first = method
                .field(b"parameters")?
                .children()
                .into_iter()
                .find(|p| matches!(p.ty(), b"parameter" | b"self_parameter"))?;
            let ty = first.field(b"type")?;
            let ty = if ty.ty() == b"pointer_type" {
                ty.field(b"type")?
            } else {
                ty
            };
            Some((
                raw_text(method.field(b"name")?, src)?,
                places.read_type(ty, src, cx, 0),
            ))
        })
        .collect()
}

// A parameter group in macro input has no self_parameter node. Require
// a self token in the first parameter, before its type, never in a nested
// group, a type path or a later argument.
fn macro_receiver(params: Node) -> Option<Takes> {
    let mut borrowed = false;
    let mut mutable = false;
    let mut tokens = inside(params)
        .into_iter()
        .filter(|n| !matches!(n.ty(), b"line_comment" | b"block_comment"));
    while let Some(token) = tokens.next() {
        match token.ty() {
            b"&" => borrowed = true,
            b"mut" | b"mutable_specifier" => mutable = true,
            b"'" if borrowed && tokens.next()?.ty() == b"identifier" => (),
            b"lifetime" | b"#" | b"token_tree" => (),
            b"self" => {
                return match tokens.next().map(|t| t.ty()) {
                    Some(b":") => Some(Takes::Pointer),
                    None | Some(b",") => Some(if !borrowed {
                        Takes::Value
                    } else if mutable {
                        Takes::Mut
                    } else {
                        Takes::Shared
                    }),
                    _ => None,
                }
            }
            _ => return None,
        }
    }
    None
}

fn takes(first: Option<Node>, src: &[u8]) -> Takes {
    let Some(first) = first.filter(|p| p.ty() == b"self_parameter") else {
        let Some(ty) = first
            .filter(|p| p.field(b"pattern").is_some_and(|pat| pat.ty() == b"self"))
            .and_then(|p| p.field(b"type"))
        else {
            return Takes::None;
        };
        let is_self =
            |t: Node| t.ty() == b"type_identifier" && text(t, src).as_deref() == Some("Self");
        return if is_self(ty) {
            Takes::Value
        } else if ty.ty() == b"reference_type" && ty.field(b"type").is_some_and(is_self) {
            if ty.children().iter().any(|c| c.ty() == b"mutable_specifier") {
                Takes::Mut
            } else {
                Takes::Shared
            }
        } else {
            Takes::Pointer
        };
    };
    let parts = first.all_children();
    let has = |ty: &[u8]| parts.iter().any(|c| c.ty() == ty);
    match (has(b"&"), has(b"mutable_specifier")) {
        (true, true) => Takes::Mut,
        (true, false) => Takes::Shared,
        (false, _) => Takes::Value,
    }
}

// The names a `use` declaration brings in, other than through `*`.
fn imported(n: Node, src: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut stack: Vec<Node> = n.field(b"argument").into_iter().collect();
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"identifier" => names.extend(text(n, src)),
            b"scoped_identifier" => stack.extend(n.field(b"name")),
            b"use_as_clause" => stack.extend(n.field(b"alias")),
            b"scoped_use_list" => stack.extend(n.field(b"list")),
            b"use_list" => stack.extend(n.children()),
            _ => {}
        }
    }
    names
}

// Normalize only literal nodes. The const parameter fixes the integer
// type, so radix, separators and an explicit suffix do not affect identity.
fn literal(n: Node, src: &[u8]) -> Option<String> {
    let mut n = n;
    while matches!(n.ty(), b"block" | b"parenthesized_expression") {
        let mut items = n
            .children()
            .into_iter()
            .filter(|c| !matches!(c.ty(), b"line_comment" | b"block_comment"));
        let value = items.next()?;
        if items.next().is_some() {
            return None;
        }
        n = value;
    }
    let token = text(n, src)?;
    match n.ty() {
        b"boolean_literal" => Some(token),
        b"integer_literal" | b"negative_literal" => {
            let digits = token.strip_prefix('-').unwrap_or(&token);
            let (radix, digits) = match digits.as_bytes() {
                [b'0', b'x', ..] => (16, &digits[2..]),
                [b'0', b'b', ..] => (2, &digits[2..]),
                [b'0', b'o', ..] => (8, &digits[2..]),
                _ => (10, digits),
            };
            let digits = digits.split(['i', 'u']).next()?.replace('_', "");
            let value = u128::from_str_radix(&digits, radix).ok()?;
            let sign = if token.starts_with('-') && value != 0 {
                "-"
            } else {
                ""
            };
            Some(format!("{sign}{value}"))
        }
        b"char_literal" => {
            let quoted = token.strip_prefix('b').unwrap_or(&token);
            let body = quoted.strip_prefix('\'')?.strip_suffix('\'')?;
            let value = match body {
                "\\n" => '\n',
                "\\r" => '\r',
                "\\t" => '\t',
                "\\0" => '\0',
                "\\'" => '\'',
                "\\\"" => '"',
                "\\\\" => '\\',
                _ if body.starts_with("\\x") => {
                    char::from(u8::from_str_radix(&body[2..], 16).ok()?)
                }
                _ if body.starts_with("\\u{") => {
                    let hex = body[3..].strip_suffix('}')?.replace('_', "");
                    char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?
                }
                _ => {
                    let mut chars = body.chars();
                    let c = chars.next()?;
                    if chars.next().is_some() {
                        return None;
                    }
                    c
                }
            };
            if token.starts_with('b') {
                Some((value as u32).to_string())
            } else {
                Some(format!("{value:?}"))
            }
        }
        _ => None,
    }
}

enum Composite {
    Grouped(Node),
    Parts(Shape, Vec<Node>),
}

// Both receiver and trait arguments use the same slots. An unreadable
// length still occupies its slot and cannot turn an array into a slice.
fn composite(n: Node) -> Option<Composite> {
    let (shape, items) = match n.ty() {
        b"array_type" => {
            let element = n.field(b"element")?;
            match n.field(b"length") {
                Some(length) => (Shape::Array, vec![element, length]),
                None if n.all_children().iter().any(|c| c.ty() == b";") => return None,
                None => (Shape::Slice, vec![element]),
            }
        }
        b"reference_type" | b"pointer_type" => {
            let mutable = n.children().iter().any(|c| c.ty() == b"mutable_specifier");
            let shape = if n.ty() == b"reference_type" {
                Shape::Reference { mutable }
            } else {
                Shape::Pointer { mutable }
            };
            (shape, vec![n.field(b"type")?])
        }
        b"unit_type" | b"tuple_type" => {
            let items: Vec<_> = n
                .children()
                .into_iter()
                .filter(|c| !matches!(c.ty(), b"line_comment" | b"block_comment"))
                .collect();
            // Only a comma directly inside these parentheses makes a singleton tuple.
            if let [one] = items.as_slice() {
                if !n.all_children().iter().any(|c| c.ty() == b",") {
                    return Some(Composite::Grouped(*one));
                }
            }
            (Shape::Tuple, items)
        }
        _ => return None,
    };
    Some(Composite::Parts(shape, items))
}

fn type_argument(a: &Node) -> bool {
    !matches!(
        a.ty(),
        b"lifetime" | b"type_binding" | b"line_comment" | b"block_comment"
    )
}

// The type arguments written after a trait's name.
fn trait_arguments(n: Node, src: &[u8], cx: &Context) -> Vec<Option<Argument>> {
    let arguments = n
        .field(b"type_arguments")
        .map(Node::children)
        .unwrap_or_default();
    arguments
        .into_iter()
        .filter(type_argument)
        .map(|a| trait_argument(a, src, cx, 0))
        .collect()
}

fn trait_argument(a: Node, src: &[u8], cx: &Context, depth: u32) -> Option<Argument> {
    if depth > TYPE_DEPTH {
        return None;
    }
    let plain = |path: Vec<String>| {
        Some(Name {
            name: path.last()?.clone(),
            ty: None,
            plain: plain_path(&path),
            arguments: Vec::new(),
            scope: cx.scope,
            path,
        })
    };
    match a.ty() {
        b"reference_type" | b"pointer_type" | b"unit_type" | b"tuple_type" | b"array_type" => {
            match composite(a)? {
                Composite::Grouped(inner) => trait_argument(inner, src, cx, depth + 1),
                Composite::Parts(shape, items) => Some(Argument::Composite(
                    shape,
                    items
                        .into_iter()
                        .map(|item| trait_argument(item, src, cx, depth + 1))
                        .collect(),
                )),
            }
        }
        b"generic_type" => {
            let base = a.field(b"type")?;
            let args = a.field(b"type_arguments")?.children();
            let parts = std::iter::once(base)
                .chain(args.into_iter().filter(type_argument))
                .map(|part| trait_argument(part, src, cx, depth + 1))
                .collect();
            Some(Argument::Composite(Shape::Application, parts))
        }
        b"identifier" => {
            let ident = text(a, src)?;
            cx.around
                .generics
                .iter()
                .position(|g| g.name == ident)
                .map(|i| Argument::Parameter(i, ident))
        }
        b"primitive_type" => text(a, src).map(Argument::Primitive),
        b"parenthesized_expression"
        | b"block"
        | b"integer_literal"
        | b"negative_literal"
        | b"boolean_literal"
        | b"char_literal" => literal(a, src).map(Argument::Literal),
        b"type_identifier" | b"scoped_type_identifier" => {
            let path = segments(a, src)?;
            if path[0] == "_" {
                Some(Argument::Inferred)
            } else if path[0] == "Self" {
                if path.len() != 1 {
                    return None;
                }
                match cx.around.argument_scope {
                    ArgumentScope::Receiver => Some(Argument::SelfType),
                    ArgumentScope::Owner(end) => Some(Argument::Owner(end)),
                    ArgumentScope::Unknown => None,
                }
            } else if let Some(i) = cx.around.generics.iter().position(|g| g.name == path[0]) {
                (path.len() == 1).then(|| Argument::Parameter(i, path[0].clone()))
            } else {
                plain(path).map(Argument::Named)
            }
        }
        _ => None,
    }
}

// The trait a bound names, unless a type parameter is written there.
fn name(n: Node, src: &[u8], cx: &Context) -> Option<Name> {
    let path = segments(n, src)?;
    Some(Name {
        name: path.last()?.clone(),
        ty: None,
        plain: plain_path(&path),
        arguments: trait_arguments(n, src, cx),
        scope: cx.scope,
        path,
    })
}

/// The names the tokens of a macro bind themselves, anywhere in them: a
/// closure's parameters, the patterns of `let`, `for`, a match arm and the
/// one `matches!` takes, and a function's parameters.
pub(super) fn bound_names(tokens: Vec<Node>, matches: bool, src: &[u8]) -> HashSet<String> {
    let mut patterns: Vec<Node> = Vec::new();
    let mut stack = vec![(tokens, matches)];
    while let Some((tokens, matches)) = stack.pop() {
        let ty = |i: usize| tokens.get(i).map_or(&b""[..], |t| t.ty());
        // The tokens from `from` up to the first `end`.
        let until = |from: usize, end: &[&[u8]]| {
            let rest = tokens.get(from..).unwrap_or_default();
            let len = rest.iter().take_while(|t| !end.contains(&t.ty())).count();
            from..from + len
        };
        if matches {
            let comma = until(0, &[b","]).end;
            patterns.extend(&tokens[until((comma + 1).min(tokens.len()), &[b"if"])]);
        }
        let mut i = 0;
        // The end of the arm or pattern before the next `=>`.
        let mut arm = 0;
        while i < tokens.len() {
            match ty(i) {
                b"|" => {
                    let keyword = || {
                        text(tokens[i - 1], src).is_some_and(|t| {
                            matches!(t.as_str(), "else" | "in" | "move" | "return")
                        })
                    };
                    let operand = i > 0
                        && !keyword()
                        && (matches!(ty(i - 1), b"identifier" | b"self" | b"token_tree")
                            || ty(i - 1).ends_with(b"_literal"));
                    if !operand {
                        let bound = until(i + 1, &[b"|", b"=>"]);
                        i = bound.end;
                        patterns.extend(&tokens[bound]);
                    }
                }
                b"let" => patterns.extend(&tokens[until(i + 1, &[b"=", b";"])]),
                b"for" => patterns.extend(&tokens[until(i + 1, &[b"in"])]),
                b"fn" => patterns.extend(tokens.get(i + 1..i + 6).unwrap_or(&tokens[i..])),
                b"," => arm = i + 1,
                b"=>" => {
                    // `select!` puts `pattern = future` there.
                    let guard = until(arm, &[b"if", b"=", b"=>"]);
                    patterns.extend(&tokens[guard.start..guard.end.min(i)]);
                    arm = i + 1;
                }
                b"token_tree" => {
                    if i > 0 && ty(i - 1) == b"=>" {
                        arm = i + 1;
                    }
                    let matches = i > 1
                        && ty(i - 1) == b"!"
                        && text(tokens[i - 2], src).is_some_and(|n| n == "matches");
                    stack.push((inside(tokens[i]), matches));
                }
                _ => {}
            }
            i += 1;
        }
    }
    let mut names = HashSet::new();
    while let Some(n) = patterns.pop() {
        if n.ty() == b"identifier" {
            names.extend(text(n, src));
        }
        patterns.extend(n.children());
    }
    names
}

// The traits of `A + B`, of `dyn A + B` or of a bound list. `?Sized` and
// lifetimes ask for nothing.
fn bounds(n: Node, src: &[u8], cx: &Context) -> Vec<Name> {
    let mut found = Vec::new();
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"tuple_type" => {
                if let Some(Composite::Grouped(inner)) = composite(n) {
                    stack.push(inner);
                }
            }
            b"trait_bounds" | b"bounded_type" => {
                stack.extend(n.children().into_iter().rev());
            }
            b"dynamic_type" | b"abstract_type" => stack.extend(n.field(b"trait")),
            b"higher_ranked_trait_bound" => stack.extend(n.field(b"type")),
            // `Fn(A) -> B`.
            b"function_type" => {
                if let Some(of) = n.field(b"trait").and_then(|t| name(t, src, cx)) {
                    found.push(of);
                }
            }
            b"type_identifier" | b"scoped_type_identifier" | b"generic_type" => {
                found.extend(name(n, src, cx));
            }
            _ => {}
        }
    }
    found
}

fn generic(name: String, list: Option<Node>, src: &[u8], cx: &Context) -> Generic {
    // In T: Merge<T>, the explicit argument is the bounded receiver,
    // just like the implicit argument of Merge<Rhs = Self>.
    fn bind_receiver(arg: &mut Argument, receiver: &str) {
        match arg {
            Argument::Parameter(_, name) if name == receiver => *arg = Argument::SelfType,
            Argument::Composite(_, parts) => {
                for part in parts.iter_mut().flatten() {
                    bind_receiver(part, receiver);
                }
            }
            _ => {}
        }
    }
    let mut traits = list.map(|b| bounds(b, src, cx)).unwrap_or_default();
    for bound in &mut traits {
        for arg in bound.arguments.iter_mut().flatten() {
            bind_receiver(arg, &name);
        }
    }
    let allows_unsized = list.is_some_and(|b| {
        b.children().into_iter().any(|bound| {
            bound.ty() == b"removed_trait_bound"
                && bound.children().into_iter().any(|ty| {
                    segments(ty, src).is_some_and(|path| {
                        plain_path(&path) && path.last().is_some_and(|n| n == "Sized")
                    })
                })
        })
    });
    Generic {
        name,
        constant: None,
        traits,
        allows_unsized,
    }
}

// The bounds a declaration's `where` clause puts on plain names.
fn where_bounds(n: Node, src: &[u8], cx: &Context) -> Vec<Generic> {
    n.children()
        .into_iter()
        .filter(|c| c.ty() == b"where_clause")
        .flat_map(Node::children)
        .filter(|p| p.ty() == b"where_predicate")
        .filter_map(|p| {
            let left = p
                .field(b"left")
                .filter(|l| l.ty() == b"type_identifier")
                .and_then(|l| text(l, src))?;
            Some(generic(left, p.field(b"bounds"), src, cx))
        })
        .collect()
}

fn generic_name(p: Node) -> Option<Node> {
    match p.ty() {
        b"const_parameter" => p.field(b"name"),
        _ => parameter_name(p),
    }
}

// Report declaration slots before adding where predicates, which can
// mention a parameter repeatedly without introducing a new position.
fn read_generics(
    places: &mut Places,
    n: Node,
    src: &[u8],
    cx: &Context,
    outer: &[Generic],
    mut slot: impl FnMut(&str, Node),
) -> Vec<Generic> {
    let mut all = outer.to_vec();
    let own = n
        .field(b"type_parameters")
        .map(Node::children)
        .unwrap_or_default();
    // All slots are in scope in every bound, even when the bound
    // precedes the parameter it mentions.
    let mut inner = cx.clone();
    let mut declared = Vec::new();
    for p in own {
        let Some(name) = generic_name(p).and_then(|n| text(n, src)) else {
            continue;
        };
        slot(&name, p);
        let bounded = if p.ty() == b"optional_type_parameter" {
            p.field(b"name").unwrap_or(p)
        } else {
            p
        };
        declared.push(bounded.field(b"bounds"));
        let mut slot = generic(name, None, src, cx);
        if p.ty() == b"const_parameter" {
            let ty = p
                .field(b"type")
                .map_or(Ty::Unknown, |t| places.read_type(t, src, cx, 0));
            slot.constant = Some((
                p.field(b"name").map_or(p.start(), Node::start),
                places.add(ty),
            ));
        }
        all.push(slot);
    }
    inner.around.generics = all.clone().into();
    for (g, list) in all[outer.len()..].iter_mut().zip(declared) {
        if list.is_some() {
            *g = generic(g.name.clone(), list, src, &inner);
        }
    }
    for bound in where_bounds(n, src, &inner) {
        if all.iter().any(|g| g.name == bound.name) {
            all.push(bound);
        }
    }
    all
}
