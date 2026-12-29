use super::*;

pub(super) fn mask(root: Node, src: &[u8], masked: &mut [u8]) {
    // Reuse only existing whitespace at a verified member end.
    // Offsets must continue to refer to the original source.
    // Older grammars can wrap an entire one-line companion in
    // ERROR, leaving no class_body nodes to inspect. In that
    // case the inner member and companion each need a separator.
    let code = crate::c::strip(src);
    static COMPANION: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(
                r"\bcompanion[ \t]+object[ \t]*(?:\w+[ \t]*)?\{[ \t]*(?:fun|val|var)\b[^{}\n]+?([ \t])\}[ \t]*([ \t])\}"
            ).unwrap()
    });
    for cap in COMPANION.captures_iter(&code) {
        for i in [1, 2] {
            let at = cap.get(i).unwrap().start();
            if src[at].is_ascii_whitespace() {
                masked[at] = b';';
            }
        }
    }
    for at in kotlin_member_ends(root, src) {
        if matches!(src.get(at), Some(b' ' | b'\t')) {
            masked[at] = b';';
        }
    }
}
