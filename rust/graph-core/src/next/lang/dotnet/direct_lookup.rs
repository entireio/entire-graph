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
        || from.name == name
        || crate::edges::flows::params(from).contains(name)
    {
        return None;
    }
    let facts = source.facts.as_deref()?.bare_calls.as_deref()?;
    Some(overloads::Selection {
        target: facts.fixed_target(&source.content, from, name, candidates, |_| {})?,
        reason: "same-class C# overload resolved by fixed argument count",
    })
}

impl Calls<'_> {
    // A local or parameter can hide any C# method. Leave overloads, base
    // types and partial declarations to ordinary member lookup.
    pub(in crate::edges) fn csharp_bare_names<'s>(
        &self,
        from: Option<&Symbol>,
        block: &'s str,
        tokens: Option<&mut scip::Tokens>,
    ) -> std::collections::BTreeMap<&'s str, bool> {
        let mut names = resolver::scan_declarations(block, "C#", false, tokens);
        if crate::next::use_family("C#") {
            let facts = self
                .source
                .facts
                .as_deref()
                .and_then(|f| f.bare_calls.as_deref());
            if let (Some(caller), Some(scopes), Some(facts)) =
                (from, self.lexical(&self.source.path), facts)
            {
                // One edge covers every invocation. Keep it when a nested
                // local hides the method at only some of its call sites.
                names.retain(|name, _| {
                    !facts.all_sites(
                        &self.source.content,
                        caller.source_start_byte,
                        caller.source_end_byte,
                        name,
                        |at, _| scopes.declares_local(name, at),
                    )
                });
            }
            return names;
        }
        // Preserve the previous mixed-selector route for unselected C#.
        names.retain(|name, _| {
            if !resolver::formerly_filtered(name) {
                return true;
            }
            let (Some(caller), Some(group)) = (from, self.file.get(*name)) else {
                return false;
            };
            if group.len() != 1 || self.bindings.contains_key(*name) {
                return false;
            }
            let Some(facts) = self
                .source
                .facts
                .as_deref()
                .and_then(|f| f.bare_calls.as_deref())
            else {
                return false;
            };
            if facts.headers.iter().any(|h| {
                h.partial && h.start <= caller.source_start_byte && caller.source_end_byte <= h.end
            }) || csharp_fixed_overload(self.source, caller, name, group.iter().copied())
                .is_none()
            {
                return false;
            }
            let span = caller.source_start_byte..caller.source_end_byte;
            self.lexical(&caller.file_path)
                .is_some_and(|scopes| !scopes.declares_in(name, &span))
        });
        names
    }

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

#[test]
fn csharp_map_calls_require_same_owner_without_shadowing() {
    if !crate::next::selected("C#") {
        return;
    }
    for full in [false, true] {
        let mut inv = Inventory {
            full,
            files: vec![File {
                id: "file:Use.cs".into(),
                path: "Use.cs".into(),
                language: "C#".into(),
                content: br#"class Use {
    private void Map(int n) {}
    void Call() { Map(1); }
    void Parameter(System.Action<int> Map) { Map(2); }
    void Local() { System.Action<int> Map = n => {}; Map(3); }
}
class Other {
    void Unrelated(System.Action<int> Map) { Map(4); }
}"#
                .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let lines: std::collections::HashMap<_, _> = inv.files[0]
            .symbols
            .iter()
            .map(|s| (s.id.clone(), s.start_line))
            .collect();
        let mut callers = vec![];
        crate::next::link::resolve_with_sites(
            &mut inv,
            |r| {
                if r.kind == "CALLS" && lines.get(&r.to_id) == Some(&2) {
                    callers.push(lines[&r.from_id]);
                }
            },
            None,
        );
        assert_eq!(callers, [3], "full = {full}");
    }
}

#[cfg(test)]
#[path = "phase1.rs"]
mod phase1;
