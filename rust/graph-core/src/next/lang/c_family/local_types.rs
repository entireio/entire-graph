use super::*;

pub(super) fn parameters(from: &Symbol, methods: &mut Types) {
    let args = strip_generics(&from.signature);
    for c in re!(r"(?:\(|,)\s*(?:const\s+)?(?:\w+::)*([A-Za-z_]\w*)\s*(?:const\s*)?[*&]+\s*(\w+)\b")
        .captures_iter(&args)
    {
        methods.insert(c[2].into(), (c[1].into(), Source::Parameter));
    }
}
