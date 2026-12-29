use super::*;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        runtime: Some("C"),
        compatible: Some(accept),
        declarator: if language == "C++" {
            Some(declarator)
        } else {
            None
        },
        ..Rules::default()
    }
}

fn declarator(s: &Symbol) -> &str {
    if s.signature.contains("__launch_bounds__") {
        crate::syntax::dialect::kernels::declarator(&s.file_path, &s.signature)
    } else {
        &s.signature
    }
}
fn accept(from: &Symbol, to: &Symbol) -> bool {
    match (from.language.as_str(), to.language.as_str()) {
        ("Objective-C", "Swift") => crate::edges::swift_exposure::visible(to),
        ("C" | "C++", _) | ("Objective-C", "C++") => {
            crate::edges::full_c::compatible(&from.language, to)
        }
        ("Objective-C", "C") | ("Objective-C++", "C" | "C++" | "Objective-C" | "Swift") => true,
        _ => false,
    }
}
