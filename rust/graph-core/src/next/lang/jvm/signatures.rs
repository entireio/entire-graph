use super::*;

// Each Kotlin parameter of a declared parameter list: the offset of its
// name in the list, the name, and the leading name of its declared type.
pub(in super::super) fn kotlin_parameters(list: &str) -> Vec<(usize, &str, &str)> {
    let declaration = re!(
        r"^\s*(?:@[\w.:]+(?:\([^)]*\))?\s*)*(?:(?:vararg|noinline|crossinline|override|open|final|private|protected|internal|public|val|var)\s+)*([A-Za-z_]\w*)\s*:\s*([A-Za-z_][\w.]*)?"
    );
    top_level_items(list)
        .into_iter()
        .filter_map(|(at, item)| {
            let c = declaration.captures(item)?;
            let name = c.get(1).unwrap();
            Some((
                at + name.start(),
                name.as_str(),
                c.get(2).map_or("", |m| m.as_str()),
            ))
        })
        .collect()
}

// A Kotlin parameter name is a value, even where it spells an object or
// class. Blank it so only the declared types remain type references.
pub(super) fn kotlin_names_masked(list: &str) -> String {
    let mut text = list.to_owned();
    for (at, name, _) in kotlin_parameters(list) {
        text.replace_range(at..at + name.len(), &" ".repeat(name.len()));
    }
    text
}

pub(super) fn kotlin_parameter_names_masked(s: &Symbol) -> std::borrow::Cow<'_, str> {
    let params = if s.language == "Kotlin" {
        parameter_list(&s.signature)
    } else {
        ""
    };
    if params.is_empty() {
        return s.signature.as_str().into();
    }
    let base = params.as_ptr() as usize - s.signature.as_ptr() as usize;
    let mut text = s.signature.clone();
    text.replace_range(base..base + params.len(), &kotlin_names_masked(params));
    text.into()
}

// Whether `name` is a type parameter in scope at the Kotlin declaration `s`,
// read from the file's generic scopes, parsed once per file on first use.
pub(super) fn kotlin_type_parameter(
    f: &File,
    s: &Symbol,
    name: &str,
    scopes: &mut Option<Vec<generics::Scope>>,
) -> bool {
    let scopes = scopes.get_or_insert_with(|| {
        let scan = || generics::scopes(&f.path, &f.language, &f.content);
        if let Some(facts) = &f.facts {
            crate::model::file_facts(&facts.scopes, scan).to_vec()
        } else {
            scan().unwrap_or_default()
        }
    });
    generics::binds(scopes, declared_at(f, s), name, false)
}
