use super::*;

pub(super) fn tornado(f: &File, out: &mut Vec<Relation>) {
    let src = String::from_utf8_lossy(&f.content);
    for c in re!(r#"\(\s*[rRuUbB]*["']([^"']+)["']\s*,\s*([A-Za-z_][A-Za-z0-9_]*)\b"#)
        .captures_iter(&src)
    {
        let Some(s) = f.symbols.iter().find(|s| s.name == c[2]) else {
            continue;
        };
        let p = c[1]
            .trim_start_matches('^')
            .trim_end_matches('$')
            .trim_matches('/');
        let p = re!(r"\(\?P<([A-Za-z_][A-Za-z0-9_]*)>[^)]*\)").replace_all(p, "{$1}");
        let p = re!(r"\([^)]*\)")
            .replace_all(&p, "{param}")
            .replace("\\/", "/")
            .replace("\\d+", "{param}");
        out.push(edge(
            s,
            &crate::edges::routes::normalize(&format!("/{p}")),
            TORNADO,
            false,
        ));
    }
}
