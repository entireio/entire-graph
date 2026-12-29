use super::*;
impl Binder<'_, '_> {
    pub(super) fn rust(&mut self, content: &str) {
        modules::rust_bindings(content, &mut |local, spec| {
            let original = spec.rsplit("::").next().unwrap();
            self.bind_member(
                local,
                spec,
                (original != local).then_some(original),
                false,
                false,
            );
        });
    }
}

pub(super) fn rust_use() -> &'static regex::Regex {
    re!(r"^\s*use\s+([^;]+);")
}
