use super::*;
pub(super) fn declarations(src: &[u8], out: &mut Vec<Entity>) {
    if let Some((line, name)) = crate::inventory::go_module(src) {
        let text = String::from_utf8_lossy(src);
        let Some(source) = line.checked_sub(1).and_then(|i| text.split('\n').nth(i)) else {
            return;
        };
        let mut module = simple(
            "module",
            name,
            &format!("module {name}"),
            line,
            line,
            source,
        );
        // Preserve module paths verbatim, including characters outside
        // the fallback document slug alphabet.
        module.name = name.into();
        out.push(module);
    }
}
