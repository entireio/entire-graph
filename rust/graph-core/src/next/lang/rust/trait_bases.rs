use super::*;

/// Rust records trait implementations on impl blocks. Production resolves
/// those after the declaration pass and uses them solely for inheritance
/// relations and overrides, not for explicit receiver resolution.
pub(super) fn rust_bases(file: &File) -> Vec<(&Symbol, String, Option<bool>, f64)> {
    let source = String::from_utf8_lossy(&file.content);
    let mut types = HashMap::new();
    for s in file.symbols.iter().filter(|s| is_type(s)) {
        types.entry(s.name.as_str()).or_insert(s);
    }
    let mut out = Vec::new();
    for c in re!(r"\bimpl\b(?:\s*<[^>]*>)?\s+([A-Za-z_][\w:]*)(?:<[^>]*>)?\s+for\s+([A-Za-z_]\w*)")
        .captures_iter(&source)
    {
        let name = last_segment(&c[1]);
        if let Some(&from) = types.get(&c[2]).filter(|_| !name.is_empty()) {
            out.push((from, name.to_owned(), Some(false), 0.9))
        }
    }
    for c in re!(r"\btrait\s+([A-Za-z_]\w*)(?:<[^>]*>)?\s*:\s*([^{\n]+)").captures_iter(&source) {
        let Some(&from) = types.get(&c[1]) else {
            continue;
        };
        for name in strip_generics(&c[2]).split(',').map(last_segment) {
            if re!(r"^[A-Za-z_][A-Za-z_0-9]*$").is_match(name) {
                out.push((from, name.to_owned(), Some(true), 0.85));
            }
        }
    }
    out
}
