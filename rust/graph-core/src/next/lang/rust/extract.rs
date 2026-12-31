use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

#[path = "generated.rs"]
mod generated;

pub(super) const RUST: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Rust,
        grammar: Grammar::Native(syntax::tree_sitter_rust),
        stages: &RUST_VIEWS,
        prepare: |i| {
            let (bytes, tree) = rust_view(i.src);
            i.prepared(bytes, tree, false, false)
        },
    }),
    true,
)
.with_type_view(|_, src| {
    let (bytes, tree) = rust_view(src);
    tree.or_else(|| syntax::Parser::new(unsafe { syntax::tree_sitter_rust() }).parse(&bytes))
})
.with_tree(|file, tree, _| {
    syntax::lexical::project(file, tree);
    syntax::rust_receivers::project(file, tree);
});

// Plain Rust can use Rattle keywords as names. A successful Rust retry
// recovers declarations but should never emit a second dialect view.
const RUST_VIEWS: Stages = Stages {
    dialect: Some(syntax::DialectPass {
        dialect: syntax::dialect::Dialect::Rattle,
        recover: syntax::rattle::plain_rust,
        declarations: syntax::rattle::declarations,
    }),
    walk: |v, _| syntax::secondary::walk::<syntax::secondary::Rust>(v.root, v.src),
    finish: Some(|v, p| generated::declarations("Rust", v, p)),
    ..Stages::DEFAULT
};

// The declaration grammar is shared, but only the source family's
// selector can enable macro transcription. Bind it before projection.
pub(super) const RATTLE_VIEWS: Stages = Stages {
    finish: Some(|v, p| generated::declarations("Rattle", v, p)),
    ..RUST_VIEWS
};

// rustc parses conditional const bounds and const trait/impl/closure
// modifiers that predate support in the pinned grammar. Project only the
// modifier, keeping newlines and byte offsets. All emitted text still comes
// from the original source. Rattle shares the base mask but not this view.
fn rust_view(src: &[u8]) -> (Vec<u8>, Option<syntax::Tree>) {
    let (mut view, mut tree) = syntax::mask::rust_with_tree(src);
    if !crate::next::use_family("Rust") {
        return (view, tree);
    }
    static MODIFIERS: std::sync::LazyLock<Result<regex::bytes::Regex, regex::Error>> =
        std::sync::LazyLock::new(|| {
            regex::bytes::Regex::new(concat!(
                r"(?-u)(\[\s*const\s*\])\s*(?:[a-zA-Z_]|::)",
                r"|\b(const)\s+(?:(?:unsafe\s+)?(?:impl|trait)\b|(?:move\s+)?\|)"
            ))
        });
    let Ok(modifiers) = &*MODIFIERS else {
        return (view, tree);
    };
    for m in modifiers.captures_iter(src) {
        let Some(token) = m.get(1).or_else(|| m.get(2)) else {
            continue;
        };
        let prefix = src[..token.start()].trim_ascii_end();
        // *const impl Trait is a raw pointer type, not a const impl item.
        if prefix.ends_with(b"*") || prefix.ends_with(b"#") {
            continue;
        }
        for b in &mut view[token.range()] {
            if !b.is_ascii_whitespace() {
                *b = b' ';
                tree = None;
            }
        }
    }
    (view, tree)
}

#[test]
fn conditional_const_bounds_preserve_later_methods_and_original_signatures() {
    let src = br#"pub const trait Convert { fn get(&self) -> usize; }
struct Value;
const impl Convert for Value { fn get(&self) -> usize { 1 } }
impl Value {
    pub const fn apply<F>(f: F) -> usize where F: [const] FnOnce() -> usize {
        f()
    }
    pub const fn later() -> usize { Self::apply(const || 2) }
}
"#;
    let parsed = syntax::parse("lib.rs", "Rust", src);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    assert!(parsed
        .entities
        .iter()
        .any(|e| e.signature.contains("[const] FnOnce")));
    assert!(parsed
        .entities
        .iter()
        .any(|e| e.name.ends_with("later") && e.start_line == 8));
    let plain = b"fn raw() -> *const impl Send { todo!() }\nconst fn helper() {}";
    assert_eq!(rust_view(plain).0, plain);
}
