use super::*;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        namespaces: language == "C++",
        nested_namespaces: language == "C++",
        hash_declarations: matches!(language, "C++" | "Objective-C++"),
        selectors: language == "Objective-C",
        aliases: matches!(language, "C" | "C++").then_some(aliases),
        ..Rules::default()
    }
}

fn aliases(file: &File, e: &Entity, name: &str, owner: Option<&Symbol>) -> Vec<String> {
    if file.language == "C++"
        && e.kind == "function"
        && crate::syntax::dialect::kernels::entry_point(&file.path, &e.signature)
    {
        vec![format!("kernel:{}", e.name)]
    } else if type_like(&e.kind) {
        specialization_head(name, &e.signature)
            .map(|head| vec![head.to_owned(), format!("{name}<{head}>")])
            .unwrap_or_default()
    } else {
        owner
            .filter(|s| type_like(&s.kind))
            .map(|s| s.aliases.to_vec())
            .unwrap_or_default()
    }
}

// Keep the declared name and compound ID unchanged. The leading type
// argument of a C++ specialization supplies additional search aliases.
fn specialization_head<'a>(name: &str, signature: &'a str) -> Option<&'a str> {
    if name.is_empty() || !signature.contains('<') {
        return None;
    }
    let identifier = |b: u8| b == b'_' || b.is_ascii_alphanumeric();
    let offset = signature.match_indices(name).find_map(|(start, _)| {
        if start > 0 {
            let prev = signature.as_bytes()[start - 1];
            if identifier(prev) || prev == b'.' {
                return None;
            }
        }
        let end = start + name.len();
        (signature.as_bytes().get(end) == Some(&b'<')).then_some(end + 1)
    })?;
    let rest = &signature[offset..];
    let mut depth = 1;
    let end = rest.bytes().position(|b| {
        if b == b'<' {
            depth += 1
        }
        if b == b'>' {
            depth -= 1
        }
        depth == 0
    })?;
    let args = &rest[..end];
    let first = args
        .bytes()
        .position(|b| {
            match b {
                b'<' | b'(' | b'[' => depth += 1,
                b'>' | b')' | b']' => depth -= 1,
                _ => {}
            }
            b == b',' && depth == 0
        })
        .unwrap_or(args.len());
    let mut head = args[..first]
        .trim()
        .split('<')
        .next()?
        .trim_end_matches(['*', '&', '.', ' ', '\t']);
    while let Some((word, tail)) = head.split_once(' ') {
        if !matches!(
            word,
            "const" | "volatile" | "typename" | "struct" | "class" | "unsigned" | "signed"
        ) {
            break;
        }
        head = tail.trim();
    }
    let head = head.rsplit("::").next()?.trim();
    (head.len() >= 3
        && head != name
        && !head.as_bytes()[0].is_ascii_digit()
        && head.bytes().all(identifier))
    .then_some(head)
}
