use super::Source;

// Indentation alone is not evidence of fixed form. Use sequence numbers
// as a hint and honor explicit source-format directives as the file changes.
fn code<'a>(line: &'a str, fixed: &mut bool) -> &'a str {
    let sequence_area = line
        .get(..6)
        .is_some_and(|s| s.bytes().all(|b| b == b' ' || b.is_ascii_digit()));
    let text = if sequence_area {
        match line.as_bytes().get(6) {
            Some(b'*' | b'/') => return "",
            Some(b' ' | b'-') if *fixed => line.get(7..72).unwrap_or(&line[7..]),
            _ => line,
        }
    } else {
        line
    };
    if let Some(c) =
        re!(r"(?i)^\s*>>\s*source\s+(?:format\s+)?(?:is\s+)?(free|fixed)\b").captures(text)
    {
        *fixed = c[1].eq_ignore_ascii_case("fixed");
        return "";
    }
    text
}

fn label(word: &str) -> bool {
    !matches!(
        word,
        "exit"
            | "goback"
            | "continue"
            | "stop"
            | "return"
            | "end"
            | "declaratives"
            | "else"
            | "then"
            | "run"
            | "perform"
            | "until"
            | "varying"
            | "with"
            | "forever"
            | "times"
            | "test"
            | "display"
            | "call"
            | "copy"
    ) && !word.starts_with("end-")
        && !word.contains('.')
        && word.bytes().any(|c| c.is_ascii_alphanumeric())
}

pub(super) fn scan(path: &str, lines: &[&str], src: &mut Source) {
    let mut fixed = lines.iter().any(|line| {
        // A blank sequence area with a separated identification
        // field in columns 73–80 is another fixed-format convention.
        // Require code before the padding, so late free-form statements
        // do not become identification text merely by indentation.
        if line.starts_with("       ")
            && line
                .get(7..72)
                .is_some_and(|code| !code.trim().is_empty() && code.ends_with("  "))
            && line
                .get(72..)
                .is_some_and(|tag| !tag.trim().is_empty() && tag.len() <= 8)
        {
            return true;
        }
        // Allow space-padded sequence numbers. A short data level such
        // as "    01" on a free-form line is not a sequence number.
        matches!(line.as_bytes().get(6), Some(b' ' | b'*' | b'/'))
            && line.get(..6).is_some_and(|s| {
                let digits = s.trim_matches(' ');
                digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit())
            })
    });
    let mut procedure = false;
    let mut first = None;
    if path.to_ascii_lowercase().ends_with(".cpy") {
        let name = path.rsplit('/').next().unwrap();
        if !lines.is_empty() {
            src.open("copybook", &name[..name.len() - 4], name, 1);
        }
    }
    // A period ends the sentence, not a line break. Keep each token's line
    // so multiline calls have evidence at the verb, not at its operand.
    let mut tokens = lines
        .iter()
        .enumerate()
        .flat_map(|(i, line)| {
            re!(r#"\*>.*|'(?:''|[^'])*'|"(?:""|[^"])*"|[0-9]*\.[0-9]+|[A-Za-z0-9_-]+|\."#)
                .find_iter(code(line, &mut fixed))
                .map(|m| m.as_str())
                .take_while(|s| !s.starts_with("*>"))
                .map(move |text| (text, i + 1))
        })
        .peekable();
    let mut sentence = Vec::new();
    while let Some((head, start)) = tokens.next() {
        if head == "." {
            continue;
        }
        first.get_or_insert(start);
        sentence.clear();
        sentence.push((head, start));
        if head.eq_ignore_ascii_case("program-id") {
            tokens.next_if(|t| t.0 == ".");
        }
        for token in tokens.by_ref() {
            sentence.push(token);
            if token.0 == "." {
                break;
            }
        }
        let word = |i: usize| sentence.get(i).map_or("", |t| t.0);
        let end = sentence.last().unwrap().1;
        let signature = || lines[start - 1..end].join(" ");
        if head.eq_ignore_ascii_case("program-id") {
            if word(1).is_empty() || word(1) == "." {
                src.error.get_or_insert(start);
                continue;
            }
            src.close_to(0, start - 1);
            src.open(
                "program",
                word(1).trim_matches(['\'', '"']),
                &signature(),
                start,
            );
            procedure = false;
            continue;
        }
        if head.eq_ignore_ascii_case("end") && word(1).eq_ignore_ascii_case("program") {
            src.close_to(1, start - 1);
            src.close_to(0, end);
            procedure = false;
            continue;
        }
        if head.eq_ignore_ascii_case("procedure") && word(1).eq_ignore_ascii_case("division") {
            procedure = !src.stack.is_empty();
            continue;
        }
        if procedure && label(&head.to_ascii_lowercase()) && !head.starts_with(['\'', '"']) {
            if word(1).eq_ignore_ascii_case("section") && word(2) == "." {
                src.close_to(1, start - 1);
                src.open("section", head, &signature(), start);
            } else if word(1) == "." {
                if src
                    .stack
                    .last()
                    .is_some_and(|&j| src.entities[j].kind == "paragraph")
                {
                    src.close_to(src.stack.len() - 1, start - 1);
                }
                src.open("paragraph", head, &signature(), start);
            }
        }
        for (j, pair) in sentence.windows(2).enumerate() {
            let (verb, line) = pair[0];
            let name = pair[1].0.trim_matches(['\'', '"']);
            match verb.to_ascii_lowercase().as_str() {
                "copy" if !name.is_empty() && name != "." => {
                    src.refs.copies.push((line, name.into()))
                }
                "call" if procedure && pair[1].0.starts_with(['\'', '"']) => {
                    src.call("program", name, line)
                }
                "perform"
                    if procedure
                        && label(&name.to_ascii_lowercase())
                        && !word(j + 2).eq_ignore_ascii_case("times") =>
                {
                    let qualifier = word(j + 2);
                    if qualifier.eq_ignore_ascii_case("in") || qualifier.eq_ignore_ascii_case("of")
                    {
                        let section = word(j + 3);
                        if !section.is_empty()
                            && section != "."
                            && !word(j + 4).eq_ignore_ascii_case("times")
                        {
                            src.call("perform", &format!("{section}.{name}"), line);
                        }
                    } else {
                        src.call("perform", name, line);
                    }
                }
                _ => {}
            }
        }
    }
    if src.entities.is_empty() {
        src.error = first;
    }
}
