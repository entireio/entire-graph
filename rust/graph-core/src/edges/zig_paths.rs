//! What a Zig name path names. A path through a field access binds only to
//! what that path names: a member of a container declared in the file, or of
//! a file `@import` brings in when the path leads there. A path rooted in an
//! import of a package outside the repository (`std`, a dependency) names
//! nothing here. A path rooted in a value (a variable, parameter or field)
//! names no namespace, and the general rules decide. The paths and the
//! aliases come from the syntax tree (`crate::syntax::zig_paths`).
use super::*;
use crate::syntax::zig_paths::{Facts, Path, Root};

pub(super) enum Named<'s> {
    /// The path starts at a value or a name the file does not declare.
    Value,
    /// `T.m` through a same-file container named directly, which the
    /// receiver pass binds by scope.
    Member,
    /// A namespace path that names nothing in the workspace, such as a
    /// member of a package outside it or a member no container declares.
    Nothing,
    To(&'s Symbol),
    /// A whole file of the workspace, as `@import("util.zig")` names it.
    /// Only a step of a longer path: as an answer, it names nothing.
    File(&'s str),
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
        }
    }

    /// What `path` in `file` names.
    pub(super) fn named(&self, file: &'s File, path: &Path) -> Named<'s> {
        self.budget.set(USINGS);
        let Some(facts) = self.types.zig(&file.path) else {
            return Named::Value;
        };
        match self.walk(file, facts, &path.root, path.at, &path.members, 0) {
            Named::File(_) => Named::Nothing,
            named => named,
        }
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
        if let (Root::Name(name), [member]) = (&path.root, path.members.as_slice()) {
            let aliased = self
                .types
                .zig(&file.path)
                .is_some_and(|f| f.alias(name, path.at).is_some());
            if let (false, Some(Some(ty))) = (aliased, self.container(file, name, path.at)) {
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
            return Named::Nothing;
        }
        match root {
            // A file path names that file; `std` and `builtin` are the
            // compiler's. Any other name, `root` (the build's root source
            // file) among them, is a module the build declares, which may be
            // in the repository: the general rules decide.
            Root::Import(spec) if spec.ends_with(".zig") => match join(&file.path, spec) {
                Some(target) => self.inside(&target, None, members, depth),
                None => Named::Nothing,
            },
            Root::Import(spec) if matches!(spec.as_str(), "std" | "builtin") => Named::Nothing,
            Root::Import(_) => Named::Value,
            Root::This => {
                let container = file
                    .symbols
                    .iter()
                    .filter(|s| is_type(s) && s.source_start_byte <= at && at < s.source_end_byte)
                    .min_by_key(|s| s.source_end_byte - s.source_start_byte);
                self.inside(&file.path, container, members, depth)
            }
            Root::Name(name) => {
                if let Some(alias) = facts.alias(name, at) {
                    let mut path = alias.value.members.clone();
                    path.extend_from_slice(members);
                    return self.walk(
                        file,
                        facts,
                        &alias.value.root,
                        alias.value.at,
                        &path,
                        depth + 1,
                    );
                }
                match self.container(file, name, at) {
                    Some(Some(ty)) => self.inside(&file.path, Some(ty), members, depth),
                    Some(None) => Named::Nothing,
                    None => Named::Value,
                }
            }
        }
    }

    // The same-file type `name` names at byte `at`: the one declared in the
    // innermost block, container or file that encloses `at`, where a
    // declaration in a block is visible only after it. `None` when no type
    // of that name is declared there, `Some(None)` when several are equally
    // near, or when the only ones are declared later in a block.
    fn container(&self, file: &File, name: &str, at: usize) -> Option<Option<&'s Symbol>> {
        let facts = self.types.zig(&file.path)?;
        let mut best: Option<(usize, &'s Symbol)> = None;
        let mut tied = false;
        let mut later = false;
        for s in self.all.get(name)?.iter().copied() {
            if !is_type(s) || s.file_path != file.path || !self.types.zig_visible(s, at) {
                continue;
            }
            let span = match facts.constant(name, s.source_start_byte..s.source_end_byte) {
                Some(c) if !c.scope.contains(&at) => continue,
                Some(c) if c.ordered && at < c.at => {
                    later = true;
                    continue;
                }
                Some(c) => c.scope.len(),
                None => usize::MAX,
            };
            match best {
                Some((inner, _)) if inner < span => {}
                Some((inner, _)) if inner == span => tied = true,
                _ => {
                    best = Some((span, s));
                    tied = false;
                }
            }
        }
        let Some((_, ty)) = best else {
            return later.then_some(None);
        };
        Some((!tied).then_some(ty))
    }

    // The member `members` names in the container `owner` of the file at
    // `path`, or at its file level. A name no declaration answers may be an
    // alias declared there, which is followed, or come from a
    // `usingnamespace` there.
    fn inside(
        &self,
        path: &str,
        mut owner: Option<&'s Symbol>,
        members: &[String],
        depth: usize,
    ) -> Named<'s> {
        if depth > DEPTH {
            return Named::Nothing;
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
                (Some(_), Some(_)) => return Named::Nothing,
                // A value declared there, such as a field or a variable,
                // leaves the rest of the path to the general rules.
                (None, _)
                    if self.all.get(name.as_str()).into_iter().flatten().any(|s| {
                        s.file_path == path
                            && !is_type(s)
                            && !matches!(s.kind.as_str(), "function" | "method" | "test")
                            && member_of(s, owner)
                    }) =>
                {
                    return Named::Value;
                }
                (None, _) => {
                    let Some((file, facts)) = self.types.zig_file(path) else {
                        return Named::Nothing;
                    };
                    // The alias must be declared directly in `owner`.
                    let Some(alias) = facts
                        .aliases
                        .iter()
                        .find(|a| a.name == *name && body_of(file, owner, &a.scope))
                    else {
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
                .map_or(Named::Nothing, |(f, _)| Named::File(&f.path)),
        }
    }

    // The member `members` names through the `usingnamespace` declarations
    // directly in the container `owner` of `file`, or at its file level.
    // Each operand that names a container or a file of the workspace is
    // looked in, following its own `usingnamespace`. An operand that names
    // neither, such as a package outside the repository or an expression,
    // may bring in any name: the general rules decide.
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
            return Named::Nothing;
        }
        let mut found: Option<Named<'s>> = None;
        for (_, operand) in facts
            .usings
            .iter()
            .filter(|(scope, _)| body_of(file, owner, scope))
        {
            let Some(operand) = operand else {
                return Named::Value;
            };
            // Past the budget the lookup cannot tell what the name is.
            let Some(left) = self.budget.get().checked_sub(1) else {
                return Named::Nothing;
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
                _ => return Named::Value,
            };
            match (named, &found) {
                (Named::Nothing, _) => {}
                (Named::Value, _) => return Named::Value,
                (named, None) => found = Some(named),
                // Two operands that bring in the name: nothing it names is
                // certain.
                (named, Some(first)) if !same(&named, first) => return Named::Nothing,
                _ => {}
            }
        }
        found.unwrap_or(Named::Nothing)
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

impl<'a> Calls<'a> {
    /// `block`, which starts at byte `offset` of the file, with the name of
    /// each function declared in it blanked, as in a container declared in
    /// a function body: a declaration is not a call. `None` when it
    /// declares none.
    pub(super) fn zig_mask(&self, block: &str, offset: usize) -> Option<String> {
        let facts = self.type_imports.zig(&self.source.path)?;
        let mut bytes: Option<Vec<u8>> = None;
        for name in &facts.functions {
            let (Some(start), Some(end)) =
                (name.start.checked_sub(offset), name.end.checked_sub(offset))
            else {
                continue;
            };
            if end > block.len() {
                continue;
            }
            let b = bytes.get_or_insert_with(|| block.as_bytes().to_vec());
            b[start..end].fill(b' ');
        }
        String::from_utf8(bytes?).ok()
    }

    /// What the Zig call whose member name starts at byte `at` of the file
    /// names, or `None` when the syntax tree has no call through a field
    /// access there.
    pub(super) fn zig_call(&self, at: usize) -> Option<Named<'a>> {
        let site = self.type_imports.zig(&self.source.path)?.calls.get(&at)?;
        let Some(path) = site else {
            return Some(Named::Value);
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
