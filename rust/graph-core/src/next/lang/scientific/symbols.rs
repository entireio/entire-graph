use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        property_accessors: language == "MATLAB",
        ..Rules::default()
    }
}
