//! A bare Ruby predicate or bang name denotes a method call even when
//! parentheses are omitted. Receiver calls are handled separately.
use super::*;

pub(super) fn mask(block: &str) -> String {
    let code = resolver::masked(block);
    let code = re!(
        r"(?s)\#[^\n\r]*|%[wWiI](?:\[[^\]]*(?:\]|$)|\([^)]*(?:\)|$)|\{[^}]*(?:\}|$)|<[^>]*(?:>|$))"
    )
    .replace_all(&code, |c: &regex::Captures| {
        c[0].bytes()
            .map(|b| {
                if matches!(b, b'\r' | b'\n') {
                    b as char
                } else {
                    ' '
                }
            })
            .collect::<String>()
    });
    let mut result = String::with_capacity(code.len());
    let mut end = None;
    for line in code.split_inclusive('\n') {
        if let Some(delimiter) = end {
            if line.trim() == delimiter {
                end = None
            }
            result.extend(line.bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }));
        } else {
            end = re!(r#"<<[-~]?["']?([A-Z_][A-Za-z0-9_]*)["']?"#)
                .captures(line)
                .and_then(|c| c.get(1).map(|name| name.as_str()));
            result.push_str(line);
        }
    }
    result
}

pub(super) fn suffixes<'a>(block: &'a str, names: &mut std::collections::BTreeMap<&'a str, bool>) {
    for site in re!(r"\b[a-z_][A-Za-z0-9_]*[!?]").find_iter(block) {
        let name = site.as_str();
        let before = &block[..site.start()];
        if name == "defined?"
            || name.ends_with('!') && block[site.end()..].starts_with('=')
            || before.ends_with(['@', '$'])
            || before.trim_end().ends_with(['.', ':'])
            || before
                .trim_end_matches([' ', '\t'])
                .rsplit(|c: char| !(c.is_lowercase() || crate::unicode::caseless(c)) && c != '_')
                .next()
                == Some("def")
        {
            continue;
        }
        names.insert(name, false);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_unqualified_predicates_and_bangs() {
        let text=super::mask("def ignored?\n  visible?\n  commit!\n  # ignored!\n  @data?\n  value!=0\n  a.run!\n  :label?\n  %i[hidden!]\n  <<~HERE\n  also_hidden?\n  HERE\nend");
        let mut names = Default::default();
        super::suffixes(&text, &mut names);
        assert_eq!(
            names.into_keys().collect::<Vec<_>>(),
            ["commit!", "visible?"]
        );
    }
}
