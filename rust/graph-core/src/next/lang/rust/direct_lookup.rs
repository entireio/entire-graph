use super::*;

impl Calls<'_> {
    // A package boundary can disqualify a target, but cannot establish
    // that an otherwise ambiguous name is a call outside any function.
    // For calls in a body we can check each receiver at its actual site.
    pub(super) fn rust_unbound_visible(&self, from: Option<&Symbol>, target: &Symbol) -> bool {
        if !self.source.use_rust_resolver() {
            return true;
        }
        if !self
            .modules
            .rust_visible_package(&self.source.path, &target.file_path)
        {
            return from.is_some() && self.rust_facade_method(target).is_some();
        }
        from.is_some() || !self.rust_hidden_namesake(target)
    }

    // The caller need not depend directly on the package behind
    // `use facade::alias::Type`. Require an actual public crate alias,
    // not merely a path with a matching tail in another package.
    fn rust_facade_method(&self, target: &Symbol) -> Option<()> {
        if target.kind != "method" {
            return None;
        }
        let owner = target
            .qualified_name
            .rsplit_once('.')?
            .0
            .rsplit('.')
            .next()?;
        let binding = self.bindings.get(owner)?;
        let [spec] = binding.raw.as_slice() else {
            return None;
        };
        let mut parts = spec.split("::");
        let facade = parts.next()?;
        let alias = parts.next()?;
        if parts.next()? != owner || parts.next().is_some() {
            return None;
        }
        let root = self.modules.rust_module(&self.source.path, facade)?;
        let path = self.modules.path(root);
        if !self.modules.rust_visible_package(&self.source.path, path) {
            return None;
        }
        let file = self.modules.rust_files().find(|f| f.path == path)?;
        let (package, _) = self.modules.rust_place(&target.file_path)?;
        let source = std::str::from_utf8(&file.content).ok()?;
        re!(r"(?m)^\s*pub\s+extern\s+crate\s+(\w+)\s+as\s+(\w+)\s*;")
            .captures_iter(source)
            .any(|c| {
                &c[2] == alias && self.modules.rust_crate(path, &c[1]).as_deref() == Some(&package)
            })
            .then_some(())
    }

    fn rust_hidden_namesake(&self, target: &Symbol) -> bool {
        self.global
            .get(target.name.as_str())
            .into_iter()
            .flatten()
            .any(|other| {
                other.id != target.id
                    && other.language == "Rust"
                    && !other.local
                    && other.kind != "macro"
                    && self.direct_candidate(other)
                    && !self
                        .modules
                        .rust_visible_package(&self.source.path, &other.file_path)
            })
    }

    /// Bare-name resolution groups a caller's sites by spelling. In an
    /// evaluated macro operand the tree may already have selected a different
    /// associated function or a tuple variant. Remove only those occurrences,
    /// preserving other calls of the same name and their measured positions.
    pub(super) fn rust_direct_sites(
        &self,
        block: &str,
        offset: usize,
        name: &str,
        target: &Relation,
        tokens: &mut scip::Tokens,
        modules: &BTreeMap<usize, &str>,
    ) -> bool {
        if !self.source.use_rust_resolver() {
            return true;
        }
        let narrowed = (target.resolution == "name_only")
            .then(|| {
                self.global
                    .get(name)?
                    .iter()
                    .copied()
                    .find(|s| s.id == target.to_id)
            })
            .flatten()
            .filter(|s| {
                s.file_path != self.source.path
                    && (!self
                        .modules
                        .rust_visible_package(&self.source.path, &s.file_path)
                        || self.rust_hidden_namesake(s))
            });
        tokens.retain_offsets(name, |&pos| {
            let at = offset + pos;
            if self.source.content.get(at..at + name.len()) != Some(name.as_bytes()) {
                return true;
            }
            if self.rust_nonlocal_at(at) {
                return false;
            }
            let before = block[..pos].trim_end();
            if let Some(candidate) = narrowed {
                // A glob can supply a bare function or a type for Type::make,
                // never a free function for iter.collect() or a method on
                // another type for String::default().
                // Rust strings can contain unescaped newlines. A printed
                // declaration such as "34-fn main() {" is not a call.
                if candidate.kind == "function"
                    && (before.ends_with('.')
                        || before.strip_suffix("fn").is_some_and(|prefix| {
                            !prefix.ends_with(|c: char| c.is_alphanumeric() || c == '_')
                        }))
                {
                    return false;
                }
                let spelled = before.strip_suffix("::").and_then(|p| {
                    p.trim_end()
                        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                });
                if candidate.kind != "method"
                    && spelled.is_some_and(|s| s.starts_with(char::is_uppercase))
                {
                    return false;
                }
                if candidate.kind == "method" {
                    let owner = candidate
                        .qualified_name
                        .rsplit_once('.')
                        .and_then(|(path, _)| path.rsplit('.').next());
                    if (owner.is_none() || spelled != owner)
                        && !self
                            .rust_selected_factory_at(at)
                            .is_some_and(|to| to.id == candidate.id)
                    {
                        return false;
                    }
                }
            }
            let Some(prefix) = before.strip_suffix("::") else {
                return true;
            };
            // A module-qualified call does not also use a same-named
            // function imported for unqualified calls elsewhere.
            if let Some(selected) = modules.get(&pos) {
                return *selected == target.to_id && self.rust_selected_factory_at(at).is_none();
            }
            // A primitive's associated function cannot be the bare free
            // function imported under the same name. A module alias, local
            // item, or longer path can still use the primitive's spelling.
            if self.bindings.contains_key(name) {
                if let Some((head, start)) = primitive(prefix) {
                    if !self.bindings.contains_key(head)
                        && !self.rust_scope_declares(&self.source.path, head, offset + start)
                        && self
                            .global
                            .get(name)
                            .into_iter()
                            .flatten()
                            .any(|s| s.id == target.to_id && s.kind == "function")
                    {
                        return false;
                    }
                }
            }
            if self.rust_variant_at(at) {
                return false;
            }
            self.rust_selected_factory_at(at)
                .is_none_or(|to| to.name != name || to.id == target.to_id)
        })
    }
}

fn primitive(prefix: &str) -> Option<(&str, usize)> {
    let prefix = prefix.trim_end();
    let head = prefix
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next()?;
    let start = prefix.len() - head.len();
    let before = prefix[..start].trim_end();
    if before.ends_with("::") || before.ends_with("r#") {
        return None;
    }
    matches!(
        head,
        "f32"
            | "f64"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "bool"
            | "char"
            | "str"
    )
    .then_some((head, start))
}

#[test]
fn macro_factories_and_variants_exclude_only_their_own_fallback_sites() {
    let src = r#"
        #[derive(Debug, PartialEq)]
        pub enum Count { Lines(u64) }
        impl Count { pub fn from(s: &str) -> Option<Self> { None } }
        pub struct Strategy;
        impl Strategy { pub fn from(s: &str) -> Option<Self> { None } }
        pub struct Lines(pub u64);
        fn qualified() {
            assert_eq!(Count::from("1").unwrap(), Count::Lines(1));
        }
        fn mixed() {
            assert_eq!(Count::from("1").unwrap(), Count::Lines(1));
            let _ = Strategy::from("x");
            let _ = Lines(2);
        }
    "#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            path: "src/lib.rs".into(),
            id: "file:src/lib.rs".into(),
            language: "Rust".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                edges.push((r.from_id, r.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let has = |caller: &str, target: &str| {
        edges
            .iter()
            .any(|(from, to)| from.ends_with(caller) && to.ends_with(target))
    };
    for caller in [":qualified", ":mixed"] {
        assert!(has(caller, ":Count.from"), "{edges:?}");
        assert_eq!(
            has(caller, ":Strategy.from"),
            caller == ":mixed",
            "{edges:?}"
        );
        assert_eq!(has(caller, ":Lines"), caller == ":mixed", "{edges:?}");
    }
}

#[test]
fn parameter_calls_and_standard_paths_do_not_use_bare_namesakes() {
    let src = r#"
        fn take() {}
        fn visit() {}
        fn parameter(mut visit: impl FnMut()) { visit(); }
        fn library(p: &mut usize) { let _ = std::mem::take(p); }
        fn both(p: &mut usize) { let _ = std::mem::take(p); take(); visit(); }
    "#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            path: "src/lib.rs".into(),
            id: "file:src/lib.rs".into(),
            language: "Rust".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS"
                && (r.to_id.ends_with(":take") || r.to_id.ends_with(":visit"))
                && r.target_kind == "symbol"
            {
                edges.push((r.from_id, r.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(edges.len(), 2, "{edges:?}");
    assert!(
        edges.iter().all(|(from, _)| from.ends_with(":both")),
        "{edges:?}"
    );
}

#[test]
fn glob_import_does_not_redirect_qualified_standard_calls() {
    let files = [
        ("src/lib.rs","mod bytes; use crate::bytes::*; fn invoke(p: &mut u32) { std::mem::take(p); } fn local() { take(); }"),
        ("src/bytes.rs","pub fn take() {}"),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, src)| crate::model::File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Rust".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut callers = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && r.to_id.ends_with(":take") && r.target_kind == "symbol" {
                callers.push(r.from_id);
            }
        },
        None,
    );
    assert!(inv.failures.is_empty());
    assert_eq!(callers.len(), 1, "{callers:?}");
    assert!(callers[0].ends_with(":local"), "{callers:?}");
}

#[test]
fn primitive_associated_calls_leave_module_aliases_and_bare_sites_intact() {
    let files = [
        ("src/lib.rs", "mod a;\nmod b;\nmod calls;\nmod alias;"),
        ("src/a.rs", "pub fn from_bits(v: u64) -> u64 { v }"),
        ("src/b.rs", "pub fn from_bits(v: u64) -> u64 { v + 1 }"),
        (
            "src/calls.rs",
            r#"
use crate::b::from_bits;
pub fn primitive(v: u64) -> f64 { f64::from_bits(v) }
pub fn bare(v: u64) -> u64 { from_bits(v) }
pub fn mixed(v: u64) -> u64 { let _ = f64::from_bits(v); from_bits(v) }
"#,
        ),
        (
            "src/alias.rs",
            r#"
use crate::a as f64;
use crate::b::from_bits;
pub fn renamed(v: u64) -> u64 { f64::from_bits(v) }
pub fn direct(v: u64) -> u64 { from_bits(v) }
"#,
        ),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, source)| crate::model::File {
                path: path.into(),
                id: format!("file:{path}"),
                language: "Rust".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS" && edge.to_id.ends_with(":function:from_bits") {
                calls.push((edge.from_id, edge.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls.len(), 4, "{calls:?}");
    for (caller, module) in [
        ("bare", "b"),
        ("mixed", "b"),
        ("renamed", "a"),
        ("direct", "b"),
    ] {
        let to = format!("src/{module}.rs:function:from_bits");
        assert!(
            calls
                .iter()
                .any(|(from, target)| from.ends_with(caller) && target.ends_with(&to)),
            "{caller} → {to}: {calls:?}"
        );
    }
}

#[test]
fn rustc_workspace_namesakes_do_not_bind_variants_or_prelude_calls() {
    // rustc MIR constructs Expr::FString, calls <Parser as Default>::default
    // and std::mem::drop. Iterator::collect does not call local::collect.
    let files = [
        ("Cargo.toml", "[workspace]\nmembers=[\"app\",\"other\"]\n"),
        (
            "app/Cargo.toml",
            "[package]\nname=\"app\"\nversion=\"0.1.0\"\n",
        ),
        (
            "other/Cargo.toml",
            "[package]\nname=\"other\"\nversion=\"0.1.0\"\n",
        ),
        (
            "app/src/lib.rs",
            r#"
            mod local;
            use local::*;
            pub enum Expr { FString(u32) }
            #[derive(Default)]
            pub struct Parser(pub u32);
            pub fn run(e: Expr) -> u32 { match e { Expr::FString(x) => x } }
            pub fn build() -> Expr { Expr::FString(1) }
            pub fn parse() -> Parser { Parser::default() }
            pub fn release(s: String) { drop(s) }
            pub fn create() -> local::Tree { local::Tree::root() }
            pub fn items() -> Vec<u8> { (0..3).collect::<Vec<_>>() }
            pub fn bare() { collect() }
            pub fn wrap() -> FString { FString(1) }
            pub fn visible() -> Tree { Tree::root() }
            pub fn excerpt() -> &'static str { "\
33-
34-fn main() {
}" }
        "#,
        ),
        (
            "app/src/local.rs",
            r#"
            pub fn collect() {}
            pub fn main() {}
            pub struct FString(pub u32);
            pub struct Float;
            impl Float { pub fn default() -> Self { Self } pub fn drop() {} }
            pub struct Tree;
            impl Tree { pub fn root() -> Self { Self } }
        "#,
        ),
        (
            "other/src/lib.rs",
            r#"
            pub fn collect() {}
            pub fn main() {}
            pub struct FString(pub u32);
            pub struct Digit;
            impl Digit {
                pub fn default() -> Self { Self }
                pub fn drop() {}
                pub fn root() -> Self { Self }
            }
        "#,
        ),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, source)| crate::model::File {
                path: path.into(),
                id: format!("file:{path}"),
                language: if path.ends_with(".rs") {
                    "Rust"
                } else {
                    "TOML"
                }
                .into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if matches!(edge.kind.as_str(), "CALLS" | "CONSTRUCTS")
                && edge.from_id.contains("app/src/lib.rs:function:")
            {
                calls.push(edge);
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    // Raw observers see the direct and receiver passes. The writer keeps
    // the first contribution for each (caller, target, relation) tuple.
    let mut seen = std::collections::BTreeSet::new();
    calls.retain(|c| seen.insert((c.from_id.clone(), c.to_id.clone(), c.kind.clone())));
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert!(
        calls.iter().any(|c| c.resolution == "name_only"
            && c.from_id.ends_with(":visible")
            && c.to_id.ends_with("app/src/local.rs:method:Tree.root")),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c.from_id.ends_with(":wrap")
            && c.to_id.ends_with("app/src/local.rs:struct:FString")),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c.to_id.ends_with("app/src/local.rs:method:Tree.root")
                && c.resolution == "import_resolved"),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c.from_id.ends_with(":bare")
            && c.to_id.ends_with("app/src/local.rs:function:collect")),
        "{calls:?}"
    );
}

#[test]
fn rustc_associated_function_through_public_extern_crate() {
    let files = [
        ("Cargo.toml", "[workspace]\nmembers=[\"app\",\"facade\",\"matcher\",\"other\"]\n"),
        ("other/Cargo.toml", "[package]\nname=\"other\"\n"),
        ("other/src/lib.rs", "pub struct Other; impl Other {pub fn pair() {}}"),
        (
            "app/Cargo.toml",
            "[package]\nname=\"app\"\n[dependencies]\nfacade={ path=\"../facade\" }\n",
        ),
        (
            "facade/Cargo.toml",
            "[package]\nname=\"facade\"\n[dependencies]\nmatcher={ path=\"../matcher\" }\n",
        ),
        ("matcher/Cargo.toml", "[package]\nname=\"matcher\"\n"),
        (
            "matcher/src/lib.rs",
            "pub struct End;\nimpl End { pub fn byte(_:u8) -> Self { Self } pub fn pair() -> Self { Self } }",
        ),
        ("facade/src/lib.rs", "pub extern crate matcher as matches;"),
        (
            "app/src/lib.rs",
            "use facade::matches::End;\npub fn run() { End::byte(0); End::pair(); }",
        ),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, source)| crate::model::File {
                path: path.into(),
                id: format!("file:{path}"),
                language: if path.ends_with(".rs") {
                    "Rust"
                } else {
                    "TOML"
                }
                .into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS" && edge.from_id.ends_with(":run") {
                calls.push(edge)
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for target in ["End.byte", "End.pair"] {
        assert!(
            calls.iter().any(|c| {
                c.to_id
                    .ends_with(&format!("matcher/src/lib.rs:method:{target}"))
                    && c.resolution == "name_only"
                    && c.confidence == 0.68
            }),
            "{calls:?}"
        );
    }
    assert!(!calls.iter().any(|c| c.to_id.ends_with("Other.pair")));
}
