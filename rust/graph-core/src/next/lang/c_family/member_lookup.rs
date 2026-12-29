use super::*;

impl<'a> Calls<'a> {
    pub(super) fn definition<'s>(&self, method: &'s Symbol) -> &'s Symbol
    where
        'a: 's,
    {
        if method.language != "C++" || !method.bodyless {
            return method;
        }
        crate::edges::full_c::definition(
            method,
            self.global
                .get(method.name.as_str())
                .map_or(&[][..], Vec::as_slice),
        )
        .unwrap_or(method)
    }
    pub(super) fn cpp_binding_owner(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        binding: &Variable,
        method: &str,
    ) -> Option<(&'a Symbol, Source)> {
        let path = binding.path.as_deref()?;
        let call = matches!(binding.kind, VariableKind::Call);
        let mut candidates = self
            .named(hierarchy::last_segment(path))
            .filter(|s| is_type(s) || call && s.kind == "function" && s.language == "C++");
        let selected = type_imports::cpp::choose(
            &self.type_imports.cpp,
            self.source,
            Some(from),
            binding.span.start,
            path,
            candidates.clone(),
        )
        .or_else(|| {
            if !call {
                return self.receiver_owner(idx, from, path, Some(method));
            }
            let only = candidates.next()?;
            candidates.next().is_none().then_some(only)
        })?;
        if is_type(selected) {
            let source = if matches!(binding.kind, VariableKind::Parameter) {
                Source::Parameter
            } else {
                Source::Local
            };
            return Some((selected, source));
        }
        let (unit, result) = self.factory_return(selected)?;
        let mut types = self
            .named(hierarchy::last_segment(result))
            .filter(|s| is_type(s));
        let owner = type_imports::cpp::choose(
            &self.type_imports.cpp,
            unit,
            Some(selected),
            selected.source_start_byte,
            result,
            types.clone(),
        )
        .or_else(|| {
            let only = types.next()?;
            types.next().is_none().then_some(only)
        })?;
        Some((owner, Source::Factory))
    }
}

pub(super) fn property<'a>(
    properties: &'a HashMap<String, String>,
    namespace: &str,
    name: &str,
) -> Option<(&'a str, Source)> {
    let compact;
    let name = if name.contains("::") {
        compact = name.split_whitespace().collect::<String>();
        if let Some(global) = compact.strip_prefix("::") {
            return properties
                .get(global)
                .map(|t| (t.as_str(), Source::Property));
        }
        &compact
    } else {
        name
    };
    let mut scope = namespace.trim_end_matches("::");
    while !scope.is_empty() {
        if let Some(ty) = properties.get(&format!("{scope}::{name}")) {
            return Some((ty.as_str(), Source::Property));
        }
        scope = scope.rsplit_once("::").map_or("", |(parent, _)| parent);
    }
    properties.get(name).map(|t| (t.as_str(), Source::Property))
}
