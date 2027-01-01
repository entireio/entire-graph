use super::*;

impl<'a> Calls<'a> {
    pub(super) fn csharp_declared_constructor(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        send: &mut SendCall<'_>,
    ) {
        let pattern = re!(r"\bnew\s+([A-Z]\w*)\s*<[^;{}()]+>\s*\([^()]*\)\s*\.\s*(\w+)\s*\(");
        for c in pattern.captures_iter(block) {
            let Some(ty) = self.nearest(idx, from, &c[1], None) else {
                continue;
            };
            let Some(method) = c.get(2) else {
                continue;
            };
            send(&ty.id, token(method), c[0].trim_end_matches('('));
        }
    }
}
