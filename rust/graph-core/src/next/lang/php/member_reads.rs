use super::*;

pub(super) fn properties(masked: &str, start: usize, found: &mut Vec<(usize, usize)>) {
    let depth = depths(masked);
    let property = re!(
        r"(?:\b(?:public|private|protected|var|readonly|static)\s+)+(\??\\?[A-Za-z_][\w\\]*(?:\s*[|&]\s*\??\\?[A-Za-z_][\w\\]*)*)\s+(?:&\s*)?(?:\.\.\.\s*)?\$[A-Za-z_]"
    );
    for c in property.captures_iter(masked) {
        let Some(m) = c.get(1) else {
            continue;
        };
        if depth[m.start()] == 1 {
            found.push((start + m.start(), start + m.end()));
        }
    }
}

pub(super) fn type_names(text: &str) -> Vec<&str> {
    re!(r"\\?[A-Za-z_]\w*(?:\\[A-Za-z_]\w*)*")
        .find_iter(text)
        .map(|m| m.as_str())
        .filter(|n| likely_type(n.rsplit('\\').next().unwrap_or(n)))
        .collect()
}

pub(super) fn attributes(region: &str, from: usize, names: &mut Vec<(usize, String)>) {
    for c in re!(r"#\[([^\[\]]*)\]").captures_iter(region) {
        let Some(m) = c.get(1) else {
            continue;
        };
        for (a, _) in split_top(region, m.start(), m.end()) {
            if let Some(n) = re!(r"^\s*(\\?[A-Za-z_][\w\\]*)").captures(&region[a..]) {
                let Some(n) = n.get(1) else {
                    continue;
                };
                names.push((from + a + n.start(), n.as_str().into()));
            }
        }
    }
}

pub(super) fn type_operators(masked: &str, sites: &mut Vec<TypeSite>) {
    for c in re!(r"\binstanceof\s+(\\?[A-Za-z_][\w\\]*)").captures_iter(masked) {
        let Some(m) = c.get(1) else {
            continue;
        };
        sites.push((
            m.start(),
            m.as_str().into(),
            "USES_TYPE",
            "instanceof operand",
            false,
        ));
    }
    for c in re!(r"\bcatch\s*\(([^)$]*)[$)]").captures_iter(masked) {
        let Some(m) = c.get(1) else {
            continue;
        };
        let mut offset = m.start();
        for part in m.as_str().split('|') {
            let name = part.trim();
            if !name.is_empty() {
                sites.push((
                    offset + part.len() - part.trim_start().len(),
                    name.into(),
                    "USES_TYPE",
                    "caught exception type",
                    false,
                ));
            }
            offset += part.len() + 1;
        }
    }
    for c in re!(r"(\$?\\?[A-Za-z_][\w\\]*)\s*::\s*(\$?[A-Za-z_]\w*)").captures_iter(masked) {
        let (Some(owner), Some(member)) = (c.get(1), c.get(2)) else {
            continue;
        };
        let after = masked[member.end()..].trim_start();
        if owner.as_str().starts_with('$')
            || after.starts_with('(')
            || matches!(owner.as_str(), "self" | "static" | "parent")
        {
            continue;
        }
        let reason = if member.as_str() == "class" {
            "class name literal"
        } else {
            "static member access"
        };
        sites.push((
            owner.start(),
            owner.as_str().into(),
            "USES_TYPE",
            reason,
            false,
        ));
    }
}

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn php_constant(
        &mut self,
        from: &'a Symbol,
        q: &str,
        name: &str,
        at: usize,
    ) -> Option<MemberTarget<'a>> {
        // PHP permits non-ASCII bytes in identifiers. Keep the whole
        // owner so ÉRole cannot match Role or hide a leading '$'.
        let q = q.trim_ascii_end();
        let owner = q
            .rsplit(|c: char| {
                c.is_ascii() && !(c.is_ascii_alphanumeric() || matches!(c, '_' | '\\'))
            })
            .next()
            .unwrap_or_default();
        // A variable, property or preceding class constant is a
        // dynamic receiver, even when it shares an enum's name.
        let prefix = q[..q.len() - owner.len()].trim_end();
        if prefix.ends_with('$') || prefix.ends_with("->") || prefix.ends_with("::") {
            return None;
        }
        if matches!(owner, "self" | "static") {
            self.enclosing_constant(from, name)
        } else {
            self.member_constant(from, owner, name, at)
        }
    }
}
