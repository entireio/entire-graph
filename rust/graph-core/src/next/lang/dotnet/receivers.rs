//! C# receivers that follow a dot. In `Outer.Inner.Ping()` the receiver of
//! `Ping` is the chain `Outer.Inner`, which the syntax tree reads (see
//! `syntax::csharp_paths`). It is a type path when its first segment names a
//! type or a namespace and each later segment a member of the one before:
//! a namespace or a top-level type of a namespace, a nested type of a type.
//! The edge is given when the chain names the same type its whole-path
//! resolution found. Any other chain, such as a property of a field, gets
//! no edge from this pass.
//! A bare receiver, as in `Foo.Ping()`, named like a type nested in a
//! `using static` target is looked up the same way (`csharp_static_nested`):
//! only the type that lookup finds receives the static call.
//!
//! `csharp_lookup` alone looks up the first name of a path, nearest first:
//! (1) locals and parameters; (2) each enclosing type, innermost out, then
//! its bases in turn, values before nested types at each level; (3) each
//! namespace declaration, innermost out (the compilation unit last): a
//! namespace of that name inside it, then the namespace's own types, then
//! its using alias (a namespace, or a type the caller can access), then,
//! found together, the
//! types its `using` directives import and the static members and nested
//! types its `using static` directives import, where exactly one
//! declaration answers and a type with a value, or two types, is
//! ambiguous; the implicit parents of a dotted declaration come before the
//! next declaration out. A value, a tie, a name no step finds, or a level
//! the engine cannot read whole (the compilation unit when some file holds
//! a `global using` or cannot be parsed, a `using static` target named like
//! a repository type but not one, a directive under `#if`, with a syntax
//! error or with a target that is no plain path): no edge. A `using` target
//! is rooted at the first namespace, from its own outward, where its first
//! segment names a namespace or a type; one that names no declared namespace
//! or type there, such as a nested type inherited from a base, is not
//! followed. The namespace declarations and their `using` directives of
//! every C# file are read from the syntax tree, once, by the relation
//! phase's lexical scopes (`CsharpTrees`, `CsharpFacts`); the directive
//! scanner of `type_imports` still builds the type paths of the symbols,
//! and a file whose tree declares other namespaces than it read is one
//! whose types the lookup is not sure of.
//!
//! A base in a base list is looked up the same way from where it is
//! written, outside its own type's body and finding types only. It counts
//! when it names exactly one repository type of the written arity. A base
//! no repository type is named like is a library type, assumed to hide no
//! name. Any other base the lookup does not settle (an ambiguous or
//! invisible name, another arity) is unknown, and a member lookup that
//! reaches it gives no edge. An interface a class or a struct implements is
//! no base for member lookup; an interface's own base interfaces are.
//!
//! A simple name finds no generic type; a generic type that shares the name
//! and path of the one a lookup finds makes it uncertain: no edge. So do two
//! `file` types of one path in different files.
//!
//! `using static T` brings T's accessible static members (fields,
//! properties, events, methods but extension methods, constants, and the
//! members of an enum) and its accessible nested types, never an instance
//! member. An explicit interface implementation is never found by a simple
//! name.
//!
//! A member declared under `#if`, `#elif` or `#else` is in only some builds:
//! a lookup that meets one there cannot tell what the name is, as for a
//! value, and gives no edge.
//!
//! `csharp_accessible` alone decides whether a declaration takes part in a
//! lookup: one the caller cannot access, a `file` type of another file
//! included, neither binds, nor hides, nor makes a lookup ambiguous.
//!
//! Every name is compared through `same_name` or `same_path`: a verbatim
//! `@Foo` is the name `Foo`. Still, a lookup that meets a name written
//! verbatim is uncertain and gives no edge (the verbatim guard, see
//! `csharp_names`).
use super::*;
use crate::syntax::lexical::{
    Access, BaseName, Container, LocalTypes, ReceiverChain, Rooted, Scopes,
};
use crate::syntax::{path_key, same_name, same_path, spellings, UsingKind, UsingLevel};
use std::rc::Rc;

// What a receiver chain names up to one of its segments.
enum Step {
    // A type, by its full path.
    Type(String),
    // A namespace, by its full path.
    Namespace(String),
}

// One namespace declaration, or the compilation unit, as a lookup of one
// name reads it from the syntax tree: its namespace; what its using alias
// of the name names (`Some(None)` when that cannot be read); the namespaces
// its `using` directives open and the types its `using static` directives
// import, each target resolved from the namespace outward; and whether a
// directive cannot be read.
struct Level {
    namespace: String,
    alias: Option<Option<String>>,
    opened: Vec<String>,
    statics: Vec<String>,
    unreadable: bool,
}

// What a lookup of a name finds.
enum Found {
    // A type, by its full path.
    Type(String),
    // A namespace, by its full path.
    Namespace(String),
    // A using alias, by its target resolved from its namespace outward.
    Alias(String),
    // No repository type of the name: a namespace or a library type.
    Path,
    // A value, an ambiguous name, or a repository type the lookup cannot
    // see.
    Unknown,
}

// What a type, or a type and its bases, declares under one name.
enum Member {
    // A value or a type parameter, two types at one level, or a name the
    // engine cannot read: never the root of a type path.
    Value,
    // A nested type, by its full path.
    Type(String),
}

// What a base name names.
enum Base {
    // One repository type, by its full path.
    Type(String),
    // No repository type has the name.
    Library,
    // Anything else: an ambiguous or invisible name, another arity.
    Unknown,
}

// What a lookup asks a type for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    // An expression whose owner may be a known framework task type.
    TaskOwner,
    // In an expression: values and nested types.
    Any,
    // In a base list: nested types only.
    Types,
    // Through `using static`: static members, but extension methods, and
    // nested types.
    Statics,
}

/// Where a C# lookup is made from: the full paths of the types around it,
/// innermost first, and its file.
pub(super) struct Caller {
    types: Vec<String>,
    file: String,
}

/// What every C# file's syntax tree tells a type-path lookup, read once
/// from the lexical scopes of the relation phase (`CsharpTrees`).
#[derive(Default)]
pub(in crate::edges) struct CsharpFacts {
    // Every namespace a C# file declares, with its parents, and the
    // namespaces of the F# files.
    namespaces: HashSet<String>,
    // Whether a file holds a `global using` directive, or cannot be read
    // and so may hold one; and whether such a directive spells a name
    // verbatim.
    global_usings: bool,
    // Global directives participate at compilation-unit scope, including
    // aliases declared in a different file.
    globals: UsingLevel,
    task_locals: HashMap<String, std::cell::OnceCell<LocalTypes>>,
    global_verbatim: bool,
    // Whether a C# file cannot be parsed, so its namespaces are unknown.
    unread: bool,
    // The namespaces declared with a verbatim segment, with their parents.
    verbatim_namespaces: HashSet<String>,
    // The files whose type paths may lack their namespace: one that cannot
    // be read, holds a level that cannot be read whole, declares a
    // namespace with a verbatim segment, or declares namespaces other than
    // the ones the type paths were built from.
    uncertain_files: HashSet<String>,
}

impl<'a> Calls<'a> {
    /// The type path whose last segment starts at file byte `at` and
    /// receives a call in `from`; None for a chain that is not one.
    pub(super) fn csharp_type_receiver<'s>(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        scopes: Option<&'s Scopes>,
        at: usize,
    ) -> Option<&'s str> {
        let scopes = scopes?;
        let chain = scopes.receiver_chain(at)?;
        let spelling = chain.spelling.as_str();
        let owner = self.nearest(idx, from, spelling, None)?;
        let path = self.type_imports.type_path(&owner.id)?;
        self.csharp_names(from, scopes, at, chain, path)
            .then_some(spelling)
    }

    /// For a bare receiver `name` at file byte `at` that a type nested in a
    /// `using static` target there is named like: Some with the type the
    /// whole lookup finds, directly or through a using alias; None inside
    /// Some when it finds none (a local, a member such as an event, a tie,
    /// a level it cannot read whole, a verbatim declaration or directive).
    /// None when no such nested type is named like it, and the call keeps
    /// the static lookup.
    pub(super) fn csharp_static_nested(
        &self,
        from: &Symbol,
        scopes: Option<&Scopes>,
        name: &str,
        at: usize,
    ) -> Option<Option<String>> {
        let mut statics = self
            .type_imports
            .csharp_static_types(&from.file_path, at)
            .peekable();
        statics.peek()?;
        let statics: Vec<&str> = statics.collect();
        let nested: Vec<&str> = spellings(name)
            .iter()
            .flat_map(|n| self.named(n))
            .filter(|s| is_type(s) && s.language == "C#")
            .filter_map(|s| self.type_imports.type_path(&s.id))
            .filter(|path| {
                path.rsplit_once('.')
                    .is_some_and(|(parent, _)| statics.iter().any(|t| same_path(t, parent)))
            })
            .collect();
        if nested.is_empty() {
            return None;
        }
        let found = || {
            let scopes = scopes?;
            if scopes.declares_local(name, at) {
                return None;
            }
            let caller = self.csharp_caller(self.source, scopes, at)?;
            self.csharp_verbatim
                .set(scopes.verbatim_usings() || self.csharp_facts().global_verbatim);
            let found = self.csharp_lookup(&from.file_path, at, name, 0, &caller, Want::Any);
            let verbatim = self.csharp_verbatim.replace(false);
            match found {
                _ if verbatim => None,
                Found::Type(path) => Some(path),
                Found::Alias(target) => match self.csharp_target(&target, &caller)? {
                    Step::Type(path) => Some(path),
                    Step::Namespace(_) => None,
                },
                _ => None,
            }
        };
        Some(found())
    }

    // Whether `chain`, whose last segment starts at file byte `at` in
    // `from`, names the type at `path`.
    //
    // The verbatim guard: a lookup that meets a name written verbatim, in
    // the chain, in a `using` directive or a namespace name of the calling
    // file, in a `global using` of the repository, or in the declaration of
    // a type, a value or a namespace it considers, is uncertain, and the
    // chain gets no edge, as before type paths were read. The readers of
    // the syntax trees and of the candidates set `csharp_verbatim`; this is
    // the one place that reads it.
    fn csharp_names(
        &self,
        from: &Symbol,
        scopes: &Scopes,
        at: usize,
        chain: &ReceiverChain,
        path: &str,
    ) -> bool {
        self.csharp_verbatim
            .set(chain.verbatim || scopes.verbatim_usings() || self.csharp_facts().global_verbatim);
        let found = self.csharp_chain(from, scopes, at, chain);
        let verbatim = self.csharp_verbatim.replace(false);
        !verbatim && found.is_some_and(|found| same_path(&found, path))
    }

    /// The types around file byte `at` of `file`, whose lexical scopes are
    /// `scopes`; None when one of them has no symbol.
    pub(super) fn csharp_caller(&self, file: &File, scopes: &Scopes, at: usize) -> Option<Caller> {
        self.csharp_caller_in(file, scopes.enclosing(at))
    }

    // A caller in `file` inside `containers`, innermost first.
    fn csharp_caller_in<'c>(
        &self,
        file: &File,
        containers: impl Iterator<Item = &'c Container>,
    ) -> Option<Caller> {
        let types = containers
            .filter(|c| !c.module)
            .map(|container| {
                let ty = file.symbols.iter().find(|s| {
                    is_type(s)
                        && same_name(&s.name, &container.name)
                        && container.span.contains(&s.source_start_byte)
                })?;
                self.type_imports.type_path(&ty.id).map(str::to_owned)
            })
            .collect::<Option<_>>()?;
        Some(Caller {
            types,
            file: file.path.clone(),
        })
    }

    /// Whether `caller` can access a declaration with `access` made
    /// directly in the type at `declaring`, or a top-level type for None:
    /// `public` and `internal` (one assembly) and `protected internal`
    /// always; `private` from inside the declaring type, at any depth;
    /// `protected` and `private protected` also from a type deriving from
    /// it. A declaration is never more accessible than its declaring type,
    /// and a `file` type is accessible only from its own file.
    fn csharp_accessible(&self, declaring: Option<&str>, access: Access, caller: &Caller) -> bool {
        let Some(declaring) = declaring else {
            return true;
        };
        let inside = || caller.types.iter().any(|t| same_path(t, declaring));
        let allowed = match access {
            Access::Public | Access::ProtectedInternal => true,
            Access::Private => inside(),
            Access::Protected | Access::PrivateProtected => {
                inside()
                    || caller
                        .types
                        .iter()
                        .any(|t| self.csharp_derives(t, declaring))
            }
        };
        allowed && self.csharp_path_accessible(declaring, caller)
    }

    // Whether `caller` can access the type at `path`.
    fn csharp_path_accessible(&self, path: &str, caller: &Caller) -> bool {
        let (parent, access, file) = self.csharp_type_access(path);
        file.is_none_or(|f| f == caller.file) && self.csharp_accessible(parent, access, caller)
    }

    /// Whether `caller` can access the C# type `ty`.
    pub(super) fn csharp_type_accessible(&self, ty: &Symbol, caller: &Caller) -> bool {
        self.type_imports
            .type_path(&ty.id)
            .is_none_or(|path| self.csharp_path_accessible(path, caller))
    }

    // The type that declares the type at `path`, None for a top-level type;
    // the accessibility its modifiers give it, the most permissive over its
    // partial parts (parts that name one must agree; the others take the
    // default); and, for a top-level type declared `file`, its one file. A
    // type whose declaration cannot be read counts as top-level, as the
    // lookups treated every type before.
    fn csharp_type_access<'p>(&self, path: &'p str) -> (Option<&'p str>, Access, Option<&'a str>) {
        // A type of the global namespace too is read for its `file`
        // modifier.
        let parent = path.rsplit_once('.').map(|(parent, _)| parent);
        let mut access = None;
        for part in self.csharp_parts(path) {
            let Some(scopes) = self.lexical(&part.file_path) else {
                continue;
            };
            // A nested type never shares its declaring type's name, so the
            // innermost type of another name around it declares it.
            let Some(declaring) = scopes
                .enclosing(part.source_start_byte)
                .find(|c| !c.module && !same_name(&c.name, &part.name))
            else {
                let file_local = scopes
                    .container(&part.name, part.source_start_byte)
                    .is_some_and(|own| own.file_local);
                return (
                    None,
                    Access::Public,
                    file_local.then_some(part.file_path.as_str()),
                );
            };
            access = declaring
                .members
                .iter()
                .filter(|m| m.nested && same_name(&m.name, &part.name))
                .map(|m| m.access)
                .chain(access)
                .max();
        }
        match (parent, access) {
            (Some(parent), Some(access)) => (Some(parent), access, None),
            _ => (None, Access::Public, None),
        }
    }

    // Whether the type at `path` derives from the type at `base`, through
    // any number of levels.
    // A base that cannot be settled counts as deriving, so that a
    // protected member there still hides.
    fn csharp_derives(&self, path: &str, base: &str) -> bool {
        let first = self.csharp_bases(path);
        if first.1 {
            return true;
        }
        let mut level = first.0.clone();
        let mut seen = HashSet::new();
        for _ in 0..32 {
            level.retain(|p| seen.insert(path_key(p)));
            if level.is_empty() {
                return false;
            }
            if level.iter().any(|p| same_path(p, base)) {
                return true;
            }
            let bases: Vec<_> = level.iter().map(|p| self.csharp_bases(p)).collect();
            if bases.iter().any(|b| b.1) {
                return true;
            }
            level = bases.iter().flat_map(|b| b.0.clone()).collect();
        }
        false
    }

    // The full path of the type `chain` names from file byte `at` of
    // `from`: its first segment looked up, each later one a member of the
    // type or namespace before it that the caller can access. None when it
    // names no type the lookup is sure of.
    fn csharp_chain(
        &self,
        from: &Symbol,
        scopes: &Scopes,
        at: usize,
        chain: &ReceiverChain,
    ) -> Option<String> {
        let (root, rest) = chain.segments.split_first()?;
        let caller = self.csharp_caller(self.source, scopes, at)?;
        let mut step = if chain.global {
            self.csharp_in_namespace("", root, &caller)?
        } else {
            // 1. Locals and parameters.
            if scopes.declares_local(root, at) {
                return None;
            }
            match self.csharp_lookup(&from.file_path, at, root, 0, &caller, Want::Any) {
                Found::Type(path) => Step::Type(path),
                Found::Namespace(path) => Step::Namespace(path),
                Found::Alias(target) => self.csharp_target(&target, &caller)?,
                // Every repository namespace a simple name reaches was found
                // above, so the chain's own resolution could only guess.
                Found::Path | Found::Unknown => return None,
            }
        };
        for segment in rest {
            step = match step {
                Step::Type(path) => match self.csharp_member(&path, segment, &caller, Want::Any)? {
                    Member::Type(nested) => Step::Type(nested),
                    Member::Value => return None,
                },
                Step::Namespace(namespace) => {
                    self.csharp_in_namespace(&namespace, segment, &caller)?
                }
            };
        }
        match step {
            Step::Type(path) => Some(path),
            Step::Namespace(_) => None,
        }
    }

    // The namespace `name` inside `namespace` ("" for the global one), else
    // its top-level type `name` that `caller` can access and a lookup can
    // be sure of.
    fn csharp_in_namespace(&self, namespace: &str, name: &str, caller: &Caller) -> Option<Step> {
        let path = match namespace {
            "" => name.to_owned(),
            namespace => format!("{namespace}.{name}"),
        };
        if self.csharp_namespace(&path) {
            return Some(Step::Namespace(path));
        }
        self.csharp_top(namespace, name, 0, caller)?.map(Step::Type)
    }

    // What the target of a using alias names: a namespace, or a type that
    // `caller` can access and a lookup can be sure of.
    fn csharp_target(&self, target: &str, caller: &Caller) -> Option<Step> {
        if self.csharp_namespace(target) {
            return Some(Step::Namespace(target.to_owned()));
        }
        self.csharp_parts(target).next()?;
        (self.csharp_path_accessible(target, caller) && !self.csharp_uncertain(target, Some(0)))
            .then(|| Step::Type(target.to_owned()))
    }

    // Whether some file declares the namespace `path`; one declared with a
    // verbatim segment trips the verbatim guard.
    // A file that cannot be parsed may declare it: a namespace not found
    // then makes the lookup uncertain too.
    fn csharp_namespace(&self, path: &str) -> bool {
        let facts = self.csharp_facts();
        let found = facts.namespaces.contains(path);
        if facts.verbatim_namespaces.contains(path) || !found && facts.unread {
            self.csharp_verbatim.set(true);
        }
        found
    }

    // The facts of every C# file's tree, read on the first lookup from the
    // lexical scopes, which each later lookup reuses: no file is parsed for
    // them alone. A file that cannot be parsed is recorded by `lexical`.
    fn csharp_facts(&self) -> &'a CsharpFacts {
        let trees = self.csharp_trees;
        if let Some(facts) = trees.facts.get() {
            return facts;
        }
        let mut facts = CsharpFacts {
            namespaces: self.type_imports.fsharp_namespaces().clone(),
            ..Default::default()
        };
        for &path in &trees.paths {
            let Some(scopes) = self.lexical(path) else {
                facts.unread = true;
                facts.global_usings = true;
                facts.uncertain_files.insert(path.to_owned());
                continue;
            };
            if scopes.local_types().is_none() {
                facts
                    .task_locals
                    .insert(path.to_owned(), Default::default());
            }
            let levels = scopes.usings();
            let declared: HashSet<&str> = levels
                .iter()
                .map(|l| l.namespace.as_str())
                .filter(|n| !n.is_empty())
                .collect();
            if declared != self.type_imports.csharp_path_namespaces(path) {
                facts.uncertain_files.insert(path.to_owned());
            }
            for level in levels {
                for directive in level.directives.iter().filter(|d| d.global) {
                    facts.global_usings = true;
                    facts.globals.directives.push(directive.clone());
                    facts.global_verbatim |= directive.verbatim;
                }
                if level.verbatim_namespace || level.unreadable {
                    facts.uncertain_files.insert(path.to_owned());
                }
                // A compilation unit that cannot be read whole, such as a
                // directive under `#if`, may hide a `global using`.
                facts.globals.unreadable |= level.unreadable && level.namespace.is_empty();
                facts.global_usings |= facts.globals.unreadable;
                let mut namespace = level.namespace.as_str();
                while !namespace.is_empty() {
                    facts.namespaces.insert(namespace.to_owned());
                    if level.verbatim_namespace {
                        facts.verbatim_namespaces.insert(namespace.to_owned());
                    }
                    namespace = parent_namespace(namespace);
                }
            }
        }
        trees.facts.get_or_init(|| facts)
    }

    // The level `level` as a lookup of `name` reads it (see `Level`).
    // `outer` holds the levels outside it, innermost first.
    fn csharp_level(
        &self,
        level: &UsingLevel,
        outer: &[&UsingLevel],
        name: &str,
        globals: Option<&UsingLevel>,
    ) -> Level {
        let mut out = Level {
            namespace: level.namespace.clone(),
            alias: None,
            opened: vec![],
            statics: vec![],
            unreadable: level.unreadable || globals.is_some_and(|g| g.unreadable),
        };
        // A target whose first segment an outer level's alias, import or
        // static import, or a `global using` of the compilation unit, may
        // answer before a namespace member does, as C# reads it, is one the
        // engine does not follow: None.
        let resolve = |target: &str, absolute: bool, types: bool| {
            self.csharp_relative(&level.namespace, target, absolute, types, outer, globals)
        };
        let globals = globals.filter(|_| level.namespace.is_empty());
        for directive in level
            .directives
            .iter()
            .filter(|d| globals.is_none() || !d.global)
            .chain(globals.into_iter().flat_map(|g| &g.directives))
        {
            let types = !matches!(directive.kind, UsingKind::Open);
            let target = match directive.target.as_deref() {
                Some(t) => match resolve(t, directive.absolute, types) {
                    Some(found) => Some(found),
                    None => {
                        out.unreadable = true;
                        continue;
                    }
                },
                None => None,
            };
            match (&directive.kind, target) {
                (UsingKind::Alias(alias), target) if same_name(alias, name) => {
                    // Two aliases of one name are an error.
                    out.alias = match out.alias {
                        None => Some(target),
                        Some(_) => Some(None),
                    };
                }
                (UsingKind::Alias(_), _) => {}
                (UsingKind::Open, Some(target)) => out.opened.push(target),
                (UsingKind::Static, Some(target)) => out.statics.push(target),
                (_, None) => out.unreadable = true,
            }
        }
        out
    }

    // A using target looked up from `namespace` outward before it is taken
    // as written: one a directive opens names a namespace, any other
    // (`types`) a namespace or a type. Each namespace in turn is asked for
    // a member named like its first segment, then, for one of the levels
    // `outer` (the declarations around the directive's own, innermost
    // first), its directives; the compilation unit's last, with every
    // file's `global using`. The first namespace whose member answers roots
    // the target; when the whole target is no declared namespace or type
    // there, such as a nested type inherited from a base, the engine does
    // not follow it, nor a target an outer directive may answer: None.
    fn csharp_relative(
        &self,
        namespace: &str,
        target: &str,
        absolute: bool,
        types: bool,
        outer: &[&UsingLevel],
        globals: Option<&UsingLevel>,
    ) -> Option<String> {
        if absolute {
            return Some(target.to_owned());
        }
        let first = target.split('.').next().unwrap_or(target);
        let answered = |namespace: &str| {
            outer
                .iter()
                .filter(|o| o.namespace == namespace)
                .any(|o| self.csharp_answers(o, first, types))
        };
        let mut namespace = namespace;
        while !namespace.is_empty() {
            let root = format!("{namespace}.{first}");
            if self.csharp_namespace(&root) || self.type_imports.csharp_type(&root) {
                let path = format!("{namespace}.{target}");
                return (self.csharp_namespace(&path)
                    || types && self.type_imports.csharp_type(&path))
                .then_some(path);
            }
            if answered(namespace) {
                return None;
            }
            namespace = parent_namespace(namespace);
        }
        let global = !outer.is_empty()
            && globals.map_or_else(
                || self.csharp_facts().global_usings,
                |g| g.unreadable || self.csharp_answers(g, first, types),
            );
        (!global && !answered("")).then(|| target.to_owned())
    }

    // Whether a directive of the outer level `o` may answer `first`, the
    // first segment of a using target (`types` when the target may name a
    // type).
    fn csharp_answers(&self, o: &UsingLevel, first: &str, types: bool) -> bool {
        o.directives
            .iter()
            .any(|d| match (&d.kind, d.target.as_deref()) {
                (UsingKind::Alias(alias), _) => same_name(alias, first),
                (UsingKind::Open, Some(t)) => {
                    let Some(opened) =
                        self.csharp_relative(&o.namespace, t, d.absolute, false, &[], None)
                    else {
                        return true;
                    };
                    let path = format!("{opened}.{first}");
                    self.csharp_namespace(&path) || self.type_imports.csharp_type(&path)
                }
                (UsingKind::Open, None) => true,
                (UsingKind::Static, _) => types,
            })
    }

    // What `name`, with `arity` type arguments, names at file byte `at` of
    // the file at `file`, from `caller`, after locals and parameters, by
    // the order in the module doc; `want` is `Types` in a base list, where
    // only types are found.
    fn csharp_lookup(
        &self,
        file: &str,
        at: usize,
        name: &str,
        arity: usize,
        caller: &Caller,
        want: Want,
    ) -> Found {
        let task = want == Want::TaskOwner;
        let want = if task { Want::Any } else { want };
        // 2. The enclosing types, innermost first, each with its bases.
        for path in &caller.types {
            match self.csharp_member(path, name, caller, want) {
                Some(Member::Value) => return Found::Unknown,
                Some(Member::Type(nested)) => return Found::Type(nested),
                None => {}
            }
        }
        // 3. The namespace declarations, innermost first.
        let top = |namespace: &str| self.csharp_top(namespace, name, arity, caller);
        let statics = match want {
            Want::Types => Want::Types,
            _ => Want::Statics,
        };
        // A namespace of the name inside `namespace`, else its own type.
        let own = |namespace: &str| {
            let path = match namespace {
                "" => name.to_owned(),
                namespace => format!("{namespace}.{name}"),
            };
            if self.csharp_namespace(&path) {
                return Some(Found::Namespace(path));
            }
            top(namespace).map(|ty| ty.map_or(Found::Unknown, Found::Type))
        };
        // The namespace levels, read from the file's syntax tree.
        let Some(scopes) = self.lexical(file) else {
            return Found::Unknown;
        };
        if scopes.verbatim_usings() || scopes.declares_verbatim(name) {
            self.csharp_verbatim.set(true);
        }
        let raw: Vec<_> = scopes.using_levels(at).collect();
        let levels: Vec<_> = raw
            .iter()
            .enumerate()
            .map(|(k, level)| {
                let globals = task.then(|| &self.csharp_facts().globals);
                self.csharp_level(level, &raw[k + 1..], name, globals)
            })
            .collect();
        for (k, level) in levels.iter().enumerate() {
            // A directive the engine cannot read may be an alias of the
            // name or import it.
            if level.unreadable {
                return Found::Unknown;
            }
            if let Some(own) = own(&level.namespace) {
                // A member of the namespace and an alias of the declaration
                // at once are ambiguous.
                return match level.alias {
                    Some(_) => Found::Unknown,
                    None => own,
                };
            }
            match &level.alias {
                Some(Some(target)) => return Found::Alias(target.clone()),
                Some(None) => return Found::Unknown,
                None => {}
            }
            // Only the task-owner lookup includes the global directives.
            if !task && level.namespace.is_empty() && self.csharp_facts().global_usings {
                return Found::Unknown;
            }
            // A static import whose target is named like a repository type
            // but is not one, as written, may be that type reached another
            // way; one named like none is a library type, assumed to bring
            // nothing.
            if level.statics.iter().any(|target| {
                let last = target
                    .rsplit_once('.')
                    .map_or(target.as_str(), |(_, last)| last);
                self.csharp_parts(target).next().is_none()
                    && self.csharp_types(last).next().is_some()
            }) {
                return Found::Unknown;
            }
            // One level, one answer: the imported types and the static
            // imports' members and nested types together.
            let imported = level
                .opened
                .iter()
                .filter_map(|namespace| {
                    top(namespace)
                        .map(|ty| ty.map_or(Member::Value, Member::Type))
                        .or_else(|| {
                            // Count the framework import alongside repository
                            // imports, so competing declarations remain ambiguous.
                            (task
                                && namespace == "System.Threading.Tasks"
                                && matches!(name, "Task" | "ValueTask"))
                            .then(|| Member::Type(format!("{namespace}.{name}")))
                        })
                })
                .chain(
                    level
                        .statics
                        .iter()
                        .filter_map(|target| self.csharp_declared(target, name, caller, statics)),
                );
            let mut found: Vec<Member> = Vec::new();
            for member in imported {
                let known = |m: &Member| match (m, &member) {
                    (Member::Type(a), Member::Type(b)) => same_path(a, b),
                    _ => false,
                };
                if !found.iter().any(known) {
                    found.push(member);
                }
            }
            match found.pop() {
                Some(_) if !found.is_empty() => return Found::Unknown,
                Some(Member::Type(path)) => return Found::Type(path),
                Some(Member::Value) => return Found::Unknown,
                None => {}
            }
            let outer = levels.get(k + 1).map_or("", |l| l.namespace.as_str());
            let mut implicit = parent_namespace(&level.namespace);
            while implicit.len() > outer.len() {
                if let Some(own) = own(implicit) {
                    return own;
                }
                implicit = parent_namespace(implicit);
            }
        }
        // A repository type of this name that no step reaches is not
        // visible here, or is imported in a way the engine does not read.
        match self.csharp_types(name).next() {
            Some(_) => Found::Unknown,
            None => Found::Path,
        }
    }

    // The path of the top-level type `name` of `namespace` ("" for the
    // global namespace) that `caller` can access, if any; Some(None) when
    // that path is uncertain for `arity` type arguments (see
    // `csharp_uncertain`).
    fn csharp_top(
        &self,
        namespace: &str,
        name: &str,
        arity: usize,
        caller: &Caller,
    ) -> Option<Option<String>> {
        let path = match namespace {
            "" => name.to_owned(),
            namespace => format!("{namespace}.{name}"),
        };
        let found = self
            .csharp_types(name)
            .filter_map(|s| self.type_imports.type_path(&s.id))
            .find(|p| {
                same_path(p, &path)
                    && self.csharp_type_access(p).0.is_none()
                    && self.csharp_path_accessible(p, caller)
            })?;
        Some((!self.csharp_uncertain(found, Some(arity))).then(|| found.to_owned()))
    }

    // Whether the parts that share the path `path` are not one type a
    // lookup can be sure of: parts of different arities, or of another
    // arity than `arity` when one is asked for, or `file` parts in more
    // than one file.
    fn csharp_uncertain(&self, path: &str, arity: Option<usize>) -> bool {
        let mut files = HashSet::new();
        let mut arities = HashSet::new();
        let mut file_local = false;
        for part in self.csharp_parts(path) {
            files.insert(part.file_path.as_str());
            let Some(scopes) = self.lexical(&part.file_path) else {
                return true;
            };
            // An enum, no container there, declares no type parameters.
            let own = scopes.container(&part.name, part.source_start_byte);
            arities.insert(own.map_or(0, |own| own.arity));
            file_local |= own.is_some_and(|own| own.file_local);
        }
        arities.len() > 1
            || arity.is_some_and(|arity| arities.iter().any(|&a| a != arity))
            || file_local && files.len() > 1
    }

    /// Whether the repository declares a C# type of this name and number of
    /// type arguments, spelled as in ``List`1``.
    pub(super) fn csharp_declares(&self, spelled: &str) -> bool {
        let Some((name, arity)) = spelled.split_once('`') else {
            return false;
        };
        self.named(name)
            .filter(|s| is_type(s) && s.language == "C#")
            .any(|s| arity == self.csharp_type_arity(s).to_string())
    }

    // How many type parameters the C# type `ty` declares.
    fn csharp_type_arity(&self, ty: &Symbol) -> usize {
        self.lexical(&ty.file_path)
            .and_then(|s| Some(s.container(&ty.name, ty.source_start_byte)?.arity))
            .unwrap_or(0)
    }

    // The type symbol with this id.
    fn csharp_type(&self, id: &str) -> Option<&'a Symbol> {
        let named = id.split_once("#sig:").map_or(id, |(named, _)| named);
        let name = named.rsplit([':', '.']).next()?.split('#').next()?;
        self.named(name)
            .find(|s| s.id == id && is_type(s) && s.language == "C#")
    }

    // The path of the C# type that declares `method`, and its number of
    // type parameters. The parts of `Policy` and `Policy<T>` share one
    // container, so the number is read where the method is written.
    fn csharp_declaring(&self, method: &Symbol) -> Option<(&str, usize)> {
        if method.language != "C#" {
            return None;
        }
        let path = self.type_imports.type_path(&method.container_id)?;
        let scopes = self.lexical(&method.file_path)?;
        let own = scopes
            .enclosing(method.source_start_byte)
            .find(|c| !c.module)?;
        Some((path, own.arity))
    }

    // Whether the type at a path with a number of type parameters is
    // `base`, or names it, type arguments counted, in its written bases or
    // theirs. The hierarchy itself was read by name alone.
    fn csharp_has_base(&self, ty: (&str, usize), base: (&str, usize)) -> bool {
        let mut pending = vec![(ty.0.to_owned(), ty.1)];
        let mut seen: HashSet<_> = pending.iter().cloned().collect();
        while let Some((path, arity)) = pending.pop() {
            if arity == base.1 && same_path(&path, base.0) {
                return true;
            }
            for part in self.csharp_parts(&path) {
                let Some(scopes) = self.lexical(&part.file_path) else {
                    continue;
                };
                let own = scopes.container(&part.name, part.source_start_byte);
                for written in own
                    .iter()
                    .filter(|c| c.arity == arity)
                    .flat_map(|c| &c.bases)
                {
                    for next in written
                        .last()
                        .into_iter()
                        .flat_map(|n| self.csharp_types(n))
                    {
                        let Some(path) = self.type_imports.type_path(&next.id) else {
                            continue;
                        };
                        let key = (path.to_owned(), written.arity);
                        if self.csharp_type_arity(next) == written.arity
                            && seen.len() < 64
                            && seen.insert(key.clone())
                        {
                            pending.push(key);
                        }
                    }
                }
            }
        }
        false
    }

    /// The method `name` a call on the C# type `owner` runs, and whether a
    /// base declares it. Where types of one path differ in their number of
    /// type parameters, as `Policy` and `Policy<T>` do, only a method of
    /// `owner` itself or of a base it names answers.
    pub(super) fn csharp_method(
        &self,
        idx: &Index<'a>,
        owner: &str,
        name: &str,
    ) -> Option<(&'a Symbol, bool)> {
        let direct = idx.lookup(owner, name);
        let Some((owner, path)) = self
            .csharp_type(owner)
            .and_then(|ty| Some((ty, self.type_imports.type_path(&ty.id)?)))
        else {
            return direct;
        };
        // The parts of a type keep their members under one of them.
        let (method, up) = direct.or_else(|| {
            self.csharp_uncertain(path, None)
                .then(|| {
                    self.csharp_parts(path)
                        .find_map(|p| idx.lookup(&p.id, name))
                })
                .flatten()
        })?;
        let Some((base, _)) = self.csharp_declaring(method) else {
            return Some((method, up));
        };
        if !self.csharp_uncertain(base, None) {
            return Some((method, up));
        }
        let ty = (path, self.csharp_type_arity(owner));
        self.named(name)
            .filter(|s| s.kind == "method" && s.container_id == method.container_id)
            .find_map(|s| {
                let found = self.csharp_declaring(s)?;
                self.csharp_has_base(ty, found).then(|| (s, ty != found))
            })
    }

    /// The overload of `method` that takes `count` arguments, when it is the
    /// only one of its type that does, and `method` otherwise.
    pub(super) fn csharp_overload(&self, method: &'a Symbol, count: Option<usize>) -> &'a Symbol {
        // A C# receiver can bind to a declaration in another language.
        // Only C# files have these parameter facts.
        let Some(count) = count.filter(|_| method.language == "C#") else {
            return method;
        };
        let accepts = |s: &Symbol| {
            self.lexical(&s.file_path)?
                .parameter_counts(s.source_start_byte)
        };
        let mut fits = self
            .named(&method.name)
            .filter(|s| {
                s.language == "C#" && s.kind == "method" && s.container_id == method.container_id
            })
            .filter(|s| accepts(s).is_none_or(|(least, most)| (least..=most).contains(&count)))
            .filter(|s| {
                s.id == method.id || self.csharp_declaring(s) == self.csharp_declaring(method)
            });
        match (fits.next(), fits.next()) {
            (Some(only), None) if accepts(only).is_some() => only,
            _ => method,
        }
    }

    // Optional arguments are supplied by the selected interface declaration.
    // An implementation need not repeat its defaults (or its params modifier).
    pub(super) fn csharp_implementation(
        &self,
        method: &'a Symbol,
        declaration: &Symbol,
    ) -> &'a Symbol {
        let arity = |s: &Symbol| {
            self.lexical(&s.file_path)?
                .parameter_arity(s.source_start_byte)
        };
        let Some(count) = arity(declaration) else {
            return method;
        };
        self.named(&method.name)
            .find(|s| {
                s.kind == "method"
                    && s.container_id == method.container_id
                    && self.csharp_declaring(s) == self.csharp_declaring(method)
                    && arity(s) == Some(count)
            })
            .unwrap_or(method)
    }

    /// Whether the type that declares `method` implements `interface`, not
    /// only a namesake with another number of type parameters.
    pub(super) fn csharp_implements(&self, method: &Symbol, interface: &str) -> bool {
        let interface = self.csharp_type(interface);
        let found = interface.and_then(|i| {
            let path = self.type_imports.type_path(&i.id)?;
            Some((path, self.csharp_type_arity(i)))
        });
        match (self.csharp_declaring(method), found) {
            (Some(ty), Some(base)) if self.csharp_uncertain(base.0, None) => {
                self.csharp_has_base(ty, base)
            }
            _ => true,
        }
    }

    // Follow each member from its receiver. Look up a field or return type
    // in the file that declares it, then compare the resolved types.
    fn csharp_chain_result(
        &self,
        idx: &Index<'a>,
        from: &Symbol,
        class: &str,
        steps: &[(String, Option<usize>)],
    ) -> Option<bool> {
        let first = self.receiver_owner(idx, from, class, None)?;
        let mut owner = first;
        for (name, count) in steps {
            owner = if let Some(count) = count {
                let (method, _) = self.csharp_method(idx, &owner.id, name)?;
                let method = self.csharp_overload(method, Some(*count));
                let scopes = self.lexical(&method.file_path)?;
                let result = scopes.method_result(method.source_start_byte)?;
                self.receiver_owner(idx, method, result, None)?
            } else {
                let field = idx.field_declaration(&owner.id, name)?;
                self.receiver_owner(idx, field, extensions::field_type(field)?, None)?
            };
        }
        Some(first.id == owner.id)
    }

    pub(super) fn csharp_local_types<'s>(&'s self, scopes: &'s Scopes) -> Option<&'s LocalTypes> {
        if let Some(locals) = scopes.local_types() {
            return Some(locals);
        }
        // Cache only in this inventory. Another snapshot can reuse the
        // same source tree with a different set of imports and types.
        let cell = self.csharp_facts().task_locals.get(&self.source.path)?;
        Some(cell.get_or_init(|| {
            scopes.resolve_locals(&|path, global, at| {
                let previous = self.csharp_verbatim.replace(false);
                let ready = self.csharp_framework_task(scopes, path, global, at);
                !self.csharp_verbatim.replace(previous) && ready
            })
        }))
    }

    fn csharp_framework_task(&self, scopes: &Scopes, path: &str, global: bool, at: usize) -> bool {
        if self.csharp_facts().unread {
            return false;
        }
        let mut owner = path.to_owned();
        if !global {
            let Some(caller) = self.csharp_caller(self.source, scopes, at) else {
                return false;
            };
            let (root, rest) = path.split_once('.').unwrap_or((path, ""));
            match self.csharp_lookup(&caller.file, at, root, 0, &caller, Want::TaskOwner) {
                Found::Alias(target) | Found::Type(target) | Found::Namespace(target) => {
                    owner = if rest.is_empty() {
                        target
                    } else {
                        format!("{target}.{rest}")
                    };
                }
                Found::Path if root == "System" => {}
                _ => return false,
            }
        }
        // A repository type at any prefix can supply a nested lookalike.
        if !matches!(
            owner.as_str(),
            "System.Threading.Tasks.Task" | "System.Threading.Tasks.ValueTask"
        ) {
            return false;
        }
        let mut prefix = owner.as_str();
        loop {
            if self.type_imports.csharp_type(prefix) {
                return false;
            }
            let Some((parent, _)) = prefix.rsplit_once('.') else {
                return true;
            };
            prefix = parent;
        }
    }

    pub(super) fn csharp_locals(
        &self,
        idx: &Index<'a>,
        from: &Symbol,
        locals: &LocalTypes,
        body: std::ops::Range<usize>,
        vars: &mut Variables,
    ) {
        let offset = body.start;
        for local in locals.typed_locals(&body) {
            // Only the lexical ranges can supply this local. Leaving a
            // method-wide constructor or factory inference here would
            // hide the field even before or after a nested declaration.
            if matches!(
                vars.methods.get(&local.name),
                Some((_, Source::Local | Source::Factory))
            ) {
                vars.methods.remove(&local.name);
            }
            // A collection the repository declares can yield anything.
            let collection = local.collection.as_deref();
            let ours = collection.is_some_and(|c| self.csharp_declares(c));
            let chain_type = local.chain.as_ref().and_then(|(class, steps)| {
                self.csharp_chain_result(idx, from, class, steps)?
                    .then_some(class)
            });
            let entries = vars.shadows.entry(local.name.clone()).or_default();
            entries.push(variables::Shadow {
                range: local.span.start.max(offset) - offset..local.span.end.min(body.end) - offset,
                ty: if ours {
                    String::new()
                } else {
                    chain_type.unwrap_or(&local.ty).clone()
                },
                source: Source::Local,
                rust: None,
            });
        }
    }

    /// The C# types named `name`, declared with or without a verbatim `@`.
    /// A type declared with a verbatim name, or in a file whose type paths
    /// may lack their namespace, trips the verbatim guard.
    pub(super) fn csharp_types(&self, name: &str) -> std::vec::IntoIter<&'a Symbol> {
        let found: Vec<_> = spellings(name)
            .iter()
            .flat_map(|n| self.named(n))
            .filter(|s| is_type(s) && s.language == "C#")
            .collect();
        if found.iter().any(|s| {
            s.name.starts_with('@')
                || self
                    .csharp_facts()
                    .uncertain_files
                    .contains(s.file_path.as_str())
                || self
                    .type_imports
                    .type_path(&s.id)
                    .is_some_and(|p| p.split('.').any(|segment| segment.starts_with('@')))
        }) {
            self.csharp_verbatim.set(true);
        }
        found.into_iter()
    }

    // The partial parts of the C# type at `path`.
    fn csharp_parts(&self, path: &str) -> impl Iterator<Item = &'a Symbol> + '_ {
        let last = path.rsplit_once('.').map_or(path, |(_, last)| last);
        let path = path.to_owned();
        self.csharp_types(last).filter(move |s| {
            self.type_imports
                .type_path(&s.id)
                .is_some_and(|p| same_path(p, &path))
        })
    }

    // The file at `path`.
    fn csharp_file(&self, path: &str) -> Option<&'a File> {
        if path == self.source.path {
            Some(self.source)
        } else {
            self.modules.file(path)
        }
    }

    // C# member lookup of `name` in the type at `path` and its bases, most
    // derived level first, so a value at one level hides the nested types
    // of every level beyond it. None when no level declares `name` that
    // `caller` can access.
    fn csharp_member(&self, path: &str, name: &str, caller: &Caller, want: Want) -> Option<Member> {
        let mut level = vec![path.to_owned()];
        let mut seen = HashSet::new();
        for _ in 0..32 {
            level.retain(|p| seen.insert(path_key(p)));
            if level.is_empty() {
                return None;
            }
            let mut nested = Vec::new();
            for path in &level {
                match self.csharp_declared(path, name, caller, want) {
                    Some(Member::Value) => return Some(Member::Value),
                    Some(Member::Type(ty)) => nested.push(ty),
                    None => {}
                }
            }
            nested.sort_by_key(|p| path_key(p));
            nested.dedup_by(|a, b| same_path(a, b));
            match nested.len() {
                0 => {
                    let bases: Vec<_> = level.iter().map(|p| self.csharp_bases(p)).collect();
                    // A base that cannot be settled may declare the name.
                    if bases.iter().any(|b| b.1) {
                        return Some(Member::Value);
                    }
                    level = bases.iter().flat_map(|b| b.0.clone()).collect()
                }
                1 => return nested.pop().map(Member::Type),
                _ => return Some(Member::Value),
            }
        }
        // Deeper than any real hierarchy: a cycle or a guess.
        Some(Member::Value)
    }

    // The paths of the direct bases of the type at `path`, over all its
    // partial parts, resolved once per source file. A type met again while
    // its own bases are resolved, through a cycle, has none.
    // The second field tells whether a base could not be settled.
    // The third field tells whether resolving them met a verbatim name, so
    // a cached answer trips the verbatim guard as the first one did.
    fn csharp_bases(&self, path: &str) -> Rc<(Vec<String>, bool, bool)> {
        let key = path_key(path);
        if let Some(found) = self.csharp_bases.borrow().get(&key).cloned() {
            if found.2 {
                self.csharp_verbatim.set(true);
            }
            return found;
        }
        self.csharp_bases
            .borrow_mut()
            .insert(key.clone(), Rc::default());
        let outer = self.csharp_verbatim.replace(false);
        let (found, unknown) = self.csharp_read_bases(path);
        let verbatim = self
            .csharp_verbatim
            .replace(outer || self.csharp_verbatim.get());
        let bases = Rc::new((found, unknown, verbatim));
        self.csharp_bases.borrow_mut().insert(key, bases.clone());
        bases
    }

    fn csharp_read_bases(&self, path: &str) -> (Vec<String>, bool) {
        let mut bases = Vec::new();
        let mut unknown = false;
        for part in self.csharp_parts(path) {
            let (Some(scopes), Some(file)) = (
                self.lexical(&part.file_path),
                self.csharp_file(&part.file_path),
            ) else {
                continue;
            };
            let Some(declared) = scopes.container(&part.name, part.source_start_byte) else {
                continue;
            };
            let interface = part.kind == "interface";
            for base in &declared.bases {
                // The base list is outside the type's own body.
                let around = scopes
                    .enclosing(base.at)
                    .filter(|c| c.span != declared.span);
                let found = match self.csharp_caller_in(file, around) {
                    Some(caller) => self.csharp_base(&part.file_path, base, &caller),
                    None => Base::Unknown,
                };
                match found {
                    Base::Type(found) => {
                        if interface || !self.csharp_parts(&found).any(|s| s.kind == "interface") {
                            bases.push(found);
                        }
                    }
                    Base::Library => {}
                    Base::Unknown => unknown = true,
                }
            }
        }
        bases.sort_by_key(|p| path_key(p));
        bases.dedup_by(|a, b| same_path(a, b));
        (bases, unknown)
    }

    // What the base name `base`, written in the file at `file`, names from
    // `caller`: one repository type of its arity, a library type (no
    // repository type has its name), or neither.
    fn csharp_base(&self, file: &str, base: &BaseName, caller: &Caller) -> Base {
        let Some((root, rest)) = base.segments.split_first() else {
            return Base::Unknown;
        };
        let Some(last) = base.last() else {
            return Base::Unknown;
        };
        // The type whose full path is `path`, if `caller` can access it.
        let exact = |path: &str| {
            self.csharp_types(last)
                .filter_map(|s| self.type_imports.type_path(&s.id))
                .find(|p| same_path(p, path) && self.csharp_path_accessible(p, caller))
                .map(str::to_owned)
        };
        let found = match base.rooted {
            Rooted::Global => exact(&base.segments.join(".")),
            Rooted::ExternAlias => None,
            Rooted::Here => match self.csharp_lookup(
                file,
                base.at,
                root,
                // Only the last segment's type arguments are read; a
                // generic qualifier finds nothing.
                if rest.is_empty() { base.arity } else { 0 },
                caller,
                Want::Types,
            ) {
                Found::Type(mut path) => rest
                    .iter()
                    .try_for_each(|segment| {
                        match self.csharp_member(&path, segment, caller, Want::Types) {
                            Some(Member::Type(nested)) => {
                                path = nested;
                                Some(())
                            }
                            _ => None,
                        }
                    })
                    .map(|()| path),
                Found::Namespace(namespace) => exact(&format!("{namespace}.{}", rest.join("."))),
                Found::Alias(target) => exact(
                    &[target]
                        .iter()
                        .chain(rest)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("."),
                ),
                Found::Path | Found::Unknown => None,
            },
        };
        match found {
            Some(path) if !self.csharp_uncertain(&path, Some(base.arity)) => Base::Type(path),
            Some(_) => Base::Unknown,
            None if self.csharp_types(last).next().is_none() => Base::Library,
            None => Base::Unknown,
        }
    }

    // What the type at `path` declares under `name` itself, in any of its
    // partial parts, that `caller` can access and `want` asks for. Members
    // are read from the parts' syntax trees; an enum, which is no container
    // there, from its member symbols.
    fn csharp_declared(
        &self,
        path: &str,
        name: &str,
        caller: &Caller,
        want: Want,
    ) -> Option<Member> {
        let last = path.rsplit_once('.').map_or(path, |(_, last)| last);
        // A member never shares its type's name, so a symbol of that name is
        // a constructor, which simple-name lookup does not find.
        if same_name(name, last) {
            return None;
        }
        let accessible = |access| self.csharp_accessible(Some(path), access, caller);
        if self.csharp_uncertain(path, None) {
            return Some(Member::Value);
        }
        // The nested type `name`, the most permissive over the parts.
        let mut nested = None;
        for part in self.csharp_parts(path) {
            let Some(scopes) = self.lexical(&part.file_path) else {
                return Some(Member::Value);
            };
            if scopes.declares_verbatim(name) {
                self.csharp_verbatim.set(true);
            }
            let Some(declared) = scopes.container(&part.name, part.source_start_byte) else {
                // An enum's members are public and static.
                let member = |m: &Symbol| {
                    same_name(&m.name, name)
                        && !is_type(m)
                        && (m.container_id == part.id
                            || self
                                .type_imports
                                .type_path(&m.container_id)
                                .is_some_and(|p| same_path(p, path)))
                };
                let file = self.csharp_file(&part.file_path);
                if file.is_some_and(|f| {
                    f.symbols
                        .iter()
                        .any(|m| member(m) && m.name.starts_with('@'))
                }) {
                    self.csharp_verbatim.set(true);
                }
                if want != Want::Types
                    && file.is_some_and(|f| f.symbols.iter().any(member))
                    && accessible(Access::Public)
                {
                    return Some(Member::Value);
                }
                continue;
            };
            for m in declared
                .members
                .iter()
                .filter(|m| same_name(&m.name, name) && !m.explicit)
            {
                let value = match want {
                    Want::Any | Want::TaskOwner => true,
                    Want::Types => false,
                    Want::Statics => m.is_static && !m.extension,
                };
                if m.conditional && (m.nested || value) && accessible(m.access) {
                    // Only some builds hold it: what the name is cannot be
                    // read. A member this lookup does not ask for hides
                    // nothing, as without the directive.
                    return Some(Member::Value);
                } else if m.nested && m.arity > 0 {
                    // A generic namesake: the path would be uncertain.
                    return Some(Member::Value);
                } else if m.nested {
                    nested = nested.max(Some(m.access));
                } else if value && accessible(m.access) {
                    return Some(Member::Value);
                }
            }
            if want != Want::Any {
                continue;
            }
            // A record's primary-constructor parameter is a public
            // property. A type parameter, or a class's or a struct's
            // primary-constructor parameter, is visible only inside the type;
            // a field, also declared over the type's body, was read above.
            let access = if declared.properties.iter().any(|p| same_name(p, name)) {
                Access::Public
            } else {
                Access::Private
            };
            if scopes.declares_directly(name, &declared.span)
                && !declared
                    .members
                    .iter()
                    .any(|m| same_name(&m.name, name) && !m.explicit)
                && accessible(access)
            {
                return Some(Member::Value);
            }
        }
        nested
            .filter(|&access| accessible(access))
            .map(|_| Member::Type(format!("{path}.{name}")))
    }
}

// The namespace that contains `namespace`, "" for a top-level one.
fn parent_namespace(namespace: &str) -> &str {
    namespace.rsplit_once('.').map_or("", |(parent, _)| parent)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every CALLS edge as (caller qualified name, callee file and qualified
    // name, resolution), so same-named nested types in two files stay apart.
    fn relations(sources: &[(&str, &str)]) -> Vec<(String, String, String)> {
        let (edges, failures) = resolved(sources);
        assert!(failures.is_empty(), "{failures:?}");
        edges
    }

    // The edges of `relations` and the relation phase's diagnostics.
    fn resolved(sources: &[(&str, &str)]) -> (Vec<(String, String, String)>, Vec<Diagnostic>) {
        let files = sources
            .iter()
            .map(|&(path, text)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "C#".into(),
                content: text.into(),
                ..Default::default()
            })
            .collect();
        let mut inv = Inventory {
            files,
            full: true,
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for file in &mut inv.files {
            if crate::edges::full_calls::parse_counter::starved(&file.path) {
                file.facts = None;
            }
        }
        let symbols: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| {
                (
                    s.id.clone(),
                    (s.file_path.clone(), s.qualified_name.clone()),
                )
            })
            .collect();
        let mut edges = Vec::new();
        let failures = crate::edges::resolve_masked(
            &inv,
            &mut |r| {
                if r.kind == "CALLS" {
                    let (_, from) = &symbols[&r.from_id];
                    let (file, to) = &symbols[&r.to_id];
                    edges.push((from.clone(), format!("{file}:{to}"), r.resolution.clone()));
                }
            },
            &HashMap::new(),
            &HashSet::new(),
        );
        edges.sort();
        edges.dedup();
        (edges, failures)
    }

    fn calls(sources: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut edges: Vec<_> = relations(sources)
            .into_iter()
            .map(|(from, to, _)| (from, to))
            .collect();
        edges.dedup();
        edges
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut v: Vec<_> = expected
            .iter()
            .map(|&(a, b)| (a.to_owned(), b.to_owned()))
            .collect();
        v.sort();
        v
    }

    fn targets<'e>(edges: &'e [(String, String)], from: &str) -> Vec<&'e str> {
        edges
            .iter()
            .filter(|(f, _)| f == from)
            .map(|(_, t)| t.as_str())
            .collect()
    }

    const TYPES: &[(&str, &str)] = &[
        (
            "Foo.cs",
            "public class Foo { public static void Top() {} \
             public class Inner { public static void Ping() {} } }",
        ),
        (
            "Bar.cs",
            "public class Bar { public class Inner { public static void Ping() {} } }",
        ),
        (
            "Ns/Outer.cs",
            "namespace App.Core { public class Outer { public static void Top() {} \
             public class Nested { public static void Ping() {} \
             public class Deep { public static void Ping() {} } } \
             public void FromOuter() { Nested.Deep.Ping(); } \
             public class Sibling { public void FromSibling() { Nested.Deep.Ping(); } } } }",
        ),
        // A namesake of every nested type in another namespace, so that no
        // call binds by a unique name alone.
        (
            "Ns/Elsewhere.cs",
            "namespace Elsewhere { public class Nested { public static void Ping() {} \
             public class Deep { public static void Ping() {} } } \
             public class Inner { public static void Ping() {} } }",
        ),
    ];

    #[test]
    fn nested_type_paths_bind_segment_by_segment() {
        let caller = "using App.Core;\n\
            using Alias = App.Core.Outer;\n\
            using NestedAlias = App.Core.Outer.Nested;\n\
            using Core = App.Core;\n\
            public class C {\n\
            void FooTop() { Foo.Top(); }\n\
            void FooInner() { Foo.Inner.Ping(); }\n\
            void BarInner() { Bar.Inner.Ping(); }\n\
            void OuterNested() { Outer.Nested.Ping(); }\n\
            void Full() { App.Core.Outer.Nested.Ping(); }\n\
            void Global() { global::App.Core.Outer.Nested.Ping(); }\n\
            void Deep() { Outer.Nested.Deep.Ping(); }\n\
            void AliasNested() { Alias.Nested.Ping(); }\n\
            void NestedAliasDeep() { NestedAlias.Deep.Ping(); }\n\
            void NamespaceAlias() { Core.Outer.Nested.Ping(); }\n\
            }";
        let mut sources = TYPES.to_vec();
        sources.push(("C.cs", caller));
        assert_eq!(
            calls(&sources),
            pairs(&[
                ("C.AliasNested", "Ns/Outer.cs:Outer.Nested.Ping"),
                ("C.BarInner", "Bar.cs:Bar.Inner.Ping"),
                ("C.Deep", "Ns/Outer.cs:Outer.Nested.Deep.Ping"),
                ("C.FooInner", "Foo.cs:Foo.Inner.Ping"),
                ("C.FooTop", "Foo.cs:Foo.Top"),
                ("C.Full", "Ns/Outer.cs:Outer.Nested.Ping"),
                ("C.Global", "Ns/Outer.cs:Outer.Nested.Ping"),
                ("C.NamespaceAlias", "Ns/Outer.cs:Outer.Nested.Ping"),
                ("C.NestedAliasDeep", "Ns/Outer.cs:Outer.Nested.Deep.Ping"),
                ("C.OuterNested", "Ns/Outer.cs:Outer.Nested.Ping"),
                ("Outer.FromOuter", "Ns/Outer.cs:Outer.Nested.Deep.Ping"),
                (
                    "Outer.Sibling.FromSibling",
                    "Ns/Outer.cs:Outer.Nested.Deep.Ping"
                ),
            ])
        );
    }

    #[test]
    fn using_static_brings_nested_types() {
        // Elsewhere.Nested is a namesake, so only the static import can
        // choose App.Core.Outer.Nested.
        let caller = "using static App.Core.Outer;\n\
            public class S {\n\
            void Nested1() { Nested.Ping(); }\n\
            void Deep() { Nested.Deep.Ping(); }\n\
            }";
        let mut sources = TYPES.to_vec();
        sources.push(("S.cs", caller));
        let edges: Vec<_> = calls(&sources)
            .into_iter()
            .filter(|(f, _)| f.starts_with("S."))
            .collect();
        assert_eq!(
            edges,
            pairs(&[
                ("S.Deep", "Ns/Outer.cs:Outer.Nested.Deep.Ping"),
                ("S.Nested1", "Ns/Outer.cs:Outer.Nested.Ping"),
            ])
        );
        // With no namesake, the static import still binds the call as a
        // static call on the imported nested type, not by its name alone.
        let only: Vec<_> = TYPES
            .iter()
            .copied()
            .filter(|(path, _)| *path != "Ns/Elsewhere.cs")
            .collect();
        let mut sources = only;
        sources.push((
            "S.cs",
            "using static App.Core.Outer;\npublic class S { void Nested1() { Nested.Ping(); } }",
        ));
        let edges: Vec<_> = relations(&sources)
            .into_iter()
            .filter(|(f, _, _)| f == "S.Nested1")
            .collect();
        assert_eq!(
            edges,
            [(
                "S.Nested1".to_owned(),
                "Ns/Outer.cs:Outer.Nested.Ping".to_owned(),
                "type_inferred".to_owned()
            )]
        );
        // A namespace import and a static import that both bring a Nested
        // leave the name ambiguous.
        let caller = "using Elsewhere;\nusing static App.Core.Outer;\n\
            public class T {\n\
            void Nested1() { Nested.Ping(); }\n\
            void Deep() { Nested.Deep.Ping(); }\n\
            }";
        let mut sources = TYPES.to_vec();
        sources.push(("T.cs", caller));
        let edges = calls(&sources);
        assert!(targets(&edges, "T.Nested1").is_empty(), "{edges:?}");
        assert!(targets(&edges, "T.Deep").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_member_under_a_conditional_directive_hides_a_type_path() {
        // Some builds hold the property Foo or the event Bar, which hides
        // the type of that name: no type-path edge is given. The call
        // through the property is still typed from its declaration.
        let sources = [
            (
                "Lib.cs",
                "namespace Lib { public class Foo { public class Inner { public static void Ping() {} } } }",
            ),
            (
                "S.cs",
                "public static class S { public class Bar { public static void Invoke() {} } }",
            ),
            (
                "U.cs",
                "using Lib;\nusing static S;\n\
                 public class U {\n\
                 #if DEBUG\n\
                 Item Foo { get; set; }\n\
                 #endif\n\
                 void Call() { Foo.Inner.Ping(); }\n\
                 }\n\
                 public class E {\n\
                 #if DEBUG\n\
                 #else\n\
                 event System.Action Bar;\n\
                 #endif\n\
                 void Raise() { Bar.Invoke(); }\n\
                 }\n\
                 public class T { void Call() { Foo.Inner.Ping(); Bar.Invoke(); } }\n\
                 public class Item { public Item Inner; public void Ping() {} }",
            ),
        ];
        let edges = calls(&sources);
        assert_eq!(targets(&edges, "U.Call"), ["U.cs:Item.Ping"]);
        assert!(targets(&edges, "E.Raise").is_empty(), "{edges:?}");
        // A conditional field hides nothing from a base list, which finds
        // types only, nor through `using static`, which brings no instance
        // member.
        let lookups = [
            sources[0],
            (
                "S.cs",
                "public class S {\n#if DEBUG\npublic int Foo;\n#endif\n}",
            ),
            (
                "U.cs",
                "using Lib;\nusing static S;\n\
                 public class Outer {\n#if DEBUG\nint Foo;\n#endif\n\
                 public class D : Foo { void Call() { Inner.Ping(); } }\n}\n\
                 public class V { void Call() { Foo.Inner.Ping(); } }",
            ),
        ];
        let others = calls(&lookups);
        assert_eq!(targets(&others, "Outer.D.Call"), ["Lib.cs:Foo.Inner.Ping"]);
        assert_eq!(targets(&others, "V.Call"), ["Lib.cs:Foo.Inner.Ping"]);
        // Without such a member the paths bind.
        let mut t = targets(&edges, "T.Call");
        t.sort();
        assert_eq!(t, ["Lib.cs:Foo.Inner.Ping", "S.cs:S.Bar.Invoke"]);
    }

    #[test]
    fn a_value_hides_a_bare_nested_type_of_a_static_import() {
        // Each value named Foo hides S.Foo, which `using static S` brings;
        // Other.Foo, a namesake, cannot be chosen by its name either.
        let sources = [
            (
                "S.cs",
                "public static class S { public class Foo { public static void Invoke() {} } }",
            ),
            (
                "Other.cs",
                "public class Other { public class Foo { public static void Invoke() {} } }",
            ),
            (
                "U.cs",
                "using static S;\n\
                 public class U {\n\
                 event System.Action Foo;\n\
                 void Raise() { Foo.Invoke(); }\n\
                 }\n\
                 public class P {\n\
                 System.Action Foo { get; set; }\n\
                 void Raise() { Foo.Invoke(); }\n\
                 }\n\
                 public class L {\n\
                 void Raise(System.Action Foo) { Foo.Invoke(); }\n\
                 void Local() { System.Action Foo = null; Foo.Invoke(); }\n\
                 }\n\
                 public class T { void Call() { Foo.Invoke(); } }",
            ),
        ];
        let edges = calls(&sources);
        for from in ["U.Raise", "P.Raise", "L.Raise", "L.Local"] {
            assert!(targets(&edges, from).is_empty(), "{from}: {edges:?}");
        }
        // With no value of the name, the static import binds it.
        assert_eq!(targets(&edges, "T.Call"), ["S.cs:S.Foo.Invoke"]);
        // A local of one call site hides the type at that site only.
        let mut sources = sources.to_vec();
        sources[2] = (
            "U.cs",
            "using static S;\n\
             public class M {\n\
             void Both(bool x) { if (x) { System.Action Foo = null; Foo.Invoke(); } Foo.Invoke(); }\n\
             }",
        );
        let edges = calls(&sources);
        assert_eq!(targets(&edges, "M.Both"), ["S.cs:S.Foo.Invoke"]);
        // A using alias of the name names its target, not the static import's.
        sources[2] = (
            "U.cs",
            "using static S;\nusing Foo = Other.Foo;\n\
             public class A { void Call() { Foo.Invoke(); } }",
        );
        let edges = calls(&sources);
        assert_eq!(targets(&edges, "A.Call"), ["Other.cs:Other.Foo.Invoke"]);
    }

    #[test]
    fn values_and_ambiguous_paths_get_no_type_edge() {
        let sources = [
            (
                "Lib.cs",
                "namespace Lib { public class Foo { public class Inner { public static void Ping() {} } }\n\
                 public class Holder { public Item Inner; }\n\
                 public class Item { public void Ping() {} } }",
            ),
            // The top-level Lib.Inner sits in a file of its own, so that
            // `Lib.cs:Foo.Inner.Ping` can only be Lib.Foo.Inner.Ping.
            (
                "LibInner.cs",
                "namespace Lib { public class Inner { public static void Ping() {} } }",
            ),
            (
                "Other.cs",
                "namespace Other { public class Foo { public class Inner { public static void Ping() {} } } }",
            ),
            (
                "Use.cs",
                "using Lib;\nusing Other;\n\
                 public class Field { private Lib.Holder Foo; void M() { Foo.Inner.Ping(); } }\n\
                 public class Use {\n\
                 private Lib.Item Inner;\n\
                 void Param(Lib.Holder Foo) { Foo.Inner.Ping(); }\n\
                 void Local() { Lib.Holder Foo = null; Foo.Inner.Ping(); }\n\
                 void Both() { Foo.Inner.Ping(); }\n\
                 void Missing() { Gone.Inner.Ping(); }\n\
                 void This() { this.Inner.Ping(); }\n\
                 void Qualified() { Lib.Foo.Inner.Ping(); Other.Foo.Inner.Ping(); }\n\
                 }",
            ),
        ];
        let edges = calls(&sources);
        // A field, parameter or local named Foo hides the type Foo: the call
        // goes to the member's type, never to Foo.Inner.
        assert_eq!(targets(&edges, "Field.M"), ["Lib.cs:Item.Ping"]);
        assert_eq!(targets(&edges, "Use.Param"), ["Lib.cs:Item.Ping"]);
        assert!(
            !targets(&edges, "Use.Local")
                .iter()
                .any(|t| t.ends_with("Inner.Ping")),
            "{edges:?}"
        );
        // Two imported namespaces both declare Foo.Inner.
        assert!(targets(&edges, "Use.Both").is_empty(), "{edges:?}");
        assert!(targets(&edges, "Use.Missing").is_empty(), "{edges:?}");
        // `this.Inner` is the field, not the type Lib.Inner.
        assert!(
            !targets(&edges, "Use.This")
                .iter()
                .any(|t| t.ends_with("Inner.Ping")),
            "{edges:?}"
        );
        assert_eq!(
            targets(&edges, "Use.Qualified"),
            ["Lib.cs:Foo.Inner.Ping", "Other.cs:Foo.Inner.Ping"]
        );
    }

    // Foo.Inner is a type path, and Holder has a field Inner of type Item.
    const HOLDER: (&str, &str) = (
        "Lib.cs",
        "namespace Lib { public class Foo { public class Inner { public static void Ping() {} } }\n\
         public class value { public class Inner { public static void Ping() {} } }\n\
         public class Holder { public Item Inner; }\n\
         public class Item { public void Ping() {} } }",
    );

    #[test]
    fn verbatim_names_are_the_names_they_spell() {
        // `@Foo` declares the variable Foo, and `@Foo.Inner` spells Foo.Inner,
        // whatever declares the value: the value hides the type Foo. A base
        // type spelled with or without `@` is the same type, and its field
        // Foo hides the type too. Whatever is right, the verbatim guard
        // gives none of these calls an edge.
        let sources = [
            HOLDER,
            (
                "Use.cs",
                "using Lib;\n\
                 public class Field { private Holder @Foo; void M() { Foo.Inner.Ping(); } }\n\
                 public class Prop { Holder @Foo { get; set; } void M() { Foo.Inner.Ping(); } }\n\
                 public class Base { public Holder Foo; }\n\
                 public class @Verbatim { public Holder Foo; }\n\
                 public class SpelledBase : @Base { void M() { Foo.Inner.Ping(); } }\n\
                 public class PlainBase : Verbatim { void M() { Foo.Inner.Ping(); } }\n\
                 public class BothBase : @Verbatim { void M() { Foo.Inner.Ping(); } }\n\
                 public class Use {\n\
                 void Param(Holder @Foo) { Foo.Inner.Ping(); }\n\
                 void Local() { Holder @Foo = null; Foo.Inner.Ping(); }\n\
                 void Spelled(Holder Foo) { @Foo.Inner.Ping(); }\n\
                 void Pattern(object o) { if (o is Holder @Foo) { Foo.Inner.Ping(); } }\n\
                 void Out() { Make(out var @Foo); Foo.Inner.Ping(); }\n\
                 void Each(Holder[] hs) { foreach (var @Foo in hs) { Foo.Inner.Ping(); } }\n\
                 void Using() { using (var @Foo = Get()) { Foo.Inner.Ping(); } }\n\
                 void Lambda() { System.Action<Holder> a = (Holder @Foo) => Foo.Inner.Ping(); }\n\
                 void Implicit() { System.Action<Holder> a = @Foo => Foo.Inner.Ping(); }\n\
                 void Query(Holder[] hs) { var q = from @Foo in hs select Foo.Inner.Ping(); }\n\
                 void Type() { @Foo.Inner.Ping(); }\n\
                 static void Make(out Holder h) { h = null; }\n\
                 static Holder Get() => null;\n\
                 }",
            ),
        ];
        let edges = calls(&sources);
        for from in [
            "Field.M",
            "Prop.M",
            "SpelledBase.M",
            "PlainBase.M",
            "BothBase.M",
            "Use.Param",
            "Use.Local",
            "Use.Spelled",
            "Use.Pattern",
            "Use.Out",
            "Use.Each",
            "Use.Using",
            "Use.Lambda",
            "Use.Implicit",
            "Use.Query",
        ] {
            assert!(
                !targets(&edges, from).contains(&"Lib.cs:Foo.Inner.Ping"),
                "{from}: {edges:?}"
            );
        }
        // With no value named Foo, `@Foo.Inner` is the type path, but it is
        // written verbatim: no edge.
        assert!(targets(&edges, "Use.Type").is_empty(), "{edges:?}");
    }

    #[test]
    fn accessor_value_is_a_value() {
        // `value` in a set, init, add or remove accessor is the implicit
        // parameter, never the type `value`; elsewhere, the getter of a
        // property with a setter included, it is the type.
        let sources = [
            HOLDER,
            (
                "Use.cs",
                "using Lib;\n\
                 public class P {\n\
                 Holder Set { set { value.Inner.Ping(); } }\n\
                 Holder Init { init { value.Inner.Ping(); } }\n\
                 Holder this[int i] { set { value.Inner.Ping(); } }\n\
                 event System.Action<Holder> Add { add { value.Inner.Ping(); } remove {} }\n\
                 event System.Action<Holder> Remove { add {} remove { value.Inner.Ping(); } }\n\
                 Holder Nested { set { System.Action a = () => value.Inner.Ping(); } }\n\
                 Holder Get { get { value.Inner.Ping(); return null; } }\n\
                 Holder Both { get { value.Inner.Ping(); return null; } set {} }\n\
                 void M() { value.Inner.Ping(); }\n\
                 Holder VerbatimSet { set { @value.Inner.Ping(); } }\n\
                 void VerbatimM() { @value.Inner.Ping(); }\n\
                 }",
            ),
        ];
        let edges = calls(&sources);
        let wrong: Vec<_> = edges
            .iter()
            .filter(|(_, to)| to == "Lib.cs:value.Inner.Ping")
            .map(|(from, _)| from.as_str())
            .collect();
        // `@value` spells the same name as `value`: the parameter in a
        // setter, the type elsewhere, where the verbatim guard still gives
        // it no edge.
        assert_eq!(wrong, ["P.Both", "P.Get", "P.M"], "{edges:?}");
    }

    #[test]
    fn verbatim_twins_of_keywords_are_names() {
        // The keyword `global::` names the global namespace; `@global::`
        // qualifies by the using alias `@global` and so never binds the
        // global N.Tool. An alias named like a namespace elsewhere names its
        // target. In a file whose using directive spells `@global`, the
        // verbatim guard gives no chain an edge.
        let types = [
            (
                "N.cs",
                "namespace N { public class Tool { public static void Ping() {} } }",
            ),
            (
                "Other.cs",
                "namespace Other { public class Tool { public static void Ping() {} } }",
            ),
            (
                "OtherN.cs",
                "namespace Other.N { public class Tool { public static void Ping() {} } }",
            ),
            (
                "Core.cs",
                "namespace Elsewhere.Core { public class Tool { public static void Ping() {} } }",
            ),
        ];
        let mut sources = types.to_vec();
        sources.push((
            "Use.cs",
            "using @global = Other;\nusing Core = Other;\nusing Elsewhere;\n\
             class U {\n\
             void Keyword() { global::N.Tool.Ping(); }\n\
             void Verbatim() { @global::N.Tool.Ping(); }\n\
             void Dotted() { @global.N.Tool.Ping(); }\n\
             void Alias() { Core.Tool.Ping(); }\n\
             }",
        ));
        let edges = calls(&sources);
        for from in ["U.Keyword", "U.Verbatim", "U.Dotted", "U.Alias"] {
            assert!(
                !targets(&edges, from)
                    .iter()
                    .any(|t| t.ends_with("Tool.Ping")),
                "{from}: {edges:?}"
            );
        }
        let mut sources = types.to_vec();
        sources.push((
            "Use.cs",
            "using Core = Other;\nusing Elsewhere;\n\
             class U {\n\
             void Keyword() { global::N.Tool.Ping(); }\n\
             void Alias() { Core.Tool.Ping(); }\n\
             }",
        ));
        let edges = calls(&sources);
        assert_eq!(targets(&edges, "U.Keyword"), ["N.cs:Tool.Ping"]);
        assert_eq!(targets(&edges, "U.Alias"), ["Other.cs:Tool.Ping"]);

        // `this` and `base` are the instance and form no receiver chain; the
        // field Inner is found by the member pass. `@this` and `@base` are
        // variables, so their chains get no type edge (a type declared as
        // `@this` is not found as a path root at all, so the chain test in
        // `syntax::csharp_paths` is what tells them from the keywords). The
        // implicit type `var` declares nothing, while `@var` declares the
        // variable var, which hides the type var. The verbatim declarations
        // sit in a type and a file of their own, so the guard leaves `var` in
        // W alone.
        let sources = [
            HOLDER,
            (
                "Var.cs",
                "namespace Lib { public class var { public class Inner { \
                 public static void Ping() {} } } }",
            ),
            (
                "Use.cs",
                "using Lib;\n\
                 public class Root { public Item Inner; }\n\
                 public class W : Root {\n\
                 void This() { this.Inner.Ping(); }\n\
                 void Base() { base.Inner.Ping(); }\n\
                 void Var() { var x = new Holder(); var.Inner.Ping(); }\n\
                 }",
            ),
            (
                "Verbatim.cs",
                "using Lib;\n\
                 public class V : Root {\n\
                 void VerbatimThis(Holder @this) { @this.Inner.Ping(); }\n\
                 void VerbatimBase(Holder @base) { @base.Inner.Ping(); }\n\
                 void VerbatimVar() { var @var = new Holder(); @var.Inner.Ping(); }\n\
                 }",
            ),
        ];
        let edges = calls(&sources);
        for from in ["W.This", "W.Base"] {
            assert_eq!(
                targets(&edges, from),
                ["Lib.cs:Item.Ping"],
                "{from}: {edges:?}"
            );
        }
        for from in ["V.VerbatimThis", "V.VerbatimBase", "V.VerbatimVar"] {
            assert!(
                !targets(&edges, from)
                    .iter()
                    .any(|t| t.ends_with("Inner.Ping")),
                "{from}: {edges:?}"
            );
        }
        assert_eq!(targets(&edges, "W.Var"), ["Var.cs:var.Inner.Ping"]);
    }

    #[test]
    fn the_first_segment_is_resolved_before_the_path() {
        // The global Logger, found before the using, has a property Default:
        // Logger.Default is no type, even though Acme.Logger.Default is one.
        let sources = [
            (
                "Log.cs",
                "public class Logger { public static Item Default => null; } \
                 public class Item { public void Info() {} }",
            ),
            (
                "Acme.cs",
                "namespace Acme { public class Logger { \
                 public class Default { public static void Info() {} } } }",
            ),
            (
                "Use.cs",
                "using Acme;\nclass U { void M() { Logger.Default.Info(); } }",
            ),
        ];
        let edges = calls(&sources);
        assert!(
            !targets(&edges, "U.M").contains(&"Acme.cs:Logger.Default.Info"),
            "{edges:?}"
        );
        // A nested type inherited from a base class is a member too, and
        // hides the enclosing type's namesake. The receiver pass cannot yet
        // name Base.Nested from Sibling, so the call gets no edge rather than
        // the hidden Outer.Nested.Deep.Ping.
        let sources = [
            (
                "Base.cs",
                "namespace N { class Base { public class Nested { public class Deep { \
                 public static void Ping() {} } } } }",
            ),
            (
                "Outer.cs",
                "namespace N { class Outer { public class Nested { public class Deep { \
                 public static void Ping() {} } } \
                 class Sibling : Base { void M() { Nested.Deep.Ping(); } } \
                 class Own { void M() { Nested.Deep.Ping(); } } } }",
            ),
        ];
        let edges = calls(&sources);
        assert!(targets(&edges, "Outer.Sibling.M").is_empty(), "{edges:?}");
        assert_eq!(
            targets(&edges, "Outer.Own.M"),
            ["Outer.cs:Outer.Nested.Deep.Ping"]
        );
    }

    // A type Foo with a nested Inner, as a member of another type.
    const FOO: &str = "public class Foo { public class Inner { public static void Ping() {} } }";

    // The caller U.M with a value Foo, declared by `decl`, at `level`. Foo
    // as a type path binds through `using Lib;` (Lib.cs:Foo.Inner.Ping), or,
    // with `nested`, to a type Foo one level beyond the value
    // (in Use.cs) and Lib stays unimported. The engine names a
    // type nested in a base only through a static import of that base, so
    // each such base is also imported statically. `call` is the caller.
    fn level_source(
        level: &str,
        decl: &str,
        call: &str,
        nested: bool,
    ) -> Vec<(&'static str, String)> {
        let foo = if nested { FOO } else { "" };
        let import = |holder: &str| match nested {
            true => format!("using static {holder};"),
            false => "using Lib;".to_owned(),
        };
        let use_cs = match level {
            "type" => format!(
                "{}\npublic class B0 {{ {foo} }}\npublic class U : B0 {{ {decl} {call} }}",
                import("B0")
            ),
            "base" => format!(
                "{}\npublic class B1 {{ {foo} }}\npublic class B0 : B1 {{ {decl} }}\n\
                 public class U : B0 {{ {call} }}",
                import("B1")
            ),
            "base of base" => format!(
                "{}\npublic class B2 {{ {foo} }}\npublic class B1 : B2 {{ {decl} }}\n\
                 public class B0 : B1 {{ }}\npublic class U : B0 {{ {call} }}",
                import("B2")
            ),
            "enclosing type" if nested => format!(
                "public class OO {{ {foo} public class O {{ {decl} \
                 public class U {{ {call} }} }} }}"
            ),
            "enclosing type" => format!(
                "using Lib;\npublic class OO {{ public class O {{ {decl} \
                 public class U {{ {call} }} }} }}"
            ),
            // The static import sits in namespace App, so its members come
            // before the global namespace's type Foo.
            "using static" if nested => {
                format!(
                    "{FOO}\nnamespace App {{ using static Stat.S;\npublic class U {{ {call} }} }}"
                )
            }
            "using static" => {
                format!("using Lib;\nusing static Stat.S;\npublic class U {{ {call} }}")
            }
            _ => unreachable!("{level}"),
        };
        let mut sources = vec![(HOLDER.0, HOLDER.1.to_owned()), ("Use.cs", use_cs)];
        if level == "using static" {
            let stat = if decl.starts_with("enum") {
                format!("namespace Stat {{ public {decl} }}")
            } else {
                format!("namespace Stat {{ public static class S {{ {decl} }} }}")
            };
            sources.push(("Stat.cs", stat));
        }
        sources
    }

    fn caller_targets(sources: &[(&'static str, String)]) -> Vec<String> {
        let sources: Vec<_> = sources.iter().map(|(p, t)| (*p, t.as_str())).collect();
        calls(&sources)
            .into_iter()
            .filter_map(|(from, to)| matches!(from.as_str(), "U.M" | "OO.O.U.M").then_some(to))
            .collect()
    }

    #[test]
    fn a_value_at_any_level_hides_the_type_path() {
        // Each value kind at each level where C# allows it. Impossible cells:
        // a parameter or local is no member, so it sits only in the caller
        // (level "type"); an enum member belongs to an enum, which declares
        // no methods, nests no types and is never a base, so it reaches a
        // caller only through `using static`.
        let call = "void M() { Foo.Inner.Ping(); }";
        let members = [
            ("field", "public static Lib.Holder Foo;"),
            ("property", "public static Lib.Holder Foo { get; set; }"),
            ("method group", "public static Lib.Holder Foo() => null;"),
            ("event", "public static event System.Action Foo;"),
            ("constant", "public const int Foo = 1;"),
        ];
        let levels = [
            "type",
            "base",
            "base of base",
            "enclosing type",
            "using static",
        ];
        let mut cells = vec![];
        for level in levels {
            for (kind, decl) in members {
                // A static member everywhere a static import needs one, an
                // instance member elsewhere.
                let decl = if level == "using static" {
                    decl.to_owned()
                } else {
                    decl.replace("static ", "")
                };
                cells.push((kind, level, decl, call.to_owned()));
            }
        }
        cells.push((
            "parameter",
            "type",
            String::new(),
            "void M(Lib.Holder Foo) { Foo.Inner.Ping(); }".into(),
        ));
        cells.push((
            "local",
            "type",
            String::new(),
            "void M() { Lib.Holder Foo = null; Foo.Inner.Ping(); }".into(),
        ));
        cells.push((
            "enum member",
            "using static",
            "enum S { Foo }".into(),
            call.to_owned(),
        ));
        assert_eq!(cells.len(), 28);
        for (kind, level, decl, call) in &cells {
            for nested in [false, true] {
                let found = caller_targets(&level_source(level, decl, call, nested));
                assert!(
                    !found.iter().any(|t| t.ends_with("Inner.Ping")),
                    "{kind} at {level} (nested {nested}): {found:?}"
                );
            }
        }
        // Nothing hides Foo: the type path keeps its edge at every level.
        for level in levels {
            let target = match level {
                "type" => "Use.cs:B0.Foo.Inner.Ping",
                "base" => "Use.cs:B1.Foo.Inner.Ping",
                "base of base" => "Use.cs:B2.Foo.Inner.Ping",
                "enclosing type" => "Use.cs:OO.Foo.Inner.Ping",
                "using static" => "Use.cs:Foo.Inner.Ping",
                _ => unreachable!(),
            };
            for (nested, expected) in [(false, "Lib.cs:Foo.Inner.Ping"), (true, target)] {
                let found = caller_targets(&level_source(level, "", call, nested));
                assert_eq!(found, [expected], "control at {level} (nested {nested})");
            }
        }
        // A type of the global namespace comes before the usings of the
        // compilation unit, so a static import's value Foo there does not
        // hide it.
        let sources = vec![
            (HOLDER.0, HOLDER.1.to_owned()),
            (
                "Use.cs",
                format!("using static Stat.S;\n{FOO}\npublic class U {{ {call} }}"),
            ),
            (
                "Stat.cs",
                "namespace Stat { public static class S { public static Lib.Holder Foo; } }"
                    .to_owned(),
            ),
        ];
        assert_eq!(caller_targets(&sources), ["Use.cs:Foo.Inner.Ping"]);
    }

    #[test]
    fn a_derived_value_hides_an_inherited_nested_type() {
        // The static import makes Base.Foo.Inner a candidate for the whole
        // chain, but U's property Foo, one level nearer, is what Foo names.
        let sources = [(
            "Use.cs",
            "using static Base;\n\
             public class Base { public class Foo { public class Inner { \
             public static void Ping() {} } } }\n\
             public class Holder { public Item Inner; }\n\
             public class Item { public void Ping() {} }\n\
             public class U : Base { public new Holder Foo { get; set; } \
             void M() { Foo.Inner.Ping(); } }\n\
             public class V : Base { void M() { Foo.Inner.Ping(); } }",
        )];
        let edges = calls(&sources);
        assert_eq!(targets(&edges, "U.M"), ["Use.cs:Item.Ping"], "{edges:?}");
        assert_eq!(
            targets(&edges, "V.M"),
            ["Use.cs:Base.Foo.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn a_constructor_is_no_value() {
        // A constructor carries its type's name but is no member a simple
        // name finds, so `Outer` is still the type, from inside it and from
        // a derived type.
        let sources = [(
            "Use.cs",
            "public class Outer { public Outer() {} \
             public class Inner { public static void Ping() {} } \
             void M() { Outer.Inner.Ping(); } }\n\
             public class D : Outer { public D() {} void M() { Outer.Inner.Ping(); } }",
        )];
        let edges = calls(&sources);
        assert_eq!(
            targets(&edges, "Outer.M"),
            ["Use.cs:Outer.Inner.Ping"],
            "{edges:?}"
        );
        assert_eq!(
            targets(&edges, "D.M"),
            ["Use.cs:Outer.Inner.Ping"],
            "{edges:?}"
        );
    }

    // A public Lib.Foo and Lib.Holder with a field Inner, for the
    // accessibility tests: `Foo.Inner.Ping()` binds Lib.cs:Foo.Inner.Ping
    // through `using Lib;` unless a nearer accessible declaration hides it.
    const LIB: (&str, &str) = (
        "Lib.cs",
        "namespace Lib { public class Foo { public static void Ping() {} \
         public class Inner { public static void Ping() {} } }\n\
         public class Holder { public Item Inner; }\n\
         public class Item { public void Ping() {} } }",
    );

    fn edges_of(sources: &[(&str, String)]) -> Vec<(String, String)> {
        let sources: Vec<_> = sources.iter().map(|(p, t)| (*p, t.as_str())).collect();
        calls(&sources)
    }

    #[test]
    fn an_inaccessible_nested_type_of_a_static_import_neither_binds_nor_blocks() {
        // `using static S;` imports only the nested types the caller can
        // access, so the private S.Foo does not make Foo ambiguous with
        // Lib.Foo, as an accessible one does; inside S it is what Foo names.
        let source = |access: &str| {
            vec![
                (LIB.0, LIB.1.to_owned()),
                (
                    "S.cs",
                    format!(
                        "public static class S {{ {access} class Foo {{ public static void Ping() {{}} }} \
                         static void Inside() {{ Foo.Ping(); }} }}"
                    ),
                ),
                (
                    "Use.cs",
                    "using Lib;\nusing static S;\nclass U { void M() { Foo.Ping(); } }".to_owned(),
                ),
            ]
        };
        let edges = edges_of(&source("private"));
        assert_eq!(targets(&edges, "U.M"), ["Lib.cs:Foo.Ping"], "{edges:?}");
        assert_eq!(
            targets(&edges, "S.Inside"),
            ["S.cs:S.Foo.Ping"],
            "{edges:?}"
        );
        let edges = edges_of(&source("public"));
        assert!(targets(&edges, "U.M").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_private_member_hides_only_inside_its_declaring_type() {
        // A private member of a base, of a base of a base, or of a type a
        // `using static` imports does not hide the path from a caller
        // outside that type, and does from a caller inside it.
        let members = [
            ("field", "private static Lib.Holder Foo;"),
            ("property", "private static Lib.Holder Foo { get; set; }"),
            ("method", "private static Lib.Holder Foo() => null;"),
            ("nested type", "private class Foo { }"),
        ];
        let inside = "static void Inside() { Foo.Inner.Ping(); }";
        let call = "void M() { Foo.Inner.Ping(); }";
        for (kind, decl) in members {
            for level in ["base", "base of base", "using static"] {
                let use_cs = match level {
                    "base" => format!(
                        "using Lib;\npublic class B0 {{ {decl} {inside} }}\n\
                         public class U : B0 {{ {call} }}"
                    ),
                    "base of base" => format!(
                        "using Lib;\npublic class B1 {{ {decl} {inside} }}\n\
                         public class B0 : B1 {{ }}\npublic class U : B0 {{ {call} }}"
                    ),
                    _ => format!(
                        "using Lib;\nusing static B0;\n\
                         public static class B0 {{ {decl} {inside} }}\npublic class U {{ {call} }}"
                    ),
                };
                let edges = edges_of(&[(LIB.0, LIB.1.to_owned()), ("Use.cs", use_cs)]);
                // The member pass may still type the inherited private field
                // (Lib.cs:Item.Ping); only the type path is asserted here.
                assert!(
                    targets(&edges, "U.M").contains(&"Lib.cs:Foo.Inner.Ping"),
                    "{kind} at {level}: {edges:?}"
                );
                let found: Vec<_> = edges
                    .iter()
                    .filter(|(from, to)| from.ends_with(".Inside") && to == "Lib.cs:Foo.Inner.Ping")
                    .collect();
                assert!(found.is_empty(), "{kind} at {level}: {edges:?}");
            }
        }
    }

    #[test]
    fn a_protected_member_hides_for_a_derived_caller_only() {
        // `protected` and `private protected` reach a type deriving from
        // the declaring type, and a type nested in one; `protected internal`
        // reaches every caller.
        for access in ["protected", "private protected", "protected internal"] {
            let use_cs = format!(
                "using Lib;\nusing static B;\n\
                 public class B {{ {access} static Lib.Holder Foo; }}\n\
                 public class D : B {{ void M() {{ Foo.Inner.Ping(); }} \
                 class N {{ void M() {{ Foo.Inner.Ping(); }} }} }}\n\
                 public class V {{ void M() {{ Foo.Inner.Ping(); }} }}"
            );
            let edges = edges_of(&[(LIB.0, LIB.1.to_owned()), ("Use.cs", use_cs)]);
            for from in ["D.M", "N.M"] {
                assert!(
                    !targets(&edges, from).contains(&"Lib.cs:Foo.Inner.Ping"),
                    "{access} from {from}: {edges:?}"
                );
            }
            let unrelated = targets(&edges, "V.M");
            if access == "protected internal" {
                assert!(unrelated.is_empty(), "{access}: {edges:?}");
            } else {
                assert_eq!(unrelated, ["Lib.cs:Foo.Inner.Ping"], "{access}: {edges:?}");
            }
        }
    }

    #[test]
    fn a_private_member_of_an_enclosing_type_hides() {
        // The caller is inside the enclosing type, at any depth.
        let use_cs = "using Lib;\n\
            public class O { private Lib.Holder Foo; \
            public class U { void M() { Foo.Inner.Ping(); } \
            public class W { void M() { Foo.Inner.Ping(); } } } }";
        let edges = edges_of(&[(LIB.0, LIB.1.to_owned()), ("Use.cs", use_cs.to_owned())]);
        for from in ["U.M", "W.M"] {
            assert!(
                !targets(&edges, from).contains(&"Lib.cs:Foo.Inner.Ping"),
                "{from}: {edges:?}"
            );
        }
    }

    #[test]
    fn default_accessibility_of_nested_and_top_level_types() {
        // Without a modifier a nested type of a class or a struct is
        // private, one of an interface public, and a top-level type internal,
        // which every caller of the one assembly reaches. A private type's
        // public nested type is no more accessible than it is.
        let use_cs = |stat: &str| {
            format!(
                "using Lib;\nusing static {stat};\n\
                 public static class C {{ class Foo {{ public class Inner {{ public static void Ping() {{}} }} }} }}\n\
                 public struct T {{ class Foo {{ public class Inner {{ public static void Ping() {{}} }} }} }}\n\
                 public interface I {{ class Foo {{ public class Inner {{ public static void Ping() {{}} }} }} }}\n\
                 public static class P {{ class Hidden {{ public class Foo {{ public class Inner {{ \
                 public static void Ping() {{}} }} }} }} }}\n\
                 public class U {{ void M() {{ Foo.Inner.Ping(); }} }}"
            )
        };
        for stat in ["C", "T", "P.Hidden"] {
            let edges = edges_of(&[(LIB.0, LIB.1.to_owned()), ("Use.cs", use_cs(stat))]);
            assert_eq!(
                targets(&edges, "U.M"),
                ["Lib.cs:Foo.Inner.Ping"],
                "{stat}: {edges:?}"
            );
        }
        // The interface's public Foo and Lib.Foo are both imported.
        let edges = edges_of(&[(LIB.0, LIB.1.to_owned()), ("Use.cs", use_cs("I"))]);
        assert!(targets(&edges, "U.M").is_empty(), "{edges:?}");
        // A top-level type without a modifier binds from another file.
        let edges = edges_of(&[
            (
                "Top.cs",
                "namespace App { class Top { public class Inner { public static void Ping() {} } } }"
                    .to_owned(),
            ),
            (
                "Use.cs",
                "using App;\nclass U { void M() { Top.Inner.Ping(); } }".to_owned(),
            ),
        ]);
        assert_eq!(
            targets(&edges, "U.M"),
            ["Top.cs:Top.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn a_record_parameter_is_a_public_property() {
        // A record's primary-constructor parameter is a public property,
        // which hides the path in a derived record; its private field and
        // its type parameter do not, nor does a class's primary-constructor
        // parameter.
        let use_cs = "using Lib;\n\
            public record P(Lib.Holder Foo);\n\
            public record DP : P { DP() : base(null) {} void M() { Foo.Inner.Ping(); } }\n\
            public record F { private static Lib.Holder Foo; }\n\
            public record DF : F { void M() { Foo.Inner.Ping(); } }\n\
            public record G<Foo>;\n\
            public record DG : G<int> { void M() { Foo.Inner.Ping(); } }\n\
            public class C(Lib.Holder Foo);\n\
            public class DC : C { DC() : base(null) {} void M() { Foo.Inner.Ping(); } }";
        let edges = edges_of(&[(LIB.0, LIB.1.to_owned()), ("Use.cs", use_cs.to_owned())]);
        assert!(
            !targets(&edges, "DP.M").contains(&"Lib.cs:Foo.Inner.Ping"),
            "{edges:?}"
        );
        for from in ["DF.M", "DG.M", "DC.M"] {
            assert!(
                targets(&edges, from).contains(&"Lib.cs:Foo.Inner.Ping"),
                "{from}: {edges:?}"
            );
        }
    }

    // A Lib.Foo whose nested Inner has a static Ping, for the tests below.
    const LIB_FOO: (&str, &str) = (
        "Lib.cs",
        "namespace Lib { public class Foo { public static class Inner { public static void Ping() {} } } }",
    );

    #[test]
    fn a_verbatim_declared_type_is_found_by_either_spelling() {
        // `class @Foo` declares the type Foo of namespace App, which comes
        // before the type Lib.Foo that `using Lib;` imports, however the
        // call spells it. A candidate declared verbatim trips the verbatim
        // guard, so the call gets no edge: never the hidden
        // Lib.Foo.Inner.Ping.
        let sources = [
            LIB_FOO,
            (
                "A.cs",
                "using Lib; namespace App { public class @Foo { public static class Inner { \
                 public static void Ping() {} } } \
                 public class C { void Call() { Foo.Inner.Ping(); } \
                 void Call2() { @Foo.Inner.Ping(); } } }",
            ),
        ];
        let edges = calls(&sources);
        assert!(targets(&edges, "C.Call").is_empty(), "{edges:?}");
        assert!(targets(&edges, "C.Call2").is_empty(), "{edges:?}");
        // Without the namesake in App, the plain spelling binds Lib.Foo;
        // the verbatim one trips the guard.
        let sources = [
            LIB_FOO,
            (
                "A.cs",
                "using Lib; namespace App { public class C { void Call() { Foo.Inner.Ping(); } \
                 void Call2() { @Foo.Inner.Ping(); } } }",
            ),
        ];
        let edges = calls(&sources);
        assert_eq!(
            targets(&edges, "C.Call"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
        assert!(targets(&edges, "C.Call2").is_empty(), "{edges:?}");
    }

    // Lib.Foo and Other.Foo, each with a nested Inner.
    const LIB_AND_OTHER: [(&str, &str); 2] = [
        (
            "Lib.cs",
            "namespace Lib { public class Foo { public static class Inner { \
             public static void Ping() {} } public static void Top() {} } }",
        ),
        (
            "O.cs",
            "namespace Other { public class Foo { public static class Inner { \
             public static void Ping() {} } public static void Top() {} } }",
        ),
    ];

    // The targets of `from` with `sources` added to `LIB_AND_OTHER`.
    fn with_lib_and_other(sources: &[(&'static str, &'static str)], from: &str) -> Vec<String> {
        let mut all = LIB_AND_OTHER.to_vec();
        all.extend_from_slice(sources);
        let edges = calls(&all);
        targets(&edges, from)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn using_directives_are_read_from_the_syntax_tree() {
        // Each case twice: with a directive written plainly the lookup reads
        // it, and with a name of it written verbatim the guard gives no edge,
        // which the merge base did not give either.
        // (1) An alias before the namespace import names Foo.
        let plain =
            "using Lib;\nusing Foo = Other.Foo;\nclass U { void A() { Foo.Inner.Ping(); } }";
        assert_eq!(
            with_lib_and_other(&[("U.cs", plain)], "U.A"),
            ["O.cs:Foo.Inner.Ping"]
        );
        let verbatim = "using Lib;\nusing @Foo = Other.Foo;\n\
                        class U { void A() { Foo.Inner.Ping(); } void B() { @Foo.Inner.Ping(); } }";
        for from in ["U.A", "U.B"] {
            assert!(
                with_lib_and_other(&[("U.cs", verbatim)], from).is_empty(),
                "{from}"
            );
        }
        // (2) The same alias inside a namespace declaration.
        let plain = "using Lib;\nnamespace App { using Foo = Other.Foo; \
                     class U { void A() { Foo.Inner.Ping(); } } }";
        assert_eq!(
            with_lib_and_other(&[("U.cs", plain)], "U.A"),
            ["O.cs:Foo.Inner.Ping"]
        );
        let verbatim = "using Lib;\nnamespace App { using @Foo = Other.Foo; \
                        class U { void A() { Foo.Inner.Ping(); } } }";
        assert!(with_lib_and_other(&[("U.cs", verbatim)], "U.A").is_empty());
        // (3) An alias and a member of the namespace at one level are
        // ambiguous.
        for directive in ["using Foo = Other.Foo;", "using @Foo = Other.Foo;"] {
            let source = format!(
                "namespace Lib {{ {directive} class U {{ void A() {{ Foo.Inner.Ping(); }} }} }}"
            );
            let source: &'static str = Box::leak(source.into_boxed_str());
            assert!(
                with_lib_and_other(&[("U.cs", source)], "U.A").is_empty(),
                "{directive}"
            );
        }
        // (4) A type and a static value at one level are ambiguous.
        let s = (
            "S.cs",
            "namespace App { public class S { public static int Foo; } }",
        );
        for directive in ["using static App.S;", "using static @App.S;"] {
            let source = format!(
                "using Lib;\n{directive}\nnamespace X {{ class U {{ void A() {{ Foo.Inner.Ping(); }} }} }}"
            );
            let source: &'static str = Box::leak(source.into_boxed_str());
            assert!(
                with_lib_and_other(&[s, ("U.cs", source)], "U.A").is_empty(),
                "{directive}"
            );
        }
    }

    #[test]
    fn a_name_written_verbatim_makes_the_lookup_uncertain() {
        // The control: each call binds Lib.Foo.Inner.Ping.
        let call = "using Lib;\nclass U { void A() { Foo.Inner.Ping(); } }";
        assert_eq!(
            with_lib_and_other(&[("U.cs", call)], "U.A"),
            ["Lib.cs:Foo.Inner.Ping"]
        );
        // In the receiver path at the call.
        for chain in ["@Foo.Inner", "Foo.@Inner"] {
            let source = format!("using Lib;\nclass U {{ void A() {{ {chain}.Ping(); }} }}");
            let source: &'static str = Box::leak(source.into_boxed_str());
            assert!(
                with_lib_and_other(&[("U.cs", source)], "U.A").is_empty(),
                "{chain}"
            );
        }
        // In a using directive of the calling file, even one that names
        // something else, and in a `global using` of another file.
        for directive in ["using @Lib;", "using Lib;\nusing @Bar = Other;"] {
            let source = format!("{directive}\nclass U {{ void A() {{ Foo.Inner.Ping(); }} }}");
            let source: &'static str = Box::leak(source.into_boxed_str());
            assert!(
                with_lib_and_other(&[("U.cs", source)], "U.A").is_empty(),
                "{directive}"
            );
        }
        let global = ("G.cs", "global using @Bar = Other;");
        // `global::` keeps the inner directive's target from any alias.
        let local =
            "namespace App { using global::Lib; class U { void A() { Foo.Inner.Ping(); } } }";
        assert!(with_lib_and_other(&[global, ("U.cs", local)], "U.A").is_empty());
        let global = ("G.cs", "global using Bar = Other;");
        assert_eq!(
            with_lib_and_other(&[global, ("U.cs", local)], "U.A"),
            ["Lib.cs:Foo.Inner.Ping"]
        );
        // In the declaration name of a candidate: a type, a nested type, a
        // value the caller cannot access (it hides nothing) and a namespace.
        // Spelled plainly, each binds T.cs's Inner.Ping.
        let ping = "public static class Inner { public static void Ping() {} }";
        let cases = [
            (
                format!("namespace Lib {{ public class @Foo {{ {ping} }} }}"),
                "using Lib;\nclass U { void A() { Foo.Inner.Ping(); } }",
            ),
            (
                format!(
                    "namespace Lib {{ public class Foo {{ {} }} }}",
                    ping.replace("class Inner", "class @Inner")
                ),
                "using Lib;\nclass U { void A() { Foo.Inner.Ping(); } }",
            ),
            (
                format!(
                    "namespace Lib {{ public class Foo {{ {ping} }} }} \
                     public class Base {{ private static int @Foo; }}"
                ),
                "using Lib;\nclass U : Base { void A() { Foo.Inner.Ping(); } }",
            ),
            (
                format!("namespace @Lib {{ public class Foo {{ {ping} }} }}"),
                "using Lib;\nclass U { void A() { Foo.Inner.Ping(); } }",
            ),
        ];
        for (types, call) in &cases {
            let edges = calls(&[("T.cs", types), ("U.cs", call)]);
            assert!(targets(&edges, "U.A").is_empty(), "{types}: {edges:?}");
            let plain = types.replace('@', "");
            let edges = calls(&[("T.cs", &plain), ("U.cs", call)]);
            assert_eq!(
                targets(&edges, "U.A"),
                ["T.cs:Foo.Inner.Ping"],
                "{plain}: {edges:?}"
            );
        }
    }

    #[test]
    fn a_directive_the_engine_does_not_follow_gives_no_edge() {
        let ping =
            "public class Foo { public static class Inner { public static void Ping() {} } }";
        let o = ("O.cs", format!("namespace O {{ {ping} }}"));
        let other = ("Other.cs", format!("namespace Other {{ {ping} }}"));
        let lib = ("Lib.cs", format!("namespace Lib {{ {ping} }}"));
        let run = |sources: &[(&str, String)]| {
            let edges = edges_of(sources);
            targets(&edges, "U.A")
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        // An inner alias whose target starts with an outer alias's name: C#
        // reads `O.Foo` as Other.Foo; the engine does not follow it.
        let u = "namespace N { using O = Other; namespace M { using X = O.Foo; \
                 class U { void A() { X.Inner.Ping(); } } } }";
        assert!(run(&[o.clone(), other.clone(), ("U.cs", u.into())]).is_empty());
        // Without the outer alias, `O.Foo` is the namespace O's Foo.
        let u = "namespace N { namespace M { using X = O.Foo; \
                 class U { void A() { X.Inner.Ping(); } } } }";
        assert_eq!(
            run(&[o.clone(), other.clone(), ("U.cs", u.into())]),
            ["O.cs:Foo.Inner.Ping"]
        );
        // An outer `using Other;` may answer an inner target `Foo`.
        let u = "namespace N { using Other; namespace M { using X = Foo; \
                 class U { void A() { X.Inner.Ping(); } } } }";
        let global = ("G.cs", ping.to_owned());
        assert!(run(&[other.clone(), global, ("U.cs", u.into())]).is_empty());
        // An extern alias at the level of the imports may name Foo.
        let u = "extern alias Foo;\nusing Lib;\nclass U { void A() { Foo.Inner.Ping(); } }";
        assert!(run(&[lib.clone(), ("U.cs", u.into())]).is_empty());
        let u = "using Lib;\nclass U { void A() { Foo.Inner.Ping(); } }";
        assert_eq!(
            run(&[lib.clone(), ("U.cs", u.into())]),
            ["Lib.cs:Foo.Inner.Ping"]
        );
        // A namespace declaration the directive scanner reads differently
        // from the tree leaves its types' paths uncertain.
        let t = ("T.cs", format!("namespace N . M {{ {ping} }}"));
        let g = ("G.cs", ping.to_owned());
        let u = "namespace N.M { class U { void A() { Foo.Inner.Ping(); } } }";
        assert!(run(&[t, g, ("U.cs", u.into())]).is_empty());
    }

    #[test]
    fn a_cached_base_trips_the_verbatim_guard_again() {
        // A base resolved through a verbatim alias trips the guard for every
        // call that reaches it, not only the first.
        let edges = edges_of(&[
            (
                "Other.cs",
                "namespace Other { public class Foo { public class Inner { public class Deep { \
                 public static void Ping() {} } } } }"
                    .into(),
            ),
            ("Base.cs", "using @Q = Other; public class Base : Q.Foo {}".into()),
            (
                "U.cs",
                "class U : Base { void A() { Inner.Deep.Ping(); } void B() { Inner.Deep.Ping(); } }"
                    .into(),
            ),
        ]);
        assert!(targets(&edges, "U.A").is_empty(), "{edges:?}");
        assert!(targets(&edges, "U.B").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_file_type_of_the_global_namespace_is_seen_only_from_its_own_file() {
        // The `file` type Foo of F.cs is in the global namespace and
        // invisible from U.cs, where Foo is the Lib.Foo `using Lib;` imports.
        let file = (
            "F.cs",
            "file class Foo { public static class Inner { public static void Ping() {} } \
             public static void Top() {} } \
             class Own { void A() { Foo.Inner.Ping(); } }",
        );
        let call = "using Lib;\nclass U { void A() { Foo.Inner.Ping(); } }";
        let edges = calls(&[LIB_AND_OTHER[0], file, ("U.cs", call)]);
        assert_eq!(
            targets(&edges, "U.A"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
        assert_eq!(
            targets(&edges, "Own.A"),
            ["F.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn a_file_type_is_seen_only_from_its_own_file() {
        // The `file` type App.Foo of N1.cs is invisible from N2.cs, so there
        // Foo is what the using imports: Lib.Foo, or the nested
        // Lib.Holder.Foo that `using static` imports. In N1.cs it is App.Foo.
        let n1 = (
            "N1.cs",
            "namespace App; file class Foo { public static class Inner { public static void Ping() {} } } \
             public class Own { void Call() { Foo.Inner.Ping(); } }",
        );
        let edges = calls(&[
            n1,
            LIB_FOO,
            (
                "N2.cs",
                "using Lib; namespace App; public class D { void Call() { Foo.Inner.Ping(); } }",
            ),
        ]);
        assert_eq!(
            targets(&edges, "D.Call"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
        assert_eq!(
            targets(&edges, "Own.Call"),
            ["N1.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
        let edges = calls(&[
            n1,
            (
                "Lib.cs",
                "namespace Lib { public static class Holder { public class Foo { \
                 public static class Inner { public static void Ping() {} } } } }",
            ),
            (
                "N2.cs",
                "using static Lib.Holder; namespace App; \
                 public class D { void Call() { Foo.Inner.Ping(); } }",
            ),
        ]);
        assert_eq!(
            targets(&edges, "D.Call"),
            ["Lib.cs:Holder.Foo.Inner.Ping"],
            "{edges:?}"
        );
        assert_eq!(
            targets(&edges, "Own.Call"),
            ["N1.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn a_base_is_the_type_its_full_path_names() {
        // U derives from A.Base; the unrelated B.Base's field Foo hides
        // nothing in U, while A.Base's own field Foo does, in V.
        let types = (
            "Bases.cs",
            "namespace A { public class Base { } public class Valued { public int Foo; } }\n\
             namespace B { public class Base { public int Foo; } public class Valued { } }",
        );
        let edges = calls(&[
            LIB_FOO,
            types,
            (
                "Use.cs",
                "using Lib;\n\
                 public class U : A.Base { void M() { Foo.Inner.Ping(); } }\n\
                 public class V : A.Valued { void M() { Foo.Inner.Ping(); } }\n\
                 namespace A { public class W : Base { void M() { Foo.Inner.Ping(); } } }",
            ),
        ]);
        assert_eq!(
            targets(&edges, "U.M"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
        assert!(targets(&edges, "V.M").is_empty(), "{edges:?}");
        // Inside namespace A, Base is A.Base.
        assert_eq!(
            targets(&edges, "W.M"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn a_library_base_hides_nothing() {
        // A base no repository type declares is a library type, assumed to
        // hide no name.
        let edges = calls(&[
            LIB_FOO,
            (
                "Use.cs",
                "using Lib;\nusing System.Collections.Generic;\n\
                 public class U : List<int> { void M() { Foo.Inner.Ping(); } }\n\
                 public class V : System.Exception { void M() { Foo.Inner.Ping(); } }",
            ),
        ]);
        assert_eq!(
            targets(&edges, "U.M"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
        assert_eq!(
            targets(&edges, "V.M"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn interface_members_and_explicit_implementations_do_not_hide() {
        // An interface a class implements is no base for member lookup, and
        // an explicit implementation `I.Foo` is no member by simple name.
        // Inside an interface, a base interface's member does hide.
        let edges = calls(&[
            LIB_FOO,
            (
                "Use.cs",
                "using Lib;\n\
                 public interface I { int Foo { get; } }\n\
                 public class C : I { int I.Foo => 0; void M() { Foo.Inner.Ping(); } }\n\
                 public struct S : I { int I.Foo => 0; void M() { Foo.Inner.Ping(); } }\n\
                 public interface J : I { void M() { Foo.Inner.Ping(); } }",
            ),
        ]);
        assert_eq!(
            targets(&edges, "C.M"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
        assert_eq!(
            targets(&edges, "S.M"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
        assert!(targets(&edges, "J.M").is_empty(), "{edges:?}");
    }

    #[test]
    fn using_static_brings_only_static_members() {
        // An instance field and an extension method are not what `using
        // static S;` brings, so Foo is still Lib.Foo; a static field is, and
        // hides it.
        let source = |member: &str| {
            [
                LIB_FOO,
                (
                    "Use.cs",
                    &*format!(
                        "using Lib;\nusing static S;\n\
                         public static class S {{ {member} }}\n\
                         public class U {{ void M() {{ Foo.Inner.Ping(); }} }}"
                    )
                    .leak(),
                ),
            ]
        };
        for member in [
            "public int Foo;",
            "public static int Foo(this string s) => 0;",
        ] {
            let edges = calls(&source(member));
            assert_eq!(
                targets(&edges, "U.M"),
                ["Lib.cs:Foo.Inner.Ping"],
                "{member}: {edges:?}"
            );
        }
        let edges = calls(&source("public static int Foo;"));
        assert!(targets(&edges, "U.M").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_type_and_a_value_at_one_level_are_ambiguous() {
        // `using Lib;` imports the type Foo and `using static S;` the static
        // field Foo, in one declaration: no edge. In nested declarations
        // the inner one decides.
        let stat = ("S.cs", "public static class S { public static int Foo; }");
        let edges = calls(&[
            LIB_FOO,
            stat,
            (
                "Use.cs",
                "using Lib;\nusing static S;\npublic class U { void M() { Foo.Inner.Ping(); } }",
            ),
        ]);
        assert!(targets(&edges, "U.M").is_empty(), "{edges:?}");
        let edges = calls(&[
            LIB_FOO,
            stat,
            (
                "Use.cs",
                "using static S;\nnamespace App { using Lib; \
                 public class U { void M() { Foo.Inner.Ping(); } } }",
            ),
        ]);
        assert_eq!(
            targets(&edges, "U.M"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn an_unsettled_base_gives_no_edge() {
        // A `global using` in another file is not read, so the base `Base`,
        // a repository type, is not settled; its field `Config` may hide the
        // type `App.Config`. A base path whose namespace sits under an
        // implicit parent is not settled either.
        let edges = calls(&[
            ("G.cs", "global using Lib;"),
            (
                "L.cs",
                "namespace Lib { public class Base { public static int Config; } }",
            ),
            (
                "A.cs",
                "namespace App { public class Config { public class Keys { \
                 public static void Ping() {} } } \
                 class C : Base { void M() { Config.Keys.Ping(); } } }",
            ),
        ]);
        assert!(targets(&edges, "C.M").is_empty(), "{edges:?}");
        let edges = calls(&[
            (
                "L.cs",
                "namespace A.B2 { public class Base { public static int Config; } }",
            ),
            (
                "A.cs",
                "namespace A.B { public class Config { public class Keys { \
                 public static void Ping() {} } } \
                 class C : B2.Base { void M() { Config.Keys.Ping(); } } }",
            ),
        ]);
        assert!(targets(&edges, "C.M").is_empty(), "{edges:?}");
    }

    #[test]
    fn file_types_of_one_path_in_two_files_give_no_edge() {
        // Each file's `Helpers` is its own type; in b.cs, Keys is a field.
        // Either order of the files gives no edge.
        let a = (
            "a.cs",
            "namespace N { file class Helpers { public class Keys { \
             public static void Ping() {} } } }",
        );
        let b = (
            "b.cs",
            "namespace N { file class Helpers { public static int Keys; } \
             class C { void M() { Helpers.Keys.Ping(); } } }",
        );
        for sources in [[a, b], [b, a]] {
            let edges = calls(&sources);
            assert!(targets(&edges, "C.M").is_empty(), "{edges:?}");
        }
    }

    #[test]
    fn an_explicit_implementation_does_not_unhide_a_parameter() {
        // The primary-constructor parameter `Config` is a value in C; the
        // explicit `I.Config` beside it is no member by simple name.
        let edges = calls(&[(
            "A.cs",
            "public class Config { public class Keys { public static void Ping() {} } }\n\
             public class Settings { }\n\
             public interface I { int Config { get; } }\n\
             public class C(Settings Config) : I { int I.Config => 0; \
             void M() { Config.Keys.Ping(); } }",
        )]);
        assert!(targets(&edges, "C.M").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_namespace_comes_before_imported_types() {
        // Inside App, Foo is the namespace App.Foo, not the imported Lib.Foo.
        let edges = calls(&[
            (
                "a.cs",
                "namespace Lib { public class Foo { public class Inner { \
                 public static void Ping() {} } } }",
            ),
            (
                "b.cs",
                "namespace App.Foo { public class Inner { public static void Ping() {} } }",
            ),
            (
                "c.cs",
                "using Lib; namespace App { class C { void M() { Foo.Inner.Ping(); } } }",
            ),
        ]);
        assert!(
            !targets(&edges, "C.M").contains(&"a.cs:Foo.Inner.Ping"),
            "{edges:?}"
        );
        assert_eq!(targets(&edges, "C.M"), ["b.cs:Inner.Ping"], "{edges:?}");
    }

    #[test]
    fn a_generic_namesake_gives_no_edge() {
        // `Inner` finds no generic type, so D's `Inner<T>` leaves the
        // lookup uncertain; a base written `Base<int>` is not the
        // non-generic `Base`.
        let edges = calls(&[(
            "A.cs",
            "public class Base { public class Inner { public class Leaf { \
             public static void Ping() {} } } public int Field; }\n\
             public class D : Base { public class Inner<T> { public class Leaf { \
             public static void Ping() {} } } void M() { Inner.Leaf.Ping(); } }",
        )]);
        assert!(targets(&edges, "D.M").is_empty(), "{edges:?}");
        let edges = calls(&[
            LIB_FOO,
            (
                "A.cs",
                "using Lib;\npublic class Base { public static int Foo; }\n\
                 public class Base<T> { }\n\
                 public class U : Base<int> { void M() { Foo.Inner.Ping(); } }",
            ),
        ]);
        assert!(targets(&edges, "U.M").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_level_the_engine_cannot_read_whole_gives_no_edge() {
        // A root no step finds is left to no guess: `using MyCo;` imports no
        // nested namespace, so `Xunit` is not MyCo.Xunit.
        let edges = calls(&[
            (
                "P.cs",
                "namespace MyCo.Xunit { public static class Assert { public static void Equal() {} } }",
            ),
            (
                "T.cs",
                "using MyCo; namespace App { class T { void M() { Xunit.Assert.Equal(); } } }",
            ),
        ]);
        assert!(targets(&edges, "T.M").is_empty(), "{edges:?}");
        // A `global using` alias in another file may name Foo.
        let edges = calls(&[
            ("G.cs", "global using Foo = Lib.Bar;"),
            (
                "Y.cs",
                "namespace Y { public class Foo { public class Inner { public static void Ping() {} } } }",
            ),
            (
                "C.cs",
                "using Y; namespace Q { class C { void M() { Foo.Inner.Ping(); } } }",
            ),
        ]);
        assert!(targets(&edges, "C.M").is_empty(), "{edges:?}");
        // `using static Holder;` names Lib.Holder through the outer using,
        // which the engine does not follow: no edge, not the global Foo.
        let edges = calls(&[
            (
                "L.cs",
                "namespace Lib { public class Holder { public class Foo { public class Inner { \
                 public static void Ping() {} } } } }",
            ),
            (
                "G.cs",
                "public class Foo { public class Inner { public static void Ping() {} } }",
            ),
            (
                "C.cs",
                "using Lib; namespace App { using static Holder; \
                 class C { void M() { Foo.Inner.Ping(); } } }",
            ),
        ]);
        assert!(targets(&edges, "C.M").is_empty(), "{edges:?}");
    }

    #[test]
    fn an_alias_through_an_inherited_nested_type_gives_no_edge() {
        // In namespace N, `Outer` of `using A = Outer.Inner;` is N.Outer,
        // whose `Inner` it inherits from Base: never the global
        // Outer.Inner, which the engine would otherwise take as written.
        let base = "namespace N { public class Base { public class Inner { \
                    public class Leaf { public static void Ping() {} } } } \
                    public class Outer : Base {} }";
        let global = "public class Outer { public class Inner { \
                      public class Leaf { public static void Ping() {} } } }";
        let caller =
            "namespace N { using A = Outer.Inner; class Caller { void M() { A.Leaf.Ping(); } } }";
        let edges = calls(&[
            ("Base.cs", base),
            ("Global.cs", global),
            ("Caller.cs", caller),
        ]);
        assert!(targets(&edges, "Caller.M").is_empty(), "{edges:?}");
        // A directly declared N.Outer.Inner is the alias's target.
        let own = "namespace N { public class Outer { public class Inner { \
                   public class Leaf { public static void Ping() {} } } } }";
        let edges = calls(&[
            ("Own.cs", own),
            ("Global.cs", global),
            ("Caller.cs", caller),
        ]);
        assert_eq!(
            targets(&edges, "Caller.M"),
            ["Own.cs:Outer.Inner.Leaf.Ping"],
            "{edges:?}"
        );
        // So is the global one where no N.Outer roots the target.
        let edges = calls(&[("Global.cs", global), ("Caller.cs", caller)]);
        assert_eq!(
            targets(&edges, "Caller.M"),
            ["Global.cs:Outer.Inner.Leaf.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn a_nearer_alias_answers_before_an_outer_namespace() {
        // In A.B.C, `X` of `using T = X.Outer;` is the alias `X = Other` of
        // A.B, which C# asks before the namespace A.X of A.
        let decls = "namespace A.X { public class Outer { public class Inner { \
                     public static void Ping() {} } } }";
        let other = "namespace Other { public class Outer { public class Inner { \
                     public static void Ping() {} } } }";
        let caller = "namespace A.B { using X = Other; namespace C { using T = X.Outer; \
                      class K { void M() { T.Inner.Ping(); } } } }";
        let edges = calls(&[("AX.cs", decls), ("Other.cs", other), ("C.cs", caller)]);
        assert!(
            !targets(&edges, "K.M").contains(&"AX.cs:Outer.Inner.Ping"),
            "{edges:?}"
        );
        // Without the alias, A.X roots the target.
        let caller = "namespace A.B { namespace C { using T = X.Outer; \
                      class K { void M() { T.Inner.Ping(); } } } }";
        let edges = calls(&[("AX.cs", decls), ("Other.cs", other), ("C.cs", caller)]);
        assert_eq!(
            targets(&edges, "K.M"),
            ["AX.cs:Outer.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn a_compilation_unit_read_in_part_may_hide_a_global_using() {
        // `global using Foo = Other.Foo;` under `#if` holds in some builds,
        // where `Foo` is Other.Foo, not the Lib.Foo `using Lib;` imports.
        let other = "namespace Other { public class Foo { public class Inner { \
                     public static void Ping() {} } } }";
        let lib = "namespace Lib { public class Foo { public class Inner { \
                   public static void Ping() {} } } }";
        let caller = "using Lib; namespace App { class C { void M() { Foo.Inner.Ping(); } } }";
        let hidden = "#if DEBUG\nglobal using Foo = Other.Foo;\n#endif\n";
        let edges = calls(&[
            ("G.cs", hidden),
            ("Other.cs", other),
            ("Lib.cs", lib),
            ("C.cs", caller),
        ]);
        assert!(targets(&edges, "C.M").is_empty(), "{edges:?}");
        // Without it, `using Lib;` answers.
        let edges = calls(&[("Other.cs", other), ("Lib.cs", lib), ("C.cs", caller)]);
        assert_eq!(
            targets(&edges, "C.M"),
            ["Lib.cs:Foo.Inner.Ping"],
            "{edges:?}"
        );
    }

    #[test]
    fn each_file_is_parsed_once_for_its_namespaces_and_directives() {
        // The namespaces and `using` directives come from the relation
        // phase's lexical scopes, shared by every source file: each C# file
        // is parsed for them once, however many files look through it.
        use crate::edges::full_calls::parse_counter;
        let sources = [
            (
                "Ns/Outer.cs",
                "namespace Ns { public class Outer { public class Inner { \
                 public static void Ping() {} } } }",
            ),
            (
                "A.cs",
                "using Ns; namespace App { class A : B { void M() { Outer.Inner.Ping(); } } }",
            ),
            (
                "B.cs",
                "using Ns; namespace App { class B { void N() { Outer.Inner.Ping(); } } }",
            ),
            (
                "C.cs",
                "namespace App { class C : B { void K() { Ns.Outer.Inner.Ping(); } } }",
            ),
            (
                "G.cs",
                "namespace Other { class G { void P() { System.Console.WriteLine(); } } }",
            ),
        ];
        parse_counter::take();
        let edges = calls(&sources);
        let parses = parse_counter::take();
        for from in ["A.M", "B.N", "C.K"] {
            assert_eq!(
                targets(&edges, from),
                ["Ns/Outer.cs:Outer.Inner.Ping"],
                "{edges:?}"
            );
        }
        for (path, _) in sources {
            assert_eq!(parses.get(path), Some(&1), "{path}: {parses:?}");
        }
        assert_eq!(parses.len(), sources.len(), "{parses:?}");
    }

    #[test]
    fn a_file_whose_directives_cannot_be_read_is_reported_and_unsettles_lookups() {
        use crate::edges::full_calls::parse_counter;
        // Enough declarations that a parse budget of a microsecond runs out.
        let padding: String = (0..200)
            .map(|i| format!("class Pad{i} {{ void M() {{ int x = {i}; }} }}\n"))
            .collect();
        let foo = format!(
            "namespace Y {{ public class Foo {{ public class Inner {{ \
             public static void Ping() {{}} }} }} }}\n{padding}"
        );
        let sources = [
            ("G.cs", padding.as_str()),
            ("Y.cs", foo.as_str()),
            (
                "C.cs",
                "using Y; namespace Q { class C { void M() { Foo.Inner.Ping(); } } }",
            ),
        ];
        let run = |starved: &[&str]| {
            parse_counter::starve(starved);
            let out = resolved(&sources);
            parse_counter::starve(&[]);
            let edges: Vec<_> = out.0.into_iter().map(|(f, t, _)| (f, t)).collect();
            let failed: Vec<_> = out
                .1
                .iter()
                .map(|d| (d.file_path.clone(), d.code.clone()))
                .collect();
            (edges, failed)
        };
        let (edges, failed) = run(&[]);
        assert_eq!(targets(&edges, "C.M"), ["Y.cs:Foo.Inner.Ping"], "{edges:?}");
        assert!(failed.is_empty(), "{failed:?}");
        // G.cs may hold a `global using` that answers Foo in the
        // compilation unit; Y.cs may declare Foo in another namespace than
        // its type path says. Each is reported, and the lookup gives no edge.
        for file in ["G.cs", "Y.cs"] {
            let (edges, failed) = run(&[file]);
            assert!(targets(&edges, "C.M").is_empty(), "{file}: {edges:?}");
            assert_eq!(
                failed,
                [(file.to_owned(), "E_PARSE_TIMEOUT".to_owned())],
                "{file}"
            );
        }

        // A namespace an unread file declares may answer a lookup before
        // an outer level does: in N.M, `Outer` may be the namespace N.M.Outer
        // of U.cs, not the type N.Outer.
        let unread = format!(
            "namespace N.M.Outer {{ public class Inner {{ public static void Ping() {{}} }} }}\n{padding}"
        );
        let sources = [
            ("U.cs", unread.as_str()),
            (
                "F.cs",
                "namespace N { public class Outer { public class Inner { \
                 public static void Ping() {} } } }",
            ),
            (
                "C.cs",
                "namespace N.M { class C { void K() { Outer.Inner.Ping(); } } }",
            ),
        ];
        parse_counter::starve(&["U.cs"]);
        let (edges, failed) = resolved(&sources);
        parse_counter::starve(&[]);
        let edges: Vec<_> = edges.into_iter().map(|(f, t, _)| (f, t)).collect();
        assert!(targets(&edges, "C.K").is_empty(), "{edges:?}");
        assert_eq!(failed.len(), 1, "{failed:?}");
        // Read whole, U.cs's namespace answers: N.M.Outer.Inner.Ping.
        let edges = calls(&sources);
        assert_eq!(targets(&edges, "C.K"), ["U.cs:Inner.Ping"], "{edges:?}");
    }
}
