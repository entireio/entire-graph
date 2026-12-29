use super::*;

pub(in super::super) fn swift(src: &[u8]) -> Vec<u8> {
    pattern!(THROWS, r"throws\([A-Za-z_][A-Za-z0-9_.<>]*\)");
    pattern!(
        WRAPPER,
        r"(?m)^([ \t]*@[A-Za-z_][A-Za-z0-9_]*(?:\([^)]*\))?[ \t]+)(?:var|let)\s+"
    );
    pattern!(FOR, r"(?m)^(\s*)for try await (\w+) in try ([^\n{]+)\{");
    pattern!(MULTI, r#"(?s)""".*?""""#);
    let mut out = src.to_vec();
    replace(&mut out, &THROWS, b"throws");
    for c in WRAPPER.captures_iter(src) {
        if let Some(attribute) = c.get(1) {
            out[attribute.range()].fill(b' ');
        }
    }
    for c in FOR.captures_iter(src) {
        let replacement = [&c[1], b"for ", &c[2], b" in ", &c[3], b"{"].concat();
        if let Some(statement) = c.get(0) {
            pad(&mut out[statement.range()], &replacement);
        }
    }
    for m in MULTI.find_iter(src) {
        blank(&mut out[m.range()]);
        out[m.start()..m.start() + 2].fill(b'"')
    }
    out
}
