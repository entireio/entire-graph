use super::Source;

// Remove sequence numbers and indicator columns only on fixed-form lines.
// Quoted operands stay intact, even if they contain periods or comment text.
fn code(line: &str) -> &str {
    if line
        .get(..6)
        .is_some_and(|s| s.bytes().all(|b| b == b' ' || b.is_ascii_digit()))
    {
        match line.as_bytes().get(6) {
            Some(b'*' | b'/') => return "",
            Some(b' ' | b'-') => return line.get(7..72).unwrap_or(&line[7..]),
            _ => {}
        }
    }
    line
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
        && word.bytes().any(|c| c.is_ascii_alphabetic())
}

pub(super) fn scan(path: &str, lines: &[&str], src: &mut Source) {
    let mut procedure = false;
    let mut pending = None;
    let mut first = None;
    if path.to_ascii_lowercase().ends_with(".cpy") {
        let name = path.rsplit('/').next().unwrap();
        if !lines.is_empty() {
            src.open("copybook", &name[..name.len() - 4], name, 1);
        }
    }
    for (i, line) in lines.iter().enumerate() {
        let n = i + 1;
        let text = code(line).trim();
        let tokens: Vec<_> = re!(r#"\*>.*|'(?:''|[^'])*'|"(?:""|[^"])*"|[A-Za-z0-9_-]+|\."#)
            .find_iter(text)
            .map(|m| m.as_str())
            .take_while(|s| !s.starts_with("*>"))
            .collect();
        if tokens.is_empty() {
            continue;
        }
        first.get_or_insert(n);
        let words: Vec<_> = tokens.iter().map(|w| w.to_ascii_lowercase()).collect();
        let word = |i: usize| words.get(i).map_or("", String::as_str);
        if word(0) == "program-id" {
            pending = Some(n);
        }
        if let Some(start) = pending {
            let j = if word(0) == "program-id" {
                1 + usize::from(word(1) == ".")
            } else {
                0
            };
            if let Some(name) = tokens.get(j).filter(|s| **s != ".") {
                src.close_to(0, start - 1);
                src.open(
                    "program",
                    name.trim_matches(['\'', '"']),
                    &lines[start - 1..n].join(" "),
                    start,
                );
                procedure = false;
                pending = None;
            }
            continue;
        }
        if word(0) == "end" && word(1) == "program" {
            src.close_to(1, i);
            src.close_to(0, n);
            procedure = false;
            continue;
        }
        if word(0) == "procedure" && word(1) == "division" {
            procedure = !src.stack.is_empty();
            continue;
        }
        if procedure && label(word(0)) {
            if word(1) == "section" && word(2) == "." {
                src.close_to(1, i);
                src.open("section", tokens[0], text, n);
            } else if word(1) == "." {
                if src
                    .stack
                    .last()
                    .is_some_and(|&j| src.entities[j].kind == "paragraph")
                {
                    src.close_to(src.stack.len() - 1, i);
                }
                src.open("paragraph", tokens[0], text, n);
            }
        }
        for (j, pair) in tokens.windows(2).enumerate() {
            let name = pair[1].trim_matches(['\'', '"']);
            match word(j) {
                "copy" if !name.is_empty() && name != "." => src.refs.copies.push((n, name.into())),
                "call" if procedure && pair[1].starts_with(['\'', '"']) => {
                    src.call("program", name, n)
                }
                "perform" if procedure && label(word(j + 1)) && word(j + 2) != "times" => {
                    src.call("perform", name, n)
                }
                _ => {}
            }
        }
    }
    src.error = pending.or_else(|| first.filter(|_| src.entities.is_empty()));
}
