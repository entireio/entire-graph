// Go HTTP route resolver for one package.
// Uses an arena-backed `Binding` / `Origin` model and a single lexical
// statement walker so scoping, shadowing, placement, StripPrefix suppression,
// and closure rewrite checks share one source of truth.
use super::*;

#[path = "mounts.rs"]
mod mounts;
#[path = "route_package.rs"]
mod package;
pub(super) use package::resolve_packages;
use package::{fail, Source};
pub(crate) use package::{go_package_key, project_go_package};

/// Cached declarations have no retained tree. Route analysis already needs
/// the original package sources. Reuse that read only for a clean Go tree.
/// All grammar retries and parse diagnostics stay with the ordinary fallback.
pub(crate) fn cached_go_tree(file: &File) -> Option<Tree> {
    std::str::from_utf8(&file.content).ok()?;
    let tree = Parser::new(unsafe { tree_sitter_go() }).parse(&file.content)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    (!root.has_error()).then_some(tree)
}

const CALL_REASON: &str = "Go route registration binds handler function";
fn call_edge(
    from_id: &str,
    to: &Symbol,
    reg_file: &str,
    reg_line: usize,
    reg_end_line: usize,
    handler_expr: &str,
) -> Relation {
    let same = reg_file == to.file_path;
    Relation {
        from_id: from_id.to_owned(),
        to_id: to.id.clone(),
        kind: "CALLS".into(),
        confidence: 0.86,
        reason: CALL_REASON.into(),
        relation_scope: if same { "file" } else { "module" }.into(),
        resolution: if same { "exact" } else { "package" }.into(),
        target_kind: "symbol".into(),
        evidence: vec![Evidence::new(
            "go_route_handler_call",
            reg_file,
            reg_line,
            reg_end_line,
            handler_expr,
        )],
        ..Default::default()
    }
}

struct HandlerIndex<'a> {
    targets: HashMap<FnKey<'a>, Option<&'a Symbol>>,
    method_counts: HashMap<&'a str, usize>,
}

impl<'a> HandlerIndex<'a> {
    fn caller(&self, file: &'a File, candidate: &Candidate) -> Option<&'a Symbol> {
        // Line ranges alone cannot distinguish declarations on one line.
        // Use the declaration we walked, then the site to disambiguate
        // repeated init functions and package variable initializers.
        let key = candidate.owner?;
        let contains = |s: &Symbol| s.start_line <= candidate.line && s.end_line >= candidate.line;
        if let Some(Some(symbol)) = self.targets.get(&key) {
            if contains(symbol) && (symbol.file_path.is_empty() || symbol.file_path == file.path) {
                return Some(symbol);
            }
        }
        let mut possible = file.symbols.iter().filter(|s| {
            matches!(s.kind.as_str(), "function" | "method" | "variable")
                && s.name == key.1
                && contains(s)
        });
        let first = possible.next()?;
        possible.next().is_none().then_some(first)
    }
}

fn package_handlers<'a>(files: &[Source<'a>]) -> HandlerIndex<'a> {
    let mut targets = HashMap::new();
    let mut method_counts = HashMap::new();
    for symbol in files.iter().flat_map(|f| &f.file.symbols) {
        if matches!(symbol.kind.as_str(), "method" | "function" | "variable") {
            if symbol.kind == "method" {
                *method_counts.entry(symbol.name.as_str()).or_insert(0usize) += 1;
            }
            let key = symbol
                .qualified_name
                .rsplit_once('.')
                .unwrap_or(("", &symbol.name));
            targets
                .entry(key)
                .and_modify(|found| *found = None)
                .or_insert(Some(symbol));
        }
    }

    HandlerIndex {
        targets,
        method_counts,
    }
}

type BindingId = usize;
type OriginId = usize;
type FnKey<'a> = (&'a str, &'a str); // (receiver type name or "", function/method name)

const MAX_PREFIX_BYTES: usize = 2048;
const MAX_MOUNT_DEPTH: usize = 16;
const MAX_GROUP_CHAIN: usize = 128;
/// The innermost binding is available in constant time. Leaving a scope
/// restores the previous value, including a shadowed declaration.
#[derive(Default)]
struct ScopedNames<'a, T = ()> {
    scopes: Vec<Vec<(&'a str, Option<T>)>>,
    current: HashMap<&'a str, T>,
}

impl<'a, T: Default> ScopedNames<'a, T> {
    /// One open scope, as a walk that starts inside a function.
    fn with_scope() -> Self {
        let mut s = Self::default();
        s.push();
        s
    }
    fn push(&mut self) {
        self.scopes.push(Vec::new());
    }
    fn pop(&mut self) {
        for (name, previous) in self.scopes.pop().unwrap_or_default().into_iter().rev() {
            if let Some(value) = previous {
                self.current.insert(name, value);
            } else {
                self.current.remove(name);
            }
        }
    }
    fn bind(&mut self, name: &'a str) {
        self.insert(name, T::default());
    }
    fn insert(&mut self, name: &'a str, value: T) {
        if let Some(top) = self.scopes.last_mut() {
            top.push((name, self.current.insert(name, value)));
        }
    }
    fn contains(&self, name: &str) -> bool {
        self.current.contains_key(name)
    }
}

/// Go's predeclared identifiers.
fn is_go_builtin(name: &str) -> bool {
    matches!(
        name,
        "nil"
            | "true"
            | "false"
            | "iota"
            | "_"
            | "append"
            | "cap"
            | "clear"
            | "close"
            | "complex"
            | "copy"
            | "delete"
            | "imag"
            | "len"
            | "make"
            | "max"
            | "min"
            | "new"
            | "panic"
            | "print"
            | "println"
            | "real"
            | "recover"
            | "any"
            | "bool"
            | "byte"
            | "comparable"
            | "complex64"
            | "complex128"
            | "error"
            | "float32"
            | "float64"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "rune"
            | "string"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
    )
}

/// Nesting limit of the strip analysis, as for string evaluation.
const MAX_STRIP_DEPTH: usize = 32;
/// Function and literal nesting the field pre-pass follows; deeper input
/// stops with the budget failure.
const MAX_FN_NESTING: usize = 10_000;

const DEFAULT_FRAMEWORKS: &[&str] = &[
    "http",
    "httptest",
    "echo",
    "gin",
    "fiber",
    "chi",
    "mux",
    "httprouter",
];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum BindingKind {
    /// Unclassified local parameter type (e.g. `func reg(r *Router)`): root heuristic.
    Untracked,
    /// Statically known prefix (possibly empty) attached to an optional router `Origin`.
    Known,
    /// Non-router, shadowed unknown, or dynamically derived binding.
    #[default]
    Unknown,
}

/// A registration can have a known path without a known handler symbol.
#[derive(Clone, Copy, Default)]
enum Handler<'a> {
    #[default]
    Unknown,
    Invalid,
    Inline,
    Named(&'a str, FnKey<'a>),
    Captured(usize),
}

/// A closure reads a variable at invocation. A later write to that binding
/// invalidates the target, but leaves the registration itself intact.
struct HandlerCapture<'a> {
    binding: BindingId,
    state: Option<usize>,
    target: Handler<'a>,
}

/// Pointer aliases share storage. A value copy gets its own slots holding
/// the same router pointers until a field is replaced.
#[derive(Clone, Copy, Default)]
enum Holder {
    #[default]
    Value,
    Pointer,
    Alias(BindingId),
}

// None denotes the receiver. Keep the entry values even when the body
// replaces a field before a caller is visited.
type HolderSlot<'a> = (FnKey<'a>, Option<usize>);
type FieldValues<'a> = Vec<(&'a str, OriginId)>;
type HolderUpdates<'a> = HashMap<(BindingId, &'a str), OriginId>;
// Reserve the work item, visited key and links before expanding either
// side of a many-to-many field projection.
const WORK_PER_FIELD_LINK: usize = 64;

// Pointer parameters may name one storage slot at a call. Keep the
// versions in walk order so a read only sees writes that preceded it.
#[derive(Default)]
struct FieldAccess {
    writes: Vec<OriginId>,
    reads: Vec<(OriginId, OriginId)>,
}

struct FieldExit {
    site: usize,
    input: OriginId,
    written: Option<OriginId>,
    access: FieldAccess,
}

struct HolderParam<'a> {
    ty: &'a str,
    fields: FieldValues<'a>,
    called: bool,
    by_pointer: bool,
    pointer: Option<BindingId>,
    callers: Vec<HolderCall>,
}

struct HolderCall {
    owner: BindingId,
    site: usize,
    // Outgoing origins in the same order as HolderParam.fields.
    outputs: Vec<OriginId>,
}

/// A method value binds its receiver when read. A method expression
/// takes it from the eventual call, even after the function is copied.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Receiver {
    Free,
    Package,
    Bound,
    Explicit,
    Saved(BindingId),
}

enum RouterStep {
    Group(Node),
    With(Vec<Node>),
}

enum Operand {
    Expr(Node),
    Saved(BindingId),
}

#[derive(Clone, Copy)]
struct Callable<'a> {
    key: FnKey<'a>,
    receiver: Receiver,
    /// A framework package function or a qualified router type.
    framework: &'static str,
}

impl<'a> Callable<'a> {
    fn function(name: &'a str) -> Self {
        Self {
            key: ("", name),
            receiver: Receiver::Free,
            framework: "",
        }
    }

    /// This is the only place where an argument can become a receiver.
    /// Every consumer indexes the returned slice by declaration slot.
    fn operands(self, recv: Option<Node>, args: &[Node]) -> (Option<Node>, &[Node]) {
        match (self.receiver, args) {
            (Receiver::Explicit, [first, rest @ ..]) => (Some(unparen(*first)), rest),
            (Receiver::Bound | Receiver::Package, _) => (recv, args),
            _ => (None, args),
        }
    }

    fn saved(self) -> Option<BindingId> {
        match self.receiver {
            Receiver::Saved(id) => Some(id),
            _ => None,
        }
    }
}

/// A stored factory can return a fixed middleware or read one from an
/// outer variable at call time. Aliases share the same return information.
#[derive(Default)]
struct MiddlewareFactory {
    strips: bool,
    reads: Vec<BindingId>,
}

#[derive(Clone, Default)]
struct Binding<'a> {
    kind: BindingKind,
    handler: Handler<'a>,
    holder: Holder,
    prefix: String,
    origin: Option<OriginId>,
    framework: &'static str,
    mask_non_router: bool,
    // A declared pointer has a known type but no actual router to pass.
    nil_router: bool,
    // Taking the address of a zero-value ServeMux yields a router,
    // whereas taking the address of a router pointer can replace it.
    mux_value: bool,
    strip_mw: bool,
    // Copied with the binding so Use(alias) keeps the formal's slot.
    factory_slot: Option<usize>,
    factory: Option<std::rc::Rc<MiddlewareFactory>>,
    callable: Option<Callable<'a>>,
    // A copy of an uncertain or captured function still observes the
    // possible targets at its source. An ordinary copy is a snapshot.
    callable_source: Option<BindingId>,
    type_binding: Option<ReceiverType<'a>>,
    /// Taking a method value fixes its receiver at the time of the read.
    use_origin: Option<OriginId>,
    /// Whether any value this variable held may strip a prefix; never
    /// cleared, it feeds the observers keyed on the variable.
    strip_ever: bool,
    /// The variable's address was taken: as in the Go resolver's `escaped`,
    /// every later value of it is unknown, whatever is assigned.
    addr_escaped: bool,
    /// Bindings a function literal held in this variable captures: a
    /// `Use` of the variable watches them, as for a literal argument. One
    /// immutable set per closure, shared by every alias, never copied.
    captures: Option<std::rc::Rc<[BindingId]>>,
    /// This state's node in `Resolver::chain_nodes`: its provenance, made
    /// once from its source's node when the state is created.
    chain: Option<usize>,
    local: bool,
    const_val: Option<String>,
    type_name: &'a str,
    fn_depth: usize,
    decl_start: usize,
    source_binding: Option<BindingId>,
}

impl<'a> Binding<'a> {
    fn unknown(local: bool, type_name: &'a str, fn_depth: usize) -> Self {
        Self {
            local,
            type_name,
            fn_depth,
            ..Default::default()
        }
    }

    fn known(
        prefix: String,
        origin: Option<OriginId>,
        framework: &'static str,
        local: bool,
        type_name: &'a str,
        fn_depth: usize,
    ) -> Self {
        Self {
            kind: BindingKind::Known,
            prefix,
            origin,
            framework,
            local,
            type_name,
            fn_depth,
            ..Default::default()
        }
    }

    fn untracked(type_name: &'a str, fn_depth: usize) -> Self {
        Self {
            kind: BindingKind::Untracked,
            local: true,
            type_name,
            fn_depth,
            ..Default::default()
        }
    }

    fn is_http(&self) -> bool {
        self.framework == "http"
    }
}

#[derive(Clone, Default)]
struct Origin {
    framework: &'static str,
    // A mount may happen outside the method registering this field.
    // Its placement restriction applies to every occurrence of the field.
    field_group: Option<OriginId>,
    package_var: bool,
    constructed: bool,
    mountable: bool,
    escaped: bool,
    opaque: bool,
    served: bool,
    unplaced: bool,
    returned: bool,
    mounts: usize,
    /// Region the router was created in; a mount elsewhere may run zero or
    /// many times.
    region: usize,
    mount_parent: Option<OriginId>,
    mount_prefix: String,
}

enum WalkTask {
    Stmt(Node),
    Expr(Node),
    PopScope(bool),
    FinishTypeSwitchAlias(Node),
    FinishVarSpec(Node),
    FinishAssign {
        node: Node,
        is_short: bool,
    },
    FinishRangeOrRecv(Node),
    PublishHolderFields,
    MarkEscapedReturn(Node),
    /// A branch of an `if`: its own scope, region and write log.
    Branch(Node),
    /// A `for` loop's condition, body and post statement as one branch.
    LoopBranch(Node),
    EndBranch(usize, usize),
    /// Marks the names an `if`, `for`, `switch` or `select` writes unknown.
    MarkWritten(Node),
    /// A function body walked in the scope that holds the parameters.
    BodyInScope(Node),
    /// A `Route`/`Group` callback, entered after its call's operands.
    EnterCallback(Node, usize),
}

/// Provenance of one binding state, carried forward from its source in
/// constant time: nothing walks a chain of bindings.
struct ChainNode {
    decl: usize,
    /// Smallest declaration offset and function depth along the chain.
    min_decl: usize,
    min_fn_depth: usize,
    /// The source state's node; always an older node.
    parent: Option<usize>,
}

struct Scope {
    /// The enclosing literal, inherited by blocks but not nested functions.
    literal: Option<usize>,
    /// Body of the innermost open loop, inherited by nested blocks.
    loop_start: Option<usize>,
    /// Straight-line region of this scope: a function, branch or loop body
    /// opens a fresh one, a plain block keeps its parent's.
    region: usize,
}

#[derive(Default, Clone, Copy)]
struct ReceiverType<'a> {
    name: &'a str,
    framework: &'static str,
}

#[derive(Default)]
struct StripHelpers<'a> {
    /// Function fields with a potentially stripping write. An empty owner
    /// means the receiver of that write could not be identified.
    strip_fields: HashMap<&'a str, HashSet<&'a str>>,
    aliases: HashMap<&'a str, ReceiverType<'a>>,
    declared_methods: HashSet<FnKey<'a>>,
    fn_params: HashMap<&'a str, Vec<bool>>,
    method_params: HashMap<FnKey<'a>, Vec<bool>>,
    fn_factories: HashSet<&'a str>,
    method_factories: HashSet<FnKey<'a>>,
    /// By method name: the masks of every type's method of that name merged,
    /// and whether any is a factory; built once, read in constant time.
    merged_masks: HashMap<&'a str, Vec<bool>>,
    factory_names: HashSet<&'a str>,
}

impl<'a> StripHelpers<'a> {
    fn receiver_type(&self, mut name: &'a str) -> ReceiverType<'a> {
        // Local alias targets are captured at declaration. Package aliases
        // may refer forward, so bound the walk even on incomplete files.
        for _ in 0..MAX_GROUP_CHAIN {
            let Some(&base) = self.aliases.get(name) else {
                return ReceiverType {
                    name,
                    framework: "",
                };
            };
            if base.name.is_empty() {
                return base;
            }
            name = base.name;
        }
        ReceiverType::default()
    }

    fn canonical_type(&self, name: &'a str) -> &'a str {
        self.receiver_type(name).name
    }

    /// Resolve a callee in the current lexical scope. A local value wins
    /// over a type name, including in (*T).f and T[index].f. Only a
    /// declared method or a known framework type proves a method expression.
    fn callable(
        &self,
        fun: Node,
        src: &'a str,
        imports: &HashMap<&str, &'static str>,
        lookup: impl Fn(&str) -> Option<StripBinding<'a>>,
    ) -> Option<Callable<'a>> {
        let fun = unparen(fun);
        let text = |n: Node| &src[n.start()..n.end()];
        if fun.ty() == b"identifier" {
            let name = text(fun);
            return match lookup(name) {
                Some(b) => b.callable,
                None => Some(Callable::function(name)),
            };
        }
        if fun.ty() != b"selector_expression" {
            return None;
        }
        let recv = unparen(fun.field(b"operand")?);
        let name = text(fun.field(b"field")?);
        let base = receiver_base(recv, src);
        let ty = match base.ty() {
            b"index_expression" => unparen(base.field(b"operand")?),
            b"type_instantiation_expression" => unstar(base.field(b"type")?),
            _ => base,
        };
        let mut receiver = Receiver::Bound;
        let mut framework = "";
        let owner = if matches!(ty.ty(), b"identifier" | b"type_identifier") {
            let id = text(ty);
            if let Some(binding) = lookup(id) {
                if let Some(alias) = binding.type_binding {
                    receiver = Receiver::Explicit;
                    framework = alias.framework;
                    alias.name
                } else if base.ty() == b"index_expression" {
                    // The type of a collection is not its element type.
                    ""
                } else {
                    binding.ty
                }
            } else if !framework_of(id, imports).is_empty() {
                return Some(Callable {
                    key: ("", name),
                    receiver: Receiver::Package,
                    framework: framework_of(id, imports),
                });
            } else if imports.contains_key(id) {
                return None;
            } else {
                let named = self.receiver_type(id);
                if self.has_own_method(named.name, name) || !named.framework.is_empty() {
                    receiver = Receiver::Explicit;
                    framework = named.framework;
                    named.name
                } else {
                    ""
                }
            }
        } else {
            if let Some(fw) = type_framework(ty, src, imports) {
                let pkg = ty.field(b"operand").or_else(|| ty.field(b"package"))?;
                if lookup(text(pkg)).is_none() {
                    framework = fw;
                    receiver = Receiver::Explicit;
                }
            }
            expr_type_name(recv, src)
        };
        Some(Callable {
            key: (self.canonical_type(owner), name),
            receiver,
            framework,
        })
    }

    fn strips_first(&self, callee: Callable<'a>) -> bool {
        callee.receiver != Receiver::Explicit
            && self
                .mask(callee, 1)
                .is_some_and(|m| m.first() == Some(&true))
    }

    fn mask(&self, callee: Callable<'a>, arity: usize) -> Option<&[bool]> {
        match callee.receiver {
            Receiver::Package
                if (callee.framework, callee.key.1, arity) == ("http", "StripPrefix", 2) =>
            {
                Some(&[false, true])
            }
            Receiver::Free => self.fn_params.get(callee.key.1).map(Vec::as_slice),
            _ if !callee.framework.is_empty() => None,
            _ => self.selector_mask(callee.key.0, callee.key.1),
        }
    }

    fn field_strips(&self, ty: &'a str, field: &'a str) -> bool {
        !self.has_own_method(ty, field)
            && self
                .strip_fields
                .get(field)
                .is_some_and(|owners| ty.is_empty() || owners.contains("") || owners.contains(ty))
    }

    fn has_own_method(&self, known_ty: &'a str, sel_name: &'a str) -> bool {
        !known_ty.is_empty() && self.declared_methods.contains(&(known_ty, sel_name))
    }

    fn has_method_factory(&self, known_ty: &'a str, sel_name: &'a str) -> bool {
        if self.has_own_method(known_ty, sel_name) {
            self.method_factories.contains(&(known_ty, sel_name))
        } else {
            self.factory_names.contains(sel_name)
        }
    }

    fn selector_mask(&self, known_ty: &'a str, sel_name: &'a str) -> Option<&[bool]> {
        if self.field_strips(known_ty, sel_name) {
            return Some(&[true]);
        }
        if self.has_own_method(known_ty, sel_name) {
            return self
                .method_params
                .get(&(known_ty, sel_name))
                .map(Vec::as_slice);
        }
        self.merged_masks.get(sel_name).map(Vec::as_slice)
    }

    /// Merges one method's grown mask into its name's merged mask; masks
    /// only grow, so the merge is the entry alone.
    fn index_one(&mut self, is_method: bool, recv_ty: &'a str, name: &'a str) {
        if !is_method {
            return;
        }
        let Some(mask) = self.method_params.get(&(recv_ty, name)) else {
            return;
        };
        let merged = self.merged_masks.entry(name).or_default();
        if merged.len() < mask.len() {
            merged.resize(mask.len(), false);
        }
        for (i, &b) in mask.iter().enumerate() {
            merged[i] |= b;
        }
    }

    /// Builds the by-name tables; one pass over the method tables.
    fn index(&mut self) {
        for (&(_, m), mask) in &self.method_params {
            let merged = self.merged_masks.entry(m).or_default();
            if merged.len() < mask.len() {
                merged.resize(mask.len(), false);
            }
            for (i, &b) in mask.iter().enumerate() {
                merged[i] |= b;
            }
        }
        self.merged_masks.retain(|_, m| !m.is_empty());
        self.factory_names = self.method_factories.iter().map(|&(_, m)| m).collect();
    }
}

struct Candidate<'a> {
    file: usize,
    owner: Option<FnKey<'a>>,
    order: usize,
    offset: usize,
    line: usize,
    end_line: usize,
    path: String,
    handler_span: Option<(usize, usize)>,
    handler: Handler<'a>,
    verb: Option<String>,
    is_chained: bool,
    is_pkg_http: bool,
    /// The router's state when the route was registered.
    binding: Binding<'a>,
    /// The router state's provenance node at registration.
    chain: Option<usize>,
}

// ---------------------------------------------------------------------------
// AST helpers
// ---------------------------------------------------------------------------

#[inline]
fn charge(budget: &mut usize, steps: usize) -> bool {
    match budget.checked_sub(steps) {
        Some(left) => {
            *budget = left;
            true
        }
        None => false,
    }
}

fn unparen(mut node: Node) -> Node {
    while node.ty() == b"parenthesized_expression" {
        let Some(inner) = node.children().into_iter().find(|c| c.ty() != b"comment") else {
            break;
        };
        node = inner;
    }
    node
}

fn receiver_base(node: Node, src: &str) -> Node {
    let node = unparen(node);
    if node.ty() == b"unary_expression"
        && node
            .field(b"operator")
            .is_some_and(|op| matches!(&src[op.start()..op.end()], "*" | "&"))
    {
        return node.field(b"operand").map(unparen).unwrap_or(node);
    }
    node
}

fn unstar(mut node: Node) -> Node {
    loop {
        node = unparen(node);
        if node.ty() == b"pointer_type" {
            if let Some(inner) = node.children().into_iter().find(|c| c.ty() != b"comment") {
                node = inner;
                continue;
            }
        }
        break;
    }
    node
}

fn list_items(node: Node) -> Vec<Node> {
    if node.ty() == b"expression_list" {
        node.children()
            .into_iter()
            .filter(|c| c.ty() != b"comment")
            .collect()
    } else {
        vec![node]
    }
}

fn call_args(call: Node) -> Vec<Node> {
    call.field(b"arguments")
        .map(|a| {
            a.children()
                .into_iter()
                .filter(|c| c.ty() != b"comment")
                .collect()
        })
        .unwrap_or_default()
}

// Only the parsed callee supplies a method name. The selector may have
// comments or a line break on either side of its field.
fn callee_name(fun: Node, src: &str) -> &str {
    let name = match fun.ty() {
        b"identifier" => Some(fun),
        b"selector_expression" => fun.field(b"field"),
        _ => None,
    };
    name.map_or("", |n| &src[n.start()..n.end()])
}

// Both passes must see a registration even when the only call is
// through a saved selector. A discarded selector is not a call.
pub(in crate::syntax) fn go_route_callee(node: Node, src: &str) -> Option<&str> {
    let route = |fun: Node| {
        let method = callee_name(unparen(fun), src);
        (registration(method).is_some()
            || matches!(
                method,
                "Group" | "Route" | "Mount" | "PathPrefix" | "StripPrefix"
            ))
        .then_some(method)
    };
    let (rhs, left) = match node.ty() {
        b"call_expression" => return route(node.field(b"function")?),
        b"assignment_statement" | b"short_var_declaration" => {
            (node.field(b"right")?, Some(node.field(b"left")?))
        }
        b"var_spec" => (node.field(b"value")?, None),
        _ => return None,
    };
    let values = list_items(rhs);
    if !values
        .iter()
        .any(|&n| unparen(n).ty() == b"selector_expression")
    {
        return None;
    }
    let names = match left {
        Some(lhs) => list_items(lhs)
            .into_iter()
            .map(|n| &src[n.start()..n.end()])
            .collect(),
        None => spec_names(node, src),
    };
    if names.len() != values.len() {
        return None;
    }
    // Prefer StripPrefix if the assignment stores several selectors.
    names
        .into_iter()
        .zip(values)
        .filter(|(name, v)| *name != "_" && unparen(*v).ty() == b"selector_expression")
        .filter_map(|(_, v)| route(v))
        .max_by_key(|&name| name == "StripPrefix")
}

// Index of the path argument and the registration's emission order.
fn registration(method: &str) -> Option<(usize, usize)> {
    match method {
        "HandleFunc" => Some((0, 0)),
        "MethodFunc" => Some((1, 0)),
        "Handle" => Some((0, 1)),
        "Method" => Some((1, 1)),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" | "CONNECT" | "TRACE"
        | "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options" | "Connect"
        | "Trace" | "Any" | "All" => Some((0, 2)),
        _ => None,
    }
}

fn decl_specs(decl: Node, spec_ty: &[u8], list_ty: &[u8]) -> Vec<Node> {
    let mut out = Vec::new();
    let mut stack = decl.children();
    while let Some(child) = stack.pop() {
        if child.ty() == list_ty {
            stack.extend(child.children().into_iter().rev());
        } else if child.ty() == spec_ty {
            out.push(child);
        }
    }
    out
}

fn spec_name_nodes<'a>(spec: Node, src: &'a str) -> Vec<(&'a str, usize)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let value_start = spec.field(b"value").map_or(spec.end(), |v| v.start());
    let type_start = spec.field(b"type").map_or(value_start, |t| t.start());
    spec.children()
        .into_iter()
        .filter(|n| n.ty() == b"identifier" && n.start() < type_start && n.start() < value_start)
        .map(|n| (text(n), n.start()))
        .collect()
}

fn spec_names<'a>(spec: Node, src: &'a str) -> Vec<&'a str> {
    spec_name_nodes(spec, src)
        .into_iter()
        .map(|(n, _)| n)
        .collect()
}

fn param_name_nodes<'a>(param_decl: Node, src: &'a str) -> Vec<(&'a str, usize)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let ty_start = param_decl
        .field(b"type")
        .map_or(param_decl.end(), |t| t.start());
    param_decl
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"identifier" && n.start() < ty_start)
        .map(|n| (text(n), n.start()))
        .collect()
}

fn param_names<'a>(param_decl: Node, src: &'a str) -> Vec<&'a str> {
    param_name_nodes(param_decl, src)
        .into_iter()
        .map(|(n, _)| n)
        .collect()
}

/// Expand each declaration once per position. Blank and unnamed
/// parameters occupy a slot even though there is no name to bind.
struct Parameter<'a> {
    name: &'a str,
    start: usize,
    ty: Node,
}

fn parameters(params: Node, src: &str) -> Vec<Parameter<'_>> {
    let mut slots = Vec::new();
    for p in params
        .children()
        .into_iter()
        .filter(|p| is_param_decl(p.ty()))
    {
        let Some(ty) = p.field(b"type") else { continue };
        let names = param_name_nodes(p, src);
        if names.is_empty() {
            slots.push(Parameter {
                name: "_",
                start: p.start(),
                ty,
            });
        } else {
            slots.extend(
                names
                    .into_iter()
                    .map(|(name, start)| Parameter { name, start, ty }),
            );
        }
    }
    slots
}

fn func_param_slots(params: Node, src: &str) -> Vec<Option<(&str, &str)>> {
    parameters(params, src)
        .into_iter()
        .map(|p| (p.name != "_").then(|| (p.name, bare_type_name(p.ty, src))))
        .collect()
}

fn has_short_define(node: Node) -> bool {
    node.all_children()
        .iter()
        .any(|c| c.ty() == b":=" || (c.ty() == b"type_switch_guard" && has_short_define(*c)))
}

// A defined type shadows an outer type but does not inherit its methods.
// A type alias denotes the type visible where the alias is declared.
fn type_binding<'a>(
    node: Node,
    src: &'a str,
    imports: &HashMap<&str, &'static str>,
    lookup: impl Fn(&str) -> Option<ReceiverType<'a>>,
) -> Option<(&'a str, ReceiverType<'a>)> {
    let base = match node.ty() {
        b"type_spec" => ReceiverType::default(),
        b"type_alias" => {
            let ty = node.field(b"type")?;
            let name = bare_type_name(ty, src);
            if name.is_empty() {
                let framework = type_framework(ty, src, imports)
                    .filter(|_| {
                        unstar(ty)
                            .field(b"package")
                            .is_some_and(|p| lookup(&src[p.start()..p.end()]).is_none())
                    })
                    .unwrap_or("");
                ReceiverType { name, framework }
            } else {
                lookup(name).unwrap_or(ReceiverType {
                    name,
                    framework: "",
                })
            }
        }
        _ => return None,
    };
    let name = node.field(b"name")?;
    Some((&src[name.start()..name.end()], base))
}

fn bare_type_name<'a>(mut ty: Node, src: &'a str) -> &'a str {
    let text = |n: Node| &src[n.start()..n.end()];
    loop {
        ty = unstar(ty);
        if ty.ty() == b"generic_type" {
            if let Some(base) = ty.field(b"type") {
                ty = base;
                continue;
            }
        }
        break;
    }
    if matches!(ty.ty(), b"type_identifier" | b"identifier") {
        text(ty)
    } else {
        ""
    }
}

fn receiver_type(func: Node) -> Option<Node> {
    func.field(b"receiver")
        .and_then(|r| {
            r.children()
                .into_iter()
                .find(|c| c.ty() == b"parameter_declaration")
        })
        .and_then(|p| p.field(b"type"))
}

fn recv_type_name<'a>(func: Node, src: &'a str) -> &'a str {
    receiver_type(func).map_or("", |t| bare_type_name(t, src))
}

fn expr_type_name<'a>(expr: Node, src: &'a str) -> &'a str {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut expr = unparen(expr);
    if expr.ty() == b"unary_expression" && expr.field(b"operator").is_some_and(|op| text(op) == "&")
    {
        if let Some(inner) = expr.field(b"operand") {
            expr = unparen(inner);
        }
    }
    match expr.ty() {
        b"composite_literal" => expr.field(b"type").map_or("", |t| bare_type_name(t, src)),
        b"call_expression" if call_args(expr).len() == 1 => expr
            .field(b"function")
            .filter(|f| f.ty() == b"parenthesized_expression")
            .map_or("", |f| bare_type_name(f, src)),
        _ => "",
    }
}

fn framework_for_path(path: &str) -> Option<&'static str> {
    match path {
        "net/http" => Some("http"),
        "net/http/httptest" => Some("httptest"),
        p if p.contains("labstack/echo") => Some("echo"),
        p if p.contains("gin-gonic/gin") => Some("gin"),
        p if p.contains("gofiber/fiber") => Some("fiber"),
        p if p.contains("go-chi/chi") => Some("chi"),
        p if p.contains("gorilla/mux") => Some("mux"),
        p if p.contains("julienschmidt/httprouter") => Some("httprouter"),
        _ => None,
    }
}

fn framework_of(pkg: &str, imports: &HashMap<&str, &'static str>) -> &'static str {
    if let Some(&fw) = imports.get(pkg) {
        return fw;
    }
    DEFAULT_FRAMEWORKS
        .iter()
        .copied()
        .find(|&fw| fw == pkg)
        .unwrap_or("")
}

fn unquote_go(raw: &str) -> Option<String> {
    crate::syntax::go_dispatch::literals::unquote(raw)
}

fn go_imports<'a>(root: Node, src: &'a str) -> HashMap<&'a str, &'static str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut imports = HashMap::new();
    for decl in root.children() {
        if decl.ty() != b"import_declaration" {
            continue;
        }
        for spec in decl_specs(decl, b"import_spec", b"import_spec_list") {
            let Some(path_node) = spec.field(b"path") else {
                continue;
            };
            let raw = text(path_node);
            let Some(path) = raw
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| raw.strip_prefix('`').and_then(|s| s.strip_suffix('`')))
            else {
                continue;
            };
            let unescaped;
            let lookup_path = if raw.starts_with('"') && path.contains('\\') {
                let Some(u) = unquote_go(raw) else {
                    continue;
                };
                unescaped = u;
                unescaped.as_str()
            } else {
                path
            };
            let name = if let Some(alias) = spec.field(b"name") {
                text(alias)
            } else {
                let mut parts = path.split('/').rev();
                let last = parts.next().unwrap_or("");
                let seg = if last.starts_with('v')
                    && last.len() > 1
                    && last[1..].bytes().all(|b| b.is_ascii_digit())
                {
                    parts.next().unwrap_or(last)
                } else {
                    last
                };
                seg.strip_prefix("go-").unwrap_or(seg)
            };
            if matches!(name, "" | "_" | ".") {
                continue;
            }
            let package = if lookup_path == "time" {
                "time"
            } else {
                framework_for_path(lookup_path).unwrap_or("")
            };
            imports.insert(name, package);
        }
    }
    imports
}

fn is_field_root_pair(fw: &str, name: &str) -> bool {
    matches!(
        (fw, name),
        ("http", "ServeMux")
            | ("chi", "Mux")
            | ("gin", "Engine")
            | ("echo", "Echo")
            | ("fiber", "App")
            | ("mux", "Router")
            | ("httprouter", "Router")
    )
}

fn param_root_type(
    ty: Node,
    src: &str,
    imports: &HashMap<&str, &'static str>,
) -> Option<(&'static str, bool)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let ty = unstar(ty);
    if ty.ty() != b"qualified_type" {
        return None;
    }
    let (Some(pkg), Some(name)) = (ty.field(b"package"), ty.field(b"name")) else {
        return None;
    };
    let fw = framework_of(text(pkg), imports);
    match (fw, text(name)) {
        ("http", "ServeMux") | ("gin", "Engine") | ("echo", "Echo") | ("httprouter", "Router") => {
            Some((fw, false))
        }
        ("fiber", "App") | ("chi", "Mux") => Some((fw, true)),
        _ => None,
    }
}

fn type_framework(
    ty: Node,
    src: &str,
    imports: &HashMap<&str, &'static str>,
) -> Option<&'static str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let ty = unstar(ty);
    match ty.ty() {
        b"qualified_type" => {
            let (Some(pkg), Some(name)) = (ty.field(b"package"), ty.field(b"name")) else {
                return None;
            };
            let fw = framework_of(text(pkg), imports);
            is_field_root_pair(fw, text(name)).then_some(fw)
        }
        b"selector_expression" => {
            let (Some(pkg), Some(name)) = (ty.field(b"operand"), ty.field(b"field")) else {
                return None;
            };
            if pkg.ty() != b"identifier" {
                return None;
            }
            let fw = framework_of(text(pkg), imports);
            is_field_root_pair(fw, text(name)).then_some(fw)
        }
        _ => None,
    }
}

fn is_http_client_type(ty: Node, src: &str, imports: &HashMap<&str, &'static str>) -> bool {
    let text = |n: Node| &src[n.start()..n.end()];
    let ty = unstar(ty);
    ty.ty() == b"qualified_type"
        && ty
            .field(b"package")
            .is_some_and(|p| framework_of(text(p), imports) == "http")
        && ty.field(b"name").is_some_and(|n| text(n) == "Client")
}

/// True for any composite literal (or `&T{...}`) whose type is not a known
/// framework root router, covering `&http.Client{}`, `store{}`, `&apiClient{}`.
fn is_non_router_composite(expr: Node, src: &str, imports: &HashMap<&str, &'static str>) -> bool {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut expr = unparen(expr);
    if expr.ty() == b"unary_expression" && expr.field(b"operator").is_some_and(|op| text(op) == "&")
    {
        if let Some(inner) = expr.field(b"operand") {
            expr = unparen(inner);
        }
    }
    expr.ty() == b"composite_literal"
        && expr
            .field(b"type")
            .is_some_and(|ty| type_framework(ty, src, imports).is_none())
}

fn constructor_framework(
    expr: Node,
    src: &str,
    imports: &HashMap<&str, &'static str>,
    is_shadowed: impl Fn(&str) -> bool,
) -> Option<(&'static str, bool)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut expr = unparen(expr);
    if expr.ty() == b"unary_expression" && expr.field(b"operator").is_some_and(|op| text(op) == "&")
    {
        if let Some(inner) = expr.field(b"operand") {
            expr = unparen(inner);
        }
    }
    match expr.ty() {
        b"composite_literal" => {
            let fw = type_framework(expr.field(b"type")?, src, imports)?;
            Some((fw, matches!(fw, "http" | "chi" | "fiber")))
        }
        b"call_expression" => {
            let fun = unparen(expr.field(b"function")?);
            match fun.ty() {
                b"selector_expression" => {
                    let (Some(pkg), Some(sel)) = (fun.field(b"operand"), fun.field(b"field"))
                    else {
                        return None;
                    };
                    if pkg.ty() != b"identifier" || is_shadowed(text(pkg)) {
                        return None;
                    }
                    match (framework_of(text(pkg), imports), text(sel)) {
                        ("echo", "New" | "NewWithConfig") => Some(("echo", false)),
                        ("gin", "New" | "Default") => Some(("gin", false)),
                        ("http", "NewServeMux") => Some(("http", true)),
                        ("mux", "NewRouter") => Some(("mux", false)),
                        ("httprouter", "New") => Some(("httprouter", false)),
                        ("chi", "NewRouter" | "NewMux") => Some(("chi", true)),
                        ("fiber", "New") => Some(("fiber", true)),
                        _ => None,
                    }
                }
                b"identifier" if text(fun) == "new" && !is_shadowed("new") => {
                    let args = call_args(expr);
                    if args.len() != 1 {
                        return None;
                    }
                    let fw = type_framework(args[0], src, imports)?;
                    matches!(fw, "http" | "mux" | "httprouter").then_some((fw, fw == "http"))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn one_arg_strip_prefix(call: Node, src: &str, is_shadowed: impl Fn(&str) -> bool) -> bool {
    let text = |n: Node| &src[n.start()..n.end()];
    if call_args(call).len() != 1 {
        return false;
    }
    let Some(fun) = call.field(b"function").map(unparen) else {
        return false;
    };
    if fun.ty() != b"selector_expression" {
        return false;
    }
    let (Some(pkg), Some(sel)) = (fun.field(b"operand"), fun.field(b"field")) else {
        return false;
    };
    text(sel) == "StripPrefix" && pkg.ty() == b"identifier" && !is_shadowed(text(pkg))
}

fn eval_go_string(
    node: Node,
    src: &str,
    resolve_ident: &impl Fn(&str) -> Option<String>,
    depth: usize,
) -> Option<String> {
    if depth > 32 {
        return None;
    }
    let text = |n: Node| &src[n.start()..n.end()];
    let node = unparen(node);
    match node.ty() {
        b"interpreted_string_literal" | b"raw_string_literal" => {
            unquote_go(text(node)).filter(|s| s.len() <= MAX_PREFIX_BYTES)
        }
        b"binary_expression" => {
            if text(node.field(b"operator")?) != "+" {
                return None;
            }
            let mut l = eval_go_string(node.field(b"left")?, src, resolve_ident, depth + 1)?;
            let r = eval_go_string(node.field(b"right")?, src, resolve_ident, depth + 1)?;
            if l.len().saturating_add(r.len()) > MAX_PREFIX_BYTES {
                return None;
            }
            l.push_str(&r);
            Some(l)
        }
        b"identifier" => resolve_ident(text(node)),
        _ => None,
    }
}

fn is_builtin_type(bare: &str) -> bool {
    matches!(
        bare,
        "string"
            | "bool"
            | "error"
            | "any"
            | "byte"
            | "rune"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
            | "float32"
            | "float64"
            | "complex64"
            | "complex128"
    )
}

fn is_serve_call(fw: &str, method: &str) -> bool {
    (fw == "http"
        && matches!(
            method,
            "ListenAndServe" | "ListenAndServeTLS" | "Serve" | "ServeTLS"
        ))
        || (fw == "httptest"
            && matches!(method, "NewServer" | "NewTLSServer" | "NewUnstartedServer"))
}

fn is_self_serve_method(method: &str) -> bool {
    matches!(
        method,
        "Listen"
            | "ListenTLS"
            | "ListenMutualTLS"
            | "Listener"
            | "Test"
            | "Run"
            | "RunTLS"
            | "RunUnix"
            | "RunListener"
            | "Start"
            | "StartTLS"
            | "StartAutoTLS"
            | "StartServer"
            | "ServeHTTP"
    )
}

fn is_field_neutral_rhs(
    expr: Node,
    src: &str,
    imports: &HashMap<&str, &'static str>,
) -> (Option<&'static str>, bool) {
    if let Some((fw, _)) = constructor_framework(expr, src, imports, |_| false) {
        return (Some(fw), true);
    }
    let text = |n: Node| &src[n.start()..n.end()];
    let mut expr = unparen(expr);
    if expr.ty() == b"unary_expression" && expr.field(b"operator").is_some_and(|op| text(op) == "&")
    {
        if let Some(inner) = expr.field(b"operand") {
            expr = unparen(inner);
        }
    }
    if expr.ty() == b"call_expression" {
        if let Some(fun) = expr.field(b"function").map(unparen) {
            if fun.ty() == b"selector_expression" {
                if let Some(sel) = fun.field(b"field") {
                    if matches!(
                        text(sel),
                        "Group"
                            | "Route"
                            | "Subrouter"
                            | "PathPrefix"
                            | "Host"
                            | "Mount"
                            | "StripPrefix"
                    ) {
                        return (None, false);
                    }
                }
            }
        }
    }
    (None, true)
}

// Each direction visits a reachable edge at most once, including cycles.
fn spread<T: Copy + Eq + std::hash::Hash>(
    effects: &mut HashSet<T>,
    links: &HashMap<T, Vec<T>>,
    budget: &mut usize,
) -> bool {
    let mut pending: Vec<_> = effects.iter().copied().collect();
    while let Some(node) = pending.pop() {
        if let Some(targets) = links.get(&node) {
            if !charge(budget, targets.len()) {
                return false;
            }
            for &next in targets {
                if effects.insert(next) {
                    pending.push(next);
                }
            }
        }
    }
    true
}

#[derive(Default)]
struct RouterFacts<'a> {
    fields: HashMap<&'a str, &'static str>,
    router_members: HashMap<&'a str, Vec<(&'a str, bool)>>,
    embedded: HashMap<&'a str, &'static str>,
    excluded: HashSet<&'a str>,
    embedded_excluded: HashSet<&'a str>,
    has_route_call: bool,
    has_strip_call: bool,
}

fn note_router_type<'a>(
    map: &mut HashMap<&'a str, &'static str>,
    excl: &mut HashSet<&'a str>,
    name: &'a str,
    fw: &'static str,
) {
    if name == "_" || excl.contains(name) {
        return;
    }
    if let Some(&prev) = map.get(name) {
        if prev != fw {
            excl.insert(name);
        }
    } else {
        map.insert(name, fw);
    }
}

impl<'a> RouterFacts<'a> {
    fn merge(&mut self, file: Self) {
        self.has_route_call |= file.has_route_call;
        self.has_strip_call |= file.has_strip_call;
        self.excluded.extend(file.excluded);
        self.embedded_excluded.extend(file.embedded_excluded);
        for (name, fw) in file.fields {
            note_router_type(&mut self.fields, &mut self.excluded, name, fw);
        }
        for (name, fw) in file.embedded {
            note_router_type(&mut self.embedded, &mut self.embedded_excluded, name, fw);
        }
        for (name, fields) in file.router_members {
            self.router_members.entry(name).or_default().extend(fields);
        }
    }

    fn finish(&mut self) {
        self.fields.retain(|name, _| !self.excluded.contains(name));
        self.embedded
            .retain(|name, _| !self.embedded_excluded.contains(name));
        self.router_members.retain(|_, names| {
            names.retain(|(name, _)| self.fields.contains_key(name));
            !names.is_empty()
        });
    }
}

fn collect_fields_and_embedded<'a>(
    file: &Source<'a>,
    spans: &mut Vec<(usize, usize)>,
    budget: &mut usize,
) -> Option<RouterFacts<'a>> {
    let mut has_route_call = false;
    let mut has_strip_call = false;
    let mut fields: HashMap<&'a str, &'static str> = HashMap::new();
    let mut router_members: HashMap<&'a str, Vec<(&'a str, bool)>> = HashMap::new();
    let mut excluded: HashSet<&'a str> = HashSet::new();
    let mut embedded: HashMap<&'a str, &'static str> = HashMap::new();
    let mut embedded_excluded: HashSet<&'a str> = HashSet::new();
    let root = file.root();
    let src = file.src;
    let imports = &file.imports;
    let text = |n: Node| &src[n.start()..n.end()];
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if !charge(budget, 1) {
            return None;
        }
        if !has_strip_call {
            if let Some(method) = go_route_callee(n, src) {
                has_strip_call = method == "StripPrefix";
                has_route_call = true;
            }
        }
        match n.ty() {
            b"comment" => {
                spans.push((n.start(), n.end()));
                continue;
            }
            b"type_spec" => {
                if let (Some(name), Some(ty)) = (n.field(b"name"), n.field(b"type")) {
                    if ty.ty() == b"struct_type" {
                        let tname = text(name);
                        for child in ty.children() {
                            if child.ty() != b"field_declaration_list" {
                                continue;
                            }
                            for f in child.children() {
                                if f.ty() != b"field_declaration" {
                                    continue;
                                }
                                let Some(ty) = f.field(b"type") else { continue };
                                let Some(fw) = type_framework(ty, src, imports) else {
                                    continue;
                                };
                                let mut names = f
                                    .children()
                                    .into_iter()
                                    .filter(|c| c.ty() == b"field_identifier")
                                    .peekable();
                                if names.peek().is_none() {
                                    note_router_type(
                                        &mut embedded,
                                        &mut embedded_excluded,
                                        tname,
                                        fw,
                                    );
                                } else {
                                    router_members.entry(tname).or_default().extend(
                                        names.map(|name| (text(name), ty.ty() == b"pointer_type")),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            b"struct_type" => {
                for child in n.children() {
                    if child.ty() != b"field_declaration_list" {
                        continue;
                    }
                    for f in child.children() {
                        if f.ty() != b"field_declaration" {
                            continue;
                        }
                        let fw = f
                            .field(b"type")
                            .and_then(|t| type_framework(t, src, imports));
                        for name in f
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"field_identifier")
                        {
                            match fw {
                                Some(fw) => {
                                    note_router_type(&mut fields, &mut excluded, text(name), fw)
                                }
                                None => {
                                    excluded.insert(text(name));
                                }
                            }
                        }
                    }
                }
            }
            b"assignment_statement" => {
                let lhs = n.field(b"left").map(list_items).unwrap_or_default();
                let rhs = n.field(b"right").map(list_items).unwrap_or_default();
                if lhs.len() != rhs.len() {
                    for l in lhs {
                        if let Some(sel) = unparen(l).field(b"field") {
                            excluded.insert(text(sel));
                        }
                    }
                } else {
                    for (l, r) in lhs.into_iter().zip(rhs) {
                        let l = unparen(l);
                        if l.ty() != b"selector_expression" {
                            continue;
                        }
                        if let Some(sel) = l.field(b"field") {
                            let (fw, neutral) = is_field_neutral_rhs(r, src, imports);
                            if !neutral {
                                excluded.insert(text(sel));
                            } else if let Some(fw) = fw {
                                note_router_type(&mut fields, &mut excluded, text(sel), fw);
                            }
                        }
                    }
                }
            }
            b"keyed_element" => {
                let parts: Vec<Node> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() != b"comment")
                    .collect();
                if parts.len() >= 2 {
                    let (key, val) = (parts[0], parts[parts.len() - 1]);
                    let key_n = key
                        .children()
                        .into_iter()
                        .find(|c| c.ty() != b"comment")
                        .unwrap_or(key);
                    if matches!(key_n.ty(), b"identifier" | b"field_identifier") {
                        let val_n = val
                            .children()
                            .into_iter()
                            .find(|c| c.ty() != b"comment")
                            .filter(|_| val.ty() == b"literal_element")
                            .unwrap_or(val);
                        let (fw, neutral) = is_field_neutral_rhs(val_n, src, imports);
                        if !neutral {
                            excluded.insert(text(key_n));
                        } else if let Some(fw) = fw {
                            note_router_type(&mut fields, &mut excluded, text(key_n), fw);
                        }
                    }
                }
            }
            _ => {}
        }
        stack.extend(n.children());
    }
    Some(RouterFacts {
        fields,
        router_members,
        embedded,
        excluded,
        embedded_excluded,
        has_route_call,
        has_strip_call,
    })
}

/// Shared recursive Go lexical-scope walker used by all auxiliary passes
/// (`collect_written_pkg_vars`, `mark_stripped_in`, `stripped_params`, and
/// `observe_closure_mw`). Handles block/func/control scopes,
/// `type_switch_statement` binding order (`initializer`/`value` before `alias`
/// before cases), RHS-before-LHS decls, and `range_clause`/`receive_statement`.
trait ScopeVisitor<'a> {
    fn push_scope(&mut self) {}
    fn pop_scope(&mut self) {}
    fn bind(&mut self, _name: &'a str, _rhs: Option<Node>, _ty: &'a str) {}
    fn assign_target(&mut self, _name: &'a str) {}

    fn visit(&mut self, _node: Node, _budget: &mut usize) -> bool {
        true
    }
}

/// Pushes every executable operand of an assignment, a range clause or a
/// receive, in Go's evaluation order: the operands of each left side that is
/// not a plain name (index expressions, calls, selectors), then the right
/// side. A plain name on the left is a target, not an operand.
fn push_operands(node: Node, stack: &mut Vec<WalkTask>) {
    let lhs = node.field(b"left").map(list_items).unwrap_or_default();
    let rhs = node.field(b"right").map(list_items).unwrap_or_default();
    stack.extend(rhs.into_iter().rev().map(WalkTask::Expr));
    stack.extend(
        lhs.into_iter()
            .rev()
            .filter(|l| unparen(*l).ty() != b"identifier")
            .map(WalkTask::Expr),
    );
}

/// Pushes a call's operands so the receiver (or called function literal) is
/// walked first and the arguments after it, in order: every call the walk
/// special-cases goes through here, so a chained receiver's own arguments are
/// never skipped.
fn push_call_operands(stack: &mut Vec<WalkTask>, callee: Option<Node>, args: Vec<Node>) {
    stack.extend(args.into_iter().rev().map(WalkTask::Expr));
    if let Some(c) = callee {
        stack.push(WalkTask::Expr(c));
    }
}

fn child_of_type(n: Node, ty: &[u8]) -> Option<Node> {
    n.children().into_iter().find(|c| c.ty() == ty)
}

/// The Go grammar wraps literal keys and values in literal_element nodes.
/// A keyed element has two named operands, without key/value field labels.
fn literal_operand(n: Node) -> Node {
    if n.ty() == b"literal_element" {
        n.children()
            .into_iter()
            .find(|c| c.ty() != b"comment")
            .unwrap_or(n)
    } else {
        n
    }
}

fn keyed_operands(n: Node) -> Option<(Node, Node)> {
    let mut parts = n.children().into_iter().filter(|c| c.ty() != b"comment");
    Some((
        literal_operand(parts.next()?),
        literal_operand(parts.next_back()?),
    ))
}

/// An ordinary or variadic parameter declaration.
fn is_param_decl(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"parameter_declaration" | b"variadic_parameter_declaration"
    )
}

/// A switch or select case: each is its own region.
fn is_case(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"type_case" | b"default_case" | b"expression_case" | b"communication_case"
    )
}

fn is_aux_scope(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"block"
            | b"func_literal"
            | b"if_statement"
            | b"for_statement"
            | b"expression_switch_statement"
            | b"select_statement"
            | b"type_case"
            | b"default_case"
            | b"expression_case"
            | b"communication_case"
    )
}

enum WalkStep<'a> {
    Node(Node),
    PopScope,
    Bind(&'a str, Option<Node>, &'a str),
    AssignTarget(&'a str),
}

fn walk_scoped<'a, V: ScopeVisitor<'a>>(
    root: Node,
    src: &'a str,
    visitor: &mut V,
    budget: &mut usize,
) -> bool {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut stack = vec![WalkStep::Node(root)];
    while let Some(step) = stack.pop() {
        let node = match step {
            WalkStep::PopScope => {
                visitor.pop_scope();
                continue;
            }
            WalkStep::Bind(name, rhs, ty) => {
                visitor.bind(name, rhs, ty);
                continue;
            }
            WalkStep::AssignTarget(name) => {
                visitor.assign_target(name);
                continue;
            }
            WalkStep::Node(n) => n,
        };
        if !charge(budget, 1) {
            return false;
        }
        if is_aux_scope(node.ty()) {
            visitor.push_scope();
            stack.push(WalkStep::PopScope);
            stack.extend(node.children().into_iter().rev().map(WalkStep::Node));
            continue;
        }
        match node.ty() {
            b"type_switch_statement" => {
                visitor.push_scope();
                stack.push(WalkStep::PopScope);
                let init = node.field(b"initializer");
                let value = node.field(b"value");
                let alias = node.field(b"alias");
                let children = node.children();
                for c in children.into_iter().rev() {
                    let is_hdr = [init, value, alias]
                        .into_iter()
                        .flatten()
                        .any(|h| h.start() == c.start() && h.end() == c.end());
                    if !is_hdr {
                        stack.push(WalkStep::Node(c));
                    }
                }
                if has_short_define(node) {
                    if let Some(a) = alias {
                        for item in list_items(a).into_iter().rev() {
                            let item = unparen(item);
                            if item.ty() == b"identifier" && text(item) != "_" {
                                stack.push(WalkStep::Bind(text(item), None, ""));
                            }
                        }
                    }
                }
                for pre in [value, init].into_iter().flatten() {
                    stack.push(WalkStep::Node(pre));
                }
                continue;
            }
            b"parameter_declaration" | b"variadic_parameter_declaration" => {
                let ty = node.field(b"type").map_or("", |t| bare_type_name(t, src));
                for name in param_names(node, src) {
                    if name != "_" {
                        visitor.bind(name, None, ty);
                    }
                }
                continue;
            }
            b"short_var_declaration" | b"var_spec" | b"const_spec" => {
                let is_init = matches!(node.ty(), b"short_var_declaration" | b"var_spec");
                let rhs = node.field(if node.ty() == b"short_var_declaration" {
                    b"right"
                } else {
                    b"value"
                });
                let rhs_items = rhs.map(list_items).unwrap_or_default();
                let decl_ty = (node.ty() == b"var_spec")
                    .then(|| node.field(b"type"))
                    .flatten()
                    .map_or("", |t| bare_type_name(t, src));
                let names: Vec<&'a str> = if node.ty() == b"short_var_declaration" {
                    node.field(b"left")
                        .map(list_items)
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|i| {
                            let i = unparen(i);
                            (i.ty() == b"identifier").then(|| text(i))
                        })
                        .collect()
                } else {
                    spec_names(node, src)
                };
                for (i, name) in names.iter().enumerate().rev() {
                    if *name == "_" {
                        continue;
                    }
                    let rhs_i = (is_init && names.len() == rhs_items.len())
                        .then(|| rhs_items.get(i).copied())
                        .flatten()
                        .map(unparen);
                    let ty = if !decl_ty.is_empty() {
                        decl_ty
                    } else {
                        rhs_i.map_or("", |r| expr_type_name(r, src))
                    };
                    stack.push(WalkStep::Bind(name, rhs_i, ty));
                }
                if let Some(r) = rhs {
                    stack.push(WalkStep::Node(r));
                }
                continue;
            }
            b"range_clause" | b"receive_statement" => {
                let is_def = has_short_define(node);
                for item in node
                    .field(b"left")
                    .map(list_items)
                    .unwrap_or_default()
                    .into_iter()
                    .rev()
                {
                    let item = unparen(item);
                    if item.ty() == b"identifier" && text(item) != "_" {
                        if is_def {
                            stack.push(WalkStep::Bind(text(item), None, ""));
                        } else {
                            stack.push(WalkStep::AssignTarget(text(item)));
                        }
                    }
                }
                if let Some(r) = node.field(b"right") {
                    stack.push(WalkStep::Node(r));
                }
                continue;
            }
            _ => {}
        }
        if !visitor.visit(node, budget) {
            return false;
        }
        stack.extend(node.children().into_iter().rev().map(WalkStep::Node));
    }
    true
}

// Unshadowed references to outer bindings and possible router fields.
struct OuterRefs<'a> {
    src: &'a str,
    inner: ScopedNames<'a>,
    names: Vec<&'a str>,
    selectors: Vec<Node>,
}
impl<'a> ScopeVisitor<'a> for OuterRefs<'a> {
    fn push_scope(&mut self) {
        self.inner.push();
    }
    fn pop_scope(&mut self) {
        self.inner.pop();
    }
    fn bind(&mut self, name: &'a str, _: Option<Node>, _: &'a str) {
        self.inner.bind(name);
    }
    fn assign_target(&mut self, name: &'a str) {
        if !self.inner.contains(name) {
            self.names.push(name);
        }
    }
    fn visit(&mut self, n: Node, _: &mut usize) -> bool {
        match n.ty() {
            b"identifier" => self.assign_target(&self.src[n.start()..n.end()]),
            b"selector_expression" => self.selectors.push(n),
            _ => {}
        }
        true
    }
}

fn outer_refs<'a>(root: Node, src: &'a str, budget: &mut usize) -> Option<OuterRefs<'a>> {
    let mut refs = OuterRefs {
        src,
        inner: ScopedNames::with_scope(),
        names: Vec::new(),
        selectors: Vec::new(),
    };
    walk_scoped(root, src, &mut refs, budget).then_some(refs)
}

struct WrittenPkgVars<'a, 'w> {
    src: &'a str,
    locals: ScopedNames<'a>,
    written: &'w mut HashSet<&'a str>,
    addressed: Option<&'w mut HashSet<&'a str>>,
}

impl<'a> WrittenPkgVars<'a, '_> {
    fn mark_expr(&mut self, expr: Node) {
        let e = unparen(expr);
        if e.ty() == b"identifier" {
            let name = &self.src[e.start()..e.end()];
            if name != "_" && !self.locals.contains(name) {
                self.written.insert(name);
            }
        }
    }
}

impl<'a> ScopeVisitor<'a> for WrittenPkgVars<'a, '_> {
    fn push_scope(&mut self) {
        self.locals.push();
    }
    fn pop_scope(&mut self) {
        self.locals.pop();
    }
    fn bind(&mut self, name: &'a str, _: Option<Node>, _: &'a str) {
        self.locals.bind(name);
    }
    fn assign_target(&mut self, name: &'a str) {
        if !self.locals.contains(name) {
            self.written.insert(name);
        }
    }
    fn visit(&mut self, n: Node, _: &mut usize) -> bool {
        match n.ty() {
            b"assignment_statement" => {
                if let Some(left) = n.field(b"left") {
                    for item in list_items(left) {
                        self.mark_expr(item);
                    }
                }
            }
            b"inc_dec_statement" => {
                if let Some(op) = n.children().into_iter().find(|c| c.ty() != b"comment") {
                    self.mark_expr(op);
                }
            }
            b"unary_expression" => {
                if n.field(b"operator")
                    .is_some_and(|op| &self.src[op.start()..op.end()] == "&")
                {
                    if let Some(operand) = n.field(b"operand") {
                        if let Some(names) = &mut self.addressed {
                            let base = unparen(operand);
                            let name = &self.src[base.start()..base.end()];
                            if base.ty() == b"identifier" && !self.locals.contains(name) {
                                names.insert(name);
                            }
                        } else {
                            self.mark_expr(operand);
                        }
                    }
                }
            }
            _ => {}
        }
        true
    }
}

fn collect_written_pkg_vars<'a>(
    node: Node,
    src: &'a str,
    written: &mut HashSet<&'a str>,
    addressed: &mut HashSet<&'a str>,
    budget: &mut usize,
) -> bool {
    let mut v = WrittenPkgVars {
        src,
        locals: ScopedNames::with_scope(),
        written,
        addressed: Some(addressed),
    };
    walk_scoped(node, src, &mut v, budget)
}

// ---------------------------------------------------------------------------
// StripPrefix helpers pass
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct StripBinding<'a> {
    type_binding: Option<ReceiverType<'a>>,
    callable: Option<Callable<'a>>,
    slot: Option<usize>,
    ty: &'a str,
    strips: bool,
    scope: usize,
}

struct MarkStripped<'a, 's> {
    src: &'a str,
    outer: &'s ScopedNames<'a, StripBinding<'a>>,
    locals: ScopedNames<'a>,
    stripped: &'s mut [bool],
}

impl<'a> ScopeVisitor<'a> for MarkStripped<'a, '_> {
    fn push_scope(&mut self) {
        self.locals.push();
    }
    fn pop_scope(&mut self) {
        self.locals.pop();
    }
    fn bind(&mut self, name: &'a str, _: Option<Node>, _: &'a str) {
        self.locals.bind(name);
    }
    fn visit(&mut self, n: Node, _: &mut usize) -> bool {
        if n.ty() == b"identifier" {
            let name = &self.src[n.start()..n.end()];
            if !self.locals.contains(name) {
                if let Some(slot) = self.outer.current.get(name).and_then(|b| b.slot) {
                    self.stripped[slot] = true;
                }
            }
        }
        true
    }
}

fn mark_stripped_in<'a>(
    node: Node,
    src: &'a str,
    outer: &ScopedNames<'a, StripBinding<'a>>,
    stripped: &mut [bool],
    budget: &mut usize,
) -> bool {
    let mut v = MarkStripped {
        src,
        outer,
        locals: ScopedNames::default(),
        stripped,
    };
    walk_scoped(node, src, &mut v, budget)
}

/// A captured name's binding as the enclosing walk sees it: declared type
/// (empty for a function value) and whether its value may strip a prefix.
type CapturedLookup<'a, 'b> = &'b dyn Fn(&str) -> Option<StripBinding<'a>>;

struct StripParamWalk<'a, 'b> {
    src: &'a str,
    imports: &'b HashMap<&'a str, &'static str>,
    helpers: &'b StripHelpers<'a>,
    scopes: ScopedNames<'a, StripBinding<'a>>,
    stripped: Vec<bool>,
    /// Bindings the literal captures, looked up lazily in the enclosing
    /// scope chain: a local shadow wins over a same-file helper.
    captured: CapturedLookup<'a, 'b>,
}

impl<'a> StripParamWalk<'a, '_> {
    fn lookup(&self, name: &str) -> Option<StripBinding<'a>> {
        self.scopes
            .current
            .get(name)
            .copied()
            .or_else(|| (self.captured)(name))
    }

    fn callable(&self, fun: Node) -> Option<Callable<'a>> {
        self.helpers
            .callable(fun, self.src, self.imports, |name| self.lookup(name))
    }

    fn value(&self, rhs: Node) -> StripBinding<'a> {
        let rhs = unparen(rhs);
        if rhs.ty() == b"identifier" {
            if let Some(binding) = self.lookup(&self.src[rhs.start()..rhs.end()]) {
                return binding;
            }
        }
        let callable = self.callable(rhs);
        StripBinding {
            ty: expr_type_name(rhs, self.src),
            strips: callable.is_some_and(|c| self.helpers.strips_first(c)),
            callable,
            ..Default::default()
        }
    }
}

impl<'a> ScopeVisitor<'a> for StripParamWalk<'a, '_> {
    fn push_scope(&mut self) {
        self.scopes.push();
    }
    fn pop_scope(&mut self) {
        self.scopes.pop();
    }
    fn bind(&mut self, name: &'a str, rhs_i: Option<Node>, ty: &'a str) {
        let mut binding = rhs_i.map(|r| self.value(r)).unwrap_or_default();
        if !ty.is_empty() {
            binding.ty = ty;
        }
        binding.scope = self.scopes.scopes.len();
        self.scopes.insert(name, binding);
    }
    fn visit(&mut self, n: Node, budget: &mut usize) -> bool {
        if let Some((name, base)) = type_binding(n, self.src, self.imports, |name| {
            self.lookup(name)
                .map(|b| b.type_binding.unwrap_or_default())
        }) {
            self.scopes.insert(
                name,
                StripBinding {
                    type_binding: Some(base),
                    ..Default::default()
                },
            );
        }
        if n.ty() == b"assignment_statement" {
            let lhs = n.field(b"left").map(list_items).unwrap_or_default();
            let rhs = n.field(b"right").map(list_items).unwrap_or_default();
            if lhs.len() == rhs.len() {
                let values: Vec<_> = rhs.into_iter().map(|r| self.value(r)).collect();
                for (target, value) in lhs.into_iter().zip(values) {
                    let target = unparen(target);
                    if target.ty() == b"identifier" {
                        let name = &self.src[target.start()..target.end()];
                        if let Some(b) = self.scopes.current.get_mut(name) {
                            // A straight-line assignment replaces the old
                            // value. A nested branch might not execute.
                            if b.scope == self.scopes.scopes.len() {
                                *b = StripBinding {
                                    scope: b.scope,
                                    ..value
                                };
                            } else {
                                b.callable = None;
                                b.strips |= value.strips;
                                b.slot = b.slot.or(value.slot);
                            }
                        }
                    }
                }
            }
        }
        if n.ty() != b"call_expression" {
            return true;
        }
        let text = |x: Node| &self.src[x.start()..x.end()];
        if let Some(fun) = n.field(b"function").map(unparen) {
            let callee = self.callable(fun);
            let raw = call_args(n);
            let args = callee.map_or(raw.as_slice(), |c| c.operands(None, &raw).1);
            let mask = callee
                .and_then(|c| self.helpers.mask(c, args.len()))
                .or_else(|| {
                    (fun.ty() == b"identifier" && self.lookup(text(fun)).is_some_and(|b| b.strips))
                        .then_some(&[true][..])
                });
            if let Some(mask) = mask {
                for (&strips, &arg) in mask.iter().zip(args) {
                    if strips
                        && !mark_stripped_in(
                            arg,
                            self.src,
                            &self.scopes,
                            &mut self.stripped,
                            budget,
                        )
                    {
                        return false;
                    }
                }
            }
        }
        true
    }
}

fn stripped_params<'a>(
    params: &[Option<(&'a str, &'a str)>],
    body: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    helpers: &StripHelpers<'a>,
    captured: CapturedLookup<'a, '_>,
    budget: &mut usize,
) -> Option<Vec<bool>> {
    if !params.iter().any(Option::is_some) {
        return Some(vec![false; params.len()]);
    }
    let mut scopes = ScopedNames::with_scope();
    for (i, p) in params.iter().enumerate() {
        if let Some((name, ty)) = p {
            scopes.insert(
                *name,
                StripBinding {
                    slot: Some(i),
                    ty,
                    ..Default::default()
                },
            );
        }
    }
    let mut v = StripParamWalk {
        src,
        imports,
        helpers,
        scopes,
        stripped: vec![false; params.len()],
        captured,
    };
    walk_scoped(body, src, &mut v, budget).then_some(v.stripped)
}

fn func_lit_strips<'a>(
    lit: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    helpers: &StripHelpers<'a>,
    captured: CapturedLookup<'a, '_>,
    budget: &mut usize,
) -> Option<bool> {
    let (Some(params), Some(body)) = (lit.field(b"parameters"), lit.field(b"body")) else {
        return Some(false);
    };
    let slots = func_param_slots(params, src);
    Some(
        stripped_params(&slots, body, src, imports, helpers, captured, budget)?
            .into_iter()
            .any(|b| b),
    )
}

fn returns_stripping_closure<'a>(
    body: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    helpers: &StripHelpers<'a>,
    captured: CapturedLookup<'a, '_>,
    budget: &mut usize,
) -> Option<bool> {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if !charge(budget, 1) {
            return None;
        }
        if n.ty() == b"func_literal" {
            continue;
        }
        if n.ty() == b"return_statement" {
            for child in n.children() {
                for item in list_items(child) {
                    let item = unparen(item);
                    if item.ty() == b"func_literal"
                        && func_lit_strips(item, src, imports, helpers, captured, budget)?
                    {
                        return Some(true);
                    }
                }
            }
            continue;
        }
        stack.extend(n.children());
    }
    Some(false)
}

fn compute_strip_helpers<'a>(
    files: &[Source<'a>],
    mut helpers: StripHelpers<'a>,
    package: CapturedLookup<'a, '_>,
    budgets: &mut [usize],
) -> Result<StripHelpers<'a>, usize> {
    let mut funcs = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let root = file.root();
        let src = file.src;
        let text = |n: Node| &src[n.start()..n.end()];
        for decl in root.children() {
            if !matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
                continue;
            }
            let is_method = decl.ty() == b"method_declaration";
            let recv_ty = if is_method {
                recv_type_name(decl, src)
            } else {
                ""
            };
            let (Some(name), Some(params), Some(body)) = (
                decl.field(b"name"),
                decl.field(b"parameters"),
                decl.field(b"body"),
            ) else {
                continue;
            };
            let name = text(name);
            let receiver = decl
                .field(b"receiver")
                .and_then(|r| child_of_type(r, b"parameter_declaration"))
                .and_then(|p| param_names(p, src).first().copied());
            funcs.push((
                is_method,
                recv_ty,
                name,
                func_param_slots(params, src),
                body,
                receiver,
                index,
            ));
        }
    }
    // A worklist over the call relation: a function is walked again only
    // when the mask of a function it names grows. Masks only grow, so each
    // body is walked a bounded number of times; every walk is charged.
    let names: HashSet<&'a str> = funcs.iter().map(|f| f.2).collect();
    let mut callers: HashMap<&'a str, Vec<usize>> = HashMap::new();
    for (i, f) in funcs.iter().enumerate() {
        let src = files[f.6].src;
        let text = |n: Node| &src[n.start()..n.end()];
        let mut stack = vec![f.4];
        let mut named: HashSet<&'a str> = HashSet::new();
        while let Some(n) = stack.pop() {
            if !charge(&mut budgets[f.6], 1) {
                return Err(f.6);
            }
            if matches!(n.ty(), b"identifier" | b"field_identifier") {
                let t = text(n);
                if names.contains(t) && named.insert(t) {
                    callers.entry(t).or_default().push(i);
                }
                continue;
            }
            stack.extend(n.children());
        }
    }
    let mut queued = vec![true; funcs.len()];
    let mut work: Vec<usize> = (0..funcs.len()).rev().collect();
    while let Some(i) = work.pop() {
        queued[i] = false;
        let (is_method, recv_ty, name, ref slots, body, receiver, index) = funcs[i];
        let file = &files[index];
        let (src, imports) = (file.src, &file.imports);
        let captured = |n: &str| {
            (receiver == Some(n))
                .then_some(StripBinding {
                    ty: recv_ty,
                    ..Default::default()
                })
                .or_else(|| package(n))
        };
        let next = stripped_params(
            slots,
            body,
            src,
            imports,
            &helpers,
            &captured,
            &mut budgets[index],
        )
        .ok_or(index)?;
        let mut changed = false;
        if next.iter().any(|&b| b) {
            let entry = if is_method {
                helpers.method_params.entry((recv_ty, name)).or_default()
            } else {
                helpers.fn_params.entry(name).or_default()
            };
            if entry.len() < next.len() {
                entry.resize(next.len(), false);
            }
            for (k, &b) in next.iter().enumerate() {
                if b && !entry[k] {
                    entry[k] = true;
                    changed = true;
                }
            }
        }
        if changed {
            helpers.index_one(is_method, recv_ty, name);
            for &c in callers.get(name).map(Vec::as_slice).unwrap_or(&[]) {
                if !queued[c] {
                    queued[c] = true;
                    work.push(c);
                }
            }
        }
    }
    for &(is_method, recv_ty, name, _, body, receiver, index) in &funcs {
        let file = &files[index];
        let (src, imports) = (file.src, &file.imports);
        let captured = |n: &str| {
            (receiver == Some(n))
                .then_some(StripBinding {
                    ty: recv_ty,
                    ..Default::default()
                })
                .or_else(|| package(n))
        };
        if returns_stripping_closure(body, src, imports, &helpers, &captured, &mut budgets[index])
            .ok_or(index)?
        {
            if is_method {
                helpers.method_factories.insert((recv_ty, name));
            } else {
                helpers.fn_factories.insert(name);
            }
        }
    }
    helpers.index();
    Ok(helpers)
}

// ---------------------------------------------------------------------------
// Unified Resolver (single statement/expression walker + taint_params + emit)
// ---------------------------------------------------------------------------

/// Facts needed to distinguish data passed to an imported middleware
/// factory from a function value. Named receivers also qualify field writes.
#[derive(Clone, Copy, Default, Hash, PartialEq, Eq)]
enum Argument<'a> {
    #[default]
    Unknown,
    Data,
    Named(&'a str),
    Anonymous(usize),
}

impl<'a> Argument<'a> {
    fn owner(self) -> &'a str {
        match self {
            Self::Named(name) => name,
            _ => "",
        }
    }
}

#[derive(Default)]
struct WriteFacts<'a> {
    locals: ScopedNames<'a, Argument<'a>>,
    package: HashMap<&'a str, Argument<'a>>,
    data_fields: HashSet<(Argument<'a>, &'a str)>,
}

impl<'a> WriteFacts<'a> {
    fn get(&self, name: &str) -> Argument<'a> {
        self.locals
            .current
            .get(name)
            .or_else(|| self.package.get(name))
            .copied()
            .unwrap_or_default()
    }
}

struct Resolver<'a> {
    file: usize,
    owner: Option<FnKey<'a>>,
    base: usize,
    src: &'a str,
    imports: &'a HashMap<&'a str, &'static str>,
    router_fields: HashMap<&'a str, OriginId>,
    // Each bound receiver and selector path has its own rewrite and
    // middleware history, even when the field name is shared.
    field_bindings: HashMap<(BindingId, &'a str), BindingId>,
    router_members: HashMap<&'a str, Vec<(&'a str, bool)>>,
    router_layouts: ScopedNames<'a, Vec<Option<&'a str>>>,
    field_origins: HashMap<(BindingId, &'a str), OriginId>,
    holder_params: HashMap<HolderSlot<'a>, HolderParam<'a>>,
    holder_links: Vec<(OriginId, OriginId)>,
    // The same helper can be called with unrelated owners. Substitute
    // its incoming fields at the particular call that consumed them.
    holder_inputs: HashMap<(usize, OriginId), OriginId>,
    pending_holder_fields: Vec<HolderUpdates<'a>>,
    replaced_fields: HashSet<(BindingId, &'a str)>,
    pointer_fields: HashMap<(BindingId, &'a str), FieldAccess>,
    last_field_write: HashMap<&'a str, OriginId>,
    field_sources: HashMap<OriginId, Vec<(OriginId, bool)>>,
    possible_inputs: Vec<(OriginId, OriginId)>,
    embedded_routers: HashMap<&'a str, &'static str>,
    pkg_vars: HashSet<&'a str>,
    helpers: StripHelpers<'a>,
    mounted: mounts::Factories<'a>,
    origins: Vec<Origin>,
    bindings: Vec<Binding<'a>>,
    scopes: Vec<Scope>,
    /// Visible variable and the depth of the scope that declared it.
    names: ScopedNames<'a, (BindingId, usize)>,
    param_origins: HashMap<(&'a str, &'a str, usize), OriginId>,
    /// Reads not consumed by a tracked assignment, keyed by syntax position.
    callable_reads: HashMap<usize, FnKey<'a>>,
    // A conditional write or a closure can change the function called
    // through this variable. Other copies keep their own bindings.
    uncertain_values: Vec<(BindingId, FnKey<'a>)>,
    uncertain_calls: HashSet<BindingId>,
    declares_new: bool,
    /// Declared types of package variables, for closures that capture them.
    pkg_var_types: HashMap<&'a str, &'a str>,
    /// Package-level variables whose initializer or any write may give them
    /// a stripping middleware, classified like field writes, file-wide.
    strip_pkg_vars: HashSet<&'a str>,
    /// Current nesting of `eval_may_strip`.
    strip_depth: usize,
    param_args: HashMap<(&'a str, &'a str, usize), Vec<Binding<'a>>>,
    method_param_targets: HashSet<(&'a str, usize)>,
    rewritten_decls: HashSet<usize>,
    mw_edges: Vec<(BindingId, BindingId)>,
    mw_use_observers: HashMap<BindingId, Vec<OriginId>>,
    factories: HashMap<usize, MiddlewareFactory>,
    factory_uses: HashMap<usize, Vec<OriginId>>,
    installed_strip: HashSet<OriginId>,
    // A closure calling a variable that holds a method value can see
    // receivers assigned after its declaration.
    captured_uses: HashMap<BindingId, (OriginId, Vec<OriginId>)>,
    literal_routers: HashMap<usize, Binding<'a>>,
    next_region: usize,
    /// Writes of `write_state`: the variable and its state before the write.
    write_log: Vec<(BindingId, Binding<'a>)>,
    field_log: Vec<((BindingId, &'a str), OriginId)>,
    /// Provenance nodes of every binding state, oldest first.
    chain_nodes: Vec<ChainNode>,
    /// Captured handler reads, each referring only to earlier reads.
    handler_captures: Vec<HandlerCapture<'a>>,
    /// Seeds of `Route`/`Group` callbacks waiting for `EnterCallback`.
    pending_callbacks: Vec<Option<(Binding<'a>, Option<BindingId>)>>,
    candidates: Vec<Candidate<'a>>,
    spans: Vec<(usize, usize)>,
    fn_depth: usize,
    // The active file spends its own remaining allowance across all passes.
    budget: usize,
    remaining: Vec<usize>,
}

impl<'a> Resolver<'a> {
    // A tree's nodes and byte spans are file-local. Only internal keys that
    // outlive a walk (e.g. captured declarations) use package-wide offsets.
    fn select(&mut self, index: usize, file: &'a Source<'a>) {
        self.remaining[self.file] = self.budget;
        self.file = index;
        self.budget = self.remaining[index];
        self.base = file.base;
        self.src = file.src;
        self.imports = &file.imports;
    }

    fn text(&self, n: Node) -> &'a str {
        &self.src[n.start()..n.end()]
    }

    fn new_origin(&mut self, framework: &'static str, mountable: bool, unplaced: bool) -> OriginId {
        let id = self.origins.len();
        let region = self.current_region();
        self.origins.push(Origin {
            framework,
            mountable,
            unplaced,
            region,
            ..Default::default()
        });
        id
    }

    // Give a new pointee its own storage. Copying the pointer keeps this
    // owner even after the variable that first held it is reassigned.
    fn bind_pointee(&mut self, b: &mut Binding<'a>) {
        if matches!(b.holder, Holder::Pointer) && self.router_members.contains_key(b.type_name) {
            b.holder = Holder::Alias(self.bindings.len());
            self.bindings
                .push(Binding::unknown(true, b.type_name, b.fn_depth));
        }
    }

    fn new_binding(&mut self, mut b: Binding<'a>) -> BindingId {
        self.bind_pointee(&mut b);
        b.strip_ever = b.strip_mw;
        self.link_chain(&mut b);
        let id = self.bindings.len();
        self.bindings.push(b);
        id
    }

    fn push_scope(&mut self, is_fn: bool) {
        if is_fn {
            self.fn_depth += 1;
        }
        let region = self.current_region();
        let literal = if is_fn {
            None
        } else {
            self.scopes.last().and_then(|s| s.literal)
        };
        self.names.push();
        self.router_layouts.push();
        self.scopes.push(Scope {
            literal,
            loop_start: self.scopes.last().and_then(|s| s.loop_start),
            region,
        });
        if is_fn {
            self.open_region();
        }
    }

    fn current_region(&self) -> usize {
        self.scopes.last().map_or(0, |s| s.region)
    }

    /// Gives the innermost scope a fresh region.
    fn open_region(&mut self) {
        self.next_region += 1;
        let region = self.next_region;
        if let Some(top) = self.scopes.last_mut() {
            top.region = region;
        }
    }

    fn pop_scope(&mut self, is_fn: bool) {
        self.names.pop();
        self.router_layouts.pop();
        self.scopes.pop();
        if is_fn {
            self.fn_depth -= 1;
        }
    }

    fn declare(&mut self, name: &'a str, bid: BindingId) {
        if name != "_" {
            self.names.insert(name, (bid, self.scopes.len()));
        }
    }

    fn visible(&self, name: &str) -> Option<(BindingId, usize)> {
        #[cfg(test)]
        tests::LOOKUP_PROBES.set(tests::LOOKUP_PROBES.get() + 1);
        self.names.current.get(name).copied()
    }

    fn lookup_id(&self, name: &str) -> Option<BindingId> {
        self.visible(name).map(|(id, _)| id)
    }

    /// Whether a write that comes later in the source can still change the
    /// value a read of `bid` sees here: `bid`, or a binding it was copied
    /// from, belongs to an enclosing function or was declared before a loop
    /// that is open here. Otherwise a read takes the value as it stands.
    fn later_writes_reach(&self, bid: BindingId) -> bool {
        let Some(n) = self.bindings[bid]
            .chain
            .and_then(|c| self.chain_nodes.get(c))
        else {
            return true;
        };
        let last_loop = self.scopes.last().and_then(|s| s.loop_start);
        n.min_fn_depth < self.fn_depth || last_loop.is_some_and(|ls| ls > n.min_decl)
    }

    /// Gives a new binding state its provenance node, from its source's node.
    fn link_chain(&mut self, b: &mut Binding<'a>) {
        let parent = b
            .source_binding
            .and_then(|s| self.bindings.get(s))
            .and_then(|p| p.chain);
        let (min_decl, min_fn_depth) = parent
            .and_then(|p| self.chain_nodes.get(p))
            .map_or((b.decl_start, b.fn_depth), |p| {
                (p.min_decl.min(b.decl_start), p.min_fn_depth.min(b.fn_depth))
            });
        b.chain = Some(self.chain_nodes.len());
        self.chain_nodes.push(ChainNode {
            decl: b.decl_start,
            min_decl,
            min_fn_depth,
            parent,
        });
    }

    fn is_local_declared(&self, name: &str) -> bool {
        self.visible(name).is_some_and(|(_, depth)| depth > 1)
    }

    fn is_declared(&self, name: &str) -> bool {
        self.lookup_id(name).is_some() || self.pkg_vars.contains(name)
    }

    fn eval_string(&self, node: Node) -> Option<String> {
        eval_go_string(
            node,
            self.src,
            &|name| {
                let bid = self.lookup_id(name)?;
                self.bindings[bid].const_val.clone()
            },
            0,
        )
    }

    fn field_router(&mut self, node: Node) -> Option<(Option<BindingId>, OriginId)> {
        let sel = unparen(node);
        if sel.ty() != b"selector_expression" {
            return None;
        }
        let field = self.text(sel.field(b"field")?);
        let &shared = self.router_fields.get(field)?;
        if let Some((root, id)) = self.field_binding(sel) {
            let parent = self.bindings[id].source_binding?;
            let oid = self.field_origin(parent, field, shared);
            // The field itself belongs to the original pointer. A read
            // through a copy also depends on that copy not being replaced.
            let watch = if matches!(self.bindings[root].holder, Holder::Alias(_)) {
                let mut alias = Binding::unknown(true, "", self.bindings[root].fn_depth);
                alias.decl_start = self.bindings[root].decl_start;
                alias.source_binding = Some(id);
                self.new_binding(alias)
            } else {
                id
            };
            return Some((Some(watch), oid));
        }
        // A package variable may have no local binding.
        let mut base = receiver_base(sel.field(b"operand")?, self.src);
        while base.ty() == b"selector_expression" {
            base = receiver_base(base.field(b"operand")?, self.src);
        }
        if base.ty() != b"identifier" || !self.pkg_vars.contains(self.text(base)) {
            return None;
        }
        Some((None, shared))
    }

    fn new_field_origin(&mut self, shared: OriginId) -> OriginId {
        let info = &self.origins[shared];
        let oid = self.new_origin(info.framework, info.mountable, true);
        self.origins[oid].field_group = Some(shared);
        oid
    }

    fn field_origin(&mut self, owner: BindingId, field: &'a str, shared: OriginId) -> OriginId {
        if let Some(&oid) = self.field_origins.get(&(owner, field)) {
            // Only a write through a different pointer could change this
            // read. Defer that choice until we know the caller's owners.
            if let Some(&last) = self.last_field_write.get(field).filter(|&&n| n > oid) {
                if let Some(access) = self.pointer_fields.get(&(owner, field)) {
                    if let Some(&(read, previous)) = access.reads.last() {
                        if read > last && previous == oid {
                            return read;
                        }
                    }
                    let read = self.new_field_origin(shared);
                    self.pointer_fields
                        .entry((owner, field))
                        .or_default()
                        .reads
                        .push((read, oid));
                    return read;
                }
            }
            return oid;
        }
        let oid = self.new_field_origin(shared);
        self.field_origins.insert((owner, field), oid);
        oid
    }

    fn holder_id(&self, root: BindingId) -> BindingId {
        match self.bindings[root].holder {
            Holder::Alias(id) => id,
            _ => root,
        }
    }

    // Taking a holder's address or dereferencing it leaves the pointer
    // stored in its router field unchanged. Do not unwrap arbitrary calls.
    fn holder_operand(&self, mut value: Node) -> Option<BindingId> {
        value = unparen(value);
        while value.ty() == b"unary_expression" {
            if !matches!(self.text(value.field(b"operator")?), "&" | "*") {
                return None;
            }
            value = unparen(value.field(b"operand")?);
        }
        if value.ty() != b"identifier" {
            return None;
        }
        self.lookup_id(self.text(value))
    }

    // A pointer to a struct reaches all its fields. A copied struct only
    // shares the fields that are themselves pointers. Reserve work for each
    // projected origin and its links before expanding wide struct types.
    fn holder_fields(
        &mut self,
        ty: &'a str,
        owner: Option<BindingId>,
        by_pointer: bool,
    ) -> Option<FieldValues<'a>> {
        let members = self.router_members.get(ty)?;
        const WORK_PER_FIELD: usize = 128;
        if !charge(
            &mut self.budget,
            members.len().saturating_mul(WORK_PER_FIELD),
        ) {
            return None;
        }
        let mut fields = Vec::with_capacity(members.len());
        for (name, pointer) in members.clone() {
            if !pointer && !by_pointer {
                continue;
            }
            let shared = self.router_fields[name];
            let oid = match owner {
                Some(id) => self.field_origin(id, name, shared),
                None => self.new_field_origin(shared),
            };
            fields.push((name, oid));
        }
        Some(fields)
    }

    fn register_holder(&mut self, key: HolderSlot<'a>, ty: &'a str, by_pointer: bool) -> bool {
        if !self.router_members.contains_key(ty) {
            return true;
        }
        let Some(fields) = self.holder_fields(ty, None, by_pointer) else {
            return false;
        };
        self.holder_params.insert(
            key,
            HolderParam {
                ty,
                fields,
                called: false,
                by_pointer,
                pointer: None,
                callers: Vec::new(),
            },
        );
        true
    }

    fn bind_holder(&mut self, key: HolderSlot<'a>, id: BindingId) {
        let id = self.holder_id(id);
        if let Some(param) = self.holder_params.get_mut(&key) {
            if param.by_pointer {
                param.pointer = Some(id);
            }
            for &(field, oid) in &param.fields {
                self.field_origins.insert((id, field), oid);
                if param.by_pointer {
                    self.pointer_fields.entry((id, field)).or_default();
                }
            }
        }
    }

    // Record the declared order once, in the scope that owns the type.
    // Each grouped name takes a slot. An embedded field takes one too.
    fn declare_router_layout(&mut self, spec: Node) {
        let (Some(name), Some(ty)) = (spec.field(b"name"), spec.field(b"type")) else {
            return;
        };
        let name = self.text(name);
        if !self.router_members.contains_key(name) {
            return;
        }
        let mut order = Vec::new();
        if let Some(list) = child_of_type(ty, b"field_declaration_list") {
            for field in list.children() {
                if field.ty() != b"field_declaration" {
                    continue;
                }
                let start = order.len();
                for id in field.children() {
                    if id.ty() == b"field_identifier" {
                        order.push(Some(self.text(id)));
                    }
                }
                if order.len() == start {
                    order.push(None);
                }
            }
        }
        self.router_layouts.insert(name, order);
    }

    // A literal is new storage, but an initializer can name an existing
    // router. Only a direct binding or selector proves that identity.
    fn literal_fields(
        &mut self,
        ty: &'a str,
        expr: Node,
        by_pointer: bool,
    ) -> Option<FieldValues<'a>> {
        let fields = self.holder_fields(ty, None, by_pointer)?;
        let mut value = unparen(expr);
        if value.ty() == b"unary_expression"
            && value
                .field(b"operator")
                .is_some_and(|op| self.text(op) == "&")
        {
            value = unparen(value.field(b"operand")?);
        }
        if let Some(body) = value
            .field(b"body")
            .filter(|_| value.ty() == b"composite_literal")
        {
            let mut initial = HashMap::new();
            let mut positional = Vec::new();
            for item in body.children() {
                if item.ty() == b"keyed_element" {
                    if let Some((name, source)) = keyed_operands(item) {
                        initial.insert(self.text(name), source);
                    }
                } else if item.ty() == b"literal_element" {
                    positional.push(item);
                }
            }
            if !positional.is_empty() && initial.is_empty() {
                if let Some(slots) = self
                    .router_layouts
                    .current
                    .get(ty)
                    .filter(|s| s.len() == positional.len())
                {
                    for (&name, item) in slots.iter().zip(positional) {
                        if let Some(name) = name {
                            initial.insert(name, literal_operand(item));
                        }
                    }
                }
            }
            for &(name, target) in &fields {
                if let Some(src) = initial.get(name).and_then(|&node| self.direct_origin(node)) {
                    self.copy_field(target, src);
                }
            }
        }
        Some(fields)
    }

    fn copy_field(&mut self, target: OriginId, src: OriginId) {
        self.holder_links.extend([(target, src), (src, target)]);
        self.field_sources.insert(target, vec![(src, false)]);
    }

    fn pass_holder(
        &mut self,
        site: usize,
        key: HolderSlot<'a>,
        arg: Operand,
        updates: &mut HolderUpdates<'a>,
    ) -> bool {
        let Some(param) = self.holder_params.get(&key) else {
            return true;
        };
        let ty = param.ty;
        let by_pointer = param.by_pointer;
        let owner = match arg {
            Operand::Expr(node) => self.holder_operand(node).map(|id| self.holder_id(id)),
            Operand::Saved(id) => Some(id),
        };
        let fields = if let Some(id) = owner {
            let actual_ty = self.bindings[id].type_name;
            if !actual_ty.is_empty() && self.helpers.canonical_type(actual_ty) != ty {
                return true;
            }
            self.holder_fields(ty, owner, by_pointer)
        } else if let Operand::Expr(node) = arg {
            if self.helpers.canonical_type(expr_type_name(node, self.src)) != ty {
                return true;
            }
            self.literal_fields(ty, node, by_pointer)
        } else {
            return true;
        };
        let Some(fields) = fields else {
            return false;
        };
        // All operands must read the pre-call fields. Two pointers to one
        // object share a single outgoing slot, even for receiver calls.
        let caller = owner.filter(|_| by_pointer).map(|owner| {
            let mut outputs = Vec::with_capacity(fields.len());
            for &(field, _) in &fields {
                let output = updates
                    .entry((owner, field))
                    .or_insert_with(|| self.new_field_origin(self.router_fields[field]));
                outputs.push(*output);
            }
            HolderCall {
                owner,
                site,
                outputs,
            }
        });
        if let Some(param) = self.holder_params.get_mut(&key) {
            param.called = true;
            param.callers.extend(caller);
            for (&(_, formal), (_, actual)) in param.fields.iter().zip(fields) {
                self.holder_inputs.insert((site, formal), actual);
                self.holder_links.push((formal, actual));
            }
        }
        true
    }

    // Router origins and holder fields must read the same pre-call
    // operands. Publish pointer writes only after every operand was read.
    fn forward(
        &mut self,
        site: usize,
        target: Callable<'a>,
        recv: Option<Node>,
        args: &[Node],
        consumed: &mut [bool],
        updates: &mut HolderUpdates<'a>,
    ) -> bool {
        if !target.framework.is_empty() {
            return true;
        }
        let (ty, name) = target.key;
        let owner = if target.receiver == Receiver::Free {
            ""
        } else if self.helpers.has_own_method(ty, name) {
            let actual = target
                .saved()
                .map(Operand::Saved)
                .or_else(|| recv.map(Operand::Expr));
            if let Some(actual) = actual {
                if !self.pass_holder(site, (target.key, None), actual, updates) {
                    return false;
                }
            }
            ty
        } else {
            // Unknown or promoted methods retain the shared verdict.
            // Never associate their receivers with a particular holder.
            "*"
        };
        if owner != "*" && !self.factory_arguments(target.key, site, args) {
            return false;
        }
        for (slot, &arg) in args.iter().enumerate() {
            if !self.pass_holder(
                site,
                ((owner, name), Some(slot)),
                Operand::Expr(arg),
                updates,
            ) {
                return false;
            }
            let key = (owner, name, slot);
            let tracked = if owner == "*" {
                self.method_param_targets.contains(&(name, slot))
            } else {
                self.param_origins.contains_key(&key)
            };
            if !tracked {
                continue;
            }
            if !charge(&mut self.budget, 1) {
                return false;
            }
            let value = self.router_argument(arg).map_or_else(
                || Binding::unknown(true, "", self.fn_depth),
                |(binding, _)| binding,
            );
            // A router can be written into a holder field by this call.
            // Keep the actual for that site, even if other callers use a
            // different router in the same slot.
            if !self.holder_params.is_empty() {
                if let Some(&formal) = self.param_origins.get(&key) {
                    let actual = if value.kind != BindingKind::Known || !value.prefix.is_empty() {
                        // An unknown write cannot leave a bare field route.
                        let unknown = self.new_origin("", false, true);
                        self.installed_strip.insert(unknown);
                        unknown
                    } else {
                        value
                            .origin
                            .unwrap_or_else(|| self.new_origin(value.framework, false, false))
                    };
                    self.holder_inputs.insert((site, formal), actual);
                }
            }
            // Passing a mux to a known helper can leave placement open.
            // Unlike an opaque escape, it still has a tracked parameter.
            if let Some(oid) = value.origin.filter(|_| value.framework == "http") {
                self.origins[oid].unplaced = true;
            }
            // A shared method-name slot has no unique formal to carry
            // middleware back to this instance.
            if owner == "*" {
                if let Some(oid) = value.origin.filter(|&id| self.mounted.is_alias(id)) {
                    self.origins[oid].escaped = true;
                }
            }
            self.param_args.entry(key).or_default().push(value);
            consumed[slot] = true;
        }
        true
    }

    // Intern one binding per field along the path. A closure writing an
    // intermediate holder then invalidates all descendants through the
    // same chains used for ordinary variables and groups.
    fn field_binding(&mut self, mut node: Node) -> Option<(BindingId, BindingId)> {
        let mut path = Vec::new();
        while node.ty() == b"selector_expression" {
            if !charge(&mut self.budget, 1) {
                return None;
            }
            path.push(node.field(b"field")?);
            node = receiver_base(node.field(b"operand")?, self.src);
        }
        if node.ty() != b"identifier" {
            return None;
        }
        let root = self.lookup_id(self.text(node))?;
        let mut parent = self.holder_id(root);
        for field in path.into_iter().rev() {
            let key = (parent, self.text(field));
            parent = if let Some(&id) = self.field_bindings.get(&key) {
                id
            } else {
                let mut b = Binding::unknown(true, "", self.bindings[parent].fn_depth);
                b.source_binding = Some(parent);
                b.decl_start = self.base + field.start();
                let id = self.new_binding(b);
                self.field_bindings.insert(key, id);
                id
            };
        }
        Some((root, parent))
    }

    fn field_value(&mut self, node: Node) -> Option<Binding<'a>> {
        let (id, oid) = self.field_router(node)?;
        let mut b = Binding::known(
            String::new(),
            Some(oid),
            self.origins[oid].framework,
            true,
            "",
            self.fn_depth,
        );
        b.source_binding = id;
        b.chain = b.source_binding.and_then(|id| self.bindings[id].chain);
        Some(b)
    }

    fn package_strip_binding(&self, name: &str) -> Option<StripBinding<'a>> {
        let strips = self.strip_pkg_vars.contains(name);
        let ty = self.pkg_var_types.get(name).copied();
        (strips || ty.is_some() || self.pkg_vars.contains(name)).then_some(StripBinding {
            ty: ty.unwrap_or(""),
            callable: self
                .lookup_id(name)
                .and_then(|id| self.bindings[id].callable),
            strips,
            ..Default::default()
        })
    }

    fn callable(&self, fun: Node) -> Option<Callable<'a>> {
        self.helpers.callable(fun, self.src, self.imports, |name| {
            if let Some(id) = self.lookup_id(name) {
                let b = &self.bindings[id];
                return Some(StripBinding {
                    ty: b.type_name,
                    type_binding: b.type_binding,
                    callable: b.callable,
                    ..Default::default()
                });
            }
            self.package_strip_binding(name)
        })
    }

    /// Go evaluates a method value's receiver at the assignment. A value
    /// receiver saves a copy of the fields. A pointer receiver keeps the
    /// original storage, including writes made through another pointer.
    fn save_callable(&mut self, expr: Node, b: &mut Binding<'a>) -> Option<()> {
        let Some(mut target) = self.callable(expr) else {
            return Some(());
        };
        let (ty, name) = target.key;
        if target.receiver == Receiver::Bound {
            let recv = unparen(expr.field(b"operand")?);
            if let Some(param) = self.holder_params.get(&(target.key, None)) {
                let pointer = param.by_pointer;
                let owner = self.holder_operand(recv).map(|id| self.holder_id(id));
                let saved = match (pointer, owner) {
                    (true, Some(id)) => id,
                    _ => {
                        let fields = if owner.is_some() {
                            self.holder_fields(ty, owner, false)?
                        } else {
                            self.literal_fields(ty, recv, pointer)?
                        };
                        let id = self.new_binding(Binding::unknown(true, ty, self.fn_depth));
                        self.store_fields(id, fields);
                        id
                    }
                };
                target.receiver = Receiver::Saved(saved);
            } else if !self.helpers.has_own_method(ty, name)
                && (registration(name).is_some()
                    || matches!(name, "Mount" | "Group" | "Route" | "With")
                    || is_self_serve_method(name))
            {
                if let Some((router, _)) = self.resolve_receiver(recv) {
                    if router.kind == BindingKind::Known && !router.framework.is_empty() {
                        target.framework = router.framework;
                        target.receiver = Receiver::Saved(self.new_binding(router));
                    }
                }
            }
        }
        b.callable = Some(target);
        Some(())
    }

    /// Whether `expr` may be a stripping middleware. Nested at most
    /// `MAX_STRIP_DEPTH` deep; past that the answer is "may strip" (strict).
    fn eval_may_strip(&mut self, expr: Node) -> Option<bool> {
        if self.strip_depth >= MAX_STRIP_DEPTH {
            return charge(&mut self.budget, 1).then_some(true);
        }
        self.strip_depth += 1;
        let out = self.eval_may_strip_at(expr);
        self.strip_depth -= 1;
        out
    }

    fn eval_may_strip_at(&mut self, expr: Node) -> Option<bool> {
        let expr = unparen(expr);
        Some(match expr.ty() {
            // `r.Use(mws...)`: the spread slice.
            b"variadic_argument" => {
                let inner = expr.children().into_iter().find(|c| c.ty() != b"...");
                match inner {
                    Some(i) => self.eval_may_strip(i)?,
                    None => false,
                }
            }
            // A slice literal of middleware: any element that may strip.
            b"composite_literal" => {
                let mut any = false;
                if let Some(body) = expr.field(b"body") {
                    for el in body.children() {
                        let v = unparen(if el.ty() == b"literal_element" {
                            el.children().into_iter().next().unwrap_or(el)
                        } else {
                            el
                        });
                        if !charge(&mut self.budget, 1) {
                            return None;
                        }
                        // Nested literals are not followed: no recursion.
                        if matches!(
                            v.ty(),
                            b"{" | b"}" | b"," | b"literal_value" | b"composite_literal"
                        ) {
                            continue;
                        }
                        if self.eval_may_strip(v)? {
                            any = true;
                            break;
                        }
                    }
                }
                any
            }
            b"selector_expression" => self.callable(expr).is_some_and(|c| {
                if c.key.0.is_empty() {
                    self.helpers.field_strips("", c.key.1)
                } else {
                    self.helpers.strips_first(c)
                }
            }),
            b"func_literal" => {
                let mut budget = self.budget;
                let lookups = std::cell::Cell::new(0usize);
                let strips = {
                    let this = &*self;
                    let lookups = &lookups;
                    let captured = |name: &str| -> Option<StripBinding<'a>> {
                        lookups.set(lookups.get() + 1);
                        if let Some(bid) = this.lookup_id(name) {
                            let b = &this.bindings[bid];
                            // A deferred read with no classified target keeps
                            // the existing conservative strip summary. A saved
                            // callable or a typed binding is more specific.
                            if b.callable.is_none()
                                && b.type_binding.is_none()
                                && b.type_name.is_empty()
                                && !b.strip_mw
                                && this.helpers.fn_params.contains_key(name)
                            {
                                return None;
                            }
                            return Some(StripBinding {
                                ty: b.type_name,
                                type_binding: b.type_binding,
                                strips: b.strip_mw,
                                callable: b.callable,
                                ..Default::default()
                            });
                        }
                        this.package_strip_binding(name)
                    };
                    func_lit_strips(
                        expr,
                        this.src,
                        this.imports,
                        &this.helpers,
                        &captured,
                        &mut budget,
                    )
                };
                self.budget = budget;
                // One budget unit per captured-name lookup.
                if !charge(&mut self.budget, lookups.get()) {
                    return None;
                }
                strips?
            }
            b"call_expression" => {
                if one_arg_strip_prefix(expr, self.src, |n| self.is_local_declared(n)) {
                    return Some(true);
                }
                // `append(mws, stripAPI)`: the slice holds what is appended.
                if expr.field(b"function").map(unparen).is_some_and(|f| {
                    f.ty() == b"identifier"
                        && self.text(f) == "append"
                        && !self.is_declared("append")
                }) {
                    for a in call_args(expr) {
                        if !charge(&mut self.budget, 1) {
                            return None;
                        }
                        if self.eval_may_strip(a)? {
                            return Some(true);
                        }
                    }
                    return Some(false);
                }
                if let Some(fun) = expr.field(b"function").map(unparen) {
                    let factory = match fun.ty() {
                        b"identifier" => {
                            let name = self.text(fun);
                            let Some(id) = self.lookup_id(name) else {
                                return Some(self.helpers.fn_factories.contains(name));
                            };
                            self.bindings[id].factory.as_deref()
                        }
                        b"func_literal" => self.factories.get(&(self.base + fun.start())),
                        b"selector_expression" => {
                            if self
                                .callable(fun)
                                .is_some_and(|c| self.helpers.has_method_factory(c.key.0, c.key.1))
                            {
                                return Some(true);
                            }
                            None
                        }
                        _ => None,
                    };
                    if let Some(factory) = factory {
                        if !charge(&mut self.budget, factory.reads.len()) {
                            return None;
                        }
                        return Some(
                            factory.strips
                                || factory.reads.iter().any(|&id| self.bindings[id].strip_mw),
                        );
                    }
                }
                false
            }
            b"identifier" => {
                let name = self.text(expr);
                // A package variable: its initializer or any write in the
                // file, with no ordering.
                if !self.is_local_declared(name) && self.strip_pkg_vars.contains(name) {
                    true
                } else if let Some(bid) = self.lookup_id(name) {
                    self.bindings[bid].strip_mw
                } else {
                    self.helpers
                        .fn_params
                        .get(name)
                        .is_some_and(|mask| mask.iter().any(|&b| b))
                }
            }
            _ => false,
        })
    }

    fn read_handler(&mut self, id: BindingId) -> Handler<'a> {
        let b = &self.bindings[id];
        if b.fn_depth >= self.fn_depth
            || !matches!(b.handler, Handler::Named(..) | Handler::Captured(_))
        {
            return b.handler;
        }
        let index = self.handler_captures.len();
        self.handler_captures.push(HandlerCapture {
            binding: id,
            state: b.chain,
            target: b.handler,
        });
        Handler::Captured(index)
    }

    fn handler_value(&mut self, expr: Node) -> Handler<'a> {
        let expr = unparen(expr);
        match expr.ty() {
            b"identifier" => {
                let name = self.text(expr);
                if matches!(name, "_" | "nil") {
                    return Handler::Invalid;
                }
                if let Some(id) = self.lookup_id(name) {
                    if self.bindings[id].local {
                        return self.read_handler(id);
                    }
                }
                Handler::Named(name, ("", name))
            }
            b"selector_expression" => {
                if let Some(target) = self.callable(expr).filter(|c| {
                    c.receiver == Receiver::Bound && self.helpers.has_own_method(c.key.0, c.key.1)
                }) {
                    Handler::Named(self.text(expr), target.key)
                } else {
                    Handler::Unknown
                }
            }
            b"func_literal" | b"call_expression" => Handler::Inline,
            b"index_expression"
            | b"type_assertion_expression"
            | b"type_instantiation_expression" => Handler::Unknown,
            // Dereferencing a function pointer or receiving a callable
            // from a channel does not identify a particular function.
            b"unary_expression"
                if expr
                    .field(b"operator")
                    .is_some_and(|op| matches!(self.text(op), "*" | "<-")) =>
            {
                Handler::Unknown
            }
            _ => Handler::Invalid,
        }
    }

    fn handler_operand(&self, arg: Node, handle: bool) -> Option<Node> {
        if !handle {
            return Some(unparen(arg));
        }
        // Handle accepts handler objects and factories. Only a HandlerFunc
        // conversion exposes the function passed to it.
        let call = unparen(arg);
        if call.ty() == b"call_expression" {
            if let Some(fun) = call.field(b"function").map(unparen) {
                let conversion = match fun.ty() {
                    b"identifier" => {
                        self.text(fun) == "HandlerFunc" && !self.is_declared("HandlerFunc")
                    }
                    b"selector_expression" => {
                        fun.field(b"field")
                            .is_some_and(|f| self.text(f) == "HandlerFunc")
                            && fun.field(b"operand").is_some_and(|p| {
                                p.ty() == b"identifier"
                                    && !self.is_local_declared(self.text(p))
                                    && framework_of(self.text(p), self.imports) == "http"
                            })
                    }
                    _ => false,
                };
                if conversion {
                    if let [inner] = call_args(call).as_slice() {
                        return Some(unparen(*inner));
                    }
                }
            }
        }
        None
    }

    // Snapshot pointer fields alongside the other right-hand values, before
    // any left-hand side is written. The copy has its own rewrite chain.
    fn eval_assignment(
        &mut self,
        expr: Node,
    ) -> Option<(Binding<'a>, Option<BindingId>, FieldValues<'a>)> {
        let (mut b, source) = self.eval_value(expr)?;
        if b.callable.is_some() {
            self.callable_reads
                .remove(&(self.base + unparen(expr).start()));
        }
        let mut fields = Vec::new();
        if self.router_members.contains_key(b.type_name) {
            if source.is_none() {
                fields = self.literal_fields(b.type_name, expr, true)?;
            } else if matches!(b.holder, Holder::Value) {
                fields =
                    self.holder_fields(b.type_name, source.map(|id| self.holder_id(id)), false)?;
                b.source_binding = None;
            }
        }
        Some((b, source, fields))
    }

    fn note_field_write(&mut self, owner: BindingId, field: &'a str, value: OriginId) {
        if let Some(access) = self.pointer_fields.get_mut(&(owner, field)) {
            self.replaced_fields.insert((owner, field));
            access.writes.push(value);
            self.last_field_write.insert(field, value);
        }
    }

    fn store_field(&mut self, owner: BindingId, field: &'a str, value: OriginId) {
        let key = (owner, field);
        if let Some(previous) = self.field_origins.insert(key, value) {
            self.field_log.push((key, previous));
        }
    }

    fn store_fields(&mut self, owner: BindingId, values: FieldValues<'a>) {
        let owner = self.holder_id(owner);
        for (field, oid) in values {
            self.store_field(owner, field, oid);
        }
    }

    fn eval_value(&mut self, expr: Node) -> Option<(Binding<'a>, Option<BindingId>)> {
        let expr = unparen(expr);
        let depth = self.fn_depth;
        // Only the builtin new(T) allocates the named holder. A function
        // or variable called new supplies no evidence about its result.
        if expr.ty() == b"call_expression"
            && expr
                .field(b"function")
                .map(unparen)
                .is_some_and(|f| f.ty() == b"identifier" && self.text(f) == "new")
            && !self.declares_new
            && !self.is_declared("new")
        {
            if let [arg] = call_args(expr).as_slice() {
                let ty = self.text(*arg);
                if matches!(arg.ty(), b"identifier" | b"type_identifier") && !self.is_declared(ty) {
                    let mut b = Binding::unknown(true, ty, depth);
                    b.holder = Holder::Pointer;
                    return Some((b, None));
                }
            }
        }
        if expr.ty() == b"unary_expression" {
            if let Some(id) = self.holder_operand(expr) {
                if self.bindings[id].mux_value && self.text(expr.field(b"operator")?) == "&" {
                    let mut b = self.bindings[id].clone();
                    b.mux_value = false;
                    b.source_binding = Some(id);
                    return Some((b, Some(id)));
                }
                let ty = self.bindings[id].type_name;
                if self.router_members.contains_key(ty) {
                    let mut b = Binding::unknown(true, ty, depth);
                    if self.text(expr.field(b"operator")?) == "&" {
                        b.holder = Holder::Alias(self.holder_id(id));
                    }
                    return Some((b, Some(id)));
                }
            }
        }
        if self.router_step(expr).is_some() {
            return Some(
                self.resolve_receiver(expr)
                    .unwrap_or_else(|| (Binding::unknown(true, "", depth), None)),
            );
        }
        if let Some((fw, mountable)) =
            constructor_framework(expr, self.src, self.imports, |n| self.is_local_declared(n))
        {
            let oid = self.new_origin(fw, mountable, false);
            self.origins[oid].constructed = true;
            return Some((
                Binding::known(
                    String::new(),
                    Some(oid),
                    fw,
                    true,
                    expr_type_name(expr, self.src),
                    depth,
                ),
                None,
            ));
        }
        if let Some(b) = self.field_value(expr) {
            return Some((b, None));
        }
        if expr.ty() == b"identifier" {
            let name = self.text(expr);
            if let Some(src_id) = self.lookup_id(name) {
                let mut b = self.bindings[src_id].clone();
                if self.later_writes_reach(src_id) {
                    b.callable_source.get_or_insert(src_id);
                }
                if !matches!(b.holder, Holder::Value) {
                    b.holder = Holder::Alias(self.holder_id(src_id));
                }
                b.handler = self.read_handler(src_id);
                // As in the Go implementation, a variable copied from a
                // constant is not a constant: its path is not followed.
                b.const_val = None;
                // The escape belongs to the variable whose address was taken.
                b.addr_escaped = false;
                b.local = true;
                b.fn_depth = depth;
                b.source_binding = Some(src_id);
                return Some((b, Some(src_id)));
            }
            // An unbound name may be a same-file stripping middleware function.
            let mut b = Binding::unknown(true, "", depth);
            b.handler = self.handler_value(expr);
            self.save_callable(expr, &mut b)?;
            b.strip_mw = self.eval_may_strip(expr)?;
            if self.helpers.fn_factories.contains(name) {
                b.factory = Some(std::rc::Rc::new(MiddlewareFactory {
                    strips: true,
                    reads: Vec::new(),
                }));
            }
            return Some((b, None));
        }
        let strip_mw = self.eval_may_strip(expr)?;
        let mut b = Binding::unknown(true, expr_type_name(expr, self.src), depth);
        b.handler = self.handler_value(expr);
        self.save_callable(expr, &mut b)?;
        b.strip_mw = strip_mw;
        if expr.ty() == b"unary_expression"
            && expr
                .field(b"operator")
                .is_some_and(|op| self.text(op) == "&")
        {
            b.holder = Holder::Pointer;
        }
        if expr.ty() == b"func_literal" {
            b.captures = Some(std::rc::Rc::from(self.closure_captures(expr)?));
            b.factory = self
                .factories
                .remove(&(self.base + expr.start()))
                .map(std::rc::Rc::new);
        } else if expr.ty() == b"selector_expression" && callee_name(expr, self.src) == "Use" {
            b.use_origin = self
                .resolve_receiver(expr.field(b"operand")?)
                .and_then(|(b, _)| b.origin);
        }
        b.mask_non_router = is_non_router_composite(expr, self.src, self.imports);
        self.remember_result(expr, &mut b);
        Some((b, None))
    }

    /// The one middleware path, for `Use` and `With`: each argument is asked
    /// the strip helper; one that may strip makes `oid` opaque, and the
    /// bindings a later write could change (the argument variable, or what a
    /// closure captures) get observers that make `oid` opaque then.
    fn apply_middleware(&mut self, args: &[Node], oid: OriginId) -> bool {
        for &arg in args {
            let arg_u = unparen(arg);
            let Some(strips) = self.eval_may_strip(arg_u) else {
                return false;
            };
            if strips {
                self.installed_strip.insert(oid);
            } else if arg_u.ty() == b"call_expression" {
                // Call operands are visited after the call. An immediately
                // invoked literal has yet to reach its return statements.
                if let Some(fun) = arg_u
                    .field(b"function")
                    .map(unparen)
                    .filter(|f| f.ty() == b"func_literal")
                {
                    self.factory_uses
                        .entry(self.base + fun.start())
                        .or_default()
                        .push(oid);
                }
            } else if arg_u.ty() == b"variadic_argument" {
                // A spread slice: a stripping value it receives anywhere in
                // its function counts, before or after this use.
                let inner = arg_u
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"identifier");
                if let Some(bid) = inner.and_then(|i| self.lookup_id(self.text(i))) {
                    self.observe_factory_input(bid);
                    self.mw_use_observers.entry(bid).or_default().push(oid);
                }
            } else if arg_u.ty() == b"identifier" {
                if let Some(bid) = self.lookup_id(self.text(arg_u)) {
                    self.observe_factory_input(bid);
                    if self.later_writes_reach(bid) {
                        self.mw_use_observers.entry(bid).or_default().push(oid);
                    }
                    // A stored closure: watch what it captures, transitively.
                    if let Some(set) = self.bindings[bid].captures.clone() {
                        let Some(ids) = self.watched_bindings(&set) else {
                            return false;
                        };
                        for c in ids {
                            self.observe_factory_input(c);
                            self.mw_use_observers.entry(c).or_default().push(oid);
                        }
                    }
                }
            } else if arg_u.ty() == b"func_literal" && !self.observe_closure_mw(arg_u, oid) {
                return false;
            }
        }
        true
    }

    // A chained call has the same receiver and formal arguments as a
    // standalone call. Leave the walk iterative for deeply nested groups.
    fn router_step(&self, node: Node) -> Option<(Operand, RouterStep, &'static str)> {
        let node = unparen(node);
        if node.ty() != b"call_expression" {
            return None;
        }
        let fun = unparen(node.field(b"function")?);
        let c = self.callable(fun)?;
        if !matches!(c.key.1, "Group" | "Route" | "With")
            || matches!(c.receiver, Receiver::Free | Receiver::Package)
            || self.helpers.has_own_method(c.key.0, c.key.1)
        {
            return None;
        }
        let raw = call_args(node);
        let (recv, args) = c.operands(fun.field(b"operand").map(unparen), &raw);
        let owner = c
            .saved()
            .map(Operand::Saved)
            .or_else(|| recv.map(Operand::Expr))?;
        let step = match c.key.1 {
            "With" => RouterStep::With(args.to_vec()),
            _ => RouterStep::Group(*args.first()?),
        };
        Some((owner, step, c.framework))
    }

    fn resolve_receiver(&mut self, mut recv: Node) -> Option<(Binding<'a>, Option<BindingId>)> {
        let mut segs = Vec::new();
        let mut saved = None;
        while let Some((owner, step, framework)) = self.router_step(recv) {
            let work = match &step {
                RouterStep::Group(_) => 1,
                RouterStep::With(mws) => 1 + mws.len(),
            };
            if !charge(&mut self.budget, work) || segs.len() >= MAX_GROUP_CHAIN {
                return None;
            }
            segs.push((step, framework));
            match owner {
                Operand::Expr(node) => recv = node,
                Operand::Saved(id) => {
                    saved = Some(id);
                    break;
                }
            }
        }
        recv = unparen(recv);
        let dereferenced = recv.ty() == b"unary_expression";
        recv = receiver_base(recv, self.src);
        let (base, pbid) = if let Some(id) = saved {
            (self.bindings[id].clone(), Some(id))
        } else if let Some(b) = self.field_value(recv) {
            let id = b.source_binding;
            (b, id)
        } else if recv.ty() == b"identifier" {
            let name = self.text(recv);
            match self.lookup_id(name) {
                Some(bid) => (self.bindings[bid].clone(), Some(bid)),
                None => return None,
            }
        } else {
            return None;
        };
        if dereferenced && (base.kind != BindingKind::Known || base.framework.is_empty()) {
            return None;
        }
        if segs.is_empty() {
            return Some((base, pbid));
        }
        if !matches!(base.kind, BindingKind::Known | BindingKind::Untracked) {
            return None;
        }
        let mut prefix = base.prefix;
        let mut origin = base.origin;
        for (seg, framework) in segs.into_iter().rev() {
            if !framework.is_empty() && framework != base.framework {
                return None;
            }
            match seg {
                RouterStep::Group(grp_arg) => {
                    let seg = self.eval_string(grp_arg)?;
                    if !seg.starts_with('/')
                        || prefix.len().saturating_add(seg.len()) > MAX_PREFIX_BYTES
                    {
                        return None;
                    }
                    prefix = crate::edges::routes::join(&prefix, &seg);
                }
                RouterStep::With(mws) => match origin {
                    // A child router placed exactly where its parent is.
                    Some(parent) => {
                        let child = self.new_origin(base.framework, false, false);
                        let c = &mut self.origins[child];
                        c.mounts = 1;
                        c.mount_parent = Some(parent);
                        origin = Some(child);
                        if !self.apply_middleware(&mws, child) {
                            return None;
                        }
                    }
                    None => {
                        for mw in mws {
                            if self.eval_may_strip(mw)? {
                                return None;
                            }
                        }
                    }
                },
            }
        }
        let mut out = Binding::known(prefix, origin, base.framework, true, "", self.fn_depth);
        out.source_binding = pbid;
        Some((out, pbid))
    }

    fn mark_rewritten(&mut self, bid: BindingId) {
        if self.bindings[bid].fn_depth < self.fn_depth {
            self.rewritten_decls.insert(self.bindings[bid].decl_start);
            self.bindings[bid].kind = BindingKind::Unknown;
        }
    }

    fn argument_type(&self, ty: Node) -> Argument<'a> {
        let base = unstar(ty);
        match base.ty() {
            b"struct_type" => Argument::Anonymous(self.base + base.start()),
            b"qualified_type" => {
                // Pointers to imported objects cannot be called as functions.
                // An imported named type by itself could be a function type.
                let package = base
                    .field(b"package")
                    .and_then(|p| self.imports.get(self.text(p)));
                if (ty.ty() == b"pointer_type" && package.is_some())
                    || (package == Some(&"time")
                        && base
                            .field(b"name")
                            .is_some_and(|n| self.text(n) == "Duration"))
                {
                    Argument::Data
                } else {
                    Argument::Unknown
                }
            }
            b"type_identifier" => {
                let name = self.text(base);
                if is_builtin_type(name) && !matches!(name, "any" | "error") {
                    Argument::Data
                } else {
                    Argument::Named(name)
                }
            }
            _ => Argument::Unknown,
        }
    }

    fn record_data_fields(&self, facts: &mut WriteFacts<'a>, owner: Argument<'a>, ty: Node) {
        if let Some(list) = child_of_type(ty, b"field_declaration_list") {
            for field in list.children() {
                if field
                    .field(b"type")
                    .is_some_and(|t| self.argument_type(t) == Argument::Data)
                {
                    for name in field
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"field_identifier")
                    {
                        facts.data_fields.insert((owner, self.text(name)));
                    }
                }
            }
        }
    }

    fn argument_value(&self, value: Node, facts: &WriteFacts<'a>) -> Argument<'a> {
        let value = unparen(value);
        match value.ty() {
            b"identifier" => facts.get(self.text(value)),
            b"selector_expression" => {
                let (Some(recv), Some(field)) =
                    (value.field(b"operand").map(unparen), value.field(b"field"))
                else {
                    return Argument::Unknown;
                };
                let name = self.text(recv);
                let member = self.text(field);
                if recv.ty() == b"identifier"
                    && (facts.data_fields.contains(&(facts.get(name), member))
                        || (!facts.locals.contains(name)
                            && self.imports.get(name) == Some(&"time")
                            && matches!(
                                member,
                                "Nanosecond"
                                    | "Microsecond"
                                    | "Millisecond"
                                    | "Second"
                                    | "Minute"
                                    | "Hour"
                            )))
                {
                    Argument::Data
                } else {
                    Argument::Unknown
                }
            }
            b"int_literal"
            | b"float_literal"
            | b"interpreted_string_literal"
            | b"raw_string_literal"
            | b"rune_literal"
            | b"true"
            | b"false"
            | b"binary_expression" => Argument::Data,
            _ => match expr_type_name(value, self.src) {
                "" => Argument::Unknown,
                name => Argument::Named(name),
            },
        }
    }

    /// Collect every write to a field or package variable. A write through
    /// an imported factory is safe only if its arguments cannot pass on a
    /// stripping middleware. Unknown writes remain conservative in a file
    /// with stripping code, regardless of declaration or execution order.
    /// Returns whether another helper pass can learn from a new write.
    fn collect_strip_fields(&mut self, root: Node) -> Option<bool> {
        enum Step<'a> {
            Node(Node, &'a str),
            /// Leaving a scope; `true` for a function or literal.
            Exit(bool),
        }
        let mut file_strips = false;
        let mut funcs: HashSet<&'a str> = HashSet::new();
        let mut facts = WriteFacts::default();
        for d in root.children() {
            if d.ty() == b"function_declaration" {
                if let Some(name) = d.field(b"name") {
                    funcs.insert(self.text(name));
                }
            }
            if d.ty() == b"const_declaration" {
                for spec in decl_specs(d, b"const_spec", b"const_spec_list") {
                    for name in spec_names(spec, self.src) {
                        facts.package.insert(name, Argument::Data);
                    }
                }
            }
            if d.ty() == b"type_declaration" {
                for spec in decl_specs(d, b"type_spec", b"type_spec_list") {
                    if let (Some(name), Some(ty)) = (spec.field(b"name"), spec.field(b"type")) {
                        self.record_data_fields(&mut facts, Argument::Named(self.text(name)), ty);
                    }
                }
            }
            if d.ty() == b"var_declaration" {
                for spec in decl_specs(d, b"var_spec", b"var_spec_list") {
                    if let Some(ty) = spec.field(b"type") {
                        let arg = self.argument_type(ty);
                        self.record_data_fields(&mut facts, arg, unstar(ty));
                        for name in spec_names(spec, self.src) {
                            facts.package.insert(name, arg);
                        }
                    }
                }
            }
        }
        let mut fn_depth = 0;
        let mut writes = Vec::new();
        // Initializers and unshadowed assignments to package variables.
        let mut var_writes: Vec<(&'a str, Option<bool>)> = Vec::new();
        let mut stack = vec![Step::Node(root, "")];
        while let Some(step) = stack.pop() {
            let (n, owner) = match step {
                Step::Exit(is_fn) => {
                    facts.locals.pop();
                    if is_fn {
                        fn_depth -= 1;
                    }
                    continue;
                }
                Step::Node(n, owner) => (n, owner),
            };
            if !charge(&mut self.budget, 1) {
                return None;
            }
            match n.ty() {
                b"function_declaration" | b"method_declaration" | b"func_literal" => {
                    if fn_depth >= MAX_FN_NESTING {
                        return None;
                    }
                    facts.locals.push();
                    fn_depth += 1;
                    stack.push(Step::Exit(true));
                }
                // A block or statement scope: its declarations end with it.
                ty if is_aux_scope(ty) || ty == b"type_switch_statement" => {
                    facts.locals.push();
                    stack.push(Step::Exit(false));
                    if let Some(alias) = n.field(b"alias") {
                        for item in list_items(alias) {
                            facts.locals.bind(self.text(item));
                        }
                    }
                }
                b"parameter_declaration" | b"variadic_parameter_declaration" => {
                    let arg = n
                        .field(b"type")
                        .map(|ty| self.argument_type(ty))
                        .unwrap_or_default();
                    for (name, _) in param_name_nodes(n, self.src) {
                        facts.locals.insert(name, arg);
                    }
                }
                b"const_spec" => {
                    for name in spec_names(n, self.src) {
                        facts.locals.insert(name, Argument::Data);
                    }
                }
                b"var_spec" | b"short_var_declaration" if fn_depth != 0 => {
                    let short = n.ty() == b"short_var_declaration";
                    let names = if short {
                        n.field(b"left")
                            .map(list_items)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|l| self.text(l))
                            .collect()
                    } else {
                        spec_names(n, self.src)
                    };
                    let vals = n
                        .field(if short { b"right" } else { b"value" })
                        .map(list_items)
                        .unwrap_or_default();
                    let ty = n.field(b"type").map(|t| self.argument_type(t));
                    let values: Vec<_> = vals
                        .iter()
                        .map(|&v| self.argument_value(v, &facts))
                        .collect();
                    for (i, name) in names.iter().enumerate() {
                        let arg = ty
                            .or_else(|| (names.len() == values.len()).then(|| values[i]))
                            .unwrap_or_default();
                        facts.locals.insert(name, arg);
                    }
                }
                b"range_clause" | b"receive_statement" if has_short_define(n) => {
                    for l in n.field(b"left").map(list_items).unwrap_or_default() {
                        let l = unparen(l);
                        if l.ty() == b"identifier" {
                            facts.locals.bind(self.text(l));
                        }
                    }
                }
                b"call_expression" => {
                    // Stripping code: a `StripPrefix` call on an imported
                    // package, read from the tree (comments and strings do
                    // not count).
                    if let Some(fun) = n.field(b"function").map(unparen) {
                        if fun.ty() == b"selector_expression"
                            && fun
                                .field(b"field")
                                .is_some_and(|f| self.text(f) == "StripPrefix")
                            && fun.field(b"operand").map(unparen).is_some_and(|o| {
                                o.ty() == b"identifier" && self.imports.contains_key(self.text(o))
                            })
                        {
                            file_strips = true;
                        }
                    }
                }
                _ => {}
            }
            let mut field_writes = Vec::new();
            match n.ty() {
                // A package-level variable's initializer.
                b"var_spec" if fn_depth == 0 => {
                    let names = spec_names(n, self.src);
                    let vals = n.field(b"value").map(list_items).unwrap_or_default();
                    if names.len() == vals.len() {
                        for (name, v) in names.into_iter().zip(vals) {
                            field_writes.push((None, name, v));
                        }
                    }
                }
                b"assignment_statement" => {
                    let lhs = n.field(b"left").map(list_items).unwrap_or_default();
                    let rhs = n.field(b"right").map(list_items).unwrap_or_default();
                    if lhs.len() == rhs.len() {
                        for (l, r) in lhs.into_iter().zip(rhs) {
                            let l = unparen(l);
                            if l.ty() == b"selector_expression" {
                                if let Some(f) = l.field(b"field") {
                                    let ty = l
                                        .field(b"operand")
                                        .map(|recv| self.argument_value(recv, &facts).owner())
                                        .unwrap_or("");
                                    field_writes.push((Some(ty), self.text(f), r));
                                }
                            } else if l.ty() == b"identifier" {
                                // An unshadowed write to a package variable.
                                let name = self.text(l);
                                if self.pkg_vars.contains(name) && !facts.locals.contains(name) {
                                    field_writes.push((None, name, r));
                                }
                            }
                        }
                    }
                }
                b"keyed_element" => {
                    if let Some((key, val)) = keyed_operands(n) {
                        if matches!(key.ty(), b"identifier" | b"field_identifier") {
                            field_writes.push((Some(owner), self.text(key), val));
                        }
                    }
                }
                _ => {}
            }
            for (receiver, field, val) in field_writes {
                let v = unparen(val);
                let direct = self.classify_write(v, &funcs, &facts, 0)?;
                if let Some(ty) = receiver {
                    writes.push((ty, field, direct));
                } else {
                    var_writes.push((field, direct));
                }
            }
            // Children in source order, so declarations precede later uses.
            let literal_owner = match n.ty() {
                b"composite_literal" => expr_type_name(n, self.src),
                b"literal_value" => owner,
                _ => "",
            };
            stack.extend(
                n.children()
                    .into_iter()
                    .rev()
                    .map(|c| Step::Node(c, literal_owner)),
            );
        }
        let mut changed = false;
        for (ty, field, direct) in writes {
            if direct == Some(true) || (direct.is_none() && file_strips) {
                changed |= self
                    .helpers
                    .strip_fields
                    .entry(field)
                    .or_default()
                    .insert(ty);
            }
        }
        for (var, direct) in var_writes {
            if direct == Some(true) || (direct.is_none() && file_strips) {
                changed |= self.strip_pkg_vars.insert(var);
            }
        }
        Some(changed)
    }

    /// The direct classification of an expression written to a field or a
    /// package variable: `Some(Some(true))` directly stripping,
    /// `Some(Some(false))` directly non-stripping, `Some(None)` unknown,
    /// `None` when the budget runs out. A call into an imported package is
    /// non-stripping only when every argument is; nesting past
    /// `MAX_STRIP_DEPTH` is unknown.
    fn classify_write(
        &mut self,
        v: Node,
        funcs: &HashSet<&'a str>,
        facts: &WriteFacts<'a>,
        depth: usize,
    ) -> Option<Option<bool>> {
        if !charge(&mut self.budget, 1) {
            return None;
        }
        if depth >= MAX_STRIP_DEPTH {
            return Some(None);
        }
        let v = unparen(v);
        let import_ident = |this: &Self, o: Node| {
            o.ty() == b"identifier"
                && this.imports.contains_key(this.text(o))
                && !facts.locals.contains(this.text(o))
        };
        Some(match v.ty() {
            b"func_literal" => {
                if self.eval_may_strip(v)? {
                    Some(true)
                } else {
                    self.literal_is_closed(v)?.then_some(false)
                }
            }
            b"nil" => Some(false),
            b"identifier" if self.text(v) == "nil" => Some(false),
            // Constants (`5*time.Second`) carry no middleware.
            b"int_literal"
            | b"float_literal"
            | b"interpreted_string_literal"
            | b"raw_string_literal"
            | b"rune_literal"
            | b"true"
            | b"false" => Some(false),
            b"binary_expression" => {
                let mut out = Some(false);
                for side in [v.field(b"left"), v.field(b"right")].into_iter().flatten() {
                    match self.classify_write(side, funcs, facts, depth + 1)? {
                        Some(true) => return Some(Some(true)),
                        None => out = None,
                        Some(false) => {}
                    }
                }
                out
            }
            // Data arguments, including imported options literals. Inspect
            // the values, since an options field can itself be a callback.
            b"identifier" | b"selector_expression"
                if depth > 0 && self.argument_value(v, facts) == Argument::Data =>
            {
                Some(false)
            }
            b"composite_literal"
                if depth > 0
                    && v.field(b"type").is_some_and(|ty| {
                        (ty.ty() == b"qualified_type"
                            && ty.field(b"package").is_some_and(|p| {
                                self.imports.contains_key(self.text(p))
                                    && !facts.locals.contains(self.text(p))
                            }))
                            || (matches!(ty.ty(), b"slice_type" | b"array_type")
                                && ty
                                    .field(b"element")
                                    .is_some_and(|t| self.argument_type(t) == Argument::Data))
                    }) =>
            {
                let Some(body) = v.field(b"body") else {
                    return Some(None);
                };
                let mut out = Some(false);
                for elem in body.children().into_iter().filter(|e| e.ty() != b"comment") {
                    let val = if elem.ty() == b"keyed_element" {
                        let Some((_, value)) = keyed_operands(elem) else {
                            return Some(None);
                        };
                        value
                    } else {
                        literal_operand(elem)
                    };
                    match self.classify_write(val, funcs, facts, depth + 1)? {
                        Some(true) => return Some(Some(true)),
                        None => out = None,
                        Some(false) => {}
                    }
                }
                out
            }
            // A call into an imported package: `StripPrefix` strips; any
            // other is non-stripping only when none of its arguments may.
            b"call_expression"
                if v.field(b"function").map(unparen).is_some_and(|f| {
                    f.ty() == b"selector_expression"
                        && f.field(b"operand")
                            .map(unparen)
                            .is_some_and(|o| import_ident(self, o))
                }) =>
            {
                let sel = v
                    .field(b"function")
                    .and_then(|f| unparen(f).field(b"field"))
                    .map_or("", |f| self.text(f));
                if sel == "StripPrefix" {
                    Some(true)
                } else {
                    let mut out = Some(false);
                    for a in call_args(v) {
                        match self.classify_write(a, funcs, facts, depth + 1)? {
                            Some(true) => {
                                out = Some(true);
                                break;
                            }
                            None => out = None,
                            Some(false) => {}
                        }
                    }
                    out
                }
            }
            // A top-level function, not shadowed where it is written.
            b"identifier"
                if funcs.contains(self.text(v)) && !facts.locals.contains(self.text(v)) =>
            {
                let name = self.text(v);
                Some(
                    self.helpers
                        .fn_params
                        .get(name)
                        .is_some_and(|m| m.iter().any(|&b| b)),
                )
            }
            b"selector_expression"
                if v.field(b"operand")
                    .map(unparen)
                    .is_some_and(|o| import_ident(self, o)) =>
            {
                Some(false)
            }
            _ => None,
        })
    }

    /// Whether a function literal mentions nothing but names declared inside
    /// it and in scope at each use (its parameters, an enclosing nested
    /// literal's parameters, earlier locals), imported packages and Go's
    /// predeclared names: only then is a non-stripping literal directly
    /// non-stripping. One unit per node.
    fn literal_is_closed(&mut self, lit: Node) -> Option<bool> {
        // Names used in the literal with no declaration in scope inside it
        // at the point of use: the scoped walk binds parameters, `:=`,
        // `var`, range and type-switch names in source order.
        struct Free<'a> {
            src: &'a str,
            inner: ScopedNames<'a>,
            names: Vec<&'a str>,
        }
        impl<'a> ScopeVisitor<'a> for Free<'a> {
            fn push_scope(&mut self) {
                self.inner.push();
            }
            fn pop_scope(&mut self) {
                self.inner.pop();
            }
            fn bind(&mut self, name: &'a str, _: Option<Node>, _: &'a str) {
                self.inner.bind(name);
            }
            fn visit(&mut self, n: Node, _: &mut usize) -> bool {
                if n.ty() == b"identifier" {
                    let name = &self.src[n.start()..n.end()];
                    if !self.inner.contains(name) {
                        self.names.push(name);
                    }
                }
                true
            }
        }
        let mut v = Free {
            src: self.src,
            inner: ScopedNames::default(),
            names: Vec::new(),
        };
        if !walk_scoped(lit, self.src, &mut v, &mut self.budget) {
            return None;
        }
        for name in v.names {
            if !charge(&mut self.budget, 1) {
                return None;
            }
            if !self.imports.contains_key(name) && !is_go_builtin(name) {
                return Some(false);
            }
        }
        Some(true)
    }

    fn mark_opaque_in(&mut self, root: Node) -> bool {
        let Some(v) = outer_refs(root, self.src, &mut self.budget) else {
            return false;
        };
        for sel in v.selectors {
            if let Some((_, oid)) = self.field_router(sel) {
                self.origins[oid].opaque = true;
                self.installed_strip.insert(oid);
            }
        }
        for name in v.names {
            if !charge(&mut self.budget, 1) {
                return false;
            }
            if let Some(bid) = self.lookup_id(name) {
                if let Some(oid) = self.bindings[bid].origin {
                    self.origins[oid].opaque = true;
                    self.installed_strip.insert(oid);
                }
            }
        }
        true
    }

    fn direct_origin(&mut self, expr: Node) -> Option<OriginId> {
        let e = unparen(expr);
        if let Some((_, oid)) = self.field_router(e) {
            Some(oid)
        } else if e.ty() == b"identifier" {
            self.lookup_id(self.text(e))
                .and_then(|bid| self.bindings[bid].origin)
        } else {
            None
        }
    }

    // Handle passes the full path to a plain mux. Only a wrapper can
    // change that path. Follow its arguments, skipping callback bodies.
    // ListenAndServe(addr, wrap(mux)) has no outer registration and stays
    // an unplaced escape instead.
    fn observe_mux_mount(&mut self, handler: Node) -> bool {
        let handler = receiver_base(handler, self.src);
        if handler.ty() != b"call_expression" {
            return true;
        }
        let mut pending = call_args(handler);
        while let Some(value) = pending.pop() {
            if !charge(&mut self.budget, 1) {
                return false;
            }
            let value = receiver_base(value, self.src);
            if value.ty() == b"call_expression" {
                pending.extend(call_args(value));
            } else if let Some(id) = self.direct_origin(value) {
                if self.origins[id].framework == "http" {
                    self.origins[id].opaque = true;
                    self.installed_strip.insert(id);
                }
            }
        }
        true
    }

    fn mark_escaped(&mut self, expr: Node, is_return: bool) -> Option<OriginId> {
        let oid = self.direct_origin(expr);
        if let Some(oid) = oid {
            if is_return {
                self.origins[oid].returned = true;
            } else {
                self.origins[oid].escaped = true;
            }
        }
        oid
    }

    fn observe_closure_mw(&mut self, lit: Node, target_oid: OriginId) -> bool {
        let Some(direct) = self.closure_captures(lit) else {
            return false;
        };
        let Some(ids) = self.watched_bindings(&direct) else {
            return false;
        };
        for bid in ids {
            self.observe_factory_input(bid);
            self.mw_use_observers
                .entry(bid)
                .or_default()
                .push(target_oid);
        }
        true
    }

    /// The enclosing bindings a function literal captures.
    fn closure_captures(&mut self, lit: Node) -> Option<Vec<BindingId>> {
        struct CollectOuter<'a, 's> {
            src: &'a str,
            visible: &'s HashMap<&'a str, (BindingId, usize)>,
            inner_scopes: ScopedNames<'a>,
            outer_ids: Vec<BindingId>,
        }
        impl<'a> ScopeVisitor<'a> for CollectOuter<'a, '_> {
            fn push_scope(&mut self) {
                self.inner_scopes.push();
            }
            fn pop_scope(&mut self) {
                self.inner_scopes.pop();
            }
            fn bind(&mut self, name: &'a str, _: Option<Node>, _: &'a str) {
                self.inner_scopes.bind(name);
            }
            fn visit(&mut self, n: Node, _: &mut usize) -> bool {
                if n.ty() == b"identifier" {
                    let name = &self.src[n.start()..n.end()];
                    if !self.inner_scopes.contains(name) {
                        if let Some(&(bid, _)) = self.visible.get(name) {
                            self.outer_ids.push(bid);
                        }
                    }
                }
                true
            }
        }
        let mut v = CollectOuter {
            src: self.src,
            visible: &self.names.current,
            inner_scopes: ScopedNames::default(),
            outer_ids: Vec::new(),
        };
        let ok = walk_scoped(lit, self.src, &mut v, &mut self.budget);
        if !ok {
            return None;
        }
        // The direct captures only, one id per captured binding.
        let mut ids = v.outer_ids;
        ids.sort_unstable();
        ids.dedup();
        Some(ids)
    }

    /// The bindings a middleware reaching `Use`/`With` depends on: `roots`
    /// and, through the closures they hold, everything those capture. One
    /// worklist walk with a visited set over direct-capture edges, one budget
    /// unit per edge examined; `None` when the budget runs out.
    fn watched_bindings(&mut self, roots: &[BindingId]) -> Option<Vec<BindingId>> {
        let mut seen: HashSet<BindingId> = HashSet::new();
        let mut out = Vec::new();
        let mut work: Vec<BindingId> = Vec::new();
        for &r in roots {
            if !charge(&mut self.budget, 1) {
                return None;
            }
            if seen.insert(r) {
                work.push(r);
            }
        }
        while let Some(id) = work.pop() {
            out.push(id);
            if let Some(set) = self.bindings[id].captures.clone() {
                for &c in set.iter() {
                    if !charge(&mut self.budget, 1) {
                        return None;
                    }
                    if seen.insert(c) {
                        work.push(c);
                    }
                }
            }
        }
        Some(out)
    }

    /// A callee never appears here: calls walk the receiver and arguments.
    /// A local assignment later consumes the read when it saves the target.
    /// Other reads (including passing a saved method to unknown code) hide
    /// the callers of this declaration, not of unrelated namesakes.
    fn note_callable_read(&mut self, expr: Node) {
        if self.param_origins.is_empty() {
            return;
        }
        if let Some(target) = self.callable(expr) {
            let key = if target.receiver == Receiver::Free
                || self.helpers.has_own_method(target.key.0, target.key.1)
            {
                target.key
            } else {
                ("*", target.key.1)
            };
            self.callable_reads.insert(self.base + expr.start(), key);
        }
    }

    fn uncertain_value(&mut self, id: BindingId, value: Option<Callable<'a>>) {
        if let Some(c) = value.filter(|c| c.framework.is_empty()) {
            self.uncertain_values.push((id, c.key));
        }
    }

    fn build_pkg_scope(&mut self, files: &'a [Source<'a>], omitted: &HashSet<&str>) -> bool {
        let mut const_specs: Vec<(&'a str, Node, usize)> = Vec::new();
        let mut var_specs: Vec<(&'a str, Node, usize)> = Vec::new();
        let mut functions = HashSet::new();
        let mut addressed = HashSet::new();
        let mut written_vars: HashSet<&'a str> = HashSet::new();
        let mut seen: HashSet<&'a str> = HashSet::new();
        let mut dups: HashSet<&'a str> = HashSet::new();

        for (index, file) in files.iter().enumerate() {
            self.select(index, file);
            let mut all_var_vals = Vec::new();
            for decl in file.root().children() {
                if !charge(&mut self.budget, 1) {
                    return false;
                }
                match decl.ty() {
                    b"type_declaration" => {
                        for spec in decl_specs(decl, b"type_spec", b"type_spec_list") {
                            self.declare_router_layout(spec);
                            // A client interface may expose GET(path, out)
                            // error. Keep interfaces accepting handlers eligible
                            // for the ordinary router-parameter heuristic.
                            if let (Some(name), Some(ty)) = (
                                spec.field(b"name"),
                                spec.field(b"type").filter(|t| t.ty() == b"interface_type"),
                            ) {
                                for method in ty.children() {
                                    let (Some(method_name), Some(params)) =
                                        (method.field(b"name"), method.field(b"parameters"))
                                    else {
                                        continue;
                                    };
                                    let params = parameters(params, self.src);
                                    if params.get(1).is_some_and(|p| {
                                        p.ty.ty() == b"interface_type"
                                            || is_builtin_type(self.text(p.ty))
                                            || self.text(p.ty) == "any"
                                    }) {
                                        self.helpers
                                            .declared_methods
                                            .insert((self.text(name), self.text(method_name)));
                                    }
                                }
                            }
                        }
                        for alias in decl_specs(decl, b"type_alias", b"type_spec_list") {
                            if let Some((name, base)) =
                                type_binding(alias, self.src, self.imports, |_| None)
                            {
                                self.helpers.aliases.insert(name, base);
                            }
                        }
                    }
                    b"const_declaration" => {
                        for spec in decl_specs(decl, b"const_spec", b"const_spec_list") {
                            let names = spec_names(spec, self.src);
                            let vals = spec.field(b"value").map(list_items).unwrap_or_default();
                            if names.len() == vals.len() {
                                for (n, v) in names.into_iter().zip(vals) {
                                    if n != "_" {
                                        if !seen.insert(n) {
                                            dups.insert(n);
                                        }
                                        const_specs.push((n, v, index));
                                    }
                                }
                            }
                        }
                    }
                    b"var_declaration" => {
                        for spec in decl_specs(decl, b"var_spec", b"var_spec_list") {
                            let names = spec_names(spec, self.src);
                            let vals = spec.field(b"value").map(list_items).unwrap_or_default();
                            let typed_root = spec
                                .field(b"type")
                                .and_then(|t| param_root_type(t, self.src, self.imports));
                            let decl_ty = spec
                                .field(b"type")
                                .map_or("", |t| bare_type_name(t, self.src));
                            all_var_vals.extend(vals.iter().copied());
                            for (i, n) in names.iter().enumerate() {
                                if *n == "_" {
                                    continue;
                                }
                                self.pkg_vars.insert(n);
                                if !decl_ty.is_empty() {
                                    self.pkg_var_types.insert(n, decl_ty);
                                }
                                if !seen.insert(n) {
                                    dups.insert(n);
                                }
                                if let Some(&v) = vals.get(i).filter(|_| names.len() == vals.len())
                                {
                                    var_specs.push((n, v, index));
                                    if let Some((fw, mountable)) =
                                        constructor_framework(v, self.src, self.imports, |_| false)
                                    {
                                        // A tracked router, as for a local
                                        // constructor: wraps and forwarding reach it.
                                        let oid = self.new_origin(fw, mountable, false);
                                        self.origins[oid].package_var = true;
                                        let bid = self.new_binding(Binding::known(
                                            String::new(),
                                            Some(oid),
                                            fw,
                                            false,
                                            expr_type_name(v, self.src),
                                            0,
                                        ));
                                        self.declare(n, bid);
                                        continue;
                                    }
                                    if is_non_router_composite(v, self.src, self.imports) {
                                        let mut b =
                                            Binding::unknown(false, expr_type_name(v, self.src), 0);
                                        b.mask_non_router = true;
                                        let bid = self.new_binding(b);
                                        self.declare(n, bid);
                                        continue;
                                    }
                                }
                                if let Some((fw, unplaced)) = typed_root.filter(|_| vals.is_empty())
                                {
                                    let pointer = spec
                                        .field(b"type")
                                        .is_some_and(|t| t.ty() == b"pointer_type");
                                    let oid = self.new_origin(
                                        fw,
                                        matches!(fw, "http" | "chi" | "fiber"),
                                        unplaced || fw == "http",
                                    );
                                    self.origins[oid].package_var = true;
                                    let mut binding = Binding::known(
                                        String::new(),
                                        Some(oid),
                                        fw,
                                        false,
                                        decl_ty,
                                        0,
                                    );
                                    binding.mux_value = fw == "http" && !pointer;
                                    binding.nil_router = pointer;
                                    let bid = self.new_binding(binding);
                                    self.declare(n, bid);
                                } else if spec
                                    .field(b"type")
                                    .is_some_and(|t| is_http_client_type(t, self.src, self.imports))
                                {
                                    let mut b = Binding::unknown(false, decl_ty, 0);
                                    b.mask_non_router = true;
                                    let bid = self.new_binding(b);
                                    self.declare(n, bid);
                                }
                            }
                        }
                    }
                    b"function_declaration" | b"method_declaration" => {
                        if decl.ty() == b"function_declaration" {
                            if let Some(name) = decl.field(b"name") {
                                functions.insert(self.text(name));
                            }
                        } else {
                            if let Some(name) = decl.field(b"name") {
                                self.helpers
                                    .declared_methods
                                    .insert((recv_type_name(decl, self.src), self.text(name)));
                            }
                        }
                        if !collect_written_pkg_vars(
                            decl,
                            self.src,
                            &mut written_vars,
                            &mut addressed,
                            &mut self.budget,
                        ) {
                            return false;
                        }
                    }
                    _ => {}
                }
            }
            for v in all_var_vals {
                if !collect_written_pkg_vars(
                    v,
                    self.src,
                    &mut written_vars,
                    &mut addressed,
                    &mut self.budget,
                ) {
                    return false;
                }
            }
        }

        // &mux is the ordinary way to serve a value ServeMux. In contrast,
        // taking the address of a router pointer may replace the pointer.
        written_vars.extend(addressed.into_iter().filter(|n| {
            !self
                .lookup_id(n)
                .is_some_and(|id| self.bindings[id].mux_value)
        }));
        // Writes, including through an address, make package state depend
        // on call order. Never publish a registration against its initializer.
        for name in written_vars.union(&dups) {
            if let Some(id) = self.lookup_id(name) {
                self.bindings[id].kind = BindingKind::Unknown;
                self.bindings[id].origin = None;
            }
        }
        let candidates: Vec<(&'a str, Node, usize)> = const_specs
            .into_iter()
            .chain(
                var_specs
                    .into_iter()
                    .filter(|(n, ..)| !written_vars.contains(n)),
            )
            .filter(|(n, ..)| !dups.contains(n))
            .collect();
        let mut values: HashMap<&'a str, String> = HashMap::new();
        loop {
            let mut changed = false;
            for &(name, val_node, index) in &candidates {
                self.select(index, &files[index]);
                if !charge(&mut self.budget, 1) {
                    return false;
                }
                // An omitted body may write a variable. Constants remain
                // immutable, and router aliases still need their origins below.
                if omitted.contains(name) && self.pkg_vars.contains(name) {
                    continue;
                }
                // A unique, unwritten package variable can save a method
                // expression or a function, including a copy of another
                // such variable. A bound receiver requires its own state.
                if self.lookup_id(name).is_none() && self.pkg_vars.contains(name) {
                    if let Some(c) = self.callable(val_node).filter(|c| {
                        matches!(c.receiver, Receiver::Package | Receiver::Explicit)
                            || (c.receiver == Receiver::Free && functions.contains(c.key.1))
                    }) {
                        let mut b = Binding::unknown(false, "", 0);
                        b.callable = Some(c);
                        let id = self.new_binding(b);
                        self.declare(name, id);
                        changed = true;
                    }
                }
                if let Some(v) = eval_go_string(val_node, self.src, &|k| values.get(k).cloned(), 0)
                {
                    if !v.is_empty() && values.get(name) != Some(&v) {
                        values.insert(name, v);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for (name, val) in values {
            if self.lookup_id(name).is_none() {
                let mut b = Binding::unknown(false, "", 0);
                b.const_val = Some(val);
                let bid = self.new_binding(b);
                self.declare(name, bid);
            }
        }
        // With string constants in scope, resolve package router aliases
        // and groups in declaration-independent order.
        loop {
            let mut changed = false;
            for &(name, value, index) in &candidates {
                self.select(index, &files[index]);
                if !charge(&mut self.budget, 1) {
                    return false;
                }
                if self.lookup_id(name).is_some() || !self.pkg_vars.contains(name) {
                    continue;
                }
                if let Some((mut binding, _)) = self.resolve_receiver(value) {
                    if binding.kind == BindingKind::Known && !binding.nil_router {
                        binding.local = false;
                        let id = self.new_binding(binding);
                        self.declare(name, id);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        // Delay this until aliases and groups have their shared origin.
        // A write through any alias can change paths on the original.
        for name in omitted.intersection(&self.pkg_vars) {
            if let Some(id) = self.lookup_id(name).and_then(|i| self.bindings[i].origin) {
                self.origins[id].opaque = true;
                self.installed_strip.insert(id);
            }
        }
        true
    }

    // At a return the factory's locals are still in scope. Captured
    // variables are read later unless the literal is invoked immediately.
    fn note_factory_return(&mut self, lit: usize, value: Node) -> Option<()> {
        let value = unparen(value);
        let capture = (value.ty() == b"identifier")
            .then(|| self.lookup_id(self.text(value)))
            .flatten()
            .filter(|&i| self.bindings[i].local && self.bindings[i].fn_depth < self.fn_depth);
        if let Some(id) = capture {
            self.factories.entry(lit).or_default().reads.push(id);
        }
        if (capture.is_none() || self.factory_uses.contains_key(&lit))
            && self.eval_may_strip(value)?
        {
            if let Some(targets) = self.factory_uses.get(&lit) {
                self.installed_strip.extend(targets);
            } else {
                self.factories.entry(lit).or_default().strips = true;
            }
        }
        Some(())
    }

    fn run_walk(&mut self, initial: WalkTask) -> bool {
        let mut stack = vec![initial];
        while let Some(task) = stack.pop() {
            match task {
                WalkTask::PopScope(is_fn) => self.pop_scope(is_fn),
                WalkTask::FinishTypeSwitchAlias(alias) => {
                    for item in list_items(alias) {
                        let item = unparen(item);
                        if item.ty() == b"identifier" {
                            let bid = self.new_binding(Binding::unknown(true, "", self.fn_depth));
                            self.declare(self.text(item), bid);
                        }
                    }
                }
                WalkTask::FinishVarSpec(node) => {
                    if !self.finish_var_spec(node) {
                        return false;
                    }
                }
                WalkTask::FinishAssign { node, is_short } => {
                    if !self.finish_assign(node, is_short) {
                        return false;
                    }
                }
                WalkTask::FinishRangeOrRecv(node) => self.finish_range_or_recv(node),
                WalkTask::PublishHolderFields => {
                    if let Some(updates) = self.pending_holder_fields.pop() {
                        let mut ordered: Vec<_> = updates.into_iter().collect();
                        ordered.sort_unstable_by_key(|&(_, oid)| oid);
                        for ((owner, field), output) in ordered {
                            self.store_field(owner, field, output);
                        }
                    }
                }
                WalkTask::MarkEscapedReturn(item) => {
                    self.mark_escaped(item, true);
                    if let Some(lit) = self.scopes.last().and_then(|s| s.literal) {
                        if self.note_factory_return(lit, item).is_none() {
                            return false;
                        }
                    }
                }
                WalkTask::Branch(node) => {
                    self.push_scope(false);
                    self.open_region();
                    stack.push(WalkTask::PopScope(false));
                    stack.push(WalkTask::EndBranch(
                        self.write_log.len(),
                        self.field_log.len(),
                    ));
                    stack.push(WalkTask::Stmt(node));
                }
                WalkTask::LoopBranch(node) => {
                    self.push_scope(false);
                    self.open_region();
                    stack.push(WalkTask::PopScope(false));
                    stack.push(WalkTask::EndBranch(
                        self.write_log.len(),
                        self.field_log.len(),
                    ));
                    let clause = child_of_type(node, b"for_clause");
                    if let Some(u) = clause.and_then(|c| c.field(b"update")) {
                        stack.push(WalkTask::Stmt(u));
                    }
                    if let Some(b) = node.field(b"body") {
                        stack.push(WalkTask::Stmt(b));
                    }
                    // `for cond {}` holds its condition as a bare expression.
                    let cond = clause.and_then(|c| c.field(b"condition")).or_else(|| {
                        node.children().into_iter().find(|c| {
                            !matches!(
                                c.ty(),
                                b"for" | b"for_clause" | b"range_clause" | b"block" | b"comment"
                            )
                        })
                    });
                    if let Some(c) = cond {
                        stack.push(WalkTask::Expr(c));
                    }
                }
                WalkTask::EndBranch(mark, fields) => self.end_branch(mark, fields),
                WalkTask::EnterCallback(closure, idx) => {
                    self.enter_callback(closure, idx, &mut stack)
                }
                WalkTask::BodyInScope(body) => {
                    stack.extend(body.children().into_iter().rev().map(WalkTask::Stmt));
                }
                WalkTask::MarkWritten(node) => {
                    let roots: Vec<Node> = match node.ty() {
                        b"if_statement" => [b"consequence".as_slice(), b"alternative"]
                            .into_iter()
                            .filter_map(|f| node.field(f))
                            .collect(),
                        b"for_statement" => node
                            .field(b"body")
                            .into_iter()
                            .chain(
                                child_of_type(node, b"for_clause").and_then(|c| c.field(b"update")),
                            )
                            .collect(),
                        _ => node
                            .children()
                            .into_iter()
                            .filter(|c| is_case(c.ty()))
                            .collect(),
                    };
                    if !self.mark_written(&roots) {
                        return false;
                    }
                }
                WalkTask::Stmt(node) => {
                    if !charge(&mut self.budget, 1) || !self.step_stmt(node, &mut stack) {
                        return false;
                    }
                }
                WalkTask::Expr(node) => {
                    if !charge(&mut self.budget, 1) || !self.step_expr(node, &mut stack) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn finish_var_spec(&mut self, node: Node) -> bool {
        let names = spec_name_nodes(node, self.src);
        let vals = node.field(b"value").map(list_items).unwrap_or_default();
        let ty = node.field(b"type");
        let typed_root = ty.and_then(|t| param_root_type(t, self.src, self.imports));
        let decl_ty = ty.map_or("", |t| bare_type_name(t, self.src));
        let is_client_ty = ty.is_some_and(|t| is_http_client_type(t, self.src, self.imports));
        let mut pending = Vec::new();
        for (i, (name, decl_start)) in names.iter().enumerate() {
            if *name == "_" {
                continue;
            }
            if let Some(&r) = vals.get(i).filter(|_| names.len() == vals.len()) {
                let Some((mut b, src_id, fields)) = self.eval_assignment(r) else {
                    return false;
                };
                b.decl_start = self.base + *decl_start;
                if b.type_name.is_empty() && !decl_ty.is_empty() {
                    b.type_name = decl_ty;
                }
                if is_client_ty {
                    b.mask_non_router = true;
                }
                pending.push((*name, b, src_id, fields));
            } else if let Some((fw, _unplaced)) = typed_root {
                let mut b = Binding::known(String::new(), None, fw, true, decl_ty, self.fn_depth);
                b.nil_router = vals.is_empty() && ty.is_some_and(|t| t.ty() == b"pointer_type");
                b.mux_value = vals.is_empty() && fw == "http" && !b.nil_router;
                if b.mux_value {
                    b.origin = Some(self.new_origin(fw, true, true));
                }
                b.decl_start = self.base + *decl_start;
                pending.push((*name, b, None, Vec::new()));
            } else {
                let mut b = Binding::unknown(true, decl_ty, self.fn_depth);
                b.decl_start = self.base + *decl_start;
                b.mask_non_router = is_client_ty;
                if ty.is_some_and(|t| t.ty() == b"pointer_type") {
                    b.holder = Holder::Pointer;
                }
                pending.push((*name, b, None, Vec::new()));
            }
        }
        for (name, b, src_id, fields) in pending {
            let bid = self.new_binding(b);
            self.store_fields(bid, fields);
            if let Some(sid) = src_id.filter(|&sid| self.later_writes_reach(sid)) {
                self.mw_edges.push((sid, bid));
            }
            self.declare(name, bid);
        }
        true
    }

    fn finish_assign(&mut self, node: Node, is_short: bool) -> bool {
        let lhs = node.field(b"left").map(list_items).unwrap_or_default();
        let rhs = node.field(b"right").map(list_items).unwrap_or_default();
        let paired = lhs.len() == rhs.len();
        // Every right side is evaluated before any left side is written.
        let mut values = Vec::with_capacity(lhs.len());
        let mut stored = HashMap::new();
        for (i, l) in lhs.iter().enumerate() {
            let l = unparen(*l);
            if paired && l.ty() != b"identifier" {
                if let Some(oid) = self.mark_escaped(rhs[i], false) {
                    stored.insert(i, oid);
                }
            }
            if !paired || l.ty() != b"identifier" || self.text(l) == "_" {
                values.push(None);
                continue;
            }
            let Some(v) = self.eval_assignment(rhs[i]) else {
                return false;
            };
            values.push(Some(v));
        }
        for (i, l) in lhs.into_iter().enumerate() {
            let l = unparen(l);
            if l.ty() != b"identifier" {
                if l.ty() == b"selector_expression" && !self.router_fields.is_empty() {
                    if let Some((_, field)) = self.field_binding(l) {
                        self.mark_rewritten(field);
                        if let (Some(owner), Some(name)) =
                            (self.bindings[field].source_binding, l.field(b"field"))
                        {
                            let name = self.text(name);
                            if let Some(&group) = self.router_fields.get(name) {
                                let target = self.new_field_origin(group);
                                self.note_field_write(owner, name, target);
                                self.store_field(owner, name, target);
                                if let Some(&src) = stored.get(&i) {
                                    self.copy_field(target, src);
                                }
                            }
                        }
                    }
                }
                // `mws[i] = stripAPI`: the slice now holds a stripping value.
                if paired && l.ty() == b"index_expression" {
                    let Some(strips) = self.eval_may_strip(rhs[i]) else {
                        return false;
                    };
                    let root = l.field(b"operand").map(unparen);
                    if let Some(bid) = root
                        .filter(|r| strips && r.ty() == b"identifier")
                        .and_then(|r| self.lookup_id(self.text(r)))
                    {
                        let mut b = self.bindings[bid].clone();
                        b.strip_mw = true;
                        self.write_state(bid, b);
                    }
                }
                continue;
            }
            let name = self.text(l);
            if name == "_" {
                continue;
            }
            let (mut b, src_id, fields) = values[i].take().unwrap_or_else(|| {
                // One of several results of a call, or a comma-ok form.
                (Binding::unknown(true, "", self.fn_depth), None, Vec::new())
            });
            // `=` writes the declared name; `:=` writes a name the current
            // scope already declares and declares the others.
            let existing = if is_short {
                self.visible(name)
                    .filter(|&(_, depth)| depth == self.scopes.len())
                    .map(|(id, _)| id)
            } else {
                self.lookup_id(name)
            };
            let Some(existing) = existing else {
                b.decl_start = self.base + l.start();
                let bid = self.new_binding(b);
                self.store_fields(bid, fields);
                if let Some(sid) = src_id.filter(|&sid| self.later_writes_reach(sid)) {
                    self.mw_edges.push((sid, bid));
                }
                self.declare(name, bid);
                continue;
            };
            if let Some(sid) = src_id.filter(|&sid| self.later_writes_reach(sid)) {
                self.mw_edges.push((sid, existing));
            }
            self.write_state(existing, b);
            self.store_fields(existing, fields);
        }
        true
    }

    fn finish_range_or_recv(&mut self, node: Node) {
        let is_def = has_short_define(node);
        for item in node.field(b"left").map(list_items).unwrap_or_default() {
            let item = unparen(item);
            if item.ty() == b"identifier" {
                let name = self.text(item);
                if is_def {
                    let bid = self.new_binding(Binding::unknown(true, "", self.fn_depth));
                    self.declare(name, bid);
                } else if let Some(existing) = self.lookup_id(name) {
                    self.invalidate(existing);
                }
            }
        }
    }

    /// Assignment, as the Go implementation handles it:
    /// - every right side is evaluated before any left side is written;
    /// - a multi-value right side gives each name an unknown value;
    /// - a variable is one binding for its whole life: `=` changes the state
    ///   of the declared binding in place, never a shadow or a new binding;
    ///   `:=` does the same for a name its own scope declares and declares
    ///   the rest; parameters, receiver and named results share the scope of
    ///   the outermost body;
    /// - before an `if`, `for`, `switch` or `select`, every name written in any
    ///   of its branches (a loop's body and post statement included) becomes
    ///   unknown (`mark_written`);
    /// - inside a branch a write is known to the reads after it in that branch,
    ///   and leaving the branch restores the state from before (`end_branch`),
    ///   so the name is unknown after the construct;
    /// - a loop's condition, body and post statement form one branch, its init
    ///   statement stays in the enclosing region;
    /// - a write from a closure leaves the name unknown.
    fn assign(&mut self, name: &'a str, b: Binding<'a>) -> BindingId {
        let Some(bid) = self.lookup_id(name) else {
            let bid = self.new_binding(b);
            self.declare(name, bid);
            return bid;
        };
        self.write_state(bid, b);
        bid
    }

    /// Gives the variable `bid` the state `b`, in place: a variable is one
    /// binding for its whole life, so everything keyed on it keeps working.
    /// The old state goes to the write log for the enclosing branch.
    fn write_state(&mut self, bid: BindingId, mut b: Binding<'a>) {
        if let (Some((_, receivers)), Some(oid)) = (self.captured_uses.get_mut(&bid), b.use_origin)
        {
            receivers.push(oid);
        }
        if self.uncertain_calls.contains(&bid) || self.bindings[bid].fn_depth < self.fn_depth {
            self.uncertain_value(bid, self.bindings[bid].callable);
            self.uncertain_value(bid, b.callable);
        }
        if self.bindings[bid].fn_depth < self.fn_depth {
            // A write from a closure: out of sight, see `invalidate`.
            self.mark_rewritten(bid);
            b = self.unknown_like(bid, b.strip_mw);
        }
        if self.bindings[bid].addr_escaped {
            b = self.unknown_like(bid, b.strip_mw);
            b.addr_escaped = true;
        }
        let cur = &self.bindings[bid];
        b.decl_start = cur.decl_start;
        b.fn_depth = cur.fn_depth;
        b.local = cur.local;
        if b.type_name.is_empty() {
            b.type_name = cur.type_name;
        }
        b.strip_ever = cur.strip_ever || b.strip_mw;
        if b.source_binding == Some(bid) {
            b.source_binding = cur.source_binding;
        }
        self.bind_pointee(&mut b);
        self.link_chain(&mut b);
        let old = std::mem::replace(&mut self.bindings[bid], b);
        self.write_log.push((bid, old));
    }

    /// Makes a variable's value unknown in place, following the Go
    /// implementation's rules for writes the walk cannot see:
    /// - an address taken of the variable itself (`&v`): the variable escapes,
    ///   as in the Go resolver's `escape`: reads after it are unknown, routes
    ///   registered before keep their snapshot;
    /// - a field or element written (`v.f = x`, `v.f++`): not an invalidation,
    ///   as in the Go implementation, which only walks such a target;
    /// - a pointer-receiver method call, or `v` passed as a slice or map: no
    ///   invalidation, as in the Go implementation;
    /// - a write from a closure that captured `v`: `write_state` invalidates
    ///   and `mark_rewritten` suppresses the variable's earlier routes;
    /// - `v++`/`v--`: a visible write of an unknown value.
    fn invalidate(&mut self, bid: BindingId) {
        let b = self.unknown_like(bid, false);
        self.write_state(bid, b);
    }

    /// An unknown value in place of `old`, keeping what is known about it as
    /// middleware and as a non-router.
    fn unknown_like(&self, old: BindingId, strip_mw: bool) -> Binding<'a> {
        let o = &self.bindings[old];
        let mut b = Binding::unknown(true, o.type_name, o.fn_depth);
        b.callable_source = Some(old);
        b.decl_start = o.decl_start;
        b.strip_mw = strip_mw || o.strip_mw;
        b.mask_non_router = o.mask_non_router;
        b
    }

    /// Makes every declared name written inside `roots` unknown before the
    /// branches that hold them run.
    fn mark_written(&mut self, roots: &[Node]) -> bool {
        // Names the roots write and do not declare themselves, found by the
        // same scoped walk that finds written package variables.
        let mut written = HashSet::new();
        for &root in roots {
            let mut v = WrittenPkgVars {
                src: self.src,
                locals: ScopedNames::with_scope(),
                written: &mut written,
                addressed: None,
            };
            if !walk_scoped(root, self.src, &mut v, &mut self.budget) {
                return false;
            }
        }
        let mut names: Vec<&'a str> = written.into_iter().collect();
        names.sort_unstable();
        for name in names {
            if let Some(old) = self.lookup_id(name) {
                self.uncertain_value(old, self.bindings[old].callable);
                let b = self.unknown_like(old, false);
                self.assign(name, b);
            }
        }
        true
    }

    /// Leaving a branch restores each variable's state from before its
    /// writes; a value that may strip there still may after the branch.
    fn end_branch(&mut self, mark: usize, fields: usize) {
        // The write may not have executed. Keep both possible input
        // routers without applying one input's middleware to the other.
        while self.field_log.len() > fields {
            let Some((key, old)) = self.field_log.pop() else {
                break;
            };
            let Some(&new) = self.field_origins.get(&key) else {
                continue;
            };
            if old != new {
                let joined = self.new_field_origin(self.router_fields[key.1]);
                self.field_origins.insert(key, joined);
                if self.replaced_fields.contains(&key) {
                    self.note_field_write(key.0, key.1, joined);
                }
                self.holder_links.extend([(joined, old), (joined, new)]);
                self.field_sources
                    .insert(joined, vec![(old, true), (new, true)]);
            }
        }
        while self.write_log.len() > mark {
            let Some((bid, mut old)) = self.write_log.pop() else {
                break;
            };
            self.uncertain_value(bid, self.bindings[bid].callable);
            let cur = &self.bindings[bid];
            old.strip_mw |= cur.strip_mw;
            old.strip_ever |= cur.strip_ever;
            if cur.addr_escaped {
                // An escape is never rolled back: the variable stays unknown.
                let (strip_mw, strip_ever, chain) = (old.strip_mw, old.strip_ever, old.chain);
                old = self.unknown_like(bid, strip_mw);
                old.strip_ever = strip_ever;
                old.chain = chain;
                old.addr_escaped = true;
            }
            self.bindings[bid] = old;
        }
    }

    fn step_stmt(&mut self, node: Node, stack: &mut Vec<WalkTask>) -> bool {
        if is_aux_scope(node.ty()) && node.ty() != b"func_literal" {
            self.push_scope(false);
            if is_case(node.ty()) {
                self.open_region();
            }
            if node.ty() == b"for_statement" {
                // The body's start: a name declared in the `for` clause is
                // declared before the loop repeats.
                let body_start = node.field(b"body").map_or(node.start(), |b| b.start());
                if let Some(top) = self.scopes.last_mut() {
                    top.loop_start = Some(self.base + body_start);
                }
            }
            stack.push(WalkTask::PopScope(false));
            if is_case(node.ty()) {
                stack.push(WalkTask::EndBranch(
                    self.write_log.len(),
                    self.field_log.len(),
                ));
            }
            // An `if` or `for` keeps its init statement and condition in the
            // enclosing region; each branch and the loop open their own. The
            // names the branches write become unknown once the header ran.
            match node.ty() {
                b"if_statement" => {
                    for f in [b"alternative".as_slice(), b"consequence"] {
                        if let Some(b) = node.field(f) {
                            stack.push(WalkTask::Branch(b));
                        }
                    }
                    stack.push(WalkTask::MarkWritten(node));
                    for f in [b"condition".as_slice(), b"initializer"] {
                        if let Some(c) = node.field(f) {
                            stack.push(WalkTask::Stmt(c));
                        }
                    }
                }
                b"for_statement" => {
                    stack.push(WalkTask::LoopBranch(node));
                    stack.push(WalkTask::MarkWritten(node));
                    for c in node.children().into_iter().rev() {
                        match c.ty() {
                            b"range_clause" => stack.push(WalkTask::Stmt(c)),
                            b"for_clause" => {
                                if let Some(init) = c.field(b"initializer") {
                                    stack.push(WalkTask::Stmt(init));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    let children = node.children();
                    let first_case = children.iter().position(|c| is_case(c.ty()));
                    for (k, c) in children.into_iter().enumerate().rev() {
                        stack.push(WalkTask::Stmt(c));
                        if Some(k) == first_case {
                            stack.push(WalkTask::MarkWritten(node));
                        }
                    }
                }
            }
            return true;
        }
        match node.ty() {
            b"type_spec" | b"type_alias" => {
                if node.ty() == b"type_spec" {
                    self.declare_router_layout(node);
                }
                if let Some((name, base)) = type_binding(node, self.src, self.imports, |name| {
                    self.lookup_id(name)
                        .map(|id| self.bindings[id].type_binding.unwrap_or_default())
                }) {
                    let mut b = Binding::unknown(true, "", self.fn_depth);
                    b.type_binding = Some(base);
                    let id = self.new_binding(b);
                    self.declare(name, id);
                }
                return true;
            }
            b"type_switch_statement" => {
                self.push_scope(false);
                stack.push(WalkTask::PopScope(false));
                let init = node.field(b"initializer");
                let value = node.field(b"value");
                let alias = node.field(b"alias");
                for c in node.children().into_iter().rev() {
                    let is_hdr = [init, value, alias]
                        .into_iter()
                        .flatten()
                        .any(|h| h.start() == c.start() && h.end() == c.end());
                    if !is_hdr {
                        stack.push(WalkTask::Stmt(c));
                    }
                }
                stack.push(WalkTask::MarkWritten(node));
                if has_short_define(node) {
                    if let Some(a) = alias {
                        stack.push(WalkTask::FinishTypeSwitchAlias(a));
                    }
                }
                for pre in [value, init].into_iter().flatten() {
                    stack.push(WalkTask::Stmt(pre));
                }
                return true;
            }
            b"const_spec" => {
                let names = spec_names(node, self.src);
                let vals = node.field(b"value").map(list_items).unwrap_or_default();
                // The names enter scope only at the end of the ConstSpec.
                let values: Vec<_> = vals.iter().map(|&v| self.eval_string(v)).collect();
                let aligned = values.len() == names.len();
                for (i, cname) in names.iter().enumerate() {
                    let val = values.get(i).filter(|_| aligned).cloned().flatten();
                    let mut b = Binding::unknown(true, "", self.fn_depth);
                    b.const_val = val;
                    let bid = self.new_binding(b);
                    self.declare(cname, bid);
                }
                return true;
            }
            b"var_spec" => {
                let vals = node.field(b"value").map(list_items).unwrap_or_default();
                // Evaluate all initializers before filtering names or binding LHS names.
                stack.push(WalkTask::FinishVarSpec(node));
                stack.extend(vals.into_iter().rev().map(WalkTask::Expr));
                return true;
            }
            b"short_var_declaration" | b"assignment_statement" => {
                let is_short = node.ty() == b"short_var_declaration";
                stack.push(WalkTask::FinishAssign { node, is_short });
                push_operands(node, stack);
                return true;
            }
            b"range_clause" | b"receive_statement" => {
                stack.push(WalkTask::FinishRangeOrRecv(node));
                push_operands(node, stack);
                return true;
            }
            b"inc_dec_statement" => {
                if let Some(op) = node.children().into_iter().find(|c| c.ty() != b"comment") {
                    let op = unparen(op);
                    if op.ty() == b"identifier" {
                        if let Some(bid) = self.lookup_id(self.text(op)) {
                            self.invalidate(bid);
                        }
                    } else {
                        stack.push(WalkTask::Expr(op));
                    }
                }
                return true;
            }
            b"return_statement" => {
                let items: Vec<Node> = node.children().into_iter().flat_map(list_items).collect();
                self.note_router_return(&items);
                for item in items.into_iter().rev() {
                    stack.push(WalkTask::MarkEscapedReturn(item));
                    stack.push(WalkTask::Expr(item));
                }
                return true;
            }
            b"expression_statement" | b"go_statement" | b"defer_statement" | b"send_statement" => {
                stack.extend(node.children().into_iter().rev().map(WalkTask::Expr));
                return true;
            }
            b"call_expression"
            | b"binary_expression"
            | b"unary_expression"
            | b"composite_literal"
            | b"func_literal"
            | b"parenthesized_expression"
            | b"selector_expression"
            | b"index_expression"
            | b"slice_expression"
            | b"type_assertion_expression"
            | b"type_conversion_expression" => {
                return self.step_expr(node, stack);
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().rev().map(WalkTask::Stmt));
        true
    }

    fn walk_func(&mut self, func: Node, recv_ty: &'a str, fn_name: &'a str) -> bool {
        self.last_field_write = HashMap::new();
        self.owner = Some((recv_ty, fn_name));
        self.push_scope(true);
        if let Some(recv) = func.field(b"receiver") {
            for p in recv
                .children()
                .into_iter()
                .filter(|c| is_param_decl(c.ty()))
            {
                let bare = p.field(b"type").map_or("", |t| bare_type_name(t, self.src));
                for (pname, decl_start) in param_name_nodes(p, self.src) {
                    let mut b = if let Some(&fw) = self.embedded_routers.get(bare) {
                        Binding::known(String::new(), None, fw, true, bare, self.fn_depth)
                    } else {
                        Binding::unknown(true, bare, self.fn_depth)
                    };
                    b.decl_start = self.base + decl_start;
                    if p.field(b"type").is_some_and(|t| t.ty() == b"pointer_type") {
                        b.holder = Holder::Pointer;
                    }
                    let bid = self.new_binding(b);
                    self.bind_holder(((recv_ty, fn_name), None), bid);
                    self.declare(pname, bid);
                }
            }
        }
        if let Some(params) = func.field(b"parameters") {
            for (
                idx,
                Parameter {
                    name: pname,
                    start: decl_start,
                    ty,
                },
            ) in parameters(params, self.src).into_iter().enumerate()
            {
                let ty_text = self.text(ty);
                let bare = bare_type_name(ty, self.src);
                if pname == "_" {
                    continue;
                }
                let mut b = if let Some((fw, _)) = param_root_type(ty, self.src, self.imports) {
                    let oid = self.param_origins.get(&(recv_ty, fn_name, idx)).copied();
                    Binding::known(String::new(), oid, fw, true, bare, self.fn_depth)
                } else if is_http_client_type(ty, self.src, self.imports)
                    || matches!(ty_text, "*gin.Context" | "*fiber.Ctx" | "*echo.Context")
                {
                    let mut b = Binding::unknown(true, bare, self.fn_depth);
                    b.mask_non_router = true;
                    b
                } else if ty_text.contains('.')
                    || ty_text.contains("Group")
                    || is_builtin_type(bare)
                {
                    Binding::unknown(true, bare, self.fn_depth)
                } else if !bare.is_empty() && !bare.contains(['[', '(', '{', ' ']) {
                    Binding::untracked(bare, self.fn_depth)
                } else {
                    Binding::unknown(true, bare, self.fn_depth)
                };
                b.decl_start = self.base + decl_start;
                b.factory_slot = Some(idx);
                if ty.ty() == b"pointer_type" {
                    b.holder = Holder::Pointer;
                }
                let bid = self.new_binding(b);
                self.bind_holder(((recv_ty, fn_name), Some(idx)), bid);
                self.declare(pname, bid);
            }
        }
        self.declare_named_results(func);
        let ok = match func.field(b"body") {
            Some(body) => self.run_walk(WalkTask::BodyInScope(body)),
            None => true,
        };
        self.pop_scope(true);
        self.owner = None;
        ok
    }

    /// Named results are local variables of unknown value: they shadow a
    /// package name of the same spelling.
    fn declare_named_results(&mut self, func: Node) {
        let Some(result) = func
            .field(b"result")
            .filter(|r| r.ty() == b"parameter_list")
        else {
            return;
        };
        for p in result.children() {
            if p.ty() != b"parameter_declaration" {
                continue;
            }
            for (pname, decl_start) in param_name_nodes(p, self.src) {
                let mut b = Binding::unknown(true, "", self.fn_depth);
                b.decl_start = self.base + decl_start;
                let bid = self.new_binding(b);
                self.declare(pname, bid);
            }
        }
    }

    fn step_expr(&mut self, node: Node, stack: &mut Vec<WalkTask>) -> bool {
        match node.ty() {
            b"identifier" | b"selector_expression" => self.note_callable_read(node),
            b"keyed_element" => {
                // A field name in a composite literal is not a value read.
                if let Some((key, value)) = keyed_operands(node) {
                    if key.ty() == b"identifier" {
                        stack.push(WalkTask::Expr(value));
                        return true;
                    }
                }
            }
            b"func_literal" => {
                self.push_scope(true);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.literal = Some(self.base + node.start());
                }
                if let Some(params) = node.field(b"parameters") {
                    for p in params
                        .children()
                        .into_iter()
                        .filter(|c| is_param_decl(c.ty()))
                    {
                        let ty = p.field(b"type");
                        let ty_text = ty.map_or("", |t| self.text(t));
                        let bare = ty.map_or("", |t| bare_type_name(t, self.src));
                        let mask_non_router = ty
                            .is_some_and(|t| is_http_client_type(t, self.src, self.imports))
                            || matches!(ty_text, "*gin.Context" | "*fiber.Ctx" | "*echo.Context");
                        for (pname, decl_start) in param_name_nodes(p, self.src) {
                            let mut b = self
                                .literal_routers
                                .remove(&decl_start)
                                .unwrap_or_else(|| Binding::unknown(true, bare, self.fn_depth));
                            b.fn_depth = self.fn_depth;
                            b.mask_non_router = mask_non_router;
                            b.decl_start = self.base + decl_start;
                            let bid = self.new_binding(b);
                            self.declare(pname, bid);
                        }
                    }
                }
                self.declare_named_results(node);
                stack.push(WalkTask::PopScope(true));
                if let Some(b) = node.field(b"body") {
                    stack.push(WalkTask::BodyInScope(b));
                }
                return true;
            }
            b"unary_expression" => {
                if node
                    .field(b"operator")
                    .is_some_and(|op| self.text(op) == "&")
                {
                    if let Some(operand) = node.field(b"operand").map(unparen) {
                        if operand.ty() == b"identifier" {
                            if let Some(bid) = self.lookup_id(self.text(operand)) {
                                if self.bindings[bid].mux_value {
                                    return true;
                                }
                                self.mark_escaped(operand, false);
                                // As the Go resolver's `escape`: reads after
                                // this are unknown; earlier routes keep their
                                // snapshot.
                                self.invalidate(bid);
                                self.bindings[bid].addr_escaped = true;
                            }
                        }
                    }
                }
            }
            b"composite_literal" => {
                // http.Server{Handler: mux} marks mux as served.
                let is_http_server = node.field(b"type").map(unstar).is_some_and(|ty| {
                    ty.ty() == b"qualified_type"
                        && ty
                            .field(b"package")
                            .is_some_and(|p| framework_of(self.text(p), self.imports) == "http")
                        && ty.field(b"name").is_some_and(|n| self.text(n) == "Server")
                });
                if is_http_server {
                    if let Some(body) = node.field(b"body") {
                        for elt in body.children() {
                            if elt.ty() != b"keyed_element" {
                                continue;
                            }
                            let parts: Vec<Node> = elt
                                .children()
                                .into_iter()
                                .filter(|c| c.ty() != b"comment")
                                .collect();
                            if parts.len() >= 2 {
                                let kn = parts[0]
                                    .children()
                                    .into_iter()
                                    .find(|c| c.ty() != b"comment")
                                    .unwrap_or(parts[0]);
                                let vn = parts[parts.len() - 1]
                                    .children()
                                    .into_iter()
                                    .find(|c| c.ty() != b"comment")
                                    .filter(|_| parts[parts.len() - 1].ty() == b"literal_element")
                                    .unwrap_or(parts[parts.len() - 1]);
                                let vn = unparen(vn);
                                if self.text(kn) == "Handler" && vn.ty() == b"identifier" {
                                    if let Some(bid) = self.lookup_id(self.text(vn)) {
                                        if let Some(oid) = self.bindings[bid].origin {
                                            self.origins[oid].served = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            b"call_expression" => {
                return self.step_call(node, stack);
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().rev().map(WalkTask::Expr));
        true
    }

    fn router_argument(&mut self, arg: Node) -> Option<(Binding<'a>, Option<BindingId>)> {
        let arg = unparen(arg);
        if arg.ty() == b"unary_expression"
            && arg
                .field(b"operand")
                .is_some_and(|n| unparen(n).ty() == b"composite_literal")
            && constructor_framework(arg, self.src, self.imports, |n| self.is_declared(n)).is_some()
        {
            return self.eval_value(arg);
        }
        self.resolve_receiver(arg).filter(|(b, _)| !b.nil_router)
    }

    fn call_router(
        &mut self,
        receiver: Option<Node>,
        target: Option<Callable<'a>>,
    ) -> Option<(Binding<'a>, Option<BindingId>)> {
        if let Some(id) = target.and_then(Callable::saved) {
            return Some((self.bindings[id].clone(), Some(id)));
        }
        let (b, id) = self.resolve_receiver(receiver?)?;
        if b.nil_router && b.framework == "http" {
            return None;
        }
        if let Some(c) = target {
            if !c.framework.is_empty()
                && (b.kind != BindingKind::Known || b.framework != c.framework)
            {
                return None;
            }
        }
        Some((b, id))
    }

    fn step_call(&mut self, node: Node, stack: &mut Vec<WalkTask>) -> bool {
        // Keep the existing file budget for calls nested in deep blocks.
        if !charge(&mut self.budget, 2 * self.scopes.len() + 1) {
            return false;
        }
        let Some(fun) = node.field(b"function").map(unparen) else {
            return true;
        };
        // Keep the raw syntax for evaluation order, and one aligned list
        // for every operation on the callee's formal parameters.
        let raw_args = call_args(node);
        let raw_recv = (fun.ty() == b"selector_expression")
            .then(|| fun.field(b"operand"))
            .flatten()
            .map(unparen);
        let target = self.callable(fun);
        if fun.ty() == b"identifier" {
            if let Some(id) = self.lookup_id(self.text(fun)) {
                if let Some(source) = self.bindings[id].callable_source {
                    self.uncertain_calls.insert(source);
                }
                if self.later_writes_reach(id) {
                    self.uncertain_calls.insert(id);
                }
            }
        }
        let (recv_node, args) = target.map_or((raw_recv, raw_args.as_slice()), |c| {
            c.operands(raw_recv, &raw_args)
        });
        let saved = target.and_then(Callable::saved);
        let declared = target.is_some_and(|c| self.helpers.has_own_method(c.key.0, c.key.1));
        let method = if declared {
            ""
        } else {
            target.map_or_else(|| callee_name(fun, self.src), |c| c.key.1)
        };
        // The executable part of the callee: a selector's receiver, or the
        // whole callee when it is not a plain name (a call, an index, a type
        // assertion or a function literal; parentheses are already removed).
        let callee = raw_recv.or((fun.ty() != b"identifier").then_some(fun));

        let package = |rn: Node| {
            if rn.ty() == b"identifier" && !self.is_local_declared(self.text(rn)) {
                framework_of(self.text(rn), self.imports)
            } else {
                ""
            }
        };
        let pkg_fw = target
            .filter(|c| c.receiver == Receiver::Package)
            .map_or("", |c| c.framework);
        let default_client = recv_node.is_some_and(|rn| {
            callee_name(rn, self.src) == "DefaultClient"
                && rn
                    .field(b"operand")
                    .map(unparen)
                    .is_some_and(|p| package(p) == "http")
        });
        let is_serve = is_serve_call(pkg_fw, method);
        // Serve calls (`http.ListenAndServe`, `httptest.NewServer`, `r.Run`, ...).
        if is_self_serve_method(method) {
            if let Some(oid) = saved.and_then(|id| self.bindings[id].origin) {
                self.origins[oid].served = true;
            }
        }
        if is_serve {
            if let Some(&target) = args.last() {
                let mut target = unparen(target);
                // `ListenAndServe(addr, &mux)` serves `mux`.
                if target.ty() == b"unary_expression"
                    && target
                        .field(b"operator")
                        .is_some_and(|op| self.text(op) == "&")
                {
                    if let Some(op) = target.field(b"operand") {
                        target = unparen(op);
                    }
                }
                if target.ty() == b"identifier" {
                    if let Some(bid) = self.lookup_id(self.text(target)) {
                        if let Some(oid) = self.bindings[bid].origin {
                            self.origins[oid].served = true;
                        }
                    }
                } else if let Some((_, oid)) = self.field_router(target) {
                    // A field mux served directly is placed, as on main.
                    if self.origins[oid].framework == "http" {
                        self.origins[oid].served = true;
                        self.origins[oid].unplaced = false;
                    }
                }
            }
        } else if let Some(rn) =
            recv_node.filter(|n| is_self_serve_method(method) && n.ty() == b"identifier")
        {
            if let Some(bid) = self.lookup_id(self.text(rn)) {
                if let Some(oid) = self.bindings[bid].origin {
                    self.origins[oid].served = true;
                }
            }
        }

        // A strip call consumes the same formal positions as forwarding.
        // Same-file stripping helper calls, including a field called as
        // a function and a local copy of the middleware.
        let strip_mask = target
            .and_then(|c| self.helpers.mask(c, args.len()))
            .or_else(|| {
                (fun.ty() == b"identifier"
                    && self
                        .lookup_id(self.text(fun))
                        .is_some_and(|id| self.bindings[id].strip_mw))
                .then_some(&[true][..])
            });
        if let Some(mask) = strip_mask {
            // Copy only positions with an actual argument, before mutating
            // origins. A long signature need not be copied at every read.
            let stripped: Vec<_> = mask
                .iter()
                .zip(args)
                .filter_map(|(&strip, &arg)| strip.then_some(arg))
                .collect();
            for arg in stripped {
                if !self.mark_opaque_in(arg) {
                    return false;
                }
            }
        }

        // `r.Use(mw...)` tracks both immediate and deferred StripPrefix middleware.
        let use_origin = match fun.ty() {
            _ if method == "Use" && recv_node.is_some() => self
                .call_router(recv_node, target)
                .and_then(|(b, _)| b.origin),
            b"identifier" => self.lookup_id(self.text(fun)).and_then(|id| {
                let oid = self.bindings[id].use_origin?;
                if !self.later_writes_reach(id) {
                    return Some(oid);
                }
                if let Some(&(effect, _)) = self.captured_uses.get(&id) {
                    return Some(effect);
                }
                let effect = self.new_origin("", false, false);
                self.captured_uses.insert(id, (effect, vec![oid]));
                Some(effect)
            }),
            _ => None,
        };
        if let Some(oid) = use_origin {
            if !self.apply_middleware(args, oid) {
                return false;
            }
        }

        // `r.Mount(prefix, sub)` attaches sub's Origin to r's Origin.
        if method == "Mount" && args.len() == 2 {
            if recv_node.is_some() || saved.is_some() {
                let mapped = target;
                let target = unparen(args[1]);
                // A mounted `With` result: the routers inside it are unknown.
                if matches!(self.router_step(target), Some((_, RouterStep::With(_), _))) {
                    if !self.mark_opaque_in(target) {
                        return false;
                    }
                } else {
                    let sub = self.resolve_receiver(target);
                    let t_oid = sub.as_ref().and_then(|(b, _)| b.origin);
                    // Only a whole chi or fiber router strips the mount prefix; a
                    // group of one carries a prefix of its own.
                    let sub_is_plain_router = sub.as_ref().is_some_and(|(b, _)| {
                        b.kind == BindingKind::Known
                            && b.prefix.is_empty()
                            && matches!(b.framework, "chi" | "fiber")
                    });
                    // The receiver's own prefix (a `Route`/`Group` closure
                    // parameter) is part of the mount prefix.
                    let recv = self
                        .call_router(recv_node, mapped)
                        .filter(|(b, _)| b.kind == BindingKind::Known)
                        .and_then(|(b, _)| Some((b.origin?, b.prefix)));
                    let full_prefix = |seg: String| {
                        recv.as_ref()
                            .filter(|(_, p)| p.len().saturating_add(seg.len()) <= MAX_PREFIX_BYTES)
                            .map(|(oid, p)| (*oid, crate::edges::routes::join(p, &seg)))
                    };
                    if let Some(call) = self.factory_target(target, t_oid) {
                        if let Some((receiver, prefix)) = self
                            .eval_string(args[0])
                            .filter(|p| p.starts_with('/'))
                            .and_then(full_prefix)
                        {
                            self.record_mount(receiver, prefix, call, t_oid);
                        }
                    } else if let Some(toid) = t_oid {
                        let field = self.origins[toid].field_group;
                        if let Some(shared) = field {
                            self.origins[shared].opaque = true;
                        }
                        if let Some((roid, prefix)) = self
                            .eval_string(args[0])
                            .filter(|p| {
                                p.starts_with('/')
                                    && field.is_none()
                                    && sub_is_plain_router
                                    && self.origins[toid].region == self.current_region()
                            })
                            .and_then(full_prefix)
                        {
                            let t = &mut self.origins[toid];
                            t.mounts += 1;
                            if t.mounts == 1 {
                                t.mount_parent = Some(roid);
                                t.mount_prefix = prefix;
                            } else {
                                t.opaque = true;
                            }
                        } else {
                            self.origins[toid].opaque = true;
                        }
                    } else if !self.mark_opaque_in(target) {
                        return false;
                    }
                }
            }
        }

        // `Group` / `Route` / `Mount` / `PathPrefix` / `StripPrefix` masks & closures.
        if matches!(
            method,
            "Group" | "Route" | "Mount" | "PathPrefix" | "StripPrefix"
        ) {
            if let Some(&first) = args.first() {
                if first.ty() != b"func_literal" {
                    self.spans.push((first.start(), first.end()));
                }
                if matches!(method, "Route" | "Group") {
                    if let Some(&closure) = args.iter().find(|n| n.ty() == b"func_literal") {
                        let seed = self.call_router(recv_node, target).and_then(|(pb, pbid)| {
                            if !matches!(pb.kind, BindingKind::Known | BindingKind::Untracked) {
                                return Some((Binding::unknown(true, "", self.fn_depth + 1), None));
                            }
                            let prefix = if first.ty() == b"func_literal" {
                                pb.prefix.clone()
                            } else {
                                let seg = self.eval_string(first)?;
                                if !seg.starts_with('/')
                                    || pb.prefix.len().saturating_add(seg.len()) > MAX_PREFIX_BYTES
                                {
                                    return Some((
                                        Binding::unknown(true, "", self.fn_depth + 1),
                                        None,
                                    ));
                                }
                                crate::edges::routes::join(&pb.prefix, &seg)
                            };
                            // The callback's router: a child placed where its
                            // parent is; middleware applied inside it covers
                            // the child and its descendants only.
                            let child = pb.origin.map(|parent| {
                                let c = self.new_origin(pb.framework, false, false);
                                let o = &mut self.origins[c];
                                o.mounts = 1;
                                o.mount_parent = Some(parent);
                                c
                            });
                            let mut b = Binding::known(
                                prefix,
                                child,
                                pb.framework,
                                true,
                                "",
                                self.fn_depth + 1,
                            );
                            b.source_binding = pbid;
                            Some((b, pbid))
                        });
                        self.pending_callbacks.push(seed);
                        let idx = self.pending_callbacks.len() - 1;
                        stack.push(WalkTask::EnterCallback(closure, idx));
                        let others = raw_args
                            .iter()
                            .copied()
                            .filter(|a| a.ty() != b"func_literal");
                        push_call_operands(stack, callee, others.collect());
                        return true;
                    }
                }
            }
            push_call_operands(stack, callee, raw_args);
            return true;
        }

        // Same-file parameter forwarding + mountable escape tracking.
        let is_pkg_http = pkg_fw == "http";
        let mut param_consumed = vec![false; args.len()];
        let mut updates = HolderUpdates::new();
        if fun.ty() == b"func_literal" {
            if let Some(params) = fun.field(b"parameters") {
                for (slot, (p, &arg)) in parameters(params, self.src)
                    .into_iter()
                    .zip(args)
                    .enumerate()
                {
                    if p.name == "_" {
                        continue;
                    }
                    if let Some((fw, _)) = param_root_type(p.ty, self.src, self.imports) {
                        if let Some((mut b, id)) = self.router_argument(arg) {
                            if b.kind == BindingKind::Known && b.framework == fw {
                                b.source_binding = id;
                                self.literal_routers.insert(p.start, b);
                                param_consumed[slot] = true;
                            }
                        }
                    }
                }
            }
        } else if let Some(target) = target {
            if !self.forward(
                self.base + node.end(),
                target,
                recv_node,
                args,
                &mut param_consumed,
                &mut updates,
            ) {
                return false;
            }
        }

        // Mask HTTP client / non-router calls.
        let recv_is_non_router = recv_node.is_some_and(|rn| {
            let rn = receiver_base(rn, self.src);
            rn.ty() == b"identifier"
                && self.lookup_id(self.text(rn)).is_some_and(|bid| {
                    let b = &self.bindings[bid];
                    b.mask_non_router
                        || (b.kind == BindingKind::Untracked
                            && declared
                            && !self.embedded_routers.contains_key(b.type_name))
                })
        });
        // After an unknown assignment the declared method still tells
        // us how arguments align. It does not prove a non-router value.
        if (declared && target.is_some_and(|c| c.receiver != Receiver::Bound))
            || (fun.ty() == b"identifier" && target.is_none() && self.is_declared(self.text(fun)))
            || recv_is_non_router
            || pkg_fw == "fiber"
            || default_client
            || (fun.ty() == b"identifier" && method.ends_with("Request"))
            || matches!(
                (pkg_fw, method),
                ("http", "Get" | "Post" | "Head" | "PostForm")
                    | ("http" | "httptest", "NewRequest" | "NewRequestWithContext")
            )
        {
            for arg in args {
                if matches!(
                    arg.ty(),
                    b"interpreted_string_literal" | b"raw_string_literal"
                ) {
                    self.spans.push((arg.start(), arg.end()));
                }
            }
        } else if let Some((index, order)) = registration(method) {
            if args.len() >= index + 2 {
                let arg = args[index];
                self.spans.push((arg.start(), arg.end()));
                if method == "Handle" && !self.text(args[0]).starts_with("\"/") {
                    self.spans.push((args[1].start(), args[1].end()));
                }
                let is_chained = recv_node.is_some_and(|rn| {
                    matches!(self.router_step(rn), Some((_, RouterStep::Group(_), _)))
                });
                let resolved = if is_pkg_http {
                    Some((
                        Binding::known(String::new(), None, "http", false, "", 0),
                        None,
                    ))
                } else {
                    self.call_router(recv_node, target)
                };
                if let Some((binding, binding_id)) = resolved {
                    if binding.is_http()
                        && method == "Handle"
                        && args.len() == 2
                        && !self.observe_mux_mount(args[1])
                    {
                        return false;
                    }
                    if let Some(path) = self.eval_string(arg) {
                        let verb = if binding.is_http() {
                            path.split_once([' ', '\t'])
                                .filter(|(m, _)| {
                                    !m.is_empty() && m.bytes().all(|c| c.is_ascii_uppercase())
                                })
                                .map(|(m, _)| m.to_owned())
                        } else {
                            None
                        };
                        // Multi-argument registrations have route evidence but no
                        // resolved handler call. Their operands remain value uses.
                        let operand = match args {
                            [_, arg] if index == 0 => self.handler_operand(*arg, order == 1),
                            _ => None,
                        };
                        let h = operand.map_or(Handler::Inline, |expr| self.handler_value(expr));
                        let line = unsafe { ts_node_start_point(node).row } as usize + 1;
                        let chain = binding_id.and_then(|id| self.bindings[id].chain);
                        self.candidates.push(Candidate {
                            file: self.file,
                            owner: self.owner,
                            order,
                            offset: node.start(),
                            line,
                            end_line: unsafe { ts_node_end_point(node).row } as usize + 1,
                            path,
                            handler: h,
                            handler_span: operand.map(|expr| (expr.start(), expr.end())),
                            verb,
                            is_chained,
                            is_pkg_http,
                            binding,
                            chain,
                        });
                    }
                }
            }
        }

        // Escape check for router arguments passed to unknown callees (not Serve/Strip/Mount/forwarded param).
        for (i, &arg) in args.iter().enumerate() {
            if !is_serve && !param_consumed[i] && method != "Mount" && method != "Use" {
                let arg_u = unparen(arg);
                let oid = if arg_u.ty() == b"identifier" {
                    self.lookup_id(self.text(arg_u))
                        .and_then(|bid| self.bindings[bid].origin)
                } else {
                    self.field_router(arg_u).map(|(_, oid)| oid)
                };
                if let Some(oid) = oid {
                    // As on main: a ServeMux passed as the last of several
                    // arguments (`cors(cfg, mux)`) is served by that call.
                    let served_by_wrapper = self.origins[oid].framework == "http"
                        && args.len() >= 2
                        && i == args.len() - 1;
                    if served_by_wrapper {
                        self.origins[oid].served = true;
                        self.origins[oid].unplaced = false;
                    } else if self.origins[oid].mountable && arg_u.ty() == b"identifier" {
                        self.origins[oid].escaped = true;
                    }
                }
            }
        }
        if !updates.is_empty() {
            self.pending_holder_fields.push(updates);
            stack.push(WalkTask::PublishHolderFields);
        }
        push_call_operands(stack, callee, raw_args);
        true
    }

    /// Enters a `Route`/`Group` callback once its call's receiver and other
    /// arguments were walked: the first parameter is seeded with the router.
    fn enter_callback(&mut self, closure: Node, idx: usize, stack: &mut Vec<WalkTask>) {
        let seed = self.pending_callbacks.get_mut(idx).and_then(Option::take);
        self.push_scope(true);
        if let Some(params) = closure.field(b"parameters") {
            for (i, p) in parameters(params, self.src).into_iter().enumerate() {
                if p.name == "_" {
                    continue;
                }
                let bare = bare_type_name(p.ty, self.src);
                let b = if i == 0 {
                    seed.as_ref().map_or_else(
                        || Binding::unknown(true, bare, self.fn_depth),
                        |(sb, _)| sb.clone(),
                    )
                } else {
                    Binding::unknown(true, bare, self.fn_depth)
                };
                let bid = self.new_binding(b);
                self.declare(p.name, bid);
            }
        }
        stack.push(WalkTask::PopScope(true));
        if let Some(b) = closure.field(b"body") {
            stack.push(WalkTask::BodyInScope(b));
        }
    }

    /// Whether a closure wrote a declaration along a provenance chain; one
    /// budget unit per node.
    fn chain_rewritten(&mut self, mut chain: Option<usize>) -> Option<bool> {
        while let Some(i) = chain {
            if !charge(&mut self.budget, 1) {
                return None;
            }
            let n = self.chain_nodes.get(i)?;
            if n.decl != 0 && self.rewritten_decls.contains(&n.decl) {
                return Some(true);
            }
            chain = n.parent;
        }
        Some(false)
    }

    /// (bad, unplaced) over the arguments forwarded to one parameter key;
    /// one budget unit per argument.
    fn judge_args(&mut self, key: (&'a str, &'a str, usize)) -> Option<(bool, bool)> {
        let (mut bad, mut unplaced) = (false, false);
        let n_args = self.param_args.get(&key).map_or(0, Vec::len);
        for k in 0..n_args {
            if !charge(&mut self.budget, 1) {
                return None;
            }
            let arg = self.param_args.get(&key).and_then(|a| a.get(k))?;
            let (arg_chain, arg_kind, arg_prefix_empty, arg_origin) =
                (arg.chain, arg.kind, arg.prefix.is_empty(), arg.origin);
            // A forwarded router a closure rewrote is unknown.
            if self.chain_rewritten(arg_chain)? {
                bad = true;
            } else if arg_kind == BindingKind::Known && arg_prefix_empty {
                if let Some(aoid) = arg_origin {
                    match mounts::locate(&self.origins, aoid, 0) {
                        Some(location)
                            if location.prefix.is_empty() && location.factory.is_none() =>
                        {
                            if !location.placed {
                                unplaced = true;
                            }
                        }
                        _ => bad = true,
                    }
                }
            } else {
                bad = true;
            }
        }
        Some((bad, unplaced))
    }

    // A closure assigning a field changes the storage, not the router
    // previously read from it. Only pointer parameters share that storage.
    fn propagate_field_writes(&mut self) -> bool {
        if self.holder_params.is_empty() {
            return true;
        }
        let mut writes = HashSet::new();
        for (&key, &id) in &self.field_bindings {
            if self.rewritten_decls.contains(&self.bindings[id].decl_start) {
                writes.insert(key);
            }
        }
        if writes.is_empty() && self.replaced_fields.is_empty() {
            return true;
        }
        let mut callers = HashMap::new();
        let mut callees = HashMap::new();
        for param in self.holder_params.values() {
            let Some(id) = param.pointer else { continue };
            for call in &param.callers {
                let owner = call.owner;
                for &(field, _) in &param.fields {
                    callers
                        .entry((id, field))
                        .or_insert_with(Vec::new)
                        .push((owner, field));
                    callees
                        .entry((owner, field))
                        .or_insert_with(Vec::new)
                        .push((id, field));
                }
            }
        }
        if !spread(&mut self.replaced_fields, &callers, &mut self.budget)
            || !spread(&mut writes, &callers, &mut self.budget)
            || !spread(&mut writes, &callees, &mut self.budget)
        {
            return false;
        }
        for key in writes {
            if let Some(&id) = self.field_bindings.get(&key) {
                self.rewritten_decls.insert(self.bindings[id].decl_start);
            }
        }
        true
    }

    // Collect reads and writes by the caller's outgoing slot. Value
    // arguments never publish writes, even if they contain the same router.
    fn holder_exits(&mut self) -> Option<HashMap<OriginId, FieldExit>> {
        let mut exits = HashMap::new();
        let unused = FieldAccess::default();
        for param in self.holder_params.values() {
            for (index, &(field, formal)) in param.fields.iter().enumerate() {
                // An unnamed receiver or blank parameter has no binding
                // in the body. Its outgoing slot still carries the input
                // unless another argument writes to that same slot.
                let key = param.pointer.map(|id| (id, field));
                let access = key.map_or(&unused, |key| &self.pointer_fields[&key]);
                if param.callers.is_empty() {
                    for &(read, previous) in &access.reads {
                        self.holder_links
                            .extend([(read, previous), (previous, read)]);
                    }
                }
                for call in &param.callers {
                    let work = access.writes.len().saturating_add(access.reads.len());
                    if !charge(&mut self.budget, work.saturating_mul(WORK_PER_FIELD_LINK)) {
                        return None;
                    }
                    let exit = exits
                        .entry(call.outputs[index])
                        .or_insert_with(|| FieldExit {
                            site: call.site,
                            input: formal,
                            written: None,
                            access: FieldAccess::default(),
                        });
                    if let Some(key) = key.filter(|k| self.replaced_fields.contains(k)) {
                        let value = self.field_origins[&key];
                        exit.written = exit.written.max(Some(value));
                    }
                    exit.access.writes.extend_from_slice(&access.writes);
                    exit.access.reads.extend_from_slice(&access.reads);
                }
            }
        }
        Some(exits)
    }

    // Resolve pointer writes after walking every body, independent of
    // declaration order. A formal input stands for the actual router at
    // this call, while a fresh router carries the callee's own effects.
    fn link_holder_outputs(&mut self) -> bool {
        let Some(exits) = self.holder_exits() else {
            return false;
        };
        let mut pending = Vec::new();
        for (out, mut exit) in exits {
            // An unchanged argument cannot restore the entry router over
            // a write through another pointer to the same storage.
            let value = exit.written.unwrap_or(exit.input);
            pending.push((value, exit.site, out, false));
            if exit.access.reads.is_empty() {
                continue;
            }
            exit.access.writes.sort_unstable();
            let mut versions = HashMap::from([(value, out)]);
            for (read, previous) in exit.access.reads {
                let before = exit.access.writes.partition_point(|&w| w < read);
                let source = exit.access.writes[..before]
                    .last()
                    .map_or(previous, |&w| w.max(previous));
                // Keep an intermediate router separate if another write
                // followed this read. Only this invocation sees the effect.
                let actual = *versions.entry(source).or_insert_with(|| {
                    let group = self.origins[out].field_group.unwrap_or(out);
                    let version = self.new_field_origin(group);
                    pending.push((source, exit.site, version, false));
                    version
                });
                self.holder_inputs.insert((exit.site, read), actual);
                self.holder_links.push((read, actual));
            }
        }
        // A helper can itself pass the holder to another helper. When a
        // returned value acquires a source, revisit only the uses waiting
        // for that value. Each projection runs once, even for recursion.
        // The initial items were charged when the fields were projected.
        let mut uses: HashMap<OriginId, HashSet<(usize, OriginId, bool)>> = HashMap::new();
        while let Some((value, site, out, conditional)) = pending.pop() {
            if !uses
                .entry(value)
                .or_default()
                .insert((site, out, conditional))
            {
                continue;
            }
            if let Some(&input) = self.holder_inputs.get(&(site, value)) {
                if conditional {
                    // Either input can hide the result. An installation on
                    // one branch cannot change the saved router on another.
                    self.possible_inputs.push((input, out));
                } else {
                    self.holder_links.extend([(input, out), (out, input)]);
                }
                self.field_sources
                    .entry(out)
                    .or_default()
                    .push((input, conditional));
                if let Some(waiting) = uses.get(&out) {
                    if !charge(
                        &mut self.budget,
                        waiting.len().saturating_mul(WORK_PER_FIELD_LINK),
                    ) {
                        return false;
                    }
                    for &(caller, dest, branch) in waiting {
                        pending.push((input, caller, dest, conditional || branch));
                    }
                }
            } else {
                self.holder_links.push((value, out));
                if let Some(sources) = self.field_sources.get(&value) {
                    if !charge(
                        &mut self.budget,
                        sources.len().saturating_mul(WORK_PER_FIELD_LINK),
                    ) {
                        return false;
                    }
                    for &(source, branch) in sources {
                        pending.push((source, site, out, conditional || branch));
                    }
                }
            }
        }
        true
    }

    // Methods without visible call sites have the receiver declared by the
    // type. Once there are concrete calls, only the actual owners connect
    // their fields. A free parameter never joins this group by type alone.
    fn link_receivers(&mut self) {
        let mut receivers = HashMap::new();
        for (&((ty, _), slot), param) in &self.holder_params {
            if slot.is_some() || param.called {
                continue;
            }
            for &(field, oid) in &param.fields {
                if let Some(prev) = receivers.insert((ty, field), oid) {
                    self.holder_links.push((prev, oid));
                    self.holder_links.push((oid, prev));
                }
            }
        }
    }

    // First propagate a function's own effects back to its callers. Only
    // then carry placement into registrations in callees. Sending the latter
    // back through a shared parameter would conflate unrelated arguments.
    fn propagate_installations(&mut self) -> bool {
        self.link_receivers();
        if self.installed_strip.is_empty() && self.holder_links.is_empty() {
            return true;
        }
        let mut callers: HashMap<OriginId, Vec<OriginId>> = std::mem::take(&mut self.captured_uses)
            .into_values()
            .collect();
        for (key, args) in &self.param_args {
            let Some(&oid) = self.param_origins.get(key) else {
                continue;
            };
            if !charge(&mut self.budget, args.len()) {
                return false;
            }
            for arg in args {
                if let Some(parent) = arg.origin {
                    // A factory result has no known path until it is mounted,
                    // but its instance can already receive middleware.
                    if arg.prefix.is_empty()
                        && (arg.kind == BindingKind::Known || self.mounted.is_alias(parent))
                    {
                        callers.entry(oid).or_default().push(parent);
                    }
                }
            }
        }
        let mut callees: HashMap<OriginId, Vec<OriginId>> = HashMap::new();
        let mut served = HashSet::new();
        for &(formal, actual) in &self.holder_links {
            callers.entry(formal).or_default().push(actual);
            callees.entry(actual).or_default().push(formal);
            for oid in [formal, actual] {
                if self.origins[oid].served && self.origins[oid].framework == "http" {
                    served.insert(oid);
                }
            }
        }
        for &(input, output) in &self.possible_inputs {
            callees.entry(input).or_default().push(output);
        }
        for links in [callers, callees] {
            if !spread(&mut self.installed_strip, &links, &mut self.budget)
                || !spread(&mut served, &links, &mut self.budget)
            {
                return false;
            }
        }
        for &oid in &self.installed_strip {
            self.origins[oid].opaque = true;
        }
        for oid in served {
            self.origins[oid].served = true;
            self.origins[oid].unplaced = false;
        }
        true
    }

    fn propagate_mw_and_taint_params(&mut self) -> bool {
        // Propagate strip_ever along alias edges.
        loop {
            let mut changed = false;
            for &(from, to) in &self.mw_edges {
                if !charge(&mut self.budget, 1) {
                    return false;
                }
                if self.bindings[from].strip_ever && !self.bindings[to].strip_ever {
                    self.bindings[to].strip_ever = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (&bid, oids) in &self.mw_use_observers {
            if self.bindings[bid].strip_ever {
                self.installed_strip.extend(oids);
            }
        }

        if !self.mounted.propagate_middleware(&mut self.budget)
            || !self.propagate_field_writes()
            || !self.link_holder_outputs()
            || !self.propagate_installations()
        {
            return false;
        }

        let mut escaped: HashSet<_> = self.callable_reads.values().copied().collect();
        for &(id, key) in &self.uncertain_values {
            if self.uncertain_calls.contains(&id) {
                escaped.insert(key);
            }
        }
        loop {
            let mut changed = false;
            let mut shared_verdicts: HashMap<(&'a str, &'a str, usize), (bool, bool)> =
                HashMap::new();
            let keys: Vec<_> = self.param_origins.iter().map(|(&k, &o)| (k, o)).collect();
            for (key, oid) in keys {
                if !charge(&mut self.budget, 1) {
                    return false;
                }
                if self.origins[oid].opaque {
                    continue;
                }
                // A function used other than as a call hides its callers.
                let mut bad = escaped.contains(&(key.0, key.1))
                    || (!key.0.is_empty() && escaped.contains(&("*", key.1)));
                let mut unplaced = false;
                let Some((b0, u0)) = self.judge_args(key) else {
                    return false;
                };
                bad |= b0;
                unplaced |= u0;
                if !key.0.is_empty() {
                    // Calls through an unknown or promoted receiver: one
                    // shared list per method name, judged once per round.
                    let shared = ("*", key.1, key.2);
                    let verdict = match shared_verdicts.get(&shared) {
                        Some(&v) => v,
                        None => {
                            let Some(v) = self.judge_args(shared) else {
                                return false;
                            };
                            shared_verdicts.insert(shared, v);
                            v
                        }
                    };
                    bad |= verdict.0;
                    unplaced |= verdict.1;
                }
                if bad {
                    self.origins[oid].opaque = true;
                    changed = true;
                } else if unplaced && !self.origins[oid].unplaced {
                    self.origins[oid].unplaced = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        true
    }

    /// What emission reads, and why each read is safe:
    /// - `c.binding` (prefix, origin, framework) and `c.chain` are
    ///   snapshots taken when the route was registered; later writes to the
    ///   router variable never reach them, and emission reads no variable.
    /// - `rewritten_decls` is a watcher: a closure that captured one of the
    ///   snapshot's declarations and writes it may run before or after the
    ///   registration, so a closure write anywhere suppresses the route.
    /// - `origins` (opaque, served, mounts, mount prefix, escaped, unplaced)
    ///   are watchers on the router object: `StripPrefix`, `Mount`, a captured
    ///   stripping middleware or a serve call after the registration still
    ///   decide where the route is served.
    fn emit(
        mut self,
        files: &[Source],
        malformed: bool,
        out: &mut [GoRoutes],
        index: &HandlerIndex,
    ) {
        // One pass over the provenance nodes, parents first: a node is
        // rewritten when its declaration or an ancestor's was closure-written.
        let mut rewritten = vec![false; self.chain_nodes.len()];
        for (i, n) in self.chain_nodes.iter().enumerate() {
            rewritten[i] = (n.decl != 0 && self.rewritten_decls.contains(&n.decl))
                || n.parent
                    .is_some_and(|p| rewritten.get(p).copied().unwrap_or(false));
        }
        let HandlerIndex {
            targets,
            method_counts,
        } = index;
        // Resolve nested captures once, in dependency order. A copy made
        // outside a closure keeps its value across writes to the original.
        let mut captures = Vec::with_capacity(self.handler_captures.len());
        for read in &self.handler_captures {
            let target = if self.bindings[read.binding].chain != read.state {
                Handler::Unknown
            } else if let Handler::Captured(parent) = read.target {
                captures[parent]
            } else {
                read.target
            };
            captures.push(target);
        }
        let prefixes = self
            .mounted
            .prefixes(&self.origins, &self.candidates, files, out);
        let mut inline_candidates = Vec::new();
        for c in std::mem::take(&mut self.candidates) {
            let unit = &files[c.file];
            let f = unit.file;
            let result = &mut out[unit.slot];
            if c.chain
                .is_some_and(|i| rewritten.get(i).copied().unwrap_or(false))
            {
                continue;
            }
            let is_http = c.is_pkg_http || c.binding.is_http();
            let paths = if is_http {
                let Some(p) = mux_path(&c.path) else {
                    continue;
                };
                if c.order == 2 {
                    continue;
                }
                let unp = if c.is_pkg_http {
                    false
                } else if let Some(oid) = c.binding.origin {
                    let Some(location) = mounts::locate(&self.origins, oid, 0) else {
                        continue;
                    };
                    if !location.prefix.is_empty() || location.factory.is_some() {
                        continue;
                    }
                    !location.placed
                } else {
                    false
                };
                vec![(p.to_owned(), unp)]
            } else {
                if malformed || !c.path.starts_with('/') {
                    continue;
                }
                let location = match c.binding.kind {
                    BindingKind::Untracked => mounts::Location::root(true),
                    BindingKind::Known => match c.binding.origin {
                        None => mounts::Location::root(true),
                        Some(oid) => match mounts::locate(&self.origins, oid, 0) {
                            Some(location) => location,
                            None => continue,
                        },
                    },
                    BindingKind::Unknown => continue,
                };
                if location.prefix.len() + c.binding.prefix.len() + c.path.len() > MAX_PREFIX_BYTES
                {
                    continue;
                }
                let full_prefix = crate::edges::routes::join(&location.prefix, &c.binding.prefix);
                mounts::paths(
                    location,
                    &prefixes,
                    &crate::edges::routes::join(&full_prefix, &c.path),
                )
            };
            if paths.is_empty() {
                continue;
            }
            let handler = match c.handler {
                Handler::Captured(index) => captures[index],
                h => h,
            };
            let caller = index.caller(f, &c);
            let detail = |path: &str| {
                c.verb
                    .as_deref()
                    .map_or_else(|| path.to_owned(), |v| format!("{v} {path}"))
            };
            if let Handler::Named(h, key) = handler {
                // A receiver inferred solely from a route-shaped call
                // still requires a unique method name. A known router
                // can use the handler's declared receiver to disambiguate.
                let ambiguous_method = c.binding.kind == BindingKind::Untracked
                    && !key.0.is_empty()
                    && method_counts.get(key.1) != Some(&1);
                if let Some(target) = targets.get(&key).filter(|_| !ambiguous_method) {
                    let Some(s) = target else { continue };
                    let kind = match c.order {
                        0 => "go_http_handle_func",
                        1 => "go_http_handler_func",
                        _ if c.is_chained => "go_router_group_method",
                        _ => "go_router_method",
                    };
                    for (path, unplaced) in paths {
                        let mut r = edge(s, &path, NAMED, unplaced);
                        r.evidence[0] =
                            Evidence::symbol(kind, s, &format!("{} -> {h}", detail(&path)));
                        result.named.push(r);
                    }
                    // Even a factory mounted at several prefixes has only
                    // one call site for this registration.
                    if let Some(caller) = caller.filter(|owner| owner.id != s.id) {
                        // Suppress only the exact operand linked by this call.
                        if let Some(span) = c.handler_span {
                            result.mask.get_or_insert_with(Vec::new).push(span);
                        }
                        result
                            .calls
                            .push(call_edge(&caller.id, s, &f.path, c.line, c.end_line, h));
                    }
                    continue;
                }
            }
            // Keep the registration without guessing a handler symbol.
            if malformed || matches!(handler, Handler::Invalid) {
                continue;
            }
            if let Some(s) = caller {
                for (path, unplaced) in paths {
                    let mut r = edge(s, &path, INLINE, unplaced);
                    r.evidence[0].detail = detail(&path);
                    inline_candidates.push((c.order, c.offset, unit.slot, r));
                }
            }
        }
        inline_candidates.sort_by_key(|x| (x.0, x.1));
        for (_, _, slot, edge) in inline_candidates {
            out[slot].inline.push(edge);
        }
    }
}

#[derive(Clone, Copy)]
enum Exhausted {
    Scan(usize),
    Walk(usize),
    Package,
}

impl Exhausted {
    fn report(self, unit: &Source, out: &mut [GoRoutes]) {
        let detail = match self {
            Self::Scan(_) => "Go router declaration scan exceeded its work budget",
            Self::Walk(_) => "Scoped Go route walk exceeded this file's work budget",
            Self::Package => "Go route analysis exceeded its work budget during package resolution",
        };
        fail(
            &mut out[unit.slot],
            unit.file,
            "E_GO_ROUTE_BUDGET_EXCEEDED",
            detail,
        );
    }
}

// Keep only possible effects of an incomplete walk. Use the same lexical
// scopes as the middleware pass so literals, comments and shadowed names
// cannot invalidate independent sibling routes. This final scan is linear
// in the omitted input and never follows calls or publishes candidates.
fn collect_omitted_references<'a>(unit: &Source<'a>, omitted: &mut HashSet<&'a str>) -> bool {
    let mut steps = unit.src.len().saturating_mul(2);
    for decl in unit.root().children() {
        if !matches!(
            decl.ty(),
            b"function_declaration" | b"method_declaration" | b"var_declaration"
        ) {
            continue;
        }
        let Some(refs) = outer_refs(decl, unit.src, &mut steps) else {
            return false;
        };
        omitted.extend(refs.names);
        for selector in refs.selectors {
            if let Some(field) = selector.field(b"field") {
                omitted.insert(&unit.src[field.start()..field.end()]);
            }
        }
    }
    true
}

fn resolve_sources(mut files: Vec<Source>, out: &mut [GoRoutes], malformed: bool) {
    let empty = HashSet::new();
    let Err(limit) = analyze(&files, Some(out), malformed, &empty) else {
        if !malformed {
            for unit in &files {
                unit.project_dispatch(&out[unit.slot]);
            }
        }
        return;
    };
    if files.len() == 1 {
        limit.report(&files[0], out);
        return;
    }

    // A partial walk can miss a write or escape in the failed file. Discard
    // its entire state. Probe the other files independently to catch further
    // expensive inputs without restarting the package once per failure. Never
    // publish probe results: healthy siblings still need one shared scope.
    let count = files.len();
    let mut omitted = HashSet::new();
    let mut complete = true;
    files.retain(|unit| {
        let failure = match limit {
            Exhausted::Scan(slot) | Exhausted::Walk(slot) if slot == unit.slot => Some(limit),
            _ => analyze(std::slice::from_ref(unit), None, malformed, &empty).err(),
        };
        if let Some(failure) = failure {
            failure.report(unit, out);
            complete &= collect_omitted_references(unit, &mut omitted);
            return false;
        }
        true
    });
    if files.is_empty() {
        return;
    }
    if complete && files.len() < count && analyze(&files, Some(out), malformed, &omitted).is_ok() {
        return;
    }
    // Incomplete references or cross-file propagation leave the remaining
    // package unsafe to publish. Report each affected file and mask it.
    for unit in &files {
        Exhausted::Package.report(unit, out);
    }
}

fn analyze<'a>(
    files: &'a [Source<'a>],
    out: Option<&mut [GoRoutes]>,
    malformed: bool,
    omitted: &HashSet<&str>,
) -> Result<(), Exhausted> {
    let mut masks = Vec::with_capacity(files.len());
    let mut facts = RouterFacts::default();
    let mut remaining = Vec::with_capacity(files.len());
    for unit in files {
        let mut left = (1usize << 21).saturating_add(64usize.saturating_mul(unit.src.len()));
        #[cfg(test)]
        if let Some(limit) = TEST_LIMIT.get() {
            left = limit;
        }
        let mut spans = Vec::new();
        let local = collect_fields_and_embedded(unit, &mut spans, &mut left)
            .ok_or(Exhausted::Scan(unit.slot))?;
        remaining.push(left);
        if !local.has_route_call {
            spans.clear();
        }
        masks.push(spans);
        facts.merge(local);
    }
    if !facts.has_route_call {
        return Ok(());
    }
    facts.finish();
    let mut r = Resolver {
        src: files[0].src,
        imports: &files[0].imports,
        file: 0,
        owner: None,
        base: files[0].base,
        router_fields: HashMap::new(),
        field_bindings: HashMap::new(),
        router_members: facts.router_members,
        router_layouts: ScopedNames::with_scope(),
        field_origins: HashMap::new(),
        holder_params: HashMap::new(),
        holder_links: Vec::new(),
        holder_inputs: HashMap::new(),
        pending_holder_fields: Vec::new(),
        replaced_fields: HashSet::new(),
        pointer_fields: HashMap::new(),
        last_field_write: HashMap::new(),
        field_sources: HashMap::new(),
        possible_inputs: Vec::new(),
        embedded_routers: facts.embedded,
        pkg_vars: HashSet::new(),
        helpers: StripHelpers::default(),
        mounted: mounts::Factories::default(),
        origins: Vec::new(),
        bindings: Vec::new(),
        names: ScopedNames::with_scope(),
        scopes: vec![Scope {
            literal: None,
            loop_start: None,
            region: 0,
        }],
        next_region: 0,
        write_log: Vec::new(),
        field_log: Vec::new(),
        chain_nodes: Vec::new(),
        handler_captures: Vec::new(),
        pending_callbacks: Vec::new(),
        param_origins: HashMap::new(),
        callable_reads: HashMap::new(),
        uncertain_values: Vec::new(),
        uncertain_calls: HashSet::new(),
        declares_new: false,
        pkg_var_types: HashMap::new(),
        strip_pkg_vars: HashSet::new(),
        strip_depth: 0,
        param_args: HashMap::new(),
        method_param_targets: HashSet::new(),
        rewritten_decls: HashSet::new(),
        mw_edges: Vec::new(),
        mw_use_observers: HashMap::new(),
        factories: HashMap::new(),
        factory_uses: HashMap::new(),
        installed_strip: HashSet::new(),
        captured_uses: HashMap::new(),
        literal_routers: HashMap::new(),
        candidates: Vec::new(),
        spans: Vec::new(),
        fn_depth: 0,
        budget: remaining[0],
        remaining,
    };

    for (field, fw) in facts.fields {
        let oid = r.new_origin(fw, matches!(fw, "http" | "chi" | "fiber"), true);
        r.origins[oid].opaque = omitted.contains(field);
        r.router_fields.insert(field, oid);
    }

    if !r.build_pkg_scope(files, omitted) {
        return Err(Exhausted::Walk(files[r.file].slot));
    }

    // Pre-register parameter origins for all top-level functions and methods.
    for (i, unit) in files.iter().enumerate() {
        r.select(i, unit);
        let src = unit.src;
        let top_decls = unit.root().children();
        for fdecl in &top_decls {
            if !matches!(fdecl.ty(), b"function_declaration" | b"method_declaration") {
                continue;
            }
            let is_method = fdecl.ty() == b"method_declaration";
            let recv_ty = if is_method {
                recv_type_name(*fdecl, src)
            } else {
                ""
            };
            let (Some(name_n), Some(params)) = (fdecl.field(b"name"), fdecl.field(b"parameters"))
            else {
                continue;
            };
            let fname = r.text(name_n);
            r.declares_new |= !is_method && fname == "new";
            let params = parameters(params, src);
            r.declare_result((recv_ty, fname), *fdecl, params.len());
            if is_method && !recv_ty.is_empty() {
                if !r.register_holder(
                    ((recv_ty, fname), None),
                    recv_ty,
                    receiver_type(*fdecl).is_some_and(|t| t.ty() == b"pointer_type"),
                ) {
                    return Err(Exhausted::Walk(unit.slot));
                }
            }
            for (slot, p) in params.into_iter().enumerate() {
                let ty = p.ty;
                let root_ty = param_root_type(ty, src, r.imports);
                if !r.router_members.is_empty()
                    && !r.register_holder(
                        ((recv_ty, fname), Some(slot)),
                        bare_type_name(ty, src),
                        ty.ty() == b"pointer_type",
                    )
                {
                    return Err(Exhausted::Walk(unit.slot));
                }
                if let Some((fw, unplaced)) = root_ty {
                    let oid = r.new_origin(fw, matches!(fw, "http" | "chi" | "fiber"), unplaced);
                    // A skipped caller may pass a wrapped or rewritten router.
                    r.origins[oid].opaque = omitted.contains(fname);
                    r.param_origins.insert((recv_ty, fname, slot), oid);
                    if is_method {
                        r.method_param_targets.insert((fname, slot));
                    }
                }
            }
        }
    }
    // A helper may wrap a field and itself be stored in another field or
    // package variable. Each helper pass closes over calls. Only a new
    // stripping write can then change the result. Each pass charges the
    // body it visits, including on cycles.
    if facts.has_strip_call {
        loop {
            let helpers = std::mem::take(&mut r.helpers);
            let mut remaining = std::mem::take(&mut r.remaining);
            remaining[r.file] = r.budget;
            let helpers = compute_strip_helpers(
                files,
                helpers,
                &|n| r.package_strip_binding(n),
                &mut remaining,
            )
            .map_err(|i| Exhausted::Walk(files[i].slot))?;
            r.budget = remaining[r.file];
            r.remaining = remaining;
            r.helpers = helpers;
            let mut changed = false;
            for (i, unit) in files.iter().enumerate() {
                r.select(i, unit);
                changed |= r
                    .collect_strip_fields(unit.root())
                    .ok_or(Exhausted::Walk(unit.slot))?;
            }
            if !changed {
                break;
            }
        }
    }
    // Single statement/expression walk over every top-level declaration body and var initializer.
    for (i, unit) in files.iter().enumerate() {
        r.select(i, unit);
        let src = unit.src;
        r.spans = std::mem::take(&mut masks[i]);
        for fdecl in unit.root().children() {
            match fdecl.ty() {
                b"function_declaration" | b"method_declaration" => {
                    let recv_ty = if fdecl.ty() == b"method_declaration" {
                        recv_type_name(fdecl, src)
                    } else {
                        ""
                    };
                    let fname = fdecl.field(b"name").map_or("", |n| r.text(n));
                    if !r.walk_func(fdecl, recv_ty, fname) {
                        return Err(Exhausted::Walk(unit.slot));
                    }
                }
                b"var_declaration" => {
                    for spec in decl_specs(fdecl, b"var_spec", b"var_spec_list") {
                        let names = spec_names(spec, src);
                        for (i, v) in spec
                            .field(b"value")
                            .map(list_items)
                            .unwrap_or_default()
                            .into_iter()
                            .enumerate()
                        {
                            if names
                                .get(i)
                                .and_then(|n| r.lookup_id(n))
                                .is_some_and(|id| r.bindings[id].callable.is_some())
                            {
                                continue;
                            }
                            r.owner = names
                                .get(i)
                                .filter(|&&name| name != "_")
                                .map(|&name| ("", name));
                            if !r.run_walk(WalkTask::Expr(v)) {
                                return Err(Exhausted::Walk(unit.slot));
                            }
                            r.owner = None;
                        }
                    }
                }
                _ => {}
            }
        }

        masks[i] = std::mem::take(&mut r.spans);
    }
    // Only the fixed point over cross-file links shares the unused steps.
    r.remaining[r.file] = r.budget;
    r.budget = r
        .remaining
        .iter()
        .copied()
        .fold(0usize, usize::saturating_add);
    if !r.propagate_mw_and_taint_params() {
        return Err(Exhausted::Package);
    }

    let Some(out) = out else { return Ok(()) };
    for (unit, spans) in files.iter().zip(masks) {
        if !spans.is_empty() {
            out[unit.slot].mask = Some(spans);
        }
    }
    r.emit(files, malformed, out, &package_handlers(files));
    if malformed {
        for unit in files {
            fail(
                &mut out[unit.slot],
                unit.file,
                "E_PARSE_ERROR",
                "Go parser rejected the source, including package-clause recovery",
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The large-input tests run one at a time: the parser's per-parse time
    /// limit is wall-clock, and parallel large parses can exceed it.
    static LARGE_INPUT: std::sync::Mutex<()> = std::sync::Mutex::new(());

    thread_local! {
        pub(super) static LOOKUP_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static ROUTE_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn selector_name_probes_do_not_grow_with_block_depth() {
        fn probes(depth: usize) -> usize {
            let mut src = String::from(
                r#"package files
import "github.com/go-chi/chi/v5"
type Shelf struct { Mux *chi.Mux }
const path = "/outer"
func page() {}
func register(s *Shelf, active, spare *chi.Mux) {
"#,
            );
            src.push_str(&"{\n".repeat(depth));
            src.push_str(&"s.Mux = spare\npeer.Mux = spare\n".repeat(12));
            src.push_str(
                r#"
    const path = "/inner"
    local := active
    local, extra := active, 1
    _ = extra
    s.Mux.Get(path, page)
    local.Get("/local", page)
"#,
            );
            src.push_str(&"}\n".repeat(depth));
            src.push_str("s.Mux.Get(path, page)\n}\n");
            LOOKUP_PROBES.set(0);
            let (reg, rows) = resolve_source(src);
            assert!(reg.failures.is_empty(), "{:?}", reg.failures);
            let mut paths: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
            paths.sort_unstable();
            assert_eq!(
                paths,
                [
                    "external:route:/inner",
                    "external:route:/local",
                    "external:route:/outer"
                ]
            );
            let probes = LOOKUP_PROBES.get();
            eprintln!("block depth {depth}, {probes} name probes");
            probes
        }

        let shallow = probes(1);
        assert!(shallow >= 24);
        assert_eq!(probes(80), shallow);
    }

    #[test]
    fn parsed_calls_bound_cold_route_parses_and_replay() {
        let resolve_package = |body: &str, fallback_reads: usize| {
            let source = format!(
                r#"package example
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
func page(http.ResponseWriter, *http.Request) {{}}
func bind(r *chi.Mux) {{
    {body}
}}
"#
            );
            let mut inv = Inventory::default();
            inv.files.push(File {
                path: "app.go".into(),
                language: "Go".into(),
                content: source.into_bytes(),
                ..Default::default()
            });
            crate::populate_with_options(&mut inv, 1, false);
            crate::incremental::prepare(&inv, Default::default()).apply(&mut inv, 1 << 20);
            let resolve = || {
                let mut paths = Vec::new();
                ROUTE_PARSES.set(0);
                let reg = super::super::resolve(&inv, &mut |r| {
                    if r.kind == "HANDLES_ROUTE" {
                        paths.push(r.to_id)
                    }
                });
                assert!(reg.failures.is_empty(), "{:?}", reg.failures);
                (ROUTE_PARSES.get(), paths)
            };
            let cold = resolve();
            let replay = resolve();
            // The declaration worker prepared a single-use projection.
            // Consuming it requires no second read. With the projection
            // consumed, test the independent path and count its reads.
            assert_eq!(cold.0, fallback_reads, "package: {body}");
            assert_eq!(cold.1, replay.1);
            replay
        };
        let run = |body: &str| resolve_package(body, 0);
        let positive = (1, vec!["external:route:/view".to_owned()]);
        assert_eq!(run(r#"(r.Get)("/view", page)"#), positive);
        assert_eq!(run(r#"r.Get /* gap */ ("/view", page)"#), positive);
        assert_eq!(
            run(
                r#"r.Use(func(h http.Handler) http.Handler { return http.StripPrefix("/v", h) })
    r.Get("/view", page)"#
            ),
            (1, vec![])
        );
        // A recovered declaration tree is ineligible for package
        // preparation. Both passes must use the ordinary resolver.
        assert_eq!(resolve_package("var broken =", 1), (1, vec![]));
        assert_eq!(run(r#"_ = http.StripPrefix("/v", r)"#), (1, vec![]));
        assert_eq!(run("_ = http.StripPrefix"), (0, vec![]));
        assert_eq!(run("_ = r.Get"), (0, vec![]));
        for invoke in [
            r#"get:=r.Get; get("/view",page)"#,
            r#"var get = (*chi.Mux).Get; get(r,"/view",page)"#,
            r#"var get func(string,http.HandlerFunc); get=r.Get; get("/view",page)"#,
            r#"type Local = http.ServeMux; m:=http.NewServeMux(); f:=(*Local).HandleFunc; f(m,"/view",page)"#,
            r#"f:=http.HandleFunc; f("/view",page)"#,
        ] {
            assert_eq!(run(invoke), positive, "{invoke}");
        }
        let interface = r#"type Routes interface {
        Get(string, http.HandlerFunc)
        Store([len("key")]byte)
    }"#;
        assert_eq!(
            run(&format!("{interface}\n    (r.Get)(\"/view\", page)")),
            positive
        );
        assert_eq!(run(interface), (0, vec![]));
        assert_eq!(
            run("type Sizes interface { Read([unsafe.Sizeof(store.Get(0))]byte) }"),
            (1, vec![])
        );
        let ordinary = run("r.NotFound(page)");
        assert_eq!(
            run(r#"println("Get(") // r.Get("/view", page)"#),
            (0, vec![])
        );
        assert_eq!(ordinary, (0, vec![]));
        // A caller with no retained declaration facts cannot skip parsing.
        ROUTE_PARSES.set(0);
        assert!(route_ids("package example\nfunc boot() { println() }").is_empty());
        assert_eq!(ROUTE_PARSES.get(), 1);
    }

    fn resolve_source(content: String) -> (Registered, Vec<Relation>) {
        let mut parser = Parser::new(unsafe { tree_sitter_go() });
        let tree = parser.parse(content.as_bytes()).expect("parse Go source");
        let mut symbols = Vec::new();
        for node in unsafe { ts_tree_root_node(tree.0) }.children() {
            if matches!(node.ty(), b"function_declaration" | b"method_declaration") {
                if let Some(name) = node.field(b"name") {
                    let s = &content[name.start()..name.end()];
                    symbols.push(Symbol {
                        id: format!("sym:{s}"),
                        name: s.into(),
                        qualified_name: s.into(),
                        kind: "function".into(),
                        start_line: unsafe { ts_node_start_point(node).row } as usize + 1,
                        end_line: content[..node.end()].lines().count() + 1,
                        ..Default::default()
                    });
                }
            }
        }
        let f = File {
            path: "p.go".into(),
            language: "Go".into(),
            content: content.into_bytes(),
            symbols,
            ..Default::default()
        };
        // Check the resolver's own registration order before the global
        // relation sort and deduplication, as the single-file tests do.
        let mut reg = Registered::default();
        let mut named = Vec::new();
        let mut inline = Vec::new();
        resolve_packages(
            &Inventory {
                files: vec![f],
                ..Default::default()
            },
            &mut reg,
            &mut named,
            &mut inline,
            &mut Vec::new(),
        );
        named.extend(inline);
        (reg, named)
    }

    fn route_ids(src: &str) -> Vec<String> {
        let (_, rows) = resolve_source(src.to_owned());
        rows.into_iter().map(|r| r.to_id).collect()
    }

    #[test]
    fn positional_and_unused_arguments_preserve_router_placement() {
        let src = r#"package report
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
type Stamp struct{}
type View struct {
    Stamp
    Start, End int
    First, Second *chi.Mux
    Files *http.ServeMux
}
func page(http.ResponseWriter, *http.Request) {}
func trim(h http.Handler) http.Handler { return http.StripPrefix("/docs", h) }

func mount(a, b *View) {
    {
        type View struct { Second, First *chi.Mux }
        nested := View{a.Second, a.First}
        nested.Second.Get("/hidden", page)
        nested.First.Get("/inside", page)
    }
    hide(&View{Stamp{}, 1, 5, a.First, /* shared */ a.Second, a.Files})
    a.First.Get("/public", page)
    a.Second.Get("/private", page)
    http.ListenAndServe(":8080", a.Files)
    a.touch()
    a.Files.HandleFunc("/served", page)
    b.touch()
    b.Files.HandleFunc("/local", page)
}
func hide(s *View) { s.Second.Use(trim) }
func (*View) touch() {}
"#;
        let (reg, rows) = resolve_source(src.into());
        assert!(reg.failures.is_empty());
        let mut routes: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.to_id.as_str(),
                    r.from_id.as_str(),
                    r.warning_codes.is_empty(),
                )
            })
            .collect();
        routes.sort_unstable();
        assert_eq!(
            routes,
            [
                ("external:route:/inside", "sym:page", false),
                ("external:route:/local", "sym:page", false),
                ("external:route:/public", "sym:page", false),
                ("external:route:/served", "sym:page", true),
            ]
        );
    }

    #[test]
    fn aliased_arguments_observe_writes_in_call_order() {
        let src = r#"package docs
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
type Folder struct { Index *chi.Mux }
func page(http.ResponseWriter, *http.Request) {}
func cut(h http.Handler) http.Handler { return http.StripPrefix("/docs", h) }

func (dst *Folder) install(view *Folder) {
    dst.Index = chi.NewRouter()
    view.Index.Use(cut)
}
func reset(dst *Folder, saved *chi.Mux) {
    dst.Index = chi.NewRouter()
    saved.Use(cut)
}
func register(s, first, second, changed *Folder) {
    saved := s.Index
    s.install(s)
    s.Index.Get("/private", page)
    saved.Get("/saved", page)

    first.install(second)
    first.Index.Get("/public", page)
    second.Index.Get("/separate", page)

    old := changed.Index
    reset(changed, changed.Index)
    changed.Index.Get("/fresh", page)
    old.Get("/old", page)
}
"#;
        let mut ids = route_ids(src);
        ids.sort();
        assert_eq!(
            ids,
            [
                "external:route:/fresh",
                "external:route:/public",
                "external:route:/saved"
            ]
        );
    }

    #[test]
    fn helper_field_outputs_use_the_inputs_at_each_call() {
        let src = r#"package docs
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
type Site struct { Index *chi.Mux }
func page(http.ResponseWriter, *http.Request) {}
func cut(h http.Handler) http.Handler { return http.StripPrefix("/docs", h) }
func install(dst, src *Site) { dst.Index = src.Index }
func forward(d, s *Site) { install(d, s) }
func maybe(s *Site, change bool) {
    if change {
        s.Index = chi.NewRouter()
        s.Index.Use(cut)
    }
}
func routes(a, b, private, public *Site, change bool) {
    private.Index.Use(cut)
    forward(a, private)
    forward(b, public)
    a.Index.Get("/hidden", page)
    saved := *b
    maybe(b, change)
    b.Index.Get("/conditional", page)
    saved.Index.Get("/open", page)
    local := new(Site)
    local.Index = chi.NewRouter()
    alias := local
    alias.Index.Use(cut)
    local.Index.Get("/alias", page)
}
"#;
        assert_eq!(route_ids(src), ["external:route:/open"]);
    }

    #[test]
    fn copied_router_pointers_and_shared_field_storage_have_different_lifetimes() {
        let src = r#"package docs
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
type Site struct { Index *chi.Mux }
func page(http.ResponseWriter, *http.Request) {}
func cut(h http.Handler) http.Handler { return http.StripPrefix("/docs", h) }
func (s Site) filter() { s.Index.Use(cut) }
func (s Site) list() { s.Index.Get("/open", page) }
func publish(s *Site) { s.Index.Get("/changed", page) }
func read(s *Site) { s.Index.Get("/ambiguous", page) }
type Shop struct { Root chi.Mux }
func (s *Shop) filter() { s.Root.Use(cut) }
func (s *Shop) register() { s.Root.Get("/bare", page) }
func condition(s *Site, replace bool) {
    linked := Site{Index:s.Index}
    linked.filter()
    if replace { s.Index = chi.NewRouter() }
    s.Index.Get("/conditional", page)
    var shop Shop
    shop.filter()
    shop.register()
}
func configure(a, b, c *Site) {
    Site{Index:chi.NewRouter()}.filter()
    Site{Index:chi.NewRouter()}.list()
    publish(a)
    func(){ a.Index = chi.NewRouter() }()
    b.Index.Use(cut)
    read(b)
    read(c)
    c.Index.Get("/clean", page)
    copy := *c
    replacement := chi.NewRouter()
    copy.Index = replacement
    copy.Index.Use(cut)
    other := *c
    other = Site{Index:chi.NewRouter()}
    other.Index.Use(cut)
}
"#;
        let (reg, rows) = resolve_source(src.into());
        assert!(reg.failures.is_empty());
        let mut paths: Vec<_> = rows
            .iter()
            .map(|r| (r.to_id.as_str(), r.from_id.as_str()))
            .collect();
        paths.sort_unstable();
        assert_eq!(
            paths,
            [
                ("external:route:/clean", "sym:page"),
                ("external:route:/open", "sym:page")
            ]
        );
    }

    #[test]
    fn router_fields_and_captured_middleware_keep_their_owners() {
        let src = r#"package service
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
type Service struct { Mux *chi.Mux; Files *http.ServeMux }
func health(http.ResponseWriter, *http.Request) {}
func cut(next http.Handler) http.Handler { return http.StripPrefix("/prefix", next) }
func pass(next http.Handler) http.Handler { return next }

func (s *Service) register() {
    s.Mux.Get("/wrapped", health)
    s.Files.HandleFunc("/served", health)
}
func (host *Service) run() {
    host.Mux.Use(cut)
    http.ListenAndServe(":8080", host.Files)
}
func enable(s *Service) { s.Mux.Use(cut) }
func bind(a, b *Service, x, y, z, plain *chi.Mux) {
    enable(a)
    a.Mux.Get("/closed", health)
    b.Mux.Get("/public", health)
    local := &Service{Mux: chi.NewRouter()}
    local.Mux.Get("/past", health)
    alias := local
    func() { alias.Mux = chi.NewRouter() }()

    add := x.Use
    setup := func() { add(cut) }
    add = y.Use
    setup()
    y.Get("/moved", health)
    filter := pass
    factory := func() func(http.Handler) http.Handler { return filter }
    filter = cut
    z.Use(factory())
    z.Get("/changed", health)
    func(q *chi.Mux) { q.Use(pass) }(plain)
    plain.Get("/control", health)
}
func configure(x, y, z, plain *chi.Mux) {
    closed := &Service{Mux: chi.NewRouter(), Files: http.NewServeMux()}
    open := &Service{Mux: chi.NewRouter()}
    closed.register()
    closed.run()
    bind(closed, open, x, y, z, plain)
}
"#;
        let (reg, rows) = resolve_source(src.into());
        assert!(reg.failures.is_empty());
        let mut got: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.to_id.as_str(),
                    r.from_id.as_str(),
                    r.warning_codes.is_empty(),
                )
            })
            .collect();
        got.sort_unstable();
        assert_eq!(
            got,
            [
                ("external:route:/control", "sym:health", false),
                ("external:route:/public", "sym:health", false),
                ("external:route:/served", "sym:health", true),
            ]
        );
    }

    #[test]
    fn unresolved_callables_keep_routes_but_not_non_router_calls() {
        let src = r#"package site
import "net/http"
type Routes interface { Get(string, http.HandlerFunc) }
type Records struct{}
func (*Records) Get(string, http.HandlerFunc) {}
func health(http.ResponseWriter, *http.Request) {}

func bind(routes Routes, db *Records, cb *http.HandlerFunc, path string) {
    routes.Get("/local", health)
    routes.Get("/other", list)
    http.HandleFunc("/pointer", *cb)
    db.Get("/record", *cb)
    routes.Get(path, *cb)
    http.HandleFunc("/nil", nil)
}
"#;
        let (reg, rows) = resolve_source(src.into());
        assert!(reg.failures.is_empty());
        let mut owners: Vec<_> = rows
            .iter()
            .map(|r| (r.to_id.as_str(), r.from_id.as_str()))
            .collect();
        owners.sort_unstable();
        assert_eq!(
            owners,
            [
                ("external:route:/local", "sym:health"),
                ("external:route:/other", "sym:bind"),
                ("external:route:/pointer", "sym:bind"),
            ]
        );
    }

    #[test]
    fn stored_helpers_reach_fields_and_package_variables_to_a_fixed_point() {
        let src = r#"package site
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
type Stage struct { apply func(http.Handler) http.Handler }
type Other struct { apply func(http.Handler) http.Handler }
type Stack struct { outer func(http.Handler) http.Handler }
var stage Stage
var other Other
var stack Stack
var global = relay
func trim(h http.Handler) http.Handler { return http.StripPrefix("/assets", h) }
func pass(h http.Handler) http.Handler { return h }
func relay(h http.Handler) http.Handler { f := stage.apply; return f(h) }
func stored(h http.Handler) http.Handler { return global(h) }
func open(h http.Handler) http.Handler { return other.apply(h) }
func shadow(h http.Handler) http.Handler { global := pass; return global(h) }
func serve(http.ResponseWriter, *http.Request) {}
func register(a,b,c,d,e,f *chi.Mux) {
    a.Use(stack.outer)
    a.Get("/field", serve)
    b.Use(global)
    b.Get("/global", serve)
    c.Use(relay)
    c.Get("/direct", serve)
    d.Use(open)
    d.Get("/other", serve)
    e.Use(shadow)
    e.Get("/shadow", serve)
    f.Get("/health", serve)
}
func init() { stack.outer = stored; other.apply = pass; stage.apply = trim }
"#;
        let (reg, rows) = resolve_source(src.into());
        assert!(reg.failures.is_empty());
        let mut ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            [
                "external:route:/health",
                "external:route:/other",
                "external:route:/shadow"
            ]
        );
    }

    #[test]
    fn captured_handler_reads_keep_only_stable_targets() {
        let src = r#"package site
import "github.com/gin-gonic/gin"
func initial(*gin.Context) {}
func next(*gin.Context) {}

func install() {
    r := gin.New()
    current := initial
    copyNow := current
    r.GET("/early", current)
    register := func() {
        saved := current
        r.GET("/moved", current)
        r.GET("/copy", saved)
        r.GET("/stable", copyNow)
        func() { r.GET("/nested", saved) }()
        { current := next; r.GET("/shadow", current) }
    }
    current = next
    register()
    r.GET("/late", current)
}
"#;
        let (reg, rows) = resolve_source(src.into());
        assert!(reg.failures.is_empty());
        let mut owners: Vec<_> = rows
            .iter()
            .map(|r| (r.to_id.as_str(), r.from_id.as_str()))
            .collect();
        owners.sort_unstable();
        assert_eq!(
            owners,
            [
                ("external:route:/copy", "sym:install"),
                ("external:route:/early", "sym:initial"),
                ("external:route:/late", "sym:next"),
                ("external:route:/moved", "sym:install"),
                ("external:route:/nested", "sym:install"),
                ("external:route:/shadow", "sym:next"),
                ("external:route:/stable", "sym:initial"),
            ]
        );
    }

    #[test]
    fn imported_options_and_shadowed_arguments_keep_callable_values_opaque() {
        let ids = route_ids(
            r#"package example
import (
    "net/http"
    "time"
    "github.com/go-chi/chi/v5"
    "example.test/filter"
)
func view(http.ResponseWriter, *http.Request) {}
func crop(next http.Handler) http.Handler { return http.StripPrefix("/docs", next) }
const delay = time.Minute
type Limits struct { Delay time.Duration }
type Hooks struct { Delay func(http.Handler) http.Handler }
var limits Limits
var safe = filter.New(filter.Options{Delay: /* units */ delay, Idle: limits.Delay, Methods: []string{"GET"}})
var indirect = filter.New(filter.Options{Wrap: crop})
var fromArgument, fromField, opaque func(http.Handler) http.Handler
func configure(delay func(http.Handler) http.Handler, h Hooks, unknown any) {
    fromArgument = filter.Wrap(delay)
    fromField = filter.Wrap(h.Delay)
    opaque = filter.Wrap(unknown)
}
func routes(a, b, c, d, e *chi.Mux) {
    a.Use(safe)
    a.Get("/ok", view)
    b.Use(indirect)
    b.Get("/literal", view)
    c.Use(fromArgument)
    c.Get("/shadow", view)
    d.Use(fromField)
    d.Get("/selector", view)
    e.Use(opaque)
    e.Get("/unknown", view)
}
"#,
        );
        assert_eq!(ids, ["external:route:/ok"]);
    }

    #[test]
    fn middleware_field_calls_follow_the_bound_alias_and_handler() {
        let ids = route_ids(
            r#"package example
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
func view(http.ResponseWriter, *http.Request) {}
type Adapt func(http.Handler) http.Handler
type Static struct { wrap Adapt }
type Pages struct { wrap Adapt }
func crop(next http.Handler) http.Handler { return http.StripPrefix("/docs", next) }
func keep(next http.Handler) http.Handler { return next }
func routes(a, b, c, d, e *chi.Mux) {
    files := Static{wrap:crop}
    pages := Pages{wrap:keep}
    a.Use(func(next http.Handler) http.Handler {
        var wrap Adapt
        wrap = files.wrap
        target := next
        return wrap(target)
    })
    a.Get("/assigned", view)
    relay := files.wrap
    b.Use(func(next http.Handler) http.Handler { f := relay; return f(next) })
    b.Get("/captured", view)
    c.Use(func(next http.Handler) http.Handler {
        relay := pages.wrap
        return relay(next)
    })
    c.Get("/shadow", view)
    d.Use(func(next http.Handler) http.Handler {
        _ = files.wrap(http.NotFoundHandler())
        return next
    })
    d.Get("/unrelated", view)
    e.Use(func(next http.Handler) http.Handler {
        apply := files.wrap
        apply = pages.wrap
        return apply(next)
    })
    e.Get("/replaced", view)
}
"#,
        );
        assert_eq!(
            ids,
            [
                "external:route:/shadow",
                "external:route:/unrelated",
                "external:route:/replaced"
            ]
        );
    }

    #[test]
    fn helper_and_mux_calls_through_function_fields_use_the_receiver_type() {
        let ids = route_ids(
            r#"package docs
import (
 "net/http"
 "github.com/go-chi/chi/v5"
)
type Endpoint struct{ build func(http.Handler) http.Handler }
type Public struct{ build func(http.Handler) http.Handler }
func serve(http.ResponseWriter, *http.Request) {}
func remove(h http.Handler) http.Handler {return http.StripPrefix("/v2", h)}
func allow(h http.Handler) http.Handler {return h}
func configure(a *Endpoint,p *Public) { a.build = remove; p.build = allow }
func (e *Endpoint) layer(h http.Handler) http.Handler { f := e.build; return f(h) }
func (p *Public) layer(h http.Handler) http.Handler { f := p.build; return f(h) }
func register(a, b *chi.Mux, e *Endpoint, p *Public) {
 a.Use(e.layer)
 a.Get("/trap",serve)
 b.Use(p.layer)
 b.Get("/open",serve)
 f := http.NewServeMux()
 f.HandleFunc("/direct", serve)
 http.ListenAndServe(":2", e.build(f))
 g := http.NewServeMux()
 g.HandleFunc("/via", serve)
 wrap := e.build
 http.ListenAndServe(":3", wrap(g))
}
"#,
        );
        assert_eq!(ids, ["external:route:/open"]);
    }

    #[test]
    fn chi_mount_uses_only_visible_direct_prefixes() {
        let src = r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func h() {}
func mount() {
	root := chi.NewRouter()
	api := chi.NewRouter()
	api.Get("/x", h)
	root.Mount("/api", api)
	http.ListenAndServe(":80", root)
}
func multi() {
	root := chi.NewRouter()
	sub := chi.NewRouter()
	sub.Get("/y", h)
	root.Mount("/a", sub)
	root.Mount("/b", sub)
	http.ListenAndServe(":80", root)
}
"#;
        assert_eq!(route_ids(src), vec!["external:route:/api/x"]);
    }

    #[test]
    fn many_package_variables_and_function_literals_stay_linear() {
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        // 50,000 package variables and 50,000 function-literal assignments.
        // Limit: 10 seconds in a release build.
        let mut src = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {}\n",
        );
        for i in 0..50_000 {
            src.push_str(&format!("var v{i} int\n"));
        }
        src.push_str("func main() {\n\tr := chi.NewRouter()\n");
        for i in 0..50_000 {
            src.push_str(&format!(
                "\tf{i} := func(n http.Handler) http.Handler {{ return n }}\n\t_ = f{i}\n"
            ));
        }
        src.push_str("\tr.Get(\"/x\", h)\n\thttp.ListenAndServe(\":1\", r)\n}\n");
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/x"]);
    }

    #[test]
    fn closure_naming_one_local_many_times_used_many_times() {
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        // A stored closure naming one local 200,000 times, used by 50,000
        // `Use` lines: one observer per captured binding per use.
        // Limit: 10 seconds in a release build.
        let mut src = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc main() {\n\tr := chi.NewRouter()\n\tx := 0\n\tf := func(n http.Handler) http.Handler {\n",
        );
        for _ in 0..200_000 {
            src.push_str("\t\t_ = x\n");
        }
        src.push_str("\t\treturn n\n\t}\n");
        for _ in 0..50_000 {
            src.push_str("\tr.Use(f)\n");
        }
        src.push_str("\tr.Get(\"/x\", h)\n\thttp.ListenAndServe(\":1\", r)\n}\n");
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/x"]);
    }

    fn many_captures_source(captures: usize, aliases: usize, used: bool) -> String {
        let mut src = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc main() {\n\tr := chi.NewRouter()\n",
        );
        for i in 0..captures {
            src.push_str(&format!("\tc{i} := 0\n"));
        }
        src.push_str("\tf0 := func(n http.Handler) http.Handler {\n");
        for i in 0..captures {
            src.push_str(&format!("\t\t_ = c{i}\n"));
        }
        src.push_str("\t\treturn n\n\t}\n");
        for i in 1..=aliases {
            src.push_str(&format!("\tf{i} := f{}\n", i - 1));
            if used {
                src.push_str(&format!("\tr.Use(f{i})\n"));
            }
        }
        src.push_str("\tr.Get(\"/x\", h)\n\thttp.ListenAndServe(\":1\", r)\n}\n");
        src
    }

    #[test]
    fn capture_set_is_shared_by_fifty_thousand_aliases() {
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        // 50,000 captures and 50,000 aliases of the closure: the set is
        // shared, never copied. Limit: 10 seconds in a release build.
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(many_captures_source(50_000, 50_000, false));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/x"]);
    }

    #[test]
    fn fifty_thousand_aliases_each_passed_to_use() {
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        // 50,000 aliases of a closure with one capture, each passed to
        // `Use`. Limit: 10 seconds in a release build.
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(many_captures_source(1, 50_000, true));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/x"]);
    }

    fn closure_chain_source(n: usize, use_each: bool) -> String {
        let mut src = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc main() {\n\tr := chi.NewRouter()\n\tf0 := func(n http.Handler) http.Handler { return n }\n",
        );
        for i in 1..=n {
            src.push_str(&format!(
                "\tf{i} := func(n http.Handler) http.Handler {{ return f{}(n) }}\n",
                i - 1
            ));
            if use_each {
                src.push_str(&format!("\tr.Use(f{i})\n"));
            }
        }
        if !use_each {
            src.push_str(&format!("\tr.Use(f{n})\n"));
        }
        src.push_str("\tr.Get(\"/x\", h)\n\thttp.ListenAndServe(\":1\", r)\n}\n");
        src
    }

    #[test]
    fn chain_of_twenty_thousand_closures_used_once() {
        // Each closure stores its one direct capture; the one `Use` walks
        // the chain once, one budget unit per edge. Limit: 10 seconds.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(closure_chain_source(20_000, false));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/x"]);
    }

    #[test]
    fn five_thousand_chained_closures_each_used() {
        // Each `Use` walks its chain: quadratic edges in total, every one
        // charged, so the file either finishes or stops on the budget with
        // the machine-readable failure. Limit: 10 seconds.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(closure_chain_source(5_000, true));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        let budget_stop = reg
            .failures
            .iter()
            .any(|d| d.code == "E_GO_ROUTE_BUDGET_EXCEEDED");
        if budget_stop {
            assert!(rows.is_empty(), "{rows:?}");
        } else {
            assert!(reg.failures.is_empty(), "{:?}", reg.failures);
            assert_eq!(rows.len(), 1, "{rows:?}");
        }
    }

    #[test]
    fn two_thousand_helpers_in_reverse_call_order_do_not_mask_the_file() {
        // h0 strips; h{i} calls h{i-1}; declared last-first, so a fixpoint
        // over the file would re-walk every body per level. The worklist
        // walks each body a bounded number of times. Limit: 10 seconds.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let mut src = String::from(
            "package p\nimport \"net/http\"\nfunc x(w http.ResponseWriter, r *http.Request) {}\n",
        );
        for i in (1..2000).rev() {
            src.push_str(&format!(
                "func h{i}(n http.Handler) http.Handler {{ return h{}(n) }}\n",
                i - 1
            ));
        }
        src.push_str(
            "func h0(n http.Handler) http.Handler { return http.StripPrefix(\"/api\", n) }\n",
        );
        src.push_str("func main() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/x\", x)\n\thttp.ListenAndServe(\":1\", h1999(m))\n\to := http.NewServeMux()\n\to.HandleFunc(\"/y\", x)\n\thttp.ListenAndServe(\":2\", o)\n}\n");
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/y"]);
    }

    #[test]
    fn twenty_thousand_stripping_methods_and_many_calls() {
        // 20,000 stripping methods and 100,000 calls through an unknown
        // receiver: each lookup reads the by-name table once, so doubling
        // the input at most about doubles the time. Limit: 30 seconds at
        // full size, and a growth ratio below 3 from half size.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let run = |methods: usize, calls: usize| {
            let mut src = String::from("package p\nimport \"net/http\"\nfunc x(w http.ResponseWriter, r *http.Request) {}\n");
            for i in 0..methods {
                src.push_str(&format!(
                    "type T{i} struct{{}}\nfunc (T{i}) W{i}(n http.Handler) http.Handler {{ return http.StripPrefix(\"/a\", n) }}\n"
                ));
            }
            src.push_str("func main() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", x)\n");
            for i in 0..calls {
                src.push_str(&format!("\t_ = q.W{}(nil)\n", i % methods));
            }
            src.push_str("\thttp.ListenAndServe(\":1\", m)\n}\n");
            let start = std::time::Instant::now();
            let (reg, rows) = resolve_source(src);
            let took = start.elapsed();
            assert!(reg.failures.is_empty(), "{:?}", reg.failures);
            let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
            assert_eq!(ids, ["external:route:/y"]);
            took
        };
        let half = run(10_000, 50_000);
        let full = run(20_000, 100_000);
        assert!(full < std::time::Duration::from_secs(30), "took {full:?}");
        assert!(
            full.as_secs_f64() < 3.0 * half.as_secs_f64().max(0.001),
            "half {half:?}, full {full:?}"
        );
    }

    #[test]
    fn deeply_nested_slice_literal_is_not_followed() {
        // `x := []T{[]T{…}}` nested 50,000 levels: the strip analysis does
        // not descend into nested literals, so nothing recurses per level.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let depth = 50_000;
        let mut lit = String::new();
        for _ in 0..depth {
            lit.push_str("[]T{");
        }
        for _ in 0..depth {
            lit.push('}');
        }
        let src = format!(
            "package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {{}}\nfunc main() {{\n\tx := {lit}\n\t_ = x\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", h)\n\thttp.ListenAndServe(\":1\", m)\n}}\n"
        );
        let start = std::time::Instant::now();
        let (_, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/y"]);
    }

    fn nested_middleware_source(inner: &str) -> String {
        format!(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {{}}\nfunc pass(n http.Handler) http.Handler {{ return n }}\nfunc main() {{\n\tr := chi.NewRouter()\n\tmws := {inner}\n\tr.Use(mws...)\n\tr.Get(\"/x\", h)\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", h)\n\thttp.ListenAndServe(\":1\", r)\n\thttp.ListenAndServe(\":2\", m)\n}}\n"
        )
    }

    #[test]
    fn append_nested_fifty_thousand_deep_is_capped() {
        // Past the strip analysis' depth cap the answer is "may strip": the
        // chi route goes, the separate mux route stays. Limit: 10 seconds.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = String::from("[]func(http.Handler) http.Handler{}");
        for _ in 0..50_000 {
            inner = format!("append({inner}, pass)");
        }
        let start = std::time::Instant::now();
        let (_, rows) = resolve_source(nested_middleware_source(&inner));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/y"]);
    }

    #[test]
    fn parenthesised_literals_nested_fifty_thousand_deep() {
        // A slice literal whose element is a literal in 50,000 parentheses:
        // unwrapped, then skipped as a nested literal. Limit: 10 seconds.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let mut el = String::from("pass");
        for _ in 0..50_000 {
            el = format!("({el})");
        }
        let inner = format!("[]func(http.Handler) http.Handler{{{el}}}");
        let start = std::time::Instant::now();
        let (_, rows) = resolve_source(nested_middleware_source(&inner));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        let mut ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["external:route:/x", "external:route:/y"]);
    }

    #[test]
    fn constructor_with_five_thousand_fields_keeps_its_route() {
        // `&Server{f0: a0, …}` with 5,000 elements from parameters: each
        // name is looked up in the function's local index once, no walk per
        // element. Limit: 10 seconds, no budget failure.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let n = 5_000;
        let mut src = String::from("package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {}\ntype Server struct{ mux *http.ServeMux }\nfunc New(");
        src.push_str(
            &(0..n)
                .map(|i| format!("a{i} int"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        src.push_str(") *Server {\n\treturn &Server{");
        src.push_str(
            &(0..n)
                .map(|i| format!("f{i}: a{i}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        src.push_str("}\n}\nfunc main() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", h)\n\thttp.ListenAndServe(\":1\", m)\n}\n");
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/y"]);
    }

    #[test]
    fn constructor_fields_from_parameters_beside_a_stripping_helper() {
        // 5,000 fields written from parameters (unknown writes) in a file
        // with one stripping helper: a field passed to `Use` may strip, so
        // its router gives no route; the plain mux keeps its route.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let n = 5_000;
        let mut src = String::from("package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc stripAPI(n http.Handler) http.Handler { return http.StripPrefix(\"/api\", n) }\ntype Server struct{ f0 func(http.Handler) http.Handler }\nfunc New(");
        src.push_str(
            &(0..n)
                .map(|i| format!("a{i} func(http.Handler) http.Handler"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        src.push_str(") *Server {\n\treturn &Server{");
        src.push_str(
            &(0..n)
                .map(|i| format!("f{i}: a{i}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        src.push_str("}\n}\nfunc (s *Server) routes(r *chi.Mux) {\n\tr.Use(s.f0)\n\tr.Get(\"/x\", h)\n}\nfunc main() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", h)\n\thttp.ListenAndServe(\":1\", m)\n}\n");
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/y"]);
    }

    fn nested_literals_source(depth: usize) -> String {
        let mut body = String::from("_ = 0");
        for _ in 0..depth {
            body = format!("_ = func() {{ {body} }}");
        }
        format!(
            "package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {{}}\nfunc main() {{\n\t{body}\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", h)\n\thttp.ListenAndServe(\":1\", m)\n}}\n"
        )
    }

    fn assert_route_or_budget_stop(depth: usize) {
        // Either the exact route or the machine-readable budget failure, no
        // crash. Limit: 10 seconds.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(nested_literals_source(depth));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        if reg
            .failures
            .iter()
            .any(|d| d.code == "E_GO_ROUTE_BUDGET_EXCEEDED")
        {
            assert!(ids.is_empty(), "{ids:?}");
        } else {
            assert!(reg.failures.is_empty(), "{:?}", reg.failures);
            assert_eq!(ids, ["external:route:/y"]);
        }
    }

    #[test]
    fn literals_nested_twenty_thousand_deep() {
        assert_route_or_budget_stop(20_000);
    }

    #[test]
    fn literals_nested_fifty_thousand_deep() {
        assert_route_or_budget_stop(50_000);
    }

    #[test]
    fn unknown_receiver_dispatch_to_many_methods_is_shared() {
        // 5,000 types with `Reg(*http.ServeMux)` and 10,000 calls through an
        // unknown receiver: each call stores its argument once under the
        // shared receiver, judged once per round. Limit: 10 seconds; the
        // plain route stays or the budget stops cleanly.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let mut src = String::from(
            "package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {}\n",
        );
        for i in 0..5_000 {
            src.push_str(&format!("type T{i} struct{{}}\nfunc (T{i}) Reg(m *http.ServeMux) {{ m.HandleFunc(\"/t\", h) }}\n"));
        }
        src.push_str("func main() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", h)\n\treceiver := regs[0]\n");
        for _ in 0..10_000 {
            src.push_str("\treceiver.Reg(m)\n");
        }
        src.push_str("\thttp.ListenAndServe(\":1\", m)\n}\n");
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        if reg
            .failures
            .iter()
            .any(|d| d.code == "E_GO_ROUTE_BUDGET_EXCEEDED")
        {
            assert!(ids.is_empty(), "{ids:?}");
        } else {
            assert!(reg.failures.is_empty(), "{:?}", reg.failures);
            assert!(ids.contains(&"external:route:/y"), "{ids:?}");
        }
    }

    #[test]
    fn field_literal_with_twenty_thousand_nested_scopes_and_uses() {
        // A literal written to a field with 20,000 nested blocks and 20,000
        // uses of a name: each use is a constant-time lookup. Limit: 10 s;
        // the route stays or the budget stops cleanly.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let depth = 20_000;
        let mut body = String::from("a := 0\n");
        for _ in 0..depth {
            body.push('{');
        }
        for _ in 0..depth {
            body.push_str("_ = a\n");
        }
        for _ in 0..depth {
            body.push('}');
        }
        let src = format!(
            "package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {{}}\ntype S struct{{ f func() }}\nfunc (s *S) init() {{ s.f = func() {{ {body} }} }}\nfunc main() {{\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", h)\n\thttp.ListenAndServe(\":1\", m)\n}}\n"
        );
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        if reg
            .failures
            .iter()
            .any(|d| d.code == "E_GO_ROUTE_BUDGET_EXCEEDED")
        {
            assert!(ids.is_empty(), "{ids:?}");
        } else {
            assert!(reg.failures.is_empty(), "{:?}", reg.failures);
            assert_eq!(ids, ["external:route:/y"]);
        }
    }

    #[test]
    fn written_package_vars_scan_with_nested_blocks_is_linear() {
        // 20,000 nested blocks each assigning a name: the written-names scan
        // tests membership in constant time. Limit: 10 seconds; exact route.
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        let depth = 20_000;
        let mut body = String::from("x := 0\n");
        for _ in 0..depth {
            body.push_str("{ x = 1\n");
        }
        for _ in 0..depth {
            body.push('}');
        }
        let src = format!(
            "package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {{}}\nfunc f() {{\n{body}\n}}\nfunc main() {{\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/y\", h)\n\thttp.ListenAndServe(\":1\", m)\n}}\n"
        );
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/y"]);
    }

    #[test]
    fn hundred_thousand_parameter_names_stay_linear() {
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        // A declaration with 100,000 names beside a function with a router
        // parameter. Limit: 10 seconds in a release build.
        let names: Vec<String> = (0..100_000).map(|i| format!("a{i}")).collect();
        let src = format!(
            "package p\nimport \"github.com/go-chi/chi/v5\"\nfunc h() {{}}\nfunc register(m *chi.Mux) {{ m.Get(\"/x\", h) }}\nfunc big({} int) {{}}\nfunc main() {{ r := chi.NewRouter(); register(r) }}\n",
            names.join(", ")
        );
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/x"]);
    }

    fn alias_chain_source(aliases: usize, routes: &[(usize, &str)]) -> String {
        let mut src = String::from(
            "package p\nimport \"github.com/go-chi/chi/v5\"\nfunc h() {}\nfunc main() {\n\ta0 := chi.NewRouter()\n",
        );
        for i in 1..=aliases {
            src.push_str(&format!("\ta{i} := a{}\n", i - 1));
        }
        for (alias, path) in routes {
            src.push_str(&format!("\ta{alias}.Get(\"{path}\", h)\n"));
        }
        src.push_str("}\n");
        src
    }

    #[test]
    fn long_alias_chain_keeps_its_routes() {
        let (_, rows) = resolve_source(alias_chain_source(130, &[(120, "/in"), (130, "/out")]));
        let mut ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["external:route:/in", "external:route:/out"]);
    }

    #[test]
    fn two_thousand_routes_on_the_last_of_two_thousand_aliases() {
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        // Provenance is carried per binding state, so neither the aliases nor
        // the routes walk the chain. Limit: 10 seconds in a release build.
        let paths: Vec<String> = (0..2000).map(|i| format!("/n{i}")).collect();
        let routes: Vec<(usize, &str)> = paths.iter().map(|p| (2000, p.as_str())).collect();
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(alias_chain_source(2000, &routes));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        assert_eq!(rows.len(), 2000);
    }

    #[test]
    fn fifty_thousand_aliases_then_one_route() {
        let _serial = LARGE_INPUT.lock().unwrap_or_else(|e| e.into_inner());
        // Limit: 10 seconds in a release build.
        let start = std::time::Instant::now();
        let (reg, rows) = resolve_source(alias_chain_source(50_000, &[(50_000, "/end")]));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(reg.failures.is_empty(), "{:?}", reg.failures);
        let ids: Vec<_> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, ["external:route:/end"]);
    }

    #[test]
    fn forwarding_preserves_served_or_opaque_placement() {
        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
func h(w http.ResponseWriter, r *http.Request) {}
func reg(m *http.ServeMux) { m.HandleFunc("/x", h) }
func ok() { m := http.NewServeMux(); reg(m); http.ListenAndServe(":80", m) }
"#
            .to_owned(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/x");
        assert!(rows[0].warning_codes.is_empty());

        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
func h(w http.ResponseWriter, r *http.Request) {}
func reg(m *http.ServeMux) { m.HandleFunc("/x", h) }
func bad() { m := http.NewServeMux(); reg(m); http.Handle("/a/", http.StripPrefix("/a", m)) }
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/a/"]);
    }

    #[test]
    fn malformed_file_masks_unsafe_routes_and_reports_failure() {
        let src = r#"package p
import (
	"net/http"
	"github.com/gin-gonic/gin"
)
func h(w http.ResponseWriter, r *http.Request) {}
func ok() {
	http.HandleFunc("/ok", h)
}
func other() {
	r := gin.New()
	r.GET("/bad", h)
}
func broken( {
	r.GET("/broken", h)
}
"#;
        let (reg, rows) = resolve_source(src.to_owned());
        assert!(reg.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
        assert_eq!(reg.masks.get("p.go"), Some(&vec![(0, src.len())]));
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/ok"]);
    }

    #[test]
    fn routes_respect_function_scope_and_named_handler_order() {
        let src = r#"package p
import "net/http"
type Server struct { mux *http.ServeMux }
// top-level comment
var (
	// nested var comment
	_ = 0
)
type T struct {
	// nested struct comment
	x int
}
func h(w http.ResponseWriter, r *http.Request) {}
func (s *Server) routes() {
	s.mux.HandleFunc("/inline-first", func(w http.ResponseWriter, r *http.Request) {})
	s.mux.HandleFunc("/named-second", h)
}
"#;
        let (reg, rows) = resolve_source(src.to_owned());
        assert!(rows.len() == 2, "got {rows:?}");
        assert_eq!(rows[0].to_id, "external:route:/named-second");
        assert_eq!(rows[0].warning_codes, vec!["ROUTE_PREFIX_UNRESOLVED"]);
        assert_eq!(rows[1].to_id, "external:route:/inline-first");
        assert_eq!(rows[1].warning_codes, vec!["ROUTE_PREFIX_UNRESOLVED"]);
        let masks = reg.masks.get("p.go").expect("expected mask spans");
        for needle in [
            "// top-level comment",
            "// nested var comment",
            "// nested struct comment",
        ] {
            let start = src.find(needle).expect("comment present");
            let end = start + needle.len();
            assert!(
                masks.iter().any(|&(s, e)| s <= start && end <= e),
                "comment {needle:?} not masked in {masks:?}"
            );
        }
    }

    #[test]
    fn deep_expr_does_not_trip_budget_or_drop_routes() {
        let mut expr = String::from("\"a\"");
        for _ in 0..140 {
            expr.push_str(" + \"b\"");
        }
        let src = format!(
            "package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {{}}\nfunc deep() {{ _ = {expr}; http.HandleFunc(\"/ok\", h) }}\n"
        );
        let (reg, rows) = resolve_source(src);
        assert!(
            !reg.failures
                .iter()
                .any(|d| d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"),
            "unexpected budget failure: {:?}",
            reg.failures
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/ok"]);
    }

    #[test]
    fn multibyte_const_verb_does_not_panic() {
        let src = r#"package p
import "net/http"
const 路径 = "GET /x"
func h(w http.ResponseWriter, r *http.Request) {}
func reg() { http.HandleFunc(路径, h) }
"#;
        let (_, rows) = resolve_source(src.to_owned());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/x");
        assert_eq!(rows[0].evidence[0].detail, "GET /x -> h");
    }

    #[test]
    fn pkg_var_initializer_registers_route() {
        let src = r#"package p
import (
	"net/http"
	"github.com/gin-gonic/gin"
)
var globalPrefix = "/v1"
var _ = func() int {
	http.HandleFunc("/a", h)
	globalPrefix = "/mut"
	return 0
}()
var app = func() *gin.Engine {
	r := gin.New()
	r.GET("/b", h)
	return r
}()
var mux = func() http.Handler {
	m := http.NewServeMux()
	m.HandleFunc("/omitted", h)
	return m
}()
func h(w http.ResponseWriter, r *http.Request) {}
func useGlobal() {
	r := gin.New()
	r.Group(globalPrefix).GET("/stale", h)
}
"#;
        let ids = route_ids(src);
        assert!(ids.contains(&"external:route:/a".to_owned()), "got {ids:?}");
        assert!(ids.contains(&"external:route:/b".to_owned()), "got {ids:?}");
        // A returned ServeMux keeps its unplaced route, as on main.
        assert!(
            ids.contains(&"external:route:/omitted".to_owned()),
            "got {ids:?}"
        );
        assert!(
            !ids.contains(&"external:route:/v1/stale".to_owned()),
            "got {ids:?}"
        );
    }

    #[test]
    fn closure_rewrite_suppresses_group_route() {
        let ids = route_ids(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func h(w http.ResponseWriter, r *http.Request) {}
func rewritten() {
	r := chi.NewRouter()
	api := r.Group("/api")
	wrap := func() { api = r.Group("/other") }
	wrap()
	api.Get("/rewritten", h)
	http.ListenAndServe(":80", r)
}
"#,
        );
        assert!(!ids.contains(&"external:route:/rewritten".to_owned()));
    }

    #[test]
    fn deferred_middleware_mutation_suppresses_route() {
        let ids = route_ids(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func h(w http.ResponseWriter, r *http.Request) {}
func deferred_mw() {
	r := chi.NewRouter()
	mw := func(next http.Handler) http.Handler { return next }
	r.Use(func(next http.Handler) http.Handler { return mw(next) })
	mw = func(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
	r.Get("/bad-mw", h)
	http.ListenAndServe(":80", r)
}
"#,
        );
        assert!(!ids.contains(&"external:route:/bad-mw".to_owned()));
    }

    #[test]
    fn shadowed_middleware_preserves_route() {
        let ids = route_ids(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func h(w http.ResponseWriter, r *http.Request) {}
func shadowed_mw() {
	r := chi.NewRouter()
	mw := func(next http.Handler) http.Handler { return next }
	r.Use(func(next http.Handler) http.Handler {
		mw := func(h http.Handler) http.Handler { return h }
		return mw(next)
	})
	mw = func(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
	r.Get("/ok-shadow", h)
	http.ListenAndServe(":80", r)
}
"#,
        );
        assert_eq!(ids, vec!["external:route:/ok-shadow"]);
    }

    #[test]
    fn range_select_and_type_switch_shadow_pkg_const() {
        let ids = route_ids(
            r#"package p
import "github.com/gin-gonic/gin"
const k = "/k"
func h() {}
func shadows(xs []string, ch chan string, v any) {
	r := gin.New()
	for _, k := range xs {
		r.GET(k, h)
	}
	select {
	case k := <-ch:
		r.GET(k, h)
	}
	switch k := v.(type) {
	case string:
		r.GET(k, h)
	}
}
"#,
        );
        assert!(ids.is_empty(), "got {ids:?}");
    }

    #[test]
    fn type_switch_alias_does_not_taint_pkg_var() {
        let ids = route_ids(
            r#"package p
import "github.com/gin-gonic/gin"
var prefix = "/v1"
var mutPrefix = "/v2"
func h() {}
func switches(v any) {
	switch prefix := v.(type) {
	case string:
		prefix = prefix + "x"
		_ = prefix
	}
	switch mutPrefix = "/mut"; x := v.(type) {
	default:
		_ = x
	}
}
func ok() {
	r := gin.New()
	r.Group(prefix).GET("/ok", h)
	r.Group(mutPrefix).GET("/bad", h)
}
"#,
        );
        assert_eq!(ids, vec!["external:route:/v1/ok"]);
    }

    #[test]
    fn field_alias_stripprefix_and_use_and_pkg_holder_var() {
        let ids = route_ids(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type S struct {
	stripped *chi.Mux
	used     *chi.Mux
	mux      *http.ServeMux
}
var srv = &S{mux: http.NewServeMux()}
func h(w http.ResponseWriter, r *http.Request) {}
func reg(s *S) {
	a := s.stripped
	http.Handle("/a/", http.StripPrefix("/a", a))
	s.stripped.Get("/bad-strip", h)

	b := s.used
	b.Use(func(n http.Handler) http.Handler { return http.StripPrefix("/b", n) })
	s.used.Get("/bad-use", h)

	srv.mux.HandleFunc("/ok-pkg", h)
	unknownSrv.mux.HandleFunc("/bad-undecl", h)
}
"#,
        );
        assert!(
            ids.contains(&"external:route:/ok-pkg".to_owned()),
            "got {ids:?}"
        );
        assert!(
            ids.contains(&"external:route:/a/".to_owned()),
            "got {ids:?}"
        );
        for bad in [
            "external:route:/bad-strip",
            "external:route:/bad-use",
            "external:route:/bad-undecl",
        ] {
            assert!(
                !ids.contains(&bad.to_owned()),
                "unexpected {bad} in {ids:?}"
            );
        }
    }

    #[test]
    fn strip_helper_method_receiver_types_embedded_and_interface() {
        let ids = route_ids(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type A struct{}
type B struct{}
type C struct{ A }
type Wrapper interface{ Wrap(http.Handler) http.Handler }
func (A) Wrap(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
func (B) Wrap(h http.Handler) http.Handler { return h }
func (A) MW() func(http.Handler) http.Handler {
	return func(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
}
func (B) MW() func(http.Handler) http.Handler {
	return func(h http.Handler) http.Handler { return h }
}
func h(w http.ResponseWriter, r *http.Request) {}
func reg() {
	m1 := http.NewServeMux(); m1.HandleFunc("/ok-lit", h); http.ListenAndServe(":1", B{}.Wrap(m1))
	var b B
	m2 := http.NewServeMux(); m2.HandleFunc("/ok-var", h); http.ListenAndServe(":2", b.Wrap(m2))
	m3 := http.NewServeMux(); m3.HandleFunc("/bad-a", h); http.ListenAndServe(":3", A{}.Wrap(m3))
	var c C
	m4 := http.NewServeMux(); m4.HandleFunc("/bad-embed", h); http.ListenAndServe(":4", c.Wrap(m4))
	var w Wrapper = A{}
	m5 := http.NewServeMux(); m5.HandleFunc("/bad-iface", h); http.ListenAndServe(":5", w.Wrap(m5))
	r1 := chi.NewRouter(); r1.Use(b.MW()); r1.Get("/ok-mw", h)
	r2 := chi.NewRouter(); r2.Use(A{}.MW()); r2.Get("/bad-mw", h)
}
"#,
        );
        for want in [
            "external:route:/ok-lit",
            "external:route:/ok-var",
            "external:route:/ok-mw",
        ] {
            assert!(ids.contains(&want.to_owned()), "missing {want} in {ids:?}");
        }
        for bad in [
            "external:route:/bad-a",
            "external:route:/bad-embed",
            "external:route:/bad-iface",
            "external:route:/bad-mw",
        ] {
            assert!(
                !ids.contains(&bad.to_owned()),
                "unexpected {bad} in {ids:?}"
            );
        }
    }

    #[test]
    fn grouped_var_unicode_escape_and_concat_cap() {
        let mut src = String::from(
            "package p\nimport \"github.com/go-chi/chi/v5\"\nvar (\n\tbase = \"/caf\\u00e9\"\n\ta0 = \"/xxxxxxx\"\n)\n",
        );
        for i in 1..=40 {
            src.push_str(&format!("const a{i} = a{} + a{}\n", i - 1, i - 1));
        }
        src.push_str("func h() {}\nfunc reg() {\n\tr := chi.NewRouter()\n\tr.Get(base, h)\n\tr.Get(a40, h)\n}\n");
        assert_eq!(route_ids(&src), vec!["external:route:/café"]);
    }

    #[test]
    fn embedded_router_and_var_routers_and_nethttp_alias() {
        let ids = route_ids(
            r#"package p
import (
	nethttp "net/http"
	"github.com/gin-gonic/gin"
	"github.com/labstack/echo/v4"
	"github.com/go-chi/chi/v5"
)
var pe *echo.Echo
type Router struct{ *gin.Engine }
type Client struct{ name string }
func h() {}
func (r *Router) regRouter() { r.GET("/embedded", h) }
func (c *Client) regClient() { c.Get("/bad-client", h) }
func vars() {
	var le *gin.Engine
	le.GET("/le", h)
	pe.GET("/pe", h)
	var cr = chi.NewRouter()
	cr.Get("/cr", h)
	nethttp.HandleFunc("/nh", h)
}
"#,
        );
        for want in [
            "external:route:/embedded",
            "external:route:/le",
            "external:route:/pe",
            "external:route:/cr",
            "external:route:/nh",
        ] {
            assert!(ids.contains(&want.to_owned()), "missing {want} in {ids:?}");
        }
        assert!(
            !ids.contains(&"external:route:/bad-client".to_owned()),
            "got {ids:?}"
        );
    }

    #[test]
    fn param_and_block_shadows_preserve_outer_router() {
        let ids = route_ids(
            r#"package p
import (
	"github.com/gin-gonic/gin"
	"example.com/other"
)
var router = gin.Default()
func setup() any { return nil }
func h() {}
func paramShadow(router *gin.RouterGroup) {
	router.GET("/bad-param", h)
	router.Group("/sub").GET("/bad-param-grp", h)
}
func blockShadows() {
	r := gin.New()
	{
		var r *other.T
		_ = r
	}
	{
		r := setup()
		_ = r
	}
	r.GET("/outer-ok", h)
}
"#,
        );
        assert_eq!(ids, vec!["external:route:/outer-ok"]);
    }

    fn check_served(case: &str, src: String, path: Option<&str>) {
        let (reg, rows) = resolve_source(src);
        assert!(reg.failures.is_empty(), "{case}");
        let actual: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.to_id.as_str(),
                    r.from_id.as_str(),
                    r.warning_codes.is_empty(),
                )
            })
            .collect();
        let expected: Vec<_> = path.into_iter().map(|id| (id, "sym:page", true)).collect();
        assert_eq!(actual, expected, "{case}");
    }

    #[test]
    fn method_arguments_reach_only_the_written_holder() {
        let template = r#"package site
import "net/http"
type Desk struct { M *http.ServeMux }
func page(http.ResponseWriter, *http.Request) {}
func private(http.ResponseWriter, *http.Request) {}
func (d RECEIVER) set(_ int, keep, next *http.ServeMux) { d.M = next }
func assign(d *Desk, r *http.ServeMux) { (*Desk).set(d, 1, nil, r) }
func register(unknown func() *http.ServeMux) {
    public, hidden := http.NewServeMux(), http.NewServeMux()
    a, b := Desk{public}, Desk{public}
    INVOKE
    b.M.HandleFunc("/index", page)
    a.M.HandleFunc("/secret", private)
    http.ListenAndServe(":80", public)
    http.ListenAndServe(":81", http.StripPrefix("/account", hidden))
}
"#;
        for (case, receiver, invoke) in [
            ("explicit", "*Desk", "(*Desk).set(&a, 1, public, hidden)"),
            (
                "saved",
                "*Desk",
                "p:=&a; set:=p.set; p=&b; set(1, public, hidden)",
            ),
            (
                "expression",
                "*Desk",
                "set:=(*Desk).set; write:=set; write(&a, 1, public, hidden)",
            ),
            (
                "separate callers",
                "*Desk",
                "assign(&a, hidden); assign(&b, public)",
            ),
            ("copy", "*Desk", "a = b; p:=&a; p.set(1, public, hidden)"),
            (
                "value receiver",
                "Desk",
                "a.M=hidden; b.set(1, public, hidden)",
            ),
            ("nil", "*Desk", "a.set(1, public, nil)"),
            ("unknown", "*Desk", "a.set(1, public, unknown())"),
        ] {
            let src = template
                .replace("RECEIVER", receiver)
                .replace("INVOKE", invoke);
            check_served(case, src, Some("external:route:/index"));
        }
    }

    #[test]
    fn stripping_reads_the_same_argument_through_saved_methods() {
        let template = r#"package site
import "net/http"
type Desk struct{}
func page(http.ResponseWriter, *http.Request) {}
func private(http.ResponseWriter, *http.Request) {}
func (*Desk) wrap(_ bool, keep, cut http.Handler) http.Handler {
    strip := http.StripPrefix
    return strip("/admin", cut)
}
func attach(a,b http.Handler) { INVOKE }
func register() {
    public, hidden := http.NewServeMux(), http.NewServeMux()
    public.HandleFunc("/index",page)
    hidden.HandleFunc("/secret",private)
    attach(public,hidden)
    http.ListenAndServe(":80",public)
}
"#;
        for invoke in [
            "(*Desk).wrap(&Desk{}, true, a, b)",
            "d:=&Desk{}; d.wrap(true, a, b)",
            "f:=(*Desk).wrap; apply:=f; apply(&Desk{}, true, a, b)",
            "d:=&Desk{}; f:=d.wrap; f(true, a, b)",
            "type Ref = *Desk; Ref.wrap(&Desk{}, true, a, b)",
            "Desk:=&Desk{}; (*Desk).wrap(true, a, b)",
        ] {
            check_served(
                invoke,
                template.replace("INVOKE", invoke),
                Some("external:route:/index"),
            );
        }
    }

    #[test]
    fn calls_through_uncertain_function_variables_hide_their_arguments() {
        let template = r#"package site
import "net/http"
type Desk struct{}
func page(http.ResponseWriter, *http.Request) {}
func (*Desk) install(m *http.ServeMux) { m.HandleFunc("/index", page) }
var install = (*Desk).install
func register(cond bool) {
    m, hidden := http.NewServeMux(), http.NewServeMux()
    d := &Desk{}
    ignore := func(*http.ServeMux){}
    INVOKE
    http.ListenAndServe(":80", m)
    http.ListenAndServe(":81", http.StripPrefix("/account", hidden))
}
"#;
        for (invoke, served) in [
            ("install(d,m); _=ignore", true),
            (
                "f:=d.install; saved:=f; f=ignore; saved(m); f(hidden)",
                true,
            ),
            ("f:=d.install; if cond { f=ignore }; f(hidden)", false),
            (
                "f:=d.install; change:=func(){f=ignore}; change(); f(hidden)",
                false,
            ),
            ("f:=ignore; cb:=func(){f(hidden)};f=d.install;cb()", false),
            (
                "var empty *http.ServeMux; install(d,empty); _=ignore",
                false,
            ),
        ] {
            check_served(
                invoke,
                template.replace("INVOKE", invoke),
                served.then_some("external:route:/index"),
            );
        }
    }

    #[test]
    fn saved_router_methods_keep_their_prefix_and_middleware() {
        for select in [
            "m.Group(\"/team\")",
            "(*gin.Engine).Group(m,\"/team\")",
            "group:=m.Group; group(\"/team\")",
            "group:=(*gin.Engine).Group; group(m,\"/team\")",
        ] {
            let src = r#"package site
import "github.com/gin-gonic/gin"
func page(*gin.Context){}
func bind() {
    m:=gin.New()
    SELECT.GET("/index",page)
    m.Run(":80")
}
"#
            .replace("SELECT", select);
            check_served(select, src, Some("external:route:/team/index"));
        }
        for select in [
            "m.With(MW)",
            "(*chi.Mux).With(m, MW)",
            "with:=m.With; with(MW)",
            "with:=(*chi.Mux).With; with(m, MW)",
            "use:=(*chi.Mux).Use; use(m, MW); m",
        ] {
            let template = r#"package site
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
func page(http.ResponseWriter,*http.Request){}
func strip(h http.Handler) http.Handler {return http.StripPrefix("/team",h)}
func same(h http.Handler) http.Handler {return h}
func bind() {
    m:=chi.NewRouter()
    SELECT.Get("/index",page)
    http.ListenAndServe(":80",m)
}
"#
            .replace("SELECT", select);
            check_served(
                select,
                template.replace("MW", "same"),
                Some("external:route:/index"),
            );
            check_served(select, template.replace("MW", "strip"), None);
        }
    }

    #[test]
    fn calls_bind_router_parameters_after_the_receiver() {
        let template = r#"package site
import "net/http"

type Desk struct{}
type Office = Desk
func page(http.ResponseWriter, *http.Request) {}
func private(http.ResponseWriter, *http.Request) {}
func RECEIVER mount(_ int, open, hidden, replaced, other *http.ServeMux, _ bool) {
    open.HandleFunc("/index", page)
    hidden.HandleFunc("/admin", private)
    replaced.HandleFunc("/replaced", private)
    other.HandleFunc("/other", private)
}
func register(unknown func() *http.ServeMux) {
    public := http.NewServeMux()
    alias := public
    internal := http.NewServeMux()
    edited := http.NewServeMux()
    INVOKE
    http.ListenAndServe(":8080", public)
    http.ListenAndServe(":8081", http.StripPrefix("/team", internal))
    func() { edited = http.NewServeMux() }()
}
"#;
        for (case, receiver, invoke) in [
            ("free", "", "mount(ARGS)"),
            ("free_alias", "", "f := mount; copy := (f); copy(ARGS)"),
            ("bound", "(*Desk)", "d:= &Desk{}; d.mount(ARGS)"),
            ("bound_alias", "(*Desk)", "d:= &Desk{}; f := (d.mount); copy := f; (copy)(ARGS)"),
            ("value", "(Desk)", "Desk.mount(Desk{},ARGS)"),
            ("pointer", "(*Desk)", "(*Desk).mount(&Desk{},ARGS)"),
            ("pointer_to_value", "(Desk)", "((*Desk).mount)(&Desk{},ARGS)"),
            ("value_alias", "(Desk)", "f := (Desk.mount); f(Desk{},ARGS)"),
            ("pointer_alias", "(*Desk)", "f := ((*Desk).mount); copy := (f); copy(&Desk{},ARGS)"),
            ("comment", "(*Desk)", "(( * /* role */ (Desk)).mount)(&Desk{},ARGS)"),
            ("shadow", "(*Desk)", "Desk := &Desk{}; (*Desk).mount(ARGS)"),
            ("type_alias", "(*Desk)", "(*Office).mount(&Office{},ARGS)"),
            ("local_alias","(*Desk)", "type Local = Desk; (*Local).mount(&Local{},ARGS)"),
            ("local_pointer","(*Desk)", "type Local = *Desk; Local.mount(&Desk{},ARGS)"),
            ("receiver_alias", "(*Desk)", "d:=&Desk{}; v:=d; v.mount(ARGS)"),
            ("paren_bound", "(*Desk)", "d:=&Desk{}; ((d).mount)(ARGS)"),
            ("receiver_name", "(d *Desk)", "(((*Desk)).mount)(&Desk{},ARGS)"),
            ("alias_assignment", "(*Desk)", "var f func(int,*http.ServeMux,*http.ServeMux,*http.ServeMux,*http.ServeMux,bool); d:=&Desk{}; f=d.mount; f(ARGS)"),
        ] {
            let source = template
                .replace("RECEIVER", receiver)
                .replace("INVOKE", invoke)
                .replace("ARGS", "1, alias, internal, edited, unknown(), true");
            check_served(case, source, Some("external:route:/index"));
        }
    }

    #[test]
    fn method_expressions_forward_arguments_only_for_type_receivers() {
        let src = r#"package catalog
import "net/http"
type Listings[T any] struct { Preview *http.ServeMux }
type Members struct{}
func page(http.ResponseWriter, *http.Request) {}
func (s *Listings[T]) wire(label string, m *http.ServeMux) {
    m.HandleFunc("/catalog", page)
    s.Preview.HandleFunc("/preview", page)
}
func (*Members) wire(label string, m *http.ServeMux) {
    m.HandleFunc("/account", page)
}
func register(s *Listings[int]) {
    mux := http.NewServeMux()
    ((*Listings[int]).wire)(s, "open", mux)
    http.ListenAndServe(":8080", mux)
    http.ListenAndServe(":8081", s.Preview)

    hidden := http.NewServeMux()
    Listings := &Members{}
    (*Listings).wire("admin", hidden)
    http.ListenAndServe(":8082", http.StripPrefix("/auth", hidden))
}
"#;
        let (reg, rows) = resolve_source(src.into());
        assert!(reg.failures.is_empty());
        let mut routes: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.to_id.as_str(),
                    r.from_id.as_str(),
                    r.warning_codes.is_empty(),
                )
            })
            .collect();
        routes.sort_unstable();
        assert_eq!(
            routes,
            [
                ("external:route:/catalog", "sym:page", true),
                ("external:route:/preview", "sym:page", true),
            ]
        );
    }

    #[test]
    fn method_param_forwarding_respects_receiver_type() {
        let ids = route_ids(
            r#"package p
import "net/http"
type A struct{}
type B struct{}
func h(w http.ResponseWriter, r *http.Request) {}
func (A) reg(m *http.ServeMux) { m.HandleFunc("/a", h) }
func (B) reg(m *http.ServeMux) { m.HandleFunc("/b", h) }
func wire() {
	m1 := http.NewServeMux()
	m2 := http.NewServeMux()
	A{}.reg(m1)
	B{}.reg(m2)
	http.ListenAndServe(":80", m1)
	http.ListenAndServe(":81", m2)
}
"#,
        );
        assert!(ids.contains(&"external:route:/a".to_owned()), "got {ids:?}");
        assert!(ids.contains(&"external:route:/b".to_owned()), "got {ids:?}");
    }

    #[test]
    fn local_closure_shadows_pkg_strip_helper() {
        let ids = route_ids(
            r#"package p
import "net/http"
func wrap(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
func h(w http.ResponseWriter, r *http.Request) {}
func setup() {
	wrap := func(h http.Handler) http.Handler { return h }
	m := http.NewServeMux()
	m.HandleFunc("/ok", h)
	http.ListenAndServe(":80", wrap(m))
}
"#,
        );
        assert_eq!(ids, vec!["external:route:/ok"]);
    }

    #[test]
    fn local_blank_var_initializer_runs_stripprefix() {
        let ids = route_ids(
            r#"package p
import "net/http"
func h(w http.ResponseWriter, r *http.Request) {}
func setup() {
	m := http.NewServeMux()
	var _ = func() int {
		http.Handle("/api/", http.StripPrefix("/api", m))
		return 0
	}()
	m.HandleFunc("/x", h)
}
"#,
        );
        assert_eq!(ids, vec!["external:route:/api/"]);
    }

    #[test]
    fn deep_group_chain_does_not_overflow_stack() {
        let mut chain = String::from("r");
        for _ in 0..500 {
            chain.push_str(".Group(\"/a\")");
        }
        let src = format!(
            "package p\nimport \"github.com/go-chi/chi/v5\"\nfunc h() {{}}\nfunc setup() {{\n\tr := chi.NewRouter()\n\t{chain}.Get(\"/x\", h)\n\tr.Get(\"/ok\", h)\n}}\n"
        );
        let (reg, rows) = resolve_source(src);
        assert!(reg.failures.is_empty(), "unexpected {:?}", reg.failures);
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/ok"]);
    }

    #[test]
    fn deep_nested_stripprefix_and_pkg_write_are_suppressed() {
        let opens = "{ ".repeat(140);
        let closes = " }".repeat(140);
        let write_src = format!(
            "package p\nimport \"github.com/gin-gonic/gin\"\nvar p = \"/v1\"\nfunc h() {{}}\nfunc mut() {{ {opens}p = \"/mut\"{closes} }}\nfunc reg() {{ r := gin.New(); r.Group(p).GET(\"/stale\", h); r.GET(\"/ok\", h) }}\n"
        );
        let (write_reg, write_rows) = resolve_source(write_src);
        assert!(
            write_reg.failures.is_empty(),
            "unexpected {:?}",
            write_reg.failures
        );
        let write_ids: Vec<&str> = write_rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(write_ids, vec!["external:route:/ok"]);

        let strip_src = format!(
            "package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {{}}\nfunc wrap(x http.Handler) http.Handler {{ {opens}return http.StripPrefix(\"/api\", x){closes} }}\nfunc reg() {{ m := http.NewServeMux(); m.HandleFunc(\"/unstripped\", h); http.ListenAndServe(\":80\", wrap(m)); http.HandleFunc(\"/ok\", h) }}\n"
        );
        let (strip_reg, strip_rows) = resolve_source(strip_src);
        assert!(
            strip_reg.failures.is_empty(),
            "unexpected {:?}",
            strip_reg.failures
        );
        let strip_ids: Vec<&str> = strip_rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(strip_ids, vec!["external:route:/ok"]);
    }

    #[test]
    fn deep_else_if_and_builder_chain_preserve_routes() {
        let mut ifs = String::from("if cond { _ = 0 }");
        for i in 1..=140 {
            ifs.push_str(&format!(" else if cond {{ _ = {i} }}"));
        }
        let mut builder = String::from("b");
        for _ in 0..140 {
            builder.push_str(".With()");
        }
        let src = format!(
            "package p\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {{}}\nfunc setup(cond bool, b any) {{\n\t{ifs}\n\t_ = {builder}\n\thttp.HandleFunc(\"/ok\", h)\n}}\n"
        );
        let (reg, rows) = resolve_source(src);
        assert!(reg.failures.is_empty(), "unexpected {:?}", reg.failures);
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/ok"]);
    }

    #[test]
    fn call_in_condition_and_switch_taints_param() {
        let src = r#"package p
import "net/http"
func h(w http.ResponseWriter, r *http.Request) {}
func regIf(m *http.ServeMux) error { m.HandleFunc("/if-x", h); return nil }
func regSwitch(m *http.ServeMux) int { m.HandleFunc("/sw-x", h); return 0 }
func regCase(m *http.ServeMux) int { m.HandleFunc("/case-x", h); return 1 }
func setup() {
	m1 := http.NewServeMux()
	if regIf(m1) != nil {
	}
	http.Handle("/a/", http.StripPrefix("/a", m1))

	m2 := http.NewServeMux()
	switch regSwitch(m2) {
	case regCase(m2):
	}
	http.Handle("/b/", http.StripPrefix("/b", m2))
}
"#;
        let ids = route_ids(src);
        for want in ["external:route:/a/", "external:route:/b/"] {
            assert!(ids.contains(&want.to_owned()), "missing {want} in {ids:?}");
        }
        for bad in [
            "external:route:/if-x",
            "external:route:/sw-x",
            "external:route:/case-x",
        ] {
            assert!(
                !ids.contains(&bad.to_owned()),
                "unexpected {bad} in {ids:?}"
            );
        }
    }

    #[test]
    fn untracked_receiver_group_and_route_closure() {
        let src = r#"package p
import "github.com/go-chi/chi/v5"
type Router struct{ *chi.Mux }
func h() {}
func reg(r *Router, dynPrefix string) {
	r.Group("/v1").GET("/x", h)
	r.Route("/a", func(sub chi.Router) { sub.Get("/y", h) })
	r.Group(dynPrefix).GET("/bad", h)
}
"#;
        let ids = route_ids(src);
        assert_eq!(ids.len(), 2, "got {ids:?}");
        assert!(
            ids.contains(&"external:route:/v1/x".to_owned()),
            "got {ids:?}"
        );
        assert!(
            ids.contains(&"external:route:/a/y".to_owned()),
            "got {ids:?}"
        );
        assert!(
            !ids.contains(&"external:route:/bad".to_owned()),
            "got {ids:?}"
        );
    }

    #[test]
    fn deep_block_nesting_trips_budget_and_masks_file() {
        let build = |depth: usize| {
            let mut s = String::from("package p\nfunc reg(e *Echo) {\n\tg := e.Group(\"/api\")\n");
            for i in 0..depth {
                s.push_str(&format!("{{ g.GET(\"/x{i}\", func(){{}})\n"));
            }
            s.push_str(&"}".repeat(depth));
            s.push_str("\n}\n");
            s
        };
        let (ok_reg, ok_rows) = resolve_source(build(1));
        assert!(
            ok_reg.failures.is_empty(),
            "unexpected {:?}",
            ok_reg.failures
        );
        assert_eq!(ok_rows.len(), 1, "got {ok_rows:?}");

        let deep_src = build(4000);
        let deep_len = deep_src.len();
        let (bad_reg, bad_rows) = resolve_source(deep_src);
        assert!(
            bad_reg
                .failures
                .iter()
                .any(|d| d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"),
            "expected budget failure, got {:?}",
            bad_reg.failures
        );
        assert_eq!(bad_reg.masks.get("p.go"), Some(&vec![(0, deep_len)]));
        assert!(bad_rows.is_empty(), "got {bad_rows:?}");
    }
}

#[cfg(test)]
thread_local! {static TEST_LIMIT:std::cell::Cell<Option<usize>>=const {std::cell::Cell::new(None)};}
