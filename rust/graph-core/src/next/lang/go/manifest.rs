use super::*;

#[derive(Debug, PartialEq)]
enum GoToken<'a> {
    Word(std::borrow::Cow<'a, str>),
    Open,
    Close,
    Comment(&'a str),
    Newline,
}

/// The lexical structure of go.mod (golang.org/x/mod/modfile): words,
/// interpreted and raw strings, parentheses, `//` comments and newlines.
fn go_tokens(text: &str) -> Option<Vec<(usize, GoToken<'_>)>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'\n' => {
                out.push((i, GoToken::Newline));
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let end = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
                out.push((i, GoToken::Comment(text[i + 2..end].trim())));
                i = end;
            }
            b'(' => {
                out.push((i, GoToken::Open));
                i += 1;
            }
            b')' => {
                out.push((i, GoToken::Close));
                i += 1;
            }
            b'"' => {
                let mut value = String::new();
                let mut j = i + 1;
                loop {
                    match *bytes.get(j)? {
                        b'"' => break,
                        b'\n' => return None,
                        b'\\' => {
                            let next = text[j + 1..].chars().next()?;
                            match next {
                                '"' | '\\' => value.push(next),
                                'n' => value.push('\n'),
                                't' => value.push('\t'),
                                // Module paths and versions need no others.
                                _ => return None,
                            }
                            j += 1 + next.len_utf8();
                        }
                        _ => {
                            let ch = text[j..].chars().next()?;
                            value.push(ch);
                            j += ch.len_utf8();
                        }
                    }
                }
                out.push((i, GoToken::Word(value.into())));
                i = j + 1;
            }
            b'`' => {
                let end = text[i + 1..].find('`')? + i + 1;
                out.push((i, GoToken::Word(text[i + 1..end].into())));
                i = end + 1;
            }
            _ => {
                let mut j = i;
                while j < bytes.len()
                    && !matches!(
                        bytes[j],
                        b' ' | b'\t' | b'\r' | b'\n' | b'(' | b')' | b'"' | b'`'
                    )
                    && !(bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'/'))
                {
                    j += 1;
                }
                out.push((i, GoToken::Word(text[i..j].into())));
                i = j;
            }
        }
    }
    Some(out)
}

pub(super) fn go(text: &str, lines: &Lines) -> Option<Manifest> {
    let tokens = go_tokens(text)?;
    let mut out = Manifest::default();
    // The verb of the open `verb (` block, if any.
    let mut block: Option<String> = None;
    // `replace old [version] => new [version]`, as words.
    let mut replaces: Vec<Vec<&str>> = Vec::new();
    for row in tokens.split(|t| t.1 == GoToken::Newline) {
        let words: Vec<&str> = row
            .iter()
            .filter_map(|t| match &t.1 {
                GoToken::Word(w) => Some(w.as_ref()),
                _ => None,
            })
            .collect();
        let structure: Vec<&GoToken<'_>> = row
            .iter()
            .map(|t| &t.1)
            .filter(|t| !matches!(t, GoToken::Comment(_)))
            .collect();
        let Some(&first) = structure.first() else {
            continue;
        };
        let spec = match &block {
            Some(_) if *first == GoToken::Close => {
                block = None;
                continue;
            }
            Some(verb) if verb == "require" => &words[..],
            Some(verb) if verb == "replace" => {
                replaces.push(words.clone());
                continue;
            }
            Some(_) => continue,
            // `require ( path version )` on one line is a one-line block.
            None if matches!(structure.get(1), Some(GoToken::Open))
                && structure.len() > 2
                && structure.last() == Some(&&GoToken::Close) =>
            {
                match words.first() {
                    Some(&"require") => &words[1..],
                    Some(&"replace") => {
                        replaces.push(words[1..].to_vec());
                        continue;
                    }
                    _ => continue,
                }
            }
            None if matches!(structure.get(1), Some(GoToken::Open)) => {
                block = words.first().map(|w| w.to_string());
                continue;
            }
            None if words.first() == Some(&"require") => &words[1..],
            None if words.first() == Some(&"replace") => {
                replaces.push(words[1..].to_vec());
                continue;
            }
            None => continue,
        };
        let [path, version] = spec else {
            continue;
        };
        let indirect = row.iter().any(|t| {
            matches!(&t.1, GoToken::Comment(c) if *c == "indirect" || c.starts_with("indirect;"))
        });
        let line = lines.line(row.iter().find(|t| matches!(t.1, GoToken::Word(_)))?.0);
        out.dependencies.push(Dependency {
            section: "require".into(),
            name: (*path).into(),
            constraint: (*version).into(),
            note: if indirect {
                "indirect".into()
            } else {
                String::new()
            },
            start_line: line,
            end_line: line,
            ..Default::default()
        });
    }
    // A replacement by a local directory (`./` or `../`) serves the module
    // from this repository.
    for words in replaces {
        let Some(arrow) = words.iter().position(|w| *w == "=>") else {
            continue;
        };
        let (Some(old), Some(new)) = (words.first(), words.get(arrow + 1)) else {
            continue;
        };
        if !(new.starts_with("./") || new.starts_with("../")) {
            continue;
        }
        // `old v1.0.0 => ...` replaces that version only.
        let version = (arrow == 2).then(|| words[1]);
        for d in out
            .dependencies
            .iter_mut()
            .filter(|d| d.name == *old && version.is_none_or(|v| d.constraint == v))
        {
            d.local_path = (*new).to_owned();
        }
    }
    block.is_none().then_some(out)
}
