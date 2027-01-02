//! Family-owned source views. This module is compiled inside syntax so a
//! backend can use the private tree API without exposing tree handles to
//! the linker. Raw change keys only reuse the original view.
use super::{module_sites, parse_masked, Language, ParseMode, Stages, Tree};
use crate::{
    fallback,
    model::{File, Parsed},
};
use std::{borrow::Cow, ffi::c_void};

mod local_targets;
include!(concat!(env!("OUT_DIR"), "/families.rs"));
pub(super) use c_family::objective_header;
pub(crate) use data::validate_protobuf;
pub(crate) use dotnet::{razor_local_functions, razor_members};
pub(crate) use yaml::validate_yaml;

type Extracted = (Parsed, Option<fallback::components::View>);

// Grammar lookup for change keys, imported views and declaration extraction
// always goes through the same family registration.
#[derive(Clone, Copy)]
enum Grammar {
    Native(unsafe extern "C" fn() -> *const c_void),
    Dialect(fn(&str, bool, bool) -> *const c_void),
}

impl Grammar {
    fn resolve(self, path: &str, flow: bool, tsx: bool) -> *const c_void {
        match self {
            Self::Native(grammar) => unsafe { grammar() },
            Self::Dialect(grammar) => grammar(path, flow, tsx),
        }
    }
}

#[derive(Clone, Copy)]
struct TreeReader {
    language: Language,
    grammar: Grammar,
    stages: &'static Stages,
    prepare: fn(Input<'_, '_>) -> Parsed,
}

impl TreeReader {
    fn read(
        self,
        language: &str,
        path: &str,
        src: &[u8],
        mode: ParseMode,
        keep: Option<&mut Option<Tree>>,
        sql: Option<super::SqlDetected>,
    ) -> Parsed {
        let calls = super::call_sites::Rules::for_language(language);
        if mode == ParseMode::Exclusions
            && !calls.needed(src)
            && !super::import_context::supported(self.language)
        {
            return Parsed::default();
        }
        (self.prepare)(Input {
            reader: self,
            calls,
            path,
            src,
            mode,
            keep,
            sql,
        })
    }
}

struct Input<'a, 'tree> {
    reader: TreeReader,
    calls: super::call_sites::Rules,
    path: &'a str,
    src: &'a [u8],
    mode: ParseMode,
    keep: Option<&'tree mut Option<Tree>>,
    /// What was decided for a SQL file. None reads it by its own evidence.
    sql: Option<super::SqlDetected>,
}

impl<'a> Input<'a, '_> {
    fn prepared(
        self,
        bytes: impl Into<Cow<'a, [u8]>>,
        initial: Option<Tree>,
        flow: bool,
        tsx: bool,
    ) -> Parsed {
        let grammar = self.reader.grammar.resolve(self.path, flow, tsx);
        parse_masked(
            self.path,
            self.src,
            (bytes.into(), initial),
            (
                self.reader.language,
                grammar,
                &Stages {
                    call_policy: self.calls,
                    ..*self.reader.stages
                },
            ),
            0,
            self.mode,
            self.keep,
        )
    }

    fn masked(self, bytes: impl Into<Cow<'a, [u8]>>) -> Parsed {
        self.prepared(bytes, None, false, false)
    }

    fn native(self) -> Parsed {
        let bytes = module_sites::masked(self.reader.language, self.src);
        self.masked(bytes)
    }
}

enum Extract {
    Tree(TreeReader),
    Text(fn(&str, &[u8]) -> Parsed),
    File(fn(&File) -> Parsed),
    Component(fn(&File) -> (Parsed, fallback::components::View)),
    Header {
        declarations: fn(&mut File, bool) -> Parsed,
        raw: fn(&mut File, &mut Option<Tree>) -> Parsed,
        fast: fn(&File) -> Parsed,
    },
}

type TypeView = fn(&str, &[u8]) -> Option<Tree>;
type ScopeMask = fn(&[u8]) -> Vec<u8>;

pub(crate) struct Backend {
    pub(super) type_view: Option<TypeView>,
    pub(super) scope_mask: Option<ScopeMask>,
    extract: Extract,
    pub(crate) scans: bool,
    pub(super) receivers: Option<super::receiver_code::Policy>,
    finish: Option<fn(&mut File, bool)>,
    on_tree: Option<fn(&mut File, &Tree, bool)>,
    fast_tree: bool,
}

impl Backend {
    const fn new(extract: Extract, scans: bool) -> Self {
        Self {
            extract,
            scans,
            type_view: None,
            scope_mask: None,
            finish: None,
            on_tree: None,
            fast_tree: false,
            receivers: None,
        }
    }

    // Alternate views are needed only when the original clean tree was
    // unavailable, or a semantic reader uses a different projection.
    const fn with_type_view(mut self, read: TypeView) -> Self {
        self.type_view = Some(read);
        self
    }

    const fn with_scope_mask(mut self, mask: ScopeMask) -> Self {
        self.scope_mask = Some(mask);
        self
    }

    const fn with_receivers(mut self, policy: super::receiver_code::Policy) -> Self {
        self.receivers = Some(policy);
        self
    }

    const fn with_finish(mut self, finish: fn(&mut File, bool)) -> Self {
        self.finish = Some(finish);
        self
    }

    pub(crate) fn restore_view(&self, file: &mut File, syntax_only: bool) {
        if !syntax_only && matches!(self.extract, Extract::Component(_)) {
            fallback::components::view(file).apply(file);
        }
        self.finish_view(file, syntax_only);
    }

    pub(crate) fn finish_view(&self, file: &mut File, syntax_only: bool) {
        if let Some(finish) = self.finish {
            finish(file, syntax_only);
        }
    }

    // A projection may consume the original tree only within this worker.
    // A mask is eligible only when the backend opts into that exact view.
    const fn with_tree(mut self, hook: fn(&mut File, &Tree, bool)) -> Self {
        self.on_tree = Some(hook);
        self
    }

    // Some cross-file readers also run on the fast profile.
    const fn with_relation_tree(mut self, hook: fn(&mut File, &Tree, bool)) -> Self {
        self.fast_tree = true;
        self.with_tree(hook)
    }

    fn read(&self, f: &File, mode: ParseMode, mut keep: Option<&mut Option<Tree>>) -> Extracted {
        let parsed = match self.extract {
            Extract::Tree(reader) if reader.language == Language::Sql => {
                super::sql_fallback::read(f, |detected, retain| {
                    let keep = keep.as_deref_mut().filter(|_| retain);
                    let sql = Some(detected);
                    reader.read(&f.language, &f.path, &f.content, mode, keep, sql)
                })
            }
            Extract::Tree(reader) => {
                reader.read(&f.language, &f.path, &f.content, mode, keep, None)
            }
            Extract::Text(parse) => parse(&f.path, &f.content),
            Extract::File(parse) => parse(f),
            Extract::Component(parse) => {
                let (parsed, view) = parse(f);
                return (parsed, Some(view));
            }
            Extract::Header { fast, .. } => fast(f),
        };
        (parsed, None)
    }

    pub(crate) fn declarations(
        &self,
        f: &mut File,
        full: bool,
        sites: bool,
        keep: Option<&mut Option<Tree>>,
    ) -> Extracted {
        if let Extract::Header { declarations, .. } = self.extract {
            return (declarations(f, full), None);
        }
        let mode = if sites && super::call_sites::needs_validation(&f.language) {
            ParseMode::Scip
        } else {
            ParseMode::Source
        };
        let project = self.fast_tree
            || full
                && (self.receivers.is_some()
                    || self.on_tree.is_some()
                    || self.type_view.is_some()
                    || super::field_types::supported(f));
        self.read(f, mode, keep.filter(|_| project))
    }

    /// Symbols have their final ids now. Consume this view before returning
    /// from the worker, without putting any tree handle into a result queue.
    pub(crate) fn project(&self, file: &mut File, tree: &Tree, sites: bool) {
        super::desktop_bridge::project(file, tree);
        super::local_bindings::project(file, tree);
        if let Some(policy) = self.receivers {
            super::receiver_code::project(file, tree, policy);
        }
        if let Some(hook) = self.on_tree {
            hook(file, tree, sites);
        }
        // Backends with a separate type view only share an unmasked tree.
        if self.type_view.is_some()
            && super::generics::candidates(&file.language, &file.content).is_some()
        {
            let root = unsafe { super::ts_tree_root_node(tree.0) };
            let scopes = super::generics::scopes_from_root(root, &file.language, &file.content);
            file.facts.get_or_insert_with(Default::default).scopes = scopes.into();
        }
    }

    pub(crate) fn raw(&self, f: &mut File, keep: &mut Option<Tree>) -> Parsed {
        if let Extract::Header { raw, .. } = self.extract {
            return raw(f, keep);
        }
        self.read(f, ParseMode::Raw, Some(keep)).0
    }
}

pub(super) fn grammar_for(
    language: &str,
    path: &str,
    flow: bool,
    tsx: bool,
) -> Option<(Language, *const c_void)> {
    let Extract::Tree(reader) = lookup(language)?.1.extract else {
        return None;
    };
    Some((reader.language, reader.grammar.resolve(path, flow, tsx)))
}

// Embedded readers have no File and cannot run a component or header
// adapter. They still share the owning family's exact source-view rules.
pub(super) fn view(
    path: &str,
    language: &str,
    src: &[u8],
    mode: ParseMode,
    keep: Option<&mut Option<Tree>>,
) -> Option<Parsed> {
    match lookup(language)?.1.extract {
        Extract::Tree(reader) => Some(reader.read(language, path, src, mode, keep, None)),
        Extract::Text(parse) => Some(parse(path, src)),
        _ => None,
    }
}

fn stem(path: &str) -> &str {
    let filename = path.rsplit('/').next().unwrap_or(path);
    filename.rsplit_once('.').map_or(filename, |(base, _)| base)
}

fn document_entity(f: &File, text: &str) -> crate::model::Entity {
    let stem = stem(&f.path);
    let base = if stem.is_empty() {
        f.path.rsplit('/').next().unwrap_or(&f.path)
    } else {
        stem
    };
    fallback::simple(
        "document",
        base,
        &format!("{} document {base}", f.language.to_lowercase()),
        1,
        text.split('\n').count(),
        text,
    )
}

fn document(f: &File) -> Parsed {
    Parsed {
        entities: vec![document_entity(f, &String::from_utf8_lossy(&f.content))],
        ..Parsed::default()
    }
}

fn script(f: &File) -> Parsed {
    fallback::scripts::parse(&f.path, &f.language, &f.content)
}
