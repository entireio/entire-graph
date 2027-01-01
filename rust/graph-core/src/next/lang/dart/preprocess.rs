use super::*;

pub(in super::super) fn dart(input: &[u8]) -> Vec<u8> {
    // The pinned Dart grammar knows "abstract class", but newer class
    // modifiers (which can be stacked) require a position-preserving mask.
    pattern!(
        MODIFIERS,
        r"\b((?:(?:final|base|interface|sealed|mixin)\s+)+)class\b"
    );
    let mut out = input.to_vec();
    for cap in MODIFIERS.captures_iter(input) {
        let Some(modifier) = cap.get(1) else {
            continue;
        };
        blank(&mut out[modifier.range()]);
    }
    out
}

// Project Dart 3 declarations and patterns onto constructs understood by
// the pinned grammar. Called only after a syntax error. Keep expressions
// in the parser input so malformed right-hand sides still produce errors.
pub(in super::super) fn dart_patterns(out: &mut [u8]) {
    pattern!(
        EXTENSION,
        r"\b(extension\s+type)\s+\w+(?:<[^;{}()]+>)?(\s*(?:\.\w+)?\(\s*[\w.<>?, ]+\s+\w+\s*\))\s*(?:implements\s+[\w.<>?, ]+)?\{"
    );
    // Match complete fields before erasing a record type. A comma inside
    // generic type arguments is not a separator between record fields.
    static RECORD_TYPE: LazyLock<Regex> = LazyLock::new(|| {
        let ident = r"[A-Za-z_$][\w$]*";
        let ty = format!(r"{ident}(?:\.{ident})*");
        let arg = format!(r"{ty}\??");
        let field = format!(r"{ty}(?:<\s*{arg}(?:\s*,\s*{arg})*\s*>)?\??");
        let named = format!(r"{field}\s+{ident}");
        let pos = format!(r"{field}(?:\s+{ident})?");
        let positional = format!(r"{pos}\s*,\s*(?:{pos}(?:\s*,\s*{pos})*\s*,?)?");
        let names = format!(r"\{{\s*{named}(?:\s*,\s*{named})*\s*,?\s*\}}");
        Regex::new(&format!(
            r"(?-u)(\(\s*(?:{positional}|{names})\s*\))\s+{ident}\s*[(,)=]"
        ))
    });
    pattern!(
        BIND,
        r"\b(?:var|final)\s+(\(\s*:?\s*[A-Za-z_$][\w$]*\s*(?:,\s*:?\s*[A-Za-z_$][\w$]*\s*)+,?\s*\)|\[\s*[A-Za-z_$][\w$]*\s*(?:,\s*[A-Za-z_$][\w$]*\s*)*,?\s*\])\s*="
    );
    pattern!(
        IF_CASE,
        r"\bif\s*\(\s*[\w$.]+\s+(case\s+(?:\[[\w.,: ]+\]|\w*\([\w.,: ]+\)|\w+\s+\w+))\s*\)"
    );
    pattern!(RECORD, r"(?:=>|=|\breturn)\s*(\()([^;{}()]*,[^;{}()]*)(\))");
    pattern!(LABEL, r"(?:^|,)\s*(\w+\s*:)");
    pattern!(SWITCH, r"\bswitch\s*\(\s*[\w$.]+\s*\)\s*\{([^;{}]+)\}");
    pattern!(
        ARM,
        r"^\s*((?:[\w.<>? ]+|\w*\([\w.,: ]+\)|\[[\w.,: ]+\])\s*=>)"
    );
    pattern!(
        CASE,
        r"\bcase\s+(\w*\([\w.,: ]+\)|\[[\w.,: ]+\]|\w+\s+\w+)\s*:"
    );
    pattern!(
        PATTERN_FIELD,
        r"^\s*(?:\w*:\s*)?(?:(?:var|final|int|double|num|String|bool|Object|[A-Z][\w.]*)\s+)?[\w$]+\s*$"
    );
    pattern!(
        BARE_PATTERN,
        r"^\s*(?:[a-zA-Z_$]\w*(?:\.\w+)*(?:<\w+>)?\??(?:\s+[a-zA-Z_$]\w*)?|\d+(?:\.\d+)?)\s*$"
    );
    let fields_valid = |value: &[u8]| {
        let Some(open) = value.iter().position(|&b| matches!(b, b'(' | b'[')) else {
            // Bare switch arms and if-case patterns have no inner list
            // to check. Do not erase runs of unrelated identifiers.
            return PATTERN_FIELD.is_match(value) || BARE_PATTERN.is_match(value);
        };
        let fields = value[open + 1..value.len() - 1].trim_ascii();
        fields
            .strip_suffix(b",")
            .unwrap_or(fields)
            .split(|&b| b == b',')
            .all(|field| PATTERN_FIELD.is_match(field))
    };
    let code = crate::c::strip(out);
    for c in EXTENSION.captures_iter(&code) {
        let (Some(kind), Some(args)) = (c.get(1), c.get(2)) else {
            continue;
        };
        let span = &mut out[kind.range()];
        blank(span);
        span[..5].copy_from_slice(b"class");
        blank(&mut out[args.range()]);
    }
    for (pat, keep_name, check_fields) in [
        (&*RECORD_TYPE, true, false),
        (&BIND, true, false),
        (&IF_CASE, false, true),
        (&CASE, true, true),
    ] {
        for c in pat.captures_iter(&code) {
            if check_fields
                && !fields_valid(
                    if c[1].starts_with(b"case") && c[1].get(4).is_some_and(u8::is_ascii_whitespace)
                    {
                        c[1][4..].trim_ascii()
                    } else {
                        &c[1]
                    },
                )
            {
                continue;
            }
            let Some(ty) = c.get(1) else {
                continue;
            };
            let span = &mut out[ty.range()];
            blank(span);
            if keep_name {
                span[0] = b'T';
            }
        }
    }
    for c in RECORD.captures_iter(&code) {
        let (Some(open), Some(body), Some(close)) = (c.get(1), c.get(2), c.get(3)) else {
            continue;
        };
        out[open.start()] = b'[';
        out[close.start()] = b']';
        let fields = &mut out[body.range()];
        for label in LABEL.captures_iter(&c[2]) {
            let Some(name) = label.get(1) else {
                continue;
            };
            blank(&mut fields[name.range()]);
        }
    }
    for c in SWITCH.captures_iter(&code) {
        // A top-level comma begins a new arm. Keep commas inside
        // destructuring patterns, function arguments and lists intact.
        let mut headers = Vec::new();
        let mut depth = 0usize;
        let fields = c[1].trim_ascii_end();
        let mut offset = 0;
        let valid = fields
            .strip_suffix(b",")
            .unwrap_or(fields)
            .split(|b| {
                match b {
                    b'(' | b'[' => depth += 1,
                    b')' | b']' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                depth == 0 && *b == b','
            })
            .all(|arm| {
                let Some(header) = ARM.captures(arm).and_then(|m| m.get(1)) else {
                    return false;
                };
                if !header
                    .as_bytes()
                    .strip_suffix(b"=>")
                    .is_some_and(|prefix| fields_valid(prefix.trim_ascii()))
                {
                    return false;
                }
                headers.push(offset + header.start()..offset + header.end());
                offset += arm.len() + 1;
                true
            });
        if !valid {
            continue;
        }
        let (Some(full), Some(body)) = (c.get(0), c.get(1)) else {
            continue;
        };
        let start = full.start();

        blank(&mut out[start..body.start()]);
        out[start] = b'[';
        out[body.end()] = b']';
        for header in headers {
            blank(&mut out[body.range()][header]);
        }
    }
}
