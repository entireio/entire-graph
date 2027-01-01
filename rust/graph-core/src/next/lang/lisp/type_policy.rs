use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Clojure" | "ClojureScript" => Rules {
            runtime: (language == "Clojure").then_some("JVM"),
            compatible: Some(|from, to| {
                (from.language == "Clojure" && family(&to.language) == "JVM")
                    || (matches!(to.language.as_str(), "Clojure" | "ClojureScript")
                        && (from.file_path.ends_with(".cljc") || to.file_path.ends_with(".cljc")))
            }),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
