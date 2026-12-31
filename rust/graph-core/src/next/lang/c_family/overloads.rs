//! C++ exact by-value matches for a single, already selected overload set.
//! Never use a numeric conversion or declaration order as a tie-breaker.
use super::{namespaces, File, Symbol};
use crate::edges::overloads::{decimal, default_type, forwarded_parameter, Decimal, Selection};

fn literal(text: &str) -> Option<&'static str> {
    let text = text.trim();
    if matches!(text, "true" | "false") {
        return Some("bool");
    }
    let number = text.strip_prefix(['+', '-']).unwrap_or(text).trim_start();
    if let Some(core) = number.strip_suffix(['f', 'F']) {
        return (decimal(core)? == Decimal::Floating && core.parse::<f32>().ok()?.is_finite())
            .then_some("float");
    }
    // Unary minus applies after typing the positive literal. A magnitude
    // above int's maximum may require long or long long.
    default_type(number, "int", "double", i32::MAX as u64)
}

fn parameter(text: &str) -> Option<&str> {
    let mut words = text.split_ascii_whitespace();
    let ty = words.next()?;
    if !matches!(ty, "bool" | "int" | "float" | "double") {
        return None;
    }
    if let Some(name) = words.next() {
        if words.next().is_some() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
    }
    Some(ty)
}

// Limit arity pruning to one complete, same-file namespace group. The
// signature reader deliberately accepts only simple fixed parameters.
// Defaults, packs, nested declarators, unknown types with embedded commas
// and independent declarations all keep the original candidate set.
pub(super) fn fixed_arity(symbol: &Symbol) -> Option<u16> {
    let (prefix, tail) = symbol.signature.split_once('(')?;
    if !prefix.trim_end().ends_with(symbol.name.as_str()) {
        return None;
    }
    let (params, _) = tail.split_once(')')?;
    if params.trim().is_empty() {
        return Some(0);
    }
    if !params
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b' ' | b',' | b'&' | b'*' | b':'))
    {
        return None;
    }
    let mut count = 0u16;
    for p in params.split(',') {
        if p.trim().is_empty() || p.trim() == "void" {
            return None;
        }
        count = count.checked_add(1)?;
    }
    Some(count)
}

// In an explicit template-id such as digits<4>(x), ordinary functions
// cannot compete with function templates. Recognize just a single decimal
// template argument and simple non-type int parameters. A second template,
// a specialization, or an unrecognized header keeps the original set.
fn explicit_integer(file: &File, call: &namespaces::Call) -> bool {
    let Some(tail) = file
        .content
        .get(call.at..)
        .and_then(|s| s.strip_prefix(call.name().as_bytes()))
        .and_then(|s| s.trim_ascii_start().strip_prefix(b"<"))
    else {
        return false;
    };
    let tail = tail.trim_ascii_start();
    let digits = tail.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0
        && tail[digits..]
            .trim_ascii_start()
            .strip_prefix(b">")
            .is_some_and(|args| args.trim_ascii_start().starts_with(b"("))
}

fn accepts_integer(file: &File, symbol: &Symbol) -> Option<bool> {
    // wrapper::extend records the underlying declaration line while
    // source_start_byte still points past the enclosing template header.
    if symbol.declaration_line == 0 {
        return Some(false);
    }
    let end = symbol.source_start_byte;
    let before = file.content.get(end.saturating_sub(512)..end)?;
    let start = before.windows(8).rposition(|b| b == b"template")?;
    let rest = std::str::from_utf8(&before[start + 8..]).ok()?;
    let (params, decl) = rest.trim_start().strip_prefix('<')?.split_once('>')?;
    let plain = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b.is_ascii_whitespace() || b == b'_')
    };
    let first = params.split(',').next()?;
    let mut words = first.split_whitespace();
    (plain(decl)
        && plain(first)
        && words.next()? == "int"
        && words.next().is_some()
        && words.next().is_none()
        && !params.contains(['<', '=', '.']))
    .then_some(true)
}

pub(super) fn by_arity<'a>(
    file: &File,
    sites: &namespaces::Sites,
    call: &namespaces::Call,
    group: impl Iterator<Item = &'a Symbol>,
) -> Option<&'a Symbol> {
    let count = call.arity?;
    if sites.cpp_prototypes.contains(call.name()) {
        return None;
    }
    let explicit = explicit_integer(file, call);
    let mut eligible = None;
    for symbol in group {
        if symbol.language != "C++"
            || symbol.kind != "function"
            || symbol.bodyless
            || !symbol.qualified_name.contains('.')
            || symbol.file_path != file.path
            || symbol.source_start_byte >= call.at
            || sites.forwards.contains_key(symbol.qualified_name.as_str())
            || symbol
                .cpp
                .as_ref()
                .is_some_and(|m| !m.definition_name.is_empty())
        {
            return None;
        }
        if fixed_arity(symbol)? == count
            && (!explicit || accepts_integer(file, symbol)?)
            && eligible.replace(symbol).is_some()
        {
            return None;
        }
    }
    eligible
}

pub(super) fn select<'a>(
    file: &File,
    from: &Symbol,
    call: &namespaces::Call,
    group: impl Iterator<Item = &'a Symbol>,
) -> Option<Selection<'a>> {
    if call.construction {
        return None;
    }
    // Start at the grammar's exact callee token. Reading through the first
    // closing parenthesis suffices: nested expressions fail literal().
    let code = file
        .content
        .get(call.at..)?
        .strip_prefix(call.name().as_bytes())?;
    let args = code.trim_ascii_start().strip_prefix(b"(")?;
    let args = args.get(..args.iter().position(|&b| b == b')')?)?;
    let mut forwarded = false;
    let arguments = std::str::from_utf8(args)
        .ok()?
        .split(',')
        .map(|arg| {
            literal(arg).or_else(|| {
                let start = from.source_start_byte;
                let body = std::str::from_utf8(file.content.get(start..call.at)?).ok()?;
                forwarded = true;
                forwarded_parameter(body, body.len(), from, arg.trim(), |param| {
                    let ty = parameter(param)?;
                    Some((param.split_ascii_whitespace().nth(1)?, ty))
                })
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let mut found = None;
    let mut group = group.peekable();
    let owner = &group.peek()?.qualified_name;
    for symbol in group {
        // Member qualifiers, template deduction and out-of-line definitions
        // require more information than the argument types alone.
        if symbol.language != "C++"
            || symbol.kind != "function"
            || symbol.file_path != file.path
            || symbol.source_start_byte >= call.at
            || symbol
                .cpp
                .as_ref()
                .is_some_and(|m| !m.definition_name.is_empty())
            || owner != &symbol.qualified_name
        {
            return None;
        }
        let (prefix, params) = symbol.signature.split_once('(')?;
        if prefix.contains("template") || prefix.contains('<') {
            return None;
        }
        let mut params = params.strip_suffix(')')?.split(',');
        let mut matches = true;
        for arg in &arguments {
            matches &= parameter(params.next()?)? == *arg;
        }
        // Different arities may use default arguments or parameter packs.
        if params.next().is_some() || matches && found.replace(symbol).is_some() {
            return None;
        }
    }
    Some(Selection {
        target: found?,
        reason: if forwarded {
            "C++ parameter types matched one same-file overload"
        } else {
            "C++ literal arguments matched one same-file overload"
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Index, Resolver};
    use crate::edges::modules::Modules;
    use crate::model::{File, Inventory};

    #[test]
    fn cpp_literal_overloads_resolve_each_site_independent_of_order() {
        for (first, second) in [("int", "double"), ("double", "int")] {
            let src = format!(
                "int rate({first} value) {{ return 1; }}\n\
                 int rate({second} value) {{ return 2; }}\n\
                 int run(int x) {{ return rate(1) + rate(1.5) + rate(x); }}\n"
            );
            let mut inv = Inventory {
                full: true,
                files: vec![File {
                    id: "file:probe.cpp".into(),
                    path: "probe.cpp".into(),
                    language: "C++".into(),
                    content: src.as_bytes().to_vec(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let modules = Modules::new(&inv);
            let mut index = Index::new(&inv, &modules.type_imports.cpp);
            index.literal_overloads = true;
            let resolver = Resolver {
                index: &index,
                supers: &Default::default(),
            };
            let symbols = &inv.files[0].symbols;
            let caller = symbols.iter().find(|s| s.name == "run").unwrap();
            let call = |arg: &str| src.find(&format!("rate({arg})")).unwrap();
            let offsets = [call("1"), call("1.5")];
            let rows = resolver.targets(caller, "rate", 0, &offsets);
            let targets: Vec<_> = rows
                .iter()
                .map(|edge| {
                    assert_eq!(edge.resolution, "type_inferred", "{edge:?}");
                    symbols
                        .iter()
                        .find(|s| s.id == edge.to_id)
                        .unwrap()
                        .signature
                        .as_str()
                })
                .collect();
            assert_eq!(targets, ["int rate(int value)", "int rate(double value)"]);
            let unknown = resolver.targets(caller, "rate", 0, &[call("x")]);
            assert!(!unknown.is_empty() && unknown.iter().all(|r| r.resolution == "name_only"));
        }
    }

    #[test]
    fn cpp_forwarded_parameters_in_namespace_overloads() {
        let src = "namespace ledger {
int charge(double n) { return 1; }
int charge(int n) { return 2; }
}
int quote(int price) { return ledger::charge(price); }
int refund(double price) { return ledger::charge(price); }
int shadow(int price) { { double price = 2.0; return ledger::charge(price); } }
int expression(int price) { return ledger::charge(price + 1); }
int converted(float price) { return ledger::charge(price); }
";
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "file:probe.cpp".into(),
                path: "probe.cpp".into(),
                language: "C++".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let modules = Modules::new(&inv);
        let mut index = Index::new(&inv, &modules.type_imports.cpp);
        index.literal_overloads = true;
        let resolver = Resolver {
            index: &index,
            supers: &Default::default(),
        };
        let symbols = &inv.files[0].symbols;
        for (name, target_line) in [
            ("quote", Some(3)),
            ("refund", Some(2)),
            ("shadow", None),
            ("expression", None),
            ("converted", None),
        ] {
            let caller = symbols.iter().find(|s| s.name == name).unwrap();
            let at =
                caller.source_start_byte + src[caller.source_start_byte..].find("charge(").unwrap();
            let rows = resolver.targets(caller, "charge", 0, &[at]);
            assert!(!rows.is_empty(), "{name}");
            if let Some(line) = target_line {
                assert_eq!(rows.len(), 1, "{name}: {rows:?}");
                assert_eq!(rows[0].resolution, "type_inferred");
                assert_eq!(
                    symbols
                        .iter()
                        .find(|s| s.id == rows[0].to_id)
                        .unwrap()
                        .start_line,
                    line
                );
            } else {
                assert!(
                    rows.iter().all(|r| r.resolution == "name_only"),
                    "{name}: {rows:?}"
                );
            }
        }
    }

    #[test]
    fn cpp_namespace_arity_requires_fixed_parameters_and_arguments() {
        let src = r#"namespace sample {
template<class T, class F> int pack(T x, int width, F f) { return f(x) + width; }
template<class T, class F> int pack(T x, F f) { return f(x); }
int shortform(int x) { return pack<int>(x, [](int n){ return n; }); }
int longform(int x) { return pack<int>(x, 2, [x](int n){ return n + x; }); }
int opt(int x, int y = 3) { return x + y; }
int opt(double x) { return (int)x; }
int defaults() { return opt(1); }
int proto(int x, int y = 2);
int proto(int x, int y) { return x + y; }
int proto(double x) { return (int)x; }
int inherited() { return proto(1); }
int log(int x) { return x; }
int log(int x, int y) { return x + y; }
template<class... T> int expand(T... a) { return log(a...); }
int variadic(int x, ...) { return x; }
int variadic(int x, double y) { return x + (int)y; }
int varargs() { return variadic(1); }
template<class... T> int many(T... a) { return sizeof...(a); }
int many(int x, double y) { return x + (int)y; }
int packs() { return many(1, 2); }
int digits(int n) { return n; }
template<int N, typename T> int digits(T n) { return n / N; }
int binary(int n) { return digits<2>(n); }
int ordinary(int n) { return digits(n); }
int multi(int n) { return n; }
template<int N> int multi(int n) { return n / N; }
template<int N> int multi(double n) { return int(n / N); }
int competing(int n) { return multi<3>(n); }
}"#;
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "file:probe.cpp".into(),
                path: "probe.cpp".into(),
                language: "C++".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let modules = Modules::new(&inv);
        let mut index = Index::new(&inv, &modules.type_imports.cpp);
        index.literal_overloads = true;
        let resolver = Resolver {
            index: &index,
            supers: &Default::default(),
        };
        let symbols = &inv.files[0].symbols;
        for (name, target, lines) in [
            ("shortform", "pack", &[3][..]),
            ("longform", "pack", &[2][..]),
            ("defaults", "opt", &[6, 7][..]),
            ("inherited", "proto", &[10, 11][..]),
            ("expand", "log", &[13, 14][..]),
            ("varargs", "variadic", &[16, 17][..]),
            ("packs", "many", &[19, 20][..]),
            ("binary", "digits", &[23][..]),
            ("ordinary", "digits", &[22, 23][..]),
            ("competing", "multi", &[26, 27, 28][..]),
        ] {
            let caller = symbols.iter().find(|s| s.name == name).unwrap();
            let offset = caller.source_start_byte;
            let site =
                offset + src[offset..].find(&format!("return {target}")).unwrap() + "return ".len();
            let rows = resolver.targets(caller, target, 0, &[site]);
            let mut actual: Vec<_> = rows
                .iter()
                .map(|r| {
                    assert_eq!(r.resolution, "name_only");
                    symbols.iter().find(|s| s.id == r.to_id).unwrap().start_line
                })
                .collect();
            actual.sort_unstable();
            assert_eq!(actual, lines, "{name}");
        }
    }

    #[test]
    fn cpp_literal_overloads_reject_unsupported_conversions() {
        for text in [
            "x",
            "1 + 2",
            "0xff",
            "012",
            "2147483648",
            "-2147483648",
            "1L",
            "1U",
            "1f",
        ] {
            assert_eq!(super::literal(text), None, "{text}");
        }
        assert_eq!(super::literal("-1"), Some("int"));
        assert_eq!(super::literal("1e-2"), Some("double"));
        assert_eq!(super::literal("1.5F"), Some("float"));
        assert_eq!(super::parameter("int* value"), None);
        assert_eq!(super::parameter("int &value"), None);
    }
}
