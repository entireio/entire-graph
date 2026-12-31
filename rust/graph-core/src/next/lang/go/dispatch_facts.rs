//! Go declaration and receiver facts. Only compact paths leave the syntax tree.
use super::*;
#[path = "literals.rs"]
pub(crate) mod literals;
#[path = "sites.rs"]
pub(crate) mod sites;
use std::collections::{HashMap, HashSet};

use std::sync::Mutex;

// The tree stays in the extraction worker. Only the package anchor owns the
// ordered route rows, and a consumer must still match the package membership.
type Package = (Vec<String>, Vec<crate::syntax::registrations::GoRoutes>);

struct Prepared {
    facts: Box<Dispatch>,
    masks: Box<[(usize, usize)]>,
    full: bool,
}

pub(crate) struct Projection {
    dispatch: Mutex<Option<Prepared>>,
    pub(crate) package: Mutex<Option<Box<Package>>>,
}

impl Projection {
    pub(crate) fn prepare(file: &mut File, tree: &Tree, masks: &[(usize, usize)], full: bool) {
        let dispatch = std::str::from_utf8(&file.content)
            .ok()
            .filter(|src| src.ends_with('\n'))
            .map(|src| {
                let mut dispatch = Box::<Dispatch>::default();
                dispatch.read_tree(file, src, tree, masks, full);
                Prepared {
                    facts: dispatch,
                    masks: masks.into(),
                    full,
                }
            });
        file.project(crate::next::Projection::Go(Self {
            dispatch: Mutex::new(dispatch),
            package: Mutex::new(None),
        }));
    }

    pub(crate) fn get(file: &File) -> Option<&Self> {
        match file.projection() {
            Some(crate::next::Projection::Go(slot)) => Some(slot),
            _ => None,
        }
    }

    // For a package beyond the declaration worker's byte limit, the route
    // walk still owns a tree when the final spans become available. Refresh
    // only mismatched projections, never the declarations or cached rows.
    pub(crate) fn apply_routes(file: &File, tree: &Tree, masks: &[(usize, usize)]) {
        let Some(this) = Self::get(file) else { return };
        let mut slot = this
            .dispatch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(prior) = slot.as_mut() else { return };
        if prior.masks.as_ref() == masks {
            return;
        }
        let Ok(src) = std::str::from_utf8(&file.content) else {
            return;
        };
        let mut facts = Box::<Dispatch>::default();
        facts.read_tree(file, src, tree, masks, prior.full);
        prior.facts = facts;
        prior.masks = masks.into();
    }

    pub(crate) fn take(&self, masks: &[(usize, usize)]) -> Option<Box<Dispatch>> {
        let mut slot = self
            .dispatch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref()?.masks.as_ref() != masks {
            return None;
        }
        slot.take().map(|prepared| prepared.facts)
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Dispatch {
    pub imports: HashMap<String, literals::Imports>,
    pub aliases: HashMap<String, Vec<literals::Alias>>,
    pub literals: HashMap<String, Vec<literals::Site>>,
    pub function_values: HashMap<String, Vec<literals::Site>>,
    // Explicit instantiations and bare calls from a same-named method
    // require lexical scope, then package lookup after all files merge.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub direct_sites: HashMap<String, Vec<(literals::Site, bool)>>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub generic_functions: HashSet<String>,
    pub package_types: HashSet<String>,
    #[serde(with = "globals")]
    pub globals: HashMap<(String, String, String), Option<(String, Receiver)>>,
    pub embedded: HashMap<String, Vec<String>>,
    // Keep generic embedding separate from dispatch, which cannot
    // substitute type arguments when resolving promoted methods.
    pub generic_bases: HashMap<String, Vec<String>>,
    pub interface_bases: HashMap<String, Vec<String>>,
    pub plans: HashMap<String, Plan>,
    pub fields: HashMap<String, HashMap<String, String>>,
    pub interfaces: HashMap<String, usize>,
    pub results: HashMap<String, String>,
    pub pointers: HashSet<String>,
    pub packages: HashMap<String, String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Plan {
    pub flat: HashSet<String>,
    pub sites: Vec<(Receiver, String, String, Selector)>,
}

// Fits the padding previously occupied by the flat flag. A field token
// follows its operand and dot, so byte zero cannot be a selector offset.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Selector {
    pub flat: bool,
    pub offset: Option<std::num::NonZeroU32>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Receiver {
    pub root: String,
    /// Explicit arguments of the root receiver, in the declaring file's scope.
    #[serde(default, skip_serializing_if = "<[String]>::is_empty")]
    pub arguments: Box<[String]>,
    pub factory: bool,
    #[serde(alias = "new_type")]
    pub builtin_type: Option<String>,
    pub global: bool,
    first_multi: bool,
    pub addressable: bool,
    /// Bit i marks an addressable local after i selectors.
    pub stored_at: u16,
    pub steps: Vec<String>,
}

/// Steps from a collection to a value it holds.
pub(crate) const ELEMENT: &str = "[]";
pub(crate) const RECEIVED: &str = "<-";
const MAP: &str = "{}";
const ARRAY: &str = "[#]";

// Indexing a slice always yields an addressable value. Array elements
// inherit addressability, including implicit dereferencing of *[N]T.
pub(crate) fn element_type<'a>(ty: &'a str, step: &str, addr: bool) -> Option<(&'a str, bool)> {
    if step == RECEIVED {
        return Some((ty.strip_prefix(RECEIVED)?, false));
    }
    if let Some(item) = ty.strip_prefix(MAP) {
        return Some((item, false));
    }
    if let Some(item) = ty.strip_prefix(ELEMENT) {
        return Some((item, true));
    }
    let array = ty.strip_prefix('*').unwrap_or(ty);
    Some((array.strip_prefix(ARRAY)?, addr || ty.starts_with('*')))
}

// The name a type or a collection of it is spelled with.
fn base_type(name: &str) -> &str {
    name.trim_start_matches(['*', '[', ']', '#', '{', '}', '<', '-'])
}

// Type arguments may be wrapped in type_elem nodes. Keep their positions
// even when an individual argument cannot be resolved.
fn type_arguments(mut ty: Node) -> Vec<Node> {
    while matches!(ty.ty(), b"pointer_type" | b"parenthesized_type") {
        let Some(inner) = children(ty).first().copied() else {
            return vec![];
        };
        ty = inner;
    }
    if ty.ty() != b"generic_type" {
        return vec![];
    }
    ty.children()
        .into_iter()
        .find(|n| n.ty() == b"type_arguments")
        .map(children)
        .unwrap_or_default()
}

fn receiver_parameters(decl: Node) -> Vec<Node> {
    decl.field(b"receiver")
        .and_then(|r| r.children().into_iter().find_map(|p| p.field(b"type")))
        .map(type_arguments)
        .unwrap_or_default()
}

// A method declares its own parameter names. Record a positional
// placeholder instead of looking those names up in the package.
fn method_result(decl: Node, ty: Node, src: &str) -> String {
    let mut result = dispatch_type(ty, src);
    let base = base_type(&result);
    if let Some(index) = receiver_parameters(decl)
        .iter()
        .position(|n| &src[n.start()..n.end()] == base)
    {
        result.truncate(result.len() - base.len());
        result.push_str(&format!("${index}"));
    }
    result
}

impl Receiver {
    fn declared(ty: Node, src: &str, scope: &Scope) -> Self {
        let arguments = type_arguments(ty)
            .into_iter()
            .map(|arg| {
                let name = dispatch_type(arg, src);
                if scope.shadows(base_type(&name).split('.').next().unwrap_or_default()) {
                    String::new()
                } else {
                    name
                }
            })
            .collect();
        Self {
            root: dispatch_type(ty, src),
            arguments,
            ..Default::default()
        }
    }

    // The value one step into this one.
    fn step(&self, step: &str) -> Option<Self> {
        let known = !self.root.is_empty()
            || (self.first_multi && step == ELEMENT && crate::next::use_family("Go"));
        known.then(|| {
            let mut next = self.clone();
            next.steps.push(step.to_owned());
            next
        })
    }

    // A range value may derive from a multi-result initializer. Its name
    // still denotes a local, even if the collection type was unavailable.
    pub(crate) fn ranged_result(&self) -> bool {
        self.first_multi && self.steps.last().is_some_and(|step| step == ELEMENT)
    }
}

// A single declared result determines the next receiver, including when
// the declaration is an interface requirement with no known implementer.
fn single_result(decl: Node) -> Option<Node> {
    let r = decl.field(b"result")?;
    if r.ty() != b"parameter_list" {
        return Some(r);
    }
    match children(r).as_slice() {
        [p] if p
            .children()
            .iter()
            .filter(|c| c.ty() == b"identifier")
            .count()
            <= 1 =>
        {
            p.field(b"type")
        }
        _ => None,
    }
}

fn children(n: Node) -> Vec<Node> {
    n.children()
        .into_iter()
        .filter(|c| c.ty() != b"comment")
        .collect()
}

// Mirror Go's AST-based goDispatchType. Read the named nodes, not their
// intervening whitespace, comments, parentheses or generic arguments.
// Keep collection kinds distinct until the corresponding index or receive.
fn dispatch_type(mut node: Node, src: &str) -> String {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut name = String::new();
    loop {
        match node.ty() {
            b"type_identifier" | b"identifier" => {
                name.push_str(text(node));
                return name;
            }
            b"qualified_type" | b"selector_expression" => {
                let parts = children(node);
                let [package, member] = parts.as_slice() else {
                    return String::new();
                };
                if !matches!(package.ty(), b"identifier" | b"package_identifier") {
                    return String::new();
                }
                return format!("{name}{}.{}", text(*package), text(*member));
            }
            b"pointer_type" => name.push('*'),
            b"unary_expression" if text(node).starts_with('*') => name.push('*'),
            b"slice_type" | b"array_type" | b"map_type" | b"channel_type" => {
                name.push_str(match node.ty() {
                    b"channel_type" => RECEIVED,
                    b"map_type" => MAP,
                    b"array_type" => ARRAY,
                    _ => ELEMENT,
                });
                let Some(element) = node.field(b"element").or_else(|| node.field(b"value")) else {
                    return String::new();
                };
                node = element;
                continue;
            }
            // A callable may be an instantiated function or a conversion.
            // Like goDispatchType, peel its wrappers before looking it up.
            b"type_elem"
            | b"parenthesized_type"
            | b"generic_type"
            | b"parenthesized_expression"
            | b"index_expression"
            | b"type_instantiation_expression" => {}
            _ => return String::new(),
        }
        let Some(inner) = children(node).first().copied() else {
            return String::new();
        };
        node = inner;
    }
}

impl Dispatch {
    pub(crate) fn merge(&mut self, part: Self) {
        self.packages.extend(part.packages);
        self.imports.extend(part.imports);
        for (name, aliases) in part.aliases {
            self.aliases.entry(name).or_default().extend(aliases);
        }
        self.literals.extend(part.literals);
        self.function_values.extend(part.function_values);
        self.direct_sites.extend(part.direct_sites);
        self.generic_functions.extend(part.generic_functions);
        self.package_types.extend(part.package_types);
        self.pointers.extend(part.pointers);
        self.fields.extend(part.fields);
        self.embedded.extend(part.embedded);
        self.interface_bases.extend(part.interface_bases);
        self.generic_bases.extend(part.generic_bases);
        self.results.extend(part.results);
        self.plans.extend(part.plans);
        self.interfaces.extend(part.interfaces);
        for (key, value) in part.globals {
            self.globals
                .entry(key)
                .and_modify(|g| *g = None)
                .or_insert(value);
        }
    }

    pub(crate) fn scan(&mut self, f: &File, masks: &[(usize, usize)], full: bool) {
        let Ok(src) = std::str::from_utf8(&f.content) else {
            return;
        };
        // Go inserts a semicolon at EOF. The grammar can instead report
        // a missing newline after the last alias, losing every binding in
        // the file. Supply that terminator without moving any token.
        let terminated;
        let src = if src.ends_with('\n') {
            src
        } else {
            terminated = format!("{src}\n");
            &terminated
        };
        let mut parser = Parser::new(unsafe { tree_sitter_go() });
        let Some(mut tree) = parser.parse(src.as_bytes()) else {
            return;
        };
        // The pinned grammar assumes new takes a type, even when shadowed.
        // Reuse the value scanner's retry so new(expr) cannot hide other calls.
        if unsafe { ts_tree_root_node(tree.0) }.has_error() {
            if let Some(retry) = go_gap::retry_new_expression(src.as_bytes()) {
                tree = retry;
            }
        }
        self.read_tree(f, src, &tree, masks, full);
    }

    pub(crate) fn read_tree(
        &mut self,
        f: &File,
        src: &str,
        tree: &Tree,
        masks: &[(usize, usize)],
        full: bool,
    ) {
        let root = unsafe { ts_tree_root_node(tree.0) };
        let declarations = root.children();
        if !declarations
            .iter()
            .any(|node| node.ty() == b"package_clause" && !node.has_error())
        {
            return;
        }
        let by_offset: HashMap<_, _> = f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "type" | "function" | "method"))
            .map(|s| (s.source_start_byte, &s.id))
            .collect();
        // Fast emits no site evidence. Keep only one occurrence for each
        // owner and bound name, including the offset of a shadowing local.
        let mut seen = HashSet::new();
        let route_spans: HashSet<_> = masks.iter().copied().collect();
        let mut sites: HashMap<&String, Vec<literals::Site>> = HashMap::new();
        let mut record = |owner: usize, site: literals::Site| {
            let id = by_offset.get(&owner).copied().unwrap_or(&f.id);
            if full || seen.insert((id, site.target.clone())) {
                sites.entry(id).or_default().push(site);
            }
        };
        let text = |n: Node| &src[n.start()..n.end()];
        // An unrelated syntax error must not erase intact file bindings.
        // Keep body plans and literal sites restricted to a clean tree.
        let incomplete = root.has_error();
        for decl in declarations {
            match decl.ty() {
                b"package_clause" if !decl.has_error() => {
                    if let Some(name) = children(decl).first() {
                        self.packages.insert(f.path.clone(), text(*name).to_owned());
                    }
                }
                b"import_declaration" => {
                    let mut specs = decl.children();
                    while let Some(spec) = specs.pop() {
                        if spec.ty() == b"import_spec_list" {
                            specs.extend(spec.children());
                            continue;
                        }
                        if spec.ty() != b"import_spec" || spec.has_error() {
                            continue;
                        }
                        let Some(path) = spec.field(b"path") else {
                            continue;
                        };
                        let Some(path) = literals::unquote(text(path)) else {
                            continue;
                        };
                        self.imports
                            .entry(f.path.clone())
                            .or_default()
                            .add(spec.field(b"name").map(text), path);
                    }
                }
                b"type_declaration" if incomplete => {
                    for spec in decl.children() {
                        if spec.ty() == b"type_alias" && !spec.has_error() {
                            self.type_alias(spec, &f.path, src);
                        }
                    }
                }
                _ if incomplete => continue,
                b"var_declaration" | b"const_declaration" => {
                    plan(decl, decl, src, None, &by_offset, &mut record, None);
                    if !full || decl.ty() != b"var_declaration" {
                        continue;
                    }
                    let Some(pkg) = self.packages.get(&f.path) else {
                        continue;
                    };
                    let dir = f.path.rsplit_once('/').map_or("", |(d, _)| d);
                    let mut specs = decl.children();
                    while let Some(n) = specs.pop() {
                        if n.ty() == b"var_spec_list" {
                            specs.extend(n.children());
                            continue;
                        }
                        if n.ty() != b"var_spec" {
                            continue;
                        }
                        for (id, mut p) in variables(n, src, &Scope::default()) {
                            if p.global || !p.steps.is_empty() {
                                p = Receiver::default()
                            }
                            let key = (dir.into(), pkg.clone(), text(id).to_string());
                            self.globals
                                .entry(key)
                                .and_modify(|g| *g = None)
                                .or_insert_with(|| Some((f.path.clone(), p.clone())));
                        }
                    }
                }
                b"type_declaration" => {
                    for spec in decl.children() {
                        if !matches!(spec.ty(), b"type_spec" | b"type_alias") {
                            continue;
                        }
                        if let Some(&id) = by_offset.get(&spec.start()) {
                            self.package_types.insert(id.clone());
                            literals::header_literals(spec, src, &by_offset, &mut record);
                        } else if spec.ty() == b"type_alias" {
                            self.type_alias(spec, &f.path, src);
                            literals::header_literals(spec, src, &by_offset, &mut record);
                        }
                        let generic = spec.field(b"type_parameters").is_some();
                        if !full || spec.ty() != b"type_spec" {
                            continue;
                        }
                        let (Some(&id), Some(ty)) =
                            (by_offset.get(&spec.start()), spec.field(b"type"))
                        else {
                            continue;
                        };
                        match ty.ty() {
                            // What ranging over a named collection yields.
                            b"slice_type" | b"array_type" | b"map_type" | b"channel_type"
                                if !generic =>
                            {
                                let step = if ty.ty() == b"channel_type" {
                                    RECEIVED
                                } else {
                                    ELEMENT
                                };
                                self.fields
                                    .entry(id.clone())
                                    .or_default()
                                    .insert(step.into(), dispatch_type(ty, src));
                            }
                            b"interface_type" => {
                                let reqs = children(ty);
                                let bases = self.interface_bases.entry(id.clone()).or_default();
                                for &req in &reqs {
                                    if req.ty() == b"type_elem" {
                                        // A union or ~T constraint is not an embedded interface.
                                        if let [elem] = children(req).as_slice() {
                                            let name = dispatch_type(*elem, src);
                                            if !name.is_empty() {
                                                bases.push(name);
                                            }
                                        }
                                    }
                                    if generic {
                                        continue;
                                    }
                                    if let (Some(&method), Some(t)) =
                                        (by_offset.get(&req.start()), single_result(req))
                                    {
                                        self.results.insert(method.clone(), dispatch_type(t, src));
                                    }
                                }
                                if !generic
                                    && reqs
                                        .iter()
                                        .all(|r| matches!(r.ty(), b"method_elem" | b"method_spec"))
                                {
                                    self.interfaces.insert(id.clone(), reqs.len());
                                }
                            }
                            b"struct_type" => {
                                if generic {
                                    for field in ty.children().into_iter().flat_map(Node::children)
                                    {
                                        if field.field(b"name").is_none() {
                                            if let Some(t) = field.field(b"type") {
                                                self.generic_bases
                                                    .entry(id.clone())
                                                    .or_default()
                                                    .push(dispatch_type(t, src));
                                            }
                                        }
                                    }
                                    continue;
                                }
                                let fields = self.fields.entry(id.clone()).or_default();
                                for field in ty.children().into_iter().flat_map(Node::children) {
                                    let Some(t) = field.field(b"type") else {
                                        continue;
                                    };
                                    if field.field(b"name").is_none() {
                                        let mut ty = dispatch_type(t, src);
                                        if text(field).starts_with('*') && !ty.starts_with('*') {
                                            ty.insert(0, '*')
                                        }
                                        let name = ty
                                            .trim_start_matches('*')
                                            .rsplit('.')
                                            .next()
                                            .unwrap_or("");
                                        fields.insert(name.into(), ty.clone());
                                        self.embedded.entry(id.clone()).or_default().push(ty);
                                    }
                                    for name in field
                                        .children()
                                        .into_iter()
                                        .filter(|n| n.ty() == b"field_identifier")
                                    {
                                        fields
                                            .entry(text(name).into())
                                            .and_modify(String::clear)
                                            .or_insert_with(|| dispatch_type(t, src));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                b"function_declaration" | b"method_declaration" => {
                    let Some(&id) = by_offset.get(&decl.start()) else {
                        continue;
                    };
                    literals::header_literals(decl, src, &by_offset, &mut record);
                    if let Some(body) = decl.field(b"body") {
                        let selectors = (full && text(body).contains('.'))
                            .then_some((masks, f.call_exclusions.validation().is_some()));
                        let mut values = FunctionValues {
                            route_spans: &route_spans,
                            route_failure: route_spans.contains(&(0, f.content.len())),
                            sites: Vec::new(),
                            method: if decl.ty() == b"method_declaration" {
                                decl.field(b"name").map(text)
                            } else {
                                None
                            },
                            direct: Vec::new(),
                        };
                        let p = plan(
                            decl,
                            body,
                            src,
                            selectors,
                            &by_offset,
                            &mut record,
                            full.then_some(&mut values),
                        );
                        if !values.sites.is_empty() {
                            self.function_values.insert(id.clone(), values.sites);
                        }
                        if !values.direct.is_empty() {
                            self.direct_sites.insert(id.clone(), values.direct);
                        }
                        if let Some(p) = p {
                            self.plans.insert(id.clone(), p);
                        }
                    }
                    if !full {
                        continue;
                    }
                    if decl
                        .field(b"receiver")
                        .and_then(|r| r.children().into_iter().find_map(|p| p.field(b"type")))
                        .is_some_and(|t| dispatch_type(t, src).starts_with('*'))
                    {
                        self.pointers.insert(id.clone());
                    }
                    let generic = decl.field(b"type_parameters").is_some();
                    if generic {
                        if !crate::next::use_family("Go") {
                            continue;
                        }
                        self.generic_functions.insert(id.clone());
                    }
                    if let Some(t) = single_result(decl) {
                        let result = method_result(decl, t, src);
                        if generic {
                            // Set[T] has the same method set for every T.
                            // A bare T could instead name a type parameter,
                            // even if this package also declares a type T.
                            let mut scope = Scope::default();
                            scope.bind_type_parameters(decl, src);
                            let base = base_type(&result);
                            if scope.shadows(base.split('.').next().unwrap_or_default()) {
                                continue;
                            }
                        }
                        self.results.insert(id.clone(), result);
                    }
                }
                _ => {}
            }
        }
        self.literals
            .extend(sites.into_iter().map(|(id, sites)| (id.clone(), sites)));
    }
}

#[derive(Default)]
struct Frame {
    values: HashMap<String, Receiver>,
    // A local type or alias binds here. Opaque names still hide outer types.
    shadow: HashMap<String, Option<literals::Name>>,
}

#[derive(Default)]
struct Scope {
    local: Frame,
    outer: Vec<Frame>,
    max_depth: usize,
}

impl Scope {
    fn enter(&mut self) {
        self.outer.push(std::mem::take(&mut self.local));
        self.max_depth = self.max_depth.max(self.outer.len());
    }
    fn frames(&self) -> impl Iterator<Item = &Frame> {
        std::iter::once(&self.local).chain(self.outer.iter().rev())
    }

    fn bind_type_parameters(&mut self, decl: Node, src: &str) {
        for arg in receiver_parameters(decl) {
            self.local
                .shadow
                .insert(src[arg.start()..arg.end()].into(), None);
        }
        if let Some(params) = decl.field(b"type_parameters") {
            for p in params.children().into_iter().flat_map(Node::children) {
                if p.ty() == b"identifier" {
                    self.local
                        .shadow
                        .insert(src[p.start()..p.end()].into(), None);
                }
            }
        }
    }

    fn bind_parameters(&mut self, decl: Node, src: &str) {
        self.bind_type_parameters(decl, src);
        for list in [
            decl.field(b"parameters"),
            decl.field(b"receiver"),
            decl.field(b"result"),
        ]
        .into_iter()
        .flatten()
        {
            for p in list.children() {
                for n in p.children().into_iter().filter(|c| c.ty() == b"identifier") {
                    let mut value = p
                        .field(b"type")
                        .map(|t| Receiver::declared(t, src, self))
                        .unwrap_or_default();
                    if p.ty() == b"variadic_parameter_declaration" && !value.root.is_empty() {
                        value.root.insert_str(0, ELEMENT);
                    }
                    self.bind(&src[n.start()..n.end()], value);
                }
            }
        }
    }
    fn get(&self, name: &str) -> Option<&Receiver> {
        self.frames().find_map(|frame| frame.values.get(name))
    }
    fn shadows(&self, name: &str) -> bool {
        self.frames().any(|frame| frame.shadow.contains_key(name))
    }
    fn bind(&mut self, name: &str, mut p: Receiver) {
        if self.local.values.contains_key(name)
            || p.steps.len() >= 16
            || (p.stored_at == 0 && self.shadows(base_type(&p.root)))
        {
            p = Receiver::default()
        }
        p.stored_at |= 1 << p.steps.len();
        self.local.values.insert(name.into(), p);
    }
}

// Evaluate every RHS before installing any of the new names.
fn variables(n: Node, src: &str, bindings: &Scope) -> Vec<(Node, Receiver)> {
    let short = n.ty() == b"short_var_declaration";
    let ids: Vec<_> = if short {
        n.field(b"left").map(children).unwrap_or_default()
    } else {
        n.children()
            .into_iter()
            .filter(|c| c.ty() == b"identifier")
            .collect()
    };
    let rhs = n
        .field(if short { b"right" } else { b"value" })
        .map(children)
        .unwrap_or_default();
    let count = ids.len();
    ids.into_iter()
        .enumerate()
        .map(|(i, id)| {
            let p = if let Some(t) = n.field(b"type") {
                Receiver::declared(t, src, bindings)
            } else if count == rhs.len() {
                expr(rhs[i], src, bindings, 0).0
            } else {
                Receiver {
                    first_multi: short
                        && i == 0
                        && rhs.len() == 1
                        && rhs[0].ty() == b"call_expression",
                    ..Default::default()
                }
            };
            (id, p)
        })
        .collect()
}

fn plan(
    decl: Node,
    body: Node,
    src: &str,
    selectors: Option<(&[(usize, usize)], bool)>,
    by_offset: &HashMap<usize, &String>,
    record: &mut impl FnMut(usize, literals::Site),
    values: Option<&mut FunctionValues<'_>>,
) -> Option<Plan> {
    let mut plan = Plan::default();
    let depth = scan_scope(
        decl,
        body,
        src,
        Some(by_offset),
        values,
        &mut |callee, bindings, kind| {
            if let Occurrence::Literal(owner) = kind {
                if let Some(site) = literals::site(callee, src, bindings) {
                    record(owner, site);
                }
            } else if callee.ty() == b"selector_expression" {
                if let Some((masks, measured)) = selectors {
                    record_selector(callee, src, masks, bindings, &mut plan, measured);
                }
            }
        },
    );
    // Keep the existing receiver fallback at 64 nested scopes. Literal
    // targets and source positions do not depend on the receiver plan.
    if selectors.is_none() || depth >= 64 {
        return None;
    }
    // A site holds a receiver and two owned strings. Most functions have
    // only one or two sites, and the plan survives the repository merge.
    plan.sites.shrink_to_fit();
    Some(plan)
}

// Keep only facts needed to verify tokens selected by the resolver.
// A parameter, local value or local type can shadow a package function for
// part of a body. Its initializer still sees the preceding binding.
pub(super) fn validate_calls(root: Node, src: &[u8], facts: &mut super::call_sites::Validation) {
    let ranges = &mut facts.excluded;
    let Ok(src) = std::str::from_utf8(src) else {
        return;
    };
    let go = facts.go.get_or_insert_with(Default::default);
    for decl in root.children() {
        go.declaration(decl);
        let body = match decl.ty() {
            b"function_declaration" | b"method_declaration" => {
                if let Some(name) = decl.field(b"name") {
                    ranges.push(name.start()..name.end());
                }
                let Some(body) = decl.field(b"body") else {
                    continue;
                };
                body
            }
            b"var_declaration" => decl,
            _ => continue,
        };
        scan_scope(
            decl,
            body,
            src,
            None,
            None,
            &mut |callee, bindings, kind| {
                if matches!(kind, Occurrence::Field) {
                    go.field(callee, bindings, src);
                } else if callee.ty() == b"selector_expression" {
                    if let (Some(base), Some(member)) =
                        (callee.field(b"operand"), callee.field(b"field"))
                    {
                        let name = &src[base.start()..base.end()];
                        if base.ty() == b"identifier"
                            && bindings.get(name).is_none()
                            && !bindings.shadows(name)
                        {
                            go.qualifiers.push(member.start() as u32);
                        }
                    }
                } else if callee.ty() == b"identifier" {
                    let name = &src[callee.start()..callee.end()];
                    if bindings.get(name).is_some() || bindings.shadows(name) {
                        facts.bindings.insert(callee.start(), None);
                    }
                }
            },
        );
    }
    // The receiver pass uses binary search for unshadowed package names.
    go.qualifiers.sort_unstable();
}

struct FunctionValues<'a> {
    route_spans: &'a HashSet<(usize, usize)>,
    route_failure: bool,
    sites: Vec<literals::Site>,
    method: Option<&'a str>,
    direct: Vec<(literals::Site, bool)>,
}

// Keep direct calls distinct from identifiers passed as function values.
// In particular, do not turn a generic conversion into a callback.
fn function_values(n: Node, src: &str, bindings: &Scope, out: &mut FunctionValues<'_>) {
    enum Slot {
        Value,
        ExplicitCall,
        SameNameCall,
    }
    let mut add = |mut expr: Node, slot: Slot| {
        while matches!(expr.ty(), b"parenthesized_expression" | b"literal_element") {
            let Some(inner) = children(expr).first().copied() else {
                return;
            };
            expr = inner;
        }
        if out.route_spans.contains(&(expr.start(), expr.end())) {
            return;
        }
        let (qualifier, name) = match expr.ty() {
            b"identifier" => (None, expr),
            b"type_identifier" if matches!(slot, Slot::ExplicitCall) => (None, expr),
            b"qualified_type" if matches!(slot, Slot::ExplicitCall) => {
                let (Some(base), Some(name)) = (expr.field(b"package"), expr.field(b"name")) else {
                    return;
                };
                (Some(base), name)
            }
            b"selector_expression" => {
                let (Some(base), Some(field)) = (expr.field(b"operand"), expr.field(b"field"))
                else {
                    return;
                };
                if base.ty() != b"identifier" {
                    return;
                }
                (Some(base), field)
            }
            _ => return,
        };
        let text = |node: Node| &src[node.start()..node.end()];
        let root = text(qualifier.unwrap_or(name));
        if root == "_" || bindings.get(root).is_some() || bindings.shadows(root) {
            return;
        }
        let site = literals::Site {
            target: literals::Name {
                name: text(name).into(),
                qualifier: qualifier.map(|q| text(q).into()),
                local: None,
            },
            token: name.start()..name.end(),
            line: name.start_line(),
        };
        match slot {
            Slot::Value => out.sites.push(site),
            Slot::ExplicitCall => out.direct.push((site, true)),
            Slot::SameNameCall => out.direct.push((site, false)),
        }
    };
    match n.ty() {
        // The grammar parses F[T](x) as a conversion and F[T](x,y)
        // as a call. Only a visible generic function can prove a call.
        b"type_conversion_expression" if crate::next::use_family("Go") => {
            if let Some(name) = n
                .field(b"type")
                .filter(|t| t.ty() == b"generic_type")
                .and_then(|t| t.field(b"type"))
            {
                add(name, Slot::ExplicitCall);
            }
        }
        b"call_expression" => {
            // A failed route walk leaves a whole-file mask, with no precise
            // handler positions. Keep unrelated callbacks in the same file.
            if out.route_failure && registrations::go_route_callee(n, src).is_some() {
                return;
            }
            if crate::next::use_family("Go") {
                if let Some(callee) = n.field(b"function") {
                    if n.field(b"type_arguments").is_some() {
                        add(callee, Slot::ExplicitCall);
                    } else if callee.ty() == b"identifier"
                        && out.method == Some(&src[callee.start()..callee.end()])
                    {
                        add(callee, Slot::SameNameCall);
                    }
                }
            }
            if let Some(args) = n.field(b"arguments") {
                children(args)
                    .into_iter()
                    .for_each(|arg| add(arg, Slot::Value));
            }
        }
        b"literal_value" => children(n)
            .into_iter()
            .for_each(|arg| add(arg, Slot::Value)),
        // In a keyed element the grammar leaves the key and value
        // unnamed. Neither the key nor the channel is a function value.
        b"keyed_element" | b"send_statement" => {
            if let Some(value) = children(n).last().copied() {
                add(value, Slot::Value);
            }
        }
        b"assignment_statement" | b"short_var_declaration" | b"var_spec" | b"return_statement" => {
            let values = match n.ty() {
                b"var_spec" => n.field(b"value"),
                b"return_statement" => children(n)
                    .into_iter()
                    .find(|c| c.ty() == b"expression_list"),
                _ => n.field(b"right"),
            };
            if let Some(values) = values {
                children(values)
                    .into_iter()
                    .for_each(|arg| add(arg, Slot::Value));
            }
        }
        _ => {}
    }
}

enum Occurrence {
    Call,
    Field,
    Literal(usize),
}

// The parser already bounds tree depth. Keep the binding stack on the heap
// so nested blocks cannot silently drop literals or exclude the whole body
// from source positions at a smaller call-stack limit.
fn scan_scope(
    decl: Node,
    body: Node,
    src: &str,
    owners: Option<&HashMap<usize, &String>>,
    mut values: Option<&mut FunctionValues<'_>>,
    visit: &mut impl FnMut(Node, &Scope, Occurrence),
) -> usize {
    enum Step {
        Visit(Node),
        Bind(Node),
        RestoreOwner(usize),
        Leave,
    }
    let text = |n: Node| &src[n.start()..n.end()];
    let mut bindings = Scope::default();
    let mut owner = decl.start();
    bindings.bind_parameters(decl, src);
    // Process initializers in the enclosing environment and install
    // their names on exit. Nested blocks inherit only visible bindings.
    let mut todo = vec![Step::Visit(body)];
    while let Some(step) = todo.pop() {
        let (n, exiting) = match step {
            Step::Visit(n) => (n, false),
            Step::Bind(n) => (n, true),
            Step::RestoreOwner(previous) => {
                owner = previous;
                continue;
            }
            Step::Leave => {
                bindings.local = bindings.outer.pop().unwrap_or_default();
                continue;
            }
        };
        // Initializers see the outer binding until their declaration ends.
        if !exiting {
            if let Some(out) = values.as_deref_mut() {
                function_values(n, src, &bindings, out);
            }
        }
        if !exiting
            && matches!(
                n.ty(),
                b"var_spec"
                    | b"const_spec"
                    | b"short_var_declaration"
                    | b"range_clause"
                    | b"receive_statement"
            )
        {
            todo.push(Step::Bind(n));
            todo.extend(n.children().into_iter().rev().map(Step::Visit));
            continue;
        }
        if !exiting
            && matches!(
                n.ty(),
                b"block"
                    | b"if_statement"
                    | b"for_statement"
                    | b"expression_switch_statement"
                    | b"type_switch_statement"
                    | b"expression_case"
                    | b"type_case"
                    | b"default_case"
                    | b"communication_case"
            )
            && (n.start() != body.start() || n.end() != body.end())
        {
            bindings.enter();
            todo.push(Step::Leave);
        }
        // Declaration ownership ends with the header. The declared name
        // stays in lexical scope for subsequent uses in the same block.
        if owners.is_some_and(|offsets| literals::owns_header(n, offsets)) {
            todo.push(Step::RestoreOwner(owner));
            owner = n.start();
        }
        match n.ty() {
            b"func_literal" => {
                // A function literal's parameter names only bind in its body.
                if let Some(offsets) = owners {
                    for (node, from) in literals::header(n, owner, offsets) {
                        visit(node, &bindings, Occurrence::Literal(from));
                    }
                }
                if let Some(body) = n.field(b"body") {
                    bindings.enter();
                    bindings.bind_parameters(n, src);
                    todo.push(Step::Leave);
                    todo.extend(body.children().into_iter().rev().map(Step::Visit));
                }
                continue;
            }
            b"type_spec" | b"type_alias" => {
                if let Some(name) = n.field(b"name") {
                    let name = text(name);
                    let target = if owners.is_none() {
                        None
                    } else if n.ty() == b"type_spec" {
                        Some(literals::Name::local(name, n.start()))
                    } else {
                        bindings.local.shadow.insert(name.into(), None);
                        literals::alias_target(n, src, &bindings)
                    };
                    bindings.local.shadow.insert(name.into(), target);
                }
            }
            b"type_switch_statement" if !exiting => {
                // Visit the initializer and guard before the switch variable
                // comes into scope in the clauses.
                let children = n.children();
                let first_case = children
                    .iter()
                    .position(|c| matches!(c.ty(), b"type_case" | b"default_case"))
                    .unwrap_or(children.len());
                let (guard, cases) = children.split_at(first_case);
                todo.extend(cases.iter().rev().copied().map(Step::Visit));
                todo.push(Step::Bind(n));
                todo.extend(guard.iter().rev().copied().map(Step::Visit));
                continue;
            }
            b"var_spec" | b"const_spec" | b"short_var_declaration" => {
                for (id, p) in variables(n, src, &bindings) {
                    if text(id) != "_"
                        && (n.ty() != b"short_var_declaration"
                            || !bindings.local.values.contains_key(text(id)))
                    {
                        bindings.bind(text(id), p)
                    }
                }
            }
            b"range_clause" | b"type_switch_statement" | b"receive_statement"
                if n.all_children().iter().any(|c| c.ty() == b":=") =>
            {
                if let Some(left) = n.field(b"left").or_else(|| n.field(b"alias")) {
                    // Ranging yields a channel's values in its first
                    // variable and a collection's in its second.
                    let ranged = (n.ty() == b"range_clause")
                        .then(|| n.field(b"right"))
                        .flatten()
                        .map(|right| expr(right, src, &bindings, 0).0);
                    let steps = [RECEIVED, ELEMENT].into_iter().map(Some);
                    for (id, step) in children(left)
                        .into_iter()
                        .zip(steps.chain(std::iter::repeat(None)))
                    {
                        let value = ranged.as_ref().zip(step).and_then(|(r, step)| r.step(step));
                        bindings.bind(text(id), value.unwrap_or_default())
                    }
                }
            }
            b"selector_expression" if owners.is_none() => visit(n, &bindings, Occurrence::Field),
            b"composite_literal" if owners.is_some() => {
                visit(n, &bindings, Occurrence::Literal(owner))
            }
            b"call_expression" => {
                if let Some(callee) = n.field(b"function") {
                    visit(callee, &bindings, Occurrence::Call);
                }
            }
            _ => {}
        }
        if !exiting {
            todo.extend(n.children().into_iter().rev().map(Step::Visit));
        }
    }
    bindings.max_depth
}

fn record_selector(
    sel: Node,
    src: &str,
    masks: &[(usize, usize)],
    bindings: &Scope,
    plan: &mut Plan,
    measured: bool,
) {
    let text = |n: Node| &src[n.start()..n.end()];
    let (Some(base), Some(method)) = (sel.field(b"operand"), sel.field(b"field")) else {
        return;
    };
    if masks
        .iter()
        .any(|&(a, b)| a <= sel.start() && sel.start() < b)
    {
        return;
    }
    let (p, detail) = expr(base, src, bindings, 0);
    let offset = if measured {
        std::num::NonZeroU32::new(method.start() as u32)
    } else {
        None
    };
    let method = text(method);
    let known = !p.root.is_empty() && (p.stored_at != 0 || !bindings.shadows(base_type(&p.root)));
    // Only the lexical receiver can qualify this site for flat lookup.
    let flat = base.ty() == b"identifier" && bindings.get(text(base)).is_none_or(|b| b.first_multi);
    // Even an unresolved first result participates in per-site flat lookup.
    let ranged = p.ranged_result();
    if known || (flat && p.first_multi) {
        plan.sites.push((
            p,
            method.into(),
            format!("{detail}.{method}"),
            Selector {
                flat: flat && !ranged,
                offset,
            },
        ));
    } else if flat {
        plan.flat.insert(format!("{}.{method}", text(base)));
    }
}

fn expr(mut n: Node, src: &str, bindings: &Scope, depth: usize) -> (Receiver, String) {
    if depth >= 16 {
        return Default::default();
    }
    // Parentheses do not consume a selector step in Go's ast.Unparen.
    while n.ty() == b"parenthesized_expression" {
        let Some(inner) = children(n).first().copied() else {
            return Default::default();
        };
        n = inner;
    }
    let text = |n: Node| &src[n.start()..n.end()];
    match n.ty() {
        b"identifier" => {
            let mut p = bindings.get(text(n)).cloned().unwrap_or_else(|| Receiver {
                root: text(n).into(),
                global: true,
                ..Default::default()
            });
            if p.stored_at & 1 != 0 {
                p.addressable = true
            }
            return (p, text(n).into());
        }
        b"unary_expression" if text(n).starts_with('&') => {
            if let Some(v) = n.field(b"operand") {
                let (mut p, s) = expr(v, src, bindings, depth + 1);
                p.addressable = true;
                return (p, format!("(&{s})"));
            }
        }
        b"unary_expression" if text(n).starts_with(RECEIVED) => {
            if let Some(v) = n.field(b"operand") {
                let (p, s) = expr(v, src, bindings, depth + 1);
                return (p.step(RECEIVED).unwrap_or_default(), format!("(<-{s})"));
            }
        }
        b"index_expression" => {
            if let Some(v) = n.field(b"operand") {
                let (p, s) = expr(v, src, bindings, depth + 1);
                return (p.step(ELEMENT).unwrap_or_default(), format!("{s}[]"));
            }
        }
        b"slice_expression" => {
            if let Some(v) = n.field(b"operand") {
                return expr(v, src, bindings, depth + 1);
            }
        }
        b"composite_literal" => {
            if let Some(t) = n.field(b"type") {
                let value = Receiver::declared(t, src, bindings);
                let detail = format!("{}{{}}", value.root);
                return (value, detail);
            }
        }
        b"selector_expression" | b"call_expression" | b"type_conversion_expression" => {
            let call = n.ty() != b"selector_expression";
            let Some(fun) = n
                .field(b"function")
                .or_else(|| n.field(b"type"))
                .or((!call).then_some(n))
            else {
                return Default::default();
            };
            if let (Some(base), Some(field)) = (fun.field(b"operand"), fun.field(b"field")) {
                if !call || base.ty() != b"identifier" || bindings.get(text(base)).is_some() {
                    let (mut p, s) = expr(base, src, bindings, depth + 1);
                    let step = format!("{}{}", text(field), if call { "()" } else { "" });
                    let detail = format!("{s}.{step}");
                    p.steps.push(step);
                    return (p, detail);
                }
            }
            if call {
                let root = dispatch_type(fun, src);
                if root.is_empty() || bindings.get(&root).is_some() {
                    return Default::default();
                }
                // Resolve package-level shadowing after merging all files.
                let builtin_type = matches!(root.as_str(), "new" | "make")
                    .then(|| {
                        let args = children(n.field(b"arguments")?);
                        let arg = match (root.as_str(), args.as_slice()) {
                            ("new", [arg]) => *arg,
                            ("make", [arg, ..]) if args.len() <= 3 => *arg,
                            _ => return None,
                        };
                        let name = dispatch_type(arg, src);
                        let base = base_type(&name).split('.').next()?;
                        (!name.is_empty()
                            && bindings.get(base).is_none()
                            && !bindings.shadows(base))
                        .then(|| {
                            if root == "new" {
                                format!("*{name}")
                            } else {
                                name
                            }
                        })
                    })
                    .flatten();
                let detail = format!("{root}()");
                return (
                    Receiver {
                        root,
                        factory: true,
                        builtin_type,
                        ..Default::default()
                    },
                    detail,
                );
            }
        }
        _ => {}
    }
    Default::default()
}

// JSON objects cannot use the tuple (directory, package, name) as a key.
mod globals {
    use super::*;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    type Key = (String, String, String);
    type Value = Option<(String, Receiver)>;
    pub(super) fn serialize<S: Serializer>(
        m: &HashMap<Key, Value>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        m.iter().collect::<Vec<_>>().serialize(s)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<HashMap<Key, Value>, D::Error> {
        Ok(Vec::<(Key, Value)>::deserialize(d)?.into_iter().collect())
    }
}
