use super::*;
pub(super) fn bases(symbol: &Symbol, mut add: impl FnMut(&str, bool)) {
    if let Some(c) = re!(r"\(([^)]*)\)").captures(&symbol.signature) {
        for base in strip_generics(&c[1])
            .split(',')
            .filter(|s| !s.contains('='))
        {
            add(base, true);
        }
    }
}
pub(super) fn protocol(symbol: &Symbol) -> bool {
    re!(r"\(([^)]*)\)")
        .captures(&symbol.signature)
        .is_some_and(|c| {
            c[1].split(',').any(|base| {
                let base = base.trim();
                re!(r"^(?:typing\.|typing_extensions\.|abc\.)?(?:Protocol|ABC)(?:\[.*)?$")
                    .is_match(base)
                    || re!(r"^metaclass\s*=\s*(?:abc\.)?ABCMeta$").is_match(base)
            })
        })
}
