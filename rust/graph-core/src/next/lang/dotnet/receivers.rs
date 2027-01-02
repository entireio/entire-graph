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
