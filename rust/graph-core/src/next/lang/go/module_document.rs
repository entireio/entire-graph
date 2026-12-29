use super::*;
pub(super) fn declarations(src: &[u8], out: &mut Vec<Entity>) {
    if let Some((line, name)) = crate::inventory::go_module(src) {
        let mut module = simple(
            "module",
            name,
            &format!("module {name}"),
            line,
            line,
            String::from_utf8_lossy(src)
                .split('\n')
                .nth(line - 1)
                .unwrap(),
        );
        // Preserve module paths verbatim, including characters outside
        // the fallback document slug alphabet.
        module.name = name.into();
        out.push(module);
    }
}
