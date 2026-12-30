//! On ASCII input the source expressions and the widened identifier
//! classes match exactly the same bytes. Avoid building the Unicode automata
//! and their per-worker search caches until there is non-ASCII input.
use crate::next::pattern::Regex;
use std::sync::OnceLock;

pub(super) struct FlowPattern {
    source: &'static str,
    ascii: OnceLock<Regex>,
    unicode: OnceLock<Regex>,
}

impl FlowPattern {
    fn widened(&self) -> &Regex {
        self.unicode
            .get_or_init(|| Regex::new(&crate::unicode::pattern(self.source)))
    }

    fn select(&self, text: &str) -> &Regex {
        if text.is_ascii() {
            self.ascii.get_or_init(|| Regex::new(self.source))
        } else {
            self.widened()
        }
    }

    pub(super) fn captures_iter<'r, 'h>(
        &'r self,
        text: &'h str,
    ) -> impl Iterator<Item = regex::Captures<'h>> + use<'r, 'h> {
        self.select(text).captures_iter(text)
    }

    pub(super) fn captures<'h>(&self, text: &'h str) -> Option<regex::Captures<'h>> {
        self.select(text).captures(text)
    }

    pub(super) fn find_iter<'r, 'h>(
        &'r self,
        text: &'h str,
    ) -> impl Iterator<Item = regex::Match<'h>> + use<'r, 'h> {
        self.select(text).find_iter(text)
    }

    pub(super) fn is_match(&self, text: &str) -> bool {
        self.select(text).is_match(text)
    }
}

macro_rules! flow_re {
    ($source:literal) => {{
        static PATTERN: FlowPattern = FlowPattern {
            source: $source,
            ascii: OnceLock::new(),
            unicode: OnceLock::new(),
        };
        &PATTERN
    }};
}

pub(super) fn return_call() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn ternary_return_call() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+[^?\n]+?\?[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^:\n]*\)[ \t\n\r\x0C]*:[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn python_if_return() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]+if[ \t\n\r\x0C]+[^\n]+?[ \t\n\r\x0C]+else[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn js_fallback_return() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]*(?:\|\||\?\?)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn python_or_return() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]+or[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn ternary_assign_call() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*[^?\n]+?\?[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^:\n]*\)[ \t\n\r\x0C]*:[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn python_if_assign() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]+if[ \t\n\r\x0C]+[^\n]+?[ \t\n\r\x0C]+else[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn js_fallback_assign() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]*(?:\|\||\?\?)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn python_or_assign() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]+or[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn assign_call() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn destructured_assign_call() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*(?:\[[ \t\n\r\x0C]*([^\]\n]+)[ \t\n\r\x0C]*\]|\(?[ \t\n\r\x0C]*([A-Za-z_$][A-Za-z0-9_$]*(?:[ \t\n\r\x0C]*,[ \t\n\r\x0C]*[A-Za-z_$][A-Za-z0-9_$]*)+)[ \t\n\r\x0C]*\)?)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn return_var() -> &'static FlowPattern {
    flow_re!(r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+\$?([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#)
}
pub(super) fn return_property() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#
    )
}
pub(super) fn alias_assign() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:(?:const|let|var)[ \t\n\r\x0C]+)?\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t]*(?::[^=\n]+)?[ \t]*(?::=|=)[ \t]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t]*(?:$|[;\r\n])"#
    )
}
pub(super) fn destructured_param_alias() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:const|let|var)[ \t\n\r\x0C]*\{([^{}\n]+)\}[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*=[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#
    )
}
pub(super) fn local_object_var() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:\{[ \t\n\r\x0C]*\}|new[ \t\n\r\x0C]+[A-Za-z_$][A-Za-z0-9_$]*[ \t\n\r\x0C]*\([ \t\n\r\x0C]*\))"#
    )
}
pub(super) fn object_literal_var() -> &'static FlowPattern {
    flow_re!(
        r#"(?s)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*\{([^{}]*)\}"#
    )
}
pub(super) fn object_field_assign() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*=[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#
    )
}
pub(super) fn local_collection_var() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:\[[ \t\n\r\x0C]*\]|new[ \t\n\r\x0C]+(?:Array|Set|Map)[ \t\n\r\x0C]*\([ \t\n\r\x0C]*\))"#
    )
}
pub(super) fn collection_literal_var() -> &'static FlowPattern {
    flow_re!(
        r#"(?s)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*\[([^\[\]]*)\]"#
    )
}
pub(super) fn collection_add() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*(?:push|append|add)[ \t\n\r\x0C]*\([ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\)"#
    )
}
pub(super) fn collection_set() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*set[ \t\n\r\x0C]*\([ \t\n\r\x0C]*[^,\n()]+[ \t\n\r\x0C]*,[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\)"#
    )
}
pub(super) fn collection_callback() -> &'static FlowPattern {
    flow_re!(
        r#"(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*(?:map|forEach|filter|flatMap|some|every|find)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn arrow_callback_param() -> &'static FlowPattern {
    flow_re!(
        r#"(?s)^[ \t\n\r\x0C]*\(?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)(?:[ \t\n\r\x0C]*,[^)]*)?\)?[ \t\n\r\x0C]*=>"#
    )
}
pub(super) fn function_callback_param() -> &'static FlowPattern {
    flow_re!(
        r#"(?s)^[ \t\n\r\x0C]*(?:async[ \t\n\r\x0C]+)?function(?:[ \t\n\r\x0C]+[A-Za-z_$][A-Za-z0-9_$]*)?[ \t\n\r\x0C]*\([ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)"#
    )
}
pub(super) fn destructured_assignment_variables() -> &'static FlowPattern {
    flow_re!(r#"[A-Za-z_$][A-Za-z0-9_$]*"#)
}
pub(super) fn destructured_assignment_variables_re2() -> &'static FlowPattern {
    flow_re!(r#"^[A-Za-z_$][A-Za-z0-9_$]*$"#)
}
pub(super) fn branch_assigned_return_flows_branch() -> &'static FlowPattern {
    flow_re!(
        r#"(?s)(?-u:\b)if[ \t\n\r\x0C]*\([^)]*\)[ \t\n\r\x0C]*\{(.*?)\}[ \t\n\r\x0C]*else[ \t\n\r\x0C]*\{(.*?)\}.*?(?-u:\b)return[ \t\n\r\x0C]+\$?([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#
    )
}
pub(super) fn flow_call_site() -> &'static FlowPattern {
    flow_re!(r#"(?-u:\b)([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\(([^()\n]*)\)"#)
}
pub(super) fn forwarded_parameter_property() -> &'static FlowPattern {
    flow_re!(r#"^([A-Za-z_$][A-Za-z0-9_$]*)\.([A-Za-z_$][A-Za-z0-9_$]*)$"#)
}
pub(super) fn forwarded_parameter_property_re2() -> &'static FlowPattern {
    flow_re!(
        r#"^([A-Za-z_$][A-Za-z0-9_$]*)\[[ \t\n\r\x0C]*(?:"([^"]+)"|'([^']+)'|([0-9]+))[ \t\n\r\x0C]*\]$"#
    )
}
pub(super) fn forwarded_parameter_property_re3() -> &'static FlowPattern {
    flow_re!(r#"^([A-Za-z_$][A-Za-z0-9_$]*)\[[ \t\n\r\x0C]*\]$"#)
}
pub(super) fn parameter_property_alias_forwarding_flows_assignment() -> &'static FlowPattern {
    flow_re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(\$?[A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*|\[[ \t\n\r\x0C]*(?:"[^"]*"|'[^']*'|[0-9]*)[ \t\n\r\x0C]*\]))"#
    )
}

// The untyped assignment case needs no variable-specific pattern. Only
// accept the complete left-hand spelling, optionally prefixed by a keyword.
fn simple_branch_assignment() -> &'static FlowPattern {
    flow_re!(
        r"(?m)(?-u:\b)([A-Za-z_$][a-zA-Z0-9_$]*)\s*=\s*(?:await\s+)?([A-Za-z_$][a-zA-Z0-9_$]*)\s*\("
    )
}

pub(super) fn branch_assignments<'s>(
    branch: &regex::Captures<'s>,
    variable: &str,
    mut emit: impl FnMut(&'s str, usize),
) {
    let parts = [branch.get(1), branch.get(2)].into_iter().flatten();
    if !variable.is_empty()
        && parts
            .clone()
            .all(|part| !part.as_str().contains([':', '$']))
    {
        for part in parts {
            for a in simple_branch_assignment().captures_iter(part.as_str()) {
                if a[1] == *variable
                    || ["const", "let", "var"]
                        .iter()
                        .any(|prefix| a[1].strip_prefix(prefix) == Some(variable))
                {
                    if let Some(token) = a.get(2) {
                        emit(token.as_str(), part.start() + token.start());
                    }
                }
            }
        }
        return;
    }
    // A type annotation can consume the returned variable itself. Keep the
    // original name-constrained search here, including optional dollar signs.
    let assignment = match regex::Regex::new(&crate::unicode::pattern(&format!(
        r"(?m)(?-u:\b)(?:const|let|var)?\s*\$?{}\s*(?::\s*[^=\n]+)?\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][a-zA-Z0-9_$]*)\s*\(",
        regex::escape(variable)
    ))) {
        Ok(re) => re,
        Err(error) => {
            crate::next::pattern::failed(error);
            return;
        }
    };
    for part in parts {
        for a in assignment.captures_iter(part.as_str()) {
            if let Some(token) = a.get(1) {
                emit(super::clean(token.as_str()), part.start() + token.start());
            }
        }
    }
}

// Each opening parenthesis has at most one flat argument list. The regex
// requires a word boundary before the identifier, so a leading '$' after
// whitespace is skipped but one after a digit can begin the match.
pub(super) fn calls(text: &str) -> impl Iterator<Item = (&str, &str, usize)> {
    let ascii = text.is_ascii();
    let literal = ascii.then_some(text).into_iter().flat_map(|s| {
        let bytes = s.as_bytes();
        s.match_indices('(').filter_map(move |(open, _)| {
            let mut end = open;
            while end > 0 && bytes[end - 1].is_ascii_whitespace() {
                end -= 1;
            }
            let mut start = end;
            while start > 0
                && (bytes[start - 1].is_ascii_alphanumeric()
                    || matches!(bytes[start - 1], b'_' | b'$'))
            {
                start -= 1;
            }
            while start < end {
                let before = start != 0
                    && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
                if !bytes[start].is_ascii_digit() && before == (bytes[start] == b'$') {
                    break;
                }
                start += 1;
            }
            if start == end {
                return None;
            }
            let args = &s[open + 1..];
            let close = args
                .bytes()
                .position(|b| matches!(b, b'(' | b')' | b'\n'))?;
            (args.as_bytes()[close] == b')').then(|| {
                (
                    super::clean(&s[start..end]),
                    super::clean(&args[..close]),
                    start,
                )
            })
        })
    });
    let unicode = (!ascii).then_some(text).into_iter().flat_map(|s| {
        flow_call_site().captures_iter(s).filter_map(|c| {
            Some((
                super::capture(&c, 1),
                super::capture(&c, 2),
                c.get(1)?.start(),
            ))
        })
    });
    literal.chain(unicode)
}

#[cfg(test)]
mod tests {
    use super::super::{capture, collect, Facts, Symbol};
    use super::*;

    #[test]
    fn flow_pattern_captures_match_widened_rules() {
        fn spans(re: &Regex, text: &str) -> Vec<Vec<Option<std::ops::Range<usize>>>> {
            re.captures_iter(text)
                .map(|c| c.iter().map(|m| m.map(|v| v.range())).collect())
                .collect()
        }
        let masked = super::super::resolver::masked(r#"/* 读() */ let x = "é"; return _x9();"#);
        let mixed = super::super::resolver::masked(r#"/* 读() */ let x = "é"; return 处理();"#);
        for text in [
            masked.as_str(),
            mixed.as_str(),
            "const _x9 = await $load0(); return _x9; return _f();",
            "a$return $k(); 9return hidden(); return $a$b(); __return miss();",
            "return x$;\r\nreturn getter().$f; $v = _a(); 42$x = f();",
            "const 合计 = await $读(); return 合计; return café();",
            "éreturn hidden(); return a\u{301}(); return x２();",
        ] {
            for rule in [return_call(), return_var(), assign_call(), flow_call_site()] {
                assert_eq!(
                    spans(rule.select(text), text),
                    spans(rule.widened(), text),
                    "{} on {text:?}",
                    rule.source
                );
            }
        }
    }

    #[test]
    fn flat_flow_calls_match_capture_values_and_offsets() {
        for text in [
            "run(foo(x)) + run(delay, y) + foo(z\n) + tail \n (x)",
            "9x(a) 123$ok( $$data ) $foo($bar) $$$(x) y$$x() z\x0b(a) ok\x0c(foo)",
            "outer(inside(1), t) f(x)g(y) ($f)(k) broken( return repaired(p)",
            "call(参数) + 合计($总额) + foo\n(bar)",
        ] {
            let expected: Vec<_> = flow_call_site()
                .captures_iter(text)
                .map(|c| (capture(&c, 1), capture(&c, 2), c.get(1).unwrap().start()))
                .collect();
            assert_eq!(calls(text).collect::<Vec<_>>(), expected, "{text}");
        }
    }

    #[test]
    fn flow_branch_reassignments_retain_callee_positions() {
        for (text, var) in [
            ("if (c) { letresult = read(); } else { x = skip(); result = read(); } return result", "result"),
            ("if (c) { x = read(); } else { let x: T = await read(); } return x", "x"),
            ("if (c) { $x = read(); } else { $x = read(); } return $x", "x"),
            ("if (c) { 合计 = read(); } else { 合计 = read(); } return 合计", "合计"),
        ] {
            let mut facts = Facts::new();
            collect(text, &Symbol { language: "TypeScript".into(), ..Default::default() }, &mut facts);
            let expected: Vec<_> = text.match_indices("read").map(|(i, _)| i).collect();
            assert_eq!(facts[&("read".into(), "branch_assigned_return_flow", format!("read -> {var}"))], expected, "{text}");
        }
    }

    #[test]
    fn flow_forwarding_preserves_alias_literal_and_callback_facts() {
        let caller = Symbol {
            name: "work".into(),
            signature: "work(input)".into(),
            ..Default::default()
        };
        let text = "let prop = input.id; let alias = input; let xs = []; xs.push(alias); submit(prop); send(xs); emit([input]); input.map(item => save(item));";
        let mut facts = Facts::new();
        collect(text, &caller, &mut facts);
        for (callee, kind, detail) in [
            (
                "submit",
                "parameter_property_alias_forward_flow",
                "input.id -> prop -> submit()",
            ),
            (
                "send",
                "collection_element_forward_flow",
                "input -> xs[] -> send()",
            ),
            (
                "emit",
                "literal_argument_forward_flow",
                "input -> literal -> emit()",
            ),
            (
                "save",
                "callback_element_forward_flow",
                "input[] -> item -> save()",
            ),
        ] {
            assert_eq!(
                facts[&(callee.into(), kind, detail.into())],
                [text.find(callee).unwrap()],
                "{facts:?}"
            );
        }
    }
    #[test]
    fn flow_assignment_filters_only_skip_impossible_matches() {
        use super::super::{forwarding, return_flows, Assignments};
        let all = Assignments {
            any: true,
            alias: true,
            call: true,
            object: true,
            collection: true,
            constructor: true,
            property: true,
        };
        let caller = Symbol {
            name: "read".into(),
            signature: "read(value, 键)".into(),
            ..Default::default()
        };
        for text in [
            "let alias = value; send(alias);",
            "const alias = 键.field; send(alias);",
            "const payload = {key: value}; send(payload);",
            "const bag = new Map(); bag.set(key, value); send(bag);",
            "const bag = []; bag.push(value); send(bag);",
            "const alias = value[0]; send(alias);",
            "first, second := get(value); return second",
            "let total = await
合计(value); return total",
            "const obj = new Output(); obj.x = value; send(obj);",
        ] {
            let mut actual = Facts::new();
            let mut expected = Facts::new();
            collect(text, &caller, &mut actual);
            return_flows(text, "", &all, &mut expected);
            forwarding(text, &caller, &all, &mut expected);
            assert!(!expected.is_empty(), "{text}");
            assert_eq!(actual, expected, "{text}");
        }
    }
}
