//! Resolve only lexical TypeScript namespace receivers. A dotted call
//! on an ordinary object never becomes a bare workspace name.
#[path = "astro_client.rs"]
pub(crate) mod astro_client;
#[path = "dependencies.rs"]
mod dependencies;
pub(crate) use dependencies::export_stamp;
#[path = "ejs_calls.rs"]
pub(crate) mod ejs_calls;
#[path = "object_calls.rs"]
mod object_calls;
#[path = "properties.rs"]
mod properties;
pub(crate) use properties::PropertyType;
#[path = "specs.rs"]
pub(crate) mod specs;
#[path = "stores.rs"]
pub(crate) mod stores;
use super::{tree_sitter_tsx, tree_sitter_typescript, ts_tree_root_node, File, Node, Parser};
use std::collections::{BTreeSet, HashMap, HashSet};

/// A truncated declaration walk and a truncated scope walk omit different
/// facts. On affected files, independently check the scope tree before
/// merging diagnostics. Keep raw parser results free of relation metadata.
pub(crate) fn check_truncation(file: &mut File) {
    if !matches!(
        file.language.as_str(),
        "JavaScript" | "TypeScript" | "Vue" | "Svelte" | "Astro"
    ) || !file.failures.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "E_PARSE_DEPTH_EXCEEDED" | "E_PARSE_TIMEOUT"
        ) || d.detail.contains("AST nesting also exceeded")
    }) {
        return;
    }
    let (code, effect, detail) = match scope_truncated(file) {
        Some(false) => return,
        Some(true) => (
            "E_PARSE_DEPTH_EXCEEDED",
            "relation-phase scope walk truncated at the parser depth limit; calls nested deeper than that were not classified",
            format!("AST nesting exceeded the {}-level walk limit during relation construction", super::LIMIT),
        ),
        None => (
            "E_PARSE_TIMEOUT",
            "relation-phase scope parse failed; namespace-qualified call classification skipped for this file",
            "context deadline exceeded: tree-sitter scope parse exceeded 5s".to_owned(),
        ),
    };
    if let Some(d) = file.failures.iter_mut().find(|d| d.code == code) {
        d.detail.push_str("; also: ");
        d.detail.push_str(&detail);
        d.effect_on_semantic_completeness.push_str("; also: ");
        d.effect_on_semantic_completeness.push_str(effect);
    } else {
        let mut d = super::diagnostic(&file.path, code, detail);
        d.effect_on_semantic_completeness = effect.into();
        file.failures.push(d);
    }
}

fn scope_truncated(file: &File) -> Option<bool> {
    use std::borrow::Cow;
    let mut src = Cow::Borrowed(file.content.as_slice());
    let grammar = unsafe {
        match file.path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
            "ets" | "ts" | "mts" | "cts" | "vue" | "astro" | "svelte" => {
                src = Cow::Owned(super::mask::typescript(&src, false));
                tree_sitter_typescript()
            }
            "tsx" => tree_sitter_tsx(),
            _ if super::flow::detected(&src) => {
                src = Cow::Owned(super::flow::mask(&src));
                tree_sitter_tsx()
            }
            "jsx" => tree_sitter_tsx(),
            _ => super::tree_sitter_javascript(),
        }
    };
    let mut parser = Parser::new(grammar);
    for pass in 0..=4 {
        let tree = if pass == 0 && file.language == "TypeScript" {
            super::dialect::parse(
                &mut parser,
                (super::Language::TypeScript, &file.path),
                &file.content,
                &mut src,
            )?
        } else {
            parser.parse(&src)?
        };
        let root = unsafe { ts_tree_root_node(tree.0) };
        if pass < 4 && root.has_error() && super::mask::jsx(root, src.to_mut()) {
            continue;
        }
        let mut stack = vec![(root, 0)];
        while let Some((n, depth)) = stack.pop() {
            if depth >= super::LIMIT {
                return Some(true);
            }
            stack.extend(n.children().into_iter().map(|child| (child, depth + 1)));
        }
        break;
    }
    Some(false)
}

type RuntimeImports = Vec<(String, String, String)>;

pub(crate) enum ComponentScript<'a> {
    Vue(&'a mut VueScript),
    SvelteModule(&'a mut RuntimeImports),
    SvelteInstance(&'a RuntimeImports, &'a [&'a crate::model::Symbol]),
}

#[derive(Default)]
pub(crate) struct VueScript {
    pub refs: Vec<RefCall>,
    pub components: Vec<LocalComponent>,
    pub setup_bindings: Vec<(String, bool)>,
    /// Explicit setup return keys mapped to their runtime import names.
    pub setup_imports: HashMap<String, String>,
    pub setup_values: HashMap<String, (String, usize)>,
}

#[derive(Default)]
pub(crate) struct LocalComponent {
    pub tag: String,
    pub local: String,
    pub loader: String,
}

// Only the exported options and top-level setup macro own the template.
// Follow simple const references, never arbitrary nested objects or sibling calls.
fn script_options(
    root: Node,
    src: &[u8],
    setup: Option<&std::ops::Range<usize>>,
) -> (Vec<LocalComponent>, Option<Node>) {
    let mut setup_fn = None;
    static LOADER: std::sync::LazyLock<crate::next::pattern::Regex> = std::sync::LazyLock::new(
        || {
            crate::next::pattern::Regex::new(
                r#"^\(\s*\)\s*=>\s*import\s*\((?:\s*(?:/\*(?s:.*?)\*/|//[^\n]*\n))*\s*['"]([^'"]+)['"]\s*\)$"#,
            )
        },
    );
    let mut constants = HashMap::new();
    for stmt in root.children() {
        if stmt.ty() == b"class_declaration" {
            if let Some(name) = stmt.field(b"name") {
                constants.insert(text(src, name), stmt);
            }
            continue;
        }
        if stmt.ty() != b"lexical_declaration" || !text(src, stmt).starts_with("const") {
            continue;
        }
        for decl in stmt.children() {
            if let (Some(name), Some(value)) = (
                decl.field(b"name").filter(|n| n.ty() == b"identifier"),
                decl.field(b"value"),
            ) {
                constants.insert(text(src, name), value);
            }
        }
    }
    let first = |n: Node| {
        n.children()
            .into_iter()
            .find(|child| child.ty() != b"comment")
    };
    let resolve = |mut n: Node| {
        for _ in 0..16 {
            n = match n.ty() {
                b"identifier" | b"shorthand_property_identifier" => *constants.get(text(src, n))?,
                b"parenthesized_expression" | b"as_expression" | b"satisfies_expression" => {
                    first(n)?
                }
                _ => return Some(n),
            };
        }
        None
    };
    let pair = |n: Node| match n.ty() {
        b"shorthand_property_identifier" => (Some(n), Some(n)),
        b"method_definition" => (n.field(b"name"), None),
        _ => (n.field(b"key"), n.field(b"value")),
    };
    let key = |n: Node| text(src, n).trim_matches(['\'', '"']);
    // The default keyword is unnamed. Check gaps between named nodes
    // so a decorator argument or comment cannot turn a sibling into an owner.
    let default_class = |stmt: Node| {
        let class = stmt
            .field(b"declaration")
            .filter(|n| n.ty() == b"class_declaration")?;
        let mut start = stmt.start();
        for child in stmt.children() {
            if src[start..child.start()]
                .split(u8::is_ascii_whitespace)
                .any(|word| word == b"default")
            {
                return Some(class);
            }
            start = child.end();
        }
        None
    };
    // Decorators may precede export or be attached directly to the class.
    let class_options = |stmt: Node, class: Node| {
        stmt.children()
            .into_iter()
            .chain(class.children())
            .filter(|n| n.ty() == b"decorator")
            .find_map(|dec| {
                let call = first(dec).filter(|n| n.ty() == b"call_expression")?;
                match text(src, call.field(b"function")?) {
                    "Component" | "Options" => first(call.field(b"arguments")?).and_then(resolve),
                    _ => None,
                }
            })
    };
    let mut out = Vec::new();
    for stmt in root.children() {
        let mut setup_macro = false;
        let options = match stmt.ty() {
            b"export_statement" => {
                let Some(owner) = stmt
                    .field(b"value")
                    .and_then(resolve)
                    .or_else(|| default_class(stmt))
                else {
                    continue;
                };
                if matches!(owner.ty(), b"class_declaration" | b"class") {
                    class_options(stmt, owner)
                } else {
                    Some(owner)
                }
            }
            b"expression_statement" => {
                let Some(expr) = first(stmt) else { continue };
                if expr.ty() == b"assignment_expression"
                    && expr
                        .field(b"left")
                        .is_some_and(|n| text(src, n) == "module.exports")
                {
                    expr.field(b"right").and_then(resolve)
                } else if setup.is_some_and(|r| r.contains(&stmt.start())) {
                    setup_macro = true;
                    Some(expr)
                } else {
                    continue;
                }
            }
            _ => continue,
        };
        let Some(mut obj) = options else { continue };
        if obj.ty() == b"call_expression" {
            let Some(f) = obj.field(b"function") else {
                continue;
            };
            match (setup_macro, text(src, f)) {
                (true, "defineOptions")
                | (false, "defineComponent" | "Vue.defineComponent" | "Vue.extend") => {}
                _ => continue,
            }
            let Some(arg) = obj.field(b"arguments").and_then(first).and_then(resolve) else {
                continue;
            };
            obj = arg;
        } else if setup_macro {
            continue;
        }
        if obj.ty() != b"object" {
            continue;
        }
        for option in obj.children() {
            let (Some(name), value) = pair(option) else {
                continue;
            };
            if !setup_macro && key(name) == "setup" {
                setup_fn = if option.ty() == b"method_definition" {
                    Some(option)
                } else {
                    value.and_then(resolve)
                };
                continue;
            }
            let Some(value) = value else { continue };
            if key(name) != "components" {
                continue;
            }
            let Some(group) = resolve(value).filter(|n| n.ty() == b"object") else {
                continue;
            };
            // Consume the last write first. Visit repeated and cyclic spreads once.
            let mut pending = group.children();
            let mut seen = HashSet::from([group.start()]);
            let mut keys = HashSet::new();
            let mut unknown = false;
            while let Some(entry) = pending.pop() {
                if entry.ty() == b"spread_element" {
                    if let Some(nested) = first(entry)
                        .and_then(resolve)
                        .filter(|n| n.ty() == b"object")
                    {
                        if seen.insert(nested.start()) {
                            pending.extend(nested.children());
                        }
                    } else {
                        // An unknown spread can override any earlier registration.
                        unknown = true;
                    }
                    continue;
                }
                let (Some(tag), value) = pair(entry) else {
                    continue;
                };
                if !matches!(
                    tag.ty(),
                    b"property_identifier" | b"shorthand_property_identifier" | b"string"
                ) {
                    continue;
                }
                if !keys.insert(key(tag)) {
                    continue;
                }
                let mut item = LocalComponent {
                    tag: key(tag).into(),
                    ..LocalComponent::default()
                };
                if let Some(v) = value.filter(|_| !unknown) {
                    match v.ty() {
                        b"identifier" | b"shorthand_property_identifier" => {
                            item.local = text(src, v).into()
                        }
                        b"arrow_function" => {
                            if let Some(m) = LOADER.captures(text(src, v)) {
                                item.loader = m[1].into()
                            }
                        }
                        _ => {}
                    }
                }
                out.push(item)
            }
        }
    }
    (out, setup_fn)
}

pub(crate) struct RefCall {
    pub pos: usize,
    pub key: String,
    pub member: String,
}

#[derive(Default)]
pub(crate) struct ScopedUse {
    pub imported: bool,
    pub nested_call: bool,
    pub locals: Vec<usize>,
    // Caller-relative byte offset to declaration, or None for the import.
    sites: HashMap<usize, Option<usize>>,
}

impl ScopedUse {
    fn add(&mut self, target: Option<usize>) {
        if let Some(start) = target {
            if !self.locals.contains(&start) {
                self.locals.push(start);
            }
        } else {
            self.imported = true;
        }
    }

    pub(crate) fn binding_at(&self, offset: usize) -> Option<Option<usize>> {
        self.sites.get(&offset).copied()
    }

    pub(crate) fn at(&self, offsets: &[usize]) -> Self {
        let mut selected = Self::default();
        for pos in offsets {
            if let Some(target) = self.sites.get(pos) {
                selected.add(*target);
            }
        }
        selected
    }
}

// Fast scans still resolve bare import collisions, but only the full
// receiver pass consumes writes, nested shadows and exported instances.
#[derive(Clone, Copy)]
pub(crate) struct ScopeRequest<'a> {
    pub collisions: &'a HashSet<&'a str>,
    pub aliases: bool,
    pub captures: bool,
    pub receivers: bool,
    pub instances: bool,
}
impl<'a> ScopeRequest<'a> {
    fn bare(collisions: &'a HashSet<&'a str>) -> Self {
        Self {
            collisions,
            aliases: false,
            captures: false,
            receivers: false,
            instances: false,
        }
    }
}

// The shared alias and hierarchy cache consumes module facts once. Export
// summaries have a separate earlier consumer. Drop each as soon as it moves.
pub(crate) struct Projection {
    surface: Option<[u8; 32]>,
    pub(super) types: Option<Box<super::typescript_types::Projection>>,
    module: std::sync::Mutex<Option<ModuleFacts>>,
    exports: std::sync::Mutex<Option<ExportSummary>>,
    standalone: std::sync::Mutex<Option<Box<Standalone>>>,
}

// A standalone lexical pass needs no workspace information if no store,
// test imports, or colliding bindings participate. Recheck the actual
// request at link time. A different request must use the ordinary parser.
struct Standalone {
    aliases: bool,
    captures: bool,
    instances: bool,
    test: bool,
    scan: Option<Box<Scan>>,
    specs: Option<Box<specs::Specs>>,
}

impl Standalone {
    fn project(file: &File, root: Node, module: &ModuleFacts) -> Option<Box<Self>> {
        let test = specs::test_path(&file.path);
        if test && !module.imports.is_empty() {
            return None;
        }
        let indexed = Scan::is_jsx(file) || Scan::needs_namespace(file);
        let src = std::str::from_utf8(&file.content).ok()?;
        let aliases = src.contains("class") && (src.contains("this") || src.contains("static"));
        let captures = Scan::may_capture_typed_local(file, src);
        if !test && !indexed && !aliases && !captures {
            return None;
        }
        let instances = indexed && Scan::needs_instances(file);
        let mut specs = test.then(|| specs::Specs::new(std::iter::empty()));
        let scan = Scan::from_root(
            file,
            root,
            ScopeRequest {
                collisions: &HashSet::new(),
                aliases,
                captures,
                receivers: instances,
                instances,
            },
            None,
            specs.as_mut(),
            None,
            None,
        );
        Some(Box::new(Self {
            aliases,
            captures,
            instances,
            test,
            scan: scan.map(Box::new),
            specs: specs.filter(|s| s.has_calls()).map(Box::new),
        }))
    }
}

impl std::fmt::Debug for Projection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ScriptScopes")
    }
}

fn projection(file: &File) -> Option<&Projection> {
    file.facts.as_ref()?.javascript.as_deref()
}

pub(super) fn project(file: &mut File, tree: &super::Tree) {
    let root = unsafe { ts_tree_root_node(tree.0) };
    if file.language == "JavaScript"
        && file
            .symbols
            .iter()
            .any(|s| s.kind == "method" && s.container_id.is_empty())
    {
        let calls = object_calls::exported(root, &file.content);
        if !calls.is_empty() {
            file.facts
                .get_or_insert_with(Default::default)
                .component_calls = Some(calls.into_boxed_slice());
        }
    }
    let module = Scan::collect_module_facts(root, &file.content, true);
    let exports =
        (Scan::needs_instances(file) && !Scan::needs_namespace(file) && !Scan::is_jsx(file))
            .then(|| Scan::exports_from_tree(root, &file.content));
    file.facts.get_or_insert_with(Default::default).javascript = Some(Box::new(Projection {
        surface: dependencies::surface(root, &file.content),
        types: super::typescript_types::project(file, root),
        standalone: Standalone::project(file, root, &module).into(),
        module: Some(module).into(),
        exports: exports.into(),
    }));
}

// Tree-sitter byte offsets are u32. The module facts may outlive the
// declaration walk for the whole workspace. Keep positions, not one heap
// allocation per identifier and another per invocation or value use.
#[derive(Clone, Copy)]
pub(crate) struct Identifier(u32, u32);

impl Identifier {
    fn new(n: Node) -> Self {
        Self(n.start() as u32, n.end() as u32)
    }

    pub(crate) fn read(self, src: &[u8]) -> (&str, usize) {
        let at = self.0 as usize;
        let text = src
            .get(at..self.1 as usize)
            .and_then(|s| std::str::from_utf8(s).ok());
        (text.unwrap_or_default(), at)
    }
}

/// Tree-sitter byte coordinates in the same file used for module analysis.
/// Keep repeated references as spans until a resolver asks about a name.
#[derive(Default)]
pub(crate) struct References(Vec<(u32, u32)>);

impl References {
    fn push(&mut self, node: Node) {
        self.0.push((node.start() as u32, node.end() as u32));
    }

    fn finish(&mut self) {
        self.0.sort_unstable();
        self.0.shrink_to_fit();
    }

    pub(crate) fn positions<'a>(
        &'a self,
        file: &'a File,
        name: &'a str,
        body: std::ops::Range<usize>,
    ) -> impl Iterator<Item = usize> + 'a {
        let first = self
            .0
            .partition_point(|&(start, _)| (start as usize) < body.start);
        self.0[first..]
            .iter()
            .copied()
            .take_while(move |&(start, _)| (start as usize) < body.end)
            .filter_map(move |(start, end)| {
                let start = start as usize;
                let text = file.content.get(start..end as usize)?;
                (text == name.as_bytes()).then_some(start)
            })
    }
}

/// Where a JavaScript or TypeScript file declares names visible to other
/// files without an import. Ranges are byte spans of declaration bodies.
#[derive(Default)]
pub(crate) struct ModuleFacts {
    /// An ES module (a top-level import or export statement) or CommonJS
    /// (a free require call or a module.exports or exports.x assignment).
    pub module: bool,
    /// Bodies of declare global blocks.
    pub globals: Vec<std::ops::Range<usize>>,
    /// Bodies of declare module "name" blocks.
    pub hidden: Vec<std::ops::Range<usize>>,
    /// Bodies of namespaces with their dotted path.
    pub namespaces: Vec<(String, std::ops::Range<usize>)>,
    /// Every local name the file binds, with the byte range of its scope:
    /// parameters, catch parameters, var, let, const and declarations.
    pub bindings: Vec<(String, std::ops::Range<usize>)>,
    /// Every identifier reference with its byte offset, including callees,
    /// constructors and callback arguments.
    pub calls: References,
    /// Each name invoked as a callee or constructor with its byte offset.
    pub invoked: References,
    /// Bare script values and their byte offsets, separate from invocations.
    pub value_sites: Vec<Identifier>,
    /// Local function declarations by the exact byte offset of the value use.
    pub local_values: HashMap<usize, usize>,
    /// Methods used as `this.method`, by the byte offset of the use.
    pub member_values: HashMap<usize, usize>,
    /// Writes and overload signatures rule out a unique function value.
    pub unstable_values: HashSet<String>,
    /// The corresponding local declarations, keyed by source offset.
    pub unstable_locals: HashSet<usize>,
    /// Module-level destructured requires, keyed by local name. The pattern
    /// offset identifies the exact import binding even with nested shadows.
    pub require_patterns: HashMap<String, usize>,
    /// Top-level `const name = target` declarations whose initialiser is
    /// a bare identifier, by declared name.
    pub aliases: HashMap<String, ConstAlias>,
    /// The module scope, where those declarations bind.
    pub program: std::ops::Range<usize>,
    /// Every class declaration and expression: the class node's byte range
    /// and, when its `extends` clause evaluates a bare name or a
    /// parenthesized one, the byte range of that name. That is the value
    /// position of a heritage; `implements`, an interface's `extends` and a
    /// call such as a mixin application are not.
    pub class_extends: Vec<(std::ops::Range<usize>, Option<std::ops::Range<usize>>)>,
    /// Top-level value imports: each local name with the module and the
    /// name imported from it, `default` or `*` for a namespace.
    pub imports: HashMap<String, Vec<(String, String)>>,
    /// Local names a type-only import introduces: `import type { A }` or
    /// `import { type A }`. Such a binding carries no value.
    pub type_imports: HashSet<String>,
    /// Top-level callable values with no same-name ES value export. A local
    /// export alias is checked under its public key by the module resolver.
    pub private_values: HashSet<String>,
    /// Public names a type-only export clause gives, with or without a
    /// source module, and `*` for `export type * from`.
    pub type_exports: HashSet<String>,
    /// Each name a top-level function, class or variable declaration
    /// binds, with the byte position of the declared name and the byte
    /// range of the value it declares: the function or class declaration,
    /// or a variable's class, function or arrow function initialiser. A
    /// class expression binds only the variable.
    pub values: HashMap<String, Vec<(usize, std::ops::Range<usize>)>>,
    /// The kind, `function` or `class`, of the value a default export
    /// statement gives when it is an anonymous function, arrow function or
    /// class. Its symbol takes the name the module index maps `default` to.
    pub anonymous_default: Option<&'static str>,
    /// Whether an `export * from` statement re-exports another module's
    /// values; `export type * from` does not.
    pub value_star: bool,
    /// The modules `export type * from` statements name, which export
    /// types only.
    pub type_stars: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct ConstAlias {
    /// The identifier the initialiser names.
    pub target: String,
    /// The public names export statements and clauses of this file give
    /// the alias, `default` for a default export.
    pub exported: Vec<String>,
    /// The module and imported name when the target is a top-level import
    /// of this file: `default` for a default import, `*` for a namespace.
    pub import: Option<(String, String)>,
}

/// Fill in the top-level statements' facts: `const a = b` aliases, value
/// imports and type-only imports and exports. Any initialiser other than
/// a single identifier, such as a call, a member access or a type
/// assertion, is a value of its own and never an alias.
fn module_bindings(root: Node, src: &[u8], facts: &mut ModuleFacts) {
    // The type-only keyword is its own syntax node.
    let type_only = |n: Node| n.all_children().iter().any(|c| c.ty() == b"type");
    let mut aliases = HashMap::new();
    let mut exported: Vec<(&str, &str)> = Vec::new();
    // Require a complete ES module before proving an export absent. Loader
    // modules and recovery trees retain their existing resolution policy.
    let check_visibility = facts.module && !root.has_error();
    let mut imports = HashMap::new();
    for stmt in root.children() {
        if stmt.ty() == b"import_statement" {
            jsx_imports(src, stmt, &mut imports);
            type_only_imports(src, stmt, &mut facts.type_imports);
            continue;
        }
        let export = stmt.ty() == b"export_statement";
        let decl = if !export {
            stmt
        } else if let Some(decl) = stmt.field(b"declaration") {
            decl
        } else {
            let clauses = || {
                stmt.children()
                    .into_iter()
                    .filter(|n| n.ty() == b"export_clause")
                    .flat_map(|clause| clause.children())
            };
            // The parser reads `export type *` with the keyword blanked;
            // the original bytes between `export` and `*` still hold it.
            let children = stmt.all_children();
            let star_type = matches!(
                children.as_slice(),
                [export, star, ..] if export.ty() == b"export"
                    && matches!(star.ty(), b"*" | b"namespace_export")
                    && src.get(export.end()..star.start())
                        .is_some_and(|gap| gap.trim_ascii() == b"type")
            );
            if star_type || type_only(stmt) {
                let star = stmt
                    .children()
                    .into_iter()
                    .find(|n| n.ty() == b"namespace_export")
                    .and_then(|n| n.children().into_iter().next())
                    .map_or("*", |name| text(src, name));
                let mut any = false;
                for item in clauses() {
                    if let Some(local) = item.field(b"name") {
                        any = true;
                        let public = item.field(b"alias").unwrap_or(local);
                        facts.type_exports.insert(text(src, public).to_owned());
                    }
                }
                if !any {
                    facts.type_exports.insert(star.to_owned());
                    if let Some(spec) = stmt.field(b"source").filter(|_| star == "*") {
                        let module = text(src, spec).trim_matches(['\'', '"']);
                        facts.type_stars.push(module.to_owned());
                    }
                }
                continue;
            }
            if matches!(children.as_slice(), [export, star, ..]
                if export.ty() == b"export" && star.ty() == b"*")
            {
                facts.value_star = true;
            }
            for item in clauses().filter(|item| type_only(*item)) {
                if let Some(local) = item.field(b"name") {
                    let public = item.field(b"alias").unwrap_or(local);
                    facts.type_exports.insert(text(src, public).to_owned());
                }
            }
            // A clause with a source names another module's bindings.
            if stmt.field(b"source").is_some() {
                continue;
            }
            if let Some(value) = stmt.field(b"value") {
                match value.ty() {
                    b"identifier" => exported.push(("default", text(src, value))),
                    b"class" if value.field(b"name").is_none() => {
                        facts.anonymous_default = Some("class")
                    }
                    b"function"
                    | b"function_expression"
                    | b"generator_function"
                    | b"arrow_function"
                        if value.field(b"name").is_none() =>
                    {
                        facts.anonymous_default = Some("function")
                    }
                    _ => {}
                }
            }
            for item in clauses() {
                let Some(local) = item.field(b"name").filter(|n| n.ty() == b"identifier") else {
                    continue;
                };
                if !type_only(item) {
                    let public = item.field(b"alias").unwrap_or(local);
                    exported.push((text(src, public), text(src, local)));
                }
            }
            continue;
        };
        let private = check_visibility
            && (!export || stmt.all_children().iter().any(|n| n.ty() == b"default"));
        declared_values(
            decl,
            src,
            &mut facts.values,
            private.then_some(&mut facts.private_values),
        );
        if decl.ty() != b"lexical_declaration"
            || decl.field(b"kind").is_none_or(|k| k.text(src) != b"const")
        {
            continue;
        }
        for item in decl.children() {
            let (Some(name), Some(value)) = (item.field(b"name"), item.field(b"value")) else {
                continue;
            };
            if name.ty() != b"identifier" || value.ty() != b"identifier" {
                continue;
            }
            let name = text(src, name);
            if export {
                exported.push((name, name));
            }
            aliases.insert(
                name.to_owned(),
                ConstAlias {
                    target: text(src, value).to_owned(),
                    exported: Vec::new(),
                    import: None,
                },
            );
        }
    }
    for (public, local) in exported {
        if public == local {
            facts.private_values.remove(local);
        }
        if let Some(alias) = aliases.get_mut(local) {
            alias.exported.push(public.to_owned());
        }
    }
    for alias in aliases.values_mut() {
        // A name imported twice decides no single module.
        if let Some([(module, name)]) = imports.get(alias.target.as_str()).map(Vec::as_slice) {
            alias.import = Some((module.to_string(), name.to_string()));
        }
    }
    facts.aliases = aliases;
    facts.imports = imports
        .into_iter()
        .map(|(local, from)| {
            let from = from
                .into_iter()
                .map(|(module, name)| (module.to_owned(), name.to_owned()))
                .collect();
            (local.to_owned(), from)
        })
        .collect();
}

/// The names a top-level declaration binds to a function or class, with
/// the position of the name and the byte range of that value. A variable
/// binds only a class, function or arrow function initialiser; the name
/// of a named class or function expression binds inside itself only.
fn declared_values(
    decl: Node,
    src: &[u8],
    values: &mut HashMap<String, Vec<(usize, std::ops::Range<usize>)>>,
    mut private: Option<&mut HashSet<String>>,
) {
    let mut bind = |name: Node, value: Node| {
        if let Some(names) = private.as_mut() {
            names.insert(text(src, name).to_owned());
        }
        values
            .entry(text(src, name).to_owned())
            .or_default()
            .push((name.start(), value.start()..value.end()));
    };
    match decl.ty() {
        b"function_declaration"
        | b"generator_function_declaration"
        | b"function_signature"
        | b"class_declaration"
        | b"abstract_class_declaration" => {
            if let Some(name) = decl.field(b"name") {
                bind(name, decl);
            }
        }
        b"lexical_declaration" | b"variable_declaration" => {
            for item in decl.children() {
                if let (Some(name), Some(value)) = (item.field(b"name"), item.field(b"value")) {
                    if name.ty() == b"identifier"
                        && matches!(
                            value.ty(),
                            b"class"
                                | b"function_expression"
                                | b"function"
                                | b"generator_function"
                                | b"arrow_function"
                        )
                    {
                        bind(name, value);
                    }
                }
            }
        }
        _ => {}
    }
}

/// The local names a type-only import statement or specifier binds.
fn type_only_imports(src: &[u8], node: Node, out: &mut HashSet<String>) {
    let type_only = |n: Node| n.all_children().iter().any(|c| c.ty() == b"type");
    let whole = type_only(node);
    for clause in node
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"import_clause")
    {
        for item in clause.children() {
            match item.ty() {
                b"identifier" if whole => {
                    out.insert(text(src, item).to_owned());
                }
                b"namespace_import" if whole => {
                    if let Some(id) = item.children().first() {
                        out.insert(text(src, *id).to_owned());
                    }
                }
                b"named_imports" => {
                    for spec in item.children() {
                        if let Some(name) = spec.field(b"name") {
                            if whole || type_only(spec) {
                                let local = spec.field(b"alias").unwrap_or(name);
                                out.insert(text(src, local).to_owned());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// The byte range of the bare name a class node's `extends` clause
/// evaluates, with parentheses removed: in TypeScript the single value of
/// its `extends_clause`, in JavaScript the heritage expression itself.
fn class_extends(class: Node) -> (std::ops::Range<usize>, Option<std::ops::Range<usize>>) {
    let mut values = Vec::new();
    for heritage in class.children() {
        if heritage.ty() != b"class_heritage" {
            continue;
        }
        for part in heritage.children() {
            match part.ty() {
                b"extends_clause" => values.extend(
                    part.children()
                        .into_iter()
                        .filter(|n| !matches!(n.ty(), b"type_arguments" | b"comment")),
                ),
                b"implements_clause" | b"comment" => {}
                _ => values.push(part),
            }
        }
    }
    let name = match values.as_slice() {
        [only] => {
            let mut value = *only;
            while value.ty() == b"parenthesized_expression" {
                let inner = value.children();
                let [only] = inner.as_slice() else {
                    break;
                };
                value = *only;
            }
            (value.ty() == b"identifier").then(|| value.start()..value.end())
        }
        _ => None,
    };
    (class.start()..class.end(), name)
}

/// A template attribute can pass a bare binding from its script scope.
pub(crate) fn template_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| matches!(c, '$' | '_') || unicode_ident::is_xid_start(c))
        && chars.all(|c| c == '$' || unicode_ident::is_xid_continue(c))
}

/// Record each identifier and each `this.member` that `value` can evaluate
/// to, never a property name, a declaration pattern, a callee or the
/// receiver of another member expression. A tested condition is not a value.
fn value_names(value: Node, src: &[u8], out: &mut ValueSites) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value.ty() {
            // A TypeScript wrapper can include type names. Only descend through
            // its expression, never the type or the arguments of a nested call.
            b"parenthesized_expression"
            | b"as_expression"
            | b"satisfies_expression"
            | b"non_null_expression"
            | b"type_assertion" => {
                let mut children = value
                    .children()
                    .into_iter()
                    .filter(|n| n.ty() != b"comment");
                pending.extend(if value.ty() == b"type_assertion" {
                    children.next_back()
                } else {
                    children.next()
                });
            }
            b"ternary_expression" => {
                pending.extend(value.field(b"alternative"));
                pending.extend(value.field(b"consequence"));
            }
            // `a || b` can give either operand. `a && b` gives a function
            // only through `b`. Every `??` records its own operands.
            b"binary_expression" => match value.field(b"operator").map(|op| op.text(src)) {
                Some(b"||") => {
                    pending.extend(value.field(b"right"));
                    pending.extend(value.field(b"left"));
                }
                Some(b"&&") => pending.extend(value.field(b"right")),
                _ => {}
            },
            b"identifier" | b"shorthand_property_identifier" => {
                out.names.push(Identifier::new(value));
            }
            b"member_expression" => {
                let property = value.field(b"property");
                if let (Some(object), Some(property)) = (value.field(b"object"), property) {
                    if object.ty() == b"this" && property.ty() == b"property_identifier" {
                        out.members
                            .push((text(src, property).to_owned(), property.start()));
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct ValueSites {
    names: Vec<Identifier>,
    /// The member names of `this.member` values.
    members: Vec<(String, usize)>,
}

// The value positions of one node. Every node of the tree is visited once.
fn value_sites(node: Node, src: &[u8], out: &mut ValueSites) {
    let mut record = |value: Node| value_names(value, src, out);
    match node.ty() {
        b"arguments" | b"array" | b"return_statement" | b"jsx_expression" => {
            for value in node.children() {
                record(value);
            }
        }
        b"shorthand_property_identifier" => record(node),
        b"arrow_function" => {
            // A concise body returns its expression without a return node.
            if let Some(value) = node.field(b"body") {
                record(value);
            }
        }
        b"pair"
        | b"variable_declarator"
        | b"field_definition"
        | b"public_field_definition"
        | b"required_parameter"
        | b"optional_parameter" => {
            if let Some(value) = node.field(b"value") {
                record(value);
            }
        }
        b"assignment_expression" | b"assignment_pattern" | b"object_assignment_pattern" => {
            if let Some(value) = node.field(b"right") {
                record(value);
            }
        }
        b"binary_expression"
            if node
                .field(b"operator")
                .is_some_and(|op| op.text(src) == b"??") =>
        {
            for value in node.field(b"left").into_iter().chain(node.field(b"right")) {
                record(value);
            }
        }
        _ => {}
    }
}

/// The class whose member `this.name` reads, by the byte offset of the class
/// node, and whether `this` is the class itself, as in a static method.
type ThisClass = Option<(usize, bool)>;

/// Only literal keys can establish that a field hides `this.name`.
/// An identifier inside brackets is a variable, not the property spelling.
fn member_key(src: &[u8], mut key: Node) -> Option<String> {
    while matches!(
        key.ty(),
        b"computed_property_name"
            | b"parenthesized_expression"
            | b"as_expression"
            | b"satisfies_expression"
            | b"non_null_expression"
            | b"type_assertion"
    ) {
        let mut parts = key.children().into_iter().filter(|n| n.ty() != b"comment");
        key = if key.ty() == b"type_assertion" {
            parts.next_back()?
        } else {
            parts.next()?
        };
    }
    let raw = text(src, key);
    match key.ty() {
        b"property_identifier" | b"private_property_identifier" => {
            crate::syntax::secrets::unescape_js_name(raw)
        }
        b"string" | b"template_string" if key.child(b"template_substitution").is_none() => {
            crate::syntax::secrets::unescape_js_literal(raw.get(1..raw.len().checked_sub(1)?)?)
        }
        _ => None,
    }
}

/// The members of each class and every write to one through `this`.
#[derive(Default)]
struct ClassMembers {
    /// The offset of the one method or function-valued field with the name,
    /// None when the class declares the name twice or as anything else.
    declared: HashMap<(usize, bool, String), Option<usize>>,
    written: HashSet<(usize, bool, String)>,
    sites: Vec<(usize, bool, String, usize)>,
}

impl ClassMembers {
    fn declare(&mut self, body: Node, class: usize, src: &[u8]) {
        for member in body.children() {
            // A signature beside the implementation makes an overload set.
            let Some(name) = member
                .field(b"name")
                .or_else(|| member.field(b"property"))
                .and_then(|key| member_key(src, key))
            else {
                continue;
            };
            let modifiers = member.all_children();
            let has = |token: &[u8]| modifiers.iter().any(|c| c.ty() == token);
            let callable = match member.ty() {
                // An accessor runs when it is read and gives its own result.
                // `this.constructor` is the class of the object.
                b"method_definition" => !has(b"get") && !has(b"set") && name != "constructor",
                b"field_definition" | b"public_field_definition" => {
                    member.field(b"value").is_some_and(|v| {
                        matches!(
                            v.ty(),
                            b"arrow_function"
                                | b"function_expression"
                                | b"function"
                                | b"generator_function"
                        )
                    })
                }
                // An abstract method has no body of its own.
                _ => false,
            };
            self.declared
                .entry((class, has(b"static"), name))
                .and_modify(|at| *at = None)
                .or_insert(callable.then(|| member.start()));
        }
    }

    /// `this.name = value`, except `this.name = this.name.bind(...)`, which
    /// keeps the method.
    fn write(&mut self, node: Node, this: ThisClass, src: &[u8]) {
        let Some((class, fixed)) = this else {
            return;
        };
        let member = |n: Node| {
            n.field(b"object").filter(|o| o.ty() == b"this")?;
            let key = match n.ty() {
                b"member_expression" => n.field(b"property")?,
                b"subscript_expression" => n.field(b"index")?,
                _ => return None,
            };
            member_key(src, key)
        };
        let Some(target) = write_target(node) else {
            return;
        };
        // `[this.name] = value` and `({key: this.name} = value)`.
        let mut patterns = vec![target];
        while let Some(pattern) = patterns.pop() {
            match pattern.ty() {
                b"object_pattern" | b"array_pattern" | b"rest_pattern" => {
                    patterns.extend(pattern.children());
                }
                b"pair_pattern" => patterns.extend(pattern.field(b"value")),
                b"assignment_pattern" => patterns.extend(pattern.field(b"left")),
                _ if pattern.start() != target.start() => {
                    if let Some(name) = member(pattern) {
                        self.written.insert((class, fixed, name));
                    }
                }
                _ => {}
            }
        }
        let Some(name) = member(target) else {
            return;
        };
        let bound = node.ty() == b"assignment_expression"
            && node
                .field(b"right")
                .filter(|v| v.ty() == b"call_expression")
                .and_then(|v| v.field(b"function"))
                .filter(|f| f.field(b"property").is_some_and(|p| p.text(src) == b"bind"))
                .and_then(|f| f.field(b"object"))
                .and_then(member)
                .as_ref()
                == Some(&name);
        if !bound {
            self.written.insert((class, fixed, name));
        }
    }

    /// Each `this.name` whose class declares the one method it names and
    /// never writes it.
    fn resolve(self) -> Vec<(String, usize, usize)> {
        let ClassMembers {
            declared,
            written,
            sites,
        } = self;
        sites
            .into_iter()
            .filter_map(|(class, fixed, name, at)| {
                let key = (class, fixed, name);
                let start = declared.get(&key).copied().flatten()?;
                (!written.contains(&key)).then_some((key.2, at, start))
            })
            .collect()
    }
}

/// What `this` is in the value or the body of a member of `class`.
fn member_this(member: Node, class: ThisClass) -> ThisClass {
    let (at, _) = class?;
    let fixed = member.all_children().iter().any(|c| c.ty() == b"static");
    Some((at, fixed))
}

/// What `this` is inside `child`, a child of `node`.
fn this_class(node: Node, child: Node, this: ThisClass, class: ThisClass) -> ThisClass {
    // A decorator and a computed name of a member run outside the class.
    let member = matches!(
        node.ty(),
        b"class_body" | b"method_definition" | b"field_definition" | b"public_field_definition"
    );
    if member && matches!(child.ty(), b"decorator" | b"computed_property_name") {
        return None;
    }
    match node.ty() {
        b"class_declaration" | b"abstract_class_declaration" | b"class" => {
            // Only the body belongs to the class. A heritage or a decorator
            // sees the `this` around it.
            if child.ty() == b"class_body" {
                Some((node.start(), false))
            } else {
                this
            }
        }
        // A method of an object literal has no class.
        b"method_definition" => member_this(node, class),
        b"field_definition" | b"public_field_definition" => member_this(node, this),
        b"class_static_block" => this.map(|(at, _)| (at, true)),
        b"function_declaration"
        | b"generator_function_declaration"
        | b"function"
        | b"function_expression"
        | b"generator_function" => None,
        _ => this,
    }
}

impl ModuleFacts {
    /// The scope of the declaration `name` refers to at `at`: the innermost
    /// scope of this file that declares it, a block, a function, a class
    /// body, a catch clause, a loop head or the module. `let`, `const` and
    /// classes bind in their whole block and `var` and function
    /// declarations in their whole function, so a use before a block-scoped
    /// declaration in the same block refers to that declaration. None when
    /// no declaration of this file covers `at`: an import or a global.
    pub fn declaration_at(&self, name: &str, at: usize) -> Option<&std::ops::Range<usize>> {
        self.bindings_of(name)
            .iter()
            .filter(|(_, scope)| scope.contains(&at))
            .map(|(_, scope)| scope)
            .min_by_key(|scope| scope.len())
    }

    /// The bindings of one name, which are sorted by it.
    fn bindings_of(&self, name: &str) -> &[(String, std::ops::Range<usize>)] {
        let rest = &self.bindings[self.bindings.partition_point(|b| b.0.as_str() < name)..];
        &rest[..rest.partition_point(|b| b.0 == name)]
    }

    /// The scope where a declared value's name binds, for a name declared
    /// at `at` with the value at `value`: as `declaration_at`, but the
    /// value's own scope, where a function's parameters bind, does not
    /// cover the name the function declares.
    pub fn declared_in(
        &self,
        name: &str,
        at: usize,
        value: &std::ops::Range<usize>,
    ) -> Option<&std::ops::Range<usize>> {
        self.bindings
            .iter()
            .filter(|(bound, scope)| bound == name && scope.contains(&at) && scope != value)
            .map(|(_, scope)| scope)
            .min_by_key(|scope| scope.len())
    }

    /// Whether `name` at `at` refers to a module-level binding of this
    /// file, a top-level declaration or an import, rather than a nested
    /// one such as a parameter or a local.
    pub fn module_level(&self, name: &str, at: usize) -> bool {
        self.declaration_at(name, at)
            .is_none_or(|scope| *scope == self.program)
    }

    /// Whether the module scope binds `name`: a top-level declaration or
    /// an import, type-only or not.
    pub fn binds(&self, name: &str) -> bool {
        self.imports.contains_key(name)
            || self.type_imports.contains(name)
            || self
                .bindings
                .iter()
                .any(|(bound, scope)| bound == name && *scope == self.program)
    }

    /// The dotted namespace path that encloses a byte offset.
    pub fn namespace_at(&self, at: usize) -> &str {
        self.namespaces
            .iter()
            .filter(|(_, r)| r.contains(&at))
            .max_by_key(|(path, _)| path.len())
            .map_or("", |(path, _)| path.as_str())
    }
}

#[derive(Default)]
pub(crate) struct ExportSummary {
    pub(crate) instances: Vec<(String, String)>,
    // Only direct methods surviving the final object write are callable
    // through a whole-module require. Keep positions, not syntax trees.
    pub(crate) commonjs_object: Option<HashSet<usize>>,
    pub(crate) replaced_methods: Vec<usize>,
}

pub(crate) struct AliasBinding {
    pub captured: bool,
    pub this_owner: Option<usize>,
    pub scope: std::ops::Range<usize>,
    pub initialized: usize,
    pub ty: String,
}

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) aliases: HashMap<String, Vec<AliasBinding>>,
    pub(crate) dynamic_this: HashSet<usize>,
    pub(crate) property_types: properties::PropertyFacts,
    pub(crate) renders: Vec<Render>,
    pub(crate) exports: ExportSummary,
    shadows: HashMap<String, Vec<Span>>,
    requires: HashMap<String, Vec<(Span, usize)>>,
    pub(crate) bare: HashMap<String, HashMap<String, ScopedUse>>,
    pub(crate) namespace: HashMap<String, String>,
    pub(crate) calls: HashMap<String, BTreeSet<String>>,
    // Retained only for measured exports. Keep the original property token
    // even when a namespace import expands into a longer qualified name.
    pub(crate) call_sites: Option<Box<HashMap<String, HashMap<String, Vec<usize>>>>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Span(isize, usize);

impl Span {
    fn new(node: Node) -> Self {
        Self(node.start() as isize, node.end())
    }
    fn contains(self, pos: usize) -> bool {
        self.0 < pos as isize && pos < self.1
    }
}

#[derive(Clone)]
struct Context {
    this_owner: Option<usize>,
    lexical: Span,
    function: Span,
    prefix: String,
}

struct Namespace {
    jsx_exports: Vec<(String, usize)>,
    path: String,
    body: Span,
    declaration: Span,
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

pub(crate) struct Render {
    pub tag: String,
    pub line: usize,
    pub pos: usize,
    pub target: Component,
}

pub(crate) enum Component {
    Local {
        start: usize,
        method: bool,
    },
    Import {
        module: String,
        member: String,
        imported_member: Option<String>,
    },
}

// Namespace blocks can be reopened. Retain direct value exports by
// declaration offset and check uniqueness across all matching blocks.
fn jsx_namespace_exports(body: Node, src: &[u8]) -> Vec<(String, usize)> {
    let mut exports = Vec::new();
    let mut add = |decl: Node| {
        if let Some(name) = decl.field(b"name") {
            exports.push((text(src, name).to_owned(), decl.start()));
        }
    };
    for decl in body
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"export_statement")
        .filter_map(|n| n.field(b"declaration"))
    {
        match decl.ty() {
            b"function_declaration" | b"class_declaration" | b"abstract_class_declaration" => {
                add(decl)
            }
            b"lexical_declaration" | b"variable_declaration" => {
                decl.children().into_iter().for_each(&mut add)
            }
            _ => {}
        }
    }
    exports
}

// Index only methods available directly on the binding, never nested
// methods or those requiring an instance.
fn jsx_methods(
    decl: Node,
    body: Option<Node>,
    methods: &mut HashMap<(usize, String), Option<usize>>,
    src: &[u8],
) {
    let Some(body) = body.filter(|b| matches!(b.ty(), b"object" | b"class_body")) else {
        return;
    };
    for method in body.children() {
        // Value fields only match when the declaration parser emitted
        // a method symbol at this exact offset.
        if !matches!(
            method.ty(),
            b"method_definition" | b"field_definition" | b"public_field_definition"
        ) || (body.ty() == b"class_body"
            && !method.all_children().iter().any(|c| c.ty() == b"static"))
        {
            continue;
        }
        if let Some(name) = method.field(b"name").or_else(|| method.field(b"property")) {
            methods
                .entry((decl.start(), text(src, name).to_owned()))
                .and_modify(|pos| *pos = None)
                .or_insert(Some(method.start()));
        }
    }
}

// React returns the supplied callback. The callable symbol for a named
// function expression starts at the function, not at its const declarator.
fn named_react_callback(src: &[u8], decl: Node, name: &str) -> Option<usize> {
    let call = decl
        .field(b"value")
        .filter(|n| n.ty() == b"call_expression")?;
    let callee = call.field(b"function")?;
    if callee.ty() != b"identifier" || callee.text(src) != b"useCallback" {
        return None;
    }
    let callback = *call.field(b"arguments")?.children().first()?;
    if callback.ty() != b"function_expression" || text(src, callback.field(b"name")?) != name {
        return None;
    }
    Some(callback.start())
}

fn jsx_imports<'a>(
    src: &'a [u8],
    node: Node,
    imports: &mut HashMap<&'a str, Vec<(&'a str, &'a str)>>,
) {
    let Some(spec) = node.field(b"source") else {
        return;
    };
    // The type-only keyword and an imported identifier named type have
    // different syntax nodes, regardless of whitespace and comments.
    let type_only = |n: Node| n.all_children().iter().any(|c| c.ty() == b"type");
    if type_only(node) {
        return;
    }
    let module = text(src, spec).trim_matches(['\'', '"']);
    let mut add =
        |local: &'a str, name: &'a str| imports.entry(local).or_default().push((module, name));
    for clause in node
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"import_clause")
    {
        for item in clause.children() {
            match item.ty() {
                b"identifier" => add(text(src, item), "default"),
                b"namespace_import" => {
                    if let Some(id) = item.children().first() {
                        add(text(src, *id), "*")
                    }
                }
                b"named_imports" => {
                    for spec in item.children() {
                        if let Some(name) = spec.field(b"name") {
                            if !type_only(spec) {
                                add(
                                    text(src, spec.field(b"alias").unwrap_or(name)),
                                    text(src, name),
                                )
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

pub(super) fn write_target(n: Node) -> Option<Node> {
    let mut target = match n.ty() {
        b"assignment_expression" | b"augmented_assignment_expression" | b"for_in_statement" => {
            n.field(b"left")
        }
        b"update_expression" => n.field(b"argument"),
        _ => return None,
    };
    while let Some(value) = target.filter(|n| n.ty() == b"parenthesized_expression") {
        target = value.children().into_iter().next();
    }
    target
}

// A conditional or captured write may replace an exposed callable. Use the
// binding pattern so property writes cannot invalidate the receiver itself.
pub(super) fn remove_reassigned(body: Node, src: &[u8], locals: &mut HashMap<String, usize>) {
    let mut stack = vec![body];
    let mut names = vec![];
    let mut shadows = None;
    while let Some(n) = stack.pop() {
        if locals.is_empty() {
            break;
        }
        stack.extend(n.children());
        let Some(target) = write_target(n) else {
            continue;
        };
        bindings(src, Some(target), Span::new(n), &mut names);
        for (name, _, _) in names.drain(..) {
            if !locals.contains_key(name) {
                continue;
            }
            let inner = shadows.get_or_insert_with(|| nested_bindings(body, src));
            if !inner
                .get(name)
                .is_some_and(|spans| spans.iter().any(|s| s.contains(target.start())))
            {
                locals.remove(name);
            }
        }
    }
}

/// A value query or construction can refer to a local class. Keep the
/// innermost declaration offset, distinguishing it from a parameter or local
/// variable (no declaration offset) and from an unbound name (no entry).
pub(super) fn value_binding(
    root: Node,
    src: &[u8],
) -> impl Fn(&str, usize) -> Option<Option<usize>> + '_ {
    let mut names = HashMap::<_, Vec<_>>::new();
    visit_bindings(root, src, true, |name, scope, declaration| {
        names.entry(name).or_default().push((scope, declaration));
    });
    move |name, at| {
        names
            .get(name)?
            .iter()
            .filter(|(scope, _)| scope.contains(at))
            .max_by_key(|(scope, _)| scope.0)
            .map(|(_, declaration)| *declaration)
    }
}

// Collect shadows before resolving any write, including declarations below
// the assignment. A var belongs to its function, not the nearest block.
fn nested_bindings(body: Node, src: &[u8]) -> HashMap<&str, Vec<Span>> {
    let mut shadows = HashMap::<_, Vec<_>>::new();
    visit_bindings(body, src, false, |name, scope, _| {
        shadows.entry(name).or_default().push(scope);
    });
    shadows
}

// Value references see the enclosing scope too. Assignment tracking
// only needs declarations that shadow a binding in that scope.
fn visit_bindings<'a>(
    body: Node,
    src: &'a [u8],
    include_outer: bool,
    mut visit: impl FnMut(&'a str, Span, Option<usize>),
) {
    // A nested function can start at byte zero of the program.
    let outer = if body.ty() == b"program" {
        Span(-1, src.len())
    } else {
        Span::new(body)
    };
    let mut stack = vec![(
        body,
        Context {
            this_owner: None,
            lexical: outer,
            function: outer,
            prefix: String::new(),
        },
    )];
    let mut names = vec![];
    while let Some((n, mut ctx)) = stack.pop() {
        let children = n.children();
        match ctx.bind_node(n, src, &mut names) {
            Binding::Declaration(name) => names.push((name, ctx.lexical, Some(n.start()))),
            Binding::Variables(scope) => {
                for child in &children {
                    if child.ty() != b"variable_declarator" {
                        continue;
                    }
                    let name = child.field(b"name");
                    if let Some(id) = name.filter(|n| n.ty() == b"identifier") {
                        names.push((text(src, id), scope, class_initializer(*child)));
                    } else {
                        bindings(src, name, scope, &mut names);
                    }
                }
            }
            Binding::Other => {}
        }
        for (name, scope, declaration) in names.drain(..) {
            if include_outer || scope.0 > outer.0 {
                visit(name, scope, declaration);
            }
        }
        stack.extend(children.into_iter().map(|child| (child, ctx.clone())));
    }
}

// A class expression can have a different name from its variable. Keep
// its source position so a value reference selects only that class symbol.
fn class_initializer(declarator: Node) -> Option<usize> {
    let mut value = declarator.field(b"value")?;
    while matches!(
        value.ty(),
        b"parenthesized_expression"
            | b"as_expression"
            | b"satisfies_expression"
            | b"non_null_expression"
    ) {
        value = value
            .children()
            .into_iter()
            .find(|n| n.ty() != b"comment")?;
    }
    (value.ty() == b"class").then(|| value.start())
}

// The file scan needs extra metadata on declarations and variables for
// namespace merging, store initializers and JSX methods.
enum Binding<'a> {
    Declaration(&'a str),
    Variables(Span),
    Other,
}

impl Context {
    // Both walks must enter the same scopes, even for bindings that
    // won't produce symbols, such as a catch parameter or a loop head.
    fn bind_node<'a>(
        &mut self,
        n: Node,
        src: &'a [u8],
        hidden: &mut Vec<(&'a str, Span, Option<usize>)>,
    ) -> Binding<'a> {
        let mut declaration = Binding::Other;
        match n.ty() {
            b"statement_block" | b"class_body" | b"switch_body" | b"for_statement" => {
                self.lexical = Span::new(n)
            }
            b"function_declaration"
            | b"generator_function_declaration"
            | b"function_signature"
            | b"class_declaration"
            | b"abstract_class_declaration"
            | b"enum_declaration" => {
                if let Some(id) = n.field(b"name") {
                    declaration = Binding::Declaration(text(src, id));
                }
            }
            b"class" | b"function" | b"function_expression" | b"generator_function" => {
                if let Some(id) = n.field(b"name") {
                    hidden.push((text(src, id), Span::new(n), Some(n.start())));
                }
            }
            // Field initializers have the receiver of the instance (or
            // class for static fields). An arrow inherits that receiver.
            b"field_definition" | b"public_field_definition" | b"class_static_block" => {
                self.this_owner = Some(n.start());
                if n.ty() == b"class_static_block" {
                    self.function = Span::new(n);
                }
            }
            b"lexical_declaration" => return Binding::Variables(self.lexical),
            b"variable_declaration" => return Binding::Variables(self.function),
            b"for_in_statement" => {
                if let Some(kind) = n.field(b"kind") {
                    bindings(
                        src,
                        n.field(b"left"),
                        if kind.ty() == b"var" {
                            self.function
                        } else {
                            Span::new(n)
                        },
                        hidden,
                    );
                }
            }
            b"catch_clause" => bindings(src, n.field(b"parameter"), Span::new(n), hidden),
            _ => {}
        }
        if matches!(
            n.ty(),
            b"function_declaration"
                | b"generator_function_declaration"
                | b"function_signature"
                | b"function"
                | b"function_expression"
                | b"generator_function"
                | b"arrow_function"
                | b"method_definition"
        ) {
            // An arrow captures the current this. Ordinary functions get
            // their receiver at invocation, even inside a class method.
            if n.ty() != b"arrow_function" {
                self.this_owner = (n.ty() == b"method_definition").then(|| n.start());
            }
            self.function = Span::new(n);
            bindings(
                src,
                n.field(b"parameters").or_else(|| n.field(b"parameter")),
                self.function,
                hidden,
            );
        }
        declaration
    }
}

fn bindings<'a>(
    source: &'a [u8],
    node: Option<Node>,
    span: Span,
    out: &mut Vec<(&'a str, Span, Option<usize>)>,
) {
    let mut stack: Vec<_> = node.into_iter().collect();
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"identifier" | b"type_identifier" | b"shorthand_property_identifier_pattern" => {
                out.push((text(source, n), span, None))
            }
            b"required_parameter" | b"optional_parameter" => {
                stack.extend(n.field(b"pattern").or_else(|| n.field(b"name")))
            }
            b"assignment_pattern" | b"object_assignment_pattern" => stack.extend(n.field(b"left")),
            b"pair_pattern" => stack.extend(n.field(b"value")),
            b"rest_pattern" | b"formal_parameters" | b"object_pattern" | b"array_pattern" => {
                stack.extend(n.children())
            }
            _ => {}
        }
    }
}

pub(super) fn binding_names(src: &[u8], pattern: Option<Node>) -> Vec<&str> {
    let mut names = vec![];
    bindings(src, pattern, Span(-1, src.len()), &mut names);
    names.into_iter().map(|(name, _, _)| name).collect()
}

// Destructured Svelte block aliases follow JS parameter binding rules. In
// particular, {Card: Alias} binds Alias, not the property name Card.
pub(crate) fn template_parameters(pattern: &str) -> Vec<String> {
    let src = format!("function _({pattern}) {{}}");
    let mut parser = Parser::new(unsafe { tree_sitter_typescript() });
    let Some(tree) = parser.parse(src.as_bytes()) else {
        return vec![];
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let params = root.children().first().and_then(|n| n.field(b"parameters"));
    binding_names(src.as_bytes(), params)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// Collect the names a binding pattern declares, including destructured
/// object and array members and defaults, but not default values.
fn pattern_names(pattern: Option<Node>, src: &[u8], out: &mut HashSet<String>) {
    let mut stack: Vec<Node> = pattern.into_iter().collect();
    while let Some(node) = stack.pop() {
        match node.ty() {
            // A TypeScript class declaration names itself with a
            // type_identifier.
            b"identifier" | b"shorthand_property_identifier_pattern" | b"type_identifier" => {
                out.insert(text(src, node).to_owned());
            }
            b"pair_pattern" => stack.extend(node.field(b"value")),
            b"assignment_pattern" | b"object_assignment_pattern" => {
                stack.extend(node.field(b"left"))
            }
            b"object_pattern" | b"array_pattern" | b"rest_pattern" => stack.extend(node.children()),
            _ => {}
        }
    }
}

fn text(src: &[u8], n: Node) -> &str {
    std::str::from_utf8(n.text(src)).unwrap_or("")
}

// useTemplateRef takes its key from the literal, never the variable name.
fn template_ref_key(src: &[u8], declaration: Node) -> Option<&str> {
    let value = declaration
        .field(b"value")
        .filter(|v| v.ty() == b"call_expression")?;
    match text(src, value.field(b"function")?) {
        "ref" | "shallowRef" => Some(""),
        "useTemplateRef" => {
            let args = value
                .field(b"arguments")
                .filter(|a| a.ty() == b"arguments")?;
            let mut args = args.children().into_iter().filter(|n| n.ty() != b"comment");
            let arg = args.next()?;
            if args.next().is_some() || !matches!(arg.ty(), b"string" | b"template_string") {
                return None;
            }
            let [fragment] = *arg.children().as_slice() else {
                return None;
            };
            (fragment.ty() == b"string_fragment").then(|| text(src, fragment))
        }
        _ => None,
    }
}

fn member(src: &[u8], mut n: Node) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    while n.ty() == b"member_expression" {
        let prop = n.field(b"property")?;
        if prop.ty() != b"property_identifier" {
            return None;
        }
        parts.push(text(src, prop));
        n = n.field(b"object")?;
    }
    if n.ty() != b"identifier" || parts.is_empty() {
        return None;
    }
    parts.push(text(src, n));
    parts.reverse();
    Some(parts)
}

// Names borrow only the source bytes, never the parser's tree. Inline
// expressions and whole scripts share the same lexical binding rules.
#[derive(Default)]
pub(crate) struct InlineBindings<'a> {
    bindings: Vec<(&'a str, Span, Option<usize>)>,
    calls: HashSet<usize>,
}

impl<'a> InlineBindings<'a> {
    pub(crate) fn parse<const INLINE: bool>(source: &'a str) -> Option<Self> {
        let src = source.as_bytes();
        let mut parser = Parser::new(unsafe { tree_sitter_typescript() });
        let tree = parser.parse(&super::mask::typescript(src, false))?;
        Self::from_tree::<INLINE>(src, tree)
    }

    pub(crate) fn tsx(source: &'a str) -> Result<Self, &'static str> {
        // Simple conditional renders have no scope in which to bind a name.
        if !source.contains(['(', '{']) && !source.contains("=>") {
            return Ok(Self::default());
        }
        let src = source.as_bytes();
        let mut parser = Parser::new(unsafe { tree_sitter_tsx() });
        let tree = parser.parse(src).ok_or("E_PARSE_TIMEOUT")?;
        Self::from_tree::<false>(src, tree).ok_or("E_PARSE_DEPTH_EXCEEDED")
    }

    fn from_tree<const INLINE: bool>(src: &'a [u8], tree: super::Tree) -> Option<Self> {
        let root = unsafe { ts_tree_root_node(tree.0) };
        let mut scopes = LexicalScopes::collect::<INLINE>(
            root,
            src,
            None,
            None,
            None,
            None,
            false,
            false,
            ScopeRequest::bare(&HashSet::new()),
        );
        if scopes.truncated {
            return None;
        }
        scopes.hidden.extend(
            scopes
                .declarations
                .into_iter()
                .map(|(name, _, span, start)| (name, span, Some(start))),
        );
        Some(Self {
            bindings: scopes.hidden,
            calls: scopes.inline_calls,
        })
    }

    pub(crate) fn shadows(&self, name: &str, pos: usize) -> bool {
        self.bindings
            .iter()
            .any(|(key, span, _)| *key == name && span.contains(pos))
    }

    pub(crate) fn calls(&self, pos: usize) -> bool {
        self.calls.contains(&pos)
    }

    // A module-level require or async component is itself an import.
    pub(crate) fn nested(source: &'a str) -> Option<Self> {
        let mut bindings = Self::parse::<false>(source)?;
        bindings.bindings.retain(|(_, span, _)| span.0 >= 0);
        Some(bindings)
    }
}

// Reuse the declaration tree to check names without import collisions too.
// Keep only calls affected by a local binding. Enter lexical declarations
// before visiting calls, since a later let/const also hides an outer name.
pub(super) fn validate_calls(root: Node, src: &[u8], facts: &mut super::call_sites::Validation) {
    let scope = Span(-1, src.len());
    let mut stack = vec![(
        root,
        Context {
            this_owner: None,
            lexical: scope,
            function: scope,
            prefix: String::new(),
        },
    )];
    let mut hidden = vec![];
    let mut calls = HashMap::<&str, Vec<(usize, bool)>>::new();
    while let Some((node, mut ctx)) = stack.pop() {
        if matches!(
            node.ty(),
            b"regex" | b"comment" | b"string" | b"jsx_text" | b"string_fragment"
        ) {
            facts.excluded.push(node.start()..node.end());
            continue;
        }
        let children = node.children();
        match ctx.bind_node(node, src, &mut hidden) {
            Binding::Declaration(name) => {
                hidden.push((name, ctx.lexical, Some(node.start())));
            }
            Binding::Variables(scope) if scope.0 >= 0 => {
                for decl in children.iter().filter(|n| n.ty() == b"variable_declarator") {
                    match decl.field(b"name") {
                        Some(id) if id.ty() == b"identifier" => {
                            hidden.push((text(src, id), scope, Some(decl.start())))
                        }
                        pattern => bindings(src, pattern, scope, &mut hidden),
                    }
                }
            }
            _ => {}
        }
        if matches!(node.ty(), b"call_expression" | b"new_expression") {
            if let Some(mut id) = node
                .field(b"function")
                .or_else(|| node.field(b"constructor"))
            {
                let receiver = id.ty() == b"member_expression";
                if receiver {
                    id = id.field(b"object").unwrap_or(id);
                }
                if id.ty() == b"identifier" {
                    calls
                        .entry(text(src, id))
                        .or_default()
                        .push((id.start(), receiver));
                }
            }
        } else if node.ty() == b"arguments" {
            for &id in children.iter().filter(|n| n.ty() == b"identifier") {
                calls
                    .entry(text(src, id))
                    .or_default()
                    .push((id.start(), false));
            }
        } else if matches!(
            node.ty(),
            b"method_definition"
                | b"method_signature"
                | b"function_declaration"
                | b"function_signature"
                | b"function_expression"
                | b"generator_function_declaration"
        ) {
            if let Some(id) = node.field(b"name") {
                facts.excluded.push(id.start()..id.end());
            }
        }
        stack.extend(children.into_iter().rev().map(|child| (child, ctx.clone())));
    }
    let mut locals = HashMap::<_, Vec<_>>::new();
    for (name, span, declaration) in hidden {
        if span.0 >= 0 && calls.contains_key(name) {
            locals.entry(name).or_default().push((span, declaration));
        }
    }
    // A source-ordered sweep handles many sibling blocks without rescanning
    // every binding for each occurrence of a common name.
    for (name, mut scopes) in locals {
        scopes.sort_by_key(|(s, _)| (s.0, std::cmp::Reverse(s.1)));
        let mut scopes = scopes.into_iter().peekable();
        let mut active = vec![];
        // Bare arguments of an outer call can be visited before a
        // nested call occurring earlier in its argument list.
        let Some(positions) = calls.get_mut(name) else {
            continue;
        };
        positions.sort_unstable();
        for &(pos, receiver) in positions.iter() {
            while let Some(item) = scopes.next_if(|(s, _)| s.0 < pos as isize) {
                active.push(item);
            }
            while active.last().is_some_and(|(s, _)| !s.contains(pos)) {
                active.pop();
            }
            if let Some((scope, target)) = active.last() {
                if receiver {
                    facts.receiver_scopes.insert(pos, scope.0 as usize);
                }
                facts.bindings.insert(pos, *target);
            }
        }
    }
    facts.excluded.sort_unstable_by_key(|r| r.end);
}

struct LexicalScopes<'a> {
    requires: HashMap<String, Vec<(Span, usize)>>,
    namespaces: Vec<Namespace>,
    initializers: HashMap<usize, (usize, &'a str, Option<usize>)>,
    annotations: HashMap<usize, (usize, &'a str)>,
    dynamic_this: HashSet<usize>,
    pub(crate) property_types: properties::PropertyFacts,
    hidden: Vec<(&'a str, Span, Option<usize>)>,
    declarations: Vec<(&'a str, String, Span, usize)>,
    template_refs: HashMap<(&'a str, Span), (usize, &'a str)>,
    calls: Vec<(usize, Vec<&'a str>, bool)>,
    // Name and byte offset of each bare invocation.
    bare: Vec<(&'a str, usize)>,
    writes: Vec<(&'a str, Span, Option<usize>)>,
    inline_calls: HashSet<usize>,
    imports: HashMap<&'a str, Vec<(&'a str, &'a str)>>,
    methods: HashMap<(usize, String), Option<usize>>,
    signatures: HashSet<usize>,
    renders: Vec<(usize, usize, Vec<&'a str>)>,
    truncated: bool,
}

impl<'a> LexicalScopes<'a> {
    fn collect<const INLINE: bool>(
        root: Node,
        src: &'a [u8],
        ts_sites: Option<&super::import_context::Sites>,
        mut stores: Option<&mut stores::Stores>,
        ref_scope: Option<Span>,
        mut specs: Option<&mut specs::Specs>,
        jsx: bool,
        react: bool,
        request: ScopeRequest<'_>,
    ) -> Self {
        let collisions = request.collisions;
        // The scopes in which a declared `function require` (hoisted)
        // replaces the CommonJS loader: the body or program that holds it.
        let mut own_require: Vec<Span> = vec![];
        if src.windows(7).any(|w| w == b"require") {
            let mut walk = vec![root];
            while let Some(n) = walk.pop() {
                for c in n.children() {
                    if c.ty() == b"function_declaration"
                        && c.field(b"name")
                            .is_some_and(|name| text(src, name) == "require")
                    {
                        own_require.push(Span::new(n));
                    }
                    walk.push(c);
                }
            }
        }
        let scope = Span(-1, src.len());
        let mut stack = vec![(
            root,
            root,
            0,
            Context {
                this_owner: None,
                lexical: scope,
                function: scope,
                prefix: String::new(),
            },
        )];
        let mut namespaces = Vec::new();
        let mut initializers = HashMap::new();
        let mut annotations = HashMap::new();
        let mut requires = HashMap::<String, Vec<_>>::new();
        let mut dynamic_this = HashSet::new();
        let mut properties = properties::Properties::default();
        let mut hidden = Vec::new();
        let mut truncated = false;
        let mut template_refs = HashMap::new();
        let mut declarations = Vec::new();
        let mut calls = Vec::new();
        let mut bare = vec![];
        let mut writes = vec![];
        let mut inline_calls = HashSet::new();
        let mut imports = HashMap::new();
        let mut methods = HashMap::new();
        let mut signatures = HashSet::new();
        let mut callbacks = Vec::new();
        let mut renders = Vec::new();
        while let Some((n, parent, depth, mut ctx)) = stack.pop() {
            if depth >= super::LIMIT {
                truncated = true;
                continue;
            }
            if request.aliases {
                properties.visit(src, n, parent, &ctx);
            }
            if request.aliases && n.ty() == b"this" && ctx.this_owner.is_none() {
                dynamic_this.insert(n.start());
            }
            if request.receivers {
                if let Some(target) = write_target(n) {
                    bindings(src, Some(target), Span::new(target), &mut writes);
                }
            }
            if let Some(stores) = stores.as_deref_mut() {
                stores.visit(n, parent, src);
            }
            if let Some(specs) = specs.as_deref_mut() {
                specs.visit(n, parent, src, &ctx);
            }
            let children = n.children();
            match n.ty() {
                b"internal_module" | b"module" => {
                    if let (Some(name), Some(body)) = (n.field(b"name"), n.field(b"body")) {
                        if matches!(name.ty(), b"identifier" | b"nested_identifier")
                            && body.ty() == b"statement_block"
                        {
                            let name = text(src, name)
                                .split('.')
                                .map(str::trim)
                                .collect::<Vec<_>>()
                                .join(".");
                            ctx.prefix = qualify(&ctx.prefix, &name);
                            namespaces.push(Namespace {
                                jsx_exports: if jsx {
                                    jsx_namespace_exports(body, src)
                                } else {
                                    vec![]
                                },
                                path: ctx.prefix.clone(),
                                body: Span::new(body),
                                declaration: ctx.lexical,
                            });
                        }
                    }
                }
                _ => {}
            }
            match ctx.bind_node(n, src, &mut hidden) {
                Binding::Declaration(name) => {
                    if jsx && n.ty() == b"function_signature" {
                        signatures.insert(n.start());
                    }
                    if jsx && matches!(n.ty(), b"class_declaration" | b"abstract_class_declaration")
                    {
                        jsx_methods(n, n.field(b"body"), &mut methods, src);
                    }
                    declarations.push((name, qualify(&ctx.prefix, name), ctx.lexical, n.start()));
                }
                Binding::Variables(scope) => {
                    for child in &children {
                        if child.ty() == b"variable_declarator" {
                            if let Some(s) = stores.as_deref_mut().filter(|_| {
                                n.ty() == b"lexical_declaration"
                                    && n.text(src).starts_with(b"const")
                            }) {
                                s.bind(*child, src, ctx.lexical);
                            }
                            let name = child.field(b"name");
                            if let Some(id) = name.filter(|v| v.ty() == b"identifier") {
                                if jsx {
                                    jsx_methods(*child, child.field(b"value"), &mut methods, src);
                                }
                                let local = text(src, id);
                                if request.captures
                                    && scope.0 >= 0
                                    && n.ty() == b"lexical_declaration"
                                    && child.field(b"value").is_none()
                                    && !child.has_error()
                                {
                                    // A simple declared type is stable even if construction
                                    // happens after the nested function's definition.
                                    if let Some(ty) = child
                                        .field(b"type")
                                        .and_then(|a| a.child(b"type_identifier"))
                                    {
                                        annotations
                                            .insert(child.start(), (child.end(), text(src, ty)));
                                    }
                                }
                                if scope.0 >= 0
                                    && (request.aliases
                                        || request.receivers && collisions.contains(local))
                                {
                                    if let Some(value) = child.field(b"value") {
                                        let ty = match value.ty() {
                                            b"this" if n.text(src).starts_with(b"const") => {
                                                Some("this")
                                            }
                                            b"new_expression" => value
                                                .field(b"constructor")
                                                .filter(|n| n.ty() == b"identifier")
                                                .map(|n| text(src, n)),
                                            _ => None,
                                        };
                                        if let Some(ty) = ty {
                                            initializers.insert(
                                                child.start(),
                                                (child.end(), ty, ctx.this_owner),
                                            );
                                        }
                                    }
                                }
                                if request.receivers
                                    && collisions.contains(local)
                                    && child.field(b"value").is_some_and(|value| {
                                        let call = if value.ty() == b"await_expression" {
                                            value.child(b"call_expression")
                                        } else {
                                            Some(value)
                                        };
                                        call.filter(|c| c.ty() == b"call_expression")
                                            .and_then(|c| c.field(b"function"))
                                            .is_some_and(|f| text(src, f) == "require")
                                    })
                                {
                                    requires
                                        .entry(local.into())
                                        .or_default()
                                        .push((scope, child.end()));
                                }
                                if react && collisions.contains(local) {
                                    if let Some(at) = named_react_callback(src, *child, local) {
                                        callbacks.push((hidden.len(), child.start(), at));
                                    }
                                }
                                hidden.push((local, scope, Some(child.start())));
                            } else {
                                let first = hidden.len();
                                bindings(src, name, scope, &mut hidden);
                                let value = child.field(b"value");
                                let loader = value
                                    .filter(|v| v.ty() == b"await_expression")
                                    .and_then(|v| {
                                        v.children()
                                            .into_iter()
                                            .find(|n| n.ty() == b"call_expression")
                                    })
                                    .and_then(|v| v.field(b"function"))
                                    .is_some_and(|n| n.ty() == b"import")
                                    || value
                                        .filter(|v| v.ty() == b"call_expression")
                                        .and_then(|v| v.field(b"function"))
                                        .is_some_and(|f| {
                                            f.ty() == b"identifier"
                                                && !own_require.iter().any(|&span| {
                                                    span.contains(f.start())
                                                })
                                                && text(src, f) == "require"
                                                // A parameter or local named require
                                                // is not the CommonJS loader.
                                                && !hidden.iter().any(|&(name, span, _)| {
                                                    name == "require" && span.contains(f.start())
                                                })
                                        });
                                // TypeScript has already associated assertion-wrapped
                                // loaders with their exact variable declarator.
                                if name.is_some_and(|n| n.ty() == b"object_pattern")
                                    && (loader
                                        || ts_sites.is_some_and(|sites| sites.binds_loader(*child)))
                                {
                                    // Retain the declaration offset so a destructured
                                    // import or require can resolve only in its
                                    // lexical scope.
                                    for (_, _, decl) in &mut hidden[first..] {
                                        *decl = Some(child.start());
                                    }
                                }
                            }
                            if ref_scope.is_some_and(|body| scope.0 < 0 || scope == body) {
                                if let Some(id) = name.filter(|id| id.ty() == b"identifier") {
                                    if let Some(key) = template_ref_key(src, *child) {
                                        template_refs
                                            .insert((text(src, id), scope), (child.start(), key));
                                    }
                                }
                            }
                        }
                    }
                }
                Binding::Other => {}
            }
            match n.ty() {
                b"class" if jsx && n.field(b"name").is_some() => {
                    jsx_methods(n, n.field(b"body"), &mut methods, src);
                }
                b"import_statement" if jsx || react => jsx_imports(src, n, &mut imports),
                b"jsx_opening_element" | b"jsx_self_closing_element" if jsx => {
                    if let Some(name) = n.field(b"name") {
                        let parts = if name.ty() == b"identifier" {
                            vec![text(src, name)]
                        } else {
                            member(src, name).unwrap_or_default()
                        };
                        if matches!(parts.len(), 2 | 3)
                            || parts.len() == 1
                                && parts[0]
                                    .as_bytes()
                                    .first()
                                    .is_some_and(|c| !c.is_ascii_lowercase())
                        {
                            // TSX nodes can start with whitespace before the '<'.
                            let prefix = &src[n.start()..name.start()];
                            if let Some(offset) = prefix.iter().position(|c| *c == b'<') {
                                let line =
                                    unsafe { super::ts_node_start_point(n).row as usize + 1 }
                                        + prefix[..offset].iter().filter(|c| **c == b'\n').count();
                                renders.push((n.start() + offset, line, parts));
                            }
                        }
                    }
                }
                b"call_expression" | b"new_expression" => {
                    if let Some(callee) = n.field(b"function").or_else(|| n.field(b"constructor")) {
                        if INLINE && n.ty() == b"call_expression" {
                            inline_calls.insert(callee.start());
                        }
                        if !collisions.is_empty()
                            && callee.ty() == b"identifier"
                            && collisions.contains(text(src, callee))
                        {
                            bare.push((text(src, callee), callee.start()));
                        }
                        if let Some(parts) = member(src, callee) {
                            let args = n
                                .field(b"arguments")
                                .is_some_and(|a| a.ty() == b"arguments");
                            calls.push((callee.start(), parts, args));
                        }
                    }
                }
                _ => {}
            }
            stack.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|child| (child, n, depth + 1, ctx.clone())),
            );
        }
        // A parameter or a hoisted local named useCallback hides React's import.
        if imports
            .get("useCallback")
            .is_some_and(|imports| imports.as_slice() == [("react", "useCallback")])
        {
            for (index, start, callback) in callbacks {
                if !hidden
                    .iter()
                    .any(|&(name, span, _)| name == "useCallback" && span.contains(start))
                {
                    hidden[index].2 = Some(callback);
                }
            }
        }
        Self {
            requires,
            namespaces,
            dynamic_this,
            property_types: properties.finish(
                hidden
                    .iter()
                    .map(|&(name, span, pos)| {
                        let kind = match pos.and_then(|p| initializers.get(&p)) {
                            Some(&(end, "this", Some(member))) => {
                                properties::Binding::This { end, member }
                            }
                            _ => properties::Binding::Local,
                        };
                        (name, span, kind)
                    })
                    .chain(declarations.iter().map(|&(name, _, span, start)| {
                        (name, span, properties::Binding::Declaration(start))
                    })),
            ),
            initializers,
            annotations,
            hidden,
            declarations,
            template_refs,
            calls,
            bare,
            writes,
            inline_calls,
            imports,
            methods,
            signatures,
            renders,
            truncated,
        }
    }
}

impl Scan {
    pub(crate) fn may_capture_typed_local(file: &super::File, source: &str) -> bool {
        file.language == "TypeScript"
            && source.contains("let")
            && file.symbols.iter().any(|s| s.kind == "function" && s.local)
    }

    pub(crate) fn needs_instances(file: &File) -> bool {
        if !matches!(file.language.as_str(), "JavaScript" | "TypeScript") {
            return false;
        }
        // Local export clauses and CommonJS objects may have no exported
        // variable symbol. Test the raw bytes without decoding the file.
        static NEW: std::sync::LazyLock<crate::next::pattern::bytes::Regex> =
            std::sync::LazyLock::new(|| crate::next::pattern::bytes::Regex::new(r"(?-u:\bnew\b)"));
        static EXPORT: std::sync::LazyLock<crate::next::pattern::bytes::Regex> =
            std::sync::LazyLock::new(|| {
                crate::next::pattern::bytes::Regex::new(
                    r"(?-u:\bexport(?:\s*\{|\s+default\b|\s+const\b|\s*/)|\bmodule\s*\.\s*exports\b)",
                )
            });
        // Even without a constructor, a CommonJS object literal exposes
        // module members, not methods belonging to a private class.
        static OBJECT: std::sync::LazyLock<crate::next::pattern::bytes::Regex> =
            std::sync::LazyLock::new(|| {
                crate::next::pattern::bytes::Regex::new(
                    r"(?-u:\bmodule\s*\.\s*exports\s*=\s*(?:\{|/))",
                )
            });
        if NEW.is_match(&file.content) {
            EXPORT.is_match(&file.content)
        } else {
            OBJECT.is_match(&file.content)
        }
    }

    pub(crate) fn shadows_receiver(&self, name: &str, at: usize) -> bool {
        self.shadows
            .get(name)
            .is_some_and(|ranges| ranges.iter().any(|range| range.contains(at)))
    }

    // A require can be local to a function. Its own declaration is also
    // recorded as a shadow, so only narrower bindings hide that require.
    pub(crate) fn require_visible(&self, name: &str, at: usize) -> bool {
        let Some((scope, ready)) = self.requires.get(name).and_then(|entries| {
            entries
                .iter()
                .filter(|(span, _)| span.contains(at))
                .max_by_key(|(span, _)| span.0)
        }) else {
            return false;
        };
        at >= *ready
            && !self.shadows.get(name).is_some_and(|shadows| {
                shadows
                    .iter()
                    .any(|other| other.0 > scope.0 && other.contains(at))
            })
    }

    // The same module-level constructor can produce different instances
    // before and after a write. Keep an unknown object after a write so
    // the namespace fallback cannot invent a method on the exporter.
    fn instances(root: Node, src: &[u8], shadowed: impl Fn(&str, usize) -> bool) -> ExportSummary {
        let mut candidates = HashMap::new();
        let mut exported = HashMap::new();
        let mut common = HashMap::new();
        let mut object_export = false;
        let mut methods = HashMap::new();
        let mut replaced_methods = Vec::new();
        let constructor = |value: Node| {
            if value.ty() != b"new_expression" {
                return None;
            }
            let ctor = value
                .field(b"constructor")
                .filter(|n| n.ty() == b"identifier")?;
            let ty = text(src, ctor);
            Some(if shadowed(ty, ctor.start()) { "" } else { ty })
        };
        let module_exports = |n: Node| {
            n.ty() == b"member_expression"
                && n.field(b"object").is_some_and(|o| text(src, o) == "module")
                && n.field(b"property")
                    .is_some_and(|p| text(src, p) == "exports")
        };
        for stmt in root.children() {
            let export = stmt.ty() == b"export_statement";
            let decl = if !export {
                stmt
            } else if let Some(decl) = stmt.field(b"declaration") {
                decl
            } else {
                // A re-export with a source refers to a different module,
                // even when this file defines the same local spelling.
                if stmt.field(b"source").is_some() || text(src, stmt).starts_with("export type ") {
                    continue;
                }
                if let Some(id) = stmt.field(b"value").filter(|n| n.ty() == b"identifier") {
                    exported.insert("default", text(src, id));
                }
                for clause in stmt
                    .children()
                    .into_iter()
                    .filter(|n| n.ty() == b"export_clause")
                {
                    for item in clause.children() {
                        let Some(local) = item.field(b"name").filter(|n| n.ty() == b"identifier")
                        else {
                            continue;
                        };
                        if src[item.start()..local.start()]
                            .trim_ascii()
                            .starts_with(b"type")
                        {
                            continue;
                        }
                        let public = item.field(b"alias").unwrap_or(local);
                        exported.insert(text(src, public), text(src, local));
                    }
                }
                continue;
            };
            if decl.ty() == b"lexical_declaration" && text(src, decl).starts_with("const") {
                for item in decl.children() {
                    let Some(id) = item.field(b"name").filter(|n| n.ty() == b"identifier") else {
                        continue;
                    };
                    let Some(ty) = item.field(b"value").and_then(constructor) else {
                        continue;
                    };
                    let name = text(src, id);
                    candidates.insert(name, ty);
                    if export {
                        exported.insert(name, name);
                    }
                }
            } else if stmt.ty() == b"expression_statement" {
                for expr in stmt.children() {
                    let target = if expr.ty() == b"unary_expression"
                        && text(src, expr).starts_with("delete")
                    {
                        expr.field(b"argument")
                    } else {
                        write_target(expr)
                    };
                    let Some(left) = target else { continue };
                    let right = expr
                        .field(b"right")
                        .filter(|_| expr.ty() == b"assignment_expression");
                    let whole = module_exports(left);
                    if whole {
                        common.clear();
                        methods.clear();
                        object_export = right.is_some_and(|n| n.ty() == b"object");
                    }
                    if !object_export
                        || !whole && !left.field(b"object").is_some_and(module_exports)
                    {
                        continue;
                    }
                    // Preserve the unknown marker when a later write makes a
                    // previously known instance unsafe to resolve.
                    let mut write = |key: Option<Node>, value: Option<Node>| {
                        let key = key.and_then(|k| match k.ty() {
                            b"property_identifier" | b"shorthand_property_identifier" => {
                                Some(text(src, k))
                            }
                            b"string" => Some(text(src, k).trim_matches(['\'', '"'])),
                            _ => None,
                        });
                        let Some(key) = key else {
                            common.values_mut().for_each(|ty| *ty = "");
                            methods.clear();
                            return;
                        };
                        methods.remove(key);
                        if let Some(method) = value.filter(|n| n.ty() == b"method_definition") {
                            // Accessors declare values, not callable properties.
                            if !method
                                .all_children()
                                .iter()
                                .any(|n| matches!(n.ty(), b"get" | b"set"))
                            {
                                methods.insert(key, method.start());
                            }
                        }
                        let ty = value.and_then(|v| match v.ty() {
                            b"identifier" | b"shorthand_property_identifier" => {
                                candidates.get(text(src, v)).copied()
                            }
                            _ => constructor(v),
                        });
                        if let Some(ty) = ty {
                            common.insert(key, ty);
                        } else if let Some(previous) = common.get_mut(key) {
                            *previous = "";
                        }
                    };
                    if whole {
                        for property in right.into_iter().flat_map(Node::children) {
                            match property.ty() {
                                b"shorthand_property_identifier" => {
                                    write(Some(property), Some(property))
                                }
                                b"spread_element" => write(None, None),
                                b"pair" => write(property.field(b"key"), property.field(b"value")),
                                b"method_definition" => {
                                    // If exports is later replaced by a class or instance,
                                    // the direct require path must not revive stale methods.
                                    replaced_methods.push(property.start());
                                    write(property.field(b"name"), Some(property))
                                }
                                _ => {}
                            }
                        }
                    } else {
                        write(
                            left.field(b"property").or_else(|| left.field(b"index")),
                            right,
                        );
                    }
                }
            }
        }
        let mut instances = Vec::new();
        for (key, name) in exported {
            if let Some(ty) = candidates.get(name) {
                instances.push((key.to_owned(), (*ty).to_owned()));
            }
        }
        instances.extend(
            common
                .into_iter()
                .map(|(key, ty)| (key.to_owned(), ty.to_owned())),
        );
        ExportSummary {
            instances,
            commonjs_object: object_export.then(|| methods.into_values().collect()),
            replaced_methods: if object_export {
                Vec::new()
            } else {
                replaced_methods
            },
        }
    }

    // Most candidate exporters have no top-level instance. Check the root
    // first, walking the scope tree only if a constructor can be affected by
    // an earlier write. Never retain file-local scopes in the summary.
    pub(crate) fn export_summary(
        file: &File,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<crate::model::Diagnostic>,
    ) -> Option<ExportSummary> {
        if let Some(facts) = projection(file).filter(|_| super::default_budget(budget)) {
            if let Some(exports) = facts
                .exports
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                return Some(exports);
            }
        }
        let tree = Self::scope_tree(file, budget, failures)?;
        let root = unsafe { ts_tree_root_node(tree.0) };
        Some(Self::exports_from_tree(root, &file.content))
    }

    fn exports_from_tree(root: Node, src: &[u8]) -> ExportSummary {
        let writes = std::cell::OnceCell::new();
        Self::instances(root, src, |name, at| {
            let writes = writes.get_or_init(|| {
                let mut first = HashMap::new();
                let mut stack = vec![root];
                let mut names = vec![];
                let mut shadows = None;
                while let Some(node) = stack.pop() {
                    stack.extend(node.children());
                    let Some(target) = write_target(node) else {
                        continue;
                    };
                    bindings(src, Some(target), Span::new(target), &mut names);
                    for (key, _, _) in names.drain(..) {
                        let inner = shadows.get_or_insert_with(|| nested_bindings(root, src));
                        if !inner
                            .get(key)
                            .is_some_and(|ranges| ranges.iter().any(|s| s.contains(target.start())))
                        {
                            let pos = first.entry(key).or_insert(target.start());
                            *pos = (*pos).min(target.start());
                        }
                    }
                }
                first
            });
            writes.get(name).is_some_and(|&pos| pos < at)
        })
    }

    // JSX renders, callback bindings and lexical shadows belong to the
    // caller. Only namespace membership and exported constructor instances
    // escape this scan. Keep even possible reopened namespaces, including
    // TSX parsed under a JavaScript label and non-ASCII separators.
    pub(crate) fn private_jsx(
        file: &File,
        instances: bool,
        budget: Option<&(u64, String)>,
    ) -> bool {
        !instances
            && matches!(file.language.as_str(), "JavaScript" | "TypeScript")
            && Self::is_jsx(file)
            && file.template_tags.is_empty()
            && super::default_budget(budget)
            && std::str::from_utf8(&file.content)
                .is_ok_and(|src| !src.contains("namespace") && !src.contains("module"))
    }

    pub(crate) fn is_jsx(file: &File) -> bool {
        file.path.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("jsx") || ext.eq_ignore_ascii_case("tsx")
        })
    }
    pub(crate) fn needs_namespace(file: &File) -> bool {
        // A word boundary avoids re-parsing ordinary module identifiers
        // and import specifiers on the hot path through large TS projects.
        static DECLARATION: std::sync::LazyLock<crate::next::pattern::bytes::Regex> =
            std::sync::LazyLock::new(|| {
                crate::next::pattern::bytes::Regex::new(r"(?-u:\b(?:namespace|module)(?:\s|/))")
            });
        matches!(
            file.language.as_str(),
            "TypeScript" | "Vue" | "Svelte" | "Astro"
        ) && DECLARATION.is_match(&file.content)
    }

    /// Classify a JavaScript or TypeScript file from its syntax tree, with
    /// the same grammar and masking as the scope walk. None means the parse
    /// failed or timed out.
    pub(crate) fn module_facts(
        file: &File,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<crate::model::Diagnostic>,
    ) -> Option<ModuleFacts> {
        if let Some(facts) = projection(file).filter(|_| super::default_budget(budget)) {
            if let Some(module) = facts
                .module
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                return Some(module);
            }
        }
        let Some(tree) = Self::parse_tree(file, budget.map(|(micros, _)| *micros)) else {
            let duration = budget.map_or("5s", |(_, label)| label.as_str());
            let mut d = super::diagnostic(
                &file.path,
                "E_PARSE_TIMEOUT",
                format!("context deadline exceeded: tree-sitter scope parse exceeded {duration}"),
            );
            d.effect_on_semantic_completeness = "relation-phase scope parse failed; this file is treated as a module, so calls that do not import its names get no by-name edge to it".into();
            failures.push(d);
            return None;
        };
        Some(Self::collect_module_facts(
            unsafe { ts_tree_root_node(tree.0) },
            &file.content,
            true,
        ))
    }

    // A loader site can check the same lexical bindings while the original
    // tree is still available, without reparsing the file.
    pub(super) fn module_facts_from_tree(root: Node, src: &[u8]) -> ModuleFacts {
        Self::collect_module_facts(root, src, false)
    }

    fn collect_module_facts(root: Node, src: &[u8], collect_values: bool) -> ModuleFacts {
        let mut facts = ModuleFacts {
            module: root
                .children()
                .iter()
                .any(|n| matches!(n.ty(), b"import_statement" | b"export_statement")),
            program: root.start()..root.end(),
            ..Default::default()
        };
        module_bindings(root, src, &mut facts);
        // A name is local where a binding's scope covers the use. `var` and
        // plain function declarations (sloppy-mode hoisting) bind at the
        // nearest function or the program; let, const, classes and
        // generator declarations at their block; parameters and a named
        // expression's name inside their own function. A binding covers its
        // whole scope, so a use before the declaration is still local.
        let mut bindings: Vec<(String, std::ops::Range<usize>)> = Vec::new();
        let mut uses: Vec<(&str, usize)> = Vec::new();
        let mut bind = |pattern: Option<Node>, scope: &std::ops::Range<usize>| {
            let mut names = HashSet::new();
            pattern_names(pattern, src, &mut names);
            bindings.extend(names.into_iter().map(|n| (n, scope.clone())));
        };
        let program = root.start()..root.end();
        let mut invalidations = Vec::new();
        let mut exports = Vec::new();
        let mut local_functions = HashMap::new();
        let mut values = ValueSites::default();
        let mut members = ClassMembers::default();
        let mut stack = vec![(root, String::new(), program.clone(), program, None, None)];
        while let Some((node, path, function, block, this, class)) = stack.pop() {
            if collect_values {
                value_sites(node, src, &mut values);
                // A field's value is read here but evaluated inside the field,
                // where a static one has the class as `this`.
                let around = match node.ty() {
                    b"field_definition" | b"public_field_definition" => member_this(node, this),
                    _ => this,
                };
                for (name, at) in values.members.drain(..) {
                    if let Some((class, fixed)) = around {
                        members.sites.push((class, fixed, name, at));
                    }
                }
                members.write(node, this, src);
                if node.ty() == b"class_body" {
                    if let Some((class, _)) = this {
                        members.declare(node, class, src);
                    }
                }
                if let Some(target) = write_target(node) {
                    let mut names = HashSet::new();
                    pattern_names(Some(target), src, &mut names);
                    invalidations.extend(names.into_iter().map(|name| (name, target.start())));
                }
                // Signatures are separate syntax nodes even when only the
                // implementation has a symbol. Invalidate just this binding.
                if node.ty() == b"function_signature" {
                    if let Some(id) = node.field(b"name") {
                        invalidations.push((text(src, id).to_owned(), id.start()));
                    }
                }
            }
            let mut inner = path.clone();
            let range = node.start()..node.end();
            let callable = matches!(
                node.ty(),
                b"function_declaration"
                    | b"generator_function_declaration"
                    | b"function"
                    | b"function_expression"
                    | b"generator_function"
                    | b"arrow_function"
                    | b"method_definition"
                    | b"class_static_block"
            );
            let own_function = if callable {
                range.clone()
            } else {
                function.clone()
            };
            let own_block = if callable
                || matches!(
                    node.ty(),
                    b"statement_block"
                        | b"switch_body"
                        | b"catch_clause"
                        | b"for_statement"
                        | b"for_in_statement"
                        | b"class"
                ) {
                range.clone()
            } else {
                block.clone()
            };
            if matches!(
                node.ty(),
                b"class_declaration" | b"abstract_class_declaration" | b"class"
            ) {
                facts.class_extends.push(class_extends(node));
            }
            match node.ty() {
                b"ambient_declaration" => {
                    for child in node.children() {
                        if child.ty() == b"statement_block" {
                            facts.globals.push(child.start()..child.end());
                        }
                    }
                }
                b"module" | b"internal_module" => {
                    let name = node.field(b"name");
                    let body = node.field(b"body");
                    if let (Some(name), Some(body)) = (name, body) {
                        if matches!(name.ty(), b"string" | b"template_string") {
                            facts.hidden.push(body.start()..body.end());
                        } else {
                            if !inner.is_empty() {
                                inner.push('.');
                            }
                            // namespace A . B is the same path as A.B.
                            inner.extend(text(src, name).chars().filter(|c| !c.is_whitespace()));
                            facts
                                .namespaces
                                .push((inner.clone(), body.start()..body.end()));
                        }
                    }
                }
                // `var` binds at the function or program, let and const at
                // the block. A labeled statement's label is not a binding.
                b"variable_declaration" | b"lexical_declaration" => {
                    let scope = if node.ty() == b"variable_declaration" {
                        &function
                    } else {
                        &block
                    };
                    for declarator in node.children() {
                        if declarator.ty() == b"variable_declarator" {
                            let name = declarator.field(b"name");
                            bind(name, scope);
                            // Variable-bound functions are indexed at the declarator.
                            // Keep its exact scope so an inner binding cannot reach
                            // a same-named function in an enclosing scope.
                            if collect_values && *scope != facts.program {
                                if let Some(id) = name.filter(|n| n.ty() == b"identifier") {
                                    if declarator.field(b"value").is_some_and(|v| {
                                        matches!(
                                            v.ty(),
                                            b"arrow_function"
                                                | b"function_expression"
                                                | b"function"
                                                | b"generator_function"
                                        )
                                    }) {
                                        local_functions.insert(
                                            (text(src, id), scope.start),
                                            declarator.start(),
                                        );
                                    }
                                }
                            }
                            if collect_values
                                && *scope == facts.program
                                && name.is_some_and(|n| n.ty() == b"object_pattern")
                                && declarator.field(b"value").is_some_and(|v| {
                                    v.ty() == b"call_expression"
                                        && v.field(b"function").is_some_and(|n| {
                                            n.ty() == b"identifier" && n.text(src) == b"require"
                                        })
                                })
                            {
                                if let Some(pattern) = name {
                                    for local in binding_names(src, name) {
                                        facts
                                            .require_patterns
                                            .insert(local.to_owned(), pattern.start());
                                    }
                                }
                            }
                        }
                    }
                }
                b"for_in_statement" => {
                    let var = node.field(b"kind").is_some_and(|k| k.text(src) == b"var");
                    bind(
                        node.field(b"left"),
                        if var { &function } else { &own_block },
                    );
                }
                // A plain function declaration also hoists out of a block.
                b"function_declaration" => {
                    // ES modules are strict. A block function hides an import
                    // only inside that block, including before its declaration.
                    let scope = if facts.module { &block } else { &function };
                    bind(node.field(b"name"), scope);
                    if collect_values && *scope != facts.program {
                        if let Some(name) = node.field(b"name") {
                            local_functions.insert((text(src, name), scope.start), node.start());
                        }
                    }
                }
                b"generator_function_declaration"
                | b"class_declaration"
                | b"abstract_class_declaration"
                | b"function_signature" => bind(node.field(b"name"), &block),
                // A named function, generator or class expression binds
                // its name only inside itself.
                b"function" | b"function_expression" | b"generator_function" | b"class" => {
                    bind(node.field(b"name"), &range)
                }
                // A single unparenthesized arrow parameter, as in
                // require => require("x").
                b"arrow_function" => bind(node.field(b"parameter"), &range),
                b"catch_clause" => bind(node.field(b"parameter"), &range),
                // Parameters bind inside the function that owns this list.
                b"formal_parameters" => {
                    for param in node.children() {
                        let pattern = match param.ty() {
                            b"required_parameter" | b"optional_parameter" => {
                                param.field(b"pattern")
                            }
                            _ => Some(param),
                        };
                        bind(pattern, &function);
                    }
                }
                // Every reference by name: a callee, a constructor, a
                // callback argument or a shorthand property value.
                b"identifier" | b"shorthand_property_identifier" => {
                    facts.calls.push(node);
                }
                b"new_expression" => {
                    if let Some(class) = node
                        .field(b"constructor")
                        .filter(|n| n.ty() == b"identifier")
                    {
                        facts.invoked.push(class);
                    }
                }
                b"call_expression" => {
                    if let Some(name) = node.field(b"function").filter(|n| n.ty() == b"identifier")
                    {
                        facts.invoked.push(name);
                    }
                    // An AMD loader call, require([...], callback), does not
                    // make a script a CommonJS module.
                    let amd = node
                        .field(b"arguments")
                        .and_then(|args| args.children().into_iter().next())
                        .is_some_and(|first| first.ty() == b"array");
                    if !amd
                        && node
                            .field(b"function")
                            .is_some_and(|f| f.ty() == b"identifier" && f.text(src) == b"require")
                    {
                        uses.push(("require", node.start()));
                    }
                }
                b"assignment_expression" | b"augmented_assignment_expression" => {
                    // The innermost property identifies the CommonJS root.
                    let mut target = node.field(b"left");
                    let mut last = None;
                    while let Some(member) = target.filter(|t| t.ty() == b"member_expression") {
                        last = member.field(b"property");
                        target = member.field(b"object");
                    }
                    let root = match target
                        .filter(|t| t.ty() == b"identifier")
                        .map(|t| t.text(src))
                    {
                        Some(b"exports") if last.is_some() => Some("exports"),
                        Some(b"module") if last.map(|p| p.text(src)) == Some(b"exports") => {
                            Some("module")
                        }
                        _ => None,
                    };
                    if let Some(root) = root {
                        // A mixed ES/CommonJS module can export through writes.
                        facts.private_values.clear();
                        uses.push((root, node.start()));
                        if collect_values {
                            exports.push((root, node));
                        }
                    }
                }
                _ => {}
            }
            stack.extend(node.children().into_iter().map(|child| {
                // Parameters cover the defaults and the body. Declarations
                // hoisted from the body cannot shadow a default initializer.
                let scope = if callable && child.ty() == b"statement_block" {
                    child.start()..child.end()
                } else {
                    own_function.clone()
                };
                let inside = this_class(node, child, this, class);
                // A method directly in a class body is a method of the class.
                let owner = if node.ty() == b"class_body" {
                    this
                } else {
                    None
                };
                (
                    child,
                    inner.clone(),
                    scope,
                    own_block.clone(),
                    inside,
                    owner,
                )
            }));
        }
        facts.module |= uses.iter().any(|(name, at)| {
            !bindings
                .iter()
                .any(|(bound, scope)| bound == name && scope.contains(at))
        });
        bindings.sort_by(|a, b| (&a.0, a.1.start, a.1.end).cmp(&(&b.0, b.1.start, b.1.end)));
        facts.calls.finish();
        facts.invoked.finish();
        bindings.shrink_to_fit();
        facts.bindings = bindings;
        if collect_values {
            // A write to the outer binding invalidates its target even when
            // the write is conditional or captured by another function.
            let mut sites = values.names;
            let scope =
                |name: &str, at| facts.declaration_at(name, at).map_or(&facts.program, |r| r);
            let changed: HashSet<_> = invalidations
                .iter()
                .map(|(name, at)| (name.as_str(), scope(name, *at).start))
                .collect();
            // Exporting a name, like an ES export list, is not a use.
            // Ignore direct export values only. Calls in initializers and
            // uses inside exported functions still have their own sites.
            let mut exported = ValueSites::default();
            for (root, assignment) in exports {
                if facts.imports.contains_key(root)
                    || facts.declaration_at(root, assignment.start()).is_some()
                {
                    continue;
                }
                value_sites(assignment, src, &mut exported);
                if let Some(object) = assignment.field(b"right").filter(|v| v.ty() == b"object") {
                    for field in object.children() {
                        value_sites(field, src, &mut exported);
                    }
                }
            }
            let exported: HashSet<_> = exported.names.into_iter().map(|site| site.0).collect();
            let mut locals = HashMap::new();
            sites.retain(|site| {
                let (name, at) = site.read(src);
                let range = scope(name, at);
                let key = (name, range.start);
                if exported.contains(&site.0) || changed.contains(&key) {
                    return false;
                }
                if *range == facts.program {
                    return true;
                }
                if let Some(start) = local_functions.get(&key) {
                    locals.insert(at, *start);
                    return true;
                }
                false
            });
            for key in changed {
                if key.1 == facts.program.start {
                    facts.unstable_values.insert(key.0.to_owned());
                } else if let Some(&start) = local_functions.get(&key) {
                    facts.unstable_locals.insert(start);
                }
            }
            facts.local_values = locals;
            for (name, at, start) in members.resolve() {
                facts.member_values.insert(at, start);
                sites.push(Identifier(at as u32, (at + name.len()) as u32));
            }
            sites.sort_unstable_by_key(|site| site.0);
            sites.shrink_to_fit();
            facts.value_sites = sites;
        }
        facts.globals.sort_unstable_by_key(|r| r.start);
        facts.hidden.sort_unstable_by_key(|r| r.start);
        facts.namespaces.sort_unstable_by_key(|(_, r)| r.start);
        facts
    }

    // The scope walk and lazily resolved spec exports must see the same
    // position-preserving grammar input and relation-phase time limit.
    pub(super) fn parse_tree(file: &File, timeout_us: Option<u64>) -> Option<super::Tree> {
        let src = &file.content;
        let flow = file.language == "JavaScript" && super::flow::detected(src);
        let mut parser = Parser::new(unsafe {
            if Self::is_jsx(file) || flow {
                tree_sitter_tsx()
            } else if file.language == "JavaScript" {
                super::tree_sitter_javascript()
            } else {
                tree_sitter_typescript()
            }
        });
        // The entity and relation walks have independent time budgets.
        // Tree-sitter interprets zero as unlimited, even for an expired budget.
        if let Some(micros) = timeout_us {
            parser.micros = micros.max(1);
        }
        // The component's position-preserving script view has no extension.
        // Use the same TypeScript masking as the content-only Go scope scan.
        let masked = if flow {
            Some(super::flow::mask(src))
        } else {
            (matches!(file.language.as_str(), "Vue" | "Svelte" | "Astro")
                || (file.language == "TypeScript" && !Self::is_jsx(file)))
            .then(|| super::mask::typescript(src, false))
        };
        let mut text = masked.map_or(std::borrow::Cow::Borrowed(&src[..]), Into::into);
        if file.language != "TypeScript" {
            return parser.parse(&text);
        }
        super::dialect::parse(
            &mut parser,
            (super::Language::TypeScript, &file.path),
            src,
            &mut text,
        )
    }

    fn scope_tree(
        file: &File,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<crate::model::Diagnostic>,
    ) -> Option<super::Tree> {
        let Some(tree) = Self::parse_tree(file, budget.map(|(micros, _)| *micros)) else {
            let duration = budget.map_or("5s", |(_, label)| label.as_str());
            let mut d = super::diagnostic(
                &file.path,
                "E_PARSE_TIMEOUT",
                format!("context deadline exceeded: tree-sitter scope parse exceeded {duration}"),
            );
            d.effect_on_semantic_completeness = "relation-phase scope parse failed; namespace-qualified call classification and function value references skipped for this script".into();
            failures.push(d);
            return None;
        };
        Some(tree)
    }

    pub(crate) fn validate_component(
        file: &File,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<crate::model::Diagnostic>,
        facts: &mut super::call_sites::Validation,
    ) -> bool {
        if let Some(tree) = Self::scope_tree(file, budget, failures) {
            validate_calls(unsafe { ts_tree_root_node(tree.0) }, &file.content, facts);
            true
        } else {
            facts.excluded.push(0..file.content.len());
            false
        }
    }

    /// A successful walk may have no scope data to retain. Only a parse
    /// failure, already reported in `failures`, rules out further value lookup.
    pub(crate) fn new_with_validation(
        file: &File,
        request: ScopeRequest<'_>,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<crate::model::Diagnostic>,
        stores: Option<&mut stores::Stores>,
        specs: Option<&mut specs::Specs>,
        script: Option<ComponentScript<'_>>,
        validation: Option<&mut super::call_sites::Validation>,
    ) -> Result<Option<Self>, ()> {
        if super::default_budget(budget)
            && script.is_none()
            && validation.is_none()
            && stores.is_none()
            && specs.as_ref().is_none_or(|s| !s.has_imports)
            && request.collisions.is_empty()
        {
            let cached = projection(file).and_then(|p| {
                p.standalone
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
            });
            if let Some(facts) = cached.filter(|f| {
                f.aliases == request.aliases
                    && f.captures == request.captures
                    && f.test == specs.is_some()
                    && f.instances == request.instances
                    && f.instances == request.receivers
            }) {
                if let (Some(out), Some(tests)) = (specs, facts.specs) {
                    *out = *tests;
                }
                return Ok(facts.scan.map(|scan| *scan));
            }
        }
        let Some(tree) = Self::scope_tree(file, budget, failures) else {
            if let Some(facts) = validation {
                facts.excluded.push(0..file.content.len());
            }
            return Err(());
        };
        Ok(Self::from_root(
            file,
            unsafe { ts_tree_root_node(tree.0) },
            request,
            stores,
            specs,
            script,
            validation,
        ))
    }

    fn from_root(
        file: &File,
        root: Node,
        request: ScopeRequest<'_>,
        mut stores: Option<&mut stores::Stores>,
        mut specs: Option<&mut specs::Specs>,
        script: Option<ComponentScript<'_>>,
        validation: Option<&mut super::call_sites::Validation>,
    ) -> Option<Self> {
        let src = &file.content;
        let (mut vue, svelte) = match script {
            Some(ComponentScript::Vue(vue)) => (Some(vue), None),
            other => (None, other),
        };
        let jsx = Self::is_jsx(file) || !file.template_tags.is_empty() || svelte.is_some();
        if let Some(facts) = validation {
            validate_calls(root, src, facts);
        }
        let mut setup = None;
        if let Some(script) = vue.as_deref_mut() {
            (script.components, setup) = script_options(root, src, file.vue_setup.as_ref());
            if let Some(f) = setup.filter(|_| file.vue_setup.is_none()) {
                // Use the same return-object and shadow rules as local handlers.
                // Import names are slices of src, so their offsets identify the
                // original bindings even when several keys expose one import.
                let mut imports = HashMap::new();
                for stmt in root
                    .children()
                    .into_iter()
                    .filter(|n| n.ty() == b"import_statement")
                {
                    jsx_imports(src, stmt, &mut imports);
                }
                let mut locals = HashMap::new();
                let mut by_decl = HashMap::new();
                for &name in imports.keys().filter(|name| !name.is_empty()) {
                    let at = name.as_ptr() as usize - src.as_ptr() as usize;
                    locals.insert(name.to_owned(), at);
                    by_decl.insert(at, name);
                }
                if !locals.is_empty() {
                    for (key, at) in super::vue::setup_members(f, src, locals) {
                        if let Some(&name) = by_decl.get(&at) {
                            script.setup_imports.insert(key, name.to_owned());
                        }
                    }
                }
            }
            if let Some(range) = &file.vue_setup {
                // The setup compiler exposes both scripts' direct runtime declarations.
                for stmt in root.children() {
                    let in_setup = range.contains(&stmt.start());
                    match stmt.ty() {
                        b"lexical_declaration" | b"variable_declaration" => {
                            for decl in stmt.children() {
                                script.setup_bindings.extend(
                                    binding_names(src, decl.field(b"name"))
                                        .into_iter()
                                        .map(|name| (name.to_owned(), in_setup)),
                                );
                            }
                        }
                        b"class_declaration"
                        | b"abstract_class_declaration"
                        | b"enum_declaration" => {
                            if let Some(name) = stmt.field(b"name") {
                                script
                                    .setup_bindings
                                    .push((text(src, name).to_owned(), in_setup));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let ref_scope = vue.as_ref().map(|_| {
            setup
                .and_then(|f| f.field(b"body"))
                .map(Span::new)
                .unwrap_or(Span(-1, src.len()))
        });
        let LexicalScopes {
            requires,
            initializers,
            annotations,
            dynamic_this,
            mut property_types,
            namespaces,
            mut hidden,
            declarations,
            template_refs,
            calls,
            bare,
            writes,
            mut imports,
            methods,
            signatures,
            mut renders,
            ..
        } = LexicalScopes::collect::<false>(
            root,
            src,
            file.import_sites
                .as_deref()
                .filter(|_| file.language == "TypeScript"),
            stores.as_deref_mut(),
            ref_scope,
            specs.as_deref_mut(),
            jsx,
            matches!(file.language.as_str(), "JavaScript" | "TypeScript")
                && request.collisions.contains("useCallback"),
            request,
        );
        // The instance owns the template. Only inherit unambiguous runtime
        // imports from the module, behind instance declarations and imports.
        match svelte {
            Some(ComponentScript::SvelteModule(outer)) => {
                for (&local, values) in &imports {
                    if let &[(source, member)] = values.as_slice() {
                        outer.push((local.to_owned(), source.to_owned(), member.to_owned()));
                    }
                }
            }
            Some(ComponentScript::SvelteInstance(outer, declarations)) => {
                // Instance lexical scopes start at -1 (file) or a byte
                // offset. A module declaration is outside all of them.
                for symbol in declarations {
                    let local = symbol.name.as_str();
                    if !imports.contains_key(local) {
                        hidden.push((local, Span(-2, src.len()), Some(symbol.source_start_byte)));
                    }
                }
                for (local, source, member) in outer {
                    imports
                        .entry(local.as_str())
                        .or_insert_with(|| vec![(source.as_str(), member.as_str())]);
                }
            }
            _ => {}
        }
        renders.extend(
            file.template_tags
                .iter()
                .map(|(pos, line, tag)| (*pos, *line, tag.split('.').collect())),
        );
        property_types.bind(file);
        let mut result = Self {
            requires,
            property_types,
            ..Default::default()
        };
        let ScopeRequest {
            captures,
            aliases,
            receivers,
            instances,
            collisions,
        } = request;
        if aliases || captures || !result.requires.is_empty() {
            result.dynamic_this = dynamic_this;
            let names = hidden
                .iter()
                .filter_map(|&(name, _, pos)| {
                    if annotations.contains_key(&pos?) {
                        return Some(name);
                    }
                    let ty = initializers.get(&pos?)?.1;
                    (ty == "this" || result.requires.contains_key(name)).then_some(name)
                })
                .collect::<HashSet<_>>();
            // Include untyped locals and parameters: they hide an alias even
            // though they cannot supply a replacement receiver type.
            for (name, scope, pos) in hidden.iter().copied().chain(
                declarations
                    .iter()
                    .map(|&(name, _, scope, start)| (name, scope, Some(start))),
            ) {
                if scope.0 < 0 || !names.contains(name) {
                    continue;
                }
                let annotation = pos.and_then(|p| annotations.get(&p));
                let (initialized, ty, this_owner) = annotation
                    .map(|&(end, ty)| (end, ty, None))
                    .or_else(|| pos.and_then(|p| initializers.get(&p).copied()))
                    .unwrap_or_default();
                result
                    .aliases
                    .entry(name.to_owned())
                    .or_default()
                    .push(AliasBinding {
                        captured: annotation.is_some(),
                        this_owner,
                        scope: scope.0 as usize..scope.1,
                        initialized,
                        ty: ty.to_owned(),
                    });
            }
            for entries in result.aliases.values_mut() {
                entries.sort_by_key(|entry| entry.scope.start);
            }
        }
        if receivers {
            // A module-level require itself binds the import. Only inner
            // declarations hide it. Record writes after collecting shadows.
            let locals = hidden.iter().map(|&(name, scope, _)| (name, scope)).chain(
                declarations
                    .iter()
                    .map(|&(name, _, scope, _)| (name, scope)),
            );
            for (name, scope) in locals {
                if scope.0 >= 0 && (instances || collisions.contains(name)) {
                    result
                        .shadows
                        .entry(name.to_owned())
                        .or_default()
                        .push(scope);
                }
            }
            for (name, span, _) in writes {
                if (instances || collisions.contains(name))
                    && !result.shadows_receiver(name, span.0 as usize)
                {
                    result
                        .shadows
                        .entry(name.to_owned())
                        .or_default()
                        .push(Span(span.0, src.len()));
                }
            }
            if instances {
                result.exports =
                    Self::instances(root, src, |name, at| result.shadows_receiver(name, at));
                result
                    .shadows
                    .retain(|name, _| collisions.contains(name.as_str()));
                result.shadows.shrink_to_fit();
            }
        }
        if bare.is_empty()
            && (!receivers || collisions.is_empty())
            && result.aliases.is_empty()
            && result.dynamic_this.is_empty()
            && result.property_types.is_empty()
            && result.shadows.is_empty()
            && result.exports.instances.is_empty()
            && result.exports.commonjs_object.is_none()
            && namespaces.is_empty()
            && renders.is_empty()
            && stores.is_none()
            && specs.is_none()
            && vue.is_none()
        {
            return None;
        }
        let mut paths = HashSet::new();
        for ns in &namespaces {
            paths.insert(ns.path.as_str());
            for (i, _) in ns.path.match_indices('.') {
                paths.insert(&ns.path[..i]);
            }
        }
        // A declaration in the very same lexical scope as its namespace
        // merges into the namespace, so its name need not shadow the receiver.
        // A merged declaration still supplies the runtime value for bare calls and JSX.
        let mut merged = Vec::new();
        for (name, path, scope, decl) in declarations {
            if !namespaces.iter().any(|ns| {
                ns.declaration == scope
                    && (ns.path == path
                        || ns
                            .path
                            .strip_prefix(&path)
                            .is_some_and(|s| s.starts_with('.')))
            }) {
                hidden.push((name, scope, Some(decl)))
            } else if !renders.is_empty() || !bare.is_empty() {
                merged.push((name, scope, Some(decl)))
            }
        }
        if let Some(script) = vue {
            let out = &mut script.refs;
            let mut returned = HashMap::new();
            if let Some(f) = setup.filter(|_| !template_refs.is_empty() || stores.is_some()) {
                let mut module = HashMap::new();
                let mut by_decl = HashMap::new();
                for &(name, span, decl) in &hidden {
                    if let Some(decl) = decl {
                        by_decl.insert(decl, name);
                        if span.0 < 0 {
                            module.insert(name.to_owned(), decl);
                        }
                    }
                }
                // Destructured locals can hide a module ref at the return site.
                for (name, span, _) in &hidden {
                    if Some(*span) == ref_scope && span.0 >= 0 {
                        module.remove(*name);
                    }
                }
                for (key, decl) in super::vue::setup_members(f, src, module) {
                    if let (Some(&local), Some(span)) = (by_decl.get(&decl), ref_scope) {
                        script
                            .setup_values
                            .insert(key.clone(), (local.to_owned(), span.1.saturating_sub(1)));
                    }
                    // Multiple returned keys for the same ref are ambiguous.
                    returned
                        .entry(decl)
                        .and_modify(String::clear)
                        .or_insert(key);
                }
            }
            for (pos, parts, args) in &calls {
                let [root, "value", member] = parts.as_slice() else {
                    continue;
                };
                // Both script scope and the body of setup() may own the ref.
                // Resolve the innermost receiver binding at this call site.
                let nearest = hidden
                    .iter()
                    .filter(|(name, span, _)| name == root && span.contains(*pos))
                    .max_by_key(|(_, span, _)| span.0);
                let Some(binding) = nearest.filter(|_| *args) else {
                    continue;
                };
                let Some(&(decl, literal)) = template_refs.get(&(binding.0, binding.1)) else {
                    continue;
                };
                // A literal key in setup() works without a return. Ordinary
                // refs need the public name returned by the owning setup().
                let (_, span, _) = binding;
                let key = if let Some(range) = file.vue_setup.as_ref().filter(|_| span.0 < 0) {
                    if range.contains(&decl) && !range.contains(pos) {
                        continue;
                    }
                    if literal.is_empty() {
                        *root
                    } else {
                        literal
                    }
                } else if !literal.is_empty() {
                    if span.0 < 0 {
                        continue;
                    }
                    literal
                } else {
                    let Some(name) = returned.get(&decl).filter(|n| !n.is_empty()) else {
                        continue;
                    };
                    name.as_str()
                };
                out.push(RefCall {
                    pos: *pos,
                    key: key.into(),
                    member: (*member).into(),
                });
            }
            if namespaces.is_empty()
                && stores.is_none()
                && specs.is_none()
                && bare.is_empty()
                && renders.is_empty()
            {
                return None;
            }
        }
        if let Some(stores) = stores {
            stores.scopes(&hidden)
        }
        if let Some(specs) = specs {
            specs.scopes(&hidden)
        }
        let enclosing = |pos: usize| {
            namespaces
                .iter()
                .filter(|ns| ns.body.contains(pos))
                .max_by_key(|ns| ns.body.0)
                .map(|ns| ns.path.as_str())
        };
        let namespace_path = |pos: usize, receiver: &[&str]| {
            let raw = receiver.join(".");
            let mut prefix = enclosing(pos).unwrap_or_default();
            let path = loop {
                let path = qualify(prefix, &raw);
                if paths.contains(path.as_str()) {
                    break Some(path);
                }
                if prefix.is_empty() {
                    break None;
                }
                prefix = prefix.rsplit_once('.').map_or("", |(parent, _)| parent);
            };
            let path = path?;
            let anchor = namespaces
                .iter()
                .filter(|s| {
                    !prefix.is_empty()
                        && s.body.contains(pos)
                        && (s.path == prefix
                            || s.path
                                .strip_prefix(prefix)
                                .is_some_and(|tail| tail.starts_with('.')))
                })
                .map(|s| s.body.0)
                .min()
                .unwrap_or(-1);
            if hidden.iter().any(|(name, span, _)| {
                *name == receiver[0] && span.contains(pos) && span.0 >= anchor
            }) {
                return None;
            }
            Some(path)
        };
        for (pos, line, parts) in renders {
            let root = parts[0];
            let matches = hidden.iter().chain(&merged).filter(|(name, scope, decl)| {
                *name == root
                    && scope.contains(pos)
                    && !decl.is_some_and(|start| signatures.contains(&start))
            });
            let namespace = parts.split_last().and_then(|(name, receiver)| {
                if receiver.is_empty() {
                    return None;
                }
                let path = namespace_path(pos, receiver)?;
                let mut exports = namespaces
                    .iter()
                    .filter(|ns| ns.path == path)
                    .flat_map(|ns| &ns.jsx_exports)
                    .filter(|(local, _)| local == name);
                let (_, start) = exports.next()?;
                Some(exports.next().is_none().then_some(*start))
            });
            let target = if let Some(start) = namespace {
                let Some(start) = start else { continue };
                Component::Local {
                    start,
                    method: false,
                }
            } else if let Some((_, scope, decl)) =
                matches.clone().max_by_key(|(_, scope, _)| scope.0)
            {
                let Some(decl) = decl else { continue };
                if parts.len() > 2 || matches.filter(|(_, s, _)| s.0 == scope.0).count() != 1 {
                    continue;
                }
                let offset = if parts.len() == 2 {
                    let Some(Some(pos)) = methods.get(&(*decl, parts[1].to_owned())) else {
                        continue;
                    };
                    *pos
                } else {
                    *decl
                };
                Component::Local {
                    start: offset,
                    method: parts.len() == 2,
                }
            } else {
                let Some(&[(module, member)]) = imports.get(root).map(Vec::as_slice) else {
                    continue;
                };
                let (name, imported_member) = match (member, parts.as_slice()) {
                    ("*", [_, member, field]) => (*member, Some((*field).to_owned())),
                    ("*", [_, member]) => (*member, None),
                    ("*", _) => continue,
                    (name, [_, field]) => (name, Some((*field).to_owned())),
                    (name, [_]) => (name, None),
                    _ => continue,
                };
                Component::Import {
                    module: module.to_owned(),
                    member: name.to_owned(),
                    imported_member,
                }
            };
            result.renders.push(Render {
                tag: parts.join("."),
                pos,
                line,
                target,
            });
        }
        if namespaces.is_empty() && bare.is_empty() {
            return Some(result);
        }

        for (name, pos) in bare {
            // An owner can contain calls on both sides of a block boundary.
            let binding = hidden
                .iter()
                .chain(&merged)
                .filter(|(local, span, _)| *local == name && span.contains(pos))
                .max_by_key(|(_, span, _)| span.0);
            // Only the innermost extracted callable owns this local call.
            // Without a named child, an anonymous callback still belongs
            // to its nearest graph owner.
            let owner = if matches!(file.language.as_str(), "JavaScript" | "TypeScript")
                && binding.is_some_and(|(_, span, decl)| span.0 >= 0 && decl.is_some())
                // A destructuring import can also have a declaration offset.
                // Its constructor is resolved by the module pass, not here.
                && file.symbols.iter().any(|s| s.kind == "function" && s.name == name)
            {
                file.symbols
                    .iter()
                    .filter(|s| {
                        matches!(s.kind.as_str(), "function" | "method")
                            && (s.source_start_byte..s.source_end_byte).contains(&pos)
                    })
                    .min_by_key(|s| s.source_end_byte - s.source_start_byte)
            } else {
                None
            };
            let mut add = |id: &str, start: usize, method_end: Option<usize>| {
                let usage = result
                    .bare
                    .entry(id.to_owned())
                    .or_default()
                    .entry(name.to_owned())
                    .or_default();
                // An assigned named function has both a method symbol and
                // a function-expression symbol ending at the same brace.
                // Neither is an enclosing caller. Conversely, a recovered
                // method span can overlap the caller from either side.
                if owner.is_some_and(|at| {
                    at.source_start_byte != start
                        && !method_end.is_some_and(|end| {
                            // The assignment range may include a trailing semicolon.
                            src.get(start..at.source_start_byte)
                                .is_some_and(|prefix| prefix.trim_ascii_end().ends_with(b"="))
                                && src.get(at.source_end_byte..end).is_some_and(|tail| {
                                    tail.iter().all(|b| b.is_ascii_whitespace() || *b == b';')
                                })
                        })
                }) {
                    // Keep nested-only calls distinct from parameter shadows.
                    usage.nested_call = true;
                    return;
                }
                let target = match binding {
                    Some((_, _, None)) => return,
                    Some((_, _, decl)) => *decl,
                    None => None,
                };
                usage.sites.insert(pos - start, target);
                usage.add(target);
            };
            let mut top = true;
            for s in &file.symbols {
                if file.language == "Vue"
                    && matches!(s.kind.as_str(), "component" | "document" | "element")
                {
                    continue;
                }
                if (s.source_start_byte..s.source_end_byte).contains(&pos) {
                    add(
                        &s.id,
                        s.source_start_byte,
                        (s.kind == "method").then_some(s.source_end_byte),
                    );
                    top = false;
                }
            }
            if top {
                add(&file.id, 0, None)
            }
        }
        for symbol in &file.symbols {
            if let Some(scope) = enclosing(symbol.source_start_byte) {
                result.namespace.insert(symbol.id.clone(), scope.to_owned());
            }
        }
        let measured = file.call_exclusions.validation().is_some();
        for (pos, parts, _) in calls {
            let Some((terminal, receiver)) = parts.split_last() else {
                continue;
            };
            let Some(path) = namespace_path(pos, receiver) else {
                continue;
            };
            let full = qualify(&path, terminal);
            let mut record = |id: &str| {
                if measured {
                    // member() returns source slices of the property identifiers.
                    let start = terminal.as_ptr() as usize - src.as_ptr() as usize;
                    result
                        .call_sites
                        .get_or_insert_with(Default::default)
                        .entry(id.to_owned())
                        .or_default()
                        .entry(full.clone())
                        .or_default()
                        .push(start);
                }
            };
            let mut top = true;
            for symbol in &file.symbols {
                if (symbol.source_start_byte..symbol.source_end_byte).contains(&pos) {
                    record(&symbol.id);
                    result
                        .calls
                        .entry(symbol.id.clone())
                        .or_default()
                        .insert(full.clone());
                    top = false;
                }
            }
            if top {
                record(&file.id);
                result
                    .calls
                    .entry(file.id.clone())
                    .or_default()
                    .insert(full);
            }
        }
        Some(result)
    }
}

#[test]
fn declaration_projection_checks_test_imports_before_reusing_js_scopes() {
    let mut file = File {
        path: "tests/sample.test.ts".into(),
        language: "TypeScript".into(),
        content: b"test('example', () => { compute(); });".to_vec(),
        ..Default::default()
    };
    let Some(tree) = Scan::parse_tree(&file, None) else {
        panic!("missing script tree")
    };
    project(&mut file, &tree);
    let has_projection =
        || projection(&file).is_some_and(|p| p.standalone.lock().is_ok_and(|s| s.is_some()));
    let mut failures = Vec::new();
    let mut run = |tests: &mut specs::Specs| {
        Scan::new_with_validation(
            &file,
            ScopeRequest::bare(&HashSet::new()),
            Some(&(super::TIMEOUT_MICROS, "5s".into())),
            &mut failures,
            None,
            Some(tests),
            None,
            None,
        )
        .is_ok()
    };
    assert!(run(&mut specs::Specs::new(
        [("test", "test", "./local")].into_iter()
    )));
    assert!(has_projection());
    let mut projected = specs::Specs::new(std::iter::empty());
    assert!(run(&mut projected));
    assert!(!has_projection());
    let mut fallback = specs::Specs::new(std::iter::empty());
    assert!(run(&mut fallback));
    let subjects = |tests: &specs::Specs| tests.subjects().map(|s| s.detail).collect::<Vec<_>>();
    assert_eq!(subjects(&projected), subjects(&fallback));
    assert!(failures.is_empty());
}

#[test]
fn projected_value_sites_keep_script_offsets_and_omit_overloads() {
    let mut file = File {
        path: "menu.tsx".into(),
        language: "TypeScript".into(),
        content: br#"class Menu {
            open(x: string): void;
            open(x: number): void;
            open(x: string | number) {}
            close() {}
            draw() { return <Item show={this.open} hide={this.close}/>; }
        }"#
        .to_vec(),
        ..Default::default()
    };
    let Some(tree) = Scan::parse_tree(&file, None) else {
        panic!("missing script tree")
    };
    project(&mut file, &tree);
    let Some(facts) = Scan::module_facts(&file, None, &mut Vec::new()) else {
        panic!("missing module facts")
    };
    let [site] = facts.value_sites.as_slice() else {
        panic!("expected only the unambiguous method")
    };
    let (name, at) = site.read(&file.content);
    assert_eq!(name, "close");
    assert_eq!(&file.content[at - 5..at], b"this.");
    let start = facts.member_values[&at];
    assert!(file.content[start..].starts_with(b"close()"));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exporter_summary_omits_nested_receivers_and_preserves_write_order() {
        let source = format!("function reset(Worker){{ Worker = Other; }}\nexport const before = new Worker();\nWorker = Other;\nexport const after = new Worker();\n{}", "function helper(){ let local = new Other(); }\n".repeat(500));
        let file = File {
            path: "demo.js".into(),
            language: "JavaScript".into(),
            content: source.into_bytes(),
            ..Default::default()
        };
        let mut summary = Scan::export_summary(&file, None, &mut vec![]).unwrap();
        summary.instances.sort();
        assert_eq!(
            summary.instances,
            [
                ("after".to_owned(), String::new()),
                ("before".to_owned(), "Worker".to_owned()),
            ]
        );
        assert!(summary.commonjs_object.is_none());
    }

    #[test]
    fn class_field_and_static_block_this_owners() {
        let source = "class Job { static { const that = this; that.hit(); } }";
        for (language, path) in [("JavaScript", "job.js"), ("TypeScript", "job.ts")] {
            let file = File {
                path: path.into(),
                language: language.into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            };
            let scan = Scan::new_with_validation(
                &file,
                ScopeRequest {
                    aliases: true,
                    ..ScopeRequest::bare(&HashSet::new())
                },
                None,
                &mut vec![],
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .unwrap();
            assert_eq!(scan.aliases["that"][0].this_owner, source.find("static"));
            assert!(scan.dynamic_this.is_empty());
        }
    }

    #[test]
    fn non_full_scans_skip_instances_and_receiver_shadows() {
        let file = File {
            path: "api.js".into(),
            id: "api".into(),
            language: "JavaScript".into(),
            content: b"export const client = new Worker(); function f(){ let Worker; Worker(); }"
                .to_vec(),
            ..Default::default()
        };
        assert!(Scan::needs_instances(&file));
        let collisions = HashSet::from(["Worker"]);
        let run = |request| {
            Scan::new_with_validation(
                &file,
                request,
                None,
                &mut Vec::new(),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .unwrap()
        };
        let fast = run(ScopeRequest::bare(&collisions));
        assert!(fast.exports.instances.is_empty() && fast.shadows.is_empty());
        let full = run(ScopeRequest {
            collisions: &collisions,
            aliases: false,
            receivers: true,
            instances: true,
            captures: false,
        });
        assert_eq!(
            full.exports.instances,
            [("client".to_owned(), "Worker".to_owned())]
        );
        assert!(full.shadows.contains_key("Worker"));
    }

    #[test]
    fn only_destructured_dynamic_imports_keep_declaration_offsets() {
        for (language, ext) in [("JavaScript", "mjs"), ("TypeScript", "mts")] {
            let file = File {
                path: format!("main.{ext}"),
                language: language.into(),
                id: "file".into(),
                content: br#"const { data } = await useFetch();
                    const { action } = await import('./impl');
                    data(); action();"#
                    .to_vec(),
                ..Default::default()
            };
            let scan = Scan::new_with_validation(
                &file,
                ScopeRequest::bare(&HashSet::from(["data", "action"])),
                None,
                &mut Vec::new(),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .unwrap();
            assert!(scan.bare["file"]["data"].locals.is_empty());
            assert_eq!(scan.bare["file"]["action"].locals.len(), 1);
        }
    }

    #[test]
    fn module_extensions_use_typescript_for_the_relation_depth_check() {
        let content = format!(
            "type Deep = number{};",
            "[]".repeat(super::super::LIMIT as usize)
        );
        for ext in ["ts", "mts", "cts"] {
            let file = File {
                path: format!("deep.{ext}"),
                language: "TypeScript".into(),
                content: content.as_bytes().to_vec(),
                ..Default::default()
            };
            assert_eq!(scope_truncated(&file), Some(true), "{ext}");
        }
    }

    #[test]
    fn arkts_scope_mask_and_truncation_match_typescript() {
        let deep = format!("a{}", ".member".repeat(super::super::LIMIT as usize + 4));
        // The TS recovery mask blanks the multiline generic until the
        // empty line. Without it the chain exceeds the scope depth limit.
        let masked = format!(
            "const n = 1\n<\n{deep}\n\nnamespace Api {{ export function hit() {{}} }}\nApi.hit();"
        );
        let js = File {
            path: "app.js".into(),
            language: "JavaScript".into(),
            content: masked.as_bytes().to_vec(),
            ..Default::default()
        };
        assert_eq!(scope_truncated(&js), Some(true));
        for path in ["app.ts", "app.ets", "app.ETS"] {
            let mut file = File {
                path: path.into(),
                language: "TypeScript".into(),
                id: "file".into(),
                content: masked.as_bytes().to_vec(),
                ..Default::default()
            };
            let tree = Scan::parse_tree(&file, None).unwrap();
            let root = unsafe { ts_tree_root_node(tree.0) };
            assert_eq!(root.children()[0].end(), "const n = 1".len(), "{path}");
            assert_eq!(scope_truncated(&file), Some(false), "{path}");
            let scan = Scan::new_with_validation(
                &file,
                ScopeRequest::bare(&HashSet::new()),
                None,
                &mut vec![],
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .unwrap();
            assert!(scan.calls["file"].contains("Api.hit"), "{path}");
            file.content = deep.as_bytes().to_vec();
            assert_eq!(scope_truncated(&file), Some(true), "{path}");
        }
    }

    #[test]
    fn lexical_receivers_beat_outer_bindings_and_respect_parameters() {
        let file = File {
            path: "src/example.ts".into(),
            language: "TypeScript".into(),
            id: "file".into(),
            content: br#"
              const Tools = {};
              namespace App {
                export namespace Tools { export function run() {} }
                Tools.run();
                export function f(Tools: any) { Tools.hidden(); }
                export function g() { const {Tools} = value; Tools.alsoHidden(); }
              }
              declare module "outside" { }
              outside.helper();
            "#
            .to_vec(),
            ..Default::default()
        };
        let scan = Scan::new_with_validation(
            &file,
            ScopeRequest::bare(&HashSet::new()),
            None,
            &mut Vec::new(),
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            scan.calls["file"],
            BTreeSet::from(["App.Tools.run".to_owned()])
        );
    }
}
