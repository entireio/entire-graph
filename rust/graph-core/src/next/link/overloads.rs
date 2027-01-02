//! Conservative tie-breaking for same-owner overloads. Family policies supply
//! their own literal defaults, parameter syntax and labels.
use super::{resolver, scip, File, Symbol};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decimal {
    Integer,
    Floating,
}

/// Unsigned decimal core after the family has handled signs and suffixes.
/// Do not infer a type for expressions, alternate radices or separators.
pub(crate) fn decimal(text: &str) -> Option<Decimal> {
    let bytes = text.as_bytes();
    let digits = |i: &mut usize| {
        let start = *i;
        while bytes.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i != start
    };
    let mut i = 0;
    let whole = digits(&mut i);
    let point = bytes.get(i) == Some(&b'.');
    if point {
        i += 1;
        if !digits(&mut i) && !whole {
            return None;
        }
    } else if !whole {
        return None;
    }
    let exponent = matches!(bytes.get(i), Some(b'e' | b'E'));
    if exponent {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digits(&mut i) {
            return None;
        }
    }
    if i != bytes.len() {
        return None;
    }
    if point || exponent {
        return Some(Decimal::Floating);
    }
    (bytes.len() == 1 || bytes[0] != b'0').then_some(Decimal::Integer)
}

#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub(super) string: Option<&'static str>,
    pub(super) number: fn(&str) -> Option<&'static str>,
    pub(super) parameter: fn(&str) -> Option<&str>,
}

/// Recognize only default numeric types. Values outside an integer type's
/// range and non-finite floating values require language-specific analysis.
pub(super) fn default_type(
    value: &str,
    int: &'static str,
    double: &'static str,
    max: u64,
) -> Option<&'static str> {
    let magnitude = value.strip_prefix('-').unwrap_or(value);
    match decimal(magnitude)? {
        Decimal::Integer => (magnitude.parse::<u64>().ok()? <= max).then_some(int),
        Decimal::Floating => value.parse::<f64>().ok()?.is_finite().then_some(double),
    }
}

pub(super) type Parameter = fn(&str) -> Option<(&str, &str)>;

/// A direct, first-expression call can forward an unshadowed parameter.
/// Require a bare identifier, no prior statements, closures or nested scopes,
/// and at most a namespace prefix before the selected callee.
pub(super) fn forwarded_parameter<'a>(
    source: &str,
    offset: usize,
    from: &'a Symbol,
    argument: &str,
    parameter: Parameter,
) -> Option<&'a str> {
    let ident =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !ident(argument) || argument == "_" {
        return None;
    }
    let (_, body) = source.get(..offset)?.split_once('{')?;
    let prefix = body.trim_start();
    let prefix = prefix
        .strip_prefix("return")
        .filter(|s| s.starts_with(char::is_whitespace))
        .unwrap_or(prefix)
        .trim();
    if !prefix.is_empty() && !prefix.strip_suffix("::")?.split("::").all(ident) {
        return None;
    }
    let (head, tail) = from.signature.split_once('(')?;
    if head.contains('<') {
        return None;
    }
    let (params, _) = tail.split_once(')')?;
    let mut found = None;
    for p in params.split(',') {
        let (name, ty) = parameter(p.trim())?;
        if name == argument && found.replace(ty).is_some() {
            return None;
        }
    }
    found
}

pub(super) struct Selection<'a> {
    pub(super) target: &'a Symbol,
    pub(super) reason: &'static str,
}

// Only accept an entire ordinary quoted token. Splitting arguments on commas
// and the first closing paren is safe for this subset. Reject raw strings,
// concatenation, escaping and interpolation rather than guessing the bounds.
fn plain_string(text: &str) -> bool {
    text.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .is_some_and(|body| !body.contains(['"', '\\', '$', '\r', '\n', ',', '(', ')']))
}

/// The direct resolver groups calls by spelling. Only refine a group when
/// every call chooses the same declaration. Never apply a literal from one
/// invocation to an untyped sibling or to a different receiver.
pub(super) fn select<'a>(
    policy: Policy,
    forwarded: Option<Parameter>,
    file: &File,
    from: &Symbol,
    name: &str,
    candidates: impl Iterator<Item = &'a Symbol>,
) -> Option<Selection<'a>> {
    if from.local || from.name == name || super::flows::params(from).contains(name) {
        return None;
    }
    // Keep the existing policies for ordinary calls. Newly admitted
    // members can also select a zero-argument overload, or Swift String.
    let scoped = matches!(file.language.as_str(), "Swift" | "Kotlin")
        && resolver::formerly_filtered(name)
        && crate::next::use_family(&file.language);
    let mut overloads = Vec::new();
    for target in candidates {
        if target.local
            || target.container_id != from.container_id
            || target.kind != from.kind
            || !matches!(target.kind.as_str(), "method" | "function")
        {
            return None;
        }
        let (head, tail) = target.signature.split_once('(')?;
        if head.split_whitespace().next_back()? != name {
            return None;
        }
        let (params, _) = tail.split_once(')')?;
        let types = params
            .split(',')
            .filter(|_| !scoped || !params.trim().is_empty())
            .map(|s| (policy.parameter)(s.trim()))
            .collect::<Option<Vec<_>>>()?;
        overloads.push((target, types));
    }
    if overloads.len() < 2 {
        return None;
    }
    let source = std::str::from_utf8(
        file.content
            .get(from.source_start_byte..from.source_end_byte)?,
    )
    .ok()?;
    let mut tokens = scip::Tokens::default();
    resolver::scan_names_with_sites(
        source,
        false,
        &file.language,
        false,
        None,
        Some(&mut tokens),
    );
    let mut selected: Option<&Symbol> = None;
    let mut has_string = false;
    let mut has_parameter = false;
    let mut empty = false;
    for &offset in tokens.offsets(name) {
        let args = source
            .get(offset + name.len()..)?
            .trim_start()
            .strip_prefix('(')?
            .split_once(')')?
            .0;
        empty = args.trim().is_empty();
        let literals = args
            .split(',')
            .filter(|_| !scoped || !args.trim().is_empty())
            .map(|s| {
                let arg = s.trim();
                if plain_string(arg) {
                    has_string = true;
                    policy
                        .string
                        .or((scoped && file.language == "Swift").then_some("String"))
                } else {
                    (policy.number)(arg).or_else(|| {
                        has_parameter = true;
                        forwarded_parameter(source, offset, from, arg, forwarded?)
                    })
                }
            })
            .collect::<Option<Vec<_>>>()?;
        let mut matches = overloads.iter().filter(|(_, types)| *types == literals);
        let &(target, _) = matches.next()?;
        if matches.next().is_some() || selected.is_some_and(|s| s.id != target.id) {
            return None;
        }
        selected = Some(target);
    }
    Some(Selection {
        target: selected?,
        reason: if empty {
            "same-file overload resolved from empty argument list"
        } else if has_parameter {
            "same-file overload resolved from forwarded parameter types"
        } else if has_string {
            "same-file overload resolved from literals and declared parameter types"
        } else {
            "same-file overload resolved from numeric literals and declared parameter types"
        },
    })
}

#[test]
fn literal_overload_core() {
    assert_eq!(decimal("0"), Some(Decimal::Integer));
    for number in ["1.0", ".5", "1.", "1e2", "2.1e-3"] {
        assert_eq!(decimal(number), Some(Decimal::Floating));
    }
    for other in ["", "1L", "-1", "1+2", "1_000", "0x2", "012", "1e+", "."] {
        assert_eq!(decimal(other), None);
    }
    assert_eq!(default_type("-1", "int", "double", 10), Some("int"));
    assert_eq!(default_type("11", "int", "double", 10), None);
    assert_eq!(default_type("1e999", "int", "double", 10), None);
}

#[test]
fn literal_overload_string_boundaries() {
    for literal in [r#""""#, r#""x""#, r#""café""#] {
        assert!(plain_string(literal));
    }
    for expression in [
        r#""x" + "y""#,
        r#""a,b""#,
        r#""a)b""#,
        r#"@"raw""#,
        r#""""raw""""#,
        r#""a\"b""#,
        r#""${other}""#,
        r#""unfinished"#,
    ] {
        assert!(!plain_string(expression));
    }
}
