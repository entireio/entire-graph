//! Flow JavaScript is parsed using TSX while retaining the JavaScript label.
//! Mirror internal/sem/flowjs.go. Keep byte positions stable for original-source
//! extraction, including when a type spans several lines.
use crate::next::pattern::bytes::Regex;
use std::sync::LazyLock;
macro_rules! pattern {
    ($id:ident, $pat:literal) => {
        static $id: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!("(?-u)", $pat)));
    };
}

pattern!(PRAGMA, r#"(?m)^\s*(?:/?\*+|//+)?\s*@(?:no)?flow(?:\s|$)"#);
pattern!(
    ONLY_SYNTAX,
    r#"(?m)^\s*(?:import\s+type\s*\{|import\s+typeof\s|export\s+type\s+[A-Za-z_$]|(?:export\s+)?opaque\s+type\s)"#
);
pattern!(OPAQUE_TYPE, r#"(?m)^(\s*(?:export\s+)?)opaque(\s+type\b)"#);
pattern!(
    OPAQUE_SUPERTYPE,
    r#"(?m)^(\s*(?:export\s+)?opaque\s+type\s+[\w$]+)(\s*:\s*[^=\n]*?)(\s*=)"#
);
pattern!(VOID_PARAMETER, r#"(\bfunction\s+[\w$]+\s*\()void(\s*\))"#);
pattern!(
    INLINE_INTERFACE,
    r#"\binterface\s+extends\s+([\w$.]+(?:<[^{}\n]*>)?)(\s)\{"#
);
pattern!(DECLARE_EXPORT, r#"(?m)^(\s*)declare(\s+export\b)"#);
pattern!(INEXACT_OBJECT, r#"\.\.\.(\s*[,}])"#);
pattern!(
    PROPERTY_VARIANCE,
    r#"(?m)([{,(]\s*|^\s*)([+-])((?:[A-Za-z_$][\w$]*|'[^'\n]*'|"[^"\n]*")\??\s*:|\[)"#
);
pattern!(
    TYPE_PARAM_VARIANCE,
    r#"([<,]\s*)([+-])([A-Za-z_$][\w$]*\s*[,>:=])"#
);
pattern!(NULLABLE_FUNCTION_TYPE, r#"([:=|&,(<]\s*)\?(\()"#);
pattern!(PREDICATE, r#"%checks\b"#);
pattern!(EMPTY_TYPE_ARGUMENTS, r#"([\w$])<>"#);
pattern!(
    BARE_FUNCTION_TYPE_PARAM,
    r#"((?:[(,<=]|=>|[\w$?]\s*:)\s*)([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)([ \t]*)=>"#
);
pattern!(
    COMPONENT_TYPE_START,
    r#"(\bas\s+|[:=|,<(?]\s*)component\s*\("#
);
pattern!(TYPE_SPREAD_MEMBER, r#"^(\s*)\.\.\.[\w$.]+,?(\s*)$"#);
pattern!(
    TYPE_BLOCK_START,
    r#"^\s*(?:(?:declare\s+)?(?:export\s+)?type\s[^=\n]*=.*\{[^}]*|\}\s*:\s*\{\s*)$"#
);

pub(super) fn detected(src: &[u8]) -> bool {
    PRAGMA.is_match(src) || ONLY_SYNTAX.is_match(src)
}

fn blank(bytes: &mut [u8]) {
    for b in bytes {
        if !matches!(*b, b'\n' | b'\r') {
            *b = b' '
        }
    }
}

pub(super) fn mask(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    for c in OPAQUE_SUPERTYPE.captures_iter(src) {
        let Some(constraint) = c.get(2) else {
            continue;
        };
        blank(&mut out[constraint.range()]);
    }
    for c in OPAQUE_TYPE.captures_iter(src) {
        let Some(start) = c.get(1) else {
            continue;
        };
        let Some(end) = c.get(2) else {
            continue;
        };
        blank(&mut out[start.end()..end.start()]);
    }
    for c in VOID_PARAMETER.captures_iter(src) {
        let Some(parameter) = c.get(1) else {
            continue;
        };
        let start = parameter.end();
        out[start..start + 4].copy_from_slice(b"_   ");
    }
    for c in INLINE_INTERFACE.captures_iter(src) {
        let (Some(full), Some(head), Some(tail)) = (c.get(0), c.get(1), c.get(2)) else {
            continue;
        };
        blank(&mut out[full.start()..head.start()]);
        out[tail.start()] = b'&';
    }
    for c in DECLARE_EXPORT.captures_iter(src) {
        let Some(head) = c.get(1) else {
            continue;
        };
        let Some(tail) = c.get(2) else {
            continue;
        };
        blank(&mut out[head.end()..tail.start()]);
    }
    for c in INEXACT_OBJECT.captures_iter(src) {
        let Some(start) = c.get(0) else {
            continue;
        };
        let Some(end) = c.get(1) else {
            continue;
        };
        blank(&mut out[start.start()..end.start()]);
    }
    for re in [
        &PROPERTY_VARIANCE,
        &TYPE_PARAM_VARIANCE,
        &NULLABLE_FUNCTION_TYPE,
    ] {
        for c in re.captures_iter(src) {
            let Some(variance) = c.get(1) else {
                continue;
            };
            out[variance.end()] = b' ';
        }
    }
    for c in PREDICATE.find_iter(src) {
        blank(&mut out[c.range()]);
    }
    for c in EMPTY_TYPE_ARGUMENTS.captures_iter(src) {
        let Some(start) = c.get(1) else {
            continue;
        };
        let Some(end) = c.get(0) else {
            continue;
        };
        blank(&mut out[start.end()..end.end()]);
    }
    let mut depth = 0usize;
    for line in out.split_mut(|b| *b == b'\n') {
        let start = if depth == 0 {
            if !TYPE_BLOCK_START.is_match(line) {
                continue;
            }
            line.iter()
                .position(|b| !matches!(b, b' ' | b'\t' | b'}'))
                .unwrap_or(line.len())
        } else {
            if TYPE_SPREAD_MEMBER.is_match(line) {
                blank(line)
            }
            0
        };
        let text = &line[start..];
        depth = (depth + text.iter().filter(|b| **b == b'{').count())
            .saturating_sub(text.iter().filter(|b| **b == b'}').count());
    }
    let components: Vec<_> = COMPONENT_TYPE_START
        .captures_iter(&out)
        .filter_map(|c| Some((c.get(1)?.end(), c.get(0)?.end() - 1)))
        .collect();
    for (start, open) in components {
        let mut depth = 0;
        for i in open..out.len() {
            match out[i] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        out[start..start + 3].copy_from_slice(b"any");
                        blank(&mut out[start + 3..=i]);
                        break;
                    }
                }
                34 | 39 | 96 => break,
                _ => {}
            }
        }
    }
    let params: Vec<_> = BARE_FUNCTION_TYPE_PARAM
        .captures_iter(&out)
        .filter_map(|c| Some(c.get(2)?.start()..c.get(3)?.end()))
        .collect();
    for p in params {
        if p.len() >= 2 {
            out[p.start..p.start + 2].copy_from_slice(b"()");
            blank(&mut out[p.start + 2..p.end]);
        }
    }
    // For function types containing unnamed parameters, erase the interior
    // except when the group itself is the return type of an annotated arrow.
    for i in 1..out.len().saturating_sub(1) {
        if &out[i..i + 2] != b"=>" {
            continue;
        }
        let prefix = out[..i].trim_ascii_end();
        if !prefix.ends_with(b")") {
            continue;
        }
        let mut depth = 0;
        let Some(open) = prefix.iter().rposition(|b| {
            if *b == b')' {
                depth += 1
            }
            if *b == b'(' {
                depth -= 1
            }
            depth == 0
        }) else {
            continue;
        };
        if prefix[..open]
            .trim_ascii_end()
            .strip_suffix(b":")
            .is_some_and(|s| s.trim_ascii_end().ends_with(b")"))
        {
            continue;
        }
        let end = prefix.len() - 1;
        let interior = &mut out[open + 1..end];
        if !interior.iter().any(|b| matches!(*b, 34 | 39 | 96 | b'/'))
            && (interior.windows(2).any(|s| s == b"=>")
                || interior.iter().any(|b| b"|&?<{".contains(b)))
        {
            blank(interior);
        }
    }
    out
}
