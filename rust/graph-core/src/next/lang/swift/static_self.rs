//! Swift's Self in a method names its enclosing type, even when the
//! method is declared in an extension and has no file-local container ID.
use super::*;

fn simple_receiver(block: &str, call: &Site<'_>) -> Option<()> {
    let prefix = block
        .get(..call.arg_open?)?
        .trim_end()
        .strip_suffix(call.method)?
        .trim_end()
        .strip_suffix('.')?
        .trim_end()
        .strip_suffix("Self")?;
    (!prefix.trim_end().ends_with(['.', '$', '`'])).then_some(())
}

fn static_target<'a>(
    from: &Symbol,
    owner: &str,
    types: impl Iterator<Item = &'a Symbol>,
    methods: impl Iterator<Item = &'a Symbol>,
) -> Option<&'a Symbol> {
    // Do not infer a module, protocol witness or generic specialization.
    let ty =
        only(types.filter(|s| s.language == "Swift" && is_type(s) && s.qualified_name == owner))?;
    if !matches!(ty.kind.as_str(), "class" | "struct" | "enum")
        || ty.local
        || directory(&ty.file_path) != directory(&from.file_path)
    {
        return None;
    }
    // A class method may be overridden. Only a unique static implementation
    // with the exact owner can be selected without dynamic dispatch.
    let to = only(methods.filter(|s| {
        s.language == "Swift"
            && s.kind == "method"
            && s.qualified_name
                .rsplit_once('.')
                .is_some_and(|(v, _)| v == owner)
            && (is_static(s) || s.signature.split_ascii_whitespace().any(|w| w == "class"))
    }))?;
    if to.id == from.id
        || !is_static(to)
        || to.bodyless
        || to.local
        || directory(&to.file_path) != directory(&from.file_path)
        || from.file_path != to.file_path
            && to
                .signature
                .split_ascii_whitespace()
                .any(|w| matches!(w, "private" | "fileprivate"))
    {
        return None;
    }
    Some(to)
}

impl Calls<'_> {
    pub(super) fn swift_static_self(
        &self,
        from: &Symbol,
        block: &str,
        calls: &mut [Site<'_>],
        emit: &mut dyn FnMut(Relation),
    ) {
        if from.kind != "method" || from.local {
            return;
        }
        let Some((owner, _)) = from.qualified_name.rsplit_once('.') else {
            return;
        };
        if owner.contains('.') {
            return;
        }
        for call in calls
            .iter_mut()
            .filter(|c| !c.resolved && c.receiver == "Self")
        {
            if simple_receiver(block, call).is_none() {
                continue;
            }
            let Some(to) = static_target(from, owner, self.named(owner), self.named(call.method))
            else {
                continue;
            };
            emit(call.call(
                from,
                to,
                0.92,
                "Swift Self names a unique static method on the enclosing type",
                "type_inferred",
            ));
            call.resolved = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swift_self_only_selects_unique_static_implementation() {
        let member = |path: &str, name: &str, signature: &str| Symbol {
            file_path: path.into(),
            id: signature.into(),
            language: "Swift".into(),
            kind: "method".into(),
            qualified_name: name.into(),
            signature: signature.into(),
            ..Default::default()
        };
        let ty = Symbol {
            language: "Swift".into(),
            kind: "struct".into(),
            qualified_name: "Ledger".into(),
            file_path: "Core/Types.swift".into(),
            ..Default::default()
        };
        let from = member("Core/Use.swift", "Ledger.post", "func post()");
        let target = member(
            "Core/Helpers.swift",
            "Ledger.send",
            "static func send(_ n: Int)",
        );
        let other = member("Core/Use.swift", "Other.send", "static func send()");
        let instance = member("Core/Helpers.swift", "Ledger.send", "func send()");
        let overloaded = member(
            "Core/Helpers.swift",
            "Ledger.send",
            "static func send(_ n: String)",
        );
        let hidden = member(
            "Core/Helpers.swift",
            "Ledger.send",
            "private static func send()",
        );
        let dynamic = member("Core/Helpers.swift", "Ledger.send", "class func send()");
        let foreign = member("Other/Helpers.swift", "Ledger.send", "static func send()");
        let choose = |items: &[&Symbol]| {
            static_target(&from, "Ledger", [&ty].into_iter(), items.iter().copied())
                .map(|s| s.id.clone())
        };
        assert_eq!(
            choose(&[&target, &instance, &other]),
            Some(target.id.clone())
        );
        assert_eq!(choose(&[&target, &overloaded]), None);
        for item in [&instance, &other, &hidden, &dynamic, &foreign] {
            assert_eq!(choose(&[item]), None);
        }
        assert!(static_target(
            &from,
            "Ledger",
            [&ty, &ty].into_iter(),
            [&target].into_iter()
        )
        .is_none());
    }
}
