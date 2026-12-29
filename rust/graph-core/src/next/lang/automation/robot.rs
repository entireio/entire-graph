use super::*;

pub(super) fn scan(src: &str, out: &mut Scan) {
    let mut section = "";
    let mut current: Option<usize> = None;
    for (i, raw) in src.lines().enumerate() {
        let line = i + 1;
        let raw = raw.trim_end();
        let cells: Vec<_> = if let Some(pipe) = raw.strip_prefix('|') {
            pipe.trim_end_matches('|')
                .split('|')
                .map(str::trim)
                .collect()
        } else {
            re!(r"(?: {2,}| *\t[ \t]*)")
                .split(raw)
                .map(str::trim)
                .collect()
        };
        let Some(first_cell) = cells.iter().position(|s| !s.is_empty()) else {
            continue;
        };
        let first = cells[first_cell];
        if first.starts_with('#') || first == "..." {
            continue;
        }
        if first.starts_with("***") {
            section = match first.trim_matches('*').trim().to_ascii_lowercase().as_str() {
                "settings" | "setting" => "settings",
                "test cases" | "test case" | "tasks" | "task" => "test",
                "keywords" | "keyword" => "keyword",
                _ => "",
            };
            current = None;
            continue;
        }
        if section == "settings" {
            if first.eq_ignore_ascii_case("Resource") || first.eq_ignore_ascii_case("Library") {
                if let Some(target) = cells.get(first_cell + 1).filter(|s| !s.is_empty()) {
                    let expanded = target.replace("${/}", "/");
                    let path = expanded.trim_start_matches("${CURDIR}/").to_owned();
                    if first.eq_ignore_ascii_case("Resource") {
                        out.resources.push(out.imports.len());
                    }
                    out.imports.push((path, line));
                } else {
                    out.error = Some(format!("missing {first} at line {line}"))
                }
            }
            continue;
        }
        if section.is_empty() {
            continue;
        }
        if !cells[0].is_empty() {
            current = Some(out.define(section, first, first, line))
        }
        let Some(caller) = current else { continue };
        out.defs[caller].end = line;
        let mut words = cells
            .iter()
            .skip(1)
            .copied()
            .filter(|w| !w.is_empty())
            .take_while(|w| !w.starts_with('#'));
        let Some(mut name) = words.find(|w| {
            !(w.starts_with(['$', '@', '&']) && w.trim_end_matches('=').trim_end().ends_with('}'))
        }) else {
            continue;
        };
        if name.eq_ignore_ascii_case("[Setup]") || name.eq_ignore_ascii_case("[Teardown]") {
            let Some(kw) = words.next() else { continue };
            name = kw;
        }
        if name == "IF" {
            // An inline IF places the condition and keyword in separate
            // cells. Block IF rows end after the condition. Only the branch
            // headers introduce more keyword positions on this line.
            let mut target = words.nth(1);
            while let Some(keyword) = target {
                invocation(out, caller, line, keyword, &mut words);
                target = match words.find(|word| matches!(*word, "ELSE" | "ELSE IF")) {
                    Some("ELSE IF") => words.nth(1),
                    Some("ELSE") => words.next(),
                    _ => None,
                };
            }
        } else if !name.starts_with(['[', '#']) && name != "..." {
            invocation(out, caller, line, name, &mut words);
        }
    }
}

fn invocation<'a>(
    out: &mut Scan,
    caller: usize,
    line: usize,
    name: &str,
    words: &mut impl Iterator<Item = &'a str>,
) {
    out.call(caller, name, line);
    // An unqualified Run Keyword can itself be a user keyword. Only
    // unwrap the explicit built-in form, with a literal first argument.
    if name.split_once('.').is_some_and(|(owner, method)| {
        owner.eq_ignore_ascii_case("BuiltIn") && resource_calls::keyword(method) == "runkeyword"
    }) {
        if let Some(target) = words
            .next()
            .filter(|s| !s.contains(['$', '@', '&', '%', '\\']))
        {
            out.call(caller, target, line);
        }
    }
}

// Only Resource settings re-export keywords. Traverse the direct graph instead
// of copying imports into each caller or recursing through cycles.
pub(super) fn visible<'a>(
    source: &'a str,
    links: &HashMap<&'a str, Vec<&'a str>>,
) -> HashSet<&'a str> {
    let mut visible = HashSet::new();
    let mut pending = vec![source];
    while let Some(path) = pending.pop() {
        if let Some(targets) = links.get(path) {
            for &target in targets {
                if target != source && visible.insert(target) {
                    pending.push(target);
                }
            }
        }
    }
    visible
}

// Robot matches the complete spelling of an embedded keyword. Unlike
// ordinary keyword lookup, spaces and underscores are significant. Compile
// the literal segments once per suite. Never run arbitrary Python regexes
// in the resolver. Unsupported patterns can still make a match ambiguous.
pub(super) struct Embedded<'a> {
    symbol: &'a Symbol,
    matcher: Option<KeywordPattern>,
    prefix: String,
}

enum KeywordPattern {
    Unicode(regex::Regex),
    Ascii(regex::Regex),
}

impl<'a> Embedded<'a> {
    pub(super) fn new(symbol: &'a Symbol) -> Option<Self> {
        if symbol.kind != "keyword" {
            return None;
        }
        let (prefix, _) = symbol.name.split_once("${")?;
        Some(Self {
            symbol,
            matcher: Self::pattern(&symbol.name),
            prefix: prefix.to_lowercase(),
        })
    }

    // VariableMatches balances braces before interpreting a custom pattern.
    // A counted repeat is inside the argument. An escaped brace is literal.
    fn argument(input: &str) -> Option<(&str, &str)> {
        let mut depth = 0;
        let mut chars = input.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => {
                    chars.next()?;
                }
                '{' => depth += 1,
                '}' if depth == 0 => return Some((&input[..i], &input[i + 1..])),
                '}' => depth -= 1,
                _ => {}
            }
        }
        None
    }

    fn pattern(name: &str) -> Option<KeywordPattern> {
        let mut rest = name;
        let mut expression = String::from(r"(?is)\A");
        while let Some((literal, after)) = rest.split_once("${") {
            if literal.ends_with('\\') {
                return None;
            }
            let (param, tail) = Self::argument(after)?;
            let (arg, spec) = param.split_once(':').unwrap_or((param, ""));
            if arg.trim().is_empty() || arg.contains(['{', '\\']) {
                return None;
            }
            expression.push_str(&regex::escape(literal));
            // Type annotations affect conversion after selection. Support
            // only portable regex atoms, simple classes and quantifiers.
            let pattern = if spec.starts_with(' ') {
                spec.split_once(':').map_or("", |(_, pattern)| pattern)
            } else {
                spec
            };
            if pattern.is_empty() {
                expression.push_str(".*?");
            } else if matches!(pattern, r"\{" | r"\}") {
                expression.push_str(pattern);
            } else if pattern == "{}" {
                expression.push_str(r"\{\}");
            } else if re!(r#"^(?:(?:\\[dsw]|[.]|\[\^?[a-zA-Z0-9" '+.-]+\]|[a-zA-Z0-9 -])(?:[?+*]|\{[0-9]{1,2}(?:,[0-9]{1,2})?\})?)+$"#)
                .is_match(pattern)
            {
                expression.push_str(pattern);
            } else if pattern.split('|').all(|item| {
                !item.is_empty() && item.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ')
            }) {
                expression.push_str("(?:");
                expression.push_str(pattern);
                expression.push(')');
            } else {
                return None;
            }
            rest = tail;
        }
        expression.push_str(&regex::escape(rest));
        expression.push_str(r"\z");
        let mut builder = regex::RegexBuilder::new(&expression);
        builder.size_limit(65536);
        match builder.build() {
            Ok(pattern) => Some(KeywordPattern::Unicode(pattern)),
            // Counted Unicode classes can exceed the compiled size budget.
            // For ASCII declarations and calls the narrower classes are
            // equivalent. A non-ASCII use must still block ambiguous matches.
            Err(regex::Error::CompiledTooBig(_)) if expression.is_ascii() => builder
                .unicode(false)
                .build()
                .ok()
                .map(KeywordPattern::Ascii),
            _ => None,
        }
    }

    pub(super) fn resolve(entries: &[Self], name: &str) -> Option<&'a Symbol> {
        if entries.is_empty() || name.starts_with("BuiltIn.") {
            return None;
        }
        let lower = name.to_lowercase();
        let mut found = None;
        for entry in entries {
            let pattern = match &entry.matcher {
                Some(KeywordPattern::Unicode(pattern)) => pattern,
                Some(KeywordPattern::Ascii(pattern)) if name.is_ascii() => pattern,
                _ if lower.starts_with(&entry.prefix) => return None,
                _ => continue,
            };
            if pattern.is_match(name) && found.replace(entry.symbol).is_some() {
                return None;
            }
        }
        found
    }
}

#[test]
fn embedded_keywords_keep_literal_boundaries_and_ambiguity() {
    let keywords = [
        "User ${user} selects ${item}",
        "Buy ${n: int} books",
        r"At ${i:\d+}",
        r"Date ${day1:\w{6,9}} and tomorrow is ${day2:\w{6,9}}",
        r"Date ${date:\d{4}-\d{2}-\d{2}}",
        r"Open ${brace:\{} and close ${brace:\}}",
        "Text ${first:abc} with ${second:...}",
        "Pay ${amount}",
        "Pay ${n:(a|b)}",
        "${word:Given|When|Then} enter ${value}",
    ]
    .map(|name| Symbol {
        kind: "keyword".into(),
        name: name.into(),
        ..Default::default()
    });
    let entries: Vec<_> = keywords.iter().filter_map(Embedded::new).collect();
    let target = |s| Embedded::resolve(&entries, s).map(|kw| kw.name.as_str());
    assert_eq!(
        target("USER Ada selects Book"),
        Some("User ${user} selects ${item}")
    );
    assert_eq!(target("Buy 2 books"), Some("Buy ${n: int} books"));
    assert_eq!(target("At 123"), Some(r"At ${i:\d+}"));
    assert!(target("Given enter 42").is_some());
    assert!(target("Date 2011-06-21").is_some());
    assert!(target("Date Tuesday and tomorrow is Wednesday").is_some());
    assert!(target("Open { and close }").is_some());
    assert!(target("Text abc with xyz").is_some());
    assert!(Embedded::pattern(r"Bad ${n:\d{2}").is_none());
    for s in [
        "At x",
        "Date 2011-6-21",
        "Date Sat and tomorrow is Sunday",
        "Date Sábado and tomorrow is Domingo",
        "Text abc with abcd",
        "Buy_2_books",
        "Pay 5",
        "Please buy 2 books",
        "User 1 selects",
    ] {
        assert_eq!(target(s), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_robot_branches_and_explicit_keyword_dispatch() {
        let mut out = Scan::default();
        scan(
            "*** Keywords ***
Purchase
    IF    ${ok}    Charge    arg    ELSE IF    ${retry}    Retry    ELSE    Cancel
    IF    ${ok}
        BuiltIn.Run Keyword    Emit Receipt
    END
    BuiltIn.Run Keyword    ${dynamic}
    Run Keyword    Custom
    IF    True    Log    arg    # comment    ELSE    Skip",
            &mut out,
        );
        let seen: Vec<_> = out
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.line))
            .collect();
        assert_eq!(
            seen,
            [
                ("Charge", 3),
                ("Retry", 3),
                ("Cancel", 3),
                ("BuiltIn.Run Keyword", 5),
                ("Emit Receipt", 5),
                ("END", 6),
                ("BuiltIn.Run Keyword", 7),
                ("Run Keyword", 8),
                ("Log", 9),
            ]
        );
    }
}
