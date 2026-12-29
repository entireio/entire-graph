use super::*;
pub(super) fn cpp(sig: &str, mut add: impl FnMut(&str, Option<bool>)) {
    let sig = header(sig, false);
    if let Some(c) = re!(r"[^:]:([^:].*)$").captures(&sig) {
        for item in c[1].split(',') {
            if let Some(name) = item.split_whitespace().last() {
                add(name, Some(true));
            }
        }
    }
}
pub(super) fn objc(sig: &str, mut add: impl FnMut(&str, Option<bool>)) {
    if let Some(c) =
        re!(r"^@(interface|protocol)\s+\w+\s*(?::\s*(\w+)\s*)?(?:<([\w,\s]+)>)?").captures(sig)
    {
        if let Some(base) = c.get(2) {
            add(base.as_str(), Some(true));
        }
        if let Some(protocols) = c.get(3) {
            add(protocols.as_str(), Some(&c[1] == "protocol"));
        }
    }
}
