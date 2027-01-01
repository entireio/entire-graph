use super::*;
pub(super) fn bases(sig: &str, mut add: impl FnMut(&str, Option<bool>)) {
    let sig = header(sig, false);
    for c in re!(r"\b(extends|implements|with)\s+([\w.]+(?:\s*,\s*[\w.]+)*)").captures_iter(&sig) {
        add(&c[2], Some(&c[1] == "extends"));
    }
}
