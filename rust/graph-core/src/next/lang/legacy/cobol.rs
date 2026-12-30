use super::Source;
use std::borrow::Cow;

struct LogicalLine<'a> {
    start: usize,
    end: usize,
    text: Cow<'a, str>,
}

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

// An open literal is evidence of continuation even when its verb
// was on an earlier physical line. Ignore quotes in inline comments.
fn trailing_quote(text: &str, mut quote: Option<char>) -> Option<char> {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() {
            if c == '*' && chars.peek() == Some(&'>') {
                break;
            }
            if matches!(c, '\'' | '"') {
                quote = Some(c);
            }
        }
    }
    quote
}

// Fixed-form '-' joins a word or literal across physical lines. A
// continued literal repeats its delimiter at the start of the next line.
// Keep the line of the original statement for evidence.
fn logical_lines<'a>(lines: &[&'a str], mut fixed: bool) -> Vec<LogicalLine<'a>> {
    let mut result = Vec::<LogicalLine>::new();
    let mut quote = None;
    for (i, line) in lines.iter().enumerate() {
        let continuation = fixed
            && line.as_bytes().get(6) == Some(&b'-')
            && line[..6].bytes().all(|b| b == b' ' || b.is_ascii_digit());
        let mut text = code(line, &mut fixed).trim_end();
        if text.is_empty() {
            continue;
        }
        if let Some(current) = result.last_mut().filter(|_| continuation) {
            text = text.trim_start();
            if let Some(delimiter) = quote {
                text = text.strip_prefix(delimiter).unwrap_or(text);
            }
            current.text.to_mut().push_str(text);
            current.end = i + 1;
        } else {
            result.push(LogicalLine {
                start: i + 1,
                end: i + 1,
                text: Cow::Borrowed(text),
            });
            quote = None;
        }
        if fixed {
            quote = trailing_quote(text, quote);
        }
    }
    result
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
    let mut previous = "";
    let fixed = lines.iter().any(|line| {
        // Free-form subtraction may also place '-' in column seven.
        // For blank sequence areas, look for a split identifier or
        // unterminated literal on the preceding source line.
        if line.starts_with("      -") && previous.starts_with("       ") {
            let prior = previous.trim_end();
            if prior.ends_with('-')
                || trailing_quote(prior, None).is_some()
                || re!(r"(?i)\b(?:program-id\.?|end\s+program|call|copy|perform|thru|through)\s+[\w-]+$")
                    .is_match(prior)
            {
                return true;
            }
        }
        if !line.trim().is_empty() && !line.starts_with("      *") && !line.starts_with("      /") {
            previous = line;
        }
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
        matches!(line.as_bytes().get(6), Some(b' ' | b'*' | b'/' | b'-'))
            && line.get(..6).is_some_and(|s| {
                let digits = s.trim_matches(' ');
                digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit())
            })
    });
    let mut procedure = false;
    let mut declaratives = false;
    let mut handlers = std::collections::HashMap::<String, Option<usize>>::new();
    let mut first = None;
    if path.to_ascii_lowercase().ends_with(".cpy") {
        let name = path.rsplit('/').next().unwrap_or_default();
        if !lines.is_empty() {
            src.open("copybook", &name[..name.len() - 4], name, 1);
        }
    }
    // A period ends the sentence, not a line break. Keep each token's line
    // so multiline calls have evidence at the verb, not at its operand.
    let logical = logical_lines(lines, fixed);
    let mut tokens = logical
        .iter()
        .enumerate()
        .flat_map(|(i, line)| {
            re!(r#"\*>.*|'(?:''|[^'])*'|"(?:""|[^"])*"|[0-9]*\.[0-9]+|[A-Za-z0-9_-]+|\."#)
                .find_iter(&line.text)
                .map(|m| m.as_str())
                .take_while(|s| !s.starts_with("*>"))
                .map(move |text| (text, i))
        })
        .peekable();
    let mut sentence = Vec::new();
    while let Some((head, first_line)) = tokens.next() {
        let start = logical[first_line].start;
        if head == "." {
            continue;
        }
        first.get_or_insert(start);
        sentence.clear();
        sentence.push((head, first_line));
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
        let last_line = sentence.last().map_or(first_line, |entry| entry.1);
        let end = logical[last_line].end;
        let signature = || {
            let parts = &logical[first_line..=last_line];
            parts
                .iter()
                .map(|line| line.text.as_ref())
                .collect::<Vec<_>>()
                .join(" ")
        };
        if head.eq_ignore_ascii_case("program-id") {
            // A missing program name must not consume the next paragraph
            // or division heading as a declaration.
            if matches!(
                word(1).to_ascii_lowercase().as_str(),
                "" | "."
                    | "author"
                    | "installation"
                    | "date-written"
                    | "date-compiled"
                    | "security"
                    | "remarks"
                    | "program-id"
                    | "division"
            ) || word(2).eq_ignore_ascii_case("division")
                || word(2).eq_ignore_ascii_case("section")
            {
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
            declaratives = false;
            handlers.clear();
            continue;
        }
        if head.eq_ignore_ascii_case("end") && word(1).eq_ignore_ascii_case("program") {
            src.close_to(1, start - 1);
            src.close_to(0, end);
            procedure = false;
            declaratives = false;
            handlers.clear();
            continue;
        }
        if head.eq_ignore_ascii_case("procedure") && word(1).eq_ignore_ascii_case("division") {
            procedure = !src.stack.is_empty();
            continue;
        }
        if procedure
            && head.eq_ignore_ascii_case("declaratives")
            && crate::next::use_family("COBOL")
        {
            declaratives = true;
            continue;
        }
        if declaratives
            && head.eq_ignore_ascii_case("end")
            && word(1).eq_ignore_ascii_case("declaratives")
        {
            declaratives = false;
            src.close_to(1, end);
            continue;
        }
        // GnuCOBOL lowers an I/O exception to a PERFORM of the matching
        // declarative section. Record file-specific handlers only. A mode
        // selector (INPUT, OUTPUT, ...) is not a file name.
        if declaratives && head.eq_ignore_ascii_case("use") && word(1).eq_ignore_ascii_case("after")
        {
            let at = 2 + usize::from(word(2).eq_ignore_ascii_case("standard"));
            if matches!(
                word(at).to_ascii_lowercase().as_str(),
                "error" | "exception"
            ) && word(at + 1).eq_ignore_ascii_case("procedure")
                && word(at + 2).eq_ignore_ascii_case("on")
            {
                if let Some(&section) = src
                    .stack
                    .last()
                    .filter(|&&i| src.entities[i].kind == "section")
                {
                    for &(file, _) in &sentence[at + 3..] {
                        let key = file.to_ascii_lowercase();
                        if !matches!(key.as_str(), "." | "input" | "output" | "i-o" | "extend") {
                            handlers
                                .entry(key)
                                .and_modify(|slot| *slot = None)
                                .or_insert(Some(section));
                        }
                    }
                }
            }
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
            let (verb, index) = pair[0];
            let line = logical[index].start;
            let name = pair[1].0.trim_matches(['\'', '"']);
            match verb.to_ascii_lowercase().as_str() {
                "copy" if !name.is_empty() && name != "." => {
                    src.refs.copies.push((line, name.into()))
                }
                "call" if procedure && pair[1].0.starts_with(['\'', '"']) => {
                    src.call("program", name, line)
                }
                "open"
                    if procedure
                        && !declaratives
                        && matches!(
                            name.to_ascii_lowercase().as_str(),
                            "input" | "output" | "i-o" | "extend"
                        ) =>
                {
                    if let Some(&Some(section)) = handlers.get(&word(j + 2).to_ascii_lowercase()) {
                        let target = src.entities[section]
                            .name
                            .rsplit('.')
                            .next()
                            .unwrap_or_default()
                            .to_owned();
                        src.call("io_handler", &target, line);
                    }
                }
                "perform" if procedure => {
                    // Both explicitly named endpoints of a performed
                    // range belong to the same physical PERFORM verb.
                    let mut target = |at: usize| {
                        let name = word(at);
                        if !label(&name.to_ascii_lowercase())
                            || word(at + 1).eq_ignore_ascii_case("times")
                        {
                            return None;
                        }
                        let qualifier = word(at + 1);
                        if qualifier.eq_ignore_ascii_case("in")
                            || qualifier.eq_ignore_ascii_case("of")
                        {
                            let section = word(at + 2);
                            if section.is_empty()
                                || section == "."
                                || word(at + 3).eq_ignore_ascii_case("times")
                            {
                                return None;
                            }
                            src.call("perform", &format!("{section}.{name}"), line);
                            Some(at + 3)
                        } else {
                            src.call("perform", name, line);
                            Some(at + 1)
                        }
                    };
                    if let Some(next) = target(j + 1) {
                        if word(next).eq_ignore_ascii_case("thru")
                            || word(next).eq_ignore_ascii_case("through")
                        {
                            target(next + 1);
                        }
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

#[test]
fn file_error_handlers_apply_only_to_the_named_file_and_program() {
    let mut src = Source::default();
    scan(
        "io.cob",
        &[
            "PROGRAM-ID. TEST-IO.",
            "PROCEDURE DIVISION.",
            "DECLARATIVES.",
            "IO-ERROR SECTION.",
            "USE AFTER STANDARD ERROR PROCEDURE ON TRANSFERS.",
            "END DECLARATIVES.",
            "MAIN SECTION.",
            "OPEN INPUT TRANSFERS.",
            "OPEN OUTPUT UNRELATED.",
            "END PROGRAM TEST-IO.",
            "PROGRAM-ID. OTHER.",
            "PROCEDURE DIVISION.",
            "OPEN INPUT TRANSFERS.",
        ],
        &mut src,
    );
    assert_eq!(src.refs.calls.len(), 1);
    let call = &src.refs.calls[0];
    assert_eq!(call.name, "io-error");
    assert_eq!(call.line, 8);
    assert_eq!(call.kind, "io_handler");
}
