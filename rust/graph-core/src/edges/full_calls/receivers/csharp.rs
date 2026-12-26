//! C# receivers that follow a dot. In `Outer.Inner.Ping()` the receiver of
//! `Ping` is the chain `Outer.Inner`, which the syntax tree reads (see
//! `syntax::csharp_paths`). It is a type path when the whole chain names one
//! declared type and that type extends what the chain's first segment names
//! by C# lookup: a local or parameter, then a member of an enclosing type or
//! of its bases (a nested type there is the root), then a using alias, a
//! namespace or a type found from the caller's namespaces and usings. Each
//! later segment is then a type nested in the one before. Any other chain,
//! such as a property of a field, gets no edge from this pass.
use super::*;
use crate::syntax::lexical::Scopes;

// What the first segment of a receiver chain names.
enum Root {
    // A type, by its full path.
    Type(String),
    // A using alias or a namespace, which the chain's own resolution follows.
    Path,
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
        match self.csharp_root(idx, from, scopes?, root)? {
            Root::Type(root) => (path == format!("{root}.{}", rest.join("."))).then_some(spelling),
            Root::Path => Some(spelling),
        }
    }

    // What `root` names at the call in `from`, in C# lookup order; None when
    // it is a value (a local, parameter, field, property, method or event)
    // or a type that is ambiguous or unknown.
    fn csharp_root(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        scopes: &Scopes,
        root: &str,
    ) -> Option<Root> {
        if scopes.declares_in(root, &(from.source_start_byte..from.source_end_byte)) {
            return None;
        }
        let types = |name: &str| {
            self.named(name)
                .filter(|s| is_type(s) && s.language == "C#")
        };
        let path_of = |s: &Symbol| self.type_imports.type_path(&s.id);
        // The enclosing types, innermost first, each with all its partial
        // parts and, through them, its bases: the innermost member wins.
        let mut level = self.type_imports.type_path(&from.container_id);
        while let Some(path) = level {
            let name = path.rsplit_once('.').map_or(path, |(_, name)| name);
            let parts: Vec<_> = types(name).filter(|s| path_of(s) == Some(path)).collect();
            if parts.is_empty() {
                // A namespace: no type encloses the call any further.
                break;
            }
            for part in &parts {
                let mut owner = Some(part.id.as_str());
                for _ in 0..32 {
                    let Some(id) = owner else { break };
                    if let Some(owner_path) = self.type_imports.type_path(id) {
                        let nested = format!("{owner_path}.{root}");
                        if types(root).any(|s| path_of(s) == Some(nested.as_str())) {
                            return Some(Root::Type(nested));
                        }
                    }
                    owner = idx.parent.get(id).copied();
                }
                if idx.field_declaration(&part.id, root).is_some()
                    || idx.lookup(&part.id, root).is_some()
                {
                    return None;
                }
            }
            level = path.rsplit_once('.').map(|(parent, _)| parent);
        }
        // A member with no symbol, such as an event or a constant, read from
        // the syntax tree of each enclosing type's parts and bases.
        if self.csharp_scope_declares(from, root) {
            return None;
        }
        if self
            .type_imports
            .csharp_alias(self.source, from.source_start_byte, root)
            .is_some()
        {
            return Some(Root::Path);
        }
        let candidates = types(root);
        if candidates.clone().next().is_none() {
            return Some(Root::Path);
        }
        let ty =
            match self
                .type_imports
                .choose(self.source, Some(from), root, None, candidates.clone())
            {
                type_imports::Choice::Bound(ty) => ty,
                type_imports::Choice::Blocked => return None,
                type_imports::Choice::Unconstrained => {
                    let mut only = candidates;
                    match (only.next(), only.next()) {
                        (Some(ty), None) => ty,
                        _ => return None,
                    }
                }
            };
        Some(Root::Type(path_of(ty)?.to_owned()))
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
        // parameter, never the type `value`; elsewhere it is the type. The
        // caller of a call in an accessor is the whole property, so in the
        // getter of a property with a setter the engine cannot tell the two
        // apart and gives no edge.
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
        assert_eq!(wrong, ["P.Get", "P.M", "P.VerbatimM"], "{edges:?}");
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
}
