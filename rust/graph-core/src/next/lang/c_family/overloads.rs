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
