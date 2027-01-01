use super::*;

pub(super) fn annotations(block: &str) -> HashMap<String, String> {
    let mut annotations = Annotations::default();
    for pat in [
        re!(
            r"\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*[!?]?\s*:\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?(?:<[^>\n]*>)?)"
        ),
        re!(
            r"\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*inject\s*(?:<[^>\n]*>)?\(\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\b"
        ),
    ] {
        for c in pat.captures_iter(block) {
            annotations.record(&c[1], &c[2]);
        }
    }
    annotations.finish()
}
