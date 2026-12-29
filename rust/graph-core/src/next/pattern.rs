//! Fallible matching for the engine's built-in patterns. A broken built-in
//! rule must not abort the process or alter the input to subsequent rules.
//! Dynamic patterns use regex::Regex directly and handle their own failures.
use std::borrow::Cow;
use std::sync::OnceLock;

static ERROR: OnceLock<String> = OnceLock::new();

pub(crate) fn failed(error: regex::Error) {
    ERROR.get_or_init(|| format!("Cannot compile graph rule: {error}"));
}

pub(crate) fn failure() -> Option<crate::model::Diagnostic> {
    ERROR.get().map(|message| crate::model::Diagnostic {
        code: "E_PARSE_ERROR".into(),
        severity: "warning".into(),
        detail: message.clone(),
        effect_scope: "repository".into(),
        effect_on_semantic_completeness: "Matches of an unavailable built-in pattern were omitted"
            .into(),
        ..Default::default()
    })
}

macro_rules! fixed_patterns {
    ($module:ident, $text:ty) => {
        pub(crate) struct Regex(Option<$module::Regex>);

        impl Regex {
            pub(crate) fn new(source: &str) -> Self {
                let compiled = $module::Regex::new(source);
                #[cfg(test)]
                assert!(compiled.is_ok(), "invalid built-in pattern: {source}");
                match compiled {
                    Ok(regex) => Self(Some(regex)),
                    Err(error) => {
                        failed(error);
                        Self(None)
                    }
                }
            }
            pub(crate) fn is_match(&self, text: &$text) -> bool {
                self.0.as_ref().is_some_and(|re| re.is_match(text))
            }
            pub(crate) fn find<'h>(&self, text: &'h $text) -> Option<$module::Match<'h>> {
                self.0.as_ref()?.find(text)
            }
            pub(crate) fn find_at<'h>(
                &self,
                text: &'h $text,
                at: usize,
            ) -> Option<$module::Match<'h>> {
                self.0.as_ref()?.find_at(text, at)
            }
            pub(crate) fn captures<'h>(&self, text: &'h $text) -> Option<$module::Captures<'h>> {
                self.0.as_ref()?.captures(text)
            }
            pub(crate) fn captures_at<'h>(
                &self,
                text: &'h $text,
                at: usize,
            ) -> Option<$module::Captures<'h>> {
                self.0.as_ref()?.captures_at(text, at)
            }
            pub(crate) fn find_iter<'r, 'h>(
                &'r self,
                text: &'h $text,
            ) -> impl Iterator<Item = $module::Match<'h>> + use<'r, 'h> {
                self.0
                    .as_ref()
                    .map(|re| re.find_iter(text))
                    .into_iter()
                    .flatten()
            }
            pub(crate) fn captures_iter<'r, 'h>(
                &'r self,
                text: &'h $text,
            ) -> impl Iterator<Item = $module::Captures<'h>> + use<'r, 'h> {
                self.0
                    .as_ref()
                    .map(|re| re.captures_iter(text))
                    .into_iter()
                    .flatten()
            }
            pub(crate) fn replace_all<'h>(
                &self,
                text: &'h $text,
                by: impl $module::Replacer,
            ) -> Cow<'h, $text> {
                self.0
                    .as_ref()
                    .map_or(Cow::Borrowed(text), |re| re.replace_all(text, by))
            }
        }
    };
}
fixed_patterns!(regex, str);

impl Regex {
    pub(crate) fn replace<'h>(&self, text: &'h str, by: impl regex::Replacer) -> Cow<'h, str> {
        self.0
            .as_ref()
            .map_or(Cow::Borrowed(text), |re| re.replace(text, by))
    }
    pub(crate) fn split<'r, 'h>(
        &'r self,
        text: &'h str,
    ) -> impl Iterator<Item = &'h str> + use<'r, 'h> {
        self.0
            .as_ref()
            .map(|re| re.split(text))
            .into_iter()
            .flatten()
            .chain(self.0.is_none().then_some(text))
    }
}

pub(crate) mod bytes {
    use super::{failed, Cow};
    use regex::bytes as raw;
    fixed_patterns!(raw, [u8]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_patterns_preserve_offsets_and_disabled_rules_leave_inputs_alone() {
        let text = "ü read(a) read(b)";
        let calls = Regex::new(r"read\((\w)\)");
        assert_eq!(
            calls.find_iter(text).map(|m| m.start()).collect::<Vec<_>>(),
            [3, 11]
        );
        assert_eq!(
            calls
                .captures_iter(text)
                .filter_map(|c| c.get(1).map(|m| m.as_str()))
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        let bytes = bytes::Regex::new(r"(?-u)read\(");
        assert_eq!(bytes.find_iter(text.as_bytes()).count(), 2);
        let missing = Regex(None);
        assert!(!missing.is_match(text));
        assert!(missing.find(text).is_none());
        assert_eq!(missing.replace_all(text, "write"), text);
        assert_eq!(missing.split(text).collect::<Vec<_>>(), [text]);
    }
}
