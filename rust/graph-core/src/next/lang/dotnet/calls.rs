use super::{Extent, FilePass, Rules, Stage};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "C#" => Rules {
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
