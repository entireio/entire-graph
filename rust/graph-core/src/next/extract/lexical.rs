//! Lexical scopes for C# and Rust call sites, read from the syntax tree.
//!
//! A call binds the nearest declaration of its name: a local, parameter or
//! item of an enclosing block, then a member of an enclosing type or module,
//! and only then a file-level import. This module records the first group,
//! with the span each declaration is visible in, and the enclosing types and
//! inline modules, so the import passes can ask whether a nearer scope
//! declares a name before they bind it through an import.
use super::csharp_paths::{csharp_keyword, csharp_name, csharp_verbatim, same_name, UsingLevel};
use super::{receiver_tree, ts_tree_root_node, Diagnostic, File, Node};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

#[path = "../lang/dotnet/local_types.rs"]
mod csharp_locals;
pub(crate) use csharp_locals::LocalTypes;

/// A type (C#) or an inline module (Rust) that encloses code.
pub(crate) struct Container {
    pub(crate) span: Range<usize>,
    /// The name, without the `@` of a verbatim C# identifier; compare it
    /// with `same_name`.
    pub(crate) name: String,
    /// The base types a C# base list names, as written.
    pub(crate) bases: Vec<BaseName>,
    /// Whether a C# type is declared `file`: visible only in its own file.
    pub(crate) file_local: bool,
    /// How many type parameters a C# type declares.
    pub(crate) arity: usize,
    /// What a C# type declares directly, of every member kind a simple
    /// name can denote: methods, properties, fields and constants, events
    /// (field-like and with accessors), delegates and nested types.
    /// Constructors, finalizers, indexers and operators have no such name.
    pub(crate) members: Vec<Declared>,
    /// The primary-constructor parameters of a C# record, which are public
    /// properties; a class's or a struct's are visible only in its body.
    pub(crate) properties: Vec<String>,
    pub(crate) module: bool,
    /// A Rust inline module whose own body imports its parent with
    /// `use super::*;`.
    pub(crate) glob_super: bool,
}

/// A base type a C# base list names, as written.
pub(crate) struct BaseName {
    /// The segments, root first, without a verbatim `@` or type arguments.
    pub(crate) segments: Vec<String>,
    /// What the first segment is looked up in.
    pub(crate) rooted: Rooted,
    /// How many type arguments the last segment has.
    pub(crate) arity: usize,
    /// Where the name starts, the position it is looked up from.
    pub(crate) at: usize,
}

/// Where the first segment of a C# name is looked up.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rooted {
    /// In the scopes around the name.
    Here,
    /// In the global namespace, after the keyword `global::`.
    Global,
    /// In an assembly an extern alias names, which the inventory does not
    /// model.
    ExternAlias,
}

impl BaseName {
    /// The last segment, the base type's own name.
    pub(crate) fn last(&self) -> Option<&str> {
        self.segments.last().map(String::as_str)
    }
}

/// One member a C# type declares: its name, without a verbatim `@`, the
/// accessibility its modifiers give it, whether it is a nested type,
/// whether it is static (a constant and a nested type count as static),
/// whether it is an extension method, and whether it is an explicit
/// interface implementation such as `void I.M()`, which no simple name
/// finds.
pub(crate) struct Declared {
    pub(crate) name: String,
    pub(crate) access: Access,
    pub(crate) nested: bool,
    pub(crate) is_static: bool,
    pub(crate) extension: bool,
    pub(crate) explicit: bool,
    /// How many type parameters a nested type declares.
    pub(crate) arity: usize,
    /// Whether it is declared under `#if`, `#elif` or `#else`, so only
    /// some builds hold it.
    pub(crate) conditional: bool,
}

/// The accessibility of a C# member or nested type, as its modifiers
/// declare it or, with none, as its kind defaults it. `internal` is
/// `Public`: the inventory is one assembly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Access {
    Private,
    PrivateProtected,
    Protected,
    ProtectedInternal,
    Public,
}

#[derive(Default)]
pub(crate) struct Scopes {
    /// A name and the span in which it is visible.
    decls: Vec<(Range<usize>, String)>,
    containers: Vec<Container>,
    /// Rust: the modules the file itself declares, inline or out of line.
    top_modules: Vec<String>,
    /// Java: each method declaration's span and its modifiers.
    methods: Vec<(Range<usize>, JavaModifiers)>,
    /// C#: the receiver chain of a dotted call, by its last segment's start.
    receiver_chains: HashMap<usize, ReceiverChain>,
    /// C#: the namespace declarations and the compilation unit with their
    /// `using` directives, outermost first.
    usings: Vec<UsingLevel>,
    /// C#: every name a declaration in the file spells verbatim, without
    /// its `@`.
    verbatim: HashSet<String>,
    csharp: csharp_locals::LocalFacts,
}

/// The receiver chain of a C# call, as `Outer.Inner` in `Outer.Inner.Ping()`.
pub(crate) struct ReceiverChain {
    /// The chain as resolution reads it, as in `Outer.Inner` or `global::N.T`.
    pub(crate) spelling: String,
    /// Whether the chain is rooted at the keyword `global::`.
    pub(crate) global: bool,
    /// The names of the segments, root first, without a verbatim `@`.
    pub(crate) segments: Vec<String>,
    /// Whether a segment is written verbatim, as `@Foo`.
    pub(crate) verbatim: bool,
}

/// Whether a Java method is declared `static` and whether `private`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct JavaModifiers {
    pub(crate) is_static: bool,
    pub(crate) is_private: bool,
}

impl Scopes {
    /// Whether a declaration nearer than the file's imports covers `at`.
    pub(crate) fn declares(&self, name: &str, at: usize) -> bool {
        self.decls
            .iter()
            .any(|(span, n)| n == name && span.contains(&at))
    }

    /// Whether a declaration of `name` is visible anywhere in `span`, for
    /// call sites known only by their enclosing function.
    pub(crate) fn declares_in(&self, name: &str, span: &Range<usize>) -> bool {
        self.decls
            .iter()
            .any(|(s, n)| n == name && s.start < span.end && span.start < s.end)
    }

    /// C#: whether a declaration of `name` inside a member, such as a local
    /// or a parameter, covers `at`. A declaration whose scope is a type's
    /// whole body (a field or a type parameter) belongs to that type.
    pub(crate) fn declares_local(&self, name: &str, at: usize) -> bool {
        self.decls.iter().any(|(s, n)| {
            same_name(n, name) && s.contains(&at) && !self.containers.iter().any(|c| c.span == *s)
        })
    }

    /// C#: whether the type whose body spans `span` declares `name` in it
    /// directly: a field, a type parameter or a primary-constructor
    /// parameter.
    pub(crate) fn declares_directly(&self, name: &str, span: &Range<usize>) -> bool {
        self.decls
            .iter()
            .any(|(s, n)| same_name(n, name) && s == span)
    }

    /// Containers enclosing `at`, innermost first.
    pub(crate) fn enclosing(&self, at: usize) -> impl Iterator<Item = &Container> {
        let mut found: Vec<_> = self
            .containers
            .iter()
            .filter(|c| c.span.contains(&at))
            .collect();
        found.sort_by_key(|c| std::cmp::Reverse(c.span.start));
        found.into_iter()
    }

    /// The modifiers of the innermost Java method declaration around `at`.
    pub(crate) fn java_method(&self, at: usize) -> Option<JavaModifiers> {
        self.methods
            .iter()
            .filter(|(span, _)| span.contains(&at))
            .min_by_key(|(span, _)| span.len())
            .map(|(_, modifiers)| *modifiers)
    }

    /// The C# name chain, as in `Outer.Inner`, whose last segment starts
    /// at `at` and receives a call (see `csharp_paths`).
    pub(crate) fn receiver_chain(&self, at: usize) -> Option<&ReceiverChain> {
        self.receiver_chains.get(&at)
    }

    /// Whether a Rust file declares module `name` at its top level.
    pub(crate) fn top_module(&self, name: &str) -> bool {
        self.top_modules.iter().any(|m| m == name)
    }

    /// Whether every Rust inline module around `at` imports its parent with
    /// `use super::*;`, so a parent's names stay in scope there.
    pub(crate) fn parent_names_visible(&self, at: usize) -> bool {
        self.enclosing(at)
            .filter(|c| c.module)
            .all(|c| c.glob_super)
    }

    /// C#: the namespace declarations around `at` and the compilation
    /// unit, innermost first, with their `using` directives.
    pub(crate) fn using_levels(&self, at: usize) -> impl Iterator<Item = &UsingLevel> {
        self.usings
            .iter()
            .rev()
            .filter(move |l| l.span.contains(&at))
    }

    /// C#: the namespace declarations and the compilation unit with their
    /// `using` directives, outermost first.
    pub(crate) fn usings(&self) -> &[UsingLevel] {
        &self.usings
    }

    /// C#: whether a `using` directive or a namespace name of the file
    /// spells a name verbatim.
    pub(crate) fn verbatim_usings(&self) -> bool {
        self.usings
            .iter()
            .any(|l| l.verbatim_namespace || l.directives.iter().any(|d| d.verbatim))
    }

    /// C#: whether a declaration in the file spells `name` verbatim.
    pub(crate) fn declares_verbatim(&self, name: &str) -> bool {
        self.verbatim
            .contains(name.strip_prefix('@').unwrap_or(name))
    }

    /// The type declared by name at a symbol's position in this file.
    pub(crate) fn container(&self, name: &str, at: usize) -> Option<&Container> {
        self.enclosing(at)
            .find(|c| same_name(&c.name, name) && !c.module)
    }
}

pub(crate) fn scopes(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Scopes, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    Ok(from_tree(file, source, &tree))
}

pub(crate) fn shared(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<std::sync::Arc<Scopes>, Diagnostic> {
    if std::ptr::eq(source.as_bytes(), file.content.as_slice()) {
        if let Some(
            crate::next::Projection::Lexical(scopes)
            | crate::next::Projection::Java {
                lexical: scopes, ..
            },
        ) = file.projection()
        {
            return Ok(scopes.clone());
        }
    }
    scopes(file, source, budget).map(std::sync::Arc::new)
}

pub(super) fn project(file: &mut File, tree: &super::Tree) {
    if let Ok(source) = std::str::from_utf8(&file.content) {
        let scopes = from_tree(file, source, tree);
        file.project(crate::next::Projection::Lexical(std::sync::Arc::new(
            scopes,
        )));
    }
}

pub(super) fn from_tree(file: &File, source: &str, tree: &super::Tree) -> Scopes {
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut out = Scopes::default();
    let text = |n: Node| {
        source
            .get(n.start()..n.end())
            .unwrap_or_default()
            .to_owned()
    };
    let mut pending = vec![(root, root.start()..root.end())];
    let csharp = file.language == "C#";
    let java = file.language == "Java";
    while let Some((n, block)) = pending.pop() {
        let span = n.start()..n.end();
        // The span a declaration made directly in `n` is visible in. Rust
        // items carry their own spans; only C# uses the enclosing block.
        let inner = if csharp {
            csharp_node(n, &block, &mut out, source);
            csharp_locals::csharp_typed(n, &block, &mut out, source);
            out.receiver_chains
                .extend(super::csharp_paths::receiver_chain(n, source));
            let opens_scope = matches!(
                n.ty(),
                b"block"
                    | b"for_statement"
                    | b"using_statement"
                    | b"switch_section"
                    | b"catch_clause"
                    | b"foreach_statement"
                    | b"fixed_statement"
                    | b"method_declaration"
                    | b"constructor_declaration"
                    | b"local_function_statement"
                    | b"lambda_expression"
                    | b"anonymous_method_expression"
                    | b"accessor_declaration"
                    | b"operator_declaration"
                    | b"class_declaration"
                    | b"struct_declaration"
                    | b"interface_declaration"
                    | b"record_declaration"
                    | b"delegate_declaration"
            ) || super::csharp_patterns::arm(n);
            if opens_scope {
                span
            } else {
                block
            }
        } else if java {
            java_node(n, &mut out, source);
            block
        } else {
            rust_node(n, &mut out, &text);
            block
        };
        // A deconstruction on the left of foreach declares its names in
        // the embedded statement. The collection has its own expressions.
        let iteration = (csharp && n.ty() == b"foreach_statement")
            .then(|| n.field(b"left").zip(n.field(b"body")))
            .flatten();
        for c in n.children().into_iter().rev() {
            let scope = match iteration {
                Some((left, body)) if c.id == left.id => body.start()..body.end(),
                _ => inner.clone(),
            };
            pending.push((c, scope));
        }
    }
    if csharp {
        out.usings = super::csharp_paths::using_levels(root, source);
        out.finish_locals();
    }
    out
}

fn name_of(n: Node) -> Option<Node> {
    n.field(b"name").or_else(|| {
        n.children()
            .into_iter()
            .find(|c| matches!(c.ty(), b"identifier" | b"type_identifier"))
    })
}

#[path = "../lang/dotnet/lexical.rs"]
mod dotnet_lexical;
pub(super) use self::dotnet_lexical::{csharp_arity, csharp_base_segments, csharp_type_arguments};
use self::dotnet_lexical::{csharp_extension, csharp_node};

#[path = "../lang/jvm/lexical.rs"]
mod jvm_lexical;
pub(super) use self::jvm_lexical::java_node;

#[path = "../lang/rust/lexical.rs"]
mod rust_lexical;
use self::rust_lexical::rust_node;
