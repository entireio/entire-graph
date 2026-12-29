use super::*;

pub(super) fn attributes(region: &str, from: usize, names: &mut Vec<(usize, String)>) {
    for c in re!(r"\[\s*(?:[A-Za-z]+\s*:\s*)?([^\[\]]*)\]").captures_iter(region) {
        let Some(m) = c.get(1) else {
            continue;
        };
        for (a, _) in split_top(region, m.start(), m.end()) {
            if let Some(n) = re!(r"^\s*((?:global::)?[A-Za-z_][\w.]*)").captures(&region[a..]) {
                let Some(n) = n.get(1) else {
                    continue;
                };
                names.push((
                    from + a + n.start(),
                    n.as_str().trim_start_matches("global::").into(),
                ));
            }
        }
    }
}

pub(super) fn type_arguments(masked: &str, sites: &mut Vec<TypeSite>) {
    // The operand with its type arguments, `typeof(List<Widget>)`.
    for c in
        re!(r"\btypeof\s*\(\s*([A-Za-z_][\w.]*(?:\s*<[\w\s.,<>\[\]?]*>)?)").captures_iter(masked)
    {
        let Some(m) = c.get(1) else {
            continue;
        };
        let (head, args) = m.as_str().split_once('<').unwrap_or((m.as_str(), ""));
        sites.push((
            m.start(),
            head.trim().into(),
            "USES_TYPE",
            "typeof operand",
            false,
        ));
        for name in type_paths(args) {
            let offset = name.as_ptr() as usize - masked.as_ptr() as usize;
            sites.push((offset, name.into(), "USES_TYPE", "typeof operand", false));
        }
    }
    csharp_type_arguments(masked, sites);
}

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn csharp_binds(&mut self, name: &str, at: usize) -> bool {
        if self.scopes.is_none() {
            let scopes = crate::syntax::lexical::shared(self.f, &self.text, self.budget).ok();
            if scopes.is_none() {
                self.timed_out("constant reads through a receiver");
            }
            self.scopes = Some(scopes);
        }
        match &self.scopes {
            Some(Some(scopes)) => scopes.declares(name, at),
            // Without the scopes the receiver may be a value: no edge.
            _ => true,
        }
    }

    pub(super) fn csharp_constant(
        &mut self,
        from: &'a Symbol,
        owner: &str,
        name: &str,
        at: usize,
        member: usize,
    ) -> Option<MemberTarget<'a>> {
        // A parameter, local, pattern variable, lambda
        // parameter or field named like the type is the
        // receiver, not the type.
        let target = self.member_constant(from, owner, name, member);

        if target.is_some() && (!self.reads_at(at) || self.binds(from, owner, at)) {
            return None;
        }
        target
    }
}
