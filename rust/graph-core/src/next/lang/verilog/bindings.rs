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
        let hierarchical = crate::next::registered(&file.language);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn design(language: &str, path: &str, src: &str) -> Inventory {
        let mut inv = Inventory {
            files: vec![File {
                id: path.into(),
                path: path.into(),
                language: language.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv
    }

    #[test]
    fn statements_and_declarations_do_not_turn_into_instances() {
        let mut inv = design(
            "SystemVerilog",
            "top.sv",
            "
            module Cell; endmodule
            module Top(input logic ready);
                task tick(); endtask
                initial do tick(); while (ready);
                default disable iff (!ready);
                covergroup cg(ref int x); endgroup
                checker check_bit(input bit b); endchecker
                initial tick();
                generate case (1) default Cell good(); endcase endgenerate
            endmodule",
        );
        let symbols = &inv.files[0].symbols;
        let instances: Vec<_> = symbols
            .iter()
            .filter(|s| s.kind == "instance")
            .map(|s| s.qualified_name.as_str())
            .collect();
        assert_eq!(instances, ["Top.good"]);
        let names: HashMap<_, _> = symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            let mut builds = Vec::new();
            resolve(&inv, &mut |r| {
                assert_eq!(names[&r.from_id], "Top");
                match r.kind.as_str() {
                    "CALLS" => calls.push((names[&r.to_id], r.evidence[0].start_line)),
                    "CONSTRUCTS" => builds.push(names[&r.to_id]),
                    other => panic!("unexpected edge {other}"),
                }
            });
            assert_eq!(calls, [("Top.tick", 5), ("Top.tick", 9)]);
            assert_eq!(builds, ["Cell"]);
        }
        let v = design(
            "Verilog",
            "legacy.v",
            "
            module Legacy(input clk);
                assert property (@(posedge clk) clk);
                cover sequence (clk);
                Cell property();
                Cell sequence();
            endmodule",
        );
        let instances: Vec<_> = v.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == "instance")
            .map(|s| s.signature.as_str())
            .collect();
        assert_eq!(instances, ["Cell property()", "Cell sequence()"]);
    }

    #[test]
    fn assertion_operators_preserve_function_calls() {
        for item in [
            "property p; not valid(); endproperty",
            "property p; nexttime valid(); endproperty",
            "property p; s_nexttime valid(); endproperty",
            "property p; s_eventually valid(); endproperty",
            "property p; always valid(); endproperty",
            "property p; s_always [1:3] valid(); endproperty",
            "property p; 1 until valid(); endproperty",
            "property p; 1 s_until valid(); endproperty",
            "property p; 1 until_with valid(); endproperty",
            "property p; 1 s_until_with valid(); endproperty",
            "property p; 1 implies valid(); endproperty",
            "property p; 1 iff valid(); endproperty",
            "property p; 1 and valid(); endproperty",
            "property p; 1 or valid(); endproperty",
            "sequence s; 1 and valid(); endsequence",
            "sequence s; 1 or valid(); endsequence",
            "sequence s; 1 intersect valid(); endsequence",
            "sequence s; 1 throughout valid(); endsequence",
            "sequence s; 1 within valid(); endsequence",
            "assert property (not valid());",
            "cover sequence (1 and valid());",
        ] {
            let source = format!(
                "module Top;
                   function bit valid(); return 1; endfunction
                   {item}
                 endmodule"
            );
            let mut inv = design("SystemVerilog", "check.sv", &source);
            let symbols = &inv.files[0].symbols;
            assert!(!symbols.iter().any(|s| s.kind == "instance"), "{item}");
            let names: HashMap<_, _> = symbols
                .iter()
                .map(|s| (&s.id, s.qualified_name.as_str()))
                .collect();
            for full in [false, true] {
                inv.full = full;
                let mut calls = Vec::new();
                resolve(&inv, &mut |r| {
                    assert_eq!(r.kind, "CALLS", "{item}");
                    assert_eq!(r.resolution, "exact", "{item}");
                    calls.push((names[&r.from_id], names[&r.to_id], r.evidence[0].start_line));
                });
                assert_eq!(calls, [("Top", "Top.valid", 3)], "{item}");
            }
        }
    }

    #[test]
    fn assertion_declarations_leave_real_gates_and_instances_intact() {
        let mut inv = design(
            "SystemVerilog",
            "mixed.sv",
            "module Cell; task tick; endtask endmodule
             module Top(input logic a, b);
               not inv(x, a);
               property p(bit v); not missing(v); endproperty : p
               and both(y, a, b);
               sequence s; a or missing(); endsequence : s
               or either(z, a, b);
               assert property (p(a));
               if (1) begin : gen
                 Cell child();
                 initial child.tick();
               end
             endmodule",
        );
        let symbols = &inv.files[0].symbols;
        let instances: Vec<_> = symbols
            .iter()
            .filter(|s| s.kind == "instance")
            .map(|s| s.qualified_name.as_str())
            .collect();
        assert_eq!(
            instances,
            ["Top.inv", "Top.both", "Top.either", "Top.child"]
        );
        let names: HashMap<_, _> = symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut targets = Vec::new();
            resolve(&inv, &mut |r| {
                assert_eq!(names[&r.from_id], "Top");
                assert_eq!(r.resolution, "exact");
                targets.push((r.kind, names[&r.to_id]));
            });
            targets.sort();
            assert_eq!(
                targets,
                [
                    ("CALLS".to_string(), "Cell.tick"),
                    ("CONSTRUCTS".to_string(), "Cell"),
                ]
            );
        }
    }

    #[test]
    fn deferred_header_aliases_belong_to_their_module() {
        let inv = design(
            "Verilog",
            "ports.v",
            "
            module named(.A(a), .B(b), .Mirror(a), other);
                input a; output b; inout other;
            endmodule
            module mixed(.Early(i), .Late(o));
                sub before_ports();
                function integer n; n = 0; endfunction
                output o; input i;
            endmodule",
        );
        let symbols = &inv.files[0].symbols;
        let names: HashMap<_, _> = symbols
            .iter()
            .map(|s| (s.id.as_str(), s.qualified_name.as_str()))
            .collect();
        let ports: Vec<_> = symbols
            .iter()
            .filter(|s| s.kind == "port")
            .map(|s| (names[&*s.container_id], s.name.as_str()))
            .collect();
        assert_eq!(
            ports,
            [
                ("named", "A"),
                ("named", "B"),
                ("named", "Mirror"),
                ("named", "other"),
                ("mixed", "Early"),
                ("mixed", "Late"),
            ]
        );
    }

    #[test]
    fn data_types_and_body_imports_only_shadow_visible_port_types() {
        let mut inv = Inventory {
            full: true,
            files: [
                ("bus.sv", "interface Bus; logic x; modport sink(input x); endinterface"),
                ("pkg.sv", "package p; typedef logic [7:0] Bus; endpackage
                    package q; class Nested; typedef logic Bus; endclass endpackage"),
                ("unit.sv", "typedef struct packed { int x; } Bus;
                    module Unit(Bus word); endmodule"),
                ("data.svh", "typedef logic Bus;"),
                ("inc.sv", "`include \"data.svh\"\nmodule Included(Bus word); endmodule"),
                ("top.sv", "module Directions(input Bus a, output Bus b, inout Bus c, ref Bus d); endmodule
                    module Local(x); typedef logic Bus; Bus x; endmodule
                    module Wild import p::*; (Bus value); endmodule
                    module Unknown import missing::*; (Bus value); endmodule
                    module Aliases(.X(x), .Y(y)); import p::Bus; Bus x, y; endmodule
                    module Plain(x); import p::Bus; Bus x; endmodule
                    module Real(.Source(x), .Other(y), .Mirror(x)); Bus.sink x, y; endmodule
                    module Nested import q::*; (Bus visible); endmodule
                    module Earlier(Bus visible); import p::Bus; endmodule"),
            ].into_iter().map(|(path, src)| File {
                id: path.into(), path: path.into(), language: "SystemVerilog".into(),
                content: src.as_bytes().to_vec(), ..Default::default()
            }).collect(),
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols: Vec<_> = inv.files.iter().flat_map(|f| &f.symbols).collect();
        assert_eq!(symbols.iter().filter(|s| s.kind == "port").count(), 17);
        let names: HashMap<_, _> = symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        let mut links = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "USES_TYPE" {
                assert_eq!(names[&r.to_id], "Bus");
                links.push(names[&r.from_id]);
            }
        });
        links.sort();
        assert_eq!(
            links,
            [
                "Earlier.visible",
                "Nested.visible",
                "Real.Mirror",
                "Real.Other",
                "Real.Source"
            ]
        );
    }

    #[test]
    fn nested_instances_choose_the_nearest_visible_design_unit() {
        let mut inv = design(
            "SystemVerilog",
            "nested.sv",
            "module Leaf; task tick; endtask endmodule
             module Outer;
               Leaf child(); initial child.tick();
               module Leaf; task tick; endtask endmodule
               module Sibling; Leaf child(); endmodule
               module Private; endmodule
               Private hidden();
             endmodule
             module Other;
               module Leaf; endmodule
               Leaf child(); Private unknown();
             endmodule
             module Global; Leaf child(); initial child.tick(); endmodule
             module Ambiguous;
               module Leaf; endmodule
               module Leaf; endmodule
               Leaf unknown();
             endmodule",
        );
        let names: HashMap<_, _> = inv.files[0]
            .symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut builds = Vec::new();
            let mut calls = Vec::new();
            resolve(&inv, &mut |r| {
                let pair = (names[&r.from_id], names[&r.to_id]);
                assert_eq!(r.resolution, "exact");
                match r.kind.as_str() {
                    "CONSTRUCTS" => builds.push(pair),
                    "CALLS" => calls.push(pair),
                    other => panic!("unexpected {other}"),
                }
            });
            builds.sort();
            calls.sort();
            assert_eq!(
                builds,
                [
                    ("Global", "Leaf"),
                    ("Other", "Other.Leaf"),
                    ("Outer", "Outer.Leaf"),
                    ("Outer", "Outer.Private"),
                    ("Outer.Sibling", "Outer.Leaf"),
                ]
            );
            assert_eq!(
                calls,
                [("Global", "Leaf.tick"), ("Outer", "Outer.Leaf.tick")]
            );
        }
    }

    // Check symbols separately so a lost port cannot pass a negative edge test.
    fn check_bus_ports(source: &str, ports: &[&str], bound: &[&str]) {
        let mut inv = design("SystemVerilog", "bus.sv", source);
        inv.full = true;
        let symbols = &inv.files[0].symbols;
        let actual: Vec<_> = symbols
            .iter()
            .filter(|s| s.kind == "port")
            .map(|s| s.qualified_name.as_str())
            .collect();
        assert_eq!(actual, ports, "{source}");
        let names: HashMap<_, _> = symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        let mut links = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "USES_TYPE" {
                assert_eq!(names[&r.to_id], "Bus");
                assert_eq!(r.resolution, "exact");
                links.push(names[&r.from_id]);
            }
        });
        links.sort();
        assert_eq!(links, bound, "{source}");
    }

    #[test]
    fn parameter_types_shadow_interfaces_only_in_their_scope() {
        check_bus_ports(
            "interface Bus; endinterface
             module M #(parameter type Bus = logic)(Bus p, q); endmodule
             module Short #(type Bus = bit)(Bus p); endmodule
             module List #(parameter type T = logic [1:0], Bus = int)(Bus p); endmodule
             module Body(.P(p)); localparam type Bus = logic; Bus p; endmodule
             module Default #(parameter type T = Pair#(int, Bus))(Bus p); endmodule
             module Other #(parameter type T = logic, parameter int W = 1)(Bus p); endmodule
             module Plain(Bus p); endmodule",
            &[
                "M.p",
                "M.q",
                "Short.p",
                "List.p",
                "Body.P",
                "Default.p",
                "Other.p",
                "Plain.p",
            ],
            &["Default.p", "Other.p", "Plain.p"],
        );
    }

    #[test]
    fn wildcard_imports_shadow_only_directly_exported_classes() {
        check_bus_ports(
            "interface Bus; endinterface
             package P; class Bus; endclass endpackage
             package Q; class Widget; class Bus; endclass endclass endpackage
             module Explicit import P::Bus; (Bus p); endmodule
             module Wild import P::*; (Bus p); endmodule
             module Clear import Q::*; (Bus p); endmodule
             module Plain(Bus p); endmodule",
            &["Explicit.p", "Wild.p", "Clear.p", "Plain.p"],
            &["Clear.p", "Plain.p"],
        );
    }

    #[test]
    fn body_interface_ports_follow_tasks_functions_and_end_labels() {
        check_bus_ports(
            "interface Bus; endinterface
             module A(p); task t; endtask Bus p; endmodule
             module B(.P(p)); function int f; f = 1; endfunction Bus p; endmodule
             module C(.P(p)); task t; endtask : t (* keep *) Bus p; endmodule
             module D(p); function void f(); endfunction : f Bus p; endmodule
             module E(p); task t; endtask wire w; Bus p; endmodule",
            &["A.p", "B.P", "C.P", "D.p", "E.p"],
            &["A.p", "B.P", "C.P", "D.p", "E.p"],
        );
    }

    #[test]
    fn body_interface_ports_follow_complete_module_items() {
        for item in [
            "initial begin end",
            "initial begin : init end : init",
            "initial case (0) default: ; endcase",
            "initial fork ; join",
            "initial fork : jobs ; join_any : jobs",
            "initial fork ; join_none",
            "initial begin wait fork; disable fork; end",
            "assert property (@(posedge clk) 1);",
            "generate if (1) begin : g end endgenerate",
            "module Child; endmodule",
            "module Child; endmodule : Child",
            "interface Link; endinterface : Link",
            "program DefaultTest; endprogram : DefaultTest",
            "class Record; endclass : Record",
            "checker Check; endchecker : Check",
            "clocking cb @(posedge clk); input clk; endclocking : cb",
            "clocking cb @(posedge clk); endclocking default clocking cb;",
            "covergroup cg; endgroup : cg",
            "property prop; 1; endproperty : prop",
            "sequence seq; 1; endsequence : seq",
            "specify endspecify",
        ] {
            let source = format!(
                "interface Bus; logic valid; modport sink(input valid); endinterface
                 module Top(.Ext(x), y); wire clk; {item}
                   (* keep *) Bus.sink x, y;
                 endmodule"
            );
            check_bus_ports(&source, &["Top.Ext", "Top.y"], &["Top.Ext", "Top.y"]);
        }
    }

    #[test]
    fn local_declarations_do_not_claim_pending_interface_ports() {
        check_bus_ports(
            "interface Bus; endinterface
             module Data(p);
               initial begin typedef logic Bus; Bus p; end
               input logic p;
             endmodule
             module Nested(.Ext(p));
               if (1) begin : g
                 typedef logic Bus;
                 if (1) begin : leaf end
                 Bus p;
               end
               Bus p;
             endmodule
             module Shadow(.Ext(p)); class Bus; endclass Bus p; endmodule
             module Wire(p); initial begin end wire p; input wire p; endmodule",
            &["Data.p", "Nested.Ext", "Shadow.Ext", "Wire.p"],
            &["Nested.Ext"],
        );
    }

    #[test]
    fn systemverilog_keywords_can_be_verilog_instantiation_types() {
        let mut inv = design(
            "Verilog",
            "design.v",
            "module sequence; task tick; begin end endtask endmodule
             module worker; task tick; begin end endtask endmodule
             module outer;
               sequence u_seq();
               worker u_work();
               initial begin u_seq.tick(); u_work.tick(); end
             endmodule",
        );
        let symbols = &inv.files[0].symbols;
        let instances: Vec<_> = symbols
            .iter()
            .filter(|s| s.kind == "instance")
            .map(|s| s.qualified_name.as_str())
            .collect();
        assert_eq!(instances, ["outer.u_seq", "outer.u_work"]);
        let names: HashMap<_, _> = symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut targets = Vec::new();
            resolve(&inv, &mut |r| {
                assert_eq!(names[&r.from_id], "outer");
                assert_eq!(r.resolution, "exact");
                targets.push((r.kind, names[&r.to_id]));
            });
            targets.sort();
            assert_eq!(
                targets,
                [
                    ("CALLS".to_string(), "sequence.tick"),
                    ("CALLS".to_string(), "worker.tick"),
                    ("CONSTRUCTS".to_string(), "sequence"),
                    ("CONSTRUCTS".to_string(), "worker"),
                ]
            );
        }
        let sv = design(
            "SystemVerilog",
            "property.sv",
            "module check_seq; sequence valid(); 1; endsequence endmodule",
        );
        assert!(!sv.files[0].symbols.iter().any(|s| s.kind == "instance"));
    }

    #[test]
    fn conditional_directives_leave_task_calls_and_real_instances_intact() {
        let mut inv = design(
            "SystemVerilog",
            "board.sv",
            "`define FEATURE
             module Leaf; endmodule
             module Board;
               task tick(); endtask
               `ifdef FEATURE
                 Leaf actual();
               `endif
               initial begin
                 tick();
                 `ifdef FEATURE
                   tick();
                 `elsif OTHER
                   tick();
                 `endif
                 `ifndef DISABLED
                   tick();
                 `endif
               end
             endmodule",
        );
        let symbols = &inv.files[0].symbols;
        let instances: Vec<_> = symbols
            .iter()
            .filter(|s| s.kind == "instance")
            .map(|s| s.qualified_name.as_str())
            .collect();
        assert_eq!(instances, ["Board.actual"]);
        let names: HashMap<_, _> = symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut calls = 0;
            let mut constructs = 0;
            resolve(&inv, &mut |r| {
                assert_eq!(names[&r.from_id], "Board");
                match (r.kind.as_str(), names[&r.to_id]) {
                    ("CALLS", "Board.tick") => calls += 1,
                    ("CONSTRUCTS", "Leaf") => constructs += 1,
                    other => panic!("unexpected reference {other:?}"),
                }
            });
            assert_eq!((calls, constructs), (4, 1));
        }
    }

    #[test]
    fn interface_ports_respect_attributes_and_explicit_type_imports() {
        let mut inv = design(
            "SystemVerilog",
            "bus.sv",
            r#"interface Bus; logic value; modport view(input value); endinterface
            package types; typedef logic [7:0] Bus; endpackage
            module Packet import types::Bus; (input Bus value, Bus other); endmodule
            module Unknown import missing::Bus; (Bus value); endmodule
            module Attr((* keep = "true" *) Bus.view source,
                        (* keep *) (* width = (2 + 1) *) Bus link, spare); endmodule
            module Control(Bus.view source, Bus sink); endmodule
            module Legacy(link); (* keep *) Bus.view link; endmodule"#,
        );
        inv.full = true;
        let symbols = &inv.files[0].symbols;
        let names: HashMap<_, _> = symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        assert_eq!(symbols.iter().filter(|s| s.kind == "port").count(), 9);
        let mut bound = Vec::new();
        let mut imports = Vec::new();
        resolve(&inv, &mut |r| match r.kind.as_str() {
            "IMPORTS" => imports.push((names[&r.from_id], names[&r.to_id])),
            "USES_TYPE" => {
                assert_eq!(names[&r.to_id], "Bus");
                assert_eq!(r.resolution, "exact");
                bound.push(names[&r.from_id]);
            }
            other => panic!("unexpected relation {other}"),
        });
        assert_eq!(imports, [("Packet", "types")]);
        bound.sort();
        assert_eq!(
            bound,
            [
                "Attr.link",
                "Attr.source",
                "Attr.spare",
                "Control.sink",
                "Control.source",
                "Legacy.link"
            ]
        );
    }

    #[test]
    fn interface_ports_bind_only_unique_interfaces_in_full() {
        let mut inv = Inventory {
            files: [
                (
                    "bus.sv",
                    "interface Bus; modport sink(input value); endinterface
                interface Ambiguous; endinterface interface Ambiguous; endinterface
                module Child; endmodule",
                ),
                (
                    "top.sv",
                    "module Board(Bus.sink a, b, Bus c, input logic clk,
                    Missing d, Ambiguous e, Child f);
                    Child u(); Missing unknown(); Ambiguous ambiguous();
                endmodule
                module Legacy(x, y, z); Bus x; Bus.sink y; wire z; input z; endmodule",
                ),
            ]
            .into_iter()
            .map(|(path, src)| File {
                id: path.into(),
                path: path.into(),
                language: "SystemVerilog".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let names: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut edges = Vec::new();
            resolve(&inv, &mut |r| {
                edges.push((names[&r.from_id], r.kind, names[&r.to_id]))
            });
            let mut want = vec![("Board", "CONSTRUCTS".to_string(), "Child")];
            if full {
                for name in ["Board.a", "Board.b", "Board.c", "Legacy.x", "Legacy.y"] {
                    want.push((name, "USES_TYPE".to_string(), "Bus"));
                }
            }
            edges.sort();
            assert_eq!(edges, want);
        }
    }

    #[test]
    fn timed_calls_are_not_instances() {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "timing.sv".into(),
                path: "timing.sv".into(),
                language: "SystemVerilog".into(),
                content: b"module Board;
                    task tick(); endtask
                    initial #DELAY tick();
                    initial @changed tick();
                    initial fork : workers tick(); join_any tick();
                endmodule"
                    .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols = &inv.files[0].symbols;
        assert_eq!(symbols.len(), 2, "{symbols:?}");
        let mut calls = 0;
        resolve(&inv, &mut |r| {
            assert_eq!(r.kind, "CALLS");
            assert_eq!(r.from_id, symbols[0].id);
            assert_eq!(r.to_id, symbols[1].id);
            calls += 1;
        });
        assert_eq!(calls, 4);
    }

    #[test]
    fn bare_task_after_statement_or_timing_control() {
        for control in [
            "initial #5",
            "initial #(5)",
            "initial #DELAY",
            "initial @changed",
            "initial @(posedge clock)",
            "initial @*",
            "always",
            "always_comb",
            "always_latch",
            "final",
            "initial forever",
            "initial fork",
            "initial fork : group",
        ] {
            let close = if control.contains("fork") { "join" } else { "" };
            let src = format!("module board; task tick; endtask {control} tick; {close} endmodule");
            let mut inv = Inventory {
                key: "fixture".into(),
                full: true,
                files: vec![File {
                    id: "board.sv".into(),
                    path: "board.sv".into(),
                    language: "SystemVerilog".into(),
                    content: src.into_bytes(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let symbols = &inv.files[0].symbols;
            let mut calls = Vec::new();
            resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push((r.from_id, r.to_id))
                }
            });
            assert_eq!(
                calls,
                [(symbols[0].id.clone(), symbols[1].id.clone())],
                "{control}"
            );
        }
    }

    #[test]
    fn case_items_call_bare_tasks_but_conditional_values_do_not() {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                path: "control.sv".into(),
                id: "control.sv".into(),
                language: "SystemVerilog".into(),
                content: b"module board;
                    task tick; endtask
                    task fallback; endtask
                    task other; endtask
                    initial case (1)
                        1: tick;
                        2: result = cond ? x : other;
                        3: result = cond ? v[1:0] : other;
                        4: result = cond ? {v[3:2], v[1:0]} : other;
                        5: result = cond ? (sel ? x : v[3:2]) : other;
                        6: result = cond ? '{default:0} : other;
                        default: fallback;
                    endcase
                    initial casez (bits)
                        default tick;
                    endcase
                endmodule"
                    .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols = &inv.files[0].symbols;
        let mut calls = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                assert_eq!(r.from_id, symbols[0].id);
                calls.push(r.to_id);
            }
        });
        assert_eq!(
            calls,
            [
                symbols[1].id.clone(),
                symbols[2].id.clone(),
                symbols[1].id.clone()
            ]
        );
    }

    #[test]
    fn header_defaults_resolve_calls_without_calling_declarations() {
        for full in [false, true] {
            let mut inv = Inventory {
                full,
                files: vec![File {
                    path: "defaults.sv".into(),
                    id: "defaults.sv".into(),
                    language: "SystemVerilog".into(),
                    content: b"package p;
                        function int width(); return 8; endfunction
                        function int sum(int x, int y); return x+y; endfunction
                    endpackage
                    module top #(parameter N = p::width()) ();
                        task drive(input int n = p::sum(1, p::width())); endtask
                    endmodule
                    module second #(parameter N = p::sum(1, p::width()), parameter M = p::width()) (); endmodule"
                        .to_vec(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let names: HashMap<_, _> = inv.files[0]
                .symbols
                .iter()
                .map(|s| (&s.id, s.qualified_name.as_str()))
                .collect();
            let mut calls = Vec::new();
            resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push((names[&r.from_id], names[&r.to_id]));
                }
            });
            assert_eq!(
                calls,
                [
                    ("top", "p.width"),
                    ("top.drive", "p.sum"),
                    ("top.drive", "p.width"),
                    ("second", "p.sum"),
                    ("second", "p.width"),
                    ("second", "p.width"),
                ]
            );
        }
    }

    #[test]
    fn recursive_calls_are_not_declaration_headers() {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                path: "defs.sv".into(),
                id: "defs.sv".into(),
                language: "SystemVerilog".into(),
                content: b"module m;
                    function automatic int fact(int n);
                        return n > 1 ? n * fact(n-1) : 1;
                    endfunction
                    task automatic visit; if (more) visit; endtask
                    task automatic other(); other(); endtask
                    task idle(); endtask
                endmodule"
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
                assert_eq!(r.from_id, r.to_id);
                calls.push(r.evidence[0].start_line);
            }
        });
        assert_eq!(calls, [3, 5, 6]);
    }

    #[test]
    fn package_imports_keep_ports_and_qualified_class_calls() {
        let header =
            "module board import pkg::*; import other::C; #(parameter N=4) (input logic clk)";
        let src = format!("package pkg; class C; static function int make(); return 0; endfunction endclass endpackage
package other; class C; static function int make(); return 1; endfunction endclass endpackage
{header}; initial pkg::C::make(); initial unknown::C::make(); endmodule");
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "scope.sv".into(),
                path: "scope.sv".into(),
                language: "SystemVerilog".into(),
                content: src.into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let board = inv.files[0]
            .symbols
            .iter()
            .find(|s| s.qualified_name == "board")
            .unwrap();
        assert_eq!(board.signature, header);
        assert!(inv.files[0]
            .symbols
            .iter()
            .any(|s| s.kind == "port" && s.name == "clk" && s.container_id == board.id));
        let mut calls = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push(r.to_id);
            }
        });
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].ends_with("pkg.C.make"), "{calls:?}");
    }

    #[test]
    fn class_qualifiers_follow_lexical_imports_before_global_names() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, src) in [
            ("p.sv", "package p;
                class C;
                    static function void run(); endfunction
                    class Inner; static task tick; endtask endclass
                endclass
                class D; static task ping; endtask endclass
            endpackage"),
            ("q.sv", "package q; class C; static function void run(); endfunction endclass endpackage"),
            ("board.sv", "
                class C; static function void run(); endfunction endclass
                module board; import p::C; initial C::run(); initial C::Inner::tick;
                    class Derived extends C::Inner; endclass
                    class Qualified extends p::C::Inner; endclass
                endmodule
                module wildcard; import p::*; initial C::run(); initial D::ping(); endmodule
                module preferred; import q::*, p::C; initial C::run(); initial q::C::run(); endmodule
                module nested; import p::*; class C; static task run; endtask endclass initial C::run(); endmodule
                module ambiguous; import p::*, q::*; initial C::run(); endmodule
                module missing; import absent::C; initial C::run(); endmodule
                module conflict; import p::C, q::C; initial C::run(); endmodule
                module sibling; initial C::run(); endmodule
            "),
        ] {
            inv.files.push(File {
                id: path.into(), path: path.into(), language: "SystemVerilog".into(),
                content: src.as_bytes().to_vec(), ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let names: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            let mut bases = Vec::new();
            resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push((names[&r.from_id], names[&r.to_id]));
                } else if r.kind == "EXTENDS" {
                    bases.push((names[&r.from_id], names[&r.to_id]));
                }
            });
            assert_eq!(
                bases,
                [
                    ("board.Derived", "p.C.Inner"),
                    ("board.Qualified", "p.C.Inner")
                ]
            );
            assert_eq!(
                calls,
                [
                    ("board", "p.C.run"),
                    ("board", "p.C.Inner.tick"),
                    ("wildcard", "p.C.run"),
                    ("wildcard", "p.D.ping"),
                    ("preferred", "p.C.run"),
                    ("preferred", "q.C.run"),
                    ("nested", "nested.C.run"),
                    ("sibling", "C.run"),
                ]
            );
        }
    }

    #[test]
    fn instance_names_are_declarations_but_port_expressions_still_call_functions() {
        let mut inv = Inventory {
            files: vec![File {
                path: "board.sv".into(),
                id: "board.sv".into(),
                language: "SystemVerilog".into(),
                content: b"package lib;
                    task start; endtask
                    function int stop(); return 0; endfunction
                    function int seed(); return 1; endfunction
                    function int wrap(int n); return n; endfunction
                endpackage
                module Child #(parameter N=1)(input int x); task tick; endtask endmodule
                module Board;
                    import lib::*;
                    Child #(.N(seed())) start(.x(wrap(seed()))), stop(seed());
                    initial start.tick();
                    initial lib::start();
                endmodule
                module Control; import lib::*; initial start(); endmodule"
                    .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let names: HashMap<_, _> = inv.files[0]
            .symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            let mut constructs = Vec::new();
            resolve(&inv, &mut |r| match r.kind.as_str() {
                "CALLS" => calls.push((names[&r.from_id], names[&r.to_id])),
                "CONSTRUCTS" => constructs.push((names[&r.from_id], names[&r.to_id])),
                _ => {}
            });
            assert_eq!(constructs, [("Board", "Child")]);
            assert_eq!(
                calls,
                [
                    ("Board", "lib.seed"),
                    ("Board", "lib.wrap"),
                    ("Board", "lib.seed"),
                    ("Board", "lib.seed"),
                    ("Board", "Child.tick"),
                    ("Board", "lib.start"),
                    ("Control", "lib.start"),
                ]
            );
        }
    }

    #[test]
    fn hierarchical_calls_do_not_use_a_local_suffix() {
        let src = "module local_unit; task tick(); endtask endmodule
module child; task tick(); endtask endmodule
module container; child b(); endmodule
module board; local_unit b(); container a(); initial a.b.tick(); initial a.b.tick; endmodule
module direct; local_unit b(); initial b.tick(); endmodule";
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "instances.sv".into(),
                path: "instances.sv".into(),
                language: "SystemVerilog".into(),
                content: src.as_bytes().to_vec(),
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
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(
            calls[0].0.ends_with(":direct") && calls[0].1.contains("local_unit"),
            "{calls:?}"
        );
    }

    #[test]
    fn escaped_names_and_forward_instance_calls() {
        for body in [
            r"initial u.\tick.now (); \foo.bar u();",
            r"\foo.bar u(); initial u.\tick.now ();",
        ] {
            let src = format!(
                r"module \foo.bar ; task \tick.now (); endtask endmodule
module board; {body} endmodule
interface bus; initial u.\tick.now (); \foo.bar u(); endinterface
module unrelated; initial u.\tick.now (); endmodule"
            );
            let mut inv = Inventory {
                key: "fixture".into(),
                full: true,
                files: vec![File {
                    id: "chip.sv".into(),
                    path: "chip.sv".into(),
                    language: "SystemVerilog".into(),
                    content: src.into_bytes(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let symbols = &inv.files[0].symbols;
            assert_eq!(symbols[0].name, r"\foo.bar");
            assert_eq!(symbols[1].name, r"\tick.now");
            assert_eq!(symbols[1].container_id, symbols[0].id);
            let mut edges = Vec::new();
            resolve(&inv, &mut |r| edges.push((r.from_id, r.kind, r.to_id)));
            assert_eq!(edges.len(), 4, "{edges:?}");
            for name in ["board", "bus"] {
                let owner = symbols.iter().find(|s| s.name == name).unwrap();
                for (kind, index) in [("CONSTRUCTS", 0), ("CALLS", 1)] {
                    assert!(
                        edges.contains(&(owner.id.clone(), kind.into(), symbols[index].id.clone())),
                        "{edges:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn extern_methods_in_an_included_class_resolve_without_rekeying() {
        for include in [true, false] {
            let mut inv = Inventory {
                full: true,
                ..Default::default()
            };
            let header = if include { "`include \"c.svh\"\n" } else { "" };
            for (path,src) in [
                ("hdl/c.svh","class C; extern static function int f(); extern static task g(); endclass".to_string()),
                ("hdl/main.sv",format!("{header}function int C::f(); g(); return 0; endfunction\ntask C::g(); endtask\nmodule top; initial C::f(); endmodule")),
            ] {
                inv.files.push(File{path:path.into(),id:path.into(),language:"SystemVerilog".into(),content:src.into_bytes(),..Default::default()});
            }
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut calls = Vec::new();
            resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push((r.from_id, r.to_id));
                }
            });
            if include {
                let defs = &inv.files[1].symbols;
                assert_eq!(
                    calls,
                    [
                        (defs[0].id.clone(), defs[1].id.clone()),
                        (defs[2].id.clone(), defs[0].id.clone())
                    ]
                );
            } else {
                assert!(calls.is_empty(), "{calls:?}");
            }
        }
    }

    #[test]
    fn out_of_class_definitions_have_a_class_owner() {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                path: "defs.sv".into(),
                id: "defs.sv".into(),
                language: "SystemVerilog".into(),
                content: br#"class C;
  extern static function int f();
  extern static task g();
endclass
task g(); endtask
function int C::f(); g(); return 1; endfunction
task C::g(); endtask
module top; initial begin C::f(); C::g(); end endmodule"#
                    .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty());
        let symbols = &inv.files[0].symbols;
        let mut calls = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push(r.to_id)
            }
        });
        assert_eq!(calls.len(), 3, "prototype calls: {calls:?}");
        let method = symbols.iter().find(|s| s.qualified_name == "C.g").unwrap();
        assert_eq!(
            calls.iter().filter(|id| **id == method.id).count(),
            2,
            "{calls:?}"
        );
        for method in ["C.f", "C.g"] {
            let s = symbols.iter().find(|s| s.qualified_name == method).unwrap();
            assert_eq!(s.container_id, symbols[0].id);
            assert!(calls.contains(&s.id), "{calls:?}");
        }
    }

    #[test]
    fn procedural_imports_follow_block_boundaries_and_source_order() {
        let mut inv = Inventory {
            files: vec![File {
                path: "blocks.sv".into(),
                id: "blocks.sv".into(),
                language: "SystemVerilog".into(),
                content: b"package p; function int tick(); return 1; endfunction endpackage
                    package q; function int tick(); return 2; endfunction endpackage
                    module board import q::*; ();
                        initial begin : outer_block
                            int first = tick();
                            import p::tick;
                            tick();
                            begin import q::*; tick(); end
                            tick();
                        end : outer_block
                        initial begin tick(); end
                        initial begin
                            fork : group
                                import p::tick;
                                begin tick(); end
                                fork import q::tick; tick(); join_any
                                tick();
                            join : group
                            tick();
                            fork import p::*; tick(); join_none
                            tick();
                        end
                        initial begin
                            import p::tick;
                            wait fork;
                            disable fork;
                            tick();
                        end
                        initial begin import missing::tick; tick(); end
                        initial begin import p::*, q::*; tick(); end
                        initial tick();
                        task work;
                            import p::tick;
                            begin import q::tick; tick(); end
                            tick();
                        endtask
                        initial tick();
                    endmodule
                    module sibling;
                        initial begin import p::tick; tick(); end
                        initial tick();
                    endmodule"
                    .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert!(inv.files[0].symbols.iter().all(|s| s.kind != "instance"));
        let names: HashMap<_, _> = inv.files[0]
            .symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push((names[&r.from_id], names[&r.to_id]));
                }
            });
            assert_eq!(
                calls,
                [
                    ("board", "q.tick"),
                    ("board", "p.tick"),
                    ("board", "q.tick"),
                    ("board", "p.tick"),
                    ("board", "q.tick"),
                    ("board", "p.tick"),
                    ("board", "q.tick"),
                    ("board", "p.tick"),
                    ("board", "q.tick"),
                    ("board", "p.tick"),
                    ("board", "q.tick"),
                    ("board", "p.tick"),
                    ("board", "q.tick"),
                    ("board.work", "q.tick"),
                    ("board.work", "p.tick"),
                    ("board", "q.tick"),
                    ("sibling", "p.tick"),
                ]
            );
        }
    }

    #[test]
    fn repeated_nested_imports_share_one_lookup_entry() {
        let mut scope = Scope::default();
        let key = Import::Explicit("tick");
        scope.bind(key, Some("outer"));
        for depth in 1..=4096 {
            scope.blocks.push((Block::Begin, scope.undo.len()));
            scope.bind(key, Some("inner"));
            scope.bind(key, Some("inner"));
            assert_eq!(scope.imports.len(), 1);
            assert_eq!(scope.undo.len(), depth);
        }
        assert_eq!(scope.imports[&key].package, Some("inner"));
        for _ in 0..4096 {
            scope.close_block(Block::Begin);
        }
        assert!(scope.undo.is_empty());
        assert_eq!(scope.imports[&key].package, Some("outer"));
    }

    #[test]
    fn deep_blocks_keep_imports_and_recover_outer_visibility() {
        let src = format!(
            "package p; task tick; endtask endpackage
             package q; task tick; endtask endpackage
             module board; import q::*;
                initial {} import p::tick;
                    begin import q::tick; begin tick(); end tick(); end
                    tick();
                {}
                initial tick();
             endmodule",
            "begin ".repeat(128),
            "end ".repeat(128),
        );
        let mut inv = Inventory {
            files: vec![File {
                path: "deep.sv".into(),
                id: "deep.sv".into(),
                language: "SystemVerilog".into(),
                content: src.into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let names: HashMap<_, _> = inv.files[0]
            .symbols
            .iter()
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        let mut edges = Vec::new();
        resolve(&inv, &mut |r| {
            if matches!(r.kind.as_str(), "CALLS" | "IMPORTS") {
                assert_eq!(names[&r.from_id], "board");
                edges.push(names[&r.to_id]);
            }
        });
        assert_eq!(
            edges,
            ["q", "p", "q", "q.tick", "q.tick", "p.tick", "q.tick"]
        );
    }

    #[test]
    fn package_visibility_and_shadowing() {
        let mut inv = Inventory {
            key: "fixture".into(),
            full: true,
            ..Default::default()
        };
        for (path, src) in [
            ("a.sv", "package a; task tick; endtask endpackage"),
            ("b.sv", "package b; task tick; endtask endpackage"),
            (
                "chip.sv",
                r#"
                module scoped; import a::tick; initial tick; endmodule
                module local_task; import a::*; task tick; endtask initial tick(); endmodule
                module neither; initial tick(); endmodule
                module both; import a::*, b::*; initial tick(); endmodule
                module preferred; import b::*, a::tick; initial tick(); endmodule
                module scoped_call; initial b::tick(); endmodule
                module masked; import a::*; initial $display("tick()"); /* tick(); */ endmodule
                "#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                id: path.into(),
                language: "SystemVerilog".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let names: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        let mut calls = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push((names[&r.from_id], names[&r.to_id]))
            }
        });
        assert_eq!(
            calls,
            [
                ("scoped", "a.tick"),
                ("local_task", "local_task.tick"),
                ("preferred", "a.tick"),
                ("scoped_call", "b.tick")
            ]
        );
    }
}
