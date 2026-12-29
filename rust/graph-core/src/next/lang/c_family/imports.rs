//! Select C++ declarations by their lexical owner and visible using
//! declarations. A constrained name never falls through to proximity.
use super::{structure, Choice, File, HashMap, HashSet, Symbol};
use crate::syntax::namespaces;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub(in crate::edges) struct Files<'a> {
    by_path: HashMap<&'a str, Unit<'a>>,
    namespaces: HashMap<&'a str, Vec<&'a Symbol>>,
    types: HashSet<&'a str>,
    classes: HashMap<&'a str, &'a Symbol>,
    files: &'a [File],
    paths: Arc<structure::Index>,
}

// The facts store has already checked that file ordinals fit in u32.
// Resolve include targets only after symlinks and suffixes are indexed.
// Both hits and misses are facts about this inventory, shared by all roots.
struct Unit<'a> {
    ordinal: u32,
    includes: OnceLock<Box<[Option<u32>]>>,
    file: &'a File,
    expansion: OnceLock<Box<Expansion>>,
}

// A position compares first by the order of the uninterrupted pieces of
// source in the translation unit, then by byte within the original file.
type Position = (usize, usize);

#[derive(Default)]
struct Expansion {
    // Each file starts at byte zero and resumes after each include.
    segments: HashMap<u32, Vec<(usize, usize)>>,
    named: bool,
    imports: Vec<(Directive, Position)>,
    forwards: HashMap<String, Position>,
}

// A header can be expanded in thousands of translation units. Store the
// position of its using declaration once per expansion, borrowing the name,
// owner and spelling from the file's original namespace projection.
#[derive(Clone, Copy)]
struct Directive {
    file: u32,
    ordinal: u32,
}

impl Directive {
    fn read<'a>(self, files: &Files<'a>) -> Option<&'a namespaces::Using> {
        let source = files.files.get(self.file as usize)?;
        let sites = source.namespace_sites.get().and_then(|s| s.as_ref().ok())?;
        sites.using.get(self.ordinal as usize)
    }
}

impl Expansion {
    fn position(&self, files: &Files<'_>, file: &str, byte: usize) -> Option<Position> {
        let id = files.by_path.get(file)?.ordinal;
        let starts = self.segments.get(&id)?;
        let end = starts.partition_point(|&(start, _)| start <= byte);
        let &(_, segment) = starts[..end].last()?;
        Some((segment, byte))
    }
}

impl<'a> Files<'a> {
    pub(super) fn insert(&mut self, ordinal: usize, file: &'a File) {
        let Ok(ordinal) = u32::try_from(ordinal) else {
            return;
        };
        for symbol in &file.symbols {
            if symbol.kind == "namespace" {
                self.namespaces
                    .entry(&symbol.qualified_name)
                    .or_default()
                    .push(symbol);
            } else if super::is_type(symbol) {
                self.types.insert(&symbol.qualified_name);
                if matches!(symbol.kind.as_str(), "class" | "struct" | "union") {
                    self.classes.insert(&symbol.id, symbol);
                }
            }
        }
        self.by_path.insert(
            &file.path,
            Unit {
                ordinal,
                includes: OnceLock::new(),
                file,
                expansion: OnceLock::new(),
            },
        );
    }

    pub(in crate::edges) fn get(&self, path: &str) -> Option<&'a File> {
        self.by_path.get(path).map(|unit| unit.file)
    }

    pub(in crate::edges) fn set_paths(&mut self, files: &'a [File], paths: Arc<structure::Index>) {
        self.files = files;
        self.paths = paths;
    }

    fn includes<'u>(&self, unit: &'u Unit<'_>, sites: &namespaces::Sites) -> &'u [Option<u32>] {
        unit.includes.get_or_init(|| {
            sites
                .includes
                .iter()
                .map(|include| {
                    let index = self.paths.import(&unit.file.path, &include.path)?;
                    let file = self.files.get(index)?;
                    self.by_path
                        .get(file.path.as_str())
                        .map(|unit| unit.ordinal)
                })
                .collect()
        })
    }

    pub(in crate::edges) fn has_imports(&self, file: &File) -> bool {
        self.expansion(file).is_some_and(|e| !e.imports.is_empty())
    }

    pub(in crate::edges) fn has_namespace_lookup(&self, file: &File) -> bool {
        self.expansion(file)
            .is_some_and(|e| e.named || !e.imports.is_empty())
    }

    fn expansion(&self, file: &File) -> Option<&Expansion> {
        let unit = self.by_path.get(file.path.as_str())?;
        let sites = namespaces::sites(unit.file)?;
        Some(
            unit.expansion
                .get_or_init(|| Box::new(self.expand(unit, sites))),
        )
    }

    // A miss in the indexed methods is conclusive only if member lookup
    // visited every declared base, including the bases of those classes.
    fn complete_bases(
        &self,
        owner: &str,
        supers: &HashMap<&str, Vec<&str>>,
        expansion: &Expansion,
    ) -> Option<()> {
        let mut pending = vec![owner];
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let class = self.classes.get(id)?;
            let unit = self.get(&class.file_path)?;
            let Some(clause) = namespaces::sites(unit)?.bases.get(&class.source_start_byte) else {
                continue;
            };
            let bases = clause.as_ref()?;
            let resolved = supers.get(id)?;
            if bases.len() != resolved.len() {
                return None;
            }
            let at = expansion.position(self, &unit.path, class.source_start_byte)?;
            for (path, &base) in bases.iter().zip(resolved) {
                let target = self.classes.get(base)?;
                if target.name != *path && target.qualified_name != path.trim_start_matches('.')
                    || expansion.position(self, &target.file_path, target.source_start_byte)? >= at
                {
                    return None;
                }
                pending.push(base);
            }
        }
        Some(())
    }

    // Enter each resolved header once, then resume its parent at the end
    // of the include. Aliases must bind at their declaration, even when a
    // nested include introduces a nearer namesake before the next use.
    fn expand(&self, root: &Unit<'a>, sites: &namespaces::Sites) -> Expansion {
        let mut result = Expansion::default();
        let mut pending = vec![(root, sites, 0usize, 0usize, 0usize)];
        let mut segment = 0;
        while let Some((source, sites, start, first, next)) = pending.pop() {
            result.named |= sites.named;
            segment += 1;
            result
                .segments
                .entry(source.ordinal)
                .or_default()
                .push((start, segment));
            let include = sites.includes.get(next);
            let rest = &sites.using[first..];
            let count = include.map_or(rest.len(), |i| {
                rest.partition_point(|u| u.span.start < i.at)
            });
            for (offset, u) in rest[..count].iter().enumerate() {
                if source.ordinal == root.ordinal || u.block_start.is_none() {
                    let Ok(ordinal) = u32::try_from(first + offset) else {
                        continue;
                    };
                    let directive = Directive {
                        file: source.ordinal,
                        ordinal,
                    };
                    result.imports.push((directive, (segment, u.span.start)));
                }
            }
            let Some(include) = include else {
                // All pieces of this file are now known. A declaration
                // can precede or follow an include that also declares it.
                for (path, &byte) in &sites.forwards {
                    if let Some(at) = result.position(self, &source.file.path, byte) {
                        result
                            .forwards
                            .entry(path.clone())
                            .and_modify(|old| *old = (*old).min(at))
                            .or_insert(at);
                    }
                }
                continue;
            };
            pending.push((source, sites, include.at, first + count, next + 1));
            let Some(target) = self.includes(source, sites)[next] else {
                continue;
            };
            if result.segments.contains_key(&target) {
                continue;
            }
            let header = &self.by_path[self.files[target as usize].path.as_str()];
            if let Some(inner) = namespaces::sites(header.file) {
                pending.push((header, inner, 0, 0, 0));
            }
        }
        result
    }
}

fn parent(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(owner, _)| owner)
}

fn encloses(outer: &str, inner: &str) -> bool {
    outer.is_empty()
        || outer == inner
        || inner
            .strip_prefix(outer)
            .is_some_and(|tail| tail.starts_with('.'))
}

// An alias or imported name binds at its own declaration. A directive binds
// the nominated namespace there, but searches its members at the use site.
#[derive(Clone, Copy)]
enum Target<'n, 's> {
    Scope(&'n str),
    Symbol(&'s Symbol),
    Blocked,
}

impl Target<'_, '_> {
    fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Scope(a), Self::Scope(b)) if a == b => self,
            (Self::Symbol(a), Self::Symbol(b)) if a.id == b.id => self,
            _ => Self::Blocked,
        }
    }
}

#[derive(Default)]
struct Bindings<'n, 's> {
    names: HashMap<&'n str, Target<'n, 's>>,
    directives: Vec<&'n str>,
}

struct Lookup<'n, 's, I> {
    files: &'n Files<'n>,
    expansion: &'n Expansion,
    at: Position,
    candidates: I,
    namespaces: HashMap<&'n str, Bindings<'n, 's>>,
    blocks: BTreeMap<usize, Bindings<'n, 's>>,
}

impl<'n, 's, I: Iterator<Item = &'s Symbol> + Clone> Lookup<'n, 's, I> {
    fn bind(&mut self, u: &'n namespaces::Using, spelling: &str) {
        use namespaces::UsingKind::*;
        let (name, qualifier) = match &u.kind {
            Alias(alias) => (alias.as_str(), true),
            Directive => ("", true),
            Declaration => {
                // Only the requested leaf and its qualifiers can contribute.
                let member = u.path.rsplit('.').next().unwrap_or_default();
                if !spelling.split('.').any(|part| part == member) {
                    return;
                }
                (member, spelling.rsplit('.').next() != Some(member))
            }
        };
        let mut target = self
            .resolve(&u.owner, &u.path, qualifier)
            .unwrap_or(Target::Blocked);
        if !matches!(u.kind, Declaration)
            && !matches!(target, Target::Scope(path) if self.files.namespaces.contains_key(path))
        {
            target = Target::Blocked;
        }
        let bindings = if let Some(start) = u.block_start {
            self.blocks.entry(start).or_default()
        } else {
            self.namespaces.entry(&u.owner).or_default()
        };
        if matches!(u.kind, Directive) {
            if let Target::Scope(path) = target {
                bindings.directives.push(path);
            }
        } else {
            bindings
                .names
                .entry(name)
                .and_modify(|old| *old = old.combine(target))
                .or_insert(target);
        }
    }

    // Select each qualifier before examining its members. A nearer alias or
    // namespace without the member cannot expose an outer namesake.
    fn resolve(&self, scope: &str, path: &str, qualifier: bool) -> Option<Target<'n, 's>> {
        let mut owner = path.starts_with('.').then_some("");
        let mut parts = path.trim_start_matches('.').split('.').peekable();
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            let prefix = !last || qualifier;
            let found = match owner {
                Some(ns) => self.qualified(ns, part, prefix),
                None => self.unqualified(scope, part, prefix),
            }?;
            if last {
                return Some(found);
            }
            let Target::Scope(ns) = found else {
                return Some(Target::Blocked);
            };
            owner = Some(ns);
        }
        None
    }

    fn direct(&self, owner: &str, name: &str, prefix: bool) -> Option<Target<'n, 's>> {
        // The explicit bindings visible in this translation unit have
        // already been combined. An unrelated file's global namesake must
        // not compete with an import from a resolved header.
        if let Some(hit) = self.namespaces.get(owner).and_then(|s| s.names.get(name)) {
            return Some(*hit);
        }
        let path = if owner.is_empty() {
            name.to_owned()
        } else {
            format!("{owner}.{name}")
        };
        // Only declarations in this expansion have a comparable source
        // position. Keep cross-unit definition matching for external files.
        let visible = |s: &Symbol| {
            self.expansion
                .position(self.files, &s.file_path, s.source_start_byte)
                .is_none_or(|pos| pos <= self.at)
        };
        if prefix {
            self.files
                .namespaces
                .get_key_value(path.as_str())
                .filter(|(_, blocks)| blocks.iter().any(|s| visible(s)))
                .map(|(&name, _)| name)
                .or_else(|| self.files.types.get(path.as_str()).copied())
                .map(Target::Scope)
        } else {
            declaration(&path, self.candidates.clone()).filter(|target| {
                // A member added in a later reopening must not hide a
                // visible declaration reached through another directive.
                !matches!(target, Target::Symbol(s) if !visible(s)
                    && self.files.namespaces.contains_key(owner)
                    && !self.expansion.forwards.get(path.as_str()).is_some_and(|&at| at <= self.at))
            })
        }
    }

    fn directives(&self, owner: &str) -> &[&'n str] {
        self.namespaces.get(owner).map_or(&[], |s| &s.directives)
    }

    // Qualified lookup stops on each path at the first declaring namespace.
    fn qualified(&self, owner: &str, name: &str, prefix: bool) -> Option<Target<'n, 's>> {
        if let Some(hit) = self.direct(owner, name, prefix) {
            return Some(hit);
        }
        let mut pending = self.directives(owner).to_vec();
        let mut seen = HashSet::new();
        let mut found = None;
        while let Some(ns) = pending.pop() {
            if !seen.insert(ns) {
                continue;
            }
            if let Some(hit) = self.direct(ns, name, prefix) {
                found = Some(found.map_or(hit, |old| hit.combine(old)));
            } else {
                pending.extend(self.directives(ns));
            }
        }
        found
    }

    // An unqualified directive contributes at the nearest namespace enclosing
    // both sides. Its transitive nominees are visible from the same use site,
    // each at its own common ancestor. Visit the innermost directives first.
    fn unqualified(&self, mut scope: &str, name: &str, prefix: bool) -> Option<Target<'n, 's>> {
        let mut pending = Vec::new();
        for block in self.blocks.values().rev() {
            if let Some(hit) = block.names.get(name) {
                return Some(*hit);
            }
            pending.extend_from_slice(&block.directives);
        }
        let mut seen = HashSet::new();
        let mut nominated = HashMap::new();
        loop {
            pending.extend_from_slice(self.directives(scope));
            while let Some(ns) = pending.pop() {
                if !seen.insert(ns) {
                    continue;
                }
                pending.extend_from_slice(self.directives(ns));
                if let Some(hit) = self.direct(ns, name, prefix) {
                    let mut common = scope;
                    while !encloses(common, ns) {
                        common = parent(common);
                    }
                    nominated
                        .entry(common)
                        .and_modify(|old| *old = hit.combine(*old))
                        .or_insert(hit);
                }
            }
            let indirect = nominated.remove(scope);
            if let Some(direct) = self.direct(scope, name, prefix) {
                return Some(indirect.map_or(direct, |other| direct.combine(other)));
            }
            if indirect.is_some() || scope.is_empty() {
                return indirect;
            }
            scope = parent(scope);
        }
    }
}

fn declaration<'n, 's>(
    lookup: &str,
    candidates: impl Iterator<Item = &'s Symbol> + Clone,
) -> Option<Target<'n, 's>> {
    let mut found = candidates.filter(|s| {
        let owners = s
            .cpp
            .as_ref()
            .filter(|_| super::is_type(s) || s.kind == "function")
            .map_or(&[][..], |m| m.owners.as_slice());
        // A short ID retained for a qualified definition is not a second,
        // global declaration. Match its parsed owner instead.
        if s.qualified_name == lookup && (owners.is_empty() || lookup.contains('.')) {
            return true;
        }
        owners
            .iter()
            .any(|owner| super::super::full_c::path_matches(owner, &lookup.replace('.', "::")))
    });
    let first = found.next()?;
    let Some(second) = found.next() else {
        return Some(Target::Symbol(first));
    };
    // A forward declaration and a definition can be in separate files.
    // Accept exactly one definition of the same class or declared member.
    let all = [first, second].into_iter().chain(found);
    let mut defs = all.clone().filter(|s| !s.bodyless);
    let (Some(def), None) = (defs.next(), defs.next()) else {
        return Some(Target::Blocked);
    };
    let same = all.filter(|s| s.bodyless).all(|decl| {
        matches!(decl.kind.as_str(), "class" | "struct")
            && matches!(def.kind.as_str(), "class" | "struct")
            && (decl.qualified_name == def.qualified_name
                || !def.qualified_name.contains('.') && decl.qualified_name == lookup)
            || super::super::full_c::definition(decl, &[def]).is_some()
    });
    Some(if same {
        Target::Symbol(def)
    } else {
        Target::Blocked
    })
}

// A class-local alias in an unnamespaced file has a short compound ID.
// Its lexical container supplies the rest of a path like Clock::duration.
pub(in crate::edges) fn alias_owner<'a>(
    file: &'a File,
    path: &str,
) -> Option<(&'a Symbol, &'a Symbol)> {
    let (prefix, leaf) = path.trim_start_matches('.').rsplit_once('.')?;
    let lines = &namespaces::sites(file)?.class_alias_lines;
    if lines.is_empty() {
        return None;
    }
    let mut owners = file
        .symbols
        .iter()
        .filter(|s| super::is_type(s) && s.qualified_name == prefix);
    let owner = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    let mut members = file.symbols.iter().filter(|s| {
        s.kind == "type"
            && s.name == leaf
            && s.container_id == owner.id
            && lines.binary_search(&s.start_line).is_ok()
    });
    let member = members.next()?;
    members.next().is_none().then_some((owner, member))
}

// Only a parsed, unqualified invocation can add candidates after an
// ordinary miss. Resolve each argument's type where it was declared,
// then search the associated namespaces at the invocation.
pub(in crate::edges) fn argument_dependent_lookup<'a>(
    files: &Files<'_>,
    file: &File,
    from: &Symbol,
    call: &namespaces::Call,
    owner: Option<&str>,
    supers: &HashMap<&str, Vec<&str>>,
    symbols: impl Fn(&str) -> Option<&'a [&'a Symbol]>,
) -> Option<&'a Symbol> {
    if call.arguments.is_empty() {
        return None;
    }
    let sites = namespaces::sites(file)?;
    let expansion = files.expansion(file)?;
    let visible = |s: &Symbol, at: Position| {
        expansion
            .position(files, &s.file_path, s.source_start_byte)
            .is_some_and(|pos| pos <= at)
            || expansion
                .forwards
                .get(&s.qualified_name)
                .is_some_and(|&pos| pos <= at)
    };
    let resolve_type = |unit: &File, scope: &Symbol, at: usize, path: &str| {
        let position = expansion.position(files, &unit.path, at)?;
        let types = symbols(path.rsplit('.').next()?)?
            .iter()
            .copied()
            .filter(|s| s.language == "C++" && super::is_type(s) && visible(s, position));
        let Choice::Bound(ty) = choose(files, unit, Some(scope), at, path, types) else {
            return None;
        };
        matches!(ty.kind.as_str(), "class" | "struct" | "enum" | "union").then_some(ty)
    };
    let mut arguments = Vec::with_capacity(call.arguments.len());
    for span in &call.arguments {
        let arg = std::str::from_utf8(file.content.get(span.clone())?).ok()?;
        let binding = sites.variable(arg, call.at)?;
        let ty = resolve_type(file, from, binding.span.start, binding.path.as_deref()?)?;
        let owner = files.namespaces.get(parent(&ty.qualified_name))?;
        if !owner.iter().any(|ns| ns.id == ty.container_id) {
            return None;
        }
        arguments.push(ty);
    }
    let at = expansion.position(files, &file.path, call.at)?;
    let mut functions = symbols(call.name())?.iter().copied().filter(|s| {
        s.language == "C++"
            && s.kind == "function"
            && visible(s, at)
            && arguments
                .iter()
                .any(|ty| parent(&ty.qualified_name) == parent(&s.qualified_name))
    });
    let target = functions.next()?;
    if functions.next().is_some() {
        return None;
    }
    // Namespace membership alone cannot prove a call. Require the
    // declared parameter types, in order, without guessing conversions.
    let unit = files.get(&target.file_path)?;
    let start = target.source_start_byte;
    let mut params = namespaces::sites(unit)?.parameter_paths(start)?;
    for ty in arguments {
        if resolve_type(unit, target, start, params.next()?)?.id != ty.id {
            return None;
        }
    }
    if params.next().is_some() {
        return None;
    }
    if let Some(owner) = owner {
        files.complete_bases(owner, supers, expansion)?;
    }
    Some(target)
}

pub(in crate::edges) fn choose<'a>(
    files: &Files<'_>,
    file: &File,
    from: Option<&Symbol>,
    at: usize,
    spelling: &str,
    candidates: impl Iterator<Item = &'a Symbol> + Clone,
) -> Choice<'a> {
    ordinary_lookup(files, file, from, at, spelling, candidates).unwrap_or(Choice::Blocked)
}

// Only an unqualified miss permits argument-dependent lookup. A conflict,
// a failed qualifier or missing syntax already decides the lookup.
pub(in crate::edges) fn ordinary_lookup<'a>(
    files: &Files<'_>,
    file: &File,
    from: Option<&Symbol>,
    at: usize,
    spelling: &str,
    candidates: impl Iterator<Item = &'a Symbol> + Clone,
) -> Option<Choice<'a>> {
    use Choice::*;
    let Some(expansion) = files.expansion(file) else {
        return Some(Blocked);
    };
    let normalized;
    let name = if spelling.contains("::") {
        normalized = spelling.replace("::", ".");
        normalized.as_str()
    } else {
        spelling
    };
    // Outside a namespace block the public ID keeps the short name.
    // A qualified declarator still establishes the scope of its body.
    let definition;
    let scope = if let Some(s) = from.filter(|s| !s.qualified_name.is_empty()) {
        if let Some(meta) = s
            .cpp
            .as_ref()
            .filter(|m| !m.definition_name.is_empty() && !s.qualified_name.contains('.'))
        {
            definition = meta
                .definition_name
                .split("::")
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(".");
            parent(&definition)
        } else {
            parent(&s.qualified_name)
        }
    } else {
        // Initializers are credited to the file. The innermost namespace
        // covering the use, including a compact definition, owns lookup.
        file.symbols
            .iter()
            .filter(|s| {
                s.kind == "namespace" && (s.source_start_byte..s.source_end_byte).contains(&at)
            })
            .max_by_key(|s| s.qualified_name.len())
            .map_or("", |s| s.qualified_name.as_str())
    };
    let Some(position) = expansion.position(files, &file.path, at) else {
        return Some(Blocked);
    };
    let imports = &expansion.imports;
    let visible = &imports[..imports.partition_point(|&(_, pos)| pos <= position)];
    let mut lookup = Lookup {
        files,
        expansion,
        at: position,
        candidates: candidates.clone(),
        namespaces: HashMap::new(),
        blocks: BTreeMap::new(),
    };
    for (directive, pos) in visible {
        let Some(u) = directive.read(files) else {
            return Some(Blocked);
        };
        if u.block_start.is_none() || u.span.contains(&at) {
            lookup.at = *pos;
            lookup.bind(u, name);
        }
    }
    lookup.at = position;
    if !name.contains('.')
        && !candidates.clone().any(|s| s.qualified_name.contains('.'))
        && !visible.iter().any(|(directive, _)| {
            let Some(u) = directive.read(files) else {
                return false;
            };
            matches!(u.kind, namespaces::UsingKind::Declaration)
                && u.path.rsplit('.').next() == Some(name)
                && if u.block_start.is_some() {
                    u.span.contains(&at)
                } else {
                    encloses(&u.owner, scope)
                }
        })
    {
        return Some(Unconstrained);
    }
    match lookup.resolve(scope, name, false) {
        Some(Target::Symbol(s)) => return Some(Bound(s)),
        Some(_) => return Some(Blocked),
        None if !name.contains('.') => return None,
        None => {}
    }
    if let Some((_, alias)) = alias_owner(file, name) {
        if let Some(s) = candidates.clone().find(|s| s.id == alias.id) {
            return Some(Bound(s));
        }
    }
    Some(Blocked)
}
