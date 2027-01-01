use super::*;

pub(super) fn annotations(block: &str) -> HashMap<String, String> {
    let mut annotations = Annotations::default();
    for c in re!(r"(?m)(?:^|[;{}])\s*(?:final\s+)?([A-Z]\w*(?:\.[A-Z]\w*)*(?:<[^<>;={}]*>)?(?:\[\])?)\s+([a-z_$][\w$]*)\s*[=;]").captures_iter(block){
                annotations.record(&c[2], c[1].trim_end_matches("[]"));
            }
    annotations.finish()
}
