use super::*;

pub(super) fn annotations(block: &str) -> HashMap<String, String> {
    let mut annotations = Annotations::default();
    for c in re!(r"\b([a-z_]\w*)\s*=\s*(?:[A-Z]\w*::)*([A-Z]\w*)\s*\.\s*new\b").captures_iter(block)
    {
        annotations.record(&c[1], &c[2]);
    }
    annotations.finish()
}
