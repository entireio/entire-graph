use super::{Extent, Rules, Script};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "JavaScript" => Rules {
            script: Script::Dynamic,
            extent: Extent::StaticBlocks,
            routes: true,
            stubs: Some(stubs),
            ..Rules::default()
        },
        "TypeScript" => Rules {
            script: Script::Typed,
            extent: Extent::StaticBlocks,
            routes: true,
            stubs: Some(stubs),
            candidate: Some(candidate),
            ..Rules::default()
        },
        "Vue" => Rules {
            script: Script::Vue,
            extent: Extent::StaticBlocks,
            stubs: Some(stubs),
            ..Rules::default()
        },
        "Svelte" | "Astro" => Rules {
            script: Script::Component,
            extent: Extent::StaticBlocks,
            stubs: Some(stubs),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

// Match the host's jsImporterExtension, including uppercase extensions.
pub(in crate::edges) fn js_importer(path: &str) -> bool {
    js_import_extension(crate::edges::extension(path))
}

pub(in crate::edges) fn js_import_extension(ext: &str) -> bool {
    [
        "js", "jsx", "ts", "tsx", "ets", "vue", "svelte", "astro", "mjs", "cjs", "mts", "cts",
    ]
    .iter()
    .any(|s| ext.eq_ignore_ascii_case(s))
}

pub(in crate::edges::bind) fn stubs() -> &'static crate::next::pattern::Regex {
    re!(
        r"(?m)^[ \t\r]*(?:export\s+)?(?:(?:public|private|protected|readonly|static|abstract|override|declare|async)\s+)*[A-Za-z_$][A-Za-z0-9_$]*\s*(?:<[^>{}\n]*>)?\([^{};\n]*\)\s*:\s*[^{};\n]+;?\s*$"
    )
}

pub(in crate::edges::bind) fn candidate(
    calls: &crate::edges::Calls<'_>,
    s: &crate::model::Symbol,
) -> bool {
    // Anonymous mixin classes borrow their factory's name for
    // type edges. A call invokes the enclosing factory itself.
    if s.kind == "class" {
        return !calls.global.get(s.name.as_str()).is_some_and(|symbols| {
            symbols.iter().any(|factory| {
                factory.kind == "function"
                    && factory.file_path == s.file_path
                    && factory.source_start_byte < s.source_start_byte
                    && s.source_end_byte <= factory.source_end_byte
            })
        });
    }
    true
}
