use super::*;

pub(in super::super) fn ocaml_interface(src: &[u8]) -> Vec<u8> {
    pattern!(VAL, r"^(\s*)val\s+(\([^)\n]*\)|[A-Za-z_][\w']*)\b");
    let mut out = src.to_vec();
    let mut continuation = false;
    let mut depth = 0usize;
    for line in out.split_mut(|&b| b == b'\n') {
        let t = line.trim_ascii();
        if continuation && (t.starts_with(b":") || t.starts_with(b"->") || t.starts_with(b"*")) {
            line.fill(b' ');
            continue;
        }
        continuation = false;
        if depth == 0 {
            if let Some(cap) = VAL.captures(line) {
                let replacement = [&cap[1], b"let ", &cap[2], b" = ()"].concat();
                pad(line, &replacement);
                continuation = true;
                continue;
            }
        }
        for word in t.split(|c| c.is_ascii_whitespace()) {
            match word {
                b"sig" => depth += 1,
                b"end" => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    out
}
