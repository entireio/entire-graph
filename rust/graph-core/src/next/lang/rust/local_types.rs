use super::*;

pub(super) fn annotations(block: &str) -> HashMap<String, String> {
    let mut annotations = Annotations::default();
    for c in re!(r"\b(?:let\s+(?:mut\s+)?)?([a-z_]\w*)\s*(?::[^=\n]+)?=\s*(?:(?:[A-Za-z_]\w*)::)*([A-Z]\w*)::[A-Za-z_]\w*(?:\s*::\s*<[^>\n]*>)?\s*\(").captures_iter(block){
                annotations.record(&c[1], &c[2]);
            }
    annotations.finish()
}
