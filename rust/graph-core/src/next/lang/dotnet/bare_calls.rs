//! File-local C# facts collected during the declaration walk. A name in the
//! text scan is not necessarily an invocation, e.g. `new Widget()` or `[Tag()]`.
use super::{lexical, Node};
use crate::model::Symbol;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Facts {
    pub unreadable: bool,
    pub escaped_types: bool,
    pub escaped_identifiers: bool,
    pub headers: Vec<Header>,
    pub local_static: bool,
    pub global_statics: Vec<String>,
    pub aliases: Vec<String>,
    // In preorder, keyed by the expression's start (the selected name can
    // follow another call in a receiver chain). Offsets refer to source bytes.
    // Only an unqualified invocation carries an argument count.
    sites: Vec<(usize, usize, usize, Option<u32>)>,
    fixed_methods: Vec<(usize, u32)>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Header {
    pub start: usize,
    pub end: usize,
    pub partial: bool,
    pub arity: usize,
    pub bases: Option<Vec<(String, usize)>>,
}

fn bases(node: Node, source: &str) -> Option<Vec<(String, usize)>> {
    let Some(list) = node.child(b"base_list") else {
        return Some(vec![]);
    };
    // A line comment can hide part of a header in the normalized signature.
    // Conditional directives are masked by the C# declaration parser.
    let header = source.get(node.start()..list.end())?;
    if header.contains("//") || header.contains('#') {
        return None;
    }
    list.children()
        .into_iter()
        .filter(|n| !matches!(n.ty(), b"comment" | b"argument_list"))
        .map(|base| {
            // The base's constructor arguments are a different syntax node.
            let ty = if base.ty() == b"primary_constructor_base_type" {
                *base.children().first()?
            } else {
                base
            };
            let mut parts = Vec::new();
            let root = lexical::csharp_base_segments(ty, source, &mut parts)?;
            if root == lexical::Rooted::ExternAlias || parts.is_empty() {
                return None;
            }
            let mut path = parts.join(".");
            if root == lexical::Rooted::Global {
                path.insert_str(0, "global::");
            }
            Some((path, lexical::csharp_type_arguments(ty)))
        })
        .collect()
}

impl Facts {
    pub(super) fn new(unreadable: bool) -> Self {
        Self {
            unreadable,
            ..Self::default()
        }
    }

    pub(super) fn record(&mut self, node: Node, source: &str) {
        let src = source.as_bytes();
        // An escaped declaration may be another part of a class whose
        // unescaped spelling appears elsewhere. Never split such a class.
        let escaped = |n: Node| {
            n.field(b"name")
                .is_some_and(|name| name.text(src).contains(&b'\\'))
        };
        let callee = match node.ty() {
            b"identifier" => {
                // An escaped parameter, local or member can hide a method
                // written in plain text without sharing its literal name.
                self.escaped_identifiers |= node.text(src).contains(&b'\\');
                return;
            }
            b"namespace_declaration" | b"file_scoped_namespace_declaration" => {
                // The namespace path inventory only accepts plain dotted
                // identifiers. Never resolve against a truncated path.
                self.escaped_types |= node
                    .field(b"name")
                    .and_then(|name| source.get(name.start()..name.end()))
                    .is_none_or(|path| {
                        !path
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
                    });
                return;
            }
            b"class_declaration"
            | b"struct_declaration"
            | b"interface_declaration"
            | b"record_declaration"
            | b"record_struct_declaration" => {
                self.escaped_types |= escaped(node);
                self.headers.push(Header {
                    start: node.start(),
                    end: node.end(),
                    partial: node
                        .children()
                        .iter()
                        .any(|n| n.ty() == b"modifier" && n.text(src) == b"partial"),
                    arity: lexical::csharp_arity(node),
                    bases: bases(node, source),
                });
                return;
            }
            b"using_directive" => {
                // A Unicode escape can spell an alias or a type that also
                // occurs in plain text in a different file. Never match
                // those two spellings as if they denoted different names.
                self.escaped_types |= node.text(src).contains(&b'\\');
                let tokens = node.all_children();
                if tokens.iter().any(|n| n.ty() == b"static") {
                    if tokens.iter().any(|n| n.ty() == b"global") {
                        // Keep an unreadable directive as an empty name.
                        let target = node
                            .children()
                            .into_iter()
                            .rev()
                            .find(|n| n.ty() != b"comment");
                        self.global_statics
                            .push(target.map_or_else(String::new, |n| {
                                String::from_utf8_lossy(n.text(src)).into_owned()
                            }));
                    } else {
                        self.local_static = true;
                    }
                } else if tokens.iter().any(|n| n.ty() == b"=") {
                    if let Some(alias) = node.child(b"identifier") {
                        self.aliases.push(
                            String::from_utf8_lossy(alias.text(src))
                                .trim_start_matches('@')
                                .into(),
                        );
                    }
                }
                return;
            }
            b"method_declaration" => {
                // Restrict the shortcut to ordinary fixed positional methods.
                // Optional, expanded and generic applicability need a binder.
                if node.child(b"type_parameter_list").is_none()
                    && node.child(b"explicit_interface_specifier").is_none()
                {
                    if let Some(params) = node.child(b"parameter_list") {
                        let spelling = params.text_str(src);
                        if !spelling.contains(['=', '#'])
                            && !spelling
                                .split(|c: char| !c.is_alphanumeric() && c != '_')
                                .any(|w| matches!(w, "params" | "this" | "__arglist"))
                        {
                            let count = params
                                .children()
                                .iter()
                                .filter(|p| p.ty() == b"parameter")
                                .count();
                            self.fixed_methods.push((node.start(), count as u32));
                        }
                    }
                }
                return;
            }
            b"invocation_expression" => node.field(b"function"),
            b"object_creation_expression" => node.field(b"type"),
            b"attribute" => node.field(b"name"),
            _ => return,
        };
        if let Some(callee) = callee {
            let plain = node.ty() == b"invocation_expression" && callee.ty() == b"identifier";
            let name = if plain {
                callee
            } else {
                let name = callee.field(b"name").unwrap_or(callee);
                name.child(b"identifier").unwrap_or(name)
            };
            let arity = if plain {
                node.child(b"argument_list").map(|args| {
                    args.children()
                        .iter()
                        .filter(|arg| arg.ty() == b"argument")
                        .count() as u32
                })
            } else {
                None
            };
            self.sites
                .push((node.start(), name.start(), name.end(), arity));
        }
    }

    pub(crate) fn fixed_arity(&self, start: usize) -> Option<u32> {
        let i = self
            .fixed_methods
            .binary_search_by_key(&start, |&(at, _)| at)
            .ok()?;
        Some(self.fixed_methods[i].1)
    }

    // Return a target only when every invocation of this name is
    // unqualified and has the same arity, and every competing declaration
    // has a known fixed signature on this type. Keep exact name positions
    // for calls to another overload that share the caller's spelling.
    pub(crate) fn fixed_target<'s>(
        &self,
        src: &[u8],
        from: &Symbol,
        name: &str,
        candidates: impl Iterator<Item = &'s Symbol>,
        mut site: impl FnMut(usize),
    ) -> Option<&'s Symbol> {
        if self.unreadable
            || self.escaped_identifiers
            || from.local
            || from.kind != "method"
            || from.container_id.is_empty()
        {
            return None;
        }
        let mut count = None;
        if !self.all_sites(
            src,
            from.source_start_byte,
            from.source_end_byte,
            name,
            |at, n| {
                site(at - from.source_start_byte);
                count.replace(n).is_none_or(|prev| prev == n)
            },
        ) {
            return None;
        }
        let count = count?;
        let mut selected = None;
        for target in candidates {
            if target.local || target.kind != "method" || target.container_id != from.container_id {
                return None;
            }
            if self.fixed_arity(target.source_start_byte)? == count
                && selected.replace(target).is_some()
            {
                return None;
            }
        }
        selected
    }

    // Direct resolution groups calls of one spelling into one edge. Do not
    // remove a shared edge when any of those sites has a receiver or type args.
    pub(crate) fn plain(&self, src: &[u8], start: usize, end: usize, name: &str) -> bool {
        self.all_sites(src, start, end, name, |_, _| true)
    }

    pub(crate) fn all_sites(
        &self,
        src: &[u8],
        start: usize,
        end: usize,
        name: &str,
        mut accept: impl FnMut(usize, u32) -> bool,
    ) -> bool {
        let first = self.sites.partition_point(|&(at, ..)| at < start);
        let mut found = false;
        for &(at, lo, hi, arity) in &self.sites[first..] {
            if at >= end {
                break;
            }
            if src.get(lo..hi) == Some(name.as_bytes()) {
                if !arity.is_some_and(|n| accept(lo, n)) {
                    return false;
                }
                found = true;
            }
        }
        found
    }
}
