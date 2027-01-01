use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        namespaces: language == "PHP",
        view_name: language == "Blade",
        ..Rules::default()
    }
}
