use super::*;

pub(in super::super) fn java(src: &[u8]) -> Vec<u8> {
    pattern!(MODULE, r"(?m)^\s*import\s+(module)\s+");
    pattern!(
        ANNOTATION,
        r"@[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*\s*\.\.\."
    );
    let mut out = src.to_vec();
    for cap in MODULE.captures_iter(src) {
        let Some(keyword) = cap.get(1) else {
            continue;
        };
        out[keyword.range()].fill(b' ')
    }
    for m in ANNOTATION.find_iter(src) {
        out[m.start()..m.end() - 3].fill(b' ')
    }
    out
}

pub(in super::super) fn kotlin(src: &[u8], script: bool) -> Vec<u8> {
    pattern!(PREFIX, r#"\bsuspend\s+\{|\$+\s*""#);
    pattern!(FUN, r"\bfun\s+interface\s+[A-Za-z_]");
    pattern!(GENERIC, r"\b([A-Za-z_]\w*)<[^<>\n(){}]+>(\(|\s*\{)");
    pattern!(ARR, r"=\s*\[\]");
    pattern!(OVERRIDE, r"\boverride\(\)");
    pattern!(COMMA, r",\s*\n\s*[\])]");
    pattern!(OPTIONS, r"(?ms)( withOptions \{[^}]*\})");
    pattern!(VIEW, r"(?m)findViewById\([^\n]*\)\.[^\n]*=[^\n]*");
    pattern!(GRADLE, r"(?m)^[^\n]*\.value = (?:listOf\([^)]*\)|[^\n]+)");
    pattern!(OPEN, r"(?s)\ballOpen\s*\{[^}]*\}");
    let mut out = src.to_vec();
    for m in PREFIX.find_iter(src) {
        out[m.start()..m.end() - 1].fill(b' ')
    }
    for m in FUN.find_iter(src) {
        out[m.start()..m.start() + 3].fill(b' ')
    }
    for c in GENERIC.captures_iter(src) {
        let Some(full) = c.get(0) else {
            continue;
        };
        pad(&mut out[full.range()], &[&c[1], &c[2]].concat())
    }
    replace(&mut out, &ARR, b"= 0");
    replace(&mut out, &OVERRIDE, b"masked__()");
    for m in COMMA.find_iter(src) {
        out[m.start()] = b' '
    }
    for m in OPTIONS.find_iter(src) {
        blank(&mut out[m.range()]);
    }
    replace(&mut out, &VIEW, b"findViewById(R.id.masked)");
    if script {
        for (regex, replacement) in [
            (&*GRADLE, &b"maskedGradleOptionValue()"[..]),
            (&*OPEN, b"run {}"),
        ] {
            for m in regex.find_iter(src) {
                let lines = &mut out[m.range()];
                blank(lines);
                if let Some(line) = lines.split_mut(|&c| c == b'\n').next() {
                    pad(line, replacement)
                }
            }
        }
    }
    out
}

// In statement position the pinned Kotlin grammar can read annotations
// before a declaration as annotated expressions, with no error node: the
// declaration disappears and its members become free functions. Two or more
// annotations before `class` or `interface` do, and so can one, depending on
// what follows. Find each annotated expression that starts inside a run of
// annotations and swallows the declaration the run leads into. Blank the
// run's annotations after the first; once only the first is left, blank it
// too. A declaration without annotations parses. Nothing reads annotation
// nodes from the Kotlin tree, and declarations that already parse are left
// alone. Returns whether the input changed, so the caller parses it again.
pub(in super::super) fn kotlin_lost(root: Node, masked: &mut [u8]) -> bool {
    if !masked.contains(&b'@') {
        return false;
    }
    let annotated = |n: Node| {
        n.ty() == b"prefix_expression"
            && n.all_children()
                .first()
                .is_some_and(|c| c.ty() == b"annotation")
    };
    let mut lost = std::collections::HashMap::new();
    let mut pending = vec![(root, 0)];
    while let Some((node, depth)) = pending.pop() {
        if depth >= super::super::LIMIT {
            continue;
        }
        let children = node.all_children();
        if annotated(node) {
            // An annotation can also wrap a declaration the grammar did
            // parse; that declaration is extracted and stays as it is.
            let mut operand = node;
            while annotated(operand) {
                let Some(&last) = operand.all_children().last() else {
                    break;
                };
                operand = last;
            }
            if operand.ty().ends_with(b"_declaration") {
                pending.push((operand, depth + 1));
                continue;
            }
            // Inner expressions are checked again after the next parse.
            lost.insert(node.start(), node.end());
            continue;
        }
        pending.extend(children.into_iter().map(|c| (c, depth + 1)));
    }
    if lost.is_empty() {
        return false;
    }
    let mut changed = false;
    for (run, keyword) in kotlin_runs(masked) {
        // The expression starts at one of the run's annotations and must
        // swallow the declaration itself, not just an annotation the
        // grammar split off before a declaration it parsed.
        if !run
            .iter()
            .any(|a| lost.get(&a.start).is_some_and(|&end| keyword < end))
        {
            continue;
        }
        let rest = &run[1..];
        let range = match (rest.first(), rest.last()) {
            (Some(first), Some(last)) => first.start..last.end,
            _ => run[0].clone(),
        };
        blank(&mut masked[range]);
        changed = true;
    }
    changed
}

// Runs of annotations that lead, past modifiers, into a declaration
// keyword, with the keyword's offset.
pub(in super::super) fn kotlin_runs(src: &[u8]) -> Vec<(Vec<std::ops::Range<usize>>, usize)> {
    const MODIFIERS: &[&[u8]] = &[
        b"public",
        b"private",
        b"protected",
        b"internal",
        b"abstract",
        b"final",
        b"open",
        b"sealed",
        b"data",
        b"enum",
        b"annotation",
        b"inner",
        b"value",
        b"inline",
        b"override",
        b"lateinit",
        b"const",
        b"suspend",
        b"tailrec",
        b"operator",
        b"infix",
        b"external",
        b"expect",
        b"actual",
        b"companion",
    ];
    const DECLARATIONS: &[&[u8]] = &[
        b"class",
        b"interface",
        b"object",
        b"fun",
        b"val",
        b"var",
        b"typealias",
    ];
    let ident = |c: u8| c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80;
    let code = crate::c::strip(src);
    let skip_space = |mut at: usize| {
        while code.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1
        }
        at
    };
    let name_end = |mut at: usize| {
        while code.get(at).copied().is_some_and(ident) {
            at += 1
        }
        at
    };
    // Annotation arguments are constants (string contents are stripped),
    // so a brace or semicolon closes no bracket opened before it. Match the
    // brackets in one pass, so a run of unclosed ones costs linear time.
    let mut closes = std::collections::HashMap::new();
    let (mut parens, mut squares) = (Vec::new(), Vec::new());
    for (i, &c) in code.iter().enumerate() {
        match c {
            b'(' => parens.push(i),
            b'[' => squares.push(i),
            b')' | b']' => {
                let open = if c == b')' { &mut parens } else { &mut squares };
                if let Some(at) = open.pop() {
                    closes.insert(at, i + 1);
                }
            }
            b'{' | b'}' | b';' => {
                parens.clear();
                squares.clear();
            }
            _ => {}
        }
    }
    // Type arguments of an annotation are short and on one line.
    let angle = |at: usize| {
        let mut depth = 0usize;
        for (i, &c) in code[at..].iter().enumerate().take(256) {
            match c {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(at + i + 1);
                    }
                }
                b'\n' | b'{' | b'}' | b';' => return None,
                _ => {}
            }
        }
        None
    };
    // One annotation starting at "@": an optional use-site target, then a
    // bracketed group or a dotted name with optional immediate arguments.
    let annotation = |at: usize| -> Option<usize> {
        let mut i = at + 1;
        let end = name_end(i);
        if end > i && code.get(end) == Some(&b':') {
            i = end + 1
        }
        if code.get(i) == Some(&b'[') {
            return closes.get(&i).copied();
        }
        let mut end = name_end(i);
        if end == i || code[i].is_ascii_digit() {
            return None;
        }
        while code.get(end) == Some(&b'.') && name_end(end + 1) > end + 1 {
            end = name_end(end + 1)
        }
        if code.get(end) == Some(&b'<') {
            end = angle(end)?
        }
        if code.get(end) == Some(&b'(') {
            end = *closes.get(&end)?
        }
        Some(end)
    };
    let mut runs = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if code[i] != b'@' || (i > 0 && ident(code[i - 1])) {
            i += 1;
            continue;
        }
        let mut run = Vec::new();
        let mut at = i;
        while code.get(at) == Some(&b'@') {
            let Some(end) = annotation(at) else { break };
            run.push(at..end);
            at = skip_space(end);
        }
        let Some(last) = run.last() else {
            i += 1;
            continue;
        };
        i = last.end;
        let mut next = at;
        loop {
            let end = name_end(next);
            let w = &code[next..end];
            if MODIFIERS.contains(&w) {
                next = skip_space(end);
                continue;
            }
            if DECLARATIONS.contains(&w) {
                runs.push((run, next));
            }
            break;
        }
    }
    runs
}
