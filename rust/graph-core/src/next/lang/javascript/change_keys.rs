use super::*;

// Whether one of a Svelte file's `<svelte:options>` tags (as the markup scan
// found them) sets `preserveWhitespace`, bare or with a value other than
// false. Each tag is read once.
pub(super) fn svelte_preserves_whitespace(src: &[u8], tags: &[Range<usize>]) -> bool {
    const NAME: &[u8] = b"preserveWhitespace";
    tags.iter()
        .map(|t| &src[t.clone()])
        .filter(|tag| tag.starts_with(b"<svelte:options"))
        .any(|tag| {
            tag.windows(NAME.len()).enumerate().any(|(k, w)| {
                if w != NAME {
                    return false;
                }
                let rest = tag[k + NAME.len()..].trim_ascii_start();
                match rest.strip_prefix(b"=") {
                    None => true,
                    Some(value) => {
                        let value = value.trim_ascii_start();
                        let end = value
                            .iter()
                            .position(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
                            .unwrap_or(value.len());
                        !value[..end].windows(5).any(|v| v == b"false")
                    }
                }
            })
        })
}

// The index of the range in `list` (sorted by start, not overlapping) that
// holds `at`.
pub(super) fn holding(list: &[Range<usize>], at: usize) -> Option<usize> {
    let k = list.partition_point(|r| r.start <= at);
    (k > 0 && at < list[k - 1].end).then(|| k - 1)
}

// Tokens of a markup file: dropped comments leave nothing, script regions
// are keyed through their grammar with its node structure, attribute values,
// raw regions and code blocks keep every byte, and text follows the
// flavor's whitespace rule. Text on both sides of a dropped comment joins:
// whitespace into one run, and `a<!-- c -->b` into the one token `ab`.
pub(super) fn markup_tokens(
    flavor: markup::Flavor,
    src: &[u8],
) -> Option<Vec<(Range<usize>, Vec<u8>)>> {
    let mut scan = markup::scan(flavor, src)?;
    for list in [&mut scan.drops, &mut scan.raw, &mut scan.tags] {
        list.retain(|r| !r.is_empty());
        list.sort_by_key(|r| r.start);
    }
    scan.scripts.retain(|(r, _)| !r.is_empty());
    let scripts: Vec<Range<usize>> = scan.scripts.iter().map(|(r, _)| r.clone()).collect();
    // Every place where a token must end.
    let mut bounds: Vec<usize> = [&scan.drops, &scan.raw, &scan.tags, &scripts]
        .iter()
        .flat_map(|list| list.iter().flat_map(|r| [r.start, r.end]))
        .collect();
    bounds.sort_unstable();
    bounds.dedup();
    let text_space = match flavor {
        // `xml:space="preserve"` makes whitespace between tags significant.
        markup::Flavor::Xml if preserves_space(src) => Space::Verbatim,
        markup::Flavor::Xml => Space::BetweenTags,
        // Svelte's `preserveWhitespace` option keeps template whitespace.
        markup::Flavor::Svelte if svelte_preserves_whitespace(src, &scan.tags) => Space::Verbatim,
        markup::Flavor::Vue | markup::Flavor::Svelte | markup::Flavor::Astro => Space::Separator,
        _ => Space::Verbatim,
    };
    let mut out: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    let mut ws: Option<(usize, Vec<u8>, Space)> = None;
    // The last token is text that a dropped comment ended, so text right
    // after the comment continues it.
    let mut glue = false;
    // The last text token holds `&`, read once per byte as it grows.
    let mut amp = false;
    let flush = |out: &mut Vec<(Range<usize>, Vec<u8>)>,
                 ws: &mut Option<(usize, Vec<u8>, Space)>,
                 next: Option<u8>,
                 next_at: usize| {
        let Some((start, bytes, rule)) = ws.take() else {
            return;
        };
        let prev = out.last().and_then(|(_, t)| t.last().copied());
        match rule {
            Space::Verbatim => out.push((start..start + 1, bytes)),
            Space::Separator => {
                if !out.is_empty() {
                    out.push((start..start, Vec::new()));
                }
            }
            Space::Tag => {
                let joins =
                    |b: Option<u8>| b.is_some_and(|b| matches!(b, b'=' | b'/' | b'>' | b'<'));
                if !(joins(prev) || joins(next)) && !out.is_empty() {
                    out.push((start..start, Vec::new()));
                }
            }
            Space::BetweenTags => {
                // Layout only between a real tag (or dropped comment) and the
                // next one: a `>` in text (`a> <Run/>`) is text.
                // Tags and comments are sorted and do not overlap, so their
                // ends are sorted too.
                let ends_at = |list: &[Range<usize>], at: usize| {
                    list.binary_search_by_key(&at, |r| r.end).is_ok()
                };
                let starts_at = |list: &[Range<usize>], at: usize| {
                    list.binary_search_by_key(&at, |r| r.start).is_ok()
                };
                let after_tag = ends_at(&scan.tags, start) || ends_at(&scan.drops, start);
                let before_tag = next.is_none()
                    || starts_at(&scan.tags, next_at)
                    || starts_at(&scan.drops, next_at);
                if !(prev == Some(b'>') && after_tag && before_tag) {
                    out.push((start..start + 1, bytes));
                }
            }
        }
    };
    let mut i = 0;
    while i < src.len() {
        if let Some(d) = holding(&scan.drops, i) {
            // Join only plain text on both sides: a comment against a tag, a
            // raw region or a script leaves the tokens apart, as without it.
            let plain = |at: usize| {
                holding(&scan.tags, at).is_none()
                    && holding(&scan.raw, at).is_none()
                    && holding(&scripts, at).is_none()
            };
            let end = scan.drops[d].end;
            glue = ws.is_none()
                && i > 0
                && plain(i - 1)
                && !src[i - 1].is_ascii_whitespace()
                && out.last().is_some_and(|(_, t)| !t.is_empty())
                && end < src.len()
                && plain(end)
                && !src[end].is_ascii_whitespace();
            // Text joined across a comment could form a character reference
            // (`&a<!-- -->mp;` against `&amp;`), which this scan does not
            // model: no keys.
            if glue && amp {
                return None;
            }
            i = end;
            continue;
        }
        if let Some(k) = holding(&scripts, i) {
            let (range, ts) = scan.scripts[k].clone();
            flush(&mut out, &mut ws, None, i);
            glue = false;
            // A script region that does not parse may have ended in the
            // wrong place (an Astro template literal holding `---`), which
            // puts its code in markup: the file gets no keys.
            out.extend(script_tokens(src, range.start.max(i)..range.end, ts)?);
            i = range.end;
            continue;
        }
        let raw = holding(&scan.raw, i);
        let tag = holding(&scan.tags, i);
        if let (Some(r), Some(_)) = (raw, tag) {
            // A quoted attribute value or attribute expression is one token.
            let end = scan.raw[r].end;
            flush(&mut out, &mut ws, Some(src[i]), i);
            glue = false;
            out.push((i..end, src[i..end].to_vec()));
            i = end;
            continue;
        }
        let rule = if raw.is_some() {
            Space::Verbatim
        } else if tag.is_some() {
            Space::Tag
        } else {
            text_space
        };
        let b = src[i];
        if b.is_ascii_whitespace() {
            match &mut ws {
                Some((_, bytes, _)) => bytes.push(b),
                None => ws = Some((i, vec![b], rule)),
            }
            glue = false;
            i += 1;
            continue;
        }
        flush(&mut out, &mut ws, Some(b), i);
        let start = i;
        i += 1;
        while i < src.len() && !src[i].is_ascii_whitespace() && bounds.binary_search(&i).is_err() {
            i += 1;
        }
        let has_amp = src[start..i].contains(&b'&');
        match out.last_mut().filter(|_| glue) {
            Some((range, text)) => {
                range.end = i;
                text.extend_from_slice(&src[start..i]);
                amp |= has_amp;
            }
            None => {
                out.push((start..i, src[start..i].to_vec()));
                amp = has_amp;
            }
        }
        glue = false;
    }
    flush(&mut out, &mut ws, None, src.len());
    Some(out)
}

// Whether any `xml:space` attribute in an XML file (whitespace allowed
// around `=`) has a value other than `default`; one that cannot be read
// counts as preserving.
pub(super) fn preserves_space(src: &[u8]) -> bool {
    let name = b"xml:space";
    let mut from = 0;
    while let Some(p) = src[from..].windows(name.len()).position(|w| w == name) {
        let at = from + p + name.len();
        from = at;
        let rest = src[at..].trim_ascii_start();
        let Some(rest) = rest.strip_prefix(b"=") else {
            return true;
        };
        let rest = rest.trim_ascii_start();
        let Some((&quote, value)) = rest
            .split_first()
            .filter(|(q, _)| matches!(q, b'"' | b'\''))
        else {
            return true;
        };
        let Some(end) = value.iter().position(|&b| b == quote) else {
            return true;
        };
        if value[..end].trim_ascii() != b"default" {
            return true;
        }
    }
    false
}

// Grammar tokens of a script region, in file coordinates: leaves and string
// literals, each named node's type where it opens and a close marker where
// it ends (so `return\n1` and `return 1` differ, as in the tree walk), and
// comments a tool does not read dropped. None when the region does not parse
// cleanly or holds text no node covers.
pub(super) fn script_tokens(
    src: &[u8],
    range: Range<usize>,
    ts: bool,
) -> Option<Vec<(Range<usize>, Vec<u8>)>> {
    let language = if ts { "TypeScript" } else { "JavaScript" };
    let body = &src[range.clone()];
    let grammar = tree_grammar(language, if ts { "a.ts" } else { "a.js" }, body)?;
    let mut parser = Parser::new(grammar);
    let tree = parser.parse(body)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let at = |p: usize| range.start + p;
    let source = Source::new(body, language);
    let mut out = Vec::new();
    enum Step {
        Visit(Node),
        Close(usize),
    }
    let mut stack = vec![Step::Visit(root)];
    while let Some(step) = stack.pop() {
        let n = match step {
            Step::Close(end) => {
                out.push((at(end)..at(end), vec![1]));
                continue;
            }
            Step::Visit(n) => n,
        };
        let (start, end) = (n.start(), n.end());
        if start == end {
            continue;
        }
        let ty = n.ty();
        if is_comment(ty) {
            if source.directive(n.text(body), start) {
                out.push((at(start)..at(end), n.text(body).to_vec()));
            }
            continue;
        }
        let children = n.all_children();
        if children.is_empty() || is_atomic(ty) {
            if !n.text(body).iter().all(u8::is_ascii_whitespace) {
                out.push((at(start)..at(end), n.text(body).to_vec()));
            }
            continue;
        }
        if unsafe { ts_node_is_named(n) } && n.id != root.id {
            out.push((at(start)..at(start), [&[2u8][..], ty].concat()));
            stack.push(Step::Close(end));
        }
        let mut next = end;
        for child in children.iter().rev() {
            if body[child.end()..next]
                .iter()
                .any(|b| !b.is_ascii_whitespace())
            {
                return None;
            }
            stack.push(Step::Visit(*child));
            next = child.start();
        }
        if body[start..next].iter().any(|b| !b.is_ascii_whitespace()) {
            return None;
        }
    }
    Some(out)
}
