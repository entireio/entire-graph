//! Blood syntax-tree extractor using the vendored ABI-14 grammar from
//! `anomalyco/blood` (`editors/tree-sitter`). Pure AST walk: zero regexes or
//! line scans over source.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum TypeExpr {
    Named {
        pkg: Option<String>,
        path: String,
        args: Vec<TypeExpr>,
    },
    Scalar(String),
    SelfType,
    View(Box<TypeExpr>),
    Dyn(String),
    Slice(Box<TypeExpr>),
    Array(Box<TypeExpr>),
    Tuple(Vec<TypeExpr>),
    Fn {
        params: Vec<TypeExpr>,
        ret: Option<Box<TypeExpr>>,
    },
    Unknown,
    // Keep the literal width for dot lookup. Ordinary generic argument
    // extraction discards numbers and cannot distinguish the lane counts.
    Simd {
        lane: String,
        width: u8,
    },
}

impl TypeExpr {
    pub(crate) fn peel_view(&self) -> &Self {
        match self {
            Self::View(inner) => inner.peel_view(),
            other => other,
        }
    }

    pub(crate) fn unwrap_result_or_option(&self) -> Option<&Self> {
        let inner = self.peel_view();
        match inner {
            Self::Named { path, args, .. } => {
                let leaf = path.rsplit('.').next().unwrap_or(path);
                if matches!(leaf, "Option" | "Result") {
                    args.first()
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Collect named type references (skipping in-scope generic type parameters).
    pub(crate) fn collect_named(&self, out: &mut Vec<String>) {
        match self {
            Self::Named { path, args, .. } => {
                if !path.is_empty() {
                    out.push(path.clone());
                }
                for a in args {
                    a.collect_named(out);
                }
            }
            Self::Dyn(path) => {
                if !path.is_empty() {
                    out.push(path.clone());
                }
            }
            Self::View(inner) | Self::Slice(inner) | Self::Array(inner) => {
                inner.collect_named(out);
            }
            Self::Tuple(items) => {
                for item in items {
                    item.collect_named(out);
                }
            }
            Self::Fn { params, ret } => {
                for p in params {
                    p.collect_named(out);
                }
                if let Some(r) = ret {
                    r.collect_named(out);
                }
            }
            Self::Scalar(_) | Self::Simd { .. } | Self::SelfType | Self::Unknown => {}
        }
    }
}

const MAX_AST_DEPTH: usize = 96;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum RecvHint {
    Local(String),
    SelfValue,
    SelfType,
    LitType(TypeExpr),
    Construct(String),
    Call {
        callee: String,
    },
    MethodCall {
        recv: Box<RecvHint>,
        member: String,
    },
    Field {
        recv: Box<RecvHint>,
        field: String,
    },
    Unwrap(Box<RecvHint>),
    Unknown,
    // A bare integer adopts its typed peer inside a binary expression.
    OpenInteger,
    BinaryOp {
        operands: Box<(RecvHint, RecvHint)>,
        compare: bool,
        bitwise: bool,
    },
    PropagateCall {
        callee: String,
    },
    TryResultCall {
        callee: String,
    },
    Element(Box<RecvHint>),
    VariantField {
        subject: Box<RecvHint>,
        variant: String,
        field: String,
    },
    BlockParam {
        callee: String,
        positional: usize,
        arity: usize,
        index: usize,
    },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct LocalBinding {
    pub name: String,
    pub ty: Option<TypeExpr>,
    pub init: Option<RecvHint>,
    pub from_scrutinee: Option<RecvHint>,
    pub from_field: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct LocalNode {
    pub parent: Option<u32>,
    pub binding: LocalBinding,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct SiteScope {
    pub lex_ns: String,
    pub bind_ns: String,
    pub in_test: bool,
    pub type_params: Vec<(String, Vec<String>)>,
    pub self_type: Option<TypeExpr>,
    pub fails_types: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum DeclKind {
    Namespace,
    #[default]
    Function,
    Method,
    Struct,
    Enum,
    Trait,
    Impl,
    TypeAlias,
    Constant,
    Service,
    Layer,
    Bundle,
    Test,
    Field,
    Variant,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct DeclInfo {
    pub offset: usize,
    pub kind: DeclKind,
    /// Lexical namespace active at the declaration site.
    pub lex_ns: String,
    /// Binding namespace (`declared_binding`).
    pub bind_ns: String,
    /// Leaf name (`declared_binding`).
    pub leaf: String,
    /// Canonical full binding key (`declared_join(bind_ns, leaf)`).
    pub full_key: String,
    /// For companion methods/consts/layers, the owner's binding key (e.g. `std.Ordering`).
    pub owner_key: Option<String>,
    pub is_priv: bool,
    pub is_companion: bool,
    pub parent_offset: Option<usize>,
    /// Parameter names and types, or named payload fields for a variant.
    pub params: Vec<(String, TypeExpr)>,
    pub ret_type: Option<TypeExpr>,
    pub needs: Vec<String>,
    pub fails: Vec<String>,
    /// For `impl Trait for Type`.
    pub trait_path: Option<String>,
    pub for_type: Option<TypeExpr>,
    /// For `service S default L`.
    pub default_layer: Option<String>,
    /// For `layer L: S1, S2`.
    pub layer_services: Vec<String>,
    /// For `bundle B = { L1, L2 }` or legacy `layer B = { L1, L2 }`.
    pub bundle_items: Vec<String>,
    /// For `layer` `let` members (tracked in scope for ops).
    pub layer_lets: Vec<LocalBinding>,
    /// `@derive(...)` trait arguments.
    pub derives: Vec<String>,
    /// True if item carries `@prelude`.
    pub is_prelude: bool,
    /// Whether this item is inside a `test_item`.
    pub is_test: bool,
    pub start_line: usize,
    pub end_line: usize,
    /// Plain `field_type` for `struct` fields.
    pub field_type: Option<TypeExpr>,
    /// For `const X: T = ...`.
    pub const_type: Option<TypeExpr>,
    /// For `type Alias = T`.
    pub alias_type: Option<TypeExpr>,
    /// Generic type parameter names in scope for this declaration.
    pub type_params: Vec<String>,
}

impl DeclInfo {
    #[allow(clippy::too_many_arguments)]
    fn new(
        offset: usize,
        kind: DeclKind,
        lex_ns: String,
        bind_ns: String,
        leaf: String,
        full_key: String,
        start_line: usize,
        end_line: usize,
    ) -> Self {
        Self {
            offset,
            kind,
            lex_ns,
            bind_ns,
            leaf,
            full_key,
            start_line,
            end_line,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum CallTarget {
    Direct(String),
    Method {
        recv: RecvHint,
        member: String,
        dotted_path: Option<String>,
    },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum ExpectedType {
    Type(TypeExpr),
    CallArg {
        callee: CallTarget,
        arg_index: usize,
        arg_name: Option<String>,
    },
    FieldInit {
        head: String,
        parent_expected: Option<Box<ExpectedType>>,
        field: String,
    },
    /// Inside `fail` for a function declaring `fails { ... }`.
    FailsClause,
    /// Inside a `catch` pattern, derived from the `try` body's callees paired with each call's `local_head`.
    CatchBody(Vec<(CallTarget, Option<u32>)>),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum SiteKind {
    Call {
        path: String,
        line: usize,
        /// When in an argument/return/let context where `.of(i)` can pick a receiverless owner.
        expected_type: Option<ExpectedType>,
        /// True when the call came from a receiverless implicit variant (`.of(i)`).
        receiverless: bool,
        /// True when the call was `(s.run)(x)` (parenthesized expression, never a method call).
        paren_callee: bool,
    },
    MethodCall {
        recv: RecvHint,
        member: String,
        /// Exact dotted spelling if `recv` was a plain path chain (e.g. `std.sys.Clock.now`).
        dotted_path: Option<String>,
        line: usize,
    },
    Construct {
        /// Head path if named (`Point`, `a.Point`, `Self`, `E.V`, or empty for `.{}`).
        head: String,
        /// True when head is `.Variant` (implicit variant struct construct).
        implicit_variant: bool,
        /// Contextual expected type (return, let annotation, field init, call arg, etc.).
        expected: Option<ExpectedType>,
        line: usize,
    },
    VariantUse {
        /// Explicit owner path (`Option` in `Option.Some`), or None for implicit `.Some`.
        owner: Option<String>,
        variant: String,
        /// Contextual expected type (from `fails`, `match`/`is`/`let`, return, field, `==`, etc.).
        expected: Option<ExpectedType>,
        /// Scrutinee hint (for `match`/`is`/`let` patterns whose type comes from the scrutinee).
        scrutinee: Option<RecvHint>,
        /// True for pattern sites (where locals do not shadow enum variant paths).
        in_pattern: bool,
        line: usize,
    },
    Provide {
        /// Explicit service target if written `S = L`.
        service: Option<String>,
        /// Layer/bundle expression path (`L`, `std.sys.MemFs`, `L(args)`).
        provider: String,
        /// True if written as a call `L(args)`.
        is_call: bool,
        line: usize,
    },
    TypeUse {
        ty: TypeExpr,
        #[serde(deserialize_with = "evidence_kind")]
        evidence_kind: EvidenceKind,
        line: usize,
    },
    ParamType {
        ty: TypeExpr,
        line: usize,
    },
    ReturnType {
        ty: TypeExpr,
        line: usize,
    },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Site {
    pub owner_offset: usize,
    pub scope_idx: u32,
    pub local_head: Option<u32>,
    pub kind: SiteKind,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct DepEntry {
    pub name: String,
    pub is_test: bool,
    pub path_source: Option<String>,
    pub is_blood_source: bool,
    pub is_workspace_source: bool,
    pub is_git_source: bool,
    pub line: usize,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct PackageManifest {
    pub name: String,
    pub deps: Vec<DepEntry>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct WorkspaceManifest {
    pub members: Vec<String>,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Facts {
    pub decls: Vec<DeclInfo>,
    pub decl_by_offset: HashMap<usize, usize>,
    pub site_scopes: Vec<SiteScope>,
    pub local_nodes: Vec<LocalNode>,
    pub sites: Vec<Site>,
    pub package_manifest: Option<PackageManifest>,
    pub workspace_manifest: Option<WorkspaceManifest>,
}

impl Facts {
    fn push_scope(&mut self, scope: SiteScope) -> u32 {
        let idx = u32::try_from(self.site_scopes.len()).unwrap_or(u32::MAX);
        self.site_scopes.push(scope);
        idx
    }

    pub(crate) fn find_local_with_env(
        &self,
        mut head: Option<u32>,
        name: &str,
    ) -> Option<(Option<u32>, &LocalBinding)> {
        while let Some(idx) = head {
            let node = self.local_nodes.get(idx as usize)?;
            if node.binding.name == name {
                return Some((node.parent, &node.binding));
            }
            head = node.parent;
        }
        None
    }

    pub(crate) fn has_local(&self, head: Option<u32>, name: &str) -> bool {
        self.find_local_with_env(head, name).is_some()
    }
}

fn push_local_node(
    nodes: &mut Vec<LocalNode>,
    parent: Option<u32>,
    binding: LocalBinding,
) -> Option<u32> {
    let idx = u32::try_from(nodes.len()).ok()?;
    nodes.push(LocalNode { parent, binding });
    Some(idx)
}

/// Normalize a Blood identifier by stripping leading `r#`.
pub(crate) fn strip_raw(ident: &str) -> &str {
    ident.strip_prefix("r#").unwrap_or(ident)
}

fn clean_ident(n: Node, src: &[u8]) -> String {
    strip_raw(n.text_str(src)).to_owned()
}

/// Whether `path` belongs to Blood's `std/` tree (matching `compiler/resolve/names.blood`).
pub(crate) fn is_std_path(path: &str) -> bool {
    let clean = path.trim_start_matches("./");
    clean.starts_with("std/") && !clean.split('/').any(|s| s == "..")
}

/// Default namespace for a file: `"std"` under `std/`, `""` otherwise.
pub(crate) fn unit_default_ns(path: &str) -> &'static str {
    if is_std_path(path) {
        "std"
    } else {
        ""
    }
}

/// Whether `name` is a Blood test file (`*_tests.blood`, `*_spec.blood`, `tests.blood`).
pub(crate) fn is_blood_test_file(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    base == "tests.blood" || base.ends_with("_tests.blood") || base.ends_with("_spec.blood")
}

/// `compiler/resolve/names.blood` `nominal_spelling`:
/// Capitalized terminal owner segment is nominal; an ALL-CAPS terminal owner segment is nominal only when member is capitalized.
pub(crate) fn nominal_spelling(owner: &str, member: &str) -> bool {
    let owner_seg = owner.rsplit('.').next().unwrap_or(owner);
    let Some(&first) = owner_seg.as_bytes().first() else {
        return false;
    };
    if !first.is_ascii_uppercase() {
        return false;
    }
    if owner_seg.bytes().skip(1).any(|b| b.is_ascii_lowercase()) {
        return true;
    }
    member
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_uppercase)
}

fn is_upper_start(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
}

pub(crate) fn join_ns(prefix: &str, suffix: &str) -> String {
    if prefix.is_empty() {
        suffix.to_owned()
    } else if suffix.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}.{suffix}")
    }
}

fn split_last_dot(s: &str) -> Option<(&str, &str)> {
    s.rsplit_once('.')
}

fn is_ident_node(ty: &[u8]) -> bool {
    matches!(ty, b"identifier" | b"raw_identifier")
}

extern "C" {
    fn ts_node_field_name_for_child(node: Node, index: u32) -> *const c_char;
}

fn field_children(n: Node) -> impl Iterator<Item = (&'static [u8], Node)> {
    n.all_children()
        .into_iter()
        .enumerate()
        .map(move |(i, c)| unsafe {
            let field = ts_node_field_name_for_child(n, i as u32);
            let name = if field.is_null() {
                &b""[..]
            } else {
                std::ffi::CStr::from_ptr(field).to_bytes()
            };
            (name, c)
        })
}

/// Collect a dotted `name` field (which tree-sitter repeats across every segment of `_bare_path`).
fn bare_path_field_name(node: Node, src: &[u8]) -> String {
    let mut parts = Vec::new();
    let mut has_name = false;
    for (field, child) in field_children(node) {
        if field == b"name" {
            has_name = true;
            if is_ident_node(child.ty()) {
                parts.push(clean_ident(child, src));
            }
        } else if has_name {
            break;
        }
    }
    parts.join(".")
}

/// Extract a single dotted path from a node whose children are identifiers separated by `.`
/// (e.g., `namespace_item`, `path`, `type_path`).
fn dotted_children(node: Node, src: &[u8]) -> String {
    let mut parts = Vec::new();
    for c in node.all_children() {
        match c.ty() {
            b"identifier" | b"raw_identifier" => parts.push(clean_ident(c, src)),
            b"path_segment" | b"type_segment" => {
                if let Some(id) = c
                    .all_children()
                    .into_iter()
                    .find(|ch| is_ident_node(ch.ty()))
                {
                    parts.push(clean_ident(id, src));
                }
            }
            b"self_type" => parts.push("Self".to_owned()),
            b"self" => parts.push("self".to_owned()),
            b"scalar_type" => parts.push(c.text_str(src).to_owned()),
            b"tuple_index" => parts.push(c.text_str(src).to_owned()),
            _ => {}
        }
    }
    parts.join(".")
}

/// Extract a list of dotted paths from a `brace_list` (commas are optional; `.` joins segments).
fn brace_list_paths(node: Node, src: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut expect_seg = false;
    for c in node.all_children() {
        let ty = c.ty();
        if ty == b"{" || ty == b"}" || ty == b"," {
            if !current.is_empty() {
                out.push(current.join("."));
                current.clear();
            }
            expect_seg = false;
        } else if ty == b"." {
            expect_seg = true;
        } else if is_ident_node(ty) {
            if !expect_seg && !current.is_empty() {
                out.push(current.join("."));
                current.clear();
            }
            current.push(clean_ident(c, src));
            expect_seg = false;
        } else if matches!(ty, b"line_comment" | b"doc_comment") {
            continue;
        } else {
            if !current.is_empty() {
                out.push(current.join("."));
                current.clear();
            }
            expect_seg = false;
        }
    }
    if !current.is_empty() {
        out.push(current.join("."));
    }
    out
}

fn unquote_string(n: Node, src: &[u8]) -> String {
    let s = n.text_str(src);
    if let Some(inner) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return inner.to_owned();
    }
    s.to_owned()
}

fn is_priv_item(node: Node, src: &[u8]) -> bool {
    node.all_children()
        .into_iter()
        .any(|c| c.ty() == b"visibility" && c.text(src) == b"priv")
}

fn parse_attributes(node: Node, src: &[u8], exceeded: &mut bool) -> Vec<String> {
    let mut derives = Vec::new();
    for c in node.all_children() {
        if c.ty() != b"attribute" {
            continue;
        }
        let attr_name = dotted_attr_name(c, src);
        if attr_name == "derive" {
            for arg in c.children() {
                if arg.ty() == b"attribute_argument" {
                    let arg_txt = extract_expr_path(arg, src, 0, exceeded);
                    if !arg_txt.is_empty() {
                        derives.push(arg_txt);
                    }
                }
            }
        }
    }
    derives
}

fn has_prelude_attr(node: Node, src: &[u8]) -> bool {
    node.children()
        .into_iter()
        .any(|c| c.ty() == b"attribute" && dotted_attr_name(c, src) == "prelude")
}

fn dotted_attr_name(attr: Node, src: &[u8]) -> String {
    let mut parts = Vec::new();
    for c in attr.all_children() {
        let ty = c.ty();
        if ty == b"(" {
            break;
        }
        if is_ident_node(ty) {
            parts.push(clean_ident(c, src));
        }
    }
    parts.join(".")
}

// The grammar presents simd<T, N> as a type_path. Only literal widths
// with a builtin companion and a numeric or boolean lane are actionable.
fn simd_type(args: Node, src: &[u8]) -> Option<TypeExpr> {
    let mut args = args
        .children()
        .into_iter()
        .filter(|a| !matches!(a.ty(), b"line_comment" | b"doc_comment"));
    let (lane, width) = (args.next()?, args.next()?);
    if args.next().is_some() || lane.ty() != b"scalar_type" || width.ty() != b"number" {
        return None;
    }
    let lane = lane.text_str(src);
    if lane == "str" {
        return None;
    }
    let n = width.text_str(src);
    let width: u8 = n
        .strip_suffix("u32")
        .or_else(|| n.strip_suffix("u64"))
        .unwrap_or(n)
        .parse()
        .ok()?;
    matches!(width, 2 | 4 | 8 | 16 | 32 | 64).then(|| TypeExpr::Simd {
        lane: lane.to_owned(),
        width,
    })
}

fn parse_type_expr(node: Node, src: &[u8], depth: usize, exceeded: &mut bool) -> TypeExpr {
    if depth >= MAX_AST_DEPTH {
        *exceeded = true;
        return TypeExpr::Unknown;
    }
    match node.ty() {
        b"scalar_type" => TypeExpr::Scalar(node.text_str(src).to_owned()),
        b"self_type" => TypeExpr::SelfType,
        b"type_path" => {
            let mut segs = Vec::new();
            let mut args = Vec::new();
            for c in node.children() {
                if c.ty() == b"type_segment" {
                    if let Some(id) = c
                        .all_children()
                        .into_iter()
                        .find(|ch| is_ident_node(ch.ty()))
                    {
                        segs.push(clean_ident(id, src));
                    }
                    if let Some(ta) = c
                        .children()
                        .into_iter()
                        .find(|ch| ch.ty() == b"type_arguments")
                    {
                        if segs.len() == 1 && segs[0] == "simd" && c.end() == node.end() {
                            return simd_type(ta, src).unwrap_or(TypeExpr::Unknown);
                        }
                        args.clear();
                        for a in ta.children() {
                            if !matches!(a.ty(), b"number" | b"line_comment" | b"doc_comment") {
                                args.push(parse_type_expr(a, src, depth + 1, exceeded));
                            }
                        }
                    }
                }
            }
            let path = segs.join(".");
            TypeExpr::Named {
                pkg: None,
                path,
                args,
            }
        }
        b"view_type" => {
            let inner = node
                .children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
                .map(|c| parse_type_expr(c, src, depth + 1, exceeded))
                .unwrap_or(TypeExpr::Unknown);
            TypeExpr::View(Box::new(inner))
        }
        b"dyn_type" => {
            let path = node
                .children()
                .into_iter()
                .find(|c| c.ty() == b"type_path")
                .map(|c| dotted_children(c, src))
                .unwrap_or_default();
            TypeExpr::Dyn(path)
        }
        b"slice_type" => {
            let inner = node
                .children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
                .map(|c| parse_type_expr(c, src, depth + 1, exceeded))
                .unwrap_or(TypeExpr::Unknown);
            TypeExpr::Slice(Box::new(inner))
        }
        b"array_type" => {
            let inner = node
                .children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
                .map(|c| parse_type_expr(c, src, depth + 1, exceeded))
                .unwrap_or(TypeExpr::Unknown);
            TypeExpr::Array(Box::new(inner))
        }
        b"tuple_type" => {
            let items = node
                .children()
                .into_iter()
                .filter(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
                .map(|c| parse_type_expr(c, src, depth + 1, exceeded))
                .collect();
            TypeExpr::Tuple(items)
        }
        b"fn_type" => {
            let ret_node = node.field(b"return");
            let ret_span = ret_node.map(|r| (r.start(), r.end()));
            let params = node
                .children()
                .into_iter()
                .filter(|c| {
                    !matches!(c.ty(), b"line_comment" | b"doc_comment")
                        && Some((c.start(), c.end())) != ret_span
                })
                .map(|c| parse_type_expr(c, src, depth + 1, exceeded))
                .collect();
            let ret = ret_node.map(|r| Box::new(parse_type_expr(r, src, depth + 1, exceeded)));
            TypeExpr::Fn { params, ret }
        }
        b"closure_type" | b"pipe_closure_type" => {
            let params = node
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"closure_type_parameter")
                .filter_map(|c| c.field(b"type"))
                .map(|t| parse_type_expr(t, src, depth + 1, exceeded))
                .collect();
            let ret = node
                .field(b"return")
                .map(|r| Box::new(parse_type_expr(r, src, depth + 1, exceeded)));
            TypeExpr::Fn { params, ret }
        }
        b"single_closure_type" => {
            let params = node
                .field(b"parameter")
                .map(|p| vec![parse_type_expr(p, src, depth + 1, exceeded)])
                .unwrap_or_default();
            let ret = node
                .field(b"return")
                .map(|r| Box::new(parse_type_expr(r, src, depth + 1, exceeded)));
            TypeExpr::Fn { params, ret }
        }
        b"primary" | b"parameter" => node
            .children()
            .into_iter()
            .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
            .map(|c| parse_type_expr(c, src, depth + 1, exceeded))
            .unwrap_or(TypeExpr::Unknown),
        _ => TypeExpr::Unknown,
    }
}

fn parse_type_parameters(node: Node, src: &[u8]) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for c in node.children() {
        if c.ty() == b"type_parameter" {
            let Some(name_node) = c.field(b"name") else {
                continue;
            };
            let name = clean_ident(name_node, src);
            let mut bounds = Vec::new();
            for ch in c.children() {
                if ch.ty() == b"type_path" {
                    bounds.push(dotted_children(ch, src));
                }
            }
            out.push((name, bounds));
        }
    }
    out
}

fn merge_type_parameters(dst: &mut Vec<(String, Vec<String>)>, items: Vec<(String, Vec<String>)>) {
    for (name, bounds) in items {
        if let Some((_, existing)) = dst.iter_mut().find(|(n, _)| n == &name) {
            for b in bounds {
                if !existing.contains(&b) {
                    existing.push(b);
                }
            }
        } else {
            let mut deduped = Vec::new();
            for b in bounds {
                if !deduped.contains(&b) {
                    deduped.push(b);
                }
            }
            dst.push((name, deduped));
        }
    }
}

fn collect_item_type_params(item: Node, src: &[u8]) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for c in item.children() {
        if matches!(c.ty(), b"type_parameters" | b"where_clause") {
            merge_type_parameters(&mut out, parse_type_parameters(c, src));
        }
    }
    out
}

fn parse_needs_clause(node: Node, src: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for c in node.children() {
        if c.ty() == b"brace_list" {
            out.extend(brace_list_paths(c, src));
        }
    }
    out
}

fn parse_fails_clause(node: Node, src: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for c in node.children() {
        if c.ty() == b"brace_list" {
            out.extend(brace_list_paths(c, src));
        } else if c.ty() == b"path" {
            out.push(dotted_children(c, src));
        }
    }
    out
}

fn extract_expr_path(node: Node, src: &[u8], depth: usize, exceeded: &mut bool) -> String {
    if depth >= MAX_AST_DEPTH {
        *exceeded = true;
        return String::new();
    }
    match node.ty() {
        b"path" | b"type_path" => dotted_children(node, src),
        b"primary" => node
            .children()
            .into_iter()
            .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
            .map(|c| extract_expr_path(c, src, depth + 1, exceeded))
            .unwrap_or_default(),
        b"member_expr" => {
            let obj = node
                .field(b"object")
                .map(|o| extract_expr_path(o, src, depth + 1, exceeded))
                .unwrap_or_default();
            let prop = node
                .field(b"property")
                .map(|p| clean_ident(p, src))
                .unwrap_or_default();
            if obj.is_empty() {
                String::new()
            } else {
                join_ns(&obj, &prop)
            }
        }
        b"applied_member_expr" => {
            let obj = node
                .field(b"object")
                .map(|o| extract_expr_path(o, src, depth + 1, exceeded))
                .unwrap_or_default();
            let prop = node
                .field(b"property")
                .map(|p| clean_ident(p, src))
                .unwrap_or_default();
            if obj.is_empty() {
                String::new()
            } else {
                join_ns(&obj, &prop)
            }
        }
        b"applied_head" => node
            .children()
            .into_iter()
            .find(|c| !matches!(c.ty(), b"type_arguments" | b"line_comment" | b"doc_comment"))
            .map(|c| extract_expr_path(c, src, depth + 1, exceeded))
            .unwrap_or_default(),
        b"applied_expr" => node
            .field(b"value")
            .map(|v| extract_expr_path(v, src, depth + 1, exceeded))
            .unwrap_or_default(),
        b"self_type" => "Self".to_owned(),
        b"self" => "self".to_owned(),
        b"attribute_argument" => node
            .children()
            .into_iter()
            .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
            .map(|c| extract_expr_path(c, src, depth + 1, exceeded))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn extract_provide_target(node: Node, src: &[u8], depth: usize, exceeded: &mut bool) -> String {
    let inner = unwrap_primary(node);
    if matches!(inner.ty(), b"call_expr" | b"generic_call_expr") {
        inner
            .field(b"function")
            .map(|f| extract_expr_path(f, src, depth + 1, exceeded))
            .unwrap_or_default()
    } else {
        extract_expr_path(inner, src, depth, exceeded)
    }
}

// Only attach signature-based hints to a statically named call. The
// resolver checks whether its head is shadowed before looking up the path.
fn direct_callee(node: Node, src: &[u8], depth: usize, exceeded: &mut bool) -> Option<String> {
    let call = unwrap_primary(node);
    if !matches!(call.ty(), b"call_expr" | b"generic_call_expr") {
        return None;
    }
    let path = extract_expr_path(call.field(b"function")?, src, depth + 1, exceeded);
    (!path.is_empty()).then_some(path)
}

fn expr_to_recv_hint(node: Node, src: &[u8], depth: usize, exceeded: &mut bool) -> RecvHint {
    if depth >= MAX_AST_DEPTH {
        *exceeded = true;
        return RecvHint::Unknown;
    }
    match node.ty() {
        b"primary" => {
            let Some(inner) = node
                .children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
            else {
                return RecvHint::Unknown;
            };
            expr_to_recv_hint(inner, src, depth + 1, exceeded)
        }
        b"path" => {
            let p = dotted_children(node, src);
            if p.is_empty() {
                RecvHint::Unknown
            } else if !p.contains('.') {
                RecvHint::Local(p)
            } else {
                let mut parts = p.split('.');
                let first = parts.next().unwrap_or("");
                let mut acc = RecvHint::Local(first.to_owned());
                let mut cur_depth = depth;
                for seg in parts {
                    cur_depth += 1;
                    if cur_depth >= MAX_AST_DEPTH {
                        *exceeded = true;
                        return RecvHint::Unknown;
                    }
                    acc = RecvHint::Field {
                        recv: Box::new(acc),
                        field: seg.to_owned(),
                    };
                }
                acc
            }
        }
        b"self" => RecvHint::SelfValue,
        b"self_type" => RecvHint::SelfType,
        b"string" | b"raw_string" | b"block_string" => {
            RecvHint::LitType(TypeExpr::Scalar("str".to_owned()))
        }
        b"bytes_string" => {
            RecvHint::LitType(TypeExpr::Array(Box::new(TypeExpr::Scalar("u8".to_owned()))))
        }
        b"boolean" => RecvHint::LitType(TypeExpr::Scalar("bool".to_owned())),
        b"number" => {
            let s = node.text_str(src);
            for suffix in [
                "u64", "u32", "u16", "u8", "i64", "i32", "i16", "i8", "f64", "f32",
            ] {
                if s.ends_with(suffix) {
                    return RecvHint::LitType(TypeExpr::Scalar(suffix.to_owned()));
                }
            }
            if s.contains('.') {
                RecvHint::LitType(TypeExpr::Scalar("f64".to_owned()))
            } else {
                RecvHint::LitType(TypeExpr::Scalar("u64".to_owned()))
            }
        }
        b"tuple_expr" => {
            let inner: Vec<_> = node
                .children()
                .into_iter()
                .filter(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
                .collect();
            if inner.len() == 1 {
                expr_to_recv_hint(inner[0], src, depth + 1, exceeded)
            } else {
                RecvHint::Unknown
            }
        }
        b"list_expr" => RecvHint::LitType(TypeExpr::Named {
            pkg: None,
            path: "std.Vec".to_owned(),
            args: Vec::new(),
        }),
        b"construct_expr" => {
            let head = construct_head_path(node, src, exceeded);
            if head.is_empty() {
                RecvHint::Unknown
            } else {
                RecvHint::Construct(head)
            }
        }
        b"member_expr" | b"applied_member_expr" => {
            let Some(obj) = node.field(b"object") else {
                return RecvHint::Unknown;
            };
            let Some(prop) = node.field(b"property") else {
                return RecvHint::Unknown;
            };
            RecvHint::Field {
                recv: Box::new(expr_to_recv_hint(obj, src, depth + 1, exceeded)),
                field: clean_ident(prop, src),
            }
        }
        b"call_expr" | b"generic_call_expr" => {
            let Some(func) = node.field(b"function") else {
                return RecvHint::Unknown;
            };
            let f_unwrapped = unwrap_primary(func);
            if matches!(f_unwrapped.ty(), b"member_expr" | b"applied_member_expr") {
                if let (Some(obj), Some(prop)) =
                    (f_unwrapped.field(b"object"), f_unwrapped.field(b"property"))
                {
                    return RecvHint::MethodCall {
                        recv: Box::new(expr_to_recv_hint(obj, src, depth + 1, exceeded)),
                        member: clean_ident(prop, src),
                    };
                }
            }
            let path = extract_expr_path(func, src, depth + 1, exceeded);
            if path.is_empty() {
                RecvHint::Unknown
            } else {
                RecvHint::Call { callee: path }
            }
        }
        b"call_block_expr" => {
            if let Some(f) = node.field(b"function") {
                expr_to_recv_hint(f, src, depth + 1, exceeded)
            } else {
                RecvHint::Unknown
            }
        }
        b"question_expr" => {
            let inner = node
                .children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"));
            inner
                .map(|c| match expr_to_recv_hint(c, src, depth + 1, exceeded) {
                    RecvHint::Call { callee } => RecvHint::PropagateCall { callee },
                    other => RecvHint::Unwrap(Box::new(other)),
                })
                .unwrap_or(RecvHint::Unknown)
        }
        b"index_expr" => {
            // A range returns a slice rather than an element. Keep unknown
            // ranges (including a nested range in the index) conservative.
            let Some(base) = node.field(b"object") else {
                return RecvHint::Unknown;
            };
            if node.field(b"index").is_none()
                || src[base.end()..node.end()].windows(2).any(|s| s == b"..")
            {
                return RecvHint::Unknown;
            }
            RecvHint::Element(Box::new(expr_to_recv_hint(base, src, depth + 1, exceeded)))
        }
        b"binary_expr" => {
            let children = node.all_children();
            if children.iter().any(|c| c.ty() == b"??") {
                node.field(b"left")
                    .map(|l| {
                        RecvHint::Unwrap(Box::new(expr_to_recv_hint(l, src, depth + 1, exceeded)))
                    })
                    .unwrap_or(RecvHint::Unknown)
            } else if let Some(op) = children.iter().find(|c| {
                matches!(
                    c.ty(),
                    b"=="
                        | b"!="
                        | b"|"
                        | b"&"
                        | b"^"
                        | b"<="
                        | b">="
                        | b"<"
                        | b">"
                        | b"+"
                        | b"-"
                        | b"*"
                        | b"/"
                        | b"%"
                        | b"<<"
                        | b">>"
                )
            }) {
                // Named calls may themselves return lanes. The resolver
                // must verify both element types and widths at the use site.
                let mut operand = |field: &[u8]| {
                    let expr = node.field(field)?;
                    if let Some(callee) = direct_callee(expr, src, depth + 1, exceeded) {
                        return Some(RecvHint::Call { callee });
                    }
                    let value = unwrap_primary(expr);
                    if value.ty() == b"number" {
                        let text = value.text_str(src);
                        let open = if let Some(hex) = text.strip_prefix("0x") {
                            hex.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_')
                        } else {
                            text.bytes().all(|b| b.is_ascii_digit() || b == b'_')
                        };
                        if open {
                            return Some(RecvHint::OpenInteger);
                        }
                    }
                    let hint = expr_to_recv_hint(expr, src, depth + 1, exceeded);
                    let explicit_scalar = matches!(&hint, RecvHint::LitType(TypeExpr::Scalar(lane))
                        if unwrap_primary(expr).ty() == b"number" && expr.text_str(src).ends_with(lane.as_str()));
                    (explicit_scalar
                        || matches!(hint, RecvHint::Local(_) | RecvHint::BinaryOp { .. })
                        || matches!(hint, RecvHint::Field { .. } | RecvHint::Element(_)))
                    .then_some(hint)
                };
                let (Some(left), Some(right)) = (operand(b"left"), operand(b"right")) else {
                    return RecvHint::Unknown;
                };
                RecvHint::BinaryOp {
                    operands: Box::new((left, right)),
                    bitwise: matches!(op.ty(), b"|" | b"&" | b"^"),
                    compare: matches!(op.ty(), b"==" | b"!=" | b"<=" | b">=" | b"<" | b">"),
                }
            } else {
                RecvHint::Unknown
            }
        }
        b"try_result_expr" => node
            .field(b"operand")
            .filter(|expr| !expr.text(src).contains(&b'?'))
            .and_then(|expr| direct_callee(expr, src, depth + 1, exceeded))
            .map(|callee| RecvHint::TryResultCall { callee })
            .unwrap_or(RecvHint::Unknown),
        b"unary_expr" => {
            let inner = node
                .children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"));
            inner
                .map(|c| expr_to_recv_hint(c, src, depth + 1, exceeded))
                .unwrap_or(RecvHint::Unknown)
        }
        b"applied_expr" => node
            .field(b"value")
            .map(|v| expr_to_recv_hint(v, src, depth + 1, exceeded))
            .unwrap_or(RecvHint::Unknown),
        b"applied_head" => node
            .children()
            .into_iter()
            .find(|c| !matches!(c.ty(), b"type_arguments" | b"line_comment" | b"doc_comment"))
            .map(|c| expr_to_recv_hint(c, src, depth + 1, exceeded))
            .unwrap_or(RecvHint::Unknown),
        _ => RecvHint::Unknown,
    }
}

fn unwrap_primary(mut n: Node) -> Node {
    loop {
        if n.ty() == b"primary" {
            if let Some(child) = n
                .children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
            {
                n = child;
                continue;
            }
        }
        break;
    }
    n
}

fn is_paren_wrapped(n: Node) -> bool {
    let inner = unwrap_primary(n);
    if inner.ty() == b"tuple_expr" {
        let items: Vec<_> = inner
            .children()
            .into_iter()
            .filter(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
            .collect();
        return items.len() == 1;
    }
    false
}

fn construct_head_path(node: Node, src: &[u8], exceeded: &mut bool) -> String {
    for c in node.children() {
        match c.ty() {
            b"path" | b"member_expr" | b"applied_member_expr" | b"applied_head" | b"self_type" => {
                return extract_expr_path(c, src, 0, exceeded);
            }
            b"implicit_variant" => {
                if let Some(id) = c
                    .all_children()
                    .into_iter()
                    .find(|ch| is_ident_node(ch.ty()))
                {
                    return format!(".{}", clean_ident(id, src));
                }
                return String::new();
            }
            b"field_initializer" | b"spread" => break,
            _ => {}
        }
    }
    String::new()
}

/// Extract declared dependencies from `package.blood` or members from `workspace.blood`.
fn parse_manifest(
    node: Node,
    src: &[u8],
    parsed: &mut Parsed,
    facts: &mut Facts,
    exceeded: &mut bool,
) {
    let kind = node
        .all_children()
        .into_iter()
        .find(|c| matches!(c.ty(), b"Package" | b"Workspace"))
        .map(|c| c.text_str(src));
    match kind {
        Some("Package") => {
            let mut pkg = PackageManifest::default();
            for field in node.children() {
                if field.ty() != b"field_initializer" {
                    continue;
                }
                let Some(name_node) = field.field(b"name") else {
                    continue;
                };
                let fname = clean_ident(name_node, src);
                let Some(val) = field.field(b"value") else {
                    continue;
                };
                match fname.as_str() {
                    "name" => {
                        let v = unwrap_primary(val);
                        if v.ty() == b"string" {
                            pkg.name = unquote_string(v, src);
                        }
                    }
                    "deps" | "test_deps" => {
                        let is_test = fname == "test_deps";
                        let v = unwrap_primary(val);
                        if v.ty() == b"list_expr" {
                            for elem in v.children() {
                                if elem.ty() == b"construct_expr" {
                                    if let Some(dep) = parse_dep_entry(elem, src, is_test, exceeded)
                                    {
                                        let section = if is_test { "test_deps" } else { "deps" };
                                        let constraint = if let Some(ref p) = dep.path_source {
                                            format!("path {p}")
                                        } else if dep.is_blood_source {
                                            ".Blood".to_owned()
                                        } else if dep.is_workspace_source {
                                            ".Workspace".to_owned()
                                        } else if dep.is_git_source {
                                            ".Git".to_owned()
                                        } else {
                                            "workspace".to_owned()
                                        };
                                        let sig = format!("{section}: {} {constraint}", dep.name);
                                        let mut e = blood_entity_with_sig(
                                            elem,
                                            src,
                                            "dependency",
                                            dep.name.clone(),
                                            &dep.name,
                                            sig,
                                        );
                                        e.start_line = dep.line;
                                        e.end_line = dep.line;
                                        parsed.entities.push(e);
                                        pkg.deps.push(dep);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            facts.package_manifest = Some(pkg);
        }
        Some("Workspace") => {
            let mut ws = WorkspaceManifest::default();
            for field in node.children() {
                if field.ty() != b"field_initializer" {
                    continue;
                }
                let Some(name_node) = field.field(b"name") else {
                    continue;
                };
                if clean_ident(name_node, src) == "members" {
                    if let Some(val) = field.field(b"value") {
                        let v = unwrap_primary(val);
                        if v.ty() == b"list_expr" {
                            for elem in v.children() {
                                let u = unwrap_primary(elem);
                                if u.ty() == b"string" {
                                    ws.members.push(unquote_string(u, src));
                                }
                            }
                        }
                    }
                }
            }
            facts.workspace_manifest = Some(ws);
        }
        _ => {}
    }
}

fn parse_dep_entry(node: Node, src: &[u8], is_test: bool, exceeded: &mut bool) -> Option<DepEntry> {
    let mut dep = DepEntry {
        is_test,
        line: node.start_line(),
        ..Default::default()
    };
    for fi in node.children() {
        if fi.ty() != b"field_initializer" {
            continue;
        }
        let Some(name_node) = fi.field(b"name") else {
            continue;
        };
        let fname = clean_ident(name_node, src);
        let Some(val) = fi.field(b"value") else {
            continue;
        };
        match fname.as_str() {
            "name" => {
                let v = unwrap_primary(val);
                if v.ty() == b"string" {
                    dep.name = unquote_string(v, src);
                }
            }
            "source" => {
                let v = unwrap_primary(val);
                match v.ty() {
                    b"implicit_variant" => {
                        let vname = v
                            .all_children()
                            .into_iter()
                            .find(|c| is_ident_node(c.ty()))
                            .map(|c| clean_ident(c, src))
                            .unwrap_or_default();
                        match vname.as_str() {
                            "Blood" => dep.is_blood_source = true,
                            "Workspace" => dep.is_workspace_source = true,
                            "Git" => dep.is_git_source = true,
                            _ => {}
                        }
                    }
                    b"construct_expr" => {
                        let head = construct_head_path(v, src, exceeded);
                        match head.as_str() {
                            ".Path" => {
                                for sub in v.children() {
                                    if sub.ty() == b"field_initializer" {
                                        if let (Some(sn), Some(sv)) =
                                            (sub.field(b"name"), sub.field(b"value"))
                                        {
                                            if clean_ident(sn, src) == "path" {
                                                let su = unwrap_primary(sv);
                                                if su.ty() == b"string" {
                                                    dep.path_source = Some(unquote_string(su, src));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            ".Git" => dep.is_git_source = true,
                            ".Blood" => dep.is_blood_source = true,
                            ".Workspace" => dep.is_workspace_source = true,
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    (!dep.name.is_empty()).then_some(dep)
}

struct BodyCtx<'a> {
    src: &'a [u8],
    owner_offset: usize,
    scope_idx: u32,
    local_head: Option<u32>,
    ret_type: Option<TypeExpr>,
    fails_types: &'a [String],
    local_nodes: &'a mut Vec<LocalNode>,
    sites: &'a mut Vec<Site>,
    depth_exceeded: &'a mut bool,
    /// Active `try` body call capture stacks (innermost last).
    catch_captures: Vec<Vec<(CallTarget, Option<u32>)>>,
}

impl<'a> BodyCtx<'a> {
    fn emit(&mut self, kind: SiteKind) {
        self.sites.push(Site {
            owner_offset: self.owner_offset,
            scope_idx: self.scope_idx,
            local_head: self.local_head,
            kind,
        });
    }

    fn push_local(&mut self, binding: LocalBinding) {
        if let Some(next) = push_local_node(self.local_nodes, self.local_head, binding) {
            self.local_head = Some(next);
        }
    }

    // The template describes generated syntax. Only splice expressions
    // execute in the generator, using its lexical scope rather than any
    // bindings written in the template.
    fn walk_quote_splices(&mut self, node: Node, depth: usize) {
        if depth >= MAX_AST_DEPTH {
            *self.depth_exceeded = true;
            return;
        }
        for child in node.children() {
            if child.ty() == b"dollar_hole" {
                self.walk(child, None, depth + 1);
            } else {
                self.walk_quote_splices(child, depth + 1);
            }
        }
    }

    fn walk(&mut self, node: Node, expected: Option<&ExpectedType>, depth: usize) {
        self.walk_inner(node, expected, depth, None);
    }

    fn walk_inner(
        &mut self,
        node: Node,
        expected: Option<&ExpectedType>,
        depth: usize,
        block_call: Option<Node>,
    ) {
        if depth >= MAX_AST_DEPTH {
            *self.depth_exceeded = true;
            return;
        }
        let next = depth + 1;
        match node.ty() {
            b"line_comment" | b"doc_comment" | b"shebang" | b"number" | b"char"
            | b"bytes_string" | b"c_string" | b"raw_string" | b"block_string" | b"boolean"
            | b"unit" => {}
            b"string" => {
                for c in node.children() {
                    if c.ty() == b"interpolation_expression" {
                        for inner in c.children() {
                            self.walk(inner, None, next);
                        }
                    }
                }
            }
            b"block" => {
                let mark = self.local_head;
                let mut block_ret = None;
                let mut prev_ret = None;
                let has_block_ret = if let Some(r) = node.field(b"return") {
                    let rt = parse_type_expr(r, self.src, next, self.depth_exceeded);
                    self.emit(SiteKind::TypeUse {
                        ty: rt.clone(),
                        evidence_kind: "annotation",
                        line: r.start_line(),
                    });
                    prev_ret = Some(std::mem::replace(&mut self.ret_type, Some(rt.clone())));
                    block_ret = Some(ExpectedType::Type(rt));
                    true
                } else {
                    false
                };
                for c in node.children() {
                    if c.ty() == b"block_params" {
                        self.bind_block_params(c, next, block_call);
                    } else if c.ty() == b"statement" {
                        self.walk_statement(c, block_ret.as_ref().or(expected), next);
                    }
                }
                if has_block_ret {
                    self.ret_type = prev_ret.flatten();
                }
                self.local_head = mark;
            }
            b"quote_expr" => self.walk_quote_splices(node, depth),
            b"statement" => self.walk_statement(node, expected, next),
            b"let_statement" => self.walk_let_statement(node, expected, next),
            b"defer_statement" => {
                for c in node.children() {
                    self.walk(c, None, next);
                }
            }
            b"provide_expr" => {
                for c in node.children() {
                    if c.ty() == b"block" {
                        self.walk(c, expected, next);
                    } else {
                        self.record_provide_item(c, next);
                    }
                }
            }
            b"call_block_expr" => {
                let func = node.field(b"function");
                let body = node.field(b"body");
                if let Some(f) = func {
                    match f.ty() {
                        b"call_expr" | b"generic_call_expr" => {
                            self.walk(f, expected, next);
                        }
                        _ => {
                            if let Some(ct) = self.extract_call_target(f, next) {
                                if let Some(top) = self.catch_captures.last_mut() {
                                    if top.len() < 32 {
                                        top.push((ct, self.local_head));
                                    }
                                }
                            }
                            self.walk_call_callee(f, expected, node.start_line(), next);
                        }
                    }
                }
                if let Some(b) = body {
                    self.walk_inner(b, None, next, func);
                }
            }
            b"call_expr" | b"generic_call_expr" => self.walk_call_expr(node, expected, next),
            b"construct_expr" => self.walk_construct_expr(node, expected, next),
            b"primary" => {
                if let Some(inner) = node
                    .children()
                    .into_iter()
                    .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
                {
                    self.walk(inner, expected, next);
                }
            }
            b"implicit_variant" => {
                if let Some(id) = node
                    .all_children()
                    .into_iter()
                    .find(|c| is_ident_node(c.ty()))
                {
                    self.emit(SiteKind::VariantUse {
                        owner: None,
                        variant: clean_ident(id, self.src),
                        expected: expected.cloned(),
                        scrutinee: None,
                        in_pattern: false,
                        line: node.start_line(),
                    });
                }
            }
            b"path" => {
                let p = dotted_children(node, self.src);
                if let Some((owner, member)) = split_last_dot(&p) {
                    if nominal_spelling(owner, member) && is_upper_start(member) {
                        self.emit(SiteKind::VariantUse {
                            owner: Some(owner.to_owned()),
                            variant: member.to_owned(),
                            expected: expected.cloned(),
                            scrutinee: None,
                            in_pattern: false,
                            line: node.start_line(),
                        });
                    }
                }
            }
            b"member_expr" | b"applied_member_expr" => {
                let full = extract_expr_path(node, self.src, next, self.depth_exceeded);
                if let Some((owner, member)) = split_last_dot(&full) {
                    if nominal_spelling(owner, member) && is_upper_start(member) {
                        self.emit(SiteKind::VariantUse {
                            owner: Some(owner.to_owned()),
                            variant: member.to_owned(),
                            expected: expected.cloned(),
                            scrutinee: None,
                            in_pattern: false,
                            line: node.start_line(),
                        });
                    }
                }
                if let Some(obj) = node.field(b"object") {
                    self.walk(obj, None, next);
                }
                if node.ty() == b"applied_member_expr" {
                    for c in node.children() {
                        if c.ty() == b"type_arguments" {
                            self.walk_type_args(c, next);
                        }
                    }
                }
            }
            b"applied_expr" => {
                if let Some(v) = node.field(b"value") {
                    self.walk(v, expected, next);
                }
                for c in node.children() {
                    if c.ty() == b"type_arguments" {
                        self.walk_type_args(c, next);
                    }
                }
            }
            b"match_expr" => {
                let scrut_hint = node
                    .field(b"value")
                    .map(|v| expr_to_recv_hint(v, self.src, next, self.depth_exceeded));
                if let Some(v) = node.field(b"value") {
                    self.walk(v, None, next);
                }
                for c in node.children() {
                    if c.ty() == b"match_arm" {
                        let mark = self.local_head;
                        if let Some(pat) = c.field(b"pattern") {
                            self.walk_pattern_with_scrut(pat, scrut_hint.as_ref(), next);
                            self.bind_pattern(pat, None, scrut_hint.as_ref(), next);
                        }
                        if let Some(g) = c.field(b"guard") {
                            self.walk(g, None, next);
                        }
                        if let Some(val) = c.field(b"value") {
                            self.walk(val, expected, next);
                        }
                        self.local_head = mark;
                    }
                }
            }
            b"try_expr" => {
                self.catch_captures.push(Vec::new());
                if let Some(b) = node.field(b"body") {
                    self.walk(b, expected, next);
                }
                let catch_callees = self.catch_captures.pop().unwrap_or_default();
                let catch_exp =
                    (!catch_callees.is_empty()).then_some(ExpectedType::CatchBody(catch_callees));
                for c in node.children() {
                    if c.ty() == b"catch_arm" {
                        let mark = self.local_head;
                        if let Some(pat) = c.field(b"pattern") {
                            self.walk_pattern(pat, catch_exp.as_ref(), None, next);
                            self.bind_pattern(pat, None, None, next);
                        }
                        if let Some(g) = c.field(b"guard") {
                            self.walk(g, None, next);
                        }
                        if let Some(val) = c.field(b"value") {
                            self.walk(val, expected, next);
                        }
                        self.local_head = mark;
                    }
                }
            }
            b"fail_expr" => {
                let err_exp = if self.fails_types.len() == 1 {
                    Some(ExpectedType::Type(TypeExpr::Named {
                        pkg: None,
                        path: self.fails_types[0].clone(),
                        args: Vec::new(),
                    }))
                } else if !self.fails_types.is_empty() {
                    Some(ExpectedType::FailsClause)
                } else {
                    None
                };
                for c in node.children() {
                    self.walk(c, err_exp.as_ref(), next);
                }
            }
            b"return_expr" => {
                let rt = self.ret_type.clone().map(ExpectedType::Type);
                for c in node.children() {
                    self.walk(c, rt.as_ref(), next);
                }
            }
            b"if_expr" => {
                let mut stack = vec![node];
                while let Some(cur) = stack.pop() {
                    if let Some(cond) = cur.field(b"condition") {
                        self.walk(cond, None, next);
                    }
                    if let Some(then_b) = cur.field(b"then") {
                        let mark = self.local_head;
                        if let Some(cond) = cur.field(b"condition") {
                            self.bind_is_cond(cond, next);
                        }
                        self.walk(then_b, expected, next);
                        self.local_head = mark;
                    }
                    let mut pushed_else_if = false;
                    if let Some(else_b) = cur.field(b"else") {
                        if else_b.ty() == b"if_expr" {
                            stack.push(else_b);
                            pushed_else_if = true;
                        } else {
                            self.walk(else_b, expected, next);
                        }
                    }
                    if !pushed_else_if {
                        let mut children: Vec<_> = cur
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"if_expr")
                            .collect();
                        children.reverse();
                        stack.extend(children);
                    }
                }
            }
            b"binary_expr" => {
                let is_is = node.all_children().into_iter().any(|c| c.ty() == b"is");
                let is_eq = node
                    .all_children()
                    .into_iter()
                    .any(|c| matches!(c.ty(), b"==" | b"!="));
                let is_and = node.all_children().into_iter().any(|c| c.ty() == b"&&");
                if is_is {
                    let scrut_hint = node
                        .field(b"left")
                        .map(|l| expr_to_recv_hint(l, self.src, next, self.depth_exceeded));
                    if let Some(l) = node.field(b"left") {
                        self.walk(l, None, next);
                    }
                    if let Some(r) = node.field(b"right") {
                        self.walk_pattern_with_scrut(r, scrut_hint.as_ref(), next);
                    }
                } else if is_eq {
                    let l_hint = node
                        .field(b"left")
                        .map(|l| expr_to_recv_hint(l, self.src, next, self.depth_exceeded));
                    let r_hint = node
                        .field(b"right")
                        .map(|r| expr_to_recv_hint(r, self.src, next, self.depth_exceeded));
                    if let Some(l) = node.field(b"left") {
                        if node_is_implicit_variant(l) {
                            self.walk_pattern_with_scrut(l, r_hint.as_ref(), next);
                        } else {
                            self.walk(l, None, next);
                        }
                    }
                    if let Some(r) = node.field(b"right") {
                        if node_is_implicit_variant(r) {
                            self.walk_pattern_with_scrut(r, l_hint.as_ref(), next);
                        } else {
                            self.walk(r, None, next);
                        }
                    }
                } else if is_and {
                    self.walk_and_chain(node, next);
                } else {
                    let mut stack = node.children();
                    stack.reverse();
                    while let Some(cur) = stack.pop() {
                        if cur.ty() == b"binary_expr"
                            && !cur
                                .all_children()
                                .into_iter()
                                .any(|c| matches!(c.ty(), b"is" | b"==" | b"!=" | b"&&"))
                        {
                            let mut children = cur.children();
                            children.reverse();
                            stack.extend(children);
                        } else {
                            self.walk(cur, None, next);
                        }
                    }
                }
            }
            b"while_expr" => {
                if let Some(cond) = node.field(b"condition") {
                    self.walk(cond, None, next);
                }
                if let Some(body) = node.field(b"body") {
                    let mark = self.local_head;
                    if let Some(cond) = node.field(b"condition") {
                        self.bind_is_cond(cond, next);
                    }
                    self.walk(body, None, next);
                    self.local_head = mark;
                }
            }
            b"for_expr" => {
                let ann = node
                    .field(b"type")
                    .map(|t| parse_type_expr(t, self.src, next, self.depth_exceeded));
                if let Some(iter) = node.field(b"iterable") {
                    self.walk(iter, None, next);
                }
                if let Some(body) = node.field(b"body") {
                    let mark = self.local_head;
                    if let Some(pat) = node.field(b"pattern") {
                        let init = node
                            .field(b"iterable")
                            .filter(|_| ann.is_none() && unwrap_primary(pat).ty() == b"path")
                            .map(|iter| {
                                RecvHint::Element(Box::new(expr_to_recv_hint(
                                    iter,
                                    self.src,
                                    next,
                                    self.depth_exceeded,
                                )))
                            });
                        self.bind_pattern(pat, ann.as_ref(), init.as_ref(), next);
                    }
                    self.walk(body, None, next);
                    self.local_head = mark;
                }
                if let Some(el) = node.field(b"else") {
                    self.walk(el, None, next);
                }
            }
            b"loop_expr" => {
                let mark = self.local_head;
                for c in node.children() {
                    if c.ty() == b"loop_state" {
                        let ann = c
                            .field(b"type")
                            .map(|t| parse_type_expr(t, self.src, next, self.depth_exceeded));
                        let ann_exp = ann.clone().map(ExpectedType::Type);
                        if let Some(t) = ann.as_ref() {
                            self.emit(SiteKind::TypeUse {
                                ty: t.clone(),
                                evidence_kind: "annotation",
                                line: c.start_line(),
                            });
                        }
                        let init = c
                            .field(b"value")
                            .map(|v| expr_to_recv_hint(v, self.src, next, self.depth_exceeded));
                        if let Some(v) = c.field(b"value") {
                            self.walk(v, ann_exp.as_ref(), next);
                        }
                        if let Some(n) = c.field(b"name") {
                            self.push_local(LocalBinding {
                                name: clean_ident(n, self.src),
                                ty: ann,
                                init,
                                from_scrutinee: None,
                                from_field: None,
                            });
                        }
                    } else if c.ty() == b"block" {
                        self.walk(c, None, next);
                    }
                }
                self.local_head = mark;
            }
            b"closure" => self.walk_closure(node, expected, next),
            b"cast_expr" => {
                for c in node.children() {
                    if matches!(
                        c.ty(),
                        b"type_path"
                            | b"scalar_type"
                            | b"view_type"
                            | b"dyn_type"
                            | b"slice_type"
                            | b"array_type"
                            | b"tuple_type"
                    ) {
                        let ty = parse_type_expr(c, self.src, next, self.depth_exceeded);
                        self.emit(SiteKind::TypeUse {
                            ty,
                            evidence_kind: "cast",
                            line: c.start_line(),
                        });
                    } else {
                        self.walk(c, None, next);
                    }
                }
            }
            _ => {
                for c in node.children() {
                    self.walk(c, None, next);
                }
            }
        }
    }

    // A final predicate may own the following function body in the CST.
    // Descend only the overlapping right spine and visit each complete
    // predicate expression once, under the function parameter scope.
    fn walk_requires(&mut self, clause: Node, body_start: usize, depth: usize) {
        if depth >= MAX_AST_DEPTH {
            *self.depth_exceeded = true;
            return;
        }
        if clause.end() <= body_start {
            self.walk(clause, None, depth);
        } else if clause.start() < body_start {
            for child in clause.children() {
                self.walk_requires(child, body_start, depth + 1);
            }
        }
    }

    fn walk_closure(&mut self, node: Node, expected: Option<&ExpectedType>, next: usize) {
        let mark = self.local_head;
        let prev_ret = self.ret_type.clone();
        for c in node.children() {
            if c.ty() == b"closure_parameter" {
                let ty = c
                    .field(b"type")
                    .map(|t| parse_type_expr(t, self.src, next, self.depth_exceeded));
                if let Some(ref t) = ty {
                    self.emit(SiteKind::TypeUse {
                        ty: t.clone(),
                        evidence_kind: "annotation",
                        line: c.start_line(),
                    });
                }
                if let Some(n) = c.field(b"name") {
                    self.push_local(LocalBinding {
                        name: clean_ident(n, self.src),
                        ty,
                        init: None,
                        from_scrutinee: None,
                        from_field: None,
                    });
                }
            }
        }
        let closure_rt = if let Some(r) = node.field(b"return") {
            let rt = parse_type_expr(r, self.src, next, self.depth_exceeded);
            self.emit(SiteKind::TypeUse {
                ty: rt.clone(),
                evidence_kind: "annotation",
                line: r.start_line(),
            });
            Some(rt)
        } else if let Some(ExpectedType::Type(TypeExpr::Fn { ret: Some(r), .. })) = expected {
            Some((**r).clone())
        } else {
            None
        };
        self.ret_type = closure_rt.clone();
        let saved_captures = std::mem::take(&mut self.catch_captures);
        let closure_exp = closure_rt.map(ExpectedType::Type);
        if let Some(b) = node.field(b"body") {
            self.walk(b, closure_exp.as_ref(), next);
        }
        self.catch_captures = saved_captures;
        self.ret_type = prev_ret;
        self.local_head = mark;
    }

    fn walk_let_statement(&mut self, node: Node, expected: Option<&ExpectedType>, next: usize) {
        let ann = node
            .field(b"type")
            .map(|t| parse_type_expr(t, self.src, next, self.depth_exceeded));
        let ann_exp = ann.clone().map(ExpectedType::Type);
        if let Some(ref t) = ann {
            self.emit(SiteKind::TypeUse {
                ty: t.clone(),
                evidence_kind: "annotation",
                line: node
                    .field(b"type")
                    .map_or(node.start_line(), |n| n.start_line()),
            });
        }
        let val_hint = node
            .field(b"value")
            .map(|v| expr_to_recv_hint(v, self.src, next, self.depth_exceeded));
        if let Some(v) = node.field(b"value") {
            self.walk(v, ann_exp.as_ref(), next);
        }
        if let Some(pat) = node.field(b"pattern") {
            self.walk_pattern(pat, ann_exp.as_ref(), val_hint.as_ref(), next);
        }
        if let Some(ow) = node.field(b"otherwise") {
            let mark = self.local_head;
            self.walk(ow, expected, next);
            self.local_head = mark;
        }
        if let Some(pat) = node.field(b"pattern") {
            self.bind_pattern(pat, ann.as_ref(), val_hint.as_ref(), next);
        }
    }

    fn walk_call_expr(&mut self, node: Node, expected: Option<&ExpectedType>, next: usize) {
        let args: Vec<_> = node
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"argument")
            .collect();
        let mut call_target = None;
        if let Some(f) = node.field(b"function") {
            call_target = self.extract_call_target(f, next);
            if let Some(ref ct) = call_target {
                if let Some(top) = self.catch_captures.last_mut() {
                    if top.len() < 32 {
                        top.push((ct.clone(), self.local_head));
                    }
                }
            }
            self.walk_call_callee(f, expected, node.start_line(), next);
        }
        if node.ty() == b"generic_call_expr" {
            for c in node.children() {
                if c.ty() == b"type_arguments" {
                    self.walk_type_args(c, next);
                }
            }
        }
        for (arg_index, arg) in args.into_iter().enumerate() {
            if let Some(v) = arg.field(b"value") {
                let arg_name = arg.field(b"name").map(|n| clean_ident(n, self.src));
                let arg_exp = call_target.as_ref().map(|callee| ExpectedType::CallArg {
                    callee: callee.clone(),
                    arg_index,
                    arg_name,
                });
                self.walk(v, arg_exp.as_ref(), next);
            }
        }
    }

    fn walk_construct_expr(&mut self, node: Node, expected: Option<&ExpectedType>, next: usize) {
        let head = construct_head_path(node, self.src, self.depth_exceeded);
        let implicit_variant = head.starts_with('.');
        self.emit(SiteKind::Construct {
            head: head.clone(),
            implicit_variant,
            expected: expected.cloned(),
            line: node.start_line(),
        });
        if implicit_variant && head.len() > 1 {
            self.emit(SiteKind::VariantUse {
                owner: None,
                variant: head[1..].to_owned(),
                expected: expected.cloned(),
                scrutinee: None,
                in_pattern: false,
                line: node.start_line(),
            });
        } else if let Some((owner, var)) = split_last_dot(&head) {
            if is_upper_start(var) && nominal_spelling(owner, var) {
                self.emit(SiteKind::VariantUse {
                    owner: Some(owner.to_owned()),
                    variant: var.to_owned(),
                    expected: expected.cloned(),
                    scrutinee: None,
                    in_pattern: false,
                    line: node.start_line(),
                });
            }
        }
        for c in node.children() {
            if c.ty() == b"field_initializer" {
                if let Some(v) = c.field(b"value") {
                    let field_exp = if !implicit_variant {
                        c.field(b"name").and_then(|n| {
                            if !head.is_empty() || expected.is_some() {
                                let parent_expected = if head.is_empty() {
                                    expected.cloned().map(Box::new)
                                } else {
                                    None
                                };
                                Some(ExpectedType::FieldInit {
                                    head: head.clone(),
                                    parent_expected,
                                    field: clean_ident(n, self.src),
                                })
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    self.walk(v, field_exp.as_ref(), next);
                }
            } else if c.ty() == b"spread" {
                for sc in c.children() {
                    self.walk(sc, None, next);
                }
            } else if matches!(c.ty(), b"applied_member_expr" | b"applied_head") {
                for ch in c.children() {
                    if ch.ty() == b"type_arguments" {
                        self.walk_type_args(ch, next);
                    }
                }
            }
        }
    }

    fn walk_statement(&mut self, stmt: Node, expected: Option<&ExpectedType>, depth: usize) {
        if depth >= MAX_AST_DEPTH {
            *self.depth_exceeded = true;
            return;
        }
        for c in stmt.children() {
            self.walk(c, expected, depth);
        }
    }

    fn walk_type_args(&mut self, ta: Node, depth: usize) {
        for c in ta.children() {
            if !matches!(c.ty(), b"number" | b"line_comment" | b"doc_comment") {
                let ty = parse_type_expr(c, self.src, depth, self.depth_exceeded);
                self.emit(SiteKind::TypeUse {
                    ty,
                    evidence_kind: "type_arg",
                    line: c.start_line(),
                });
            }
        }
    }

    fn extract_call_target(&mut self, f: Node, depth: usize) -> Option<CallTarget> {
        if depth >= MAX_AST_DEPTH || is_paren_wrapped(f) {
            return None;
        }
        let inner = unwrap_primary(f);
        match inner.ty() {
            b"path" => {
                let p = dotted_children(inner, self.src);
                (!p.is_empty()).then_some(CallTarget::Direct(p))
            }
            b"member_expr" | b"applied_member_expr" => {
                let obj = inner.field(b"object")?;
                let prop = inner.field(b"property")?;
                let member = clean_ident(prop, self.src);
                let dotted_obj = extract_expr_path(obj, self.src, depth + 1, self.depth_exceeded);
                let dotted_path = (!dotted_obj.is_empty()).then(|| join_ns(&dotted_obj, &member));
                let recv = expr_to_recv_hint(obj, self.src, depth + 1, self.depth_exceeded);
                Some(CallTarget::Method {
                    recv,
                    member,
                    dotted_path,
                })
            }
            b"applied_head" => {
                let target = inner.children().into_iter().find(|c| {
                    !matches!(c.ty(), b"type_arguments" | b"line_comment" | b"doc_comment")
                })?;
                self.extract_call_target(target, depth + 1)
            }
            _ => None,
        }
    }

    fn walk_call_callee(
        &mut self,
        f: Node,
        expected: Option<&ExpectedType>,
        line: usize,
        depth: usize,
    ) {
        if depth >= MAX_AST_DEPTH {
            *self.depth_exceeded = true;
            return;
        }
        let paren_callee = is_paren_wrapped(f);
        let inner = unwrap_primary(f);
        if paren_callee {
            self.walk(inner, None, depth + 1);
            return;
        }
        match inner.ty() {
            b"path" => {
                let p = dotted_children(inner, self.src);
                if !p.is_empty() {
                    self.emit(SiteKind::Call {
                        path: p,
                        line,
                        expected_type: expected.cloned(),
                        receiverless: false,
                        paren_callee: false,
                    });
                }
            }
            b"implicit_variant" => {
                if let Some(id) = inner
                    .all_children()
                    .into_iter()
                    .find(|c| is_ident_node(c.ty()))
                {
                    let name = clean_ident(id, self.src);
                    if is_upper_start(&name) {
                        self.emit(SiteKind::VariantUse {
                            owner: None,
                            variant: name,
                            expected: expected.cloned(),
                            scrutinee: None,
                            in_pattern: false,
                            line,
                        });
                    } else {
                        self.emit(SiteKind::Call {
                            path: name,
                            line,
                            expected_type: expected.cloned(),
                            receiverless: true,
                            paren_callee: false,
                        });
                    }
                }
            }
            b"member_expr" | b"applied_member_expr" => {
                let obj = inner.field(b"object");
                let prop = inner.field(b"property");
                if let (Some(obj), Some(prop)) = (obj, prop) {
                    self.walk(obj, None, depth + 1);
                    if inner.ty() == b"applied_member_expr" {
                        for c in inner.children() {
                            if c.ty() == b"type_arguments" {
                                self.walk_type_args(c, depth + 1);
                            }
                        }
                    }
                    let member = clean_ident(prop, self.src);
                    let dotted_obj =
                        extract_expr_path(obj, self.src, depth + 1, self.depth_exceeded);
                    let dotted_path = if !dotted_obj.is_empty() {
                        Some(join_ns(&dotted_obj, &member))
                    } else {
                        None
                    };
                    let recv = expr_to_recv_hint(obj, self.src, depth + 1, self.depth_exceeded);
                    self.emit(SiteKind::MethodCall {
                        recv,
                        member,
                        dotted_path,
                        line,
                    });
                }
            }
            b"applied_head" => {
                let target = inner.children().into_iter().find(|c| {
                    !matches!(c.ty(), b"type_arguments" | b"line_comment" | b"doc_comment")
                });
                for c in inner.children() {
                    if c.ty() == b"type_arguments" {
                        self.walk_type_args(c, depth + 1);
                    }
                }
                if let Some(t) = target {
                    self.walk_call_callee(t, expected, line, depth + 1);
                }
            }
            _ => {
                self.walk(inner, None, depth + 1);
            }
        }
    }

    fn record_provide_item(&mut self, node: Node, depth: usize) {
        if depth >= MAX_AST_DEPTH {
            *self.depth_exceeded = true;
            return;
        }
        match node.ty() {
            b"assignment_expr" => {
                let service = node
                    .field(b"left")
                    .map(|l| extract_expr_path(l, self.src, depth + 1, self.depth_exceeded))
                    .filter(|s| !s.is_empty());
                if let Some(r) = node.field(b"right") {
                    let provider =
                        extract_provide_target(r, self.src, depth + 1, self.depth_exceeded);
                    let is_call = matches!(
                        unwrap_primary(r).ty(),
                        b"call_expr" | b"generic_call_expr" | b"call_block_expr"
                    );
                    if !provider.is_empty() {
                        self.emit(SiteKind::Provide {
                            service,
                            provider,
                            is_call,
                            line: node.start_line(),
                        });
                    }
                    self.walk(r, None, depth + 1);
                }
            }
            _ => {
                let provider =
                    extract_provide_target(node, self.src, depth + 1, self.depth_exceeded);
                let is_call = matches!(
                    unwrap_primary(node).ty(),
                    b"call_expr" | b"generic_call_expr" | b"call_block_expr"
                );
                if !provider.is_empty() {
                    self.emit(SiteKind::Provide {
                        service: None,
                        provider,
                        is_call,
                        line: node.start_line(),
                    });
                }
                self.walk(node, None, depth + 1);
            }
        }
    }

    fn walk_pattern(
        &mut self,
        node: Node,
        expected: Option<&ExpectedType>,
        scrutinee: Option<&RecvHint>,
        depth: usize,
    ) {
        if depth >= MAX_AST_DEPTH {
            *self.depth_exceeded = true;
            return;
        }
        let inner = unwrap_primary(node);
        match inner.ty() {
            b"implicit_variant" => {
                if let Some(id) = inner
                    .all_children()
                    .into_iter()
                    .find(|c| is_ident_node(c.ty()))
                {
                    self.emit(SiteKind::VariantUse {
                        owner: None,
                        variant: clean_ident(id, self.src),
                        expected: expected.cloned(),
                        scrutinee: scrutinee.cloned(),
                        in_pattern: true,
                        line: inner.start_line(),
                    });
                }
            }
            b"call_expr" | b"generic_call_expr" => {
                if let Some(f) = inner.field(b"function") {
                    let fu = unwrap_primary(f);
                    if fu.ty() == b"implicit_variant" {
                        self.walk_pattern(fu, expected, scrutinee, depth + 1);
                    } else if matches!(fu.ty(), b"path" | b"member_expr") {
                        let p = extract_expr_path(fu, self.src, depth + 1, self.depth_exceeded);
                        if let Some((owner, var)) = split_last_dot(&p) {
                            if is_upper_start(var) && nominal_spelling(owner, var) {
                                self.emit(SiteKind::VariantUse {
                                    owner: Some(owner.to_owned()),
                                    variant: var.to_owned(),
                                    expected: expected.cloned(),
                                    scrutinee: scrutinee.cloned(),
                                    in_pattern: true,
                                    line: fu.start_line(),
                                });
                            }
                        }
                    }
                }
                for a in inner.children() {
                    if a.ty() == b"argument" {
                        if let Some(v) = a.field(b"value") {
                            self.walk_pattern(v, None, None, depth + 1);
                        }
                    }
                }
            }
            b"construct_expr" => {
                let head = construct_head_path(inner, self.src, self.depth_exceeded);
                if head.starts_with('.') && head.len() > 1 {
                    self.emit(SiteKind::VariantUse {
                        owner: None,
                        variant: head[1..].to_owned(),
                        expected: expected.cloned(),
                        scrutinee: scrutinee.cloned(),
                        in_pattern: true,
                        line: inner.start_line(),
                    });
                } else if let Some((owner, var)) = split_last_dot(&head) {
                    if is_upper_start(var) && nominal_spelling(owner, var) {
                        self.emit(SiteKind::VariantUse {
                            owner: Some(owner.to_owned()),
                            variant: var.to_owned(),
                            expected: expected.cloned(),
                            scrutinee: scrutinee.cloned(),
                            in_pattern: true,
                            line: inner.start_line(),
                        });
                    }
                }
                for fi in inner.children() {
                    if fi.ty() == b"field_initializer" {
                        if let Some(v) = fi.field(b"value") {
                            self.walk_pattern(v, None, None, depth + 1);
                        }
                    }
                }
            }
            b"path" | b"member_expr" => {
                let p = extract_expr_path(inner, self.src, depth + 1, self.depth_exceeded);
                if let Some((owner, var)) = split_last_dot(&p) {
                    if is_upper_start(var) && nominal_spelling(owner, var) {
                        self.emit(SiteKind::VariantUse {
                            owner: Some(owner.to_owned()),
                            variant: var.to_owned(),
                            expected: expected.cloned(),
                            scrutinee: scrutinee.cloned(),
                            in_pattern: true,
                            line: inner.start_line(),
                        });
                    }
                }
            }
            b"binary_expr" => {
                let mut stack = vec![inner];
                while let Some(cur) = stack.pop() {
                    let cur = unwrap_primary(cur);
                    if cur.ty() == b"binary_expr" {
                        let mut children = cur.children();
                        children.reverse();
                        stack.extend(children);
                    } else {
                        self.walk_pattern(cur, expected, scrutinee, depth + 1);
                    }
                }
            }
            b"tuple_expr" => {
                for c in inner.children() {
                    self.walk_pattern(c, expected, scrutinee, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn walk_pattern_with_scrut(&mut self, node: Node, scrut: Option<&RecvHint>, depth: usize) {
        self.walk_pattern(node, None, scrut, depth);
    }

    fn walk_and_chain(&mut self, node: Node, next: usize) {
        let mut terms = Vec::new();
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            let inner = unwrap_primary(cur);
            if inner.ty() == b"binary_expr"
                && inner.all_children().into_iter().any(|c| c.ty() == b"&&")
            {
                if let Some(r) = inner.field(b"right") {
                    stack.push(r);
                }
                if let Some(l) = inner.field(b"left") {
                    stack.push(l);
                }
            } else {
                terms.push(cur);
            }
        }
        let mark = self.local_head;
        for term in terms {
            self.walk(term, None, next);
            self.bind_is_cond(term, next);
        }
        self.local_head = mark;
    }

    fn bind_is_cond(&mut self, cond: Node, depth: usize) {
        let mut stack = vec![cond];
        while let Some(cur) = stack.pop() {
            let inner = unwrap_primary(cur);
            if inner.ty() != b"binary_expr" {
                continue;
            }
            let is_is = inner.all_children().into_iter().any(|c| c.ty() == b"is");
            let is_and = inner.all_children().into_iter().any(|c| c.ty() == b"&&");
            if is_is {
                let scrut = inner
                    .field(b"left")
                    .map(|l| expr_to_recv_hint(l, self.src, depth + 1, self.depth_exceeded));
                if let Some(r) = inner.field(b"right") {
                    self.bind_pattern(r, None, scrut.as_ref(), depth + 1);
                }
            } else if is_and {
                if let Some(r) = inner.field(b"right") {
                    stack.push(r);
                }
                if let Some(l) = inner.field(b"left") {
                    stack.push(l);
                }
            }
        }
    }

    fn bind_pattern(
        &mut self,
        node: Node,
        ty: Option<&TypeExpr>,
        init: Option<&RecvHint>,
        depth: usize,
    ) {
        if depth >= MAX_AST_DEPTH {
            *self.depth_exceeded = true;
            return;
        }
        let inner = unwrap_primary(node);
        match inner.ty() {
            b"path" => {
                let p = dotted_children(inner, self.src);
                if !p.is_empty() && !p.contains('.') && p != "_" {
                    self.push_local(LocalBinding {
                        name: p,
                        ty: ty.cloned(),
                        init: init.cloned(),
                        from_scrutinee: None,
                        from_field: None,
                    });
                }
            }
            b"unary_expr" => {
                if let Some(c) = inner
                    .children()
                    .into_iter()
                    .find(|c| !matches!(c.ty(), b"line_comment" | b"doc_comment"))
                {
                    self.bind_pattern(c, ty, init, depth + 1);
                }
            }
            b"tuple_expr" => {
                for c in inner.children() {
                    self.bind_pattern(c, None, None, depth + 1);
                }
            }
            b"call_expr" => {
                // `let .Some(v) = x` records `scrutinee = x` so the resolver can unwrap Option/Result.
                let args: Vec<_> = inner
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"argument")
                    .collect();
                let is_unwrap_ctor = inner
                    .field(b"function")
                    .map(|f| {
                        let fu = unwrap_primary(f);
                        match fu.ty() {
                            b"implicit_variant" => {
                                matches!(fu.text_str(self.src).trim(), ".Some" | ".Ok")
                            }
                            b"member_expr" | b"path" => {
                                matches!(
                                    extract_expr_path(fu, self.src, depth + 1, self.depth_exceeded)
                                        .as_str(),
                                    "Option.Some" | "Result.Ok"
                                )
                            }
                            _ => false,
                        }
                    })
                    .unwrap_or(false);
                if is_unwrap_ctor && args.len() == 1 {
                    if let Some(v) = args[0].field(b"value") {
                        let unwrapped = init.map(|h| RecvHint::Unwrap(Box::new(h.clone())));
                        self.bind_pattern(v, None, unwrapped.as_ref(), depth + 1);
                        return;
                    }
                }
                for a in args {
                    if let Some(v) = a.field(b"value") {
                        self.bind_pattern(v, None, None, depth + 1);
                    }
                }
            }
            b"construct_expr" => {
                let head = construct_head_path(inner, self.src, self.depth_exceeded);
                let variant = head.strip_prefix('.').filter(|name| !name.is_empty());
                for fi in inner.children() {
                    if fi.ty() == b"field_initializer" {
                        if let Some(v) = fi.field(b"value") {
                            self.bind_pattern(v, None, None, depth + 1);
                        } else if let Some(n) = fi.field(b"name") {
                            let name = clean_ident(n, self.src);
                            let payload = variant.zip(init).map(|(variant, subject)| {
                                RecvHint::VariantField {
                                    subject: Box::new(subject.clone()),
                                    variant: variant.to_owned(),
                                    field: name.clone(),
                                }
                            });
                            self.push_local(LocalBinding {
                                name: name.clone(),
                                ty: None,
                                init: payload,
                                from_scrutinee: if variant.is_some() {
                                    None
                                } else {
                                    init.cloned()
                                },
                                from_field: variant.is_none().then_some(name),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn bind_block_params(&mut self, bp: Node, depth: usize, call: Option<Node>) {
        // Only immediate trailing blocks on positional calls can inherit a
        // signature here. Nested blocks and named arguments need other rules.
        let signature = call.and_then(|c| {
            let callee = direct_callee(c, self.src, depth, self.depth_exceeded)?;
            if callee.contains('.') {
                return None;
            }
            let mut positional = 0;
            for arg in c.children().into_iter().filter(|n| n.ty() == b"argument") {
                if arg.field(b"label").is_some()
                    || arg.field(b"name").is_some()
                    || arg.field(b"value").is_none()
                {
                    return None;
                }
                positional += 1;
            }
            Some((callee, positional))
        });
        let fields = field_children(bp)
            .filter(|(f, _)| matches!(*f, b"name" | b"type"))
            .collect::<Vec<_>>();
        let arity = fields.iter().filter(|(f, _)| *f == b"name").count();
        let mut fields = fields.into_iter().peekable();
        let mut index = 0;
        while let Some((field, n)) = fields.next() {
            if field != b"name" {
                continue;
            }
            let mut ty = None;
            if let Some((_, child)) = fields.next_if(|(field, _)| *field == b"type") {
                let t = parse_type_expr(child, self.src, depth, self.depth_exceeded);
                self.emit(SiteKind::TypeUse {
                    ty: t.clone(),
                    evidence_kind: "annotation",
                    line: child.start_line(),
                });
                ty = Some(t);
            }
            let init = signature
                .as_ref()
                .filter(|_| ty.is_none())
                .map(|(callee, positional)| RecvHint::BlockParam {
                    callee: callee.clone(),
                    positional: *positional,
                    arity,
                    index,
                });
            self.push_local(LocalBinding {
                name: clean_ident(n, self.src),
                ty,
                init,
                from_scrutinee: None,
                from_field: None,
            });
            index += 1;
        }
    }
}

fn node_is_implicit_variant(n: Node) -> bool {
    unwrap_primary(n).ty() == b"implicit_variant"
}

fn parse_parameters(node: Node, src: &[u8], exceeded: &mut bool) -> Vec<(String, TypeExpr)> {
    let mut out = Vec::new();
    for c in node.children() {
        if c.ty() == b"parameter" {
            let name = c
                .field(b"name")
                .map(|n| clean_ident(n, src))
                .unwrap_or_default();
            let ty = c
                .field(b"type")
                .map(|t| parse_type_expr(t, src, 0, exceeded))
                .unwrap_or(TypeExpr::Unknown);
            out.push((name, ty));
        }
    }
    out
}

fn collect_decl_binding(
    lex_ns: &str,
    written: &str,
    is_test: bool,
    local_types: &HashSet<(String, String)>,
) -> (String, String, String, bool) {
    // Returns (bind_ns, leaf, full_key, is_companion).
    if is_test || !written.contains('.') {
        let full = join_ns(lex_ns, written);
        return (lex_ns.to_owned(), written.to_owned(), full, false);
    }
    let Some((owner, leaf)) = split_last_dot(written) else {
        let full = join_ns(lex_ns, written);
        return (lex_ns.to_owned(), written.to_owned(), full, false);
    };
    let first_seg = written.split('.').next().unwrap_or("");
    let local_comp = is_upper_start(first_seg)
        || (!owner.contains('.') && local_types.contains(&(lex_ns.to_owned(), owner.to_owned())));
    if local_comp {
        let bind_ns = join_ns(lex_ns, owner);
        let full = join_ns(&bind_ns, leaf);
        (bind_ns, leaf.to_owned(), full, true)
    } else {
        let full = join_ns(owner, leaf);
        let last_owner = owner.rsplit('.').next().unwrap_or(owner);
        let is_comp = is_upper_start(last_owner);
        (owner.to_owned(), leaf.to_owned(), full, is_comp)
    }
}

fn blood_entity_with_sig(
    n: Node,
    src: &[u8],
    kind: &str,
    name: String,
    name_hint: &str,
    sig: String,
) -> Entity {
    let block = String::from_utf8_lossy(n.text(src));
    let start_line = n.start_line();
    let name_line = declaration_name_line(n, name_hint, src);
    let mut e = Entity {
        kind: kind.into(),
        name,
        signature: sig,
        start_line,
        end_line: n.end_line(),
        name_line: if name_line > 0 { name_line } else { start_line },
        source_start_byte: n.start(),
        source_end_byte: n.end(),
        body_hash: hash(&normalize(&block)),
        parameter_names: Some(Vec::new()),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, &block);
    e
}

// Blood's parse_contracts stops before the function's opening brace.
// Tree-sitter can instead attach that block to a final predicate call,
// e.g. requires n > 0 && valid(n) { ... }. Recover only a terminal
// explicit call's block, never a closure or a nested argument.
fn item_body(item: Node) -> Option<Node> {
    if let Some(body) = item.field(b"body") {
        return Some(body);
    }
    if item.ty() != b"fn_item" {
        return None;
    }
    let end = item.end();
    let mut node = item.children().into_iter().last()?;
    if node.ty() != b"requires_clause" || node.end() != end {
        return None;
    }
    // Walk only the rightmost expression spine. Every step moves to
    // a child and retains the item's exact end byte.
    while matches!(
        node.ty(),
        b"requires_clause" | b"binary_expr" | b"unary_expr"
    ) {
        node = node.children().into_iter().last()?;
        if node.end() != end {
            return None;
        }
    }
    if node.ty() != b"call_block_expr"
        || !matches!(
            node.field(b"function")?.ty(),
            b"call_expr" | b"generic_call_expr"
        )
    {
        return None;
    }
    node.field(b"body")
        .filter(|b| b.ty() == b"block" && b.end() == end)
}

fn blood_entity(n: Node, src: &[u8], kind: &str, name: String, name_hint: &str) -> Entity {
    let header_end = item_body(n)
        .or_else(|| {
            n.children().into_iter().find(|c| {
                matches!(
                    c.ty(),
                    b"block" | b"field" | b"variant" | b"fn_item" | b"const_item" | b"let_member"
                )
            })
        })
        .map(Node::start)
        .filter(|&b| b > n.start() && b <= src.len())
        .unwrap_or_else(|| n.end());
    let sig = normalize(&String::from_utf8_lossy(&src[n.start()..header_end]))
        .trim_end_matches(['{', ';', ' ', '\t', '\r', '\n'])
        .trim()
        .to_owned();
    blood_entity_with_sig(n, src, kind, name, name_hint, sig)
}

fn first_error_detail(root: Node, src: &[u8]) -> String {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.is_missing() {
            let line = n.start_line();
            let snippet = n.ty_str();
            return format!("missing {snippet} at line {line}");
        }
        if n.ty() == b"ERROR" {
            let line = n.start_line();
            let text: String = n.text_str(src).chars().take(40).collect();
            return format!("syntax error at line {line}: {:?}", text.trim());
        }
        if n.has_error() {
            let mut children = n.all_children();
            children.reverse();
            stack.extend(children);
        }
    }
    "syntax error".to_owned()
}

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut parser = Parser::new(unsafe { tree_sitter_blood() });
    let Some(tree) = parser.parse(src) else {
        return Parsed {
            failures: vec![diagnostic(
                path,
                "E_PARSE_TIMEOUT",
                "parse timed out".into(),
            )],
            ..Default::default()
        };
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut parsed = Parsed::default();
    let mut facts = Facts::default();
    let mut depth_exceeded = false;
    let has_parse_error = root.has_error();

    let default_ns = unit_default_ns(path);
    let top_items = root.children();

    // Pass 1: collect all declared types per lexical namespace for forward-declared lowercase companions.
    let mut local_types: HashSet<(String, String)> = HashSet::new();
    let mut lex_ns = default_ns.to_owned();
    for item in &top_items {
        match item.ty() {
            b"namespace_item" => {
                let ns = dotted_children(*item, src);
                if !ns.is_empty() {
                    lex_ns = ns;
                }
            }
            b"struct_item" | b"enum_item" => {
                let name = bare_path_field_name(*item, src);
                if !name.is_empty() {
                    local_types.insert((lex_ns.clone(), name));
                }
            }
            b"type_item" => {
                let name = bare_path_field_name(*item, src);
                if !name.is_empty() {
                    local_types.insert((lex_ns.clone(), name));
                }
            }
            _ => {}
        }
    }

    // Pass 2: emit entities in source order and record Facts + scoped body sites.
    lex_ns = default_ns.to_owned();
    for item in top_items {
        match item.ty() {
            b"manifest_item" => {
                parse_manifest(item, src, &mut parsed, &mut facts, &mut depth_exceeded);
            }
            b"namespace_item" => {
                let ns = dotted_children(item, src);
                if !ns.is_empty() {
                    lex_ns = ns.clone();
                    let ent = blood_entity(item, src, "namespace", ns.clone(), &ns);
                    let idx = facts.decls.len();
                    facts.decl_by_offset.insert(item.start(), idx);
                    facts.decls.push(DeclInfo::new(
                        item.start(),
                        DeclKind::Namespace,
                        lex_ns.clone(),
                        String::new(),
                        ns.clone(),
                        ns,
                        ent.start_line,
                        ent.end_line,
                    ));
                    parsed.entities.push(ent);
                }
            }
            b"fn_item" => {
                emit_fn_item(
                    item,
                    src,
                    &lex_ns,
                    &local_types,
                    &mut parsed,
                    &mut facts,
                    None,
                    None,
                    false,
                    None,
                    &[],
                    &mut depth_exceeded,
                );
            }
            b"struct_item" => {
                let written = bare_path_field_name(item, src);
                if written.is_empty() {
                    continue;
                }
                let is_priv = is_priv_item(item, src);
                let derives = parse_attributes(item, src, &mut depth_exceeded);
                let (bind_ns, leaf, full_key, is_comp) =
                    collect_decl_binding(&lex_ns, &written, false, &local_types);
                let tparams = item
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"type_parameters")
                    .map(|tp| parse_type_parameters(tp, src))
                    .unwrap_or_default();
                let ent = blood_entity(item, src, "struct", full_key.clone(), &leaf);
                let self_ty = Some(TypeExpr::Named {
                    pkg: None,
                    path: full_key.clone(),
                    args: Vec::new(),
                });
                let tparam_names: Vec<String> = tparams.iter().map(|(n, _)| n.clone()).collect();
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                facts.decls.push(DeclInfo {
                    is_priv,
                    is_companion: is_comp,
                    derives,
                    is_prelude: has_prelude_attr(item, src),
                    type_params: tparam_names.clone(),
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::Struct,
                        lex_ns.clone(),
                        bind_ns.clone(),
                        leaf,
                        full_key.clone(),
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
                let scope_idx = facts.push_scope(SiteScope {
                    lex_ns: lex_ns.clone(),
                    bind_ns: bind_ns.clone(),
                    in_test: false,
                    type_params: tparams.clone(),
                    self_type: self_ty.clone(),
                    fails_types: Vec::new(),
                });
                emit_type_param_bounds(
                    item.start(),
                    scope_idx,
                    &tparams,
                    item.start_line(),
                    &mut facts.sites,
                );
                for f in item.children() {
                    if f.ty() == b"field" {
                        let Some(fn_node) = f.field(b"name") else {
                            continue;
                        };
                        let fname = clean_ident(fn_node, src);
                        let fty = f
                            .field(b"type")
                            .map(|t| parse_type_expr(t, src, 0, &mut depth_exceeded))
                            .unwrap_or(TypeExpr::Unknown);
                        let fkey = join_ns(&full_key, &fname);
                        let fent = blood_entity(f, src, "field", fkey.clone(), &fname);
                        let fidx = facts.decls.len();
                        facts.decl_by_offset.insert(f.start(), fidx);
                        facts.decls.push(DeclInfo {
                            owner_key: Some(full_key.clone()),
                            is_priv: is_priv_item(f, src),
                            parent_offset: Some(item.start()),
                            field_type: Some(fty.clone()),
                            type_params: tparam_names.clone(),
                            ..DeclInfo::new(
                                f.start(),
                                DeclKind::Field,
                                lex_ns.clone(),
                                full_key.clone(),
                                fname,
                                fkey,
                                fent.start_line,
                                fent.end_line,
                            )
                        });
                        parsed.entities.push(fent);
                        facts.sites.push(Site {
                            owner_offset: f.start(),
                            scope_idx,
                            local_head: None,
                            kind: SiteKind::TypeUse {
                                ty: fty.clone(),
                                evidence_kind: "field_type",
                                line: f.start_line(),
                            },
                        });
                        if let Some(def_val) = f.field(b"default") {
                            let mut bctx = BodyCtx {
                                src,
                                owner_offset: f.start(),
                                scope_idx,
                                local_head: None,
                                ret_type: None,
                                fails_types: &[],
                                local_nodes: &mut facts.local_nodes,
                                sites: &mut facts.sites,
                                depth_exceeded: &mut depth_exceeded,
                                catch_captures: Vec::new(),
                            };
                            let fty_exp = ExpectedType::Type(fty.clone());
                            bctx.walk(def_val, Some(&fty_exp), 0);
                        }
                    }
                }
            }
            b"enum_item" => {
                let written = bare_path_field_name(item, src);
                if written.is_empty() {
                    continue;
                }
                let is_priv = is_priv_item(item, src);
                let derives = parse_attributes(item, src, &mut depth_exceeded);
                let (bind_ns, leaf, full_key, is_comp) =
                    collect_decl_binding(&lex_ns, &written, false, &local_types);
                let tparams = item
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"type_parameters")
                    .map(|tp| parse_type_parameters(tp, src))
                    .unwrap_or_default();
                let ent = blood_entity(item, src, "enum", full_key.clone(), &leaf);
                let self_ty = Some(TypeExpr::Named {
                    pkg: None,
                    path: full_key.clone(),
                    args: Vec::new(),
                });
                let tparam_names: Vec<String> = tparams.iter().map(|(n, _)| n.clone()).collect();
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                facts.decls.push(DeclInfo {
                    is_priv,
                    is_companion: is_comp,
                    derives,
                    is_prelude: has_prelude_attr(item, src),
                    type_params: tparam_names.clone(),
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::Enum,
                        lex_ns.clone(),
                        bind_ns.clone(),
                        leaf,
                        full_key.clone(),
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
                let scope_idx = facts.push_scope(SiteScope {
                    lex_ns: lex_ns.clone(),
                    bind_ns: bind_ns.clone(),
                    in_test: false,
                    type_params: tparams.clone(),
                    self_type: self_ty,
                    fails_types: Vec::new(),
                });
                emit_type_param_bounds(
                    item.start(),
                    scope_idx,
                    &tparams,
                    item.start_line(),
                    &mut facts.sites,
                );
                for v in item.children() {
                    if v.ty() == b"variant" {
                        let Some(vn_node) = v.field(b"name") else {
                            continue;
                        };
                        let vname = clean_ident(vn_node, src);
                        let vkey = join_ns(&full_key, &vname);
                        let vent = blood_entity(v, src, "variant", vkey.clone(), &vname);
                        let vidx = facts.decls.len();
                        facts.decl_by_offset.insert(v.start(), vidx);
                        facts.decls.push(DeclInfo {
                            owner_key: Some(full_key.clone()),
                            is_priv: is_priv_item(v, src),
                            parent_offset: Some(item.start()),
                            ..DeclInfo::new(
                                v.start(),
                                DeclKind::Variant,
                                lex_ns.clone(),
                                full_key.clone(),
                                vname,
                                vkey,
                                vent.start_line,
                                vent.end_line,
                            )
                        });
                        parsed.entities.push(vent);
                        // Record payload types on the variant (`USES_TYPE`).
                        for ch in v.children() {
                            if ch.ty() == b"field" {
                                if let Some(ft) = ch.field(b"type") {
                                    let ty = parse_type_expr(ft, src, 0, &mut depth_exceeded);
                                    if let Some(name) = ch.field(b"name") {
                                        facts.decls[vidx]
                                            .params
                                            .push((clean_ident(name, src), ty.clone()));
                                    }
                                    facts.sites.push(Site {
                                        owner_offset: v.start(),
                                        scope_idx,
                                        local_head: None,
                                        kind: SiteKind::TypeUse {
                                            ty,
                                            evidence_kind: "field_type",
                                            line: ch.start_line(),
                                        },
                                    });
                                }
                            } else if !matches!(
                                ch.ty(),
                                b"attribute" | b"visibility" | b"identifier" | b"raw_identifier"
                            ) {
                                let ty = parse_type_expr(ch, src, 0, &mut depth_exceeded);
                                if !matches!(ty, TypeExpr::Unknown) {
                                    facts.sites.push(Site {
                                        owner_offset: v.start(),
                                        scope_idx,
                                        local_head: None,
                                        kind: SiteKind::TypeUse {
                                            ty,
                                            evidence_kind: "variant_payload",
                                            line: ch.start_line(),
                                        },
                                    });
                                }
                            }
                        }
                    }
                }
            }
            b"trait_item" => {
                let written = bare_path_field_name(item, src);
                if written.is_empty() {
                    continue;
                }
                let is_priv = is_priv_item(item, src);
                let (bind_ns, leaf, full_key, is_comp) =
                    collect_decl_binding(&lex_ns, &written, false, &local_types);
                let tparams = collect_item_type_params(item, src);
                let ent = blood_entity(item, src, "trait", full_key.clone(), &leaf);
                let self_ty = Some(TypeExpr::Named {
                    pkg: None,
                    path: full_key.clone(),
                    args: Vec::new(),
                });
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                facts.decls.push(DeclInfo {
                    is_priv,
                    is_companion: is_comp,
                    is_prelude: has_prelude_attr(item, src),
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::Trait,
                        lex_ns.clone(),
                        bind_ns.clone(),
                        leaf,
                        full_key.clone(),
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
                let scope_idx = facts.push_scope(SiteScope {
                    lex_ns: lex_ns.clone(),
                    bind_ns,
                    in_test: false,
                    type_params: tparams.clone(),
                    self_type: self_ty.clone(),
                    fails_types: Vec::new(),
                });
                emit_type_param_bounds(
                    item.start(),
                    scope_idx,
                    &tparams,
                    item.start_line(),
                    &mut facts.sites,
                );
                for m in item.children() {
                    if m.ty() == b"fn_item" {
                        emit_fn_item(
                            m,
                            src,
                            &lex_ns,
                            &local_types,
                            &mut parsed,
                            &mut facts,
                            Some(item.start()),
                            Some(&full_key),
                            false,
                            self_ty.as_ref(),
                            &tparams,
                            &mut depth_exceeded,
                        );
                    } else if m.ty() == b"const_item" {
                        emit_const_item(
                            m,
                            src,
                            &lex_ns,
                            &local_types,
                            &mut parsed,
                            &mut facts,
                            Some(item.start()),
                            Some(&full_key),
                            &mut depth_exceeded,
                        );
                    }
                }
            }
            b"impl_item" => {
                let trait_path = item
                    .field(b"trait")
                    .map(|t| dotted_children(t, src))
                    .unwrap_or_default();
                let for_type = item
                    .field(b"type")
                    .map(|t| parse_type_expr(t, src, 0, &mut depth_exceeded));
                let for_label = item
                    .field(b"type")
                    .map(|t| normalize(t.text_str(src)))
                    .unwrap_or_default();
                let disp = format!("impl {trait_path} for {for_label}");
                let impl_key = join_ns(&lex_ns, &disp);
                let tparams = collect_item_type_params(item, src);
                let ent = blood_entity(item, src, "impl", impl_key.clone(), &disp);
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                facts.decls.push(DeclInfo {
                    trait_path: Some(trait_path),
                    for_type: for_type.clone(),
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::Impl,
                        lex_ns.clone(),
                        lex_ns.clone(),
                        disp,
                        impl_key.clone(),
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
                let scope_idx = facts.push_scope(SiteScope {
                    lex_ns: lex_ns.clone(),
                    bind_ns: lex_ns.clone(),
                    in_test: false,
                    type_params: tparams.clone(),
                    self_type: for_type.clone(),
                    fails_types: Vec::new(),
                });
                emit_type_param_bounds(
                    item.start(),
                    scope_idx,
                    &tparams,
                    item.start_line(),
                    &mut facts.sites,
                );
                for m in item.children() {
                    if m.ty() == b"fn_item" {
                        emit_fn_item(
                            m,
                            src,
                            &lex_ns,
                            &local_types,
                            &mut parsed,
                            &mut facts,
                            Some(item.start()),
                            Some(&impl_key),
                            false,
                            for_type.as_ref(),
                            &tparams,
                            &mut depth_exceeded,
                        );
                    } else if m.ty() == b"const_item" {
                        emit_const_item(
                            m,
                            src,
                            &lex_ns,
                            &local_types,
                            &mut parsed,
                            &mut facts,
                            Some(item.start()),
                            Some(&impl_key),
                            &mut depth_exceeded,
                        );
                    }
                }
            }
            b"type_item" => {
                let written = bare_path_field_name(item, src);
                if written.is_empty() {
                    continue;
                }
                let is_priv = is_priv_item(item, src);
                let (bind_ns, leaf, full_key, is_comp) =
                    collect_decl_binding(&lex_ns, &written, false, &local_types);
                let alias_ty = item
                    .field(b"value")
                    .map(|v| parse_type_expr(v, src, 0, &mut depth_exceeded));
                let tparams = item
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"type_parameters")
                    .map(|tp| parse_type_parameters(tp, src))
                    .unwrap_or_default();
                let ent = blood_entity(item, src, "type", full_key.clone(), &leaf);
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                facts.decls.push(DeclInfo {
                    is_priv,
                    is_companion: is_comp,
                    is_prelude: has_prelude_attr(item, src),
                    alias_type: alias_ty.clone(),
                    type_params: tparams.iter().map(|(n, _)| n.clone()).collect(),
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::TypeAlias,
                        lex_ns.clone(),
                        bind_ns.clone(),
                        leaf,
                        full_key,
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
                if let Some(ty) = alias_ty {
                    let scope_idx = facts.push_scope(SiteScope {
                        lex_ns: lex_ns.clone(),
                        bind_ns,
                        in_test: false,
                        type_params: tparams,
                        self_type: None,
                        fails_types: Vec::new(),
                    });
                    facts.sites.push(Site {
                        owner_offset: item.start(),
                        scope_idx,
                        local_head: None,
                        kind: SiteKind::TypeUse {
                            ty,
                            evidence_kind: "type_alias",
                            line: item.start_line(),
                        },
                    });
                }
            }
            b"const_item" => {
                emit_const_item(
                    item,
                    src,
                    &lex_ns,
                    &local_types,
                    &mut parsed,
                    &mut facts,
                    None,
                    None,
                    &mut depth_exceeded,
                );
            }
            b"service_item" => {
                let written = bare_path_field_name(item, src);
                if written.is_empty() {
                    continue;
                }
                let is_priv = is_priv_item(item, src);
                let (bind_ns, leaf, full_key, is_comp) =
                    collect_decl_binding(&lex_ns, &written, false, &local_types);
                let default_layer = item.field(b"default").map(|d| dotted_children(d, src));
                let ent = blood_entity(item, src, "service", full_key.clone(), &leaf);
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                facts.decls.push(DeclInfo {
                    is_priv,
                    is_companion: is_comp,
                    default_layer,
                    is_prelude: has_prelude_attr(item, src),
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::Service,
                        lex_ns.clone(),
                        bind_ns,
                        leaf,
                        full_key.clone(),
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
                for m in item.children() {
                    if m.ty() == b"fn_item" {
                        emit_fn_item(
                            m,
                            src,
                            &lex_ns,
                            &local_types,
                            &mut parsed,
                            &mut facts,
                            Some(item.start()),
                            Some(&full_key),
                            false,
                            None,
                            &[],
                            &mut depth_exceeded,
                        );
                    } else if m.ty() == b"const_item" {
                        emit_const_item(
                            m,
                            src,
                            &lex_ns,
                            &local_types,
                            &mut parsed,
                            &mut facts,
                            Some(item.start()),
                            Some(&full_key),
                            &mut depth_exceeded,
                        );
                    }
                }
            }
            b"layer_item" => {
                let written = bare_path_field_name(item, src);
                if written.is_empty() {
                    continue;
                }
                let is_priv = is_priv_item(item, src);
                let (bind_ns, leaf, full_key, is_comp) =
                    collect_decl_binding(&lex_ns, &written, false, &local_types);
                let mut layer_services = Vec::new();
                let mut bundle_items = Vec::new();
                let mut needs = Vec::new();
                let mut fails = Vec::new();
                let mut params = Vec::new();
                let mut layer_lets = Vec::new();
                for c in item.children() {
                    match c.ty() {
                        b"parameters" => params = parse_parameters(c, src, &mut depth_exceeded),
                        b"needs_clause" => needs.extend(parse_needs_clause(c, src)),
                        b"fails_clause" => fails.extend(parse_fails_clause(c, src)),
                        b"brace_list" => bundle_items.extend(brace_list_paths(c, src)),
                        b"let_member" => {
                            if let Some(n) = c.field(b"name") {
                                let ty = c
                                    .field(b"type")
                                    .map(|t| parse_type_expr(t, src, 0, &mut depth_exceeded));
                                let init = c
                                    .field(b"value")
                                    .map(|v| expr_to_recv_hint(v, src, 0, &mut depth_exceeded));
                                layer_lets.push(LocalBinding {
                                    name: clean_ident(n, src),
                                    ty,
                                    init,
                                    from_scrutinee: None,
                                    from_field: None,
                                });
                            }
                        }
                        _ => {}
                    }
                }
                // Collect repeated `service` fields (`layer L: S1, S2`).
                for (field, child) in field_children(item) {
                    if field == b"service" {
                        let sp = dotted_children(child, src);
                        if !sp.is_empty() {
                            layer_services.push(sp);
                        }
                    }
                }
                let ent = blood_entity(item, src, "layer", full_key.clone(), &leaf);
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                facts.decls.push(DeclInfo {
                    owner_key: is_comp
                        .then(|| split_last_dot(&full_key).map(|(o, _)| o.to_owned()))
                        .flatten(),
                    is_priv,
                    is_companion: is_comp,
                    params: params.clone(),
                    needs,
                    fails: fails.clone(),
                    layer_services,
                    bundle_items,
                    layer_lets,
                    is_prelude: has_prelude_attr(item, src),
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::Layer,
                        lex_ns.clone(),
                        bind_ns.clone(),
                        leaf,
                        full_key.clone(),
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
                let scope_idx = facts.push_scope(SiteScope {
                    lex_ns: lex_ns.clone(),
                    bind_ns,
                    in_test: false,
                    type_params: Vec::new(),
                    self_type: None,
                    fails_types: fails.clone(),
                });
                let mut local_head: Option<u32> = None;
                for (n, t) in &params {
                    local_head = push_local_node(
                        &mut facts.local_nodes,
                        local_head,
                        LocalBinding {
                            name: n.clone(),
                            ty: Some(t.clone()),
                            init: None,
                            from_scrutinee: None,
                            from_field: None,
                        },
                    );
                    if !matches!(t, TypeExpr::Unknown) {
                        facts.sites.push(Site {
                            owner_offset: item.start(),
                            scope_idx,
                            local_head: None,
                            kind: SiteKind::ParamType {
                                ty: t.clone(),
                                line: item.start_line(),
                            },
                        });
                    }
                }
                for m in item.children() {
                    match m.ty() {
                        b"let_member" => {
                            if let Some(t) = m.field(b"type") {
                                let ty = parse_type_expr(t, src, 0, &mut depth_exceeded);
                                facts.sites.push(Site {
                                    owner_offset: item.start(),
                                    scope_idx,
                                    local_head,
                                    kind: SiteKind::TypeUse {
                                        ty,
                                        evidence_kind: "annotation",
                                        line: m.start_line(),
                                    },
                                });
                            }
                            if let Some(v) = m.field(b"value") {
                                let mut bctx = BodyCtx {
                                    src,
                                    owner_offset: item.start(),
                                    scope_idx,
                                    local_head,
                                    ret_type: None,
                                    fails_types: &fails,
                                    local_nodes: &mut facts.local_nodes,
                                    sites: &mut facts.sites,
                                    depth_exceeded: &mut depth_exceeded,
                                    catch_captures: Vec::new(),
                                };
                                bctx.walk(v, None, 0);
                            }
                            if let Some(n) = m.field(b"name") {
                                let ty = m
                                    .field(b"type")
                                    .map(|t| parse_type_expr(t, src, 0, &mut depth_exceeded));
                                let init = m
                                    .field(b"value")
                                    .map(|v| expr_to_recv_hint(v, src, 0, &mut depth_exceeded));
                                local_head = push_local_node(
                                    &mut facts.local_nodes,
                                    local_head,
                                    LocalBinding {
                                        name: clean_ident(n, src),
                                        ty,
                                        init,
                                        from_scrutinee: None,
                                        from_field: None,
                                    },
                                );
                            }
                        }
                        b"defer_statement" => {
                            let mut bctx = BodyCtx {
                                src,
                                owner_offset: item.start(),
                                scope_idx,
                                local_head,
                                ret_type: None,
                                fails_types: &fails,
                                local_nodes: &mut facts.local_nodes,
                                sites: &mut facts.sites,
                                depth_exceeded: &mut depth_exceeded,
                                catch_captures: Vec::new(),
                            };
                            bctx.walk(m, None, 0);
                        }
                        b"fn_item" => {
                            emit_fn_item(
                                m,
                                src,
                                &lex_ns,
                                &local_types,
                                &mut parsed,
                                &mut facts,
                                Some(item.start()),
                                Some(&full_key),
                                false,
                                None,
                                &[],
                                &mut depth_exceeded,
                            );
                        }
                        b"const_item" => {
                            emit_const_item(
                                m,
                                src,
                                &lex_ns,
                                &local_types,
                                &mut parsed,
                                &mut facts,
                                Some(item.start()),
                                Some(&full_key),
                                &mut depth_exceeded,
                            );
                        }
                        _ => {}
                    }
                }
            }
            b"bundle_item" => {
                let written = bare_path_field_name(item, src);
                if written.is_empty() {
                    continue;
                }
                let is_priv = is_priv_item(item, src);
                let (bind_ns, leaf, full_key, is_comp) =
                    collect_decl_binding(&lex_ns, &written, false, &local_types);
                let bundle_items = item
                    .field(b"items")
                    .map(|bl| brace_list_paths(bl, src))
                    .unwrap_or_default();
                let ent = blood_entity(item, src, "bundle", full_key.clone(), &leaf);
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                facts.decls.push(DeclInfo {
                    is_priv,
                    is_companion: is_comp,
                    bundle_items,
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::Bundle,
                        lex_ns.clone(),
                        bind_ns,
                        leaf,
                        full_key,
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
            }
            b"test_item" => {
                let name = item
                    .field(b"name")
                    .map(|n| unquote_string(n, src))
                    .unwrap_or_default();
                let ent = blood_entity(item, src, "test", name.clone(), &name);
                let full_key = join_ns(&lex_ns, &name);
                let idx = facts.decls.len();
                facts.decl_by_offset.insert(item.start(), idx);
                let params = item
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"parameters")
                    .map(|p| parse_parameters(p, src, &mut depth_exceeded))
                    .unwrap_or_default();
                facts.decls.push(DeclInfo {
                    is_priv: true,
                    params: params.clone(),
                    is_test: true,
                    ..DeclInfo::new(
                        item.start(),
                        DeclKind::Test,
                        lex_ns.clone(),
                        lex_ns.clone(),
                        name,
                        full_key,
                        ent.start_line,
                        ent.end_line,
                    )
                });
                parsed.entities.push(ent);
                let scope_idx = facts.push_scope(SiteScope {
                    lex_ns: lex_ns.clone(),
                    bind_ns: lex_ns.clone(),
                    in_test: true,
                    type_params: Vec::new(),
                    self_type: None,
                    fails_types: Vec::new(),
                });
                let mut local_head: Option<u32> = None;
                for (n, t) in params {
                    local_head = push_local_node(
                        &mut facts.local_nodes,
                        local_head,
                        LocalBinding {
                            name: n,
                            ty: Some(t),
                            init: None,
                            from_scrutinee: None,
                            from_field: None,
                        },
                    );
                }
                let mut bctx = BodyCtx {
                    src,
                    owner_offset: item.start(),
                    scope_idx,
                    local_head,
                    ret_type: None,
                    fails_types: &[],
                    local_nodes: &mut facts.local_nodes,
                    sites: &mut facts.sites,
                    depth_exceeded: &mut depth_exceeded,
                    catch_captures: Vec::new(),
                };
                // Header `provide` list items appear directly as children between `parameters`/`guard` and `body`.
                let mut after_provide = false;
                for c in item.all_children() {
                    if c.ty() == b"provide" {
                        after_provide = true;
                        continue;
                    }
                    if c.ty() == b"block" {
                        after_provide = false;
                        bctx.walk(c, None, 0);
                    } else if after_provide
                        && !matches!(
                            c.ty(),
                            b"{" | b"}"
                                | b","
                                | b"mut"
                                | b"move"
                                | b"line_comment"
                                | b"doc_comment"
                        )
                    {
                        bctx.record_provide_item(c, 0);
                    }
                }
                if let Some(g) = item.field(b"guard") {
                    bctx.walk(g, None, 0);
                }
            }
            _ => {}
        }
    }

    if has_parse_error {
        let mut detail = first_error_detail(root, src);
        if depth_exceeded {
            detail.push_str(&format!(
                "; AST nesting exceeded the {MAX_AST_DEPTH}-level walk limit"
            ));
        }
        parsed
            .failures
            .push(diagnostic(path, "E_PARSE_ERROR", detail));
    } else if depth_exceeded {
        parsed.failures.push(diagnostic(
            path,
            "E_PARSE_DEPTH_EXCEEDED",
            format!(
                "AST nesting exceeded the {MAX_AST_DEPTH}-level walk limit; declarations nested deeper than that were not extracted"
            ),
        ));
    }

    parsed.blood = Some(Box::new(facts));
    parsed
}

fn emit_type_param_bounds(
    owner_offset: usize,
    scope_idx: u32,
    type_params: &[(String, Vec<String>)],
    line: usize,
    sites: &mut Vec<Site>,
) {
    for (_, bounds) in type_params {
        for b in bounds {
            sites.push(Site {
                owner_offset,
                scope_idx,
                local_head: None,
                kind: SiteKind::TypeUse {
                    ty: TypeExpr::Named {
                        pkg: None,
                        path: b.clone(),
                        args: Vec::new(),
                    },
                    evidence_kind: "trait_bound",
                    line,
                },
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_fn_item(
    item: Node,
    src: &[u8],
    lex_ns: &str,
    local_types: &HashSet<(String, String)>,
    parsed: &mut Parsed,
    facts: &mut Facts,
    parent_offset: Option<usize>,
    parent_full_key: Option<&str>,
    in_test: bool,
    self_type: Option<&TypeExpr>,
    enclosing_type_params: &[(String, Vec<String>)],
    depth_exceeded: &mut bool,
) {
    let written = bare_path_field_name(item, src);
    if written.is_empty() {
        return;
    }
    let is_priv = is_priv_item(item, src);
    let (bind_ns, leaf, full_key, is_comp) = if parent_offset.is_some() {
        (
            lex_ns.to_owned(),
            written.clone(),
            join_ns(lex_ns, &written),
            false,
        )
    } else {
        collect_decl_binding(lex_ns, &written, false, local_types)
    };
    let is_method = parent_offset.is_some() || is_comp;
    let kind_str = if is_method { "method" } else { "function" };
    let owner_key = if is_comp {
        split_last_dot(&full_key).map(|(o, _)| o.to_owned())
    } else {
        None
    };
    let mut decl_tparams = Vec::new();
    let mut where_tparams = Vec::new();
    let mut needs = Vec::new();
    let mut fails = Vec::new();
    for c in item.children() {
        match c.ty() {
            b"type_parameters" => {
                merge_type_parameters(&mut decl_tparams, parse_type_parameters(c, src))
            }
            b"where_clause" => {
                merge_type_parameters(&mut where_tparams, parse_type_parameters(c, src))
            }
            b"needs_clause" => needs.extend(parse_needs_clause(c, src)),
            b"fails_clause" => fails.extend(parse_fails_clause(c, src)),
            _ => {}
        }
    }
    let params = item
        .field(b"parameters")
        .map(|p| parse_parameters(p, src, depth_exceeded))
        .unwrap_or_default();
    let ret_type = item
        .field(b"return")
        .map(|r| parse_type_expr(r, src, 0, depth_exceeded));
    let entity_name = if let Some(pk) = parent_full_key {
        format!("{pk}.{leaf}")
    } else {
        full_key.clone()
    };
    let mut ent = blood_entity(item, src, kind_str, entity_name, &leaf);
    ent.parameter_names = Some(params.iter().map(|(n, _)| n.clone()).collect());
    let eff_self = self_type.cloned().or_else(|| {
        owner_key.clone().map(|p| TypeExpr::Named {
            pkg: None,
            path: p,
            args: Vec::new(),
        })
    });
    let mut own_tparams = decl_tparams.clone();
    merge_type_parameters(&mut own_tparams, where_tparams.clone());
    let mut scoped_tparams = decl_tparams;
    for (name, bounds) in enclosing_type_params {
        if !scoped_tparams.iter().any(|(n, _)| n == name) {
            scoped_tparams.push((name.clone(), bounds.clone()));
        }
    }
    merge_type_parameters(&mut scoped_tparams, where_tparams);
    let idx = facts.decls.len();
    facts.decl_by_offset.insert(item.start(), idx);
    facts.decls.push(DeclInfo {
        owner_key,
        is_priv,
        is_companion: is_comp,
        parent_offset,
        params: params.clone(),
        ret_type: ret_type.clone(),
        needs,
        fails: fails.clone(),
        is_prelude: has_prelude_attr(item, src),
        is_test: in_test,
        type_params: scoped_tparams.iter().map(|(n, _)| n.clone()).collect(),
        ..DeclInfo::new(
            item.start(),
            if is_method {
                DeclKind::Method
            } else {
                DeclKind::Function
            },
            lex_ns.to_owned(),
            bind_ns.clone(),
            leaf,
            full_key,
            ent.start_line,
            ent.end_line,
        )
    });
    parsed.entities.push(ent);
    // Operations of a dotted layer inherit its binding namespace for
    // sibling lookups. Their lexical namespace still wins on collisions.
    let bind_ns = parent_offset
        .and_then(|off| facts.decl_by_offset.get(&off))
        .map(|&idx| &facts.decls[idx])
        .filter(|d| d.kind == DeclKind::Layer)
        .map_or(bind_ns, |d| d.bind_ns.clone());
    let scope_idx = facts.push_scope(SiteScope {
        lex_ns: lex_ns.to_owned(),
        bind_ns,
        in_test,
        type_params: scoped_tparams,
        self_type: eff_self,
        fails_types: fails.clone(),
    });
    emit_type_param_bounds(
        item.start(),
        scope_idx,
        &own_tparams,
        item.start_line(),
        &mut facts.sites,
    );
    for (_, pt) in &params {
        if !matches!(pt, TypeExpr::Unknown) {
            facts.sites.push(Site {
                owner_offset: item.start(),
                scope_idx,
                local_head: None,
                kind: SiteKind::ParamType {
                    ty: pt.clone(),
                    line: item.start_line(),
                },
            });
        }
    }
    if let Some(ref rt) = ret_type {
        if !matches!(rt, TypeExpr::Unknown) {
            facts.sites.push(Site {
                owner_offset: item.start(),
                scope_idx,
                local_head: None,
                kind: SiteKind::ReturnType {
                    ty: rt.clone(),
                    line: item.start_line(),
                },
            });
        }
    }
    if let Some(body) = item_body(item) {
        let mut local_head: Option<u32> = None;
        // Inside a layer op, include the layer's params and let_members in scope.
        if let Some(po) = parent_offset {
            if let Some(&pidx) = facts.decl_by_offset.get(&po) {
                if facts.decls[pidx].kind == DeclKind::Layer {
                    let layer_params: Vec<(String, TypeExpr)> = facts.decls[pidx].params.clone();
                    let layer_lets: Vec<LocalBinding> = facts.decls[pidx].layer_lets.clone();
                    for (n, t) in layer_params {
                        local_head = push_local_node(
                            &mut facts.local_nodes,
                            local_head,
                            LocalBinding {
                                name: n,
                                ty: Some(t),
                                init: None,
                                from_scrutinee: None,
                                from_field: None,
                            },
                        );
                    }
                    for b in layer_lets {
                        local_head = push_local_node(&mut facts.local_nodes, local_head, b);
                    }
                }
            }
        }
        for (n, t) in params {
            local_head = push_local_node(
                &mut facts.local_nodes,
                local_head,
                LocalBinding {
                    name: n,
                    ty: Some(t),
                    init: None,
                    from_scrutinee: None,
                    from_field: None,
                },
            );
        }
        let mut bctx = BodyCtx {
            src,
            owner_offset: item.start(),
            scope_idx,
            local_head,
            ret_type: ret_type.clone(),
            fails_types: &fails,
            local_nodes: &mut facts.local_nodes,
            sites: &mut facts.sites,
            depth_exceeded,
            catch_captures: Vec::new(),
        };
        for clause in item
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"requires_clause")
        {
            bctx.walk_requires(clause, body.start(), 0);
            bctx.local_head = local_head;
        }
        let ret_exp = ret_type.clone().map(ExpectedType::Type);
        bctx.walk(body, ret_exp.as_ref(), 0);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_const_item(
    item: Node,
    src: &[u8],
    lex_ns: &str,
    local_types: &HashSet<(String, String)>,
    parsed: &mut Parsed,
    facts: &mut Facts,
    parent_offset: Option<usize>,
    parent_full_key: Option<&str>,
    depth_exceeded: &mut bool,
) {
    let written = bare_path_field_name(item, src);
    if written.is_empty() {
        return;
    }
    let is_priv = is_priv_item(item, src);
    let (bind_ns, leaf, full_key, is_comp) = if parent_offset.is_some() {
        (
            lex_ns.to_owned(),
            written.clone(),
            join_ns(lex_ns, &written),
            false,
        )
    } else {
        collect_decl_binding(lex_ns, &written, false, local_types)
    };
    let const_type = item
        .field(b"type")
        .map(|t| parse_type_expr(t, src, 0, depth_exceeded));
    let entity_name = if let Some(pk) = parent_full_key {
        format!("{pk}.{leaf}")
    } else {
        full_key.clone()
    };
    let ent = blood_entity(item, src, "constant", entity_name, &leaf);
    let idx = facts.decls.len();
    facts.decl_by_offset.insert(item.start(), idx);
    facts.decls.push(DeclInfo {
        owner_key: is_comp
            .then(|| split_last_dot(&full_key).map(|(o, _)| o.to_owned()))
            .flatten(),
        is_priv,
        is_companion: is_comp,
        parent_offset,
        is_prelude: has_prelude_attr(item, src),
        const_type: const_type.clone(),
        ..DeclInfo::new(
            item.start(),
            DeclKind::Constant,
            lex_ns.to_owned(),
            bind_ns.clone(),
            leaf,
            full_key,
            ent.start_line,
            ent.end_line,
        )
    });
    parsed.entities.push(ent);
    let scope_idx = facts.push_scope(SiteScope {
        lex_ns: lex_ns.to_owned(),
        bind_ns,
        in_test: false,
        type_params: Vec::new(),
        self_type: None,
        fails_types: Vec::new(),
    });
    if let Some(ref ct) = const_type {
        facts.sites.push(Site {
            owner_offset: item.start(),
            scope_idx,
            local_head: None,
            kind: SiteKind::TypeUse {
                ty: ct.clone(),
                evidence_kind: "annotation",
                line: item.start_line(),
            },
        });
    }
    if let Some(val) = item.field(b"value") {
        let mut bctx = BodyCtx {
            src,
            owner_offset: item.start(),
            scope_idx,
            local_head: None,
            ret_type: None,
            fails_types: &[],
            local_nodes: &mut facts.local_nodes,
            sites: &mut facts.sites,
            depth_exceeded,
            catch_captures: Vec::new(),
        };
        let const_exp = const_type.clone().map(ExpectedType::Type);
        bctx.walk(val, const_exp.as_ref(), 0);
    }
}

type EvidenceKind = &'static str;

fn evidence_kind<'de, D: serde::Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
    let value = <String as serde::Deserialize>::deserialize(d)?;
    [
        "annotation",
        "cast",
        "type_arg",
        "field_type",
        "variant_payload",
        "type_alias",
        "trait_bound",
    ]
    .into_iter()
    .find(|s| *s == value)
    .ok_or_else(|| serde::de::Error::custom("invalid cached evidence kind"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_all_blood_symbol_kinds_and_raw_idents() {
        let src = br#"
namespace app.core

struct User {
    name: str,
}

enum Status {
    Active,
    Inactive(i32),
}

trait Greeter {
    fn greet(self: Self) -> str;
}

impl Greeter for User {
    fn greet(self: Self) -> str {
        self.name
    }
}

type UserId = u64

const MAX_USERS: u64 = 10

service Clock {
    fn now() -> u64;
}

layer SysClock: Clock {
    fn now() -> u64 {
        1
    }
}

bundle DefaultEnv = { SysClock }

fn r#match(x: i32) -> i32 {
    x
}

fn std.Ordering.then(a: Ordering, b: Ordering) -> Ordering {
    a
}

test "raw r#test case" {
    let _ = r#match(1)
}

namespace app.extra

fn helper() -> i32 {
    2
}
"#;
        let parsed = parse("app/core.blood", src);
        assert!(
            parsed.failures.is_empty(),
            "unexpected failures: {:?}",
            parsed.failures
        );
        let kinds: HashSet<&str> = parsed.entities.iter().map(|e| e.kind.as_str()).collect();
        for want in [
            "namespace",
            "struct",
            "field",
            "enum",
            "variant",
            "trait",
            "impl",
            "type",
            "constant",
            "service",
            "layer",
            "bundle",
            "function",
            "method",
            "test",
        ] {
            assert!(kinds.contains(want), "missing kind {want}, got {kinds:?}");
        }

        // Raw identifier strips `r#` from stored name while preserving signature.
        let rmatch = parsed
            .entities
            .iter()
            .find(|e| e.kind == "function" && e.name == "app.core.match")
            .expect("missing stripped raw identifier function `match`");
        assert!(
            rmatch.signature.contains("r#match"),
            "expected signature to preserve r#match, got {}",
            rmatch.signature
        );
        assert_eq!(
            rmatch.parameter_names.as_deref(),
            Some(&["x".to_owned()][..])
        );

        // Absolute dotted companion binds as method with owner_key = std.Ordering.
        let facts = parsed.blood.as_ref().expect("missing blood facts");
        let then_decl = facts
            .decls
            .iter()
            .find(|d| d.full_key == "std.Ordering.then")
            .expect("missing std.Ordering.then decl");
        assert_eq!(then_decl.kind, DeclKind::Method);
        assert!(
            parsed
                .entities
                .iter()
                .any(|e| e.kind == "method" && e.name == "std.Ordering.then"),
            "expected canonical entity name std.Ordering.then"
        );
        assert_eq!(then_decl.owner_key.as_deref(), Some("std.Ordering"));

        // Multi-namespace file switches lexical namespace for `helper`.
        let helper = facts
            .decls
            .iter()
            .find(|d| d.leaf == "helper")
            .expect("missing helper decl");
        assert_eq!(helper.lex_ns, "app.extra");
    }

    #[test]
    fn parses_package_and_workspace_manifests() {
        let pkg_src = br#"
Package {
    name: "demo",
    src: "src",
    deps: [
        Dep { name: "core", source: .Path { path: "../core" } },
        Dep { name: "shared", source: .Workspace },
    ],
    test_deps: [
        Dep { name: "harness", source: .Path { path: "../harness" } },
    ],
}
"#;
        let parsed = parse("demo/package.blood", pkg_src);
        assert!(
            parsed.failures.is_empty(),
            "pkg failures: {:?}",
            parsed.failures
        );
        let facts = parsed.blood.as_ref().expect("facts");
        let pkg = facts.package_manifest.as_ref().expect("package_manifest");
        assert_eq!(pkg.name, "demo");
        assert_eq!(pkg.deps.len(), 3);
        let deps: Vec<_> = parsed
            .entities
            .iter()
            .filter(|e| e.kind == "dependency")
            .collect();
        assert_eq!(deps.len(), 3);

        let ws_src = br#"
Workspace {
    members: ["core", "apps/*"],
}
"#;
        let ws_parsed = parse("workspace.blood", ws_src);
        assert!(
            ws_parsed.failures.is_empty(),
            "ws failures: {:?}",
            ws_parsed.failures
        );
        let ws = ws_parsed
            .blood
            .as_ref()
            .expect("facts")
            .workspace_manifest
            .as_ref()
            .expect("workspace_manifest");
        assert_eq!(ws.members, vec!["core", "apps/*"]);
    }

    #[test]
    fn reports_parse_error_and_keeps_valid_decls() {
        let src = br#"
fn good() -> i32 {
    1
}

fn broken( {
"#;
        let parsed = parse("bad.blood", src);
        assert!(
            parsed.failures.iter().any(|d| d.code == "E_PARSE_ERROR"),
            "expected E_PARSE_ERROR, got {:?}",
            parsed.failures
        );
        assert!(
            parsed.entities.iter().any(|e| e.name == "good"),
            "expected valid decl `good` to survive parse error"
        );
    }

    #[test]
    fn qualified_std_companion_does_not_double_namespace_and_detects_prelude() {
        let src = br#"
namespace std

@prelude
pub struct std.vec.Vec<T> {
    len: u64,
}

pub struct std.bytes.Bytes {
    len: u64,
}

pub fn std.bytes.Bytes.new() -> std.bytes.Bytes {
    std.bytes.Bytes { len: 0 }
}
"#;
        let parsed = parse("std/bytes.blood", src);
        assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
        let facts = parsed.blood.as_ref().expect("facts");
        let new_decl = facts
            .decls
            .iter()
            .find(|d| d.leaf == "new")
            .expect("missing Bytes.new");
        assert_eq!(new_decl.full_key, "std.bytes.Bytes.new");
        assert_eq!(new_decl.owner_key.as_deref(), Some("std.bytes.Bytes"));
        let vec_decl = facts
            .decls
            .iter()
            .find(|d| d.leaf == "Vec")
            .expect("missing Vec");
        assert!(vec_decl.is_prelude, "expected @prelude on std.vec.Vec");
        let bytes_decl = facts
            .decls
            .iter()
            .find(|d| d.leaf == "Bytes")
            .expect("missing Bytes");
        assert!(!bytes_decl.is_prelude);
    }

    #[test]
    fn long_or_pattern_and_else_if_chains_do_not_hit_depth_limit() {
        let or_arms = (0..150)
            .map(|i| format!("\"k{i}\""))
            .collect::<Vec<_>>()
            .join(" | ");
        let mut else_ifs = String::from("if x == 0 { 0 }");
        for i in 1..150 {
            else_ifs.push_str(&format!(" else if x == {i} {{ {i} }}"));
        }
        else_ifs.push_str(" else { -1 }");
        let src = format!(
            "fn classify(s: str, x: i32) -> i32 {{\n    let _ = match s {{\n        {or_arms} => 1\n        _ => 0\n    }}\n    {else_ifs}\n}}\n"
        );
        let parsed = parse("chains.blood", src.as_bytes());
        assert!(
            parsed.failures.is_empty(),
            "unexpected failures on flat chains: {:?}",
            parsed.failures
        );
    }

    #[test]
    fn multi_namespace_same_name_functions_have_order_independent_ids() {
        let ab = b"namespace a\nfn run() -> i32 { 1 }\nnamespace b\nfn run() -> i32 { 1 }\n";
        let ba = b"namespace b\nfn run() -> i32 { 1 }\nnamespace a\nfn run() -> i32 { 1 }\n";
        let ids_for = |src: &[u8]| -> HashMap<String, String> {
            let parsed = parse("multi.blood", src);
            assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
            let file = File {
                id: "file:multi.blood".into(),
                path: "multi.blood".into(),
                language: "Blood".into(),
                ..Default::default()
            };
            crate::symbols::records("repo", &file, parsed.entities)
                .into_iter()
                .filter(|s| s.kind == "function")
                .map(|s| (s.qualified_name, s.id))
                .collect()
        };
        let m1 = ids_for(ab);
        let m2 = ids_for(ba);
        assert_eq!(m1.len(), 2, "got {m1:?}");
        assert!(
            m1.contains_key("a.run") && m1.contains_key("b.run"),
            "{m1:?}"
        );
        assert_eq!(m1["a.run"], m2["a.run"], "a.run ID changed on reorder");
        assert_eq!(m1["b.run"], m2["b.run"], "b.run ID changed on reorder");
        assert!(
            !m1["a.run"].contains("#sig:"),
            "unexpected ordinal in {}",
            m1["a.run"]
        );
    }

    #[test]
    fn nominal_spelling_checks_terminal_owner_segment() {
        assert!(nominal_spelling("app.State", "Ready"));
        assert!(nominal_spelling("app.MAX_SIZE", "VALUE"));
        assert!(!nominal_spelling("app.MAX_SIZE", "get"));
        assert!(!nominal_spelling("app.state", "Ready"));
    }

    #[test]
    fn deeply_dotted_initializer_does_not_stack_overflow() {
        let mut src = String::from("fn f(a: i32) -> i32 {\n    let x = a");
        for i in 0..5000 {
            src.push_str(&format!(".\ns{i}"));
        }
        src.push_str("\n    0\n}\n");
        let parsed = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || parse("deep_path.blood", src.as_bytes()))
            .expect("spawn parser thread")
            .join()
            .expect("deeply dotted initializer must not overflow stack");
        assert!(
            parsed
                .failures
                .iter()
                .any(|f| f.code == "E_PARSE_DEPTH_EXCEEDED"),
            "expected E_PARSE_DEPTH_EXCEEDED, got {:?}",
            parsed.failures
        );
    }
}
