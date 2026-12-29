use super::*;

// One edge represents all calls of this spelling in the caller. Trust
// arity only when every such site agrees and every method in this
// same-class group has known, fixed arity.
pub(super) fn csharp_fixed_overload<'s>(
    source: &File,
    from: &Symbol,
    name: &str,
    candidates: impl Iterator<Item = &'s Symbol>,
) -> Option<overloads::Selection<'s>> {
    if source.language != "C#"
        || from.local
        || from.name == name
        || from.kind != "method"
        || from.container_id.is_empty()
        || crate::edges::flows::params(from).contains(name)
    {
        return None;
    }
    let facts = source.facts.as_deref()?.bare_calls.as_deref()?;
    if facts.unreadable || facts.escaped_identifiers {
        return None;
    }
    let count = facts.invocation_arity(
        &source.content,
        from.source_start_byte,
        from.source_end_byte,
        name,
    )?;
    let mut selected = None;
    for target in candidates {
        if target.local || target.kind != "method" || target.container_id != from.container_id {
            return None;
        }
        if facts.fixed_arity(target.source_start_byte)? == count
            && selected.replace(target).is_some()
        {
            return None;
        }
    }
    Some(overloads::Selection {
        target: selected?,
        reason: "same-class C# overload resolved by fixed argument count",
    })
}

impl Calls<'_> {
    pub(super) fn using_static<'s>(
        &self,
        from: Option<&Symbol>,
        name: &str,
        eligible: impl Iterator<Item = &'s Symbol>,
    ) -> Option<Vec<&'s Symbol>> {
        // `using static T;` makes T's static members callable unqualified.
        // Every match must belong to one imported type; overloads share it.
        let at = from.map_or(0, |s| s.source_start_byte);
        let types: Vec<_> = self
            .type_imports
            .csharp_static_types(&self.source.path, at)
            .collect();
        // The scope chain first: locals and parameters, then members of
        // the enclosing types, their partial parts and bases. Built only
        // when a static import exists.
        if !types.is_empty() && !from.is_some_and(|f| self.csharp_scope_declares(f, name)) {
            let members: Vec<_> = eligible
                .filter(|s| {
                    s.language == "C#" && s.signature.split_whitespace().any(|w| w == "static")
                })
                .filter_map(|s| Some((self.type_imports.type_path(&s.container_id)?, s)))
                .filter(|(owner, _)| types.contains(owner))
                .collect();
            if members
                .first()
                .is_some_and(|(first, _)| members.iter().all(|(owner, _)| owner == first))
            {
                return Some(members.into_iter().map(|(_, to)| to).collect());
            }
        }
        None
    }
}

#[test]
fn csharp_fixed_overloads_follow_parsed_arguments() {
    let one = "static int Pick(int x) => x;";
    let two = "static int Pick(int x, int y) => x + y;";
    for (first, second) in [(one, two), (two, one)] {
        let source = format!(
            r#"class C {{
    {first}
    static int Use(int x, int y) => Pick(Sum(x, y), x);
    static int Sum(int x, int y) => x + y;
    static int Single(int x) => Pick(x);
    static int Both(int x) => Pick(x) + Pick(x, x);
    static int Mixed(int x) => C.Pick(x) + Pick(x, x);
    {second}
    static int Extend(int x) => x;
    static int Extend(int x, int y = 0) => x + y;
    static int Optional(int x) => Extend(x);
    static int Group(int x) => x;
    static int Group(params int[] xs) => xs.Length;
    static int Expanded(int x) => Group(x);
    static int Choose(int x) => x;
    static int Choose(double x) => 0;
    static int Ambiguous(int x) => Choose(x);
}}"#
        );
        // Invoke the C# policy directly. The default route uses the adapter's
        // legacy rules, which deliberately leave overload selection disabled.
        let mut file = File {
            id: "file:C.cs".into(),
            path: "C.cs".into(),
            language: "C#".into(),
            content: source.into_bytes(),
            ..Default::default()
        };
        let (_, backend) = crate::syntax::families::lookup("C#").expect("C# backend");
        let parsed = backend.declarations(&mut file, true, false, None);
        crate::apply_declarations("test", false, &mut file, parsed);
        // This fixture has a single type. Supply its structural owner, as
        // the workspace pass does before the direct-call resolver runs.
        for method in file.symbols.iter_mut().filter(|s| s.kind == "method") {
            method.container_id = "C".into();
        }
        for (caller, name, expected) in [
            ("Use", "Pick", Some("static int Pick(int x, int y)")),
            ("Single", "Pick", Some("static int Pick(int x)")),
            ("Both", "Pick", None),
            ("Mixed", "Pick", None),
            ("Optional", "Extend", None),
            ("Expanded", "Group", None),
            ("Ambiguous", "Choose", None),
        ] {
            let from = file
                .symbols
                .iter()
                .find(|s| s.name == caller)
                .expect("caller");
            let candidates = file.symbols.iter().filter(|s| s.name == name);
            let selected = csharp_fixed_overload(&file, from, name, candidates);
            assert_eq!(
                selected.map(|s| s.target.signature.as_str()),
                expected,
                "{caller}"
            );
        }
    }
}
