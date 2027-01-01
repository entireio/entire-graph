use super::*;
pub(super) fn document(stem: &str, text: &str) -> Entity {
    simple(
        "document",
        stem,
        &format!("html document {stem}"),
        1,
        text.split('\n').count(),
        stem,
    )
}
pub(super) fn html(line: &str, record: &mut Line<'_>) {
    for c in re!(r#"(?:^|\s)id\s*=\s*["']([^"']+)["']"#).captures_iter(line) {
        let name = slug(&c[1]);
        if !name.is_empty() {
            record.add("element", &name, format!("html id {}", &c[1]), true)
        }
    }
}
pub(super) fn css(line: &str, record: &mut Line<'_>) {
    if let Some(c) = re!(r"^\s*([.#]?[A-Za-z_][A-Za-z0-9_-]*)\s*\{").captures(line) {
        record.add(
            "selector",
            c[1].trim_start_matches(['.', '#']),
            format!("css selector {}", &c[1]),
            false,
        )
    }
}
