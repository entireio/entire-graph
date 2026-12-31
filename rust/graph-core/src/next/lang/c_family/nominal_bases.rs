use super::*;
// Keep a qualified base through namespace lookup. Dropping detail:: from
// detail::Buffer<T> either loses the base or selects an unrelated Buffer.
pub(super) fn cpp(symbol: &Symbol, out: &mut Vec<(String, Option<bool>)>) {
    let sig = header(&symbol.signature, false);
    let Some(c) = re!(r"[^:]:([^:].*)$").captures(&sig) else {
        return;
    };
    for base in c[1].split(',') {
        if !crate::next::use_family("C++") {
            // The production resolver compares only the final name.
            if let Some(word) = base.split_whitespace().last() {
                let name = hierarchy::last_segment(word);
                if name != symbol.name && re!(r"^[\p{L}_][\w$]*$").is_match(name) {
                    out.push((name.to_owned(), Some(true)));
                }
            }
            continue;
        }
        let base = re!(r"^(?:(?:public|protected|private|virtual)\s+)+").replace(base.trim(), "");
        let base = re!(r"\s*::\s*").replace_all(base.trim(), "::");
        let Some(name) = base.split_whitespace().last() else {
            continue;
        };
        if name != symbol.name
            && re!(r"^(?:::)?[\p{L}_][\w$]*(?:::[\p{L}_][\w$]*)*$").is_match(name)
        {
            out.push((name.to_owned(), Some(true)));
        }
    }
}

#[test]
fn cpp_template_bases_retain_their_qualifiers() {
    let class = Symbol {
        kind: "struct".into(),
        name: "View".into(),
        language: "C++".into(),
        signature: "struct View : public detail :: Buffer<T, U>, virtual ::api::View, public Plain"
            .into(),
        ..Default::default()
    };
    let bases = super::bases(&class);
    assert_eq!(
        bases,
        [
            ("detail::Buffer".into(), Some(true)),
            ("::api::View".into(), Some(true)),
            ("Plain".into(), Some(true))
        ]
    );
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
