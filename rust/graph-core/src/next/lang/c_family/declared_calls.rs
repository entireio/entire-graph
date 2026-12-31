use super::*;

impl<'a> Calls<'a> {
    pub(super) fn objc_declared(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        send: &mut SendCall<'_>,
    ) {
        let Some((class, _)) = from.qualified_name.rsplit_once('.') else {
            return;
        };
        // Objective-C interface and implementation records have
        // different IDs. Read the property on the interface and
        // dispatch to the implementation which owns the selector.
        let mut interfaces = self
            .named(class)
            .filter(|s| s.signature.starts_with("@interface "));
        let (Some(interface), None) = (interfaces.next(), interfaces.next()) else {
            return;
        };
        for c in re!(r"\[\s*self\.(\w+)\s+(\w+)").captures_iter(block) {
            let ty = re!(r"@property\s*(?:\([^)]*\))?\s*([A-Z]\w*)\s*\*\s*(\w+)\s*;")
                .captures_iter(&interface.signature)
                .find(|p| p[2] == c[1]);
            if let Some(target) = ty.and_then(|p| self.nearest(idx, from, &p[1], Some(&c[2]))) {
                if let Some(method) = c.get(2) {
                    send(&target.id, token(method), &c[0]);
                }
            }
        }
    }
}
impl<'a> Calls<'a> {
    pub(super) fn cpp_declared(&self, block: &str, owner: &str, send: &mut SendCall<'_>) {
        for c in re!(r"\bthis\s*->\s*(\w+)\s*\(").captures_iter(block) {
            if let Some(method) = c.get(1) {
                send(owner, token(method), c[0].trim_end_matches('('));
            }
        }
    }
}
