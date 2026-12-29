use super::{Extent, FilePass, Rules, Stage};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "C#" => Rules {
            literal_overloads: Some(LITERALS),
            fixed_calls: Some(sibling_calls),
            extent: Extent::Bytes,
            routes: true,
            methods: true,
            extensions: true,
            candidate: Some(candidate),
            ..Rules::default()
        },
        "Visual Basic .NET" | "XAML" | "MSBuild Project" => Rules {
            project: Some(Stage::Dotnet),
            ..Rules::default()
        },
        "Razor" => Rules {
            pass: FilePass::TemplateImports,
            ..Rules::default()
        },
        "F#" => Rules {
            pass: FilePass::FSharp,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

pub(in crate::edges::bind) fn candidate(
    _: &crate::edges::Calls<'_>,
    s: &crate::model::Symbol,
) -> bool {
    // C# constructor overloads share their class's name. A new
    // expression targets the class, not one of these declarations.
    if s.kind == "method" {
        return !s
            .qualified_name
            .rsplit_once('.')
            .is_some_and(|(owner, name)| owner.rsplit('.').next() == Some(name));
    }
    true
}

use crate::edges::overloads::{default_type, Policy};

const LITERALS: Policy = Policy {
    string: Some("string"),
    number: |text| default_type(text, "int", "double", i32::MAX as u64),
    parameter: |param| {
        let mut words = param.split_whitespace();
        let ty = words.next()?;
        let _name = words.next()?;
        words.next().is_none().then_some(ty)
    },
};

// Resolve distinct overloads before the generic same-name recursion guard.
// Equal, ambiguous, or mixed targets retain the normal recursion policy.
fn sibling_calls<'a>(
    file: &crate::model::File,
    from: &crate::model::Symbol,
    name: &str,
    _block: &str,
    candidates: &[&'a crate::model::Symbol],
) -> Option<Vec<(&'a crate::model::Symbol, usize)>> {
    if from.name != name || crate::edges::flows::params(from).contains(name) {
        return None;
    }
    let facts = file.facts.as_deref()?.bare_calls.as_deref()?;
    if facts
        .headers
        .iter()
        .any(|h| h.partial && h.start <= from.source_start_byte && from.source_end_byte <= h.end)
    {
        return None;
    }
    let mut sites = Vec::new();
    let target = facts.fixed_target(
        &file.content,
        from,
        name,
        candidates.iter().copied(),
        |at| sites.push(at),
    )?;
    (target.id != from.id).then(|| sites.into_iter().map(|at| (target, at)).collect())
}

#[test]
fn csharp_sibling_calls_exclude_recursion_and_ambiguous_sites() {
    let single = "static int Sort(int x) => Sort(x, x);";
    let double = "static int Sort(int x, int y) => Sort(x, y);";
    for (first, second, expected) in [
        (single, double, true),
        (double, single, true),
        ("static int Sort(int x) => Other.Sort(x, x);", double, false),
        (
            "static int Sort(int x) => Sort(x) + Sort(x, x);",
            double,
            false,
        ),
        (single, "static int Sort(int x, int y = 0) => y;", false),
    ] {
        let mut file = crate::model::File {
            id: "file:Sorter.cs".into(),
            path: "Sorter.cs".into(),
            language: "C#".into(),
            content: format!("class Sorter {{\n{first}\n{second}\n}}").into_bytes(),
            ..Default::default()
        };
        let (_, backend) = crate::syntax::families::lookup("C#").expect("backend");
        let parsed = backend.declarations(&mut file, true, false, None);
        crate::apply_declarations("test", false, &mut file, parsed);
        for method in file.symbols.iter_mut().filter(|s| s.kind == "method") {
            method.container_id = "Sorter".into();
        }
        let group = file
            .symbols
            .iter()
            .filter(|s| s.name == "Sort")
            .collect::<Vec<_>>();
        assert_eq!(group.len(), 2);
        for &from in &group {
            let targets = sibling_calls(&file, from, "Sort", "", &group);
            if expected && from.signature == "static int Sort(int x)" {
                let calls = targets.expect("unique sibling");
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].0.signature, "static int Sort(int x, int y)");
                let at = from.source_start_byte + calls[0].1;
                assert!(file.content[at..].starts_with(b"Sort(x, x)"));
            } else {
                assert!(targets.is_none());
            }
        }
    }
}
