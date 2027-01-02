//! Lua module paths, Luau imports and Perl package-qualified calls.
use super::*;
impl Modules<'_> {
    // The receiver pass supplies the package and method evidence for
    // Foo->new(). Keep an independent bare new() in the same body.
    pub(in crate::edges) fn perl_receiver_names(
        &self,
        file: &File,
        offset: usize,
        len: usize,
        names: &mut std::collections::BTreeMap<&str, bool>,
        tokens: &mut scip::Tokens,
    ) {
        let Some(sites) = &file.module_sites else {
            return;
        };
        let calls = &sites.calls;
        let first = calls.partition_point(|c| c.span.start < offset);
        for call in &calls[first..] {
            if call.span.start >= offset + len {
                break;
            }
            if call.span.end > offset + len {
                continue;
            }
            let Some((_, name)) = call.name.rsplit_once('.') else {
                continue;
            };
            let Some(raw) = file
                .content
                .get(call.span.clone())
                .and_then(|s| std::str::from_utf8(s).ok())
            else {
                continue;
            };
            if names.contains_key(name)
                && qualified_name(raw, call).is_none()
                && !tokens.retain_offsets(name, |pos| offset + *pos + name.len() != call.span.end)
            {
                names.remove(name);
            }
        }
    }

    pub(super) fn lua_module(&self, f: &File, spec: &str) -> Option<usize> {
        let lang = f.language.as_str();
        let local = |path: &str| {
            self.local
                .file(path)
                .filter(|&i| self.inv.files[i].language == lang)
        };
        let relative = |s: &str| local(&clean(directory(&f.path), s));
        // Path literals keep their dots. Luau's file resolver also
        // handles its extension precedence and directory initializers.
        if spec.starts_with("./") || spec.starts_with("../") {
            return self
                .local
                .import(&f.path, spec)
                .filter(|&i| self.inv.files[i].language == lang)
                .or_else(|| relative(spec))
                .or_else(|| relative(&format!("{spec}.lua")))
                .or_else(|| relative(&format!("{spec}/init.lua")));
        }
        let path = spec.replace('.', "/");
        for raw in [format!("{path}.lua"), format!("{path}/init.lua")] {
            if let Some(i) = local(&raw).or_else(|| relative(&raw)) {
                return Some(i);
            }
        }
        None
    }
}

type Exports<'a> = HashMap<usize, HashMap<usize, &'a Symbol>>;
impl Modules<'_> {
    pub(super) fn lua_export<'a>(
        &'a self,
        f: &File,
        import: &crate::syntax::module_sites::Import,
        rest: &str,
        lua_exports: &mut Exports<'a>,
    ) -> Option<&'a Symbol> {
        let target = self.import_file(f, import)?;
        let file = &self.inv.files[target];
        let end = file.module_sites.as_ref()?.lua_exports.get(rest)?;
        // Resolve the declaration itself. A field can export a
        // local function under a different name.
        let functions = lua_exports.entry(target).or_insert_with(|| {
            file.symbols
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
                .map(|s| (s.source_end_byte, s))
                .collect::<HashMap<_, _>>()
        });

        functions.get(end).copied()
    }
}

/// The Perl grammar gives the function's exact source span. Foo::bar()
/// and Foo->bar() have the same lookup key, but only the former names a
/// specific package sub. A leading ampersand is invocation syntax.
pub(super) fn qualified_sub<'a>(
    source: &str,
    call: &'a crate::syntax::module_sites::Call,
) -> Option<&'a str> {
    qualified_name(source.get(call.span.clone())?, call)
}

fn qualified_name<'a>(raw: &str, call: &'a crate::syntax::module_sites::Call) -> Option<&'a str> {
    let raw = raw.strip_prefix('&').unwrap_or(raw);
    let (package, member) = raw.rsplit_once("::")?;
    // Main can be implicit, with no package owner on its declarations.
    if package == "main"
        || !package
            .split("::")
            .chain([member])
            .all(|part| !part.is_empty() && part.chars().all(|c| c == '_' || c.is_alphanumeric()))
    {
        return None;
    }
    Some(call.name.strip_prefix('&').unwrap_or(&call.name))
}

#[test]
fn perl_qualified_calls_consume_just_the_explicit_callee() {
    let src = r#"package Local;
sub logit { return 1; }
sub outer {
    Foreign::logit(logit());
    &Other::Audit::logit(2);
    Other::Audit::logit(3);
    Unknown::Base->logit();
    my $ref = \&Local::logit;
}
"#;
    let mut inv = Inventory {
        full: true,
        files: [
            ("caller.pl", src),
            ("audit.pl", "package Other::Audit; sub logit { return 2; }"),
        ]
        .into_iter()
        .map(|(path, body)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: "Perl".into(),
            content: body.as_bytes().to_vec(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let modules = Modules::new(&inv);
    let mut global = ByName::new();
    for s in inv.files.iter().flat_map(|f| &f.symbols) {
        global.entry(&s.name).or_default().push(s);
    }
    let mut resolved = Vec::new();
    let f = inv.files.iter().find(|f| f.path == "caller.pl").unwrap();
    let masked = modules.module_calls(f, &global, src, &mut |r| resolved.push(r.to_id), None);
    assert_eq!(resolved.len(), 2);
    assert!(resolved.iter().all(|id| id.ends_with("Other::Audit.logit")));
    assert_eq!(masked.len(), src.len());
    assert!(!masked.contains("Foreign::logit"));
    assert!(masked.contains("(logit())"));
    assert!(masked.contains("Unknown::Base->logit()"));
    assert!(masked.contains(r"\&Local::logit"));
}
