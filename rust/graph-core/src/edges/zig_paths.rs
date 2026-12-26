//! What a Zig name path names. The lookup gives one of three answers for a
//! path `R.m...`, each with one consequence, in signature types and calls
//! alike:
//!
//! - Known: the path names a declaration of the workspace (a member of a
//!   container declared in the file, or of a file `@import` brings in), which
//!   is bound; or the tree shows that it names none, such as a member that a
//!   container and everything its `usingnamespace` brings in lack: no edge.
//! - Outside: the root certainly names something outside the repository
//!   (`std` where the workspace holds no file of a standard library,
//!   `builtin`, a file path that climbs above the repository's root, a
//!   `usingnamespace` of such):
//!   no edge, never a same-file function or type of the last name. Any other
//!   path the lookup cannot resolve is Unknown.
//! - Unknown: anything the tree cannot decide (a root that is a value or a
//!   call, a member that is a variable or field, two equally near
//!   candidates, a walk limit): the general rules decide, as without this
//!   lookup.
//!
//! The paths and the aliases come from the syntax tree
//! (`crate::syntax::zig_paths`).
use super::*;
use crate::syntax::zig_paths::{Alias, Facts, Path, Root};

pub(super) enum Named<'s> {
    /// Unknown: the general rules decide.
    Unknown,
    /// Outside: the path names something outside the repository.
    Outside,
    /// Known: the path names no declaration of the workspace.
    Absent,
    /// Known: `T.m` through a same-file container named directly, which the
    /// receiver pass binds by scope.
    Member,
    /// Known: the declaration the path names.
    To(&'s Symbol),
    /// Known: a whole file of the workspace, as `@import("util.zig")` names
    /// it. Only a step of a longer path: as an answer, it names nothing.
    File(&'s str),
}

// What a name means at a byte of its file: the declaration of the name in
// the innermost block, container or file that encloses the byte and
// declares it, whatever its kind.
enum Declared<'f, 's> {
    /// A `const` whose value is a path.
    Alias(&'f Alias),
    /// A same-file type.
    Type(&'s Symbol),
    /// A value (a `var`, a field, a `const` whose value is neither a path
    /// nor a type), or several declarations of the name in that scope.
    Unknown,
    /// Only declarations later in an enclosing block, which are not visible
    /// there.
    Later,
}

// An alias chain longer than this names nothing.
const DEPTH: usize = 8;

// The path of `spec` imported from the file at `from`, or `None` when it
// leaves the repository.
fn join(from: &str, spec: &str) -> Option<String> {
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for part in spec.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The callables among `found`, once each in the order of their first
/// call, each with every byte offset that calls it, without `from` itself.
pub(super) fn targets<'s>(
    from: Option<&Symbol>,
    found: Vec<(&'s Symbol, usize)>,
) -> Vec<(&'s Symbol, Vec<usize>)> {
    let mut out: Vec<(&'s Symbol, Vec<usize>)> = vec![];
    let mut seen = HashMap::new();
    for (to, at) in found {
        if !matches!(to.kind.as_str(), "function" | "method") || from.is_some_and(|s| s.id == to.id)
        {
            continue;
        }
        let i = *seen.entry(to.id.as_str()).or_insert_with(|| {
            out.push((to, vec![]));
            out.len() - 1
        });
        out[i].1.push(at);
    }
    out
}

pub(super) struct Paths<'a, 's> {
    types: &'a type_imports::Index<'s>,
    all: &'a ByName<'s>,
    // The `usingnamespace` operands one lookup may still follow.
    budget: std::cell::Cell<usize>,
    // The containers (by id, or `file:` and the path for a file level) whose
    // `usingnamespace` declarations one lookup is following, with the
    // members looked up there: reaching one again is a cycle, which brings
    // in nothing new.
    followed: std::cell::RefCell<HashSet<(String, Vec<String>)>>,
}

// The `usingnamespace` operands one lookup follows at most, so that several
// of them at each of the nested steps cannot multiply.
const USINGS: usize = 32;

impl<'a, 's> Paths<'a, 's> {
    pub(super) fn new(types: &'a type_imports::Index<'s>, all: &'a ByName<'s>) -> Self {
        Paths {
            types,
            all,
            budget: std::cell::Cell::new(USINGS),
            followed: Default::default(),
        }
    }

    /// What `path` in `file` names.
    pub(super) fn named(&self, file: &'s File, path: &Path) -> Named<'s> {
        self.budget.set(USINGS);
        self.followed.borrow_mut().clear();
        let Some(facts) = self.types.zig(&file.path) else {
            return Named::Unknown;
        };
        match self.walk(file, facts, &path.root, path.at, &path.members, 0) {
            Named::File(_) => Named::Absent,
            named => named,
        }
    }

    /// Like `named`, except that a path naming a whole file, as
    /// `@import("Lexer.zig")` or a file-level `@This()` does, is that `File`:
    /// a file is a container, the type of a value.
    pub(super) fn value_type(&self, file: &'s File, path: &Path) -> Named<'s> {
        self.budget.set(USINGS);
        self.followed.borrow_mut().clear();
        let Some(facts) = self.types.zig(&file.path) else {
            return Named::Unknown;
        };
        self.walk(file, facts, &path.root, path.at, &path.members, 0)
    }

    /// What the member `name` of the container `owner` of the file at
    /// `path` names, or of that file's level without one, also through the
    /// `usingnamespace` declarations there: Absent when it and they lack it.
    pub(super) fn member(&self, path: &str, owner: Option<&'s Symbol>, name: &str) -> Named<'s> {
        self.budget.set(USINGS);
        self.followed.borrow_mut().clear();
        match self.inside(path, owner, &[name.to_owned()], 0) {
            // The file level itself: `name` named nothing in it.
            Named::File(_) => Named::Absent,
            named => named,
        }
    }

    /// Whether the container `owner` of the file at `path`, or that file's
    /// level without one, itself declares `name` as a constant or a
    /// variable, whatever its value names.
    pub(super) fn declares(&self, path: &str, owner: Option<&'s Symbol>, name: &str) -> bool {
        let Some((file, facts)) = self.types.zig_file(path) else {
            return false;
        };
        let within = |scope: &std::ops::Range<usize>| body_of(file, owner, scope);
        facts
            .aliases
            .iter()
            .any(|a| a.name == name && within(&a.scope))
            || facts.values.get(name).into_iter().flatten().any(within)
            || facts
                .constants
                .get(name)
                .into_iter()
                .flatten()
                .any(|c| within(&c.scope))
    }

    /// What a call through `path` in `file` names: like `named`, except
    /// that `T.m()` through a same-file container `T` that declares `m` is
    /// a `Member`. The receiver pass tells types apart only by the
    /// declaration enclosing them, so where another `T` shares that
    /// declaration, as in sibling blocks of one function, or a `T` declared
    /// later in an enclosing block is out of scope at the call, the path
    /// decides. So it does where `T` lacks `m` and a `usingnamespace` in `T`
    /// may bring it in.
    pub(super) fn call(&self, file: &'s File, path: &Path) -> Named<'s> {
        if let (Root::Name(name), [member], Some(facts)) = (
            &path.root,
            path.members.as_slice(),
            self.types.zig(&file.path),
        ) {
            if let Some(Declared::Type(ty)) = self.declared(file, facts, name, path.at) {
                let owner = self.types.zig_owner(ty);
                let shared = self.all.get(name.as_str()).into_iter().flatten().any(|s| {
                    s.id != ty.id
                        && is_type(s)
                        && s.file_path == file.path
                        && (self.types.zig_owner(s) == owner || self.later(file, s, path.at))
                });
                let declared = self
                    .all
                    .get(member.as_str())
                    .into_iter()
                    .flatten()
                    .any(|s| s.container_id == ty.id);
                let using = self.types.zig_file(&file.path).is_some_and(|(f, facts)| {
                    facts
                        .usings
                        .iter()
                        .any(|(scope, _)| body_of(f, Some(ty), scope))
                });
                if !shared && (declared || !using) {
                    return Named::Member;
                }
            }
        }
        self.named(file, path)
    }

    // Whether the same-file type `s` is declared in a block that encloses
    // byte `at`, after `at`: a declaration in a block is visible only after
    // it.
    fn later(&self, file: &File, s: &Symbol, at: usize) -> bool {
        self.types
            .zig(&file.path)
            .and_then(|f| f.constant(&s.name, s.source_start_byte..s.source_end_byte))
            .is_some_and(|c| c.ordered && c.scope.contains(&at) && at < c.at)
    }

    fn walk(
        &self,
        file: &'s File,
        facts: &Facts,
        root: &Root,
        at: usize,
        members: &[String],
        depth: usize,
    ) -> Named<'s> {
        if depth > DEPTH {
            return Named::Unknown;
        }
        match root {
            // A file path names that file, outside the repository only when
            // the path climbs above the repository's root: Zig joins the
            // path to the importing file's directory by its text. A path in
            // the repository names a Zig file of the workspace, directly or
            // through a link beside it, or something unknown, such as a
            // generated file, one the inventory skipped or a `.zon` file. A
            // file a link in another directory names may be compiled from
            // there, where its paths name other files: unknown.
            Root::Import(spec)
                if (spec.ends_with(".zig") || spec.ends_with(".zon"))
                    && self.types.zig_linked_away(&file.path) =>
            {
                Named::Unknown
            }
            Root::Import(spec) if spec.ends_with(".zig") || spec.ends_with(".zon") => {
                match join(&file.path, spec) {
                    None => Named::Outside,
                    Some(target) => match self.types.zig_source(&target) {
                        Some(path) if spec.ends_with(".zig") => {
                            self.inside(path, None, members, depth)
                        }
                        _ => Named::Unknown,
                    },
                }
            }
            // `builtin` is the module the compiler generates for each
            // compilation, `std` its standard library, unless the workspace
            // may hold one of its own. The compiler reserves both names.
            Root::Import(spec) if spec == "builtin" || (spec == "std" && !self.types.zig_std()) => {
                Named::Outside
            }
            // Any other name is `std` of the workspace, `root`, the build's
            // root source file, or a package or module a build declares,
            // which may map it to a file of the repository; the build step
            // that does may be anywhere, also in a file the inventory left
            // out, or on a compiler command line: unknown.
            Root::Import(_) => Named::Unknown,
            Root::Unknown => Named::Unknown,
            // `@This()` is the innermost container enclosing it in the
            // syntax tree, or the file outside every container. An
            // anonymous container, such as the struct a generic function
            // returns, has no type symbol: what it names is unknown, never
            // an enclosing named type.
            Root::This => {
                // Past the walk limit a container may be missing.
                if facts.cut {
                    return Named::Unknown;
                }
                let enclosing = |c: &&std::ops::Range<usize>| c.contains(&at);
                let Some(inner) = facts
                    .containers
                    .iter()
                    .filter(enclosing)
                    .min_by_key(|c| c.len())
                else {
                    return self.inside(&file.path, None, members, depth);
                };
                // The type whose own container that is: no other container
                // enclosing `at` lies within its declaration.
                let own = |s: &Symbol, c: &std::ops::Range<usize>| {
                    s.source_start_byte <= c.start && c.end <= s.source_end_byte
                };
                match file
                    .symbols
                    .iter()
                    .filter(|s| is_type(s) && own(s, inner))
                    .min_by_key(|s| s.source_end_byte - s.source_start_byte)
                {
                    Some(ty)
                        if facts
                            .containers
                            .iter()
                            .filter(enclosing)
                            .filter(|c| own(ty, c))
                            .count()
                            == 1 =>
                    {
                        self.inside(&file.path, Some(ty), members, depth)
                    }
                    _ => Named::Unknown,
                }
            }
            Root::Name(name) => match self.declared(file, facts, name, at) {
                Some(Declared::Alias(alias)) => {
                    let mut path = alias.value.members.clone();
                    path.extend_from_slice(members);
                    self.walk(
                        file,
                        facts,
                        &alias.value.root,
                        alias.value.at,
                        &path,
                        depth + 1,
                    )
                }
                Some(Declared::Type(ty)) => self.inside(&file.path, Some(ty), members, depth),
                // Zig allows no use before a declaration in a block, nor
                // shadowing: such a name names nothing.
                Some(Declared::Later) => Named::Absent,
                Some(Declared::Unknown) | None => Named::Unknown,
            },
        }
    }

    // What `name` names at byte `at` of `file`. The scopes enclosing `at`
    // are looked in from the innermost outwards: the blocks, the containers,
    // then the file level, where an `@import` alias is one declaration like
    // any other. The first scope that declares the name decides, whatever
    // the declaration is; a declaration in a block is visible only after it.
    // `None` when no enclosing scope declares the name.
    fn declared<'f>(
        &self,
        file: &File,
        facts: &'f Facts,
        name: &str,
        at: usize,
    ) -> Option<Declared<'f, 's>> {
        // Each visible declaration, by the size of its scope.
        let mut found: Vec<(usize, Declared<'f, 's>)> = vec![];
        let mut later = false;
        let types = || {
            self.all
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| is_type(s) && s.file_path == file.path)
        };
        for c in facts.constants.get(name).into_iter().flatten() {
            if !c.scope.contains(&at) {
                continue;
            }
            if c.ordered && at < c.at {
                later = true;
                continue;
            }
            let alias = facts
                .aliases
                .iter()
                .find(|a| a.name == name && a.scope == c.scope);
            let ty = types().find(|s| {
                facts
                    .constant(name, s.source_start_byte..s.source_end_byte)
                    .is_some_and(|d| d.at == c.at)
            });
            // A `const` whose value is a path is an alias, also where its
            // name is a type symbol too.
            let declared = match (alias, ty) {
                (Some(alias), _) => Declared::Alias(alias),
                (None, Some(ty)) => Declared::Type(ty),
                (None, None) => Declared::Unknown,
            };
            found.push((c.scope.len(), declared));
        }
        for scope in facts.values.get(name).into_iter().flatten() {
            if scope.contains(&at) {
                found.push((scope.len(), Declared::Unknown));
            }
        }
        // A type the tree has no `const` declaration for counts as declared
        // outside every scope.
        for s in types() {
            if self.types.zig_visible(s, at)
                && facts
                    .constant(name, s.source_start_byte..s.source_end_byte)
                    .is_none()
            {
                found.push((usize::MAX, Declared::Type(s)));
            }
        }
        let Some(inner) = found.iter().map(|(span, _)| *span).min() else {
            return later.then_some(Declared::Later);
        };
        let mut nearest = found.into_iter().filter(|(span, _)| *span == inner);
        match (nearest.next(), nearest.next()) {
            (Some((_, declared)), None) => Some(declared),
            _ => Some(Declared::Unknown),
        }
    }

    // The member `members` names in the container `owner` of the file at
    // `path`, or at its file level. A name no declaration answers may be an
    // alias declared there, which is followed, a value declared there, which
    // is unknown, or come from a `usingnamespace` there.
    fn inside(
        &self,
        path: &str,
        mut owner: Option<&'s Symbol>,
        members: &[String],
        depth: usize,
    ) -> Named<'s> {
        if depth > DEPTH {
            return Named::Unknown;
        }
        let member_of = |s: &Symbol, owner: Option<&Symbol>| match owner {
            Some(o) => s.container_id == o.id,
            None => s.container_id.is_empty() && (!is_type(s) || self.types.zig_top_level(s)),
        };
        for (i, name) in members.iter().enumerate() {
            let last = i + 1 == members.len();
            let mut found = self
                .all
                .get(name.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| {
                    s.file_path == path
                        && s.language == "Zig"
                        && member_of(s, owner)
                        && (is_type(s) || last && matches!(s.kind.as_str(), "function" | "method"))
                });
            match (found.next(), found.next()) {
                (Some(s), None) => owner = Some(s),
                (Some(_), Some(_)) => return Named::Unknown,
                (None, _) => {
                    // A file without syntax facts may declare anything.
                    let Some((file, facts)) = self.types.zig_file(path) else {
                        return Named::Unknown;
                    };
                    // Past the walk limit a declaration may be missing.
                    if facts.cut {
                        return Named::Unknown;
                    }
                    // The alias must be declared directly in `owner`.
                    let Some(alias) = facts
                        .aliases
                        .iter()
                        .find(|a| a.name == *name && body_of(file, owner, &a.scope))
                    else {
                        // Any other declaration there, such as a variable, a
                        // field or a constant whose value is no path, is a
                        // value: the rest of the path is unknown.
                        let declared = |scopes: Option<&Vec<std::ops::Range<usize>>>| {
                            scopes
                                .into_iter()
                                .flatten()
                                .any(|scope| body_of(file, owner, scope))
                        };
                        if declared(facts.values.get(name.as_str()))
                            || facts
                                .constants
                                .get(name.as_str())
                                .into_iter()
                                .flatten()
                                .any(|c| body_of(file, owner, &c.scope))
                        {
                            return Named::Unknown;
                        }
                        return self.using(file, facts, owner, &members[i..], depth);
                    };
                    let mut rest = alias.value.members.clone();
                    rest.extend_from_slice(&members[i + 1..]);
                    return self.walk(
                        file,
                        facts,
                        &alias.value.root,
                        alias.value.at,
                        &rest,
                        depth + 1,
                    );
                }
            }
        }
        match owner {
            Some(o) => Named::To(o),
            None => self
                .types
                .zig_file(path)
                .map_or(Named::Unknown, |(f, _)| Named::File(&f.path)),
        }
    }

    // The member `members` names through the `usingnamespace` declarations
    // directly in the container `owner` of `file`, or at its file level.
    // Each operand that names a container or a file of the workspace is
    // looked in, following its own `usingnamespace`. An operand outside the
    // repository, such as a part of `std`, brings in no member of the
    // workspace. Any other operand, such as an expression, may bring in any
    // name: unknown.
    fn using(
        &self,
        file: &'s File,
        facts: &Facts,
        owner: Option<&'s Symbol>,
        members: &[String],
        depth: usize,
    ) -> Named<'s> {
        // Past the step cap the lookup cannot tell what the name is.
        if depth >= DEPTH {
            return Named::Unknown;
        }
        let key = (
            owner.map_or_else(|| format!("file:{}", file.path), |o| o.id.clone()),
            members.to_vec(),
        );
        if !self.followed.borrow_mut().insert(key.clone()) {
            // A cycle: the visit in progress answers.
            return Named::Absent;
        }
        let named = self.operands(file, facts, owner, members, depth);
        self.followed.borrow_mut().remove(&key);
        named
    }

    // The member `members` names through the operands of the
    // `usingnamespace` declarations directly in `owner` of `file`.
    fn operands(
        &self,
        file: &'s File,
        facts: &Facts,
        owner: Option<&'s Symbol>,
        members: &[String],
        depth: usize,
    ) -> Named<'s> {
        let mut found: Option<Named<'s>> = None;
        let mut outside = false;
        for (_, operand) in facts
            .usings
            .iter()
            .filter(|(scope, _)| body_of(file, owner, scope))
        {
            let Some(operand) = operand else {
                return Named::Unknown;
            };
            // Past the budget the lookup cannot tell what the name is.
            let Some(left) = self.budget.get().checked_sub(1) else {
                return Named::Unknown;
            };
            self.budget.set(left);
            let named = match self.walk(
                file,
                facts,
                &operand.root,
                operand.at,
                &operand.members,
                depth + 1,
            ) {
                Named::To(ty) if is_type(ty) => {
                    self.inside(&ty.file_path, Some(ty), members, depth + 1)
                }
                Named::File(path) => self.inside(path, None, members, depth + 1),
                named @ (Named::Outside | Named::Absent) => named,
                _ => return Named::Unknown,
            };
            match (named, &found) {
                (Named::Absent, _) => {}
                (Named::Outside, _) => outside = true,
                (Named::Unknown, _) => return Named::Unknown,
                (named, None) => found = Some(named),
                // Two operands that bring in different declarations of the
                // name: which one it names is unknown.
                (named, Some(first)) if !same(&named, first) => return Named::Unknown,
                _ => {}
            }
        }
        found.unwrap_or(if outside {
            Named::Outside
        } else {
            Named::Absent
        })
    }
}

// Whether two answers name the same thing.
fn same(a: &Named, b: &Named) -> bool {
    match (a, b) {
        (Named::To(a), Named::To(b)) => a.id == b.id,
        (Named::File(a), Named::File(b)) => a == b,
        _ => false,
    }
}

// Whether the scope `scope` of `file` is the body of `owner`, or the file
// level without one.
fn body_of(file: &File, owner: Option<&Symbol>, scope: &std::ops::Range<usize>) -> bool {
    match owner {
        Some(o) => file
            .symbols
            .iter()
            .filter(|s| {
                (is_type(s) || matches!(s.kind.as_str(), "function" | "method" | "test"))
                    && s.source_start_byte <= scope.start
                    && scope.end <= s.source_end_byte
            })
            .min_by_key(|s| s.source_end_byte - s.source_start_byte)
            .is_some_and(|s| s.id == o.id),
        None => scope.start == 0,
    }
}

/// `block`, which starts at byte `offset` of its file, with each of the
/// function names `functions` (in source order) that lies in it blanked.
/// Only the names in the block are visited; `steps` counts them. `None` when
/// none lies in it.
fn mask(
    functions: &[std::ops::Range<usize>],
    block: &str,
    offset: usize,
    steps: &mut usize,
) -> Option<String> {
    let first = functions.partition_point(|name| name.start < offset);
    let end = offset + block.len();
    let mut bytes: Option<Vec<u8>> = None;
    for name in functions[first..]
        .iter()
        .take_while(|name| name.start < end)
    {
        *steps += 1;
        if name.end > end {
            continue;
        }
        let b = bytes.get_or_insert_with(|| block.as_bytes().to_vec());
        b[name.start - offset..name.end - offset].fill(b' ');
    }
    String::from_utf8(bytes?).ok()
}

impl<'a> Calls<'a> {
    /// `block`, which starts at byte `offset` of the file, with the name of
    /// each function declared in it blanked, as in a container declared in
    /// a function body: a declaration is not a call. `None` when it
    /// declares none.
    pub(super) fn zig_mask(&self, block: &str, offset: usize) -> Option<String> {
        let facts = self.type_imports.zig(&self.source.path)?;
        mask(&facts.functions, block, offset, &mut 0)
    }

    /// What the Zig call whose member name starts at byte `at` of the file
    /// names, or `None` when the syntax tree has no call through a field
    /// access there.
    pub(super) fn zig_call(&self, at: usize) -> Option<Named<'a>> {
        let site = self.type_imports.zig(&self.source.path)?.calls.get(&at)?;
        let Some(path) = site else {
            return Some(Named::Unknown);
        };
        let paths = Paths::new(self.type_imports, self.global);
        Some(paths.call(self.source, path))
    }

    /// The call edge of a Zig path to `to`, from the declaration `from` or,
    /// without one, from the file.
    pub(super) fn zig_relation(&self, from: Option<&Symbol>, to: &Symbol) -> Relation {
        let (confidence, reason, scope, resolution) = if to.file_path == self.source.path {
            (
                0.92,
                "namespace-qualified call resolved to same-file declaration",
                "file",
                "exact",
            )
        } else {
            (
                0.86,
                "direct call expression resolved through import path",
                "module",
                "import_resolved",
            )
        };
        if let Some(from) = from {
            return resolved_call(from, to, confidence, reason, scope, resolution);
        }
        Relation {
            from_id: self.source.id.clone(),
            to_id: to.id.clone(),
            kind: "CALLS".into(),
            confidence: confidence.min(0.8),
            reason: "top-level call expression resolved to symbol".into(),
            relation_scope: scope.into(),
            resolution: resolution.into(),
            target_kind: "symbol".into(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Blanking the function names of each function's block visits only the
    // names in that block: twice the functions cost at most twice the
    // steps, however many names the file holds.
    #[test]
    fn masking_each_block_visits_only_its_own_names() {
        let steps = |n: usize| {
            let source: String = (0..n)
                .map(|i| {
                    format!(
                        "fn f{i}() void {{ const S = struct {{ fn g{i}() void {{}} }}; _ = S; }}\n"
                    )
                })
                .collect();
            let facts = crate::syntax::zig_paths::read(source.as_bytes()).unwrap();
            assert_eq!(facts.functions.len(), 2 * n);
            let mut steps = 0;
            let mut start = 0;
            for (i, line) in source.split_inclusive('\n').enumerate() {
                let masked = mask(&facts.functions, line, start, &mut steps).unwrap();
                // Both names of the block are blank, the rest is unchanged.
                let blank = |name: String| format!("{}(", " ".repeat(name.len()));
                let want = line
                    .replacen(&format!("f{i}("), &blank(format!("f{i}")), 1)
                    .replacen(&format!("g{i}("), &blank(format!("g{i}")), 1);
                assert_eq!(masked, want);
                start += line.len();
            }
            steps
        };
        let (small, large) = (steps(2_000), steps(4_000));
        assert_eq!(small, 4_000);
        assert!(large <= 2 * small, "{small} {large}");
    }
}
