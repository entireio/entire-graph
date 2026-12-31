//! Only direct declarations contribute to a PHP class or method. In
//! particular, closures and anonymous classes have their own declarations.
use super::{receiver_tree, ts_tree_root_node, Diagnostic, File, Node};
use std::collections::HashMap;

// Keep only the source ranges, with a separate marker for the synthetic
// constructor terminator. Scope consumers borrow the immutable source.
#[derive(Default)]
pub(crate) struct Facts {
    interpolations: HashMap<usize, Vec<Span>>,
    classes: HashMap<usize, Class>,
    docs: HashMap<usize, Vec<Span>>,
}

type Span = std::ops::Range<usize>;

pub(crate) fn project(file: &mut File, tree: &super::Tree, _: bool) {
    let Ok(source) = std::str::from_utf8(&file.content) else {
        return;
    };
    if needs_scopes(source) {
        let facts = Facts::from_root(source, unsafe { ts_tree_root_node(tree.0) });
        file.project(crate::next::Projection::Php(Box::new(facts)));
    }
}

pub(crate) fn needs_scopes(source: &str) -> bool {
    static RE: std::sync::LazyLock<crate::next::pattern::Regex> = std::sync::LazyLock::new(|| {
        crate::next::pattern::Regex::new(r"(?i)\b(?:use\b|new\s+class\b)")
    });
    source.contains("/**")
        || RE.is_match(source)
        || (crate::next::use_family("PHP") && source.contains("{$this->"))
}

#[derive(Default)]
pub(crate) struct Scopes<'a> {
    pub(crate) interpolations: HashMap<usize, Vec<Span>>,
    pub(crate) classes: HashMap<usize, Class<&'a str, &'a str>>,
    pub(crate) docs: HashMap<usize, Vec<&'a str>>,
}

#[derive(Default)]
pub(crate) struct Class<P = Option<Span>, T = Span> {
    pub(crate) properties: Vec<P>,
    pub(crate) traits: Vec<T>,
}

fn adjacent(source: &str, previous: Option<Node>, decl: Node) -> Option<Span> {
    let prev = previous?;
    if prev.ty() != b"comment" || !source[prev.end()..decl.start()].trim().is_empty() {
        return None;
    }
    let text = &source[prev.start()..prev.end()];
    text.starts_with("/**").then_some(prev.start()..prev.end())
}

// Descend through statement containers, never into a nested declaration
// or an expression such as a closure, arrow function or anonymous class.
fn statements(source: &str, body: Node, mut visit: impl FnMut(Node, Option<Span>)) {
    let mut pending = vec![body];
    while let Some(parent) = pending.pop() {
        let mut previous = None;
        let mut children = vec![];
        for stmt in parent.children() {
            if matches!(stmt.ty(), b"expression_statement" | b"foreach_statement") {
                visit(stmt, adjacent(source, previous, stmt));
            }
            if stmt.ty() != b"expression_statement"
                && (stmt.ty().ends_with(b"_statement")
                    || stmt.ty().ends_with(b"_clause")
                    || stmt.ty() == b"switch_block")
            {
                children.push(stmt);
            }
            previous = Some(stmt);
        }
        pending.extend(children.into_iter().rev());
    }
}

// PHP evaluates braced expressions in double-quoted strings. Only a
// literal $this and a named method belong to the surrounding method.
// Keep argument text and string examples out of the receiver scanner.
fn interpolations(body: Node, source: &str) -> Vec<std::ops::Range<usize>> {
    let mut heads = Vec::new();
    let mut pending = vec![body];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"anonymous_function_creation_expression"
            | b"anonymous_function"
            | b"arrow_function"
            | b"object_creation_expression"
            | b"class_declaration"
            | b"function_definition"
            | b"method_declaration" => continue,
            b"encapsed_string" => {
                if !n.has_error() {
                    for call in n.children() {
                        if call.ty() == b"member_call_expression"
                            && call
                                .field(b"object")
                                .is_some_and(|o| &source[o.start()..o.end()] == "$this")
                            && call.field(b"name").is_some_and(|name| name.ty() == b"name")
                        {
                            if let Some(args) = call.field(b"arguments") {
                                heads.push(call.start()..args.start() + 1);
                            }
                        }
                    }
                }
            }
            _ => pending.extend(n.children()),
        }
    }
    heads
}

fn inline_var(source: &str, stmt: Node, doc: &str) -> bool {
    let Some(variable) = doc
        .split_once("@var")
        .and_then(|(_, tag)| tag.split_whitespace().nth(1))
    else {
        return false;
    };
    let variable = variable.trim_end_matches("*/");
    if !variable.starts_with('$') {
        return false;
    }
    let text = &source[stmt.start()..stmt.end()];
    let split = |c: char| c != '$' && c != '_' && !c.is_alphanumeric();
    if stmt.ty() == b"foreach_statement" {
        let header = &source[stmt.start()..stmt.field(b"body").map_or(stmt.end(), |n| n.start())];
        header
            .split(split)
            .skip_while(|&word| !word.eq_ignore_ascii_case("as"))
            .any(|word| word == variable)
    } else {
        text.split(split).next() == Some(variable)
    }
}

impl<'a> Scopes<'a> {
    pub(crate) fn new(
        file: &File,
        source: &'a str,
        budget: Option<&(u64, String)>,
    ) -> Result<Self, Diagnostic> {
        if crate::syntax::default_budget(budget) && source.as_bytes() == file.content {
            if let Some(crate::next::Projection::Php(facts)) = file.projection() {
                return Ok(facts.borrow(source));
            }
        }
        let tree = receiver_tree(file, source, budget)?;
        Ok(Facts::from_root(source, unsafe { ts_tree_root_node(tree.0) }).borrow(source))
    }
}

impl Facts {
    fn borrow<'a>(&self, source: &'a str) -> Scopes<'a> {
        let text = |span: &Span| &source[span.clone()];
        Scopes {
            interpolations: self.interpolations.clone(),
            classes: self
                .classes
                .iter()
                .map(|(&start, class)| {
                    (
                        start,
                        Class {
                            properties: class
                                .properties
                                .iter()
                                .map(|s| s.as_ref().map_or("}", text))
                                .collect(),
                            traits: class.traits.iter().map(text).collect(),
                        },
                    )
                })
                .collect(),
            docs: self
                .docs
                .iter()
                .map(|(&start, docs)| (start, docs.iter().map(text).collect()))
                .collect(),
        }
    }

    fn from_root(source: &str, root: Node) -> Self {
        let mut result = Self::default();
        let mut pending = vec![root];
        while let Some(parent) = pending.pop() {
            let mut previous = None;
            for decl in parent.children() {
                let doc = adjacent(source, previous, decl);
                previous = Some(decl);
                match decl.ty() {
                    b"class_declaration" | b"trait_declaration" | b"enum_declaration" => {
                        let Some(body) = decl.field(b"body") else {
                            continue;
                        };
                        pending.push(body);
                        let class = result.classes.entry(decl.start()).or_default();
                        let mut prev = None;
                        for member in body.children() {
                            match member.ty() {
                                b"use_declaration" => {
                                    class.traits.push(member.start()..member.end())
                                }
                                b"property_declaration" => {
                                    let start = if adjacent(source, prev, member).is_some() {
                                        prev.map_or(member.start(), Node::start)
                                    } else {
                                        member.start()
                                    };
                                    class.properties.push(Some(start..member.end()));
                                }
                                b"method_declaration"
                                    if member.field(b"name").is_some_and(|n| {
                                        n.text(source.as_bytes()) == b"__construct"
                                    }) =>
                                {
                                    // Preserve promoted constructor parameters and
                                    // direct assignments, not nested class bodies.
                                    if let Some(body) = member.field(b"body") {
                                        class
                                            .properties
                                            .push(Some(member.start()..body.start() + 1));
                                        statements(source, body, |stmt, _| {
                                            let assignment = &source[stmt.start()..stmt.end()];
                                            if assignment.starts_with("$this")
                                                && !assignment.contains('{')
                                            {
                                                class
                                                    .properties
                                                    .push(Some(stmt.start()..stmt.end()));
                                            }
                                        });
                                        class.properties.push(None);
                                    }
                                }
                                _ => {}
                            }
                            prev = Some(member);
                        }
                    }
                    b"function_definition" | b"method_declaration" => {
                        if let Some(doc) = doc {
                            result.docs.entry(decl.start()).or_default().push(doc);
                        }
                        let Some(body) = decl.field(b"body") else {
                            continue;
                        };
                        if decl.ty() == b"method_declaration"
                            && crate::next::use_family("PHP")
                            && source[body.start()..body.end()].contains("{$this->")
                            && !decl.children().iter().any(|n| n.ty() == b"static_modifier")
                        {
                            let heads = interpolations(body, source);
                            if !heads.is_empty() {
                                result.interpolations.insert(decl.start(), heads);
                            }
                        }
                        statements(source, body, |stmt, doc| {
                            if let Some(doc) =
                                doc.filter(|doc| inline_var(source, stmt, &source[doc.clone()]))
                            {
                                result.docs.entry(decl.start()).or_default().push(doc);
                            }
                        });
                    }
                    // Guarded polyfills may be nested in any control-flow
                    // statement. Keep declaration and closure boundaries.
                    b"anonymous_function_creation_expression"
                    | b"arrow_function"
                    | b"object_creation_expression" => {}
                    _ => pending.push(decl),
                }
            }
        }
        result
    }
}

#[test]
fn php_encapsed_calls_exclude_literals_and_nested_functions() {
    let source = r#"<?php
class Example {
    public function live() {
        $one = '{$this->literal()}';
        $two = "{\$this->escaped()}";
        $nested = fn() => "{$this->nested()}";
        return "<?php /**PATH {$this->path()} ENDPATH**/ ?>";
    }
    public static function skipped() {return "{$this->invalid()}";}
}
"#;
    let file = File {
        path: "Example.php".into(),
        language: "PHP".into(),
        content: source.as_bytes().to_vec().into(),
        ..Default::default()
    };
    let scopes = Scopes::new(&file, source, None).expect("PHP syntax");
    let heads: Vec<_> = scopes
        .interpolations
        .values()
        .flatten()
        .map(|r| &source[r.clone()])
        .collect();
    assert_eq!(heads, ["$this->path("]);
}
