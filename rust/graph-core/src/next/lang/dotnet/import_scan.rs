use super::*;

pub(super) fn razor(content: &str, specs: &mut BTreeSet<String>) {
    use crate::fallback::templates::{scan, Site};
    scan("Razor", content, |_, site| {
        if let Site::Using(namespace) = site {
            specs.insert(namespace.to_string());
        }
    });
}
pub(super) fn named_type(spec: &str) -> bool {
    spec.split_whitespace().next() == Some("static") || spec.contains('=')
}
