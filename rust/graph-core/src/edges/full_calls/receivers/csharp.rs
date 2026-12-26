//! C# receivers that follow a dot. In `Outer.Inner.Ping()` the receiver of
//! `Ping` is the chain `Outer.Inner`, which the syntax tree reads (see
//! `syntax::csharp_paths`). It is a type path when the whole chain names one
//! declared type and that type extends what the chain's first segment names;
//! each later segment is then a type nested in the one before. Any other
//! chain, such as a property of a field, gets no edge from this pass.
//!
//! `csharp_root` alone looks up the first segment, nearest first: (1) locals
//! and parameters; (2) each enclosing type, innermost out, then its bases in
//! turn, values before nested types at each level; (3) each namespace
//! declaration, innermost out: its types, aliases, `using static` values;
//! (4) the type its usings import. A value, tie or unread name: no edge.
//!
//! `csharp_accessible` alone decides whether a declaration takes part in a
//! lookup: one the caller cannot access neither binds, nor hides, nor makes
//! a lookup ambiguous, at every step above and in the import step.
use super::*;
use crate::syntax::lexical::{Access, Scopes};

// What the first segment of a receiver chain names.
enum Root {
    // A type, by its full path.
    Type(String),
    // A using alias or a namespace, which the chain's own resolution follows.
    Path,
}

// What a type, or a type and its bases, declares under one name.
enum Member {
    // A value or a type parameter, two types at one level, or a name the
    // engine cannot read: never the root of a type path.
    Value,
    // A nested type, by its full path.
    Type(String),
}

/// Where a C# lookup is made from: the full paths of the types around the
/// caller, innermost first.
pub(super) struct Caller {
    types: Vec<String>,
}

impl Calls<'_> {
    /// The type path whose last segment starts at file byte `at` and
    /// receives a call in `from`; None for a chain that is not one.
    pub(super) fn csharp_type_receiver<'s>(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        scopes: Option<&'s Scopes>,
        at: usize,
    ) -> Option<&'s str> {
        let chain = scopes?.receiver_chain(at)?;
        let spelling = chain.spelling.as_str();
        let owner = self.nearest(idx, from, spelling, None)?;
        let path = self.type_imports.type_path(&owner.id)?;
        if chain.global {
            // The type-path lookup matched the whole path exactly.
            return Some(spelling);
        }
        let (root, rest) = chain.segments.split_first()?;
        match self.csharp_root(idx, from, scopes?, at, root)? {
            Root::Type(root) => (path == format!("{root}.{}", rest.join("."))).then_some(spelling),
            Root::Path => Some(spelling),
        }
    }

    /// The types around file byte `at` of `file`, whose lexical scopes are
    /// `scopes`; None when one of them has no symbol.
    pub(super) fn csharp_caller(&self, file: &File, scopes: &Scopes, at: usize) -> Option<Caller> {
        let types = scopes
            .enclosing(at)
            .filter(|c| !c.module)
            .map(|container| {
                let ty = file.symbols.iter().find(|s| {
                    is_type(s)
                        && s.name == container.name
                        && container.span.contains(&s.source_start_byte)
                })?;
                self.type_imports.type_path(&ty.id).map(str::to_owned)
            })
            .collect::<Option<_>>()?;
        Some(Caller { types })
    }

    /// Whether `caller` can access a declaration with `access` made
    /// directly in the type at `declaring`, or a top-level type for None:
    /// `public` and `internal` (one assembly) and `protected internal`
    /// always; `private` from inside the declaring type, at any depth;
    /// `protected` and `private protected` also from a type deriving from
    /// it. A declaration is never more accessible than its declaring type.
    pub(super) fn csharp_accessible(
        &self,
        idx: &Index<'_>,
        declaring: Option<&str>,
        access: Access,
        caller: &Caller,
    ) -> bool {
        let Some(declaring) = declaring else {
            return true;
        };
        let inside = || caller.types.iter().any(|t| t == declaring);
        let allowed = match access {
            Access::Public | Access::ProtectedInternal => true,
            Access::Private => inside(),
            Access::Protected | Access::PrivateProtected => {
                inside()
                    || caller
                        .types
                        .iter()
                        .any(|t| self.csharp_derives(idx, t, declaring))
            }
        };
        allowed && {
            let (parent, access) = self.csharp_type_access(declaring);
            self.csharp_accessible(idx, parent, access, caller)
        }
    }

    /// Whether `caller` can access the C# type `ty`.
    pub(super) fn csharp_type_accessible(
        &self,
        idx: &Index<'_>,
        ty: &Symbol,
        caller: &Caller,
    ) -> bool {
        let Some(path) = self.type_imports.type_path(&ty.id) else {
            return true;
        };
        let (parent, access) = self.csharp_type_access(path);
        self.csharp_accessible(idx, parent, access, caller)
    }

    // The type that declares the type at `path`, None for a top-level type,
    // and the accessibility its modifiers give it, the most permissive over
    // its partial parts (parts that name one must agree; the others take
    // the default). A type whose declaration cannot be read counts as
    // top-level, as the lookups treated every type before.
    fn csharp_type_access<'p>(&self, path: &'p str) -> (Option<&'p str>, Access) {
        let Some((parent, last)) = path.rsplit_once('.') else {
            return (None, Access::Public);
        };
        let own = last.strip_prefix('@').unwrap_or(last);
        let mut access = None;
        for part in self
            .csharp_types(last)
            .filter(|s| self.type_imports.type_path(&s.id) == Some(path))
        {
            let Some(scopes) = self.lexical(&part.file_path) else {
                continue;
            };
            // A nested type never shares its declaring type's name, so the
            // innermost type of another name around it declares it.
            let Some(declaring) = scopes
                .enclosing(part.source_start_byte)
                .find(|c| !c.module && c.name != part.name)
            else {
                return (None, Access::Public);
            };
            access = declaring
                .members
                .iter()
                .filter(|m| m.nested && m.name == own)
                .map(|m| m.access)
                .chain(access)
                .max();
        }
        match access {
            Some(access) => (Some(parent), access),
            None => (None, Access::Public),
        }
    }

    // Whether the type at `path` derives from the type at `base`, through
    // any number of levels.
    fn csharp_derives(&self, idx: &Index<'_>, path: &str, base: &str) -> bool {
        let mut level = self.csharp_bases(idx, path);
        let mut seen = HashSet::new();
        for _ in 0..32 {
            level.retain(|p| seen.insert(p.clone()));
            if level.is_empty() {
                return false;
            }
            if level.iter().any(|p| p == base) {
                return true;
            }
            level = level
                .iter()
                .flat_map(|p| self.csharp_bases(idx, p))
                .collect();
        }
        false
    }

    // What `root` names at file byte `at` in `from`, by the order in the
    // module doc: a type, or a path (an alias, or a name no type has, which
    // can be a namespace) that the chain's own resolution follows; None when
    // it is a value or a type that is ambiguous or unknown.
    fn csharp_root(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        scopes: &Scopes,
        at: usize,
        root: &str,
    ) -> Option<Root> {
        // 1. Locals and parameters.
        if scopes.declares_local(root, at) {
            return None;
        }
        // 2. The enclosing types, innermost first, each with its bases.
        let caller = &self.csharp_caller(self.source, scopes, at)?;
        for path in &caller.types {
            match self.csharp_member(idx, path, root, caller) {
                Some(Member::Value) => return None,
                Some(Member::Type(nested)) => return Some(Root::Type(nested)),
                None => {}
            }
        }
        // 3. The namespace declarations, innermost first: a type of the
        // namespace, which `choose` binds below, before the declaration's
        // alias (both at once are ambiguous), before its `using static`
        // members; and the implicit parents of a dotted declaration before
        // the next declaration out.
        let types = self
            .csharp_types(root)
            .filter(move |s| self.csharp_type_accessible(idx, s, caller));
        let member = |namespace: &str| {
            let path = match namespace {
                "" => root.to_owned(),
                namespace => format!("{namespace}.{root}"),
            };
            types
                .clone()
                .any(|s| self.type_imports.type_path(&s.id) == Some(path.as_str()))
        };
        let directives: Vec<_> = self
            .type_imports
            .csharp_directives(&from.file_path, at, root)
            .collect();
        'levels: for (k, (namespace, alias, statics)) in directives.iter().enumerate() {
            if member(namespace) {
                if alias.is_some() {
                    return None;
                }
                break;
            }
            if alias.is_some() {
                return Some(Root::Path);
            }
            // `using static T;` imports the members T declares itself.
            for target in statics {
                if let Some(Member::Value) = self.csharp_declared(idx, target, root, caller) {
                    return None;
                }
            }
            let outer = directives.get(k + 1).map_or("", |d| d.0);
            let mut level = namespace.rsplit_once('.').map_or("", |(parent, _)| parent);
            while level.len() > outer.len() {
                if member(level) {
                    break 'levels;
                }
                level = level.rsplit_once('.').map_or("", |(parent, _)| parent);
            }
        }
        // 4. The type the usings import.
        if types.clone().next().is_none() {
            return Some(Root::Path);
        }
        let ty = match self
            .type_imports
            .choose(self.source, Some(from), root, None, types.clone())
        {
            type_imports::Choice::Bound(ty) => ty,
            type_imports::Choice::Blocked => return None,
            type_imports::Choice::Unconstrained => {
                let mut only = types;
                match (only.next(), only.next()) {
                    (Some(ty), None) => ty,
                    _ => return None,
                }
            }
        };
        Some(Root::Type(self.type_imports.type_path(&ty.id)?.to_owned()))
    }

    // The C# types named `name`.
    fn csharp_types<'s>(&'s self, name: &str) -> impl Iterator<Item = &'s Symbol> + Clone + 's {
        self.named(name)
            .filter(|s| is_type(s) && s.language == "C#")
    }

    // C# member lookup of `name` in the type at `path` and its bases, most
    // derived level first, so a value at one level hides the nested types
    // of every level beyond it. None when no level declares `name` that
    // `caller` can access.
    fn csharp_member(
        &self,
        idx: &Index<'_>,
        path: &str,
        name: &str,
        caller: &Caller,
    ) -> Option<Member> {
        let mut level = vec![path.to_owned()];
        let mut seen = HashSet::new();
        for _ in 0..32 {
            level.retain(|p| seen.insert(p.clone()));
            if level.is_empty() {
                return None;
            }
            let mut nested = Vec::new();
            for path in &level {
                match self.csharp_declared(idx, path, name, caller) {
                    Some(Member::Value) => return Some(Member::Value),
                    Some(Member::Type(ty)) => nested.push(ty),
                    None => {}
                }
            }
            nested.sort();
            nested.dedup();
            match nested.len() {
                0 => {
                    level = level
                        .iter()
                        .flat_map(|p| self.csharp_bases(idx, p))
                        .collect()
                }
                1 => return nested.pop().map(Member::Type),
                _ => return Some(Member::Value),
            }
        }
        // Deeper than any real hierarchy: a cycle or a guess.
        Some(Member::Value)
    }

    // The paths of the direct bases of the type at `path`, over all its
    // partial parts.
    fn csharp_bases(&self, idx: &Index<'_>, path: &str) -> Vec<String> {
        let path_of = |id: &str| self.type_imports.type_path(id);
        let last = path.rsplit_once('.').map_or(path, |(_, last)| last);
        let mut bases = Vec::new();
        for part in self
            .csharp_types(last)
            .filter(|s| path_of(&s.id) == Some(path))
        {
            if let Some(base) = idx.parent.get(part.id.as_str()).and_then(|b| path_of(b)) {
                bases.push(base.to_owned());
            }
            let Some(scopes) = self.lexical(&part.file_path) else {
                continue;
            };
            let Some(declared) = scopes.container(&part.name, part.source_start_byte) else {
                continue;
            };
            // A type declared as `@Base` keeps the `@` in its symbol name;
            // a base list may spell it either way.
            for base in &declared.bases {
                let spelled = self.csharp_types(base);
                let verbatim = self.csharp_types(&format!("@{base}"));
                bases.extend(
                    spelled
                        .chain(verbatim)
                        .filter_map(|s| path_of(&s.id))
                        .map(str::to_owned),
                );
            }
        }
        bases
    }

    // What the type at `path` declares under `name` itself, in any of its
    // partial parts, that `caller` can access. Members are read from the
    // parts' syntax trees; an enum, which is no container there, from its
    // member symbols.
    fn csharp_declared(
        &self,
        idx: &Index<'_>,
        path: &str,
        name: &str,
        caller: &Caller,
    ) -> Option<Member> {
        let path_of = |id: &str| self.type_imports.type_path(id);
        let last = path.rsplit_once('.').map_or(path, |(_, last)| last);
        // A member never shares its type's name, so a symbol of that name is
        // a constructor, which simple-name lookup does not find.
        if name == last.strip_prefix('@').unwrap_or(last) {
            return None;
        }
        let accessible = |access| self.csharp_accessible(idx, Some(path), access, caller);
        // The nested type `name`, the most permissive over the parts.
        let mut nested = None;
        for part in self
            .csharp_types(last)
            .filter(|s| path_of(&s.id) == Some(path))
        {
            let Some(scopes) = self.lexical(&part.file_path) else {
                return Some(Member::Value);
            };
            let Some(declared) = scopes.container(&part.name, part.source_start_byte) else {
                // An enum's members are public.
                let file = if part.file_path == self.source.path {
                    Some(self.source)
                } else {
                    self.modules.file(&part.file_path)
                };
                let member = |m: &Symbol| {
                    m.name == name
                        && !is_type(m)
                        && (m.container_id == part.id || path_of(&m.container_id) == Some(path))
                };
                if file.is_some_and(|f| f.symbols.iter().any(member)) && accessible(Access::Public)
                {
                    return Some(Member::Value);
                }
                continue;
            };
            for m in declared.members.iter().filter(|m| m.name == name) {
                if m.nested {
                    nested = nested.max(Some(m.access));
                } else if accessible(m.access) {
                    return Some(Member::Value);
                }
            }
            // A record's primary-constructor parameter is a public
            // property. A type parameter, or a class's or a struct's
            // primary-constructor parameter, is visible only inside the type;
            // a field, also declared over the type's body, was read above.
            let access = if declared.properties.iter().any(|p| p == name) {
                Access::Public
            } else {
                Access::Private
            };
            if scopes.declares_directly(name, &declared.span)
                && !declared.members.iter().any(|m| m.name == name)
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

#[cfg(test)]
mod tests {
    use super::*;

    // Every CALLS edge as (caller qualified name, callee file and qualified
    // name, resolution), so same-named nested types in two files stay apart.
    fn relations(sources: &[(&str, &str)]) -> Vec<(String, String, String)> {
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
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                let (_, from) = &symbols[&r.from_id];
                let (file, to) = &symbols[&r.to_id];
                edges.push((from.clone(), format!("{file}:{to}"), r.resolution.clone()));
            }
        });
        edges.sort();
        edges.dedup();
        edges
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
                ("C.AliasNested", "Ns/Outer.cs:Nested.Ping"),
                ("C.BarInner", "Bar.cs:Inner.Ping"),
                ("C.Deep", "Ns/Outer.cs:Deep.Ping"),
                ("C.FooInner", "Foo.cs:Inner.Ping"),
                ("C.FooTop", "Foo.cs:Foo.Top"),
                ("C.Full", "Ns/Outer.cs:Nested.Ping"),
                ("C.Global", "Ns/Outer.cs:Nested.Ping"),
                ("C.NamespaceAlias", "Ns/Outer.cs:Nested.Ping"),
                ("C.NestedAliasDeep", "Ns/Outer.cs:Deep.Ping"),
                ("C.OuterNested", "Ns/Outer.cs:Nested.Ping"),
                ("Outer.FromOuter", "Ns/Outer.cs:Deep.Ping"),
                ("Sibling.FromSibling", "Ns/Outer.cs:Deep.Ping"),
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
                ("S.Deep", "Ns/Outer.cs:Deep.Ping"),
                ("S.Nested1", "Ns/Outer.cs:Nested.Ping"),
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
                "Ns/Outer.cs:Nested.Ping".to_owned(),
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
    fn values_and_ambiguous_paths_get_no_type_edge() {
        let sources = [
            (
                "Lib.cs",
                "namespace Lib { public class Foo { public class Inner { public static void Ping() {} } }\n\
                 public class Holder { public Item Inner; }\n\
                 public class Item { public void Ping() {} } }",
            ),
            // The top-level Lib.Inner sits in a file of its own, so that
            // `Lib.cs:Inner.Ping` can only be Lib.Foo.Inner.Ping.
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
            ["Lib.cs:Inner.Ping", "Other.cs:Inner.Ping"]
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
        // Foo hides the type too.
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
                !targets(&edges, from).contains(&"Lib.cs:Inner.Ping"),
                "{from}: {edges:?}"
            );
        }
        // With no value named Foo, `@Foo.Inner` is the type path.
        assert_eq!(targets(&edges, "Use.Type"), ["Lib.cs:Inner.Ping"]);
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
            .filter(|(_, to)| to == "Lib.cs:Inner.Ping")
            .map(|(from, _)| from.as_str())
            .collect();
        // `@value` spells the same name as `value`: the parameter in a
        // setter, the type elsewhere.
        assert_eq!(
            wrong,
            ["P.Both", "P.Get", "P.M", "P.VerbatimM"],
            "{edges:?}"
        );
    }

    #[test]
    fn verbatim_twins_of_keywords_are_names() {
        // The keyword `global::` names the global namespace; `@global::`
        // qualifies by the using alias `@global` and so never binds the
        // global N.Tool. The using scanner does not record an alias spelled
        // `@global`, so neither `@global::` nor `@global.` gets an edge yet;
        // Other.N.Tool would be the right one. An alias named like a
        // namespace elsewhere names its target.
        let sources = [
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
            (
                "Use.cs",
                "using @global = Other;\nusing Core = Other;\nusing Elsewhere;\n\
                 class U {\n\
                 void Keyword() { global::N.Tool.Ping(); }\n\
                 void Verbatim() { @global::N.Tool.Ping(); }\n\
                 void Dotted() { @global.N.Tool.Ping(); }\n\
                 void Alias() { Core.Tool.Ping(); }\n\
                 }",
            ),
        ];
        let edges = calls(&sources);
        assert_eq!(targets(&edges, "U.Keyword"), ["N.cs:Tool.Ping"]);
        for from in ["U.Verbatim", "U.Dotted"] {
            assert!(
                !targets(&edges, from).contains(&"N.cs:Tool.Ping"),
                "{from}: {edges:?}"
            );
        }
        assert_eq!(targets(&edges, "U.Alias"), ["Other.cs:Tool.Ping"]);

        // `this` and `base` are the instance and form no receiver chain; the
        // field Inner is found by the member pass. `@this` and `@base` are
        // variables, so their chains get no type edge (a type declared as
        // `@this` is not found as a path root at all, so the chain test in
        // `syntax::csharp_paths` is what tells them from the keywords). The
        // implicit type `var` declares nothing, while `@var` declares the
        // variable var, which hides the type var.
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
                 void VerbatimThis(Holder @this) { @this.Inner.Ping(); }\n\
                 void Base() { base.Inner.Ping(); }\n\
                 void VerbatimBase(Holder @base) { @base.Inner.Ping(); }\n\
                 void Var() { var x = new Holder(); var.Inner.Ping(); }\n\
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
        for from in ["W.VerbatimThis", "W.VerbatimBase", "W.VerbatimVar"] {
            assert!(
                !targets(&edges, from)
                    .iter()
                    .any(|t| t.ends_with("Inner.Ping")),
                "{from}: {edges:?}"
            );
        }
        assert_eq!(targets(&edges, "W.Var"), ["Var.cs:Inner.Ping"]);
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
            !targets(&edges, "U.M").contains(&"Acme.cs:Default.Info"),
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
        assert!(targets(&edges, "Sibling.M").is_empty(), "{edges:?}");
        assert_eq!(targets(&edges, "Own.M"), ["Outer.cs:Deep.Ping"]);
    }

    // A type Foo with a nested Inner, as a member of another type.
    const FOO: &str = "public class Foo { public class Inner { public static void Ping() {} } }";

    // The caller U.M with a value Foo, declared by `decl`, at `level`. Foo
    // as a type path binds through `using Lib;` (Lib.cs:Inner.Ping), or,
    // with `nested`, to a type Foo one level beyond the value
    // (Use.cs:Inner.Ping) and Lib stays unimported. The engine names a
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
        let edges = calls(&sources);
        targets(&edges, "U.M")
            .into_iter()
            .map(str::to_owned)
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
                    !found.iter().any(|t| t.ends_with(":Inner.Ping")),
                    "{kind} at {level} (nested {nested}): {found:?}"
                );
            }
        }
        // Nothing hides Foo: the type path keeps its edge at every level.
        for level in levels {
            for (nested, expected) in [(false, "Lib.cs:Inner.Ping"), (true, "Use.cs:Inner.Ping")] {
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
        assert_eq!(caller_targets(&sources), ["Use.cs:Inner.Ping"]);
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
        assert_eq!(targets(&edges, "V.M"), ["Use.cs:Inner.Ping"], "{edges:?}");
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
            ["Use.cs:Inner.Ping"],
            "{edges:?}"
        );
        assert_eq!(targets(&edges, "D.M"), ["Use.cs:Inner.Ping"], "{edges:?}");
    }

    // A public Lib.Foo and Lib.Holder with a field Inner, for the
    // accessibility tests: `Foo.Inner.Ping()` binds Lib.cs:Inner.Ping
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
        assert_eq!(targets(&edges, "S.Inside"), ["S.cs:Foo.Ping"], "{edges:?}");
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
                    targets(&edges, "U.M").contains(&"Lib.cs:Inner.Ping"),
                    "{kind} at {level}: {edges:?}"
                );
                let found: Vec<_> = edges
                    .iter()
                    .filter(|(from, to)| from.ends_with(".Inside") && to == "Lib.cs:Inner.Ping")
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
                    !targets(&edges, from).contains(&"Lib.cs:Inner.Ping"),
                    "{access} from {from}: {edges:?}"
                );
            }
            let unrelated = targets(&edges, "V.M");
            if access == "protected internal" {
                assert!(unrelated.is_empty(), "{access}: {edges:?}");
            } else {
                assert_eq!(unrelated, ["Lib.cs:Inner.Ping"], "{access}: {edges:?}");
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
                !targets(&edges, from).contains(&"Lib.cs:Inner.Ping"),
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
                ["Lib.cs:Inner.Ping"],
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
        assert_eq!(targets(&edges, "U.M"), ["Top.cs:Inner.Ping"], "{edges:?}");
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
            !targets(&edges, "DP.M").contains(&"Lib.cs:Inner.Ping"),
            "{edges:?}"
        );
        for from in ["DF.M", "DG.M", "DC.M"] {
            assert!(
                targets(&edges, from).contains(&"Lib.cs:Inner.Ping"),
                "{from}: {edges:?}"
            );
        }
    }
}
