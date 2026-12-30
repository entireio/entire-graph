//! Resolve HDL references only against HDL definitions. Reuse the token view
//! on both fresh and cached symbols so an overlay sees the same call sites.
use super::*;
use crate::syntax::verilog::{
    identifier, instance_list, interface_declaration, tokens, PortScope, Token,
};

// Members do not introduce lexical scopes. Calls in port defaults,
// parameter overrides and connections still belong to the design unit.
fn declarations(file: &File) -> impl Iterator<Item = &Symbol> {
    file.symbols
        .iter()
        .filter(|s| !matches!(s.kind.as_str(), "port" | "instance"))
}

fn unique<'a>(mut candidates: impl Iterator<Item = &'a Symbol>) -> Option<&'a Symbol> {
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Import<'a> {
    Explicit(&'a str),
    Wildcard(&'a str),
    Include(&'a str),
    DataType(&'a str),
    UnknownWildcard,
}

#[derive(Clone, Copy)]
struct Binding<'a> {
    depth: usize,
    // Missing or conflicting explicit imports still shadow outer names.
    package: Option<&'a str>,
}

#[derive(PartialEq)]
enum Block {
    Begin,
    Fork,
}

#[derive(Default)]
struct Scope<'a> {
    // Keep only the innermost binding for each key. Lookups probe the name
    // and the candidate owners directly, independent of block nesting.
    imports: HashMap<Import<'a>, Binding<'a>>,
    undo: Vec<(Import<'a>, Option<Binding<'a>>)>,
    blocks: Vec<(Block, usize)>,
    port_scope: PortScope,
    base_class: Option<&'a str>,
    cases: usize,
    conditionals: usize,
    instances: HashMap<&'a str, &'a str>,
    instance_names: HashSet<usize>,
    constructs: HashMap<usize, &'a Symbol>,
}

impl<'a> Scope<'a> {
    fn bind(&mut self, key: Import<'a>, package: Option<&'a str>) {
        let depth = self.blocks.len();
        if let Some(previous) = self.imports.get_mut(&key).filter(|b| b.depth == depth) {
            if previous.package != package {
                previous.package = None;
            }
            return;
        }
        let previous = self.imports.insert(key, Binding { depth, package });
        if depth != 0 {
            self.undo.push((key, previous));
        }
    }

    fn close_block(&mut self, kind: Block) {
        let Some((_, mark)) = self.blocks.pop_if(|(top, _)| *top == kind) else {
            return;
        };
        for (key, previous) in self.undo.drain(mark..) {
            if let Some(binding) = previous {
                self.imports.insert(key, binding);
            } else {
                self.imports.remove(&key);
            }
        }
    }
}

// Prefer local declarations and explicit imports to wildcard imports. An
// ambiguous match in an inner scope still shadows names in outer scopes.
impl<'a> Index<'a> {
    fn visible(
        &self,
        name: &str,
        candidates: impl Iterator<Item = &'a Symbol> + Clone,
        file: &File,
        scopes: &[Scope],
        owners: &[&Symbol],
        allow_global: bool,
    ) -> Option<&'a Symbol> {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum Priority {
            Wildcard,
            Include,
            Explicit,
            Local,
        }
        for (level, scope) in scopes.iter().enumerate().rev() {
            let container = level.checked_sub(1).map_or("", |n| owners[n].id.as_str());
            let explicit = scope.imports.get(&Import::Explicit(name));
            let mut best = None;
            let mut target = None;
            for candidate in candidates.clone() {
                let parent = self.parent(candidate);
                // Local definitions in this declaration beat its own imports.
                // Nested imports beat both. Includes win wildcard ties.
                let rank = if parent == container && (level > 0 || candidate.file_path == file.path)
                {
                    (0, Priority::Local)
                } else if parent.is_empty() {
                    let Some(binding) = scope.imports.get(&Import::Include(&candidate.file_path))
                    else {
                        continue;
                    };
                    (binding.depth, Priority::Include)
                } else {
                    let Some(binding) = scope.imports.get(&Import::Wildcard(parent)) else {
                        continue;
                    };
                    (binding.depth, Priority::Wildcard)
                };
                if Some(rank) > best {
                    best = Some(rank);
                    target = Some(candidate);
                } else if Some(rank) == best {
                    target = None;
                }
            }
            if let Some(binding) = explicit {
                if Some((binding.depth, Priority::Explicit)) > best {
                    let package = binding.package?;
                    return unique(candidates.clone().filter(|s| self.parent(s) == package));
                }
            }
            if best.is_some() {
                return target;
            }
            // An out-of-class definition has a semantic parent that is
            // absent from the lexical stack. Consult it before file scope.
            if let Some(owner) = level.checked_sub(1).map(|n| owners[n]) {
                let parent = self.parent(owner);
                if !parent.is_empty() && (level == 1 || owners[level - 2].id != parent) {
                    let mut members = candidates
                        .clone()
                        .filter(|s| self.parent(s) == parent)
                        .peekable();
                    if members.peek().is_some() {
                        return unique(members);
                    }
                }
            }
        }
        if allow_global {
            unique(candidates.filter(|s| self.parent(s).is_empty()))
        } else {
            None
        }
    }
}

// Only the outer declarator names the type. Skip packed dimensions, struct
// fields, enum members and expressions using the lexer's paired delimiters.
fn typedef_name<'a>(ts: &[Token<'a>], mut i: usize) -> Option<&'a str> {
    let mut name = None;
    i += 1;
    while let Some(t) = ts.get(i) {
        if t.text == ";" {
            return name;
        }
        if identifier(t.text) {
            name = Some(t.text);
        }
        i = t.after;
    }
    None
}

// A single type keyword may declare several parameters. Skip balanced
// defaults so their internal commas cannot introduce another name.
fn type_parameters<'a>(ts: &[Token<'a>], keyword: usize, mut bind: impl FnMut(&'a str)) {
    // The parameter keyword is optional inside a #(...) list.
    match &ts[..keyword] {
        [.., prev] if matches!(prev.text, "parameter" | "localparam" | ",") => {}
        [.., hash, open] if hash.text == "#" && open.text == "(" => {}
        _ => return,
    }
    let mut i = keyword + 1;
    while let (Some(name), Some(next)) = (ts.get(i), ts.get(i + 1)) {
        if !identifier(name.text) || !matches!(next.text, "=" | "," | ")" | ";") {
            break;
        }
        bind(name.text);
        i += 1;
        while let Some(t) = ts.get(i) {
            if matches!(t.text, "," | ")" | ";") {
                break;
            }
            i = t.after;
        }
        if !ts.get(i).is_some_and(|t| t.text == ",") {
            break;
        }
        i += 1;
    }
}

// Types in a package or included file can shadow a design unit. A
// declaration inside a nested class, task or function is not exported.
fn exported_types<'a>(file: &'a File, package: Option<&Symbol>) -> HashSet<&'a str> {
    let (start, end, owner) = package.map_or((0, file.content.len(), ""), |p| {
        (p.source_start_byte, p.source_end_byte, p.id.as_str())
    });
    let Some(src) = file.content.get(start..end) else {
        return HashSet::new();
    };
    let mut children = declarations(file)
        .filter(|s| s.container_id == owner)
        .peekable();
    let (ts, _) = tokens(src);
    let mut names: HashSet<_> = declarations(file)
        .filter(|s| s.container_id == owner && s.kind == "class")
        .map(|s| s.name.as_str())
        .collect();
    for (i, t) in ts
        .iter()
        .enumerate()
        .filter(|(_, t)| matches!(t.text, "typedef" | "type"))
    {
        let offset = start + t.start;
        while children.next_if(|s| s.source_end_byte <= offset).is_some() {}
        if children
            .peek()
            .is_some_and(|s| s.source_start_byte <= offset)
        {
            continue;
        }
        if t.text == "type" {
            type_parameters(&ts, i, |name| {
                names.insert(name);
            });
        } else if let Some(name) = typedef_name(&ts, i) {
            names.insert(name);
        }
    }
    names
}

struct Index<'a> {
    files: HashMap<&'a str, &'a File>,
    names: ByName<'a>,
    parents: HashMap<&'a str, &'a str>,
    exported_types: HashMap<&'a str, HashSet<&'a str>>,
}

impl<'a> Index<'a> {
    fn parent<'s>(&'s self, s: &'s Symbol) -> &'s str {
        self.parents
            .get(s.id.as_str())
            .copied()
            .unwrap_or(s.container_id.as_str())
    }

    fn include(&self, file: &File, token: &str) -> Option<&'a File> {
        let path = token.strip_prefix('"')?.strip_suffix('"')?;
        let rel = modules::clean(directory(&file.path), path);
        self.files
            .get(rel.as_str())
            .or_else(|| self.files.get(path))
            .copied()
    }

    // File-local symbol records are cacheable without the included files.
    // Bind extern definitions to classes in their visible headers only in
    // the resolution index, retaining the emitted declaration IDs.
    fn bind_externs(&mut self, file: &'a File) {
        let mut pending = file
            .symbols
            .iter()
            .filter(|s| {
                s.container_id.is_empty()
                    && matches!(s.kind.as_str(), "function" | "task")
                    && !s.name.contains('\\')
                    && s.name.contains('.')
            })
            .peekable();
        if pending.peek().is_none() {
            return;
        }
        let (ts, _) = tokens(&file.content);
        let mut includes = ts.windows(2).filter(|w| w[0].text == "`include").peekable();
        let mut classes: HashMap<&str, Option<&Symbol>> = HashMap::new();
        let mut seen = HashSet::new();
        for s in pending {
            while let Some(pair) = includes.next_if(|w| w[0].start < s.source_start_byte) {
                let Some(header) = self.include(file, pair[1].text) else {
                    continue;
                };
                if !seen.insert(header.path.as_str()) {
                    continue;
                }
                for class in header
                    .symbols
                    .iter()
                    .filter(|s| s.kind == "class" && s.container_id.is_empty())
                {
                    classes
                        .entry(&class.name)
                        .and_modify(|slot| *slot = None)
                        .or_insert(Some(class));
                }
            }
            let Some((owner, method)) = s.name.rsplit_once('.') else {
                continue;
            };
            if let Some(Some(class)) = classes.get(owner) {
                self.parents.insert(&s.id, &class.id);
                self.names.entry(method).or_default().push(s);
            }
        }
    }

    fn top(&self, name: &str, kinds: &[&str]) -> Option<&'a Symbol> {
        unique(
            self.names
                .get(name)?
                .iter()
                .copied()
                .filter(|s| s.container_id.is_empty() && kinds.contains(&s.kind.as_str())),
        )
    }

    fn design_unit(&self, name: &str, owner: &str) -> Option<&'a Symbol> {
        let units = self
            .names
            .get(name)?
            .iter()
            .copied()
            .filter(|s| matches!(s.kind.as_str(), "module" | "interface" | "primitive"));
        // Search the enclosing design units from nearest to outermost.
        // Even an ambiguous local declaration hides a global namesake.
        let mut scope = owner;
        loop {
            let mut local = units.clone().filter(|s| s.container_id == scope).peekable();
            if local.peek().is_some() || scope.is_empty() {
                return unique(local);
            }
            scope = self.parents.get(scope).copied().unwrap_or_default();
        }
    }

    // Resolve only parsed declarations. Their container identifies the scope
    // even for forward references or declarations restored from an overlay.
    fn instances(&self, file: &'a File, ts: &[Token<'a>]) -> HashMap<&'a str, Scope<'a>> {
        let mut scopes = HashMap::<&str, Scope>::new();
        let mut declarations = file
            .symbols
            .iter()
            .filter(|s| s.kind == "instance")
            .peekable();
        for (i, t) in ts.iter().enumerate() {
            if !declarations
                .peek()
                .is_some_and(|s| s.source_start_byte == t.start)
            {
                continue;
            }
            let Some(instance) = declarations.next() else {
                break;
            };
            // Only the first member of a group starts at its type token.
            let Some(group) = instance_list(ts, i, &file.language) else {
                continue;
            };
            let scope = scopes.entry(&instance.container_id).or_default();
            let target = self.design_unit(t.text, &instance.container_id);
            for (n, _) in group {
                scope.instance_names.insert(ts[n].start);
                if let Some(target) = target {
                    scope.instances.insert(ts[n].text, &target.id);
                }
            }
            if let Some(target) = target {
                scope.constructs.insert(t.start, target);
            }
        }
        scopes
    }

    fn interface_port(&self, file: &File, port: &Symbol, scopes: &[Scope]) -> Option<Relation> {
        let (ty, _) = port.signature_types.as_deref()?;
        // A package item shadows a design unit, even when the imported
        // typedef itself has no symbol or its package is unresolved.
        if scopes.iter().any(|s| {
            s.imports.contains_key(&Import::Explicit(ty))
                || s.imports.contains_key(&Import::DataType(ty))
                || s.imports.contains_key(&Import::UnknownWildcard)
        }) {
            return None;
        }
        let target = self
            .design_unit(ty, &port.container_id)
            .filter(|s| s.kind == "interface")?;
        Some(Relation {
            from_id: port.id.clone(),
            to_id: target.id.clone(),
            kind: "USES_TYPE".into(),
            confidence: 1.,
            reason: "SystemVerilog interface port".into(),
            relation_scope: "module".into(),
            resolution: "exact".into(),
            target_kind: "symbol".into(),
            evidence: vec![Evidence::new(
                "source",
                &file.path,
                port.start_line,
                port.end_line,
                ty,
            )],
            ..Default::default()
        })
    }

    fn bind_types(&mut self, scope: &mut Scope<'a>, file: &'a File, package: Option<&'a Symbol>) {
        let id = package.map_or(file.id.as_str(), |p| p.id.as_str());
        let names = self
            .exported_types
            .entry(id)
            .or_insert_with(|| exported_types(file, package));
        for &name in names.iter() {
            scope.bind(Import::DataType(name), None);
        }
    }

    fn scan(&mut self, file: &'a File, full: bool, emit: &mut dyn FnMut(Relation)) {
        let (ts, _) = tokens(&file.content);
        let word = |i: usize| ts.get(i).map_or("", |t| t.text);
        let hierarchical = crate::next::use_family(&file.language);
        let mut bindings = self.instances(file, &ts);
        let mut scopes = vec![Scope::default()];
        let mut owners = Vec::<&Symbol>::new();
        let mut declarations = declarations(file).peekable();
        let mut ports = file
            .symbols
            .iter()
            .filter(|s| {
                full && file.language == "SystemVerilog"
                    && s.kind == "port"
                    && s.signature_types.is_some()
            })
            .peekable();
        let mut aliases = HashMap::<(&str, &str), Vec<&Symbol>>::new();
        let check_types = ports.peek().is_some();
        let mut header = false;
        let mut default_end = 0;
        let mut case_label = false;
        let mut group_end = 0;
        let mut i = 0;
        while i < ts.len() {
            let token = ts[i];
            let name = token.text;
            let prev = word(i.wrapping_sub(1));
            let next = word(i + 1);
            let before = word(i.wrapping_sub(2));
            while owners
                .last()
                .is_some_and(|s| s.source_end_byte <= token.start)
            {
                owners.pop();
                scopes.pop();
            }
            if declarations
                .peek()
                .is_some_and(|s| s.source_start_byte == token.start)
            {
                let Some(owner) = declarations.next() else {
                    break;
                };
                if check_types && owner.kind == "class" {
                    if let Some(scope) = scopes.last_mut() {
                        scope.bind(Import::DataType(&owner.name), None);
                    }
                }
                scopes.push(bindings.remove(owner.id.as_str()).unwrap_or_default());
                owners.push(owner);
                header = true;
            }
            // Use the imports visible at the declaration, including imports
            // between the module name and the port list.
            while let Some(port) = ports.next_if(|p| p.source_start_byte <= token.start) {
                if let Some((_, signal)) = port
                    .signature_types
                    .as_deref()
                    .filter(|(_, s)| !s.is_empty())
                {
                    aliases
                        .entry((&port.container_id, signal))
                        .or_default()
                        .push(port);
                } else if let Some(edge) = self.interface_port(file, port, &scopes) {
                    emit(edge);
                }
            }
            // .External(internal) is owned at its header position but its
            // interface type is visible only at the body declaration.
            if !aliases.is_empty()
                && i >= group_end
                && scopes
                    .last_mut()
                    .is_some_and(|s| s.port_scope.at_module_level(&ts, i))
            {
                if let (Some(owner), Some(signals)) = (owners.last(), interface_declaration(&ts, i))
                {
                    for signal in signals {
                        if let Some(group) = aliases.remove(&(owner.id.as_str(), signal)) {
                            for port in group {
                                if let Some(edge) = self.interface_port(file, port, &scopes) {
                                    emit(edge);
                                }
                            }
                        }
                    }
                }
            }
            // Prototypes have no body symbol to enter. Only default values
            // in an argument list can contribute calls to the current owner.
            if matches!(name, "function" | "task") {
                header = true;
            }
            // Bound a header default by the next top-level separator.
            // Jump over paired tokens here but visit their calls in the scan.
            if header && name == "=" && i >= default_end {
                default_end = i + 1;
                while let Some(t) = ts.get(default_end) {
                    if matches!(t.text, "," | ")" | ";" | "]" | "}") {
                        break;
                    }
                    default_end = t.after;
                }
            }
            let owner = owners.last().copied();
            let from = owner.map_or(&file.id, |s| &s.id);
            let mut edge = |kind: &str, to: &str, target: &str, reason: &str| {
                emit(Relation {
                    from_id: from.clone(),
                    to_id: to.into(),
                    kind: kind.into(),
                    confidence: 1.,
                    reason: reason.into(),
                    relation_scope: "module".into(),
                    resolution: if kind == "IMPORTS" {
                        "import_resolved"
                    } else {
                        "exact"
                    }
                    .into(),
                    target_kind: target.into(),
                    evidence: vec![Evidence::new(
                        "source", &file.path, token.line, token.line, name,
                    )],
                    ..Default::default()
                });
            };
            i += 1;
            let Some(scope) = scopes.last_mut() else {
                continue;
            };
            let after_case_label = case_label;
            case_label = false;
            // The lexer already paired (), [] and {}. Their internal ranges,
            // assignment patterns and ternaries cannot delimit a case item.
            group_end = group_end.max(token.after);
            match name {
                ":" | "?" | "default" if i < group_end => {}
                "case" | "casez" | "casex" | "randcase" => scope.cases += 1,
                "endcase" => scope.cases = scope.cases.saturating_sub(1),
                // A conditional expression also uses a colon. Its false
                // operand is a value, not a bare task statement.
                "?" if scope.cases > 0 => scope.conditionals += 1,
                ":" if scope.conditionals > 0 => scope.conditionals -= 1,
                ":" if scope.cases > 0 => case_label = true,
                "default" if scope.cases > 0 => case_label = true,
                "begin" => scope.blocks.push((Block::Begin, scope.undo.len())),
                "fork" if matches!(prev, "disable" | "wait") => continue,
                "fork" => scope.blocks.push((Block::Fork, scope.undo.len())),
                "end" => scope.close_block(Block::Begin),
                "join" | "join_any" | "join_none" => scope.close_block(Block::Fork),
                ";" => {
                    header = false;
                    scope.conditionals = 0;
                }
                _ => {}
            }
            if check_types && name == "type" {
                type_parameters(&ts, i - 1, |ty| scope.bind(Import::DataType(ty), None));
            } else if check_types && name == "typedef" {
                if let Some(ty) = typedef_name(&ts, i - 1) {
                    scope.bind(Import::DataType(ty), None);
                }
            }
            if name == "`include" {
                if let Some(f) = self.include(file, next) {
                    scope.bind(Import::Include(&f.path), None);
                    if check_types {
                        self.bind_types(scope, f, None);
                    }
                    edge("IMPORTS", &f.id, "file", "Verilog include resolved by path");
                }
                continue;
            }
            if name == "import" {
                while identifier(word(i)) && word(i + 1) == "::" {
                    let package = self.top(word(i), &["package"]);
                    let item = word(i + 2);
                    if let Some(pkg) = package {
                        edge("IMPORTS", &pkg.id, "symbol", "SystemVerilog package import");
                        if item == "*" {
                            scope.bind(Import::Wildcard(&pkg.id), None);
                            if check_types {
                                if let Some(&source) = self.files.get(&*pkg.file_path) {
                                    self.bind_types(scope, source, Some(pkg));
                                }
                            }
                        }
                    } else if check_types && item == "*" {
                        scope.bind(Import::UnknownWildcard, None);
                    }
                    if identifier(item) {
                        let id = package.map(|pkg| pkg.id.as_str());
                        scope.bind(Import::Explicit(item), id);
                    }
                    i += 3;
                    if word(i) != "," {
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            let Some(owner) = owner else { continue };
            if !identifier(name) || next == "::" {
                continue;
            }
            let mut first = i - 1;
            while first >= 2 && word(first - 1) == "::" {
                first -= 2;
            }
            let extends = word(first.wrapping_sub(1)) == "extends";
            if header && !extends && (i > default_end || next != "(") {
                continue;
            }
            // Skip only the instance identifier. Parameter and port
            // expressions can contain calls, even to the same spelling.
            if scope.instance_names.contains(&token.start) {
                continue;
            }
            if let Some(target) = scope.constructs.get(&token.start) {
                edge(
                    "CONSTRUCTS",
                    &target.id,
                    "symbol",
                    "HDL module or interface instantiation",
                );
            }
            // Parenthesized controls end at ')'. Simple delay and event
            // controls put one value token between the marker and task.
            let timed = matches!(before, "#" | "@")
                && (identifier(prev)
                    || prev.starts_with(|c: char| c.is_ascii_digit())
                    || prev == "*");
            let named_block = before == ":" && matches!(word(i.wrapping_sub(4)), "begin" | "fork");
            let bare = next == ";"
                && (hierarchical && matches!(prev, "." | "::")
                    || timed
                    || named_block
                    || after_case_label
                    || matches!(
                        prev,
                        ";" | "begin"
                            | "initial"
                            | "else"
                            | ")"
                            | "::"
                            | "."
                            | "always"
                            | "always_comb"
                            | "always_ff"
                            | "always_latch"
                            | "forever"
                            | "fork"
                            | "final"
                            | "do"
                            | "end"
                            | "endcase"
                            | "join"
                            | "join_any"
                            | "join_none"
                    ));
            if !extends && next != "(" && !bare {
                continue;
            }
            let Some(candidates) = self.names.get(name) else {
                continue;
            };
            let matches = || {
                candidates.iter().copied().filter(|s| {
                    if extends {
                        s.kind == "class"
                    } else {
                        s.kind == "task" || !bare && s.kind == "function"
                    }
                })
            };
            let target = if matches!(prev, "::" | ".") {
                // Instance bindings are local to the lexical scope. The b
                // in a.b.tick is a member of a, never the caller's local b.
                let qualifier = word(i.wrapping_sub(4));
                if qualifier == "." || qualifier == "::" && prev != "::" {
                    continue;
                }
                let receiver = match (prev, before) {
                    ("::", _) => {
                        let mut pos = first;
                        if word(pos.wrapping_sub(1)) == "." {
                            continue;
                        }
                        // Resolve only the first qualifier lexically. Every
                        // later qualifier must belong to the selected scope.
                        let Some(roots) = self.names.get(word(pos)) else {
                            continue;
                        };
                        let mut owner = self.visible(
                            word(pos),
                            roots
                                .iter()
                                .copied()
                                .filter(|s| matches!(s.kind.as_str(), "package" | "class")),
                            file,
                            &scopes,
                            &owners,
                            true,
                        );
                        while owner.is_some() && pos < i.saturating_sub(3) {
                            pos += 2;
                            owner =
                                owner.and_then(|parent| {
                                    unique(self.names.get(word(pos))?.iter().copied().filter(|s| {
                                        s.kind == "class" && self.parent(s) == parent.id
                                    }))
                                });
                        }
                        owner.map(|s| s.id.as_str())
                    }
                    // The innermost class owns super, even when its base is
                    // unresolved. Never borrow a surrounding class's base.
                    (".", "super") if hierarchical && file.language == "SystemVerilog" => owners
                        .iter()
                        .rposition(|s| s.kind == "class")
                        .and_then(|n| scopes[n + 1].base_class),
                    (".", "this") => owners
                        .iter()
                        .rev()
                        .find(|s| s.kind == "class")
                        .map(|s| s.id.as_str())
                        .or_else(|| (!self.parent(owner).is_empty()).then_some(self.parent(owner))),
                    _ => scopes
                        .iter()
                        .rev()
                        .find_map(|scope| scope.instances.get(before).copied())
                        .or_else(|| {
                            // A hierarchical task enable can start with the
                            // enclosing module name, including from a task.
                            // Never search unrelated roots by their spelling.
                            owners
                                .iter()
                                .rev()
                                .find(|s| matches!(s.kind.as_str(), "module" | "interface"))
                                .filter(|s| hierarchical && s.name == before)
                                .map(|s| s.id.as_str())
                        }),
                };
                receiver.and_then(|id| unique(matches().filter(|s| self.parent(s) == id)))
            } else {
                self.visible(name, matches(), file, &scopes, &owners, extends)
            };
            if let Some(target) = target.filter(|s| !extends || s.id != owner.id) {
                if extends {
                    if owner.kind == "class" {
                        if let Some(class) = scopes.last_mut() {
                            class.base_class = Some(&target.id);
                        }
                    }
                    edge(
                        "EXTENDS",
                        &target.id,
                        "symbol",
                        "SystemVerilog class extends clause",
                    );
                } else {
                    edge(
                        "CALLS",
                        &target.id,
                        "symbol",
                        "HDL function or task invocation",
                    );
                }
            }
        }
    }
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let files = inv
        .files
        .iter()
        .filter(|f| !f.skip && matches!(f.language.as_str(), "Verilog" | "SystemVerilog"));
    let mut index = Index {
        files: HashMap::new(),
        names: HashMap::new(),
        parents: HashMap::new(),
        exported_types: HashMap::new(),
    };
    for f in files.clone() {
        index.files.insert(&f.path, f);
        for s in declarations(f) {
            index.names.entry(&s.name).or_default().push(s);
            if !s.container_id.is_empty() && matches!(s.kind.as_str(), "module" | "interface") {
                index.parents.insert(&s.id, &s.container_id);
            }
        }
    }
    for f in files.clone() {
        index.bind_externs(f);
    }
    for f in files {
        index.scan(f, inv.full, emit);
    }
}

#[test]
fn super_calls_follow_the_resolved_base_not_the_override_or_a_sibling() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "classes.sv".into(),
            language: "SystemVerilog".into(),
            content: br#"
class Parent;
    function new(int n); endfunction
    task work(); endtask
endclass
class Child extends Parent;
    function new(); super.new(42); endfunction
    task work(); super.work(); endtask
endclass
class Unknown extends Missing;
    task work(); super.work(); endtask
endclass
"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut calls = Vec::new();
    resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            calls.push((r.from_id, r.to_id));
        }
    });
    assert_eq!(calls.len(), 2, "{calls:?}");
    for method in ["new", "work"] {
        assert!(
            calls
                .iter()
                .any(|(a, b)| a.ends_with(&format!(":Child.{method}"))
                    && b.ends_with(&format!(":Parent.{method}"))),
            "{calls:?}"
        );
    }
}

#[test]
fn hierarchical_task_enables_need_no_parentheses() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            language: "Verilog".into(),
            path: "path.v".into(),
            content: br#"
module other;
    task tick; endtask
endmodule
module top;
    other child();
    task tick; endtask
    task start;
        top.tick;
        child.tick;
        unknown.tick;
    endtask
    initial top.start;
endmodule"#
                .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty());
    let mut calls = vec![];
    resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            calls.push(r.to_id)
        }
    });
    assert_eq!(calls.len(), 3, "{calls:?}");
    for expected in [":top.start", ":top.tick", ":other.tick"] {
        assert!(calls.iter().any(|s| s.ends_with(expected)), "{calls:?}");
    }
}
