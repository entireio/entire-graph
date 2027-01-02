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
        #[cfg(test)]
        {
            PROBES.set(PROBES.get() + 1);
            if REFUSE_TREE.get() == Some(cpp) {
                return None;
            }
        }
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

#[cfg(test)]
thread_local! {
    pub(super) static REFUSE_TREE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    pub(super) static PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
