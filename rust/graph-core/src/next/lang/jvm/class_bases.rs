use super::*;
pub(super) fn java(symbol: &Symbol, content: &[u8], mut add: impl FnMut(&str, bool)) {
    // Java headers come from the shared reader, which ends each clause
    // at `permits` and skips annotations, over the header as written.
    let header = java_header::java_header_source(content, symbol);
    if let Some(class) = java_header::java_class_header(header)
        .classes
        .into_iter()
        .next()
    {
        add(&class.extends.join(","), true);
        add(&class.implements.join(","), false);
    }
}
