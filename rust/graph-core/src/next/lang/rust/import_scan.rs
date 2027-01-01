use super::*;
impl Binder<'_, '_> {
    pub(super) fn rust(&mut self, content: &str) {
        modules::rust_bindings(content, &mut |local, spec| {
            let original = spec.rsplit("::").next().unwrap_or_default();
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

pub(super) fn rust_use() -> &'static crate::next::pattern::Regex {
    re!(r"^\s*use\s+([^;]+);")
}
