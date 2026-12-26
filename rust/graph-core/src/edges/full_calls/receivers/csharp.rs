//! C# receivers that follow a dot. In `Outer.Inner.Ping()` the receiver of
//! `Ping` is the chain `Outer.Inner`, which the syntax tree reads (see
//! `syntax::csharp_paths`). It is a type path when its root is no nearer
//! value and the whole chain names one declared type, resolved segment by
//! segment through namespaces, nested types, using aliases, `using static`
//! and `global::`. Any other chain, such as a field's property, receives a
//! call of unknown type and gets no edge.
use super::*;
use crate::syntax::lexical::Scopes;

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
        let scopes = scopes?;
        let chain = scopes.receiver_chain(at)?;
        let root = chain.split('.').next().unwrap();
        if !root.starts_with("global::")
            && self.csharp_scope_declares(from, root)
            && !self.csharp_nested_type(idx, from, scopes, root)
        {
            return None;
        }
        self.nearest(idx, from, chain, None).map(|_| chain)
    }

    // Whether `root`, which a scope nearer than the file declares, is a type
    // nested in a type around `from` rather than a local, a parameter or
    // another member. The innermost declaration wins; an inherited member
    // hides an outer nested type. Unknown means no.
    fn csharp_nested_type(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        scopes: &Scopes,
        root: &str,
    ) -> bool {
        if scopes.declares_in(root, &(from.source_start_byte..from.source_end_byte)) {
            return false;
        }
        let types = |name: &str| {
            self.named(name)
                .filter(|s| is_type(s) && s.language == "C#")
        };
        let mut level = self.type_imports.type_path(&from.container_id);
        while let Some(path) = level {
            let name = path.rsplit('.').next().unwrap();
            let parts: Vec<_> = types(name)
                .filter(|s| self.type_imports.type_path(&s.id) == Some(path))
                .collect();
            if parts.is_empty() {
                // A namespace: no type encloses the call any further.
                return false;
            }
            let nested = format!("{path}.{root}");
            if types(root).any(|s| self.type_imports.type_path(&s.id) == Some(nested.as_str())) {
                return true;
            }
            if parts.iter().any(|ty| {
                idx.field_declaration(&ty.id, root).is_some() || idx.lookup(&ty.id, root).is_some()
            }) {
                return false;
            }
            level = path.rsplit_once('.').map(|(parent, _)| parent);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every CALLS edge as (caller qualified name, callee file and qualified
    // name), so same-named nested types in two files stay apart.
    fn calls(sources: &[(&str, &str)]) -> Vec<(String, String)> {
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
                edges.push((from.clone(), format!("{file}:{to}")));
            }
        });
        edges.sort();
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
    ];

    #[test]
    fn nested_type_paths_bind_segment_by_segment() {
        let caller = "using App.Core;\n\
            using Alias = App.Core.Outer;\n\
            using NestedAlias = App.Core.Outer.Nested;\n\
            public class C {\n\
            void FooTop() { Foo.Top(); }\n\
            void FooInner() { Foo.Inner.Ping(); }\n\
            void BarInner() { Bar.Inner.Ping(); }\n\
            void OuterNested() { Outer.Nested.Ping(); }\n\
            void Full() { Nested.Ping(); }\n\
            void Global() { global::Nested.Ping(); }\n\
            void Deep() { Outer.Nested.Deep.Ping(); }\n\
            void AliasNested() { Alias.Nested.Ping(); }\n\
            void NestedAliasDeep() { NestedAlias.Deep.Ping(); }\n\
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
                ("C.NestedAliasDeep", "Ns/Outer.cs:Deep.Ping"),
                ("C.OuterNested", "Ns/Outer.cs:Nested.Ping"),
                ("Outer.FromOuter", "Ns/Outer.cs:Deep.Ping"),
                ("Sibling.FromSibling", "Ns/Outer.cs:Deep.Ping"),
            ])
        );
    }

    #[test]
    fn using_static_brings_nested_types() {
        // Only a `using static`: no namespace is opened and each nested type
        // has one declaration, so the static import alone must bind.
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
    }

    #[test]
    fn values_and_ambiguous_paths_get_no_type_edge() {
        let sources = [
            (
                "Lib.cs",
                "namespace Lib { public class Foo { public class Inner { public static void Ping() {} } } \
                 public class Holder { public Item Inner; } \
                 public class Item { public void Ping() {} } }",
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
                 void Param(Lib.Holder Foo) { Foo.Inner.Ping(); }\n\
                 void Both() { Foo.Inner.Ping(); }\n\
                 void Missing() { Gone.Inner.Ping(); }\n\
                 void This() { this.Inner.Ping(); }\n\
                 void Qualified() { Lib.Foo.Inner.Ping(); Other.Foo.Inner.Ping(); }\n\
                 }",
            ),
        ];
        let edges = calls(&sources);
        let targets = |from: &str| -> Vec<&str> {
            edges
                .iter()
                .filter(|(f, _)| f == from)
                .map(|(_, t)| t.as_str())
                .collect()
        };
        // A field or parameter named Foo hides the type Foo: the call goes
        // to the member's type, never to Foo.Inner.
        assert_eq!(targets("Field.M"), ["Lib.cs:Item.Ping"]);
        assert_eq!(targets("Use.Param"), ["Lib.cs:Item.Ping"]);
        // Two imported namespaces both declare Foo.Inner.
        assert!(targets("Use.Both").is_empty(), "{edges:?}");
        assert!(targets("Use.Missing").is_empty(), "{edges:?}");
        assert!(targets("Use.This").is_empty(), "{edges:?}");
        assert_eq!(
            targets("Use.Qualified"),
            ["Lib.cs:Inner.Ping", "Other.cs:Inner.Ping"]
        );
    }
}
