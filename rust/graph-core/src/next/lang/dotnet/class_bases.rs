use super::*;
pub(super) fn bases(symbol: &Symbol, mut add: impl FnMut(&str, bool)) {
    let signature = strip_generics(&symbol.signature);
    if let Some((_, tail)) = signature
        .split(" where ")
        .next()
        .unwrap_or_default()
        .split_once(':')
    {
        for base in tail.split(',') {
            let name = last_segment(base);
            let interface = name.starts_with('I') && crate::unicode::capitalised(&name[1..]);
            add(base, !interface);
        }
    }
}
