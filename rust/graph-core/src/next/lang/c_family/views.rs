//! Trees live only for the duration of one file's extraction. An ambiguous
//! header can visit both dialects. Namespace detection, the attribute
//! scanner and the declaration walk consume the same probe for each one.
use super::*;
use std::cell::OnceCell;

pub(super) struct Views {
    c: OnceCell<Option<View>>,
    cpp: OnceCell<Option<View>>,
    project: bool,
    raw: bool,
}

pub(super) struct View {
    pub(super) tree: Tree,
    scopes: Option<Vec<generics::Scope>>,
    original: bool,
    directives: Option<Tree>,
}

impl Views {
    pub(super) fn new(project: bool, raw: bool) -> Self {
        Self {
            c: OnceCell::new(),
            cpp: OnceCell::new(),
            project,
            raw,
        }
    }

    pub(super) fn tree(&self, file: &File, cpp: bool) -> Option<&Tree> {
        let slot = if cpp { &self.cpp } else { &self.c };
        slot.get_or_init(|| {
            let projected = cpp
                .then(|| dialect::kernels::project(&file.path, &file.content))
                .flatten();
            let src = projected.as_deref().unwrap_or(&file.content);
            read(
                src,
                cpp,
                (self.project && cpp).then_some(&file.content[..]),
                self.raw && projected.is_none(),
            )
        })
        .as_ref()
        .map(|view| &view.tree)
    }

    pub(super) fn parse(&self, file: &File, cpp: bool) -> Parsed {
        self.tree(file, cpp).map_or_else(
            || parse_timeout(&file.path),
            |tree| parse_tree(file, cpp, tree, TypeOwners::new()),
        )
    }

    pub(super) fn finish(self, file: &mut File, raw: Option<&mut Option<Tree>>) {
        let slot = if file.language == "C++" {
            self.cpp
        } else {
            self.c
        };
        let Some(view) = slot.into_inner().flatten() else {
            return;
        };
        if self.project && file.language == "C" {
            let root = unsafe { ts_tree_root_node(view.tree.0) };
            let names = internal_functions(root, &file.content);
            let includes = literal_includes(&view, &file.content);
            if !includes.is_empty() {
                file.facts.get_or_insert_with(Default::default).c_includes =
                    Some(includes.into_boxed_slice());
            }
            if !names.is_empty() {
                file.facts.get_or_insert_with(Default::default).c_internal =
                    Some(names.into_boxed_slice());
            }
        }
        if let Some(scopes) = view.scopes {
            file.facts.get_or_insert_with(Default::default).scopes = scopes.into();
        }
        if let Some(out) = raw {
            *out = if view.original {
                Some(view.tree)
            } else {
                view.directives
            };
        }
    }
}

pub(super) fn read(src: &[u8], cpp: bool, project: Option<&[u8]>, raw: bool) -> Option<View> {
    let grammar = unsafe {
        if cpp {
            tree_sitter_cpp()
        } else {
            tree_sitter_c()
        }
    };
    let mut parser = Parser::new(grammar);
    let directives = (!cpp).then(|| attributes::directive_source(src)).flatten();
    let mut masked = mask::mask(directives.as_deref().unwrap_or(src), cpp);
    let mut tree = parser.parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    // Type parameters are read on the kernel- and identifier-masked view,
    // before recovery can blank macros. Even an empty answer is conclusive.
    let scopes = project
        .filter(|source| generics::candidates("C++", source).is_some())
        .map(|source| generics::scopes_from_root(root, "C++", source));
    let mut original = raw && masked == src;
    let mut source_tree = None;
    if root.has_error() {
        if masked != src {
            source_tree = Parser::new(grammar).parse(src);
        }
        let directives = source_tree
            .as_ref()
            .map(|tree| (unsafe { ts_tree_root_node(tree.0) }, src));
        let types = macros::type_arguments(root, &masked, grammar, directives);
        if !types.is_empty() {
            macros::apply(&mut masked, &types);
            if let Some(retried) = parser.parse(&masked) {
                // The change reader must still see the original syntax error.
                if original {
                    source_tree = Some(tree);
                    original = false;
                }
                tree = retried;
            }
        }
    }
    Some(View {
        tree,
        scopes,
        original,
        directives: source_tree.filter(|_| raw),
    })
}

// The declaration view masks directives. Reuse the original grammar tree
// when available. Keep unknown configurations as possible paths, but skip
// disabled literal branches. Never expand computed include names.
fn literal_includes(view: &View, src: &[u8]) -> Vec<(usize, String)> {
    if !src.contains(&b'#') {
        return Vec::new();
    }
    let parsed;
    let tree = if view.original {
        &view.tree
    } else if let Some(tree) = &view.directives {
        tree
    } else {
        let Some(tree) = Parser::new(unsafe { tree_sitter_c() }).parse(src) else {
            return Vec::new();
        };
        parsed = tree;
        &parsed
    };
    let mut stack = unsafe { ts_tree_root_node(tree.0) }.children();
    let mut includes = Vec::new();
    while let Some(node) = stack.pop() {
        match node.ty() {
            b"preproc_include" if !node.has_error() => {
                if let Some(path) = node
                    .field(b"path")
                    .filter(|p| matches!(p.ty(), b"string_literal" | b"system_lib_string"))
                {
                    includes.push((line(node), text(path, src).to_owned()));
                }
            }
            b"preproc_if" | b"preproc_elif" | b"preproc_ifdef" | b"preproc_else" => {
                stack.extend(
                    node.children()
                        .into_iter()
                        .filter(|&child| !disabled(node, child, src)),
                );
            }
            _ => {}
        }
    }
    includes.reverse();
    includes
}

// A static prototype also gives a later definition internal linkage.
// Visit file-scope declarations inside conditional branches, never the
// bodies of functions or the parameters of their declarators.
fn internal_functions(root: Node, src: &[u8]) -> Vec<(String, usize)> {
    let mut names = Vec::new();
    let mut stack = root.children();
    while let Some(node) = stack.pop() {
        match node.ty() {
            b"preproc_if" | b"preproc_ifdef" | b"preproc_else" | b"preproc_elif" => {
                stack.extend(node.children())
            }
            b"declaration" | b"function_definition"
                if node.children().into_iter().any(|child| {
                    child.ty() == b"storage_class_specifier" && child.text(src) == b"static"
                }) =>
            {
                for decl in declarators(node) {
                    if let Some((name, true)) =
                        binding(decl, src, node.ty() == b"function_definition")
                    {
                        names.push((name, line(decl)));
                    }
                }
            }
            _ => {}
        }
    }
    names.sort_unstable();
    names.dedup_by(|a, b| a.0 == b.0);
    names
}

// A parameter or local object can hide a file function. Exclude only the
// callee token, so arguments and calls outside its scope remain visible.
pub(super) fn shadowed_calls(root: Node, src: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut excluded = Vec::new();
    let mut pending = root.children();
    while let Some(function) = pending.pop() {
        if function.ty().starts_with(b"preproc_") {
            pending.extend(function.children());
            continue;
        }
        if function.ty() != b"function_definition" {
            continue;
        }
        let Some(body) = function.field(b"body") else {
            continue;
        };
        let mut hidden = std::collections::HashMap::<String, Vec<std::ops::Range<usize>>>::new();
        let mut head = function.field(b"declarator");
        while let Some(decl) = head {
            if let Some(params) = decl.field(b"parameters") {
                for p in params
                    .children()
                    .into_iter()
                    .filter(|p| p.ty() == b"parameter_declaration")
                {
                    for d in declarators(p) {
                        if let Some((name, callable)) = binding(d, src, false) {
                            // A function parameter written without an explicit
                            // pointer is adjusted to one. Its declarator is
                            // not an invocation either.
                            if callable {
                                excluded.push(d.start()..d.end());
                            }
                            hidden
                                .entry(name)
                                .or_default()
                                .push(body.start()..body.end());
                        }
                    }
                }
                break;
            }
            head = decl.field(b"declarator");
        }
        let mut stack = vec![(body, body.end())];
        while let Some((node, end)) = stack.pop() {
            let end = match node.ty() {
                b"compound_statement" | b"for_statement" => node.end(),
                b"declaration" => {
                    for decl in declarators(node) {
                        if let Some((name, false)) = binding(decl, src, false) {
                            // Earlier initializers in this declaration still
                            // see the outer function.
                            let start = if decl.ty() == b"init_declarator" {
                                decl.field(b"declarator").unwrap_or(decl).end()
                            } else {
                                decl.end()
                            };
                            hidden.entry(name).or_default().push(start..end);
                        }
                    }
                    end
                }
                b"call_expression" => {
                    if let Some(name) = node.field(b"function").filter(|n| n.ty() == b"identifier")
                    {
                        if hidden.get(text(name, src)).is_some_and(|ranges| {
                            ranges.iter().any(|span| span.contains(&name.start()))
                        }) {
                            excluded.push(name.start()..name.end());
                        }
                    }
                    end
                }
                _ => end,
            };
            stack.extend(node.children().into_iter().rev().map(|n| (n, end)));
        }
    }
    excluded
}

#[test]
fn builtin_c_shallow_scan_only_parses_possible_collisions() {
    for (source, needed) in [
        (
            "void shut(void) {}\nvoid run(void) { shut(); shut(); }\n",
            false,
        ),
        (
            "void shut(void) {}\nvoid run(void (*shut)(void)) { shut(); }\n",
            true,
        ),
        (
            "void shut(void) {}\nvoid run(void shut(void)) { shut(); }\n",
            true,
        ),
        (
            "void shut(void) {}\nvoid run(void (*p)(void)) { void (*shut)(void) = p; shut(); }\n",
            true,
        ),
    ] {
        let file = File {
            path: "file.c".into(),
            language: "C".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        };
        let views = Views::new(false, false);
        let parsed = super::scan(&file, &views);
        assert!(parsed.entities.iter().any(|e| e.name == "shut"));
        assert_eq!(views.c.get().is_some(), needed, "{source}");
    }
}
