use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
use crate::syntax::receiver_code::Policy;

pub(super) const PHP: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Php,
        grammar: Grammar::Native(syntax::tree_sitter_php),
        stages: &Stages {
            nodes: &syntax::extra::php::PHP,
            ..PHP_STAGES
        },
        prepare: |i| {
            let bytes = syntax::mask::php(i.src);
            i.masked(bytes)
        },
    }),
    true,
)
.with_scope_mask(syntax::mask::php)
.with_tree(syntax::php_scopes::project)
.with_receivers(Policy {
    name: Some(b"name"),
    mask: Some(|_, src| syntax::mask::php(src)),
    php_strings: true,
    ..Policy::new(|n| {
        matches!(
            n.ty(),
            b"member_call_expression"
                | b"nullsafe_member_call_expression"
                | b"scoped_call_expression"
        )
        .then_some(n)
    })
});
pub(super) const BLADE: Backend = Backend::new(Extract::File(super::document), false);

const PHP_STAGES: Stages = Stages {
    project_mask: true,
    redact: true,
    finish: Some(|v, parsed| {
        parsed.namespace_sites = Some(Box::new(syntax::namespaces::php(
            v.root,
            v.src,
            Some(&mut parsed.entities),
        )));
    }),
    source_order: |entities| entities.iter().any(|entity| entity.kind == "namespace"),
    ..Stages::DEFAULT
};

#[test]
fn declaration_projection_preserves_php_mask_but_raw_keys_use_original_bytes() {
    let mut file = crate::model::File {
        path: "src/State.php".into(),
        language: "PHP".into(),
        content: b"<?php enum State { case Ready; public const int Limit = 1; public function run() { $this->work(); } }".to_vec(),
        ..Default::default()
    };
    assert_ne!(syntax::mask::php(&file.content), file.content);
    let mut tree = None;
    PHP.raw(&mut file, &mut tree);
    assert!(tree.is_none());
    let independent = syntax::receiver_code::read(&file);
    assert!(independent.is_some());
    PHP.declarations(&mut file, true, false, Some(&mut tree));
    let Some(tree) = tree else {
        panic!("missing PHP declaration tree")
    };
    PHP.project(&mut file, &tree, false);
    assert!(file.facts.as_ref().is_some_and(|f| f.receivers.is_some()));
    assert_eq!(syntax::receiver_code::read(&file), independent);
}

#[test]
fn phase1_php_method_case_and_interpolation_match_php_dispatch() {
    use crate::model::{File, Inventory};

    // PHP 8.2 returns each target's __METHOD__. Where the same endpoint
    // is called twice the graph retains the first call's spelling.
    let src = br#"<?php
trait Shared {
    public function helper() { return __METHOD__; }
    public function aliasMsg() { return "{$this->helper()}"; }
}
class Writer {
    public function renderText() { return __METHOD__; }
    public static function VALUE() { return __METHOD__; }
    public static function nested() { return self::value(); }
    public function wrap() { return __METHOD__; }
    public function direct() { return "{$this->wrap()}"; }
    public function lower() { return $this->rendertext(); }
}
class Sub extends Writer {
    use Shared;
    public function inheritedMsg() { return "{$this->wrap()}"; }
    public function inherited() { return $this->renderTEXT(); }
}
class Loader {
    public function load(): Writer { return new Writer(); }
}
class Runner {
    private Writer $writer;
    public function __construct() { $this->writer = new Writer(); }
    public function typedProp() { return $this->writer->renderTEXT(); }
    public function typedArg(Writer $w) { return $w->renderTEXT(); }
    public function local() {
        $w = new Writer();
        return $w->renderTEXT();
    }
    public function child() {
        $w = new Sub();
        return $w->renderTEXT();
    }
    public function other() { return Writer::Value(); }
    public function repeated() { return Writer::Value() . Writer::VALUE(); }
    public function loadChild() {
        $reader = new Loader();
        $writer = $reader->load();
        return $writer->renderTEXT();
    }
}
$writer = new Writer();
$writer->renderTEXT();
"#;
    let mut inv = Inventory {
        key: "repo".into(),
        full: true,
        files: vec![File {
            path: "a.php".into(),
            id: "repo:file:a.php".into(),
            language: "PHP".into(),
            content: src.to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" {
                calls.push(r);
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for (from, to, detail, confidence) in [
        ("Shared.aliasMsg", "Shared.helper", "this.helper", 0.90),
        ("Writer.nested", "Writer.VALUE", "self::value", 0.90),
        ("Writer.direct", "Writer.wrap", "this.wrap", 0.90),
        ("Writer.lower", "Writer.renderText", "this.rendertext", 0.90),
        ("Sub.inheritedMsg", "Writer.wrap", "this.wrap", 0.82),
        (
            "Sub.inherited",
            "Writer.renderText",
            "this.renderTEXT",
            0.82,
        ),
        (
            "Runner.typedProp",
            "Writer.renderText",
            "this->writer->renderTEXT",
            0.80,
        ),
        ("Runner.typedArg", "Writer.renderText", "w.renderTEXT", 0.83),
        ("Runner.local", "Writer.renderText", "w.renderTEXT", 0.85),
        ("Runner.child", "Writer.renderText", "w.renderTEXT", 0.82),
        ("Runner.other", "Writer.VALUE", "Writer::Value", 0.82),
        ("Runner.repeated", "Writer.VALUE", "Writer::Value", 0.82),
        (
            "Runner.loadChild",
            "Writer.renderText",
            "writer.renderTEXT",
            0.82,
        ),
        ("a.php", "Writer.renderText", "writer.renderTEXT", 0.80),
    ] {
        // Linkers propose candidates before first-edge deduplication.
        let r = calls
            .iter()
            .find(|r| r.from_id.ends_with(from) && r.to_id.ends_with(to))
            .unwrap_or_else(|| panic!("missing {from} -> {to}"));
        assert_eq!(r.resolution, "type_inferred");
        assert_eq!(r.confidence, confidence);
        assert_eq!(r.evidence[0].detail, detail);
    }
}

#[test]
fn phase1_blade_compiler_keeps_a_template_with_one_long_css_line() {
    use crate::model::{File, Inventory};

    let css = "h1{color:red}".repeat(500);
    let src = format!("<style>\n{css}\n</style>\n@yield('body')\n");
    let mut inv = Inventory {
        full: true,
        key: "repo".into(),
        files: vec![File {
            path: "example.blade.php".into(),
            id: "repo:file:example.blade.php".into(),
            language: "Blade".into(),
            content: src.into_bytes().into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty());
    let f = &inv.files[0];
    let doc = f
        .symbols
        .iter()
        .find(|s| s.kind == "document")
        .expect("Blade document");
    assert_eq!(doc.qualified_name, "example.blade");
    assert_eq!(doc.start_line, 1);
}
