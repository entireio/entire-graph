//! Lexical visibility of bare calls through Python imports. Bindings are
//! position-sensitive, but a function's local declarations shadow outer
//! bindings throughout the function, even before the first assignment.
use super::{tree_sitter_python, ts_node_start_point, ts_tree_root_node, Node, Parser, Symbol};
use std::collections::{HashMap, HashSet};

pub(crate) struct AttributeCall {
    pub(crate) typ: String,
    pub(crate) module: String,
    pub(crate) field: String,
    pub(crate) method: String,
    pub(crate) same_method: bool,
}

pub(crate) enum Annotation {
    Imported { member: String, module: String },
    Local(usize),
    Blocked,
}

pub(crate) struct NestedDefinition {
    pub(crate) name: std::ops::Range<usize>,
    pub(crate) body: std::ops::Range<usize>,
}

// Resolve local declarations here, while lexical frames are available.
// The workspace module index resolves imports after the walk.
pub(crate) enum FunctionValue {
    Local(String),
    Imported { module: String, member: String },
}

pub(crate) struct ValueSite {
    pub owner: String,
    pub name: String,
    pub at: usize,
    pub target: FunctionValue,
}

// One entry per owner and written spelling, with the index into Scopes::calls
// (None for normal name resolution) and absolute identifier byte position.
// Retain these only for a measured export. Class body scans use synthetic
// source and cannot recover a position from the text passed to the scanner.
type DirectSites = HashMap<String, HashMap<String, Vec<(Option<usize>, usize)>>>;

#[derive(Default)]
struct CallSites {
    direct: DirectSites,
    // Aligned with the resolved AttributeCall entries for each owner.
    attributes: HashMap<String, Vec<usize>>,
}

#[derive(Default)]
pub(crate) struct Scopes {
    pub(crate) malformed: bool,
    pub(crate) values: Vec<ValueSite>,
    pub(crate) stars: Vec<(usize, String)>,
    pub(crate) all: Option<Vec<String>>,
    // Owner and absolute opening parenthesis identify a selector even
    // when the same name is rebound between two calls in one function.
    imported_receivers: HashMap<String, HashMap<usize, usize>>,
    receiver_imports: Vec<(String, String)>,
    pub(crate) singletons: Vec<(String, String, String)>,
    selectors: HashSet<(String, String, String)>,
    pub(crate) rebound_modules: HashMap<String, HashMap<String, HashSet<String>>>,
    pub(crate) nested_bodies: HashMap<String, NestedDefinition>,
    // The argument opener identifies an exact call even when a local
    // class and its enclosing function share a symbol and receiver name.
    pub(crate) captures: HashMap<usize, String>,
    pub(crate) class_bodies: HashMap<String, String>,
    pub(crate) attribute_calls: HashMap<String, Vec<AttributeCall>>,
    pub(crate) interpolated_calls: Vec<std::ops::Range<usize>>,
    calls: HashMap<String, HashMap<String, Vec<(String, String)>>>,
    generic: HashMap<String, HashMap<String, bool>>,
    sites: Option<Box<CallSites>>,
}

/// A Python module's `from module import ...` statements and its literal
/// `__all__`, found in the syntax tree so that any statement boundary
/// counts.
#[derive(Default)]
pub(crate) struct ModuleImports {
    /// Module text and either None for `*` or (original, local) pairs.
    pub(crate) imports: Vec<(String, Option<Vec<(String, String)>>, usize)>,
    /// The names a module-level `__all__` lists, when every assignment to
    /// it is a literal list or tuple of strings.
    pub(crate) all: Option<Vec<String>>,
}

/// None means the parse failed or exceeded `timeout_us`.
pub(crate) fn from_imports(source: &str, timeout_us: Option<u64>) -> Option<ModuleImports> {
    let mut parser = Parser::new(unsafe { tree_sitter_python() });
    // Tree-sitter interprets zero as unlimited, even for an expired budget.
    if let Some(micros) = timeout_us {
        parser.micros = micros.max(1);
    }
    let tree = parser.parse(source.as_bytes())?;
    let tree = super::reparse::recover(
        &mut parser,
        tree,
        source.as_bytes(),
        super::Language::Python,
    );
    Some(module_imports(
        unsafe { ts_tree_root_node(tree.0) },
        source.as_bytes(),
    ))
}

// Share the syntax walk with the module export index, which already has a tree.
fn module_imports(root: Node, src: &[u8]) -> ModuleImports {
    let text = |n: Node| std::str::from_utf8(n.text(src)).unwrap_or("").to_owned();
    let mut out = ModuleImports {
        imports: Vec::new(),
        all: literal_all(root, src),
    };
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        // An import inside a function or class body binds a local or class
        // attribute, not a module attribute a star import can re-export.
        if matches!(
            node.ty(),
            b"function_definition" | b"class_definition" | b"lambda"
        ) {
            continue;
        }
        if node.ty() != b"import_from_statement" {
            stack.extend(node.children());
            continue;
        }
        let Some(module) = node.field(b"module_name") else {
            continue;
        };
        let mut names = Vec::new();
        let mut star = false;
        for item in node.children() {
            if item.start() == module.start() {
                continue;
            }
            match item.ty() {
                b"wildcard_import" => star = true,
                b"dotted_name" => names.push((text(item), text(item))),
                b"aliased_import" => {
                    if let (Some(name), Some(alias)) = (item.field(b"name"), item.field(b"alias")) {
                        names.push((text(name), text(alias)));
                    }
                }
                _ => {}
            }
        }
        out.imports
            .push((text(module), (!star).then_some(names), node.start()));
    }
    out.imports.sort();
    out
}

pub(super) fn literal_all(root: Node, src: &[u8]) -> Option<Vec<String>> {
    let text = |n: Node| std::str::from_utf8(n.text(src)).unwrap_or("").to_owned();
    // __all__ is read at module level only. Any form other than a literal
    // list or tuple of plain strings leaves it unknown.
    let mut all: Option<Vec<String>> = None;
    let mut known = true;
    for statement in root.children() {
        let Some(assign) = statement
            .children()
            .into_iter()
            .find(|c| matches!(c.ty(), b"assignment" | b"augmented_assignment"))
        else {
            continue;
        };
        if assign.field(b"left").map(|l| l.text(src)) != Some(b"__all__") {
            continue;
        }
        let items = assign
            .field(b"right")
            .filter(|r| matches!(r.ty(), b"list" | b"tuple"))
            .map(|r| r.children());
        let names: Option<Vec<String>> = items.and_then(|items| {
            items
                .into_iter()
                .filter(|item| item.ty() != b"comment")
                .map(|item| {
                    let parts = item.children();
                    (item.ty() == b"string"
                        && parts.iter().all(|p| {
                            matches!(p.ty(), b"string_start" | b"string_content" | b"string_end")
                        }))
                    .then(|| {
                        let prefix = parts
                            .first()
                            .map(|p| text(*p).trim_end_matches(['"', '\'']).to_ascii_lowercase())
                            .unwrap_or_default();
                        let body = parts
                            .iter()
                            .filter(|p| p.ty() == b"string_content")
                            .map(|p| text(*p))
                            .collect::<String>();
                        // A bytes or formatted literal is not a plain name.
                        if prefix.contains(['b', 'f', 't']) {
                            None
                        } else if prefix.contains('r') {
                            Some(body)
                        } else {
                            unescape(&body)
                        }
                    })
                    .flatten()
                })
                .collect()
        });
        match (names, assign.ty() == b"augmented_assignment") {
            (Some(names), false) => all = Some(names),
            (Some(names), true) => all.get_or_insert_with(Vec::new).extend(names),
            (None, _) => known = false,
        }
    }
    // Any other module-level use, such as __all__.append(...), __all__ +=
    // a non-literal or del __all__[0], leaves the list unknown.
    for statement in root.children() {
        let literal = statement.children().into_iter().any(|c| {
            matches!(c.ty(), b"assignment" | b"augmented_assignment")
                && c.field(b"left").map(|l| l.text(src)) == Some(b"__all__")
        });
        if literal
            || matches!(
                statement.ty(),
                b"function_definition" | b"class_definition" | b"decorated_definition"
            )
        {
            continue;
        }
        let mut nodes = vec![statement];
        while let Some(node) = nodes.pop() {
            if node.ty() == b"identifier" && node.text(src) == b"__all__" {
                known = false;
                break;
            }
            nodes.extend(node.children());
        }
    }
    all.filter(|_| known)
}

/// Decode the escapes of a plain (not raw) Python string body. None for a
/// named escape such as \N{...}, which needs the Unicode name table, or for
/// an escape that yields no character.
fn unescape(body: &str) -> Option<String> {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(e) = chars.next() else {
            out.push('\\');
            break;
        };
        match e {
            '\n' => {}
            '\\' | '\'' | '"' => out.push(e),
            'a' => out.push('\u{7}'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'v' => out.push('\u{b}'),
            'x' => out.push(hex(&mut chars, 2)?),
            'u' => out.push(hex(&mut chars, 4)?),
            'U' => out.push(hex(&mut chars, 8)?),
            'N' => return None,
            '0'..='7' => {
                let mut value = e.to_digit(8)?;
                for _ in 0..2 {
                    match chars.peek().and_then(|d| d.to_digit(8)) {
                        Some(d) => {
                            value = value * 8 + d;
                            chars.next();
                        }
                        None => break,
                    }
                }
                out.push(char::from_u32(value)?);
            }
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    Some(out)
}

fn hex(chars: &mut std::iter::Peekable<std::str::Chars>, n: usize) -> Option<char> {
    let digits: String = chars.by_ref().take(n).collect();
    (digits.len() == n)
        .then(|| u32::from_str_radix(&digits, 16).ok())
        .flatten()
        .and_then(char::from_u32)
}

// Do not let tree-sitter nodes escape the lifetime of the parsed tree.
fn walk<'a, T: Default>(
    source: &'a str,
    symbols: &'a [Symbol],
    finish: impl FnOnce(Walker<'a>, bool, Node) -> T,
) -> T {
    let mut parser = Parser::new(unsafe { tree_sitter_python() });
    let Some(tree) = parser.parse(source.as_bytes()) else {
        return T::default();
    };
    let tree = super::reparse::recover(
        &mut parser,
        tree,
        source.as_bytes(),
        super::Language::Python,
    );
    let root = unsafe { ts_tree_root_node(tree.0) };
    // Preserve complete receiver sites in partial trees. Annotations
    // and module bindings require a clean scope walk.
    let mut walker = walker_for_tree(root, source, symbols);
    walker.collect(root, None);
    finish(walker, root.has_error(), root)
}

fn walker_for_tree<'a>(root: Node, source: &'a str, symbols: &'a [Symbol]) -> Walker<'a> {
    Walker {
        source,
        symbols,
        frames: vec![Frame::default()],
        rebound_modules: HashMap::new(),
        calls: Vec::new(),
        values: Vec::new(),
        binding_blocks: HashMap::new(),
        replaced: HashSet::new(),
        fixed: HashSet::new(),
        selectors: Vec::new(),
        conditional: root
            .children()
            .into_iter()
            .filter(|n| {
                matches!(
                    n.ty(),
                    b"try_statement" | b"if_statement" | b"match_statement"
                )
            })
            .map(|n| n.start()..n.end())
            .collect(),
        class_bodies: HashMap::new(),
        receivers: Vec::new(),
        nested_bodies: HashMap::new(),
    }
}

#[derive(Default)]
pub(super) struct ImportBindings {
    pub guards: HashSet<usize>,
    pub loaders: HashMap<usize, String>,
}

// Nodes never leave the lifetime of the input tree. Keep the assignment
// position as the key so two different scopes can use the same spelling.
#[derive(Default)]
struct ImportWalk<'a> {
    calls: Vec<(usize, Node)>,
    assignments: HashMap<usize, (usize, Node)>,
    overwritten: HashMap<&'a str, usize>,
    guards: HashSet<usize>,
}

pub(super) fn import_bindings(root: Node, src: &[u8]) -> ImportBindings {
    let Ok(source) = std::str::from_utf8(src) else {
        return ImportBindings::default();
    };
    let mut walker = walker_for_tree(root, source, &[]);
    let mut imports = ImportWalk::default();
    walker.collect(root, Some(&mut imports));
    // Resolve after collecting the entire scope. A parameter or a later
    // local assignment hides an outer loader or path throughout a function.
    let loaders = imports
        .calls
        .iter()
        .filter_map(|&(scope, call)| {
            let function = call.field(b"function")?;
            let binding = |n: Node| walker.loader_binding(scope, n);
            let loader = match function.ty() {
                b"identifier" => match binding(function) {
                    (Some((_, Binding::Import(("import_module", "importlib")))), _) => true,
                    (None, true) => walker.text(function) == "__import__",
                    _ => false,
                },
                b"attribute" => {
                    let object = function.field(b"object")?;
                    object.ty() == b"identifier"
                        && walker.text(function.field(b"attribute")?) == "import_module"
                        && matches!(binding(object).0, Some((_, Binding::Module("importlib"))))
                }
                _ => false,
            };
            if !loader {
                return None;
            }
            let arg = call
                .field(b"arguments")?
                .children()
                .into_iter()
                .find(|n| n.ty() != b"comment")?;
            let value = walker.import_value(scope, arg, &imports, &mut 64)?;
            (!value.is_empty()).then_some((call.start(), value))
        })
        .collect();
    ImportBindings {
        guards: imports.guards,
        loaders,
    }
}

// A local class is not a module. Follow each attribute in that class's
// own namespace, never by the leaf name in a sibling class or another file.
fn local_class_line(
    classes: &HashMap<usize, &Frame<'_>>,
    line: usize,
    spelling: &str,
) -> Option<usize> {
    spelling.split('.').skip(1).try_fold(line, |owner, member| {
        let (line, competing) = classes.get(&owner)?.last_class(member)?;
        (!competing || !classes.get(&line)?.conditional_class).then_some(line)
    })
}

// Keep the module separate from the attributes read through the imported
// name. An attribute may be a submodule or a class in the original module.
impl<'a> Binding<'a> {
    pub(crate) fn imported_type(self, spelling: &str) -> Option<(&'a str, String)> {
        let root = spelling.split('.').next()?;
        match self {
            Binding::Import((name, module)) => {
                Some((module, format!("{name}{}", &spelling[root.len()..])))
            }
            Binding::Module(module) => Some((module, spelling.split_once('.')?.1.to_owned())),
            _ => None,
        }
    }
}

// Class frames follow their parents, so adding only final bindings below
// an exported owner excludes function locals and rebound classes.
pub(crate) fn exported_classes(source: &str, symbols: &[Symbol]) -> HashMap<String, usize> {
    // A syntax error elsewhere in the module need not invalidate recovered
    // classes. Each segment still needs a matching declaration and owner.
    walk(source, symbols, |walker, _, _| class_exports(&walker))
}

// A tree-backed Walker cannot leave the parser worker. Keep just the
// answers used by later consumers, including unknown and shadowed names.
#[derive(serde::Serialize)]
enum Visible {
    Class(usize),
    Import(String, String),
    Module(String),
    Other,
}

impl Visible {
    fn own(binding: Binding<'_>) -> Self {
        match binding {
            Binding::Class(line) => Self::Class(line),
            Binding::Module(module) => Self::Module(module.into()),
            Binding::Import((member, module)) => Self::Import(member.into(), module.into()),
            Binding::Other | Binding::Instance(_) => Self::Other,
        }
    }
    fn borrowed(&self) -> Binding<'_> {
        match self {
            Self::Class(line) => Binding::Class(*line),
            Self::Import(member, module) => Binding::Import((member, module)),
            Self::Module(module) => Binding::Module(module),
            Self::Other => Binding::Other,
        }
    }
}

type Bases = HashMap<usize, HashMap<String, Option<Visible>>>;
type Annotated = Vec<(String, String, bool, Annotation)>;

pub(crate) struct Projection {
    calls: std::sync::Mutex<Option<Scopes>>,
    exports: Vec<(String, usize, Visible)>,
    bases: Bases,
    annotations: std::sync::Mutex<Option<Annotated>>,
}

impl std::fmt::Debug for Projection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PythonScopes")
    }
}

fn projection(file: &super::File) -> Option<&Projection> {
    file.facts.as_ref()?.python.as_deref()
}

/// A reader follows module bindings and class members, including the
/// inferred results of assignments in methods. Exclude access sites and
/// source positions. Map iteration order must not affect the digest.
pub(super) fn field_stamp(fields: &super::python_fields::Facts) -> Option<[u8; 32]> {
    use crate::incremental::record;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;

    let mut hash = Sha256::new();
    record(&mut hash, fields.module.iter().collect::<BTreeMap<_, _>>())?;
    record(&mut hash, &fields.stars)?;
    for class in &fields.classes {
        let members = class.members.iter().collect::<BTreeMap<_, _>>();
        record(
            &mut hash,
            (
                &class.name,
                &class.bases,
                &class.metaclass,
                members,
                &class.updates,
            ),
        )?;
    }
    Some(hash.finalize().into())
}

/// Inputs used by another Python module. Keep fallback-sensitive class
/// headers and inferred singleton exports on the full-source path.
pub(crate) fn export_stamp(file: &super::File) -> Option<[u8; 32]> {
    use crate::incremental::record;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;

    let crate::next::Projection::Python { imports, classes } = file.projection()? else {
        return None;
    };
    let projection = projection(file)?;
    let calls = projection.calls.lock().ok()?;
    let calls = calls.as_ref()?;
    if calls.malformed
        || !calls.singletons.is_empty()
        || file
            .symbols
            .iter()
            .any(|s| s.kind == "class" && s.signature.contains('('))
    {
        return None;
    }
    let mut hash = Sha256::new();
    record(
        &mut hash,
        file.facts.as_ref()?.python_field_stamp.as_deref()?,
    )?;
    let mut exports = projection.exports.iter().collect::<Vec<_>>();
    // Collection iterates the module frame's binding map. Each name
    // appears once, at its last assignment or declaration.
    exports.sort_unstable_by_key(|e| (&e.0, e.1));
    record(&mut hash, exports)?;
    record(&mut hash, classes.iter().collect::<BTreeMap<_, _>>())?;
    record(&mut hash, (&imports.imports, &imports.all))?;
    record(&mut hash, (&calls.stars, &calls.all))?;
    Some(hash.finalize().into())
}

pub(super) fn project(file: &mut super::File, tree: &super::Tree, sites: bool) {
    let Ok(source) = std::str::from_utf8(&file.content) else {
        return;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let imports = module_imports(root, source.as_bytes());
    let mut walker = walker_for_tree(root, source, &file.symbols);
    walker.collect(root, None);
    let classes = class_exports(&walker);
    let bases = project_bases(&walker);
    let annotations = if imports.imports.is_empty() && !source.contains("import") {
        Vec::new()
    } else {
        annotation_sites(&walker)
    };
    let mut exports = Vec::new();
    let calls = Scopes::finish(
        walker,
        false,
        root,
        sites,
        Some(&imports),
        |name, at, binding| {
            exports.push((name.to_owned(), at, Visible::own(binding)));
        },
    );
    file.facts.get_or_insert_with(Default::default).python = Some(Box::new(Projection {
        calls: Some(calls).into(),
        exports,
        bases,
        annotations: Some(annotations).into(),
    }));
    file.project(crate::next::Projection::Python {
        imports: imports.into(),
        classes,
    });
}

fn class_exports(walker: &Walker<'_>) -> HashMap<String, usize> {
    let mut paths = HashMap::new();
    let mut exports = HashMap::new();
    for (i, frame) in walker.frames.iter().enumerate() {
        let (Some((name, _)), Some(parent)) = (frame.class_name, frame.parent) else {
            continue;
        };
        let Some((line, competing)) = walker.frames[parent].last_class(name) else {
            continue;
        };
        if line != frame.class_line || (competing && frame.conditional_class) {
            continue;
        }
        let path = if parent == 0 {
            name.to_owned()
        } else if let Some(owner) = paths.get(&parent) {
            format!("{owner}.{name}")
        } else {
            continue;
        };
        paths.insert(i, path.clone());
        exports.insert(path, frame.class_line);
    }
    exports
}

// Base expressions are evaluated before entering the class body. Keep
// just the binding for each queried header during hierarchy construction.
fn project_bases(walker: &Walker<'_>) -> Bases {
    let classes: HashMap<_, _> = walker
        .frames
        .iter()
        .filter(|f| f.class_name.is_some())
        .map(|f| (f.class_line, f))
        .collect();
    let mut projections = Bases::new();
    for symbol in walker.symbols.iter().filter(|s| s.kind == "class") {
        let line = symbol.relation_start();
        let Some((_, header)) = symbol.signature.split_once('(') else {
            continue;
        };
        // The linker can only request names present in the class header.
        // Unusual recovered spellings not represented here use its fallback.
        for base in header.split(')').next().unwrap_or_default().split(',') {
            let spelling = base.split_whitespace().collect::<String>();
            if spelling.is_empty() || spelling.contains('=') {
                continue;
            }
            let value = resolve_base(walker, &classes, line, &spelling).map(Visible::own);
            projections.entry(line).or_default().insert(spelling, value);
        }
    }
    projections
}

fn resolve_base<'a>(
    walker: &Walker<'a>,
    classes: &HashMap<usize, &Frame<'a>>,
    line: usize,
    spelling: &str,
) -> Option<Binding<'a>> {
    let frame = classes.get(&line)?;
    let class = frame.class_name?;
    let root = spelling.split('.').next()?;
    let (binding, generic) = walker.binding(frame.parent?, root, class.1, false, Some(class));
    Some(match binding {
        None if generic => return None,
        Some(Binding::Class(line)) => {
            local_class_line(classes, line, spelling).map_or(Binding::Other, Binding::Class)
        }
        other => other.unwrap_or(Binding::Other),
    })
}

pub(crate) fn base_bindings<'a, 'b>(
    source: &'a str,
    file: &'a super::File,
    queries: impl Iterator<Item = (usize, &'b str)> + Clone,
) -> Vec<Option<Binding<'a>>> {
    if let Some(projection) = projection(file) {
        if let Some(answers) = queries
            .clone()
            .map(|(line, spelling)| {
                Some(
                    projection
                        .bases
                        .get(&line)?
                        .get(spelling)?
                        .as_ref()
                        .map(Visible::borrowed),
                )
            })
            .collect::<Option<Vec<_>>>()
        {
            return answers;
        }
    }
    walk(source, &file.symbols, |walker, malformed, _| {
        if malformed {
            return Vec::new();
        }
        let classes: HashMap<_, _> = walker
            .frames
            .iter()
            .filter(|f| f.class_name.is_some())
            .map(|f| (f.class_line, f))
            .collect();
        queries
            .map(|(line, spelling)| resolve_base(&walker, &classes, line, spelling))
            .collect()
    })
}

// A function or method annotation uses the enclosing scope at the
// definition, before parameters or body imports can rebind the name.
// Signature resolution needs neither call targets nor receiver analysis.
pub(crate) fn annotations(
    source: &str,
    file: &super::File,
    imported: impl Fn(&str) -> bool,
) -> HashMap<String, HashMap<String, Annotation>> {
    let sites = projection(file)
        .and_then(|p| {
            p.annotations
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        })
        .unwrap_or_else(|| {
            walk(source, &file.symbols, |walker, malformed, _| {
                if malformed {
                    Vec::new()
                } else {
                    annotation_sites(&walker)
                }
            })
        });
    let mut out = HashMap::<String, HashMap<String, Annotation>>::new();
    for (owner, spelling, needs_import, annotation) in sites {
        if !needs_import || imported(spelling.split('.').next().unwrap_or_default()) {
            out.entry(owner).or_default().insert(spelling, annotation);
        }
    }
    out
}

fn annotation_sites(walker: &Walker<'_>) -> Annotated {
    let mut out = Vec::new();
    let classes: HashMap<_, _> = walker
        .frames
        .iter()
        .filter(|f| f.class_name.is_some())
        .map(|f| (f.class_line, f))
        .collect();
    for (from, definition, header) in walker.frames.iter().filter_map(|f| f.definition) {
        let params = definition
            .field(b"parameters")
            .into_iter()
            .flat_map(Node::children)
            .filter_map(|param| param.field(b"type"));
        let mut types: Vec<_> = params.chain(definition.field(b"return_type")).collect();
        while let Some(ty) = types.pop() {
            match ty.ty() {
                b"identifier" | b"attribute" => {}
                _ => {
                    types.extend(ty.children());
                    continue;
                }
            }
            let spelling = walker.text(ty).split_whitespace().collect::<String>();
            let root = spelling.split('.').next().unwrap_or_default();
            let (visible, generic) = walker.binding(header, root, ty.start(), false, None);
            // Only genuinely unknown roots may fall back to a leaf.
            // A later assignment reserves the name throughout a function.
            let needs_import = !spelling.contains('.') || (visible.is_none() && generic);
            let annotation = match visible {
                Some(Binding::Class(line)) => local_class_line(&classes, line, &spelling)
                    .map_or(Annotation::Blocked, Annotation::Local),
                other => other
                    .and_then(|binding| binding.imported_type(&spelling))
                    .map_or(Annotation::Blocked, |(module, member)| {
                        Annotation::Imported {
                            module: module.to_owned(),
                            member,
                        }
                    }),
            };
            out.push((from.id.clone(), spelling, needs_import, annotation));
        }
    }
    out
}

impl Scopes {
    // This result has one owner: an initializer, the singleton preparer,
    // or the ordered caller pass. The first two move the scopes onward.
    pub(crate) fn for_file(file: &super::File, source: &str, sites: bool) -> Self {
        if let Some(projected) = projection(file) {
            if let Some(scopes) = projected
                .calls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                return scopes;
            }
        }
        Self::read(file, source, sites, |_, _, _| {})
    }

    pub(crate) fn with_module_bindings(
        file: &super::File,
        source: &str,
        sites: bool,
        initializer: bool,
        mut visit: impl FnMut(&str, usize, Binding),
    ) -> Self {
        if let Some(projected) = projection(file) {
            for (name, at, binding) in &projected.exports {
                visit(name, *at, binding.borrowed());
            }
            if initializer {
                return Self::for_file(file, source, sites);
            }
            // A lookup for another module must leave its call scopes for
            // that module's own turn, even when they have no entries.
            let mut state = Self::default();
            if let Some(crate::next::Projection::Python { imports, .. }) = file.projection() {
                state.all = imports.all.clone();
                state.stars = star_imports(imports);
            }
            return state;
        }
        Self::read(file, source, sites, visit)
    }

    fn read(
        file: &super::File,
        source: &str,
        sites: bool,
        visit: impl FnMut(&str, usize, Binding),
    ) -> Self {
        walk(source, &file.symbols, |walker, malformed, root| {
            Self::finish(walker, malformed, root, sites, None, visit)
        })
    }

    fn finish(
        mut walker: Walker<'_>,
        malformed: bool,
        root: Node,
        sites: bool,
        imports: Option<&ModuleImports>,
        mut visit: impl FnMut(&str, usize, Binding),
    ) -> Self {
        let source = walker.source;
        let mut state = Self {
            malformed,
            class_bodies: std::mem::take(&mut walker.class_bodies),
            ..Self::default()
        };
        for &(frame, receiver, pos) in &walker.receivers {
            if let Some(ty) = walker.captured_type(frame, receiver, pos) {
                state.captures.insert(pos, ty.to_owned());
            }
        }
        if state.malformed {
            return state;
        }
        state.values = walker.function_values();
        state.rebound_modules = std::mem::take(&mut walker.rebound_modules);
        state.sites = sites.then(Box::default);
        state.attribute_calls =
            walker.attribute_calls(state.sites.as_deref_mut(), &mut state.interpolated_calls);
        state
            .interpolated_calls
            .sort_unstable_by_key(|span| span.start);
        state.nested_bodies = std::mem::take(&mut walker.nested_bodies);
        if source.contains("__all__") || (source.contains("import") && source.contains('*')) {
            let read;
            let imports = match imports {
                Some(imports) => imports,
                None => {
                    read = module_imports(root, source.as_bytes());
                    &read
                }
            };
            state.all = imports.all.clone();
            state.stars = star_imports(imports);
        }
        // Package attribute lookup uses the final binding in the module
        // frame. A later assignment or declaration replaces an import.
        for (&name, events) in &walker.frames[0].bindings {
            let mut sites = events.iter().rev().filter(|(at, _)| *at != usize::MAX);
            if let Some((at, binding)) = sites.next() {
                // The last branch of a conditional is not necessarily the
                // active export. Identical imports still denote one target.
                let ambiguous = matches!(binding, Binding::Import(_) | Binding::Module(_))
                    && sites.any(|(_, other)| other != binding)
                    && walker.conditional.iter().any(|region| region.contains(at));
                visit(name, *at, if ambiguous { Binding::Other } else { *binding });
            }
        }
        // Top-level constructor assignments are useful across modules only
        // while no other assignment, import or declaration can replace them.
        for stmt in root
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"expression_statement")
        {
            let Some(assignment) = stmt
                .children()
                .into_iter()
                .find(|n| n.ty() == b"assignment")
            else {
                continue;
            };
            let Some(lhs) = assignment
                .field(b"left")
                .filter(|n| n.ty() == b"identifier")
            else {
                continue;
            };
            let Some(ctor) = assignment
                .field(b"right")
                .filter(|n| n.ty() == b"call")
                .and_then(|n| n.field(b"function"))
                .filter(|n| n.ty() == b"identifier")
            else {
                continue;
            };
            let name = walker.text(lhs);
            let ty = walker.text(ctor);
            if crate::unicode::capitalised(ty)
                && walker.frames[0]
                    .bindings
                    .get(name)
                    .is_some_and(|writes| writes.len() == 1)
                && !walker
                    .frames
                    .iter()
                    .any(|frame| frame.globals.contains(name) && frame.bindings.contains_key(name))
            {
                // A non-import can also be a reassignment, a function, or
                // an unbound name. Only export a single class or import
                // visible at creation. Later writes cannot change the object.
                let mut visible = walker.frames[0]
                    .bindings
                    .get(ty)
                    .into_iter()
                    .flatten()
                    .filter(|(at, _)| *at <= ctor.start())
                    .map(|(_, binding)| *binding);
                match (visible.next(), visible.next()) {
                    (Some(Binding::Class(_)), None) => {
                        state
                            .singletons
                            .push((name.to_owned(), ty.to_owned(), String::new()))
                    }
                    (Some(Binding::Import((original, module))), None) => state.singletons.push((
                        name.to_owned(),
                        original.to_owned(),
                        module.to_owned(),
                    )),
                    // An unknown constructor still produces an object.
                    // Retain that fact so the import resolver cannot treat
                    // the instance name as a module alias.
                    _ => state
                        .singletons
                        .push((name.to_owned(), String::new(), String::new())),
                }
            }
        }
        // Share the same lexical lookup for member visibility and the
        // exact opening parenthesis used by imported object receivers.
        let mut imports = HashMap::new();
        for &(frame, object, member, pos, open) in &walker.selectors {
            let pair = match walker.binding(frame, object, pos, true, None).0 {
                Some(Binding::Import(pair)) => pair,
                Some(Binding::Module(module)) => ("", module),
                _ => continue,
            };
            let owner = walker.frames[frame].owner;
            state
                .selectors
                .insert((owner.into(), object.into(), member.into()));
            if let Some(open) = open {
                let binding = imports.entry(pair).or_insert_with(|| {
                    let id = state.receiver_imports.len();
                    state
                        .receiver_imports
                        .push((pair.0.to_owned(), pair.1.to_owned()));
                    id
                });
                state
                    .imported_receivers
                    .entry(owner.to_owned())
                    .or_default()
                    .insert(open, *binding);
            }
        }
        for (frame, name, pos) in &walker.calls {
            let (binding, generic) = walker.lookup(*frame, name, *pos);
            let owner = walker.frames[*frame].owner;
            // A name can be called several times with different bindings. One
            // unshadowed site is enough to allow ordinary workspace resolution.
            *state
                .generic
                .entry(owner.to_owned())
                .or_default()
                .entry((*name).to_owned())
                .or_default() |= generic;
            let index = if let Some((target, module)) = binding {
                let targets = state
                    .calls
                    .entry(owner.to_owned())
                    .or_default()
                    .entry((*name).to_owned())
                    .or_default();
                Some(
                    targets
                        .iter()
                        .position(|(t, m)| t == target && m == module)
                        .unwrap_or_else(|| {
                            targets.push((target.to_owned(), module.to_owned()));
                            targets.len() - 1
                        }),
                )
            } else {
                None
            };
            if let Some(output) = &mut state.sites {
                if index.is_some() || generic {
                    output
                        .direct
                        .entry(owner.to_owned())
                        .or_default()
                        .entry((*name).to_owned())
                        .or_default()
                        .push((index, *pos));
                }
            }
        }
        state
    }

    // The definition itself looks like a call to the text scanner.
    pub(crate) fn method_calls_name(&self, s: &Symbol, name: &str, file: &[Symbol]) -> bool {
        s.kind == "method"
            && (self.generic.get(&s.id).and_then(|m| m.get(name)) == Some(&true)
                && file.iter().any(|t| {
                    t.name == name && t.kind == "function" && !t.local && t.container_id.is_empty()
                })
                || !self.targets(Some(s), name).is_empty())
    }

    pub(crate) fn imported_receiver(&self, owner: &str, open: usize) -> Option<(&str, &str)> {
        let id = self.imported_receivers.get(owner)?.get(&open)?;
        let (member, module) = &self.receiver_imports[*id];
        Some((member, module))
    }

    pub(crate) fn imported_selector(
        &self,
        from: Option<&Symbol>,
        object: &str,
        name: &str,
    ) -> bool {
        self.malformed
            || self.selectors.contains(&(
                from.map_or("", |s| s.id.as_str()).into(),
                object.into(),
                name.into(),
            ))
    }
    pub(crate) fn generic_allowed(&self, from: Option<&Symbol>, local: &str) -> bool {
        self.generic
            .get(from.map_or("", |s| s.id.as_str()))
            .and_then(|owner| owner.get(local))
            .copied()
            .unwrap_or(true)
    }

    pub(crate) fn targets(&self, from: Option<&Symbol>, local: &str) -> &[(String, String)] {
        self.calls
            .get(from.map_or("", |s| s.id.as_str()))
            .and_then(|owner| owner.get(local))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn attribute_site(&self, owner: &str, index: usize) -> Option<usize> {
        self.sites
            .as_ref()?
            .attributes
            .get(owner)?
            .get(index)
            .copied()
    }

    pub(crate) fn direct_sites(
        &self,
        from: Option<&Symbol>,
        local: &str,
        binding: Option<usize>,
    ) -> impl Iterator<Item = usize> + '_ {
        self.sites
            .as_ref()
            .and_then(|m| m.direct.get(from.map_or("", |s| s.id.as_str())))
            .and_then(|names| names.get(local))
            .into_iter()
            .flatten()
            .filter_map(move |&(target, pos)| (target == binding).then_some(pos))
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Kind {
    #[default]
    Module,
    Function,
    Header,
    Class,
    Comprehension,
}

#[derive(PartialEq, Eq)]
enum Lookup {
    AtSite,
    Selector,
    Loader,
}

type Imported<'a> = (&'a str, &'a str);
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Binding<'a> {
    Class(usize),
    Module(&'a str),
    Instance(&'a str),
    Import(Imported<'a>),
    Other,
}

#[derive(Clone, Copy)]
struct MethodReceiver<'a> {
    name: &'a str,
    class_scope: usize,
    owner: &'a str,
}

#[derive(Default)]
struct Frame<'a> {
    definition: Option<(&'a Symbol, Node, usize)>,
    attribute_owner: Option<usize>,
    class_body: bool,
    attributes: Vec<(Node, usize)>,
    parent: Option<usize>,
    owner: &'a str,
    kind: Kind,
    bindings: HashMap<&'a str, Vec<(usize, Binding<'a>)>>,
    globals: HashSet<&'a str>,
    nonlocals: HashSet<&'a str>,
    // The class body sees the old outer binding. Deferred code in a method
    // skips the class frame and sees the new class.
    class_name: Option<(&'a str, usize)>,
    class_line: usize,
    conditional_class: bool,
    conditional_end: usize,
}

impl<'a> Frame<'a> {
    // A single guarded definition is still unambiguous. When a previous
    // binding competes with it, only an unconditional definition wins.
    fn last_class(&self, name: &str) -> Option<(usize, bool)> {
        let mut sites = self
            .bindings
            .get(name)?
            .iter()
            .rev()
            .filter(|(at, _)| *at != usize::MAX);
        let (_, Binding::Class(line)) = sites.next()? else {
            return None;
        };
        Some((*line, sites.next().is_some()))
    }

    fn method(&self) -> Option<(&'a Symbol, Node, usize)> {
        self.definition.filter(|(s, _, _)| s.kind == "method")
    }
}

struct Walker<'a> {
    class_bodies: HashMap<String, String>,
    source: &'a str,
    symbols: &'a [Symbol],
    frames: Vec<Frame<'a>>,
    calls: Vec<(usize, &'a str, usize)>,
    values: Vec<(usize, Node)>,
    /// End of the suite containing each direct assignment or import.
    binding_blocks: HashMap<usize, usize>,
    /// Bodies of functions with a decorator that can replace the function.
    replaced: HashSet<usize>,
    /// Bodies of static methods, whose first parameter is no object.
    fixed: HashSet<usize>,
    selectors: Vec<(usize, &'a str, &'a str, usize, Option<usize>)>,
    conditional: Vec<std::ops::Range<usize>>,
    rebound_modules: HashMap<String, HashMap<String, HashSet<String>>>,
    receivers: Vec<(usize, &'a str, usize)>,
    nested_bodies: HashMap<String, NestedDefinition>,
}

impl<'a> Walker<'a> {
    fn text(&self, n: Node) -> &'a str {
        &self.source[n.start()..n.end()]
    }
    fn lookup(&self, i: usize, name: &str, pos: usize) -> (Option<Imported<'a>>, bool) {
        let (binding, generic) = self.binding(i, name, pos, false, None);
        match binding {
            Some(Binding::Import(member)) => (Some(member), generic),
            _ => (None, generic),
        }
    }
    fn binding(
        &self,
        i: usize,
        name: &str,
        pos: usize,
        selector: bool,
        hidden: Option<(&'a str, usize)>,
    ) -> (Option<Binding<'a>>, bool) {
        let lookup = if selector {
            Lookup::Selector
        } else {
            Lookup::AtSite
        };
        let (binding, generic) = self.binding_site(i, name, pos, lookup, hidden);
        (binding.map(|(_, binding)| binding), generic)
    }

    fn loader_binding(&self, scope: usize, n: Node) -> (Option<(usize, Binding<'a>)>, bool) {
        self.binding_site(scope, self.text(n), n.start(), Lookup::Loader, None)
    }

    fn binding_site(
        &self,
        mut i: usize,
        name: &str,
        pos: usize,
        lookup: Lookup,
        mut hidden: Option<(&'a str, usize)>,
    ) -> (Option<(usize, Binding<'a>)>, bool) {
        let header = hidden.is_some() || self.frames[i].kind == Kind::Header;
        let mut deferred = false;
        loop {
            let frame = &self.frames[i];
            if let Some(bindings) = frame.bindings.get(name) {
                let module_selector = lookup == Lookup::Selector && i == 0;
                let late = deferred && (module_selector || lookup == Lookup::Loader);
                for &(at, binding) in bindings.iter().rev() {
                    // Functions read module globals at execution time. A
                    // later import is visible, but an unconditional rebinding
                    // still wins. A fallback in another branch (e.g. except
                    // ImportError) does not replace every possible import.
                    if module_selector && matches!(binding, Binding::Other | Binding::Instance(_)) {
                        let idx = self.conditional.partition_point(|range| range.end < at);
                        if self
                            .conditional
                            .get(idx)
                            .is_some_and(|range| range.start < at && !range.contains(&pos))
                        {
                            continue;
                        }
                    }
                    if (at <= pos || (late && at != usize::MAX)) && hidden != Some((name, at)) {
                        // A visible local class is a constructor target even inside a
                        // closure. A later assignment or parameter hides it again.
                        let generic = match binding {
                            Binding::Class(_) => true,
                            Binding::Import(member) => member.0 == name,
                            Binding::Module(_) | Binding::Instance(_) | Binding::Other => {
                                frame.owner.is_empty()
                            }
                        };
                        return (Some((at, binding)), generic);
                    }
                }
                if matches!(frame.kind, Kind::Function | Kind::Comprehension)
                    && !frame.globals.contains(name)
                    && !frame.nonlocals.contains(name)
                {
                    return (None, false);
                }
            }
            // A function reads its own locals in order. Only after leaving
            // that frame can a loader or its path capture a later binding.
            deferred |= frame.kind == Kind::Function;
            hidden = frame.class_name;
            i = if i != 0 && frame.globals.contains(name) {
                0
            } else {
                let Some(parent) = frame.parent else {
                    return (None, true);
                };
                // A header sees its immediate enclosing class, but
                // that class cannot capture another class's namespace.
                if header && frame.kind == Kind::Class {
                    self.parent(parent)
                } else {
                    parent
                }
            };
        }
    }
    // Parameters can be reassigned. Preserve a unique constructor type
    // across repeated writes, but never guess between conflicting types.
    fn captured_type(&self, mut frame: usize, name: &str, pos: usize) -> Option<&'a str> {
        let owner = self.frames[frame].owner;
        loop {
            let scope = &self.frames[frame];
            if let Some(bindings) = scope.bindings.get(name) {
                // A class body runs immediately in its enclosing callable.
                // Method and comprehension parents already skip class frames.
                if !matches!(scope.kind, Kind::Function | Kind::Class) {
                    return None;
                }
                let mut instance = None;
                for &(at, binding) in bindings {
                    if at == 0 || at == usize::MAX {
                        continue;
                    }
                    if scope.owner == owner && at > pos {
                        continue;
                    }
                    match binding {
                        Binding::Instance(ty)
                            if instance.is_none_or(|previous| previous == ty) && at <= pos =>
                        {
                            instance = Some(ty)
                        }
                        Binding::Instance(_) => return None,
                        _ if instance.is_some() => return None,
                        _ => {}
                    }
                }
                return instance;
            }
            // An explicit write here establishes a type even for a global
            // or nonlocal. Do not infer one from another scope's writes.
            if scope.globals.contains(name) || scope.nonlocals.contains(name) {
                return None;
            }
            frame = scope.parent?;
        }
    }
    fn parent(&self, mut frame: usize) -> usize {
        while matches!(self.frames[frame].kind, Kind::Header | Kind::Class) {
            let Some(parent) = self.frames[frame].parent else {
                break;
            };
            frame = parent;
        }
        frame
    }
    fn child(&mut self, parent: usize, kind: Kind, owner: &'a str) -> usize {
        let index = self.frames.len();
        self.frames.push(Frame {
            parent: Some(parent),
            owner,
            kind,
            ..Default::default()
        });
        index
    }
    fn bind(&mut self, frame: usize, name: &'a str, at: usize, binding: Binding<'a>) {
        self.frames[frame]
            .bindings
            .entry(name)
            .or_default()
            .push((at, binding));
    }
    fn targets(&mut self, frame: usize, node: Option<Node>, at: usize, pattern: bool) {
        let mut stack: Vec<_> = node.into_iter().collect();
        while let Some(n) = stack.pop() {
            match n.ty() {
                b"identifier" => self.bind(frame, self.text(n), at, Binding::Other),
                b"attribute" if at != usize::MAX && Self::value_attribute(n).is_some() => {
                    if let Some(owner) = self.frames[frame].attribute_owner {
                        self.frames[owner].attributes.push((n, frame));
                    }
                }
                b"case_pattern" | b"union_pattern" | b"as_pattern" | b"splat_pattern"
                    if pattern =>
                {
                    stack.extend(n.children())
                }
                b"dotted_name" if pattern => {
                    let c = n.children();
                    if c.len() == 1 {
                        stack.extend(c)
                    }
                }
                b"class_pattern" | b"dict_pattern" if pattern => stack.extend(
                    n.children()
                        .into_iter()
                        .filter(|n| matches!(n.ty(), b"case_pattern" | b"splat_pattern")),
                ),
                b"keyword_pattern" if pattern => stack.extend(n.children().into_iter().skip(1)),
                b"typed_parameter" | b"default_parameter" | b"typed_default_parameter" => {
                    stack.extend(n.children().into_iter().take(1))
                }
                b"parameters"
                | b"lambda_parameters"
                | b"tuple"
                | b"list"
                | b"expression_list"
                | b"pattern_list"
                | b"list_pattern"
                | b"tuple_pattern"
                | b"parenthesized_expression"
                | b"starred_expression"
                | b"list_splat_pattern"
                | b"dictionary_splat_pattern"
                | b"as_pattern_target" => stack.extend(n.children()),
                _ => {}
            }
        }
    }
    fn imports(&mut self, frame: usize, node: Node) {
        let from = node.ty() == b"import_from_statement";
        let module = node.field(b"module_name").map(Node::start);
        for item in node.children() {
            if Some(item.start()) == module
                || !matches!(item.ty(), b"dotted_name" | b"aliased_import")
            {
                continue;
            }
            let name = self.text(item.field(b"name").unwrap_or(item));
            let alias = item.field(b"alias").map(|n| self.text(n));
            let local = alias.unwrap_or_else(|| {
                if from {
                    name
                } else {
                    name.split('.').next().unwrap_or_default()
                }
            });
            self.bind(
                frame,
                local,
                node.start(),
                node.field(b"module_name").map_or(
                    Binding::Module(if alias.is_some() { name } else { local }),
                    |m| Binding::Import((name, self.text(m))),
                ),
            );
        }
    }

    // An import in a function can replace one of its parameters. Check
    // the most recent binding at the selector, including later assignments.
    fn rebound_selector(&self, scope: usize, selector: Node) -> Option<(&'a str, &'a str)> {
        let mut object = selector.field(b"object")?;
        while object.ty() == b"attribute" {
            object = object.field(b"object")?;
        }
        if object.ty() != b"identifier" {
            return None;
        }
        let alias = self.text(object);
        // A parameter's default is evaluated in the definition scope.
        // Its own parameter binding becomes visible only in the body.
        let header = self.frames[scope].kind == Kind::Header;
        let mut frame = scope;
        if header {
            while !self.frames[frame].bindings.contains_key(alias) {
                frame = self.frames[frame].parent?;
            }
        }
        let sites = self.frames[frame].bindings.get(alias)?;
        if !header && sites.len() < 2 {
            return None;
        }
        let (_, binding) = sites.iter().rev().find(|(pos, _)| *pos <= object.start())?;
        match binding {
            Binding::Import(_) | Binding::Module(_) => {
                Some((alias, self.text(selector.field(b"attribute")?)))
            }
            _ => None,
        }
    }

    fn self_field(&self, node: Node) -> Option<&'a str> {
        if node.ty() != b"attribute" || self.text(node.field(b"object")?) != "self" {
            return None;
        }
        Some(self.text(node.field(b"attribute")?))
    }

    // The receiver mask blanks the entire string. Restore only imported
    // call heads inside the interpolation expression, including calls
    // nested in another call's arguments or used as a chained receiver.
    fn interpolated_imports(
        &self,
        node: Node,
        scope: usize,
        result: &mut Vec<std::ops::Range<usize>>,
    ) {
        let Some(expr) = node.field(b"expression") else {
            return;
        };
        let mut pending = vec![expr];
        while let Some(n) = pending.pop() {
            if matches!(n.ty(), b"string" | b"lambda") {
                continue;
            }
            pending.extend(n.children());
            if n.ty() != b"call" {
                continue;
            }
            let (Some(head), Some(args)) = (n.field(b"function"), n.field(b"arguments")) else {
                continue;
            };
            let Some(base) = head.field(b"object").filter(|o| o.ty() == b"identifier") else {
                continue;
            };
            if head.ty() == b"attribute"
                && matches!(
                    self.binding(scope, self.text(base), base.start(), true, None)
                        .0,
                    Some(Binding::Import(_) | Binding::Module(_))
                )
            {
                result.push(head.start()..args.start() + 1);
            }
        }
    }

    // Only one write per class and field can infer a type. Outside __init__
    // a constructor only types later calls in its own method.
    fn attribute_calls(
        &self,
        mut sites: Option<&mut CallSites>,
        interpolated: &mut Vec<std::ops::Range<usize>>,
    ) -> HashMap<String, Vec<AttributeCall>> {
        let mut types = HashMap::new();
        let mut calls = Vec::new();
        for (frame_id, frame) in self.frames.iter().enumerate() {
            for &(node, scope) in &frame.attributes {
                if node.ty() == b"interpolation" {
                    self.interpolated_imports(node, scope, interpolated);
                }
            }
            let Some((from, definition, header)) = frame.method() else {
                continue;
            };
            let Some(params) = definition.field(b"parameters") else {
                continue;
            };
            let params = params.children();
            let single = |name: &str| frame.bindings.get(name).is_some_and(|b| b.len() == 1);
            if !single("self") || !params.first().is_some_and(|n| self.text(*n) == "self") {
                continue;
            }
            // Method annotations use definition-scope bindings. A body import
            // cannot change the meaning of an earlier annotation.
            let resolve_type = |scope, node: Node| {
                let name = self.text(node);
                let module_bindings = self.frames[0].bindings.get(name).map_or(0, Vec::len);
                if module_bindings > 1 {
                    return None;
                }
                let (imported, generic) = self.lookup(scope, name, node.start());
                if let Some(binding) = imported {
                    return Some(binding);
                }
                // A class can share the module's emitted owner but its
                // assignments still hide module classes in method headers.
                if scope == header
                    && self.frames[header].parent.is_some_and(|id| {
                        let parent = &self.frames[id];
                        parent.kind == Kind::Class
                            && parent.bindings.get(name).is_some_and(|events| {
                                events.iter().any(|(at, _)| *at <= node.start())
                            })
                    })
                {
                    return None;
                }
                (generic && module_bindings == 1).then_some((name, ""))
            };
            let mut annotations = HashMap::new();
            if from.name == "__init__" {
                for p in params.iter().skip(1) {
                    if let (Some(typ), Some(name)) = (p.field(b"type"), p.children().first()) {
                        if single(self.text(*name)) {
                            if let Some(binding) = resolve_type(header, typ) {
                                annotations.insert(self.text(*name), binding);
                            }
                        }
                    }
                }
            }
            for &(n, scope) in &frame.attributes {
                if n.ty() == b"interpolation" {
                    // Only the syntax tree distinguishes an f-string expression
                    // from a literal double brace or quoted example.
                    if let Some(call) = n.field(b"expression").filter(|c| c.ty() == b"call") {
                        if let (Some(head), Some(args)) =
                            (call.field(b"function"), call.field(b"arguments"))
                        {
                            if head.ty() == b"attribute"
                                && head
                                    .field(b"object")
                                    .is_some_and(|o| self.text(o) == "self")
                            {
                                interpolated.push(head.start()..args.start() + 1);
                            }
                        }
                    }
                    continue;
                }
                if n.ty() == b"call" {
                    if let Some(f) = n.field(b"function").filter(|f| f.ty() == b"attribute") {
                        if let (Some(field), Some(method)) = (
                            f.field(b"object").and_then(|o| self.self_field(o)),
                            f.field(b"attribute"),
                        ) {
                            calls.push((from, field, method, n.start()));
                        }
                    }
                    continue;
                }
                if n.ty() == b"attribute" {
                    // Ignore writes to a different self in a nested function.
                    let mut id = scope;
                    while id != frame_id
                        && !self.frames[id].bindings.contains_key("self")
                        && !self.frames[id].globals.contains("self")
                    {
                        let Some(parent) = self.frames[id].parent else {
                            break;
                        };
                        id = parent;
                    }
                    if id == frame_id {
                        if let Some(field) = self.self_field(n) {
                            types.insert((from.container_id.as_str(), field), None);
                        }
                    }
                    continue;
                }
                let Some(field) = n.field(b"left").and_then(|l| self.self_field(l)) else {
                    continue;
                };
                let typ = n.field(b"right").and_then(|rhs| match rhs.ty() {
                    b"identifier" => annotations.get(self.text(rhs)).copied(),
                    b"call" => rhs
                        .field(b"function")
                        .filter(|c| {
                            c.ty() == b"identifier" && !frame.bindings.contains_key(self.text(*c))
                        })
                        .and_then(|c| resolve_type(frame_id, c)),
                    _ => None,
                });
                let local = (from.name != "__init__").then_some((&from.id, n.end()));
                types
                    .entry((from.container_id.as_str(), field))
                    .and_modify(|t| *t = None)
                    .or_insert(typ.map(|binding| (binding, local)));
            }
        }
        // A subclass with no initializer inherits a single local base's
        // constructor. Never cross an override or a conflicting field write.
        let mut parents = HashMap::new();
        if !calls.is_empty() {
            let classes = self
                .symbols
                .iter()
                .filter(|s| {
                    s.kind == "class"
                        && s.container_id.is_empty()
                        && self.frames[0]
                            .bindings
                            .get(s.name.as_str())
                            .is_some_and(|b| b.len() == 1)
                })
                .map(|s| (s.name.as_str(), s))
                .collect::<HashMap<_, _>>();
            let overrides = self
                .symbols
                .iter()
                .filter(|s| s.name == "__init__")
                .map(|s| s.container_id.as_str())
                .collect::<HashSet<_>>();
            for class in classes
                .values()
                .filter(|s| !overrides.contains(s.id.as_str()))
            {
                let Some((_, base)) = class.signature.split_once('(') else {
                    continue;
                };
                if let Some(parent) = classes.get(base.trim_end_matches(')').trim()) {
                    parents.insert(class.id.as_str(), parent.id.as_str());
                }
            }
        }
        let mut out = HashMap::<_, Vec<_>>::new();
        for (from, field, method, at) in calls {
            let mut owner = from.container_id.as_str();
            for _ in 0..32 {
                if types.contains_key(&(owner, field)) {
                    break;
                }
                let Some(parent) = parents.get(owner) else {
                    break;
                };
                owner = parent;
            }
            if let Some(Some(((typ, module), local))) = types.get(&(owner, field)) {
                if local.is_some_and(|(id, assigned_at)| id != &from.id || at < assigned_at) {
                    continue;
                }
                if let Some(sites) = sites.as_deref_mut() {
                    sites
                        .attributes
                        .entry(from.id.clone())
                        .or_default()
                        .push(method.start());
                }
                out.entry(from.id.clone()).or_default().push(AttributeCall {
                    typ: (*typ).to_owned(),
                    module: (*module).to_owned(),
                    field: field.to_owned(),
                    method: self.text(method).to_owned(),
                    same_method: local.is_some(),
                });
            }
        }
        out
    }

    fn constructor(&self, scope: usize, value: Option<Node>) -> Option<Node> {
        value
            .filter(|r| r.ty() == b"call" && !r.has_error())
            .and_then(|r| r.field(b"function"))
            .filter(|t| {
                if t.ty() == b"attribute" {
                    let Some(obj) = t.field(b"object").filter(|n| n.ty() == b"identifier") else {
                        return false;
                    };
                    return matches!(
                        self.binding(scope, self.text(obj), t.start(), false, None)
                            .0,
                        Some(Binding::Module(_))
                    ) && t.field(b"attribute").is_some_and(|n| {
                        crate::unicode::capitalised(n.text(self.source.as_bytes()))
                    });
                }
                if t.ty() != b"identifier" {
                    return false;
                }
                // An alias may change the class name. The receiver pass
                // verifies the imported class against the defining module.
                let (import, generic) = self.lookup(scope, self.text(*t), t.start());
                import.is_some()
                    || generic && crate::unicode::capitalised(t.text(self.source.as_bytes()))
            })
    }

    // Evaluate a complete parsed operand or none of it. The shared budget
    // bounds both long chains and repeated expansion of the same constant.
    fn import_value(
        &self,
        scope: usize,
        n: Node,
        imports: &ImportWalk,
        budget: &mut usize,
    ) -> Option<String> {
        *budget = budget.checked_sub(1)?;
        if n.has_error() {
            return None;
        }
        let value = |part, budget: &mut usize| self.import_value(scope, part, imports, budget);
        match n.ty() {
            b"identifier" => {
                let (at, _) = self.loader_binding(scope, n).0?;
                let &(owner, rhs) = imports.assignments.get(&at)?;
                self.import_value(owner, rhs, imports, budget)
            }
            b"parenthesized_expression" => value(
                n.children().into_iter().find(|c| c.ty() != b"comment")?,
                budget,
            ),
            b"binary_operator" if self.text(n.field(b"operator")?) == "+" => {
                let mut result = value(n.field(b"left")?, budget)?;
                result.push_str(&value(n.field(b"right")?, budget)?);
                Some(result)
            }
            b"concatenated_string" => {
                let mut result = String::new();
                for part in n.children().into_iter().filter(|c| c.ty() != b"comment") {
                    result.push_str(&value(part, budget)?);
                }
                Some(result)
            }
            b"string" => {
                let mut values = crate::edges::routes::Values::new();
                for part in n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"interpolation")
                {
                    let id = part
                        .field(b"expression")
                        .filter(|n| n.ty() == b"identifier")?;
                    values.insert(self.text(id).to_owned(), value(id, budget)?);
                }
                crate::edges::routes::expression(self.text(n), &values)
            }
            _ => None,
        }
    }

    fn typing_guard(&self, scope: usize, condition: Node, imports: &ImportWalk) -> bool {
        let binding = |n: Node| {
            self.binding_site(scope, self.text(n), n.start(), Lookup::AtSite, None)
                .0
        };
        let mut todo = vec![condition];
        while let Some(test) = todo.pop() {
            match test.ty() {
                b"parenthesized_expression" => todo.extend(test.children()),
                // Every conjunct must be true to reach the positive suite.
                // Do not descend through disjunctions or negation.
                b"boolean_operator"
                    if test
                        .field(b"operator")
                        .is_some_and(|op| self.text(op) == "and") =>
                {
                    todo.extend(test.field(b"left"));
                    todo.extend(test.field(b"right"));
                }
                b"identifier" => {
                    if let Some((
                        at,
                        Binding::Import((
                            "TYPE_CHECKING",
                            module @ ("typing" | "typing_extensions"),
                        )),
                    )) = binding(test)
                    {
                        if imports
                            .overwritten
                            .get(module)
                            .is_none_or(|&write| write > at)
                        {
                            return true;
                        }
                    }
                }
                b"attribute"
                    if test
                        .field(b"attribute")
                        .is_some_and(|n| self.text(n) == "TYPE_CHECKING") =>
                {
                    let object = test.field(b"object").filter(|n| n.ty() == b"identifier");
                    if let Some((_, Binding::Module(module @ ("typing" | "typing_extensions")))) =
                        object.and_then(binding)
                    {
                        if !imports.overwritten.contains_key(module) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn collect_value(&mut self, scope: usize, value: Node) {
        let mut pending = vec![value];
        while let Some(value) = pending.pop() {
            let operands = |n: Node| n.children().into_iter().filter(|v| v.ty() != b"comment");
            match value.ty() {
                b"parenthesized_expression" => pending.extend(operands(value).next()),
                // `a or b` can give either operand. `a and b` gives a
                // function only through `b`.
                b"boolean_operator" => {
                    pending.extend(value.field(b"right"));
                    if value.field(b"operator").is_some_and(|op| op.ty() == b"or") {
                        pending.extend(value.field(b"left"));
                    }
                }
                // `a if test else b`: the test is not a value.
                b"conditional_expression" => {
                    let mut parts = operands(value);
                    let first = parts.next();
                    pending.extend(parts.nth(1));
                    pending.extend(first);
                }
                b"identifier" | b"attribute" => self.values.push((scope, value)),
                _ => {}
            }
        }
    }

    fn collect_values(&mut self, scope: usize, n: Node, children: &[Node]) {
        match n.ty() {
            b"argument_list" | b"list" | b"tuple" | b"set" | b"return_statement"
            | b"expression_list" => {
                for &value in children {
                    self.collect_value(scope, value);
                }
            }
            b"keyword_argument"
            | b"default_parameter"
            | b"typed_default_parameter"
            | b"named_expression"
            | b"pair" => {
                if let Some(value) = n.field(b"value") {
                    self.collect_value(scope, value);
                }
            }
            b"assignment" => {
                if let Some(value) = n.field(b"right") {
                    self.collect_value(scope, value);
                }
            }
            _ => {}
        }
    }

    /// Grouping preserves a receiver. A call, a subscript or a chained
    /// attribute is not a reference to the parameter itself.
    fn value_attribute(node: Node) -> Option<(Node, Node)> {
        if node.ty() != b"attribute" {
            return None;
        }
        let mut object = node.field(b"object")?;
        while object.ty() == b"parenthesized_expression" {
            object = object
                .children()
                .into_iter()
                .find(|child| child.ty() != b"comment")?;
        }
        (object.ty() == b"identifier").then_some((object, node.field(b"attribute")?))
    }

    // Follow nonlocal declarations to the frame that owns the captured
    // cell. A nested parameter or a global declaration ends the search.
    fn receiver_binding(&self, mut scope: usize, name: &str) -> Option<usize> {
        loop {
            let frame = &self.frames[scope];
            if frame.globals.contains(name) {
                return None;
            }
            if !frame.nonlocals.contains(name) && frame.bindings.contains_key(name) {
                return Some(scope);
            }
            scope = frame.parent?;
        }
    }

    /// Class of the first parameter, before any writes to its binding.
    fn method_receiver(&self, receiver: usize) -> Option<MethodReceiver<'a>> {
        let frame = &self.frames[receiver];
        let (from, definition, header) = frame.method()?;
        let first = definition
            .field(b"parameters")?
            .children()
            .into_iter()
            .find(|p| p.ty() != b"comment")?;
        // An annotation or a default wraps the identifier. A splat
        // or keyword-only parameter cannot receive the instance.
        let name = match first.ty() {
            b"identifier" => first,
            b"typed_parameter" | b"default_parameter" | b"typed_default_parameter" => first
                .children()
                .into_iter()
                .find(|p| p.ty() != b"comment")
                .filter(|p| p.ty() == b"identifier")?,
            _ => return None,
        };
        if self.fixed.contains(&definition.field(b"body")?.start()) {
            return None;
        }
        Some(MethodReceiver {
            name: self.text(name),
            class_scope: self.frames[header].parent?,
            owner: from.container_id.as_str(),
        })
    }

    /// The method `self.name` reads where `self` is an object of `owner`: the
    /// only binding of the name in the class. A decorator such as `property`
    /// can replace the function, so only `staticmethod` and `classmethod`
    /// keep it.
    fn own_method(
        &self,
        (scope, owner): (usize, &str),
        name: &str,
        definitions: &HashMap<usize, &'a Symbol>,
    ) -> Option<&'a Symbol> {
        let class = &self.frames[scope];
        let [(at, Binding::Other)] = class.bindings.get(name)?.as_slice() else {
            return None;
        };
        let to = *definitions
            .get(at)
            .filter(|_| !self.replaced.contains(at))?;
        (class.kind == Kind::Class
            && to.kind == "method"
            && to.name == name
            && to.container_id.as_str() == owner)
            .then_some(to)
    }

    /// A write can hide a method even when the receiver is uncertain.
    /// An earlier rebind rules it out only inside the suite that executed
    /// the rebind. A closure may run before a later outer assignment.
    fn rebound_before_write(&self, scope: usize, object: Node) -> bool {
        let pos = object.start();
        let (binding, _) = self.binding_site(scope, self.text(object), pos, Lookup::AtSite, None);
        binding.is_some_and(|(at, _)| {
            at != 0 && at < pos && self.binding_blocks.get(&at).is_some_and(|end| pos < *end)
        })
    }

    fn written_fields(
        &self,
        mut receiver_for: impl FnMut(usize, Node) -> Option<(usize, MethodReceiver<'a>)>,
    ) -> HashSet<(&'a str, &'a str)> {
        let mut fields = HashSet::new();
        for frame in &self.frames {
            for &(node, scope) in &frame.attributes {
                let target = match node.ty() {
                    b"call" => continue,
                    b"attribute" => Some(node),
                    _ => node.field(b"left"),
                };
                if let Some((object, field)) = target.and_then(Self::value_attribute) {
                    if let Some((_, receiver)) = receiver_for(scope, object) {
                        if !self.rebound_before_write(scope, object) {
                            fields.insert((receiver.owner, self.text(field)));
                        }
                    }
                }
            }
        }
        fields
    }

    fn function_values(&self) -> Vec<ValueSite> {
        if self.values.is_empty() {
            return Vec::new();
        }
        // A definition binds at its body. Assignments, parameters and
        // unrelated names also use Binding::Other, but lack that exact site.
        let definitions: HashMap<_, _> = self
            .frames
            .iter()
            .filter_map(|frame| {
                let (symbol, def, _) = frame.definition?;
                Some((def.field(b"body")?.start(), symbol))
            })
            .collect();
        // A write through nonlocal changes the enclosing binding even
        // when the read is in a sibling closure. Reads alone are harmless.
        let mut captured_writes = HashSet::new();
        for (scope, frame) in self.frames.iter().enumerate() {
            for &name in &frame.nonlocals {
                if frame.bindings.contains_key(name) {
                    if let Some(binding) = self.receiver_binding(scope, name) {
                        captured_writes.insert((binding, name));
                    }
                }
            }
        }
        let written = std::cell::OnceCell::new();
        let mut receivers = HashMap::new();
        let mut receiver_for = |scope, object: Node| {
            let name = self.text(object);
            let binding = self.receiver_binding(scope, name)?;
            let receiver = (*receivers
                .entry(binding)
                .or_insert_with(|| self.method_receiver(binding)))?;
            (receiver.name == name).then_some((binding, receiver))
        };
        self.values
            .iter()
            .filter_map(|&(scope, value)| {
                let (binding, member) = if value.ty() == b"attribute" {
                    let (object, field) = Self::value_attribute(value)?;
                    let name = self.text(object);
                    // A rebound name no longer proves a receiver, but may
                    // still resolve to an imported module at this site.
                    let own = receiver_for(scope, object).filter(|(id, _)| {
                        // Reads require a definite parameter binding.
                        !captured_writes.contains(&(*id, name))
                            && self.loader_binding(scope, object).0 == Some((0, Binding::Other))
                    });
                    if let Some((_, receiver)) = own {
                        let field_name = self.text(field);
                        let method = self.own_method(
                            (receiver.class_scope, receiver.owner),
                            field_name,
                            &definitions,
                        )?;
                        let written =
                            written.get_or_init(|| self.written_fields(&mut receiver_for));
                        if written.contains(&(receiver.owner, field_name)) {
                            return None;
                        }
                        return Some(ValueSite {
                            owner: self.frames[scope].owner.into(),
                            name: field_name.into(),
                            at: field.start(),
                            target: FunctionValue::Local(method.id.clone()),
                        });
                    }
                    (object, Some(field))
                } else {
                    (value, None)
                };
                // As for loaders, a deferred function sees the final outer
                // binding, while its own statements see writes in source order.
                let (pos, resolved) = self.loader_binding(scope, binding).0?;
                let target = match (resolved, member) {
                    (Binding::Other, None) => {
                        let symbol = definitions.get(&pos)?;
                        if symbol.name != self.text(binding) {
                            return None;
                        }
                        FunctionValue::Local(symbol.id.clone())
                    }
                    (Binding::Import((name, module)), None) => FunctionValue::Imported {
                        module: module.into(),
                        member: name.into(),
                    },
                    (Binding::Module(module), Some(name)) => FunctionValue::Imported {
                        module: module.into(),
                        member: self.text(name).into(),
                    },
                    _ => return None,
                };
                let token = member.unwrap_or(binding);
                Some(ValueSite {
                    owner: self.frames[scope].owner.into(),
                    name: self.text(token).into(),
                    at: token.start(),
                    target,
                })
            })
            .collect()
    }

    /// Resolve built-in method decorators where the class suite runs.
    /// A similarly named member of an unrelated module is not evidence.
    fn method_decorator(&self, scope: usize, decorator: Node) -> Option<&'a str> {
        let inner = |n: Node| n.children().into_iter().find(|c| c.ty() != b"comment");
        let mut expr = inner(decorator)?;
        while expr.ty() == b"parenthesized_expression" {
            expr = inner(expr)?;
        }
        let binding = |n: Node| self.binding(scope, self.text(n), n.start(), false, None).0;
        match expr.ty() {
            b"identifier" => match binding(expr) {
                Some(Binding::Import((name, "builtins"))) => Some(name),
                None => Some(self.text(expr)),
                _ => None,
            },
            b"attribute" => {
                let module = expr.field(b"object").filter(|n| n.ty() == b"identifier")?;
                matches!(binding(module), Some(Binding::Module("builtins")))
                    .then_some(self.text(expr.field(b"attribute")?))
            }
            _ => None,
        }
    }

    fn collect(&mut self, root: Node, mut imports: Option<&mut ImportWalk<'a>>) {
        let mut todo = vec![(root, 0)];
        let mut annotation = 0..0;
        while let Some((n, scope)) = todo.pop() {
            if n.ty() == b"ERROR" {
                continue;
            }
            let owner = self.frames[scope].owner;
            let children = n.children();
            if imports.is_none() && !annotation.contains(&n.start()) {
                // The depth-first walk visits the entire annotation before
                // the next expression. Lists in Callable[[T], U] describe
                // types even when a function happens to share a name.
                if matches!(n.ty(), b"type" | b"type_alias_statement") {
                    annotation = n.start()..n.end();
                } else {
                    if n.ty() == b"block" && self.frames[scope].attribute_owner.is_some() {
                        for &stmt in &children {
                            let site = match stmt.ty() {
                                b"import_statement" | b"import_from_statement" => stmt.start(),
                                b"expression_statement" => {
                                    let Some(assignment) = stmt.child(b"assignment") else {
                                        continue;
                                    };
                                    let Some(left) = assignment
                                        .field(b"left")
                                        .filter(|n| n.ty() == b"identifier")
                                    else {
                                        continue;
                                    };
                                    let Some(right) = assignment.field(b"right") else {
                                        continue;
                                    };
                                    if right.ty() == b"identifier"
                                        && self.text(left) == self.text(right)
                                    {
                                        continue;
                                    }
                                    assignment.end()
                                }
                                _ => continue,
                            };
                            self.binding_blocks.insert(site, n.end());
                        }
                    }
                    self.collect_values(scope, n, &children);
                    if n.ty() == b"decorated_definition" {
                        if let Some(body) = n.field(b"definition").and_then(|d| d.field(b"body")) {
                            for decorator in children.iter().filter(|c| c.ty() == b"decorator") {
                                match self.method_decorator(scope, *decorator) {
                                    Some("staticmethod") => {
                                        self.fixed.insert(body.start());
                                    }
                                    Some("classmethod") => {}
                                    _ => {
                                        self.replaced.insert(body.start());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Each module and class suite tracks its own active conditional
            // region. The last syntactic branch need not provide the class.
            if matches!(self.frames[scope].kind, Kind::Class | Kind::Module)
                && matches!(
                    n.ty(),
                    b"if_statement"
                        | b"try_statement"
                        | b"match_statement"
                        | b"for_statement"
                        | b"while_statement"
                )
            {
                self.frames[scope].conditional_end =
                    self.frames[scope].conditional_end.max(n.end());
            }
            match n.ty() {
                b"interpolation" if crate::next::use_family("Python") => {
                    self.frames[scope].attributes.push((n, scope));
                }
                b"if_statement" | b"elif_clause" => {
                    if let Some(imports) = imports.as_deref_mut() {
                        if n.field(b"condition")
                            .is_some_and(|c| self.typing_guard(scope, c, imports))
                        {
                            imports.guards.insert(n.start());
                        }
                    }
                }
                b"function_definition" | b"lambda" => {
                    let Some(body) = n.field(b"body") else {
                        continue;
                    };
                    let mut header = scope;
                    let mut id = owner;
                    let mut definition = None;
                    let name = n.field(b"name");
                    if let Some(name) = name {
                        self.bind(scope, self.text(name), body.start(), Binding::Other);
                    }
                    // Import-site collection needs the lexical frame and
                    // parameters, but runs before symbol ownership exists.
                    if let Some(name) = name.filter(|_| imports.is_none()) {
                        let name_range = name.start()..name.end();
                        let name = self.text(name);
                        let line = unsafe { ts_node_start_point(n).row } as usize + 1;
                        let Some(f) = self
                            .symbols
                            .iter()
                            .filter(|s| {
                                matches!(s.kind.as_str(), "function" | "method")
                                    && s.name == name
                                    && s.relation_start() <= line
                                    && line <= s.end_line
                            })
                            .min_by_key(|s| s.end_line - s.relation_start())
                        else {
                            continue;
                        };
                        id = &f.id;
                        // Only a surrounding callable already scans this
                        // header. A module-level class supplies the lexical
                        // bindings for defaults, but the method owns the call.
                        if !owner.is_empty()
                            && self.frames[self.parent(scope)].kind == Kind::Function
                            && owner != id
                        {
                            self.nested_bodies.insert(
                                id.to_owned(),
                                NestedDefinition {
                                    name: name_range,
                                    body: body.start()..body.end(),
                                },
                            );
                        } else {
                            header = self.child(scope, Kind::Header, id);
                        }
                        definition = Some((f, n, header));
                    }
                    let child = self.child(self.parent(scope), Kind::Function, id);
                    self.frames[child].definition = definition;
                    // A lambda's expression is its return value in the child
                    // scope, where its own parameters may shadow outer names.
                    if n.ty() == b"lambda"
                        && imports.is_none()
                        && !annotation.contains(&body.start())
                    {
                        self.collect_value(child, body);
                    }
                    self.targets(child, n.field(b"parameters"), 0, false);
                    // Only nested writes to a captured self can invalidate
                    // an enclosing method's receiver type.
                    self.frames[child].attribute_owner = if self.frames[child].method().is_some() {
                        Some(child)
                    } else {
                        self.frames[scope].attribute_owner
                    };
                    todo.push((body, child));
                    for part in children
                        .into_iter()
                        .rev()
                        .filter(|c| c.start() != body.start())
                    {
                        todo.push((part, header))
                    }
                    continue;
                }
                b"decorated_definition"
                    if imports.is_none()
                        && children.iter().any(|c| c.ty() == b"class_definition") =>
                {
                    // A function already scans decorator expressions on local
                    // classes. Bare decorators still need a synthetic call.
                    let local = self.frames[self.parent(scope)].kind == Kind::Function;
                    let Some(definition) = n.child(b"class_definition") else {
                        continue;
                    };
                    if let Some(class) = self
                        .symbols
                        .iter()
                        .find(|s| s.kind == "class" && s.source_start_byte == definition.start())
                    {
                        let header = self.child(scope, Kind::Header, &class.id);
                        let mut code = String::new();
                        for decorator in children.into_iter().filter(|c| c.ty() == b"decorator") {
                            let Some(expr) = decorator.children().first().copied() else {
                                continue;
                            };
                            if local && !matches!(expr.ty(), b"identifier" | b"attribute") {
                                todo.push((expr, scope));
                                continue;
                            }
                            code.push_str(self.text(expr));
                            if matches!(expr.ty(), b"identifier" | b"attribute") {
                                code.push_str("()");
                                if expr.ty() == b"identifier" {
                                    self.calls.push((header, self.text(expr), expr.start()));
                                }
                            } else {
                                todo.push((expr, header));
                            }
                            code.push('\n');
                        }
                        self.class_bodies.insert(class.id.clone(), code);
                    }
                    todo.push((definition, scope));
                    continue;
                }
                b"class_definition" => {
                    // Local class bodies execute in the surrounding callable.
                    // Keep their lexical frame, but do not scan their calls twice.
                    let symbol = if self.frames[self.parent(scope)].kind == Kind::Function {
                        None
                    } else {
                        self.symbols
                            .iter()
                            .find(|s| s.kind == "class" && s.source_start_byte == n.start())
                    };
                    let child = self.child(scope, Kind::Class, symbol.map_or(owner, |s| &s.id));
                    self.frames[child].class_body = symbol.is_some();
                    self.frames[child].conditional_class =
                        n.start() < self.frames[scope].conditional_end;
                    if let Some(name) = n.field(b"name") {
                        let line = unsafe { ts_node_start_point(n).row } as usize + 1;
                        self.bind(scope, self.text(name), n.start(), Binding::Class(line));
                        self.frames[child].class_line = line;
                        self.frames[child].class_name = Some((self.text(name), n.start()));
                    }
                    todo.extend(children.into_iter().rev().map(|n| (n, child)));
                    continue;
                }
                b"list_comprehension"
                | b"set_comprehension"
                | b"dictionary_comprehension"
                | b"generator_expression" => {
                    let child = self.child(self.parent(scope), Kind::Comprehension, owner);
                    self.frames[child].class_body = self.frames[scope].class_body;
                    self.frames[child].attribute_owner = self.frames[scope].attribute_owner;
                    let mut first = true;
                    for part in children {
                        if part.ty() == b"for_in_clause" {
                            if let Some(iter) = part.field(b"right") {
                                todo.push((iter, if first { scope } else { child }))
                            }
                            self.targets(child, part.field(b"left"), 0, false);
                            first = false;
                        } else {
                            todo.push((part, child))
                        }
                    }
                    continue;
                }
                b"call" => {
                    if let Some(imports) = imports.as_deref_mut() {
                        imports.calls.push((scope, n));
                        todo.extend(children.into_iter().rev().map(|child| (child, scope)));
                        continue;
                    }
                    // Only collect callee expressions in the class scope. A
                    // textual class-body scan would also pick up nested methods.
                    if self.frames[scope].class_body {
                        if let Some(callee) = n
                            .field(b"function")
                            .filter(|c| matches!(c.ty(), b"identifier" | b"attribute"))
                        {
                            let name = self.text(callee);
                            let calls = self.class_bodies.entry(owner.to_owned()).or_default();
                            calls.push_str(name);
                            calls.push_str("()\n");
                        }
                    }
                    if self.frames[scope].method().is_some() {
                        self.frames[scope].attributes.push((n, scope));
                    }
                    if let Some(f) = n.field(b"function") {
                        match f.ty() {
                            b"identifier" => self.calls.push((scope, self.text(f), f.start())),
                            b"attribute" => {
                                if let Some((alias, method)) = self.rebound_selector(scope, f) {
                                    self.rebound_modules
                                        .entry(owner.to_owned())
                                        .or_default()
                                        .entry(alias.to_owned())
                                        .or_default()
                                        .insert(method.to_owned());
                                }
                                if let Some(object) =
                                    f.field(b"object").filter(|o| o.ty() == b"identifier")
                                {
                                    if let Some(member) = f.field(b"attribute") {
                                        self.selectors.push((
                                            scope,
                                            self.text(object),
                                            self.text(member),
                                            object.start(),
                                            n.field(b"arguments").map(Node::start),
                                        ));
                                    }
                                    if let Some(args) = n.field(b"arguments") {
                                        self.receivers.push((
                                            scope,
                                            self.text(object),
                                            args.start(),
                                        ));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                b"assignment" | b"augmented_assignment" => {
                    let at = if n.field(b"type").is_some() && n.field(b"right").is_none() {
                        usize::MAX
                    } else {
                        n.end()
                    };
                    if let (Some(imports), Some(left), Some(rhs)) =
                        (imports.as_deref_mut(), n.field(b"left"), n.field(b"right"))
                    {
                        if left.ty() == b"identifier" && n.ty() == b"assignment" {
                            imports.assignments.insert(at, (scope, rhs));
                        }
                        if left.ty() == b"attribute"
                            && left
                                .field(b"attribute")
                                .is_some_and(|a| self.text(a) == "TYPE_CHECKING")
                            && matches!(self.frames[scope].kind, Kind::Module | Kind::Class)
                        {
                            if let Some(obj) =
                                left.field(b"object").filter(|n| n.ty() == b"identifier")
                            {
                                if let Some(Binding::Module(
                                    module @ ("typing" | "typing_extensions"),
                                )) = self
                                    .binding(scope, self.text(obj), obj.start(), false, None)
                                    .0
                                {
                                    imports.overwritten.entry(module).or_insert(at);
                                }
                            }
                        }
                    }
                    if n.ty() == b"assignment"
                        && at != usize::MAX
                        && self.frames[scope].method().is_some()
                        && n.field(b"left").and_then(|l| self.self_field(l)).is_some()
                    {
                        self.frames[scope].attributes.push((n, scope));
                    } else {
                        let instance = self.constructor(scope, n.field(b"right"));
                        if let (Some(left), Some(ty)) = (
                            n.field(b"left")
                                .filter(|l| l.ty() == b"identifier" && n.ty() == b"assignment"),
                            instance,
                        ) {
                            self.bind(scope, self.text(left), at, Binding::Instance(self.text(ty)));
                        } else {
                            self.targets(scope, n.field(b"left"), at, false);
                        }
                    }
                }
                b"named_expression" => {
                    let mut ambient = scope;
                    while self.frames[ambient].kind == Kind::Comprehension {
                        let Some(parent) = self.frames[ambient].parent else {
                            break;
                        };
                        ambient = parent;
                    }
                    let target = n.field(b"name").or_else(|| children.first().copied());
                    if let (Some(left), Some(ty)) = (
                        target.filter(|l| l.ty() == b"identifier"),
                        self.constructor(scope, n.field(b"value")),
                    ) {
                        self.bind(
                            ambient,
                            self.text(left),
                            n.end(),
                            Binding::Instance(self.text(ty)),
                        );
                    } else {
                        self.targets(ambient, target, n.end(), false);
                    }
                }
                b"for_statement" => self.targets(
                    scope,
                    n.field(b"left"),
                    n.field(b"body").map_or(n.start(), Node::start),
                    false,
                ),
                b"with_item" | b"except_clause" | b"except_group_clause" => {
                    if let Some(alias) = children
                        .iter()
                        .find(|c| c.ty() == b"as_pattern")
                        .and_then(|c| c.field(b"alias"))
                    {
                        self.targets(scope, Some(alias), alias.start(), false)
                    }
                }
                b"delete_statement" => {
                    self.targets(scope, children.first().copied(), n.start(), false)
                }
                b"case_clause" => {
                    for &pat in children.iter().filter(|c| c.ty() == b"case_pattern") {
                        self.targets(scope, Some(pat), pat.end(), true)
                    }
                }
                b"import_statement" | b"import_from_statement" => self.imports(scope, n),
                b"global_statement" | b"nonlocal_statement" => {
                    for &part in &children {
                        let name = self.text(part);
                        if n.ty() == b"global_statement" {
                            self.frames[scope].globals.insert(name);
                        } else {
                            self.frames[scope].nonlocals.insert(name);
                        }
                    }
                }
                _ => {}
            }
            todo.extend(children.into_iter().rev().map(|child| (child, scope)));
        }
    }
}

fn star_imports(imports: &ModuleImports) -> Vec<(usize, String)> {
    imports
        .imports
        .iter()
        .filter_map(|(module, names, at)| names.is_none().then(|| (*at, module.clone())))
        .collect()
}
