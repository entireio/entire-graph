pub(super) fn bases(sig: &str, mut add: impl FnMut(&str, Option<bool>)) {
    let base = re!(
        r"^(?:mutable )?(?:abstract type|primitive type|struct)\s+\w+(?:\{[^}]*\})?\s*<:\s*([\w.]+)"
    );
    if let Some(c) = base.captures(sig) {
        add(&c[1], Some(true));
    }
}
