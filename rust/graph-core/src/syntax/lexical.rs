//! Lexical scopes for C# and Rust call sites, read from the syntax tree.
//!
//! A call binds the nearest declaration of its name: a local, parameter or
//! item of an enclosing block, then a member of an enclosing type or module,
//! and only then a file-level import. This module records the first group,
//! with the span each declaration is visible in, and the enclosing types and
//! inline modules, so the import passes can ask whether a nearer scope
//! declares a name before they bind it through an import.
use super::csharp_paths::{csharp_keyword, csharp_name, csharp_verbatim, same_name, UsingLevel};
use super::value_sites::Spans;
use super::{receiver_tree, ts_tree_root_node, Diagnostic, File, Node};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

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
    /// C#: the variables declared with a type, with `foreach` variables.
    typed: Vec<Typed>,
    /// C#: each value given to a plain name: where, the name, and the type
    /// it constructs, if any.
    writes: Vec<(usize, String, Option<String>)>,
    /// C#: see `typed_locals`; sorted, with an index of the spans.
    locals: (Vec<TypedLocal>, Spans),
}

/// A C# local whose type is known.
pub(crate) struct TypedLocal {
    /// Where it is visible.
    pub(crate) span: Range<usize>,
    pub(crate) name: String,
    /// Spelled with its number of type arguments, as in ``Policy`1``.
    pub(crate) ty: String,
    /// Of a `foreach` variable, the collection type that has to be the
    /// standard one, spelled the same way.
    pub(crate) collection: Option<String>,
}

/// A C# variable and what its declaration says of its type.
struct Typed {
    /// As in `decls`.
    span: Range<usize>,
    name: String,
    /// Declared by a `foreach` or as a local, not as a parameter or field.
    local: bool,
    /// The type it names, with the number of its type arguments.
    ty: Option<String>,
    /// The type it constructs its first value with, as in `new X()`.
    made: Option<String>,
    /// The type of what it holds, for an array or a standard collection.
    element: Option<String>,
    /// Of `foreach (var x in xs)`, `xs` and where it is read.
    each: Option<(String, usize)>,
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

    /// C#: the locals visible in `span` whose type is known, each with the
    /// span it is visible in, outer declarations first.
    pub(crate) fn typed_locals(&self, span: &Range<usize>) -> Vec<&TypedLocal> {
        let (locals, spans) = &self.locals;
        let from = locals.partition_point(|l| l.span.start <= span.start);
        let to = locals.partition_point(|l| l.span.start < span.end);
        let mut found: Vec<_> = spans.around(span.start).collect();
        found.reverse();
        found.extend(from..to.max(from));
        found.into_iter().map(|i| &locals[i]).collect()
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
        for c in n.children().into_iter().rev() {
            pending.push((c, inner.clone()));
        }
    }
    if csharp {
        out.usings = super::csharp_paths::using_levels(root, source);
        out.locals = csharp_locals(&mut out);
    }
    Ok(out)
}

fn name_of(n: Node) -> Option<Node> {
    n.field(b"name").or_else(|| {
        n.children()
            .into_iter()
            .find(|c| matches!(c.ty(), b"identifier" | b"type_identifier"))
    })
}

// The kinds of the modifier tokens of a C# declaration.
fn csharp_modifiers(declaration: Node) -> impl Iterator<Item = &'static [u8]> {
    declaration
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"modifier")
        .flat_map(|m| m.all_children())
        .map(|token| token.ty())
}

// Whether a C# method is an extension method: its first parameter carries
// the modifier `this`. The grammar gives that modifier node no token child,
// so its own text, a keyword no identifier can spell, tells it from `ref`,
// `out`, `in` or `params`.
fn csharp_extension(method: Node, source: &str) -> bool {
    let Some(first) = method
        .field(b"parameters")
        .and_then(|list| list.children().into_iter().find(|p| p.ty() == b"parameter"))
    else {
        return false;
    };
    first.children().into_iter().any(|m| {
        m.ty() == b"modifier"
            && (m.all_children().iter().any(|t| t.ty() == b"this")
                || source.get(m.start()..m.end()) == Some("this"))
    })
}

/// The accessibility a C# declaration's own modifiers give it, read from
/// the modifier tokens' kinds; None when it has no access modifier.
fn csharp_access(declaration: Node) -> Option<Access> {
    let (mut public, mut private, mut protected, mut internal) = (false, false, false, false);
    for word in csharp_modifiers(declaration) {
        match word {
            b"public" => public = true,
            b"private" => private = true,
            b"protected" => protected = true,
            b"internal" => internal = true,
            _ => {}
        }
    }
    Some(match (public, private, protected, internal) {
        (true, ..) | (false, false, false, true) => Access::Public,
        (_, true, true, _) => Access::PrivateProtected,
        (_, true, false, _) => Access::Private,
        (_, false, true, true) => Access::ProtectedInternal,
        (_, false, true, false) => Access::Protected,
        (false, false, false, false) => return None,
    })
}

// The names one C# member declaration introduces into its type.
fn csharp_member_names(member: Node) -> Vec<Node> {
    match member.ty() {
        b"method_declaration"
        | b"property_declaration"
        | b"event_declaration"
        | b"delegate_declaration"
        | b"class_declaration"
        | b"struct_declaration"
        | b"interface_declaration"
        | b"enum_declaration"
        | b"record_declaration"
        | b"record_struct_declaration" => name_of(member).into_iter().collect(),
        // Fields, constants and field-like events: each declarator.
        b"field_declaration" | b"event_field_declaration" => member
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"variable_declaration")
            .flat_map(|d| d.children())
            .filter(|d| d.ty() == b"variable_declarator")
            .filter_map(name_of)
            .collect(),
        _ => vec![],
    }
}

// How many type parameters a C# declaration declares.
pub(super) fn csharp_arity(declaration: Node) -> usize {
    declaration
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"type_parameter_list")
        .flat_map(|list| list.children())
        .filter(|p| p.ty() == b"type_parameter")
        .count()
}

// How many type arguments the last segment of a C# type name has.
pub(super) fn csharp_type_arguments(name: Node) -> usize {
    let last = match name.ty() {
        b"qualified_name" | b"alias_qualified_name" => name.field(b"name"),
        _ => Some(name),
    };
    last.filter(|n| n.ty() == b"generic_name").map_or(0, |n| {
        n.children()
            .into_iter()
            .filter(|c| c.ty() == b"type_argument_list")
            .flat_map(|list| list.children())
            .filter(|a| unsafe { super::ts_node_is_named(*a) })
            .count()
    })
}

// The segments of a C# base type name, root first, into `out`, and where
// its first segment is looked up; None for a node that is no name at all
// (a predefined type, say).
pub(super) fn csharp_base_segments(n: Node, source: &str, out: &mut Vec<String>) -> Option<Rooted> {
    let push = |out: &mut Vec<String>, n: Node| {
        if let Some(name) = csharp_name(n, source) {
            out.push(name.to_owned());
        }
    };
    match n.ty() {
        b"identifier" => push(out, n),
        b"generic_name" => push(out, name_of(n)?),
        b"qualified_name" => {
            let rooted = csharp_base_segments(n.field(b"qualifier")?, source, out)?;
            let name = n.field(b"name")?;
            let name = if name.ty() == b"generic_name" {
                name_of(name)?
            } else {
                name
            };
            push(out, name);
            return Some(rooted);
        }
        b"alias_qualified_name" => {
            let rooted = match n.field(b"alias").and_then(csharp_keyword) {
                Some("global") => Rooted::Global,
                _ => Rooted::ExternAlias,
            };
            let name = n.field(b"name")?;
            let name = if name.ty() == b"generic_name" {
                name_of(name)?
            } else {
                name
            };
            push(out, name);
            return Some(rooted);
        }
        _ => return None,
    }
    Some(Rooted::Here)
}

fn csharp_node(n: Node, block: &Range<usize>, out: &mut Scopes, source: &str) {
    let span = n.start()..n.end();
    let ty = n.ty();
    // A verbatim identifier `@x` names the same variable as `x`.
    let name = |n: Node| csharp_name(n, source).unwrap_or_default().to_owned();
    // The names declared below that are spelled verbatim.
    let mut verbatim = Vec::new();
    let mut declare = |scope: Range<usize>, node: Option<Node>| {
        if let Some(node) = node {
            if csharp_verbatim(node, source) {
                verbatim.push(name(node));
            }
            out.decls.push((scope, name(node)));
        }
    };
    match ty {
        b"class_declaration"
        | b"struct_declaration"
        | b"interface_declaration"
        | b"record_declaration"
        | b"record_struct_declaration" => {
            let bases = n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"base_list")
                .flat_map(|list| list.children())
                .filter_map(|base| {
                    // A record's `Base(args)` names its base type first.
                    let base = match base.ty() {
                        b"primary_constructor_base_type" => *base.children().first()?,
                        _ => base,
                    };
                    let mut segments = Vec::new();
                    let rooted = csharp_base_segments(base, source, &mut segments)?;
                    Some(BaseName {
                        segments,
                        rooted,
                        arity: csharp_type_arguments(base),
                        at: base.start(),
                    })
                })
                .collect();
            // An interface's members are public without a modifier; a
            // class's, a struct's and a record's are private.
            let default = if ty == b"interface_declaration" {
                Access::Public
            } else {
                Access::Private
            };
            // The members, each with whether it sits under a conditional
            // directive.
            let mut listed = Vec::new();
            let mut pending: Vec<(Node, bool)> = n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"declaration_list")
                .flat_map(|list| list.children())
                .map(|member| (member, false))
                .collect();
            pending.reverse();
            while let Some((member, conditional)) = pending.pop() {
                if matches!(
                    member.ty(),
                    b"preproc_if" | b"preproc_elif" | b"preproc_else"
                ) {
                    pending.extend(member.children().into_iter().rev().map(|c| (c, true)));
                } else {
                    listed.push((member, conditional));
                }
            }
            let members = listed
                .into_iter()
                .flat_map(|(member, conditional)| {
                    let access = csharp_access(member).unwrap_or(default);
                    let is_static =
                        csharp_modifiers(member).any(|m| m == b"static" || m == b"const");
                    let extension =
                        member.ty() == b"method_declaration" && csharp_extension(member, source);
                    let explicit = member
                        .children()
                        .iter()
                        .any(|c| c.ty() == b"explicit_interface_specifier");
                    let arity = csharp_arity(member);
                    let nested = matches!(
                        member.ty(),
                        b"class_declaration"
                            | b"struct_declaration"
                            | b"interface_declaration"
                            | b"enum_declaration"
                            | b"record_declaration"
                            | b"record_struct_declaration"
                            | b"delegate_declaration"
                    );
                    csharp_member_names(member)
                        .into_iter()
                        .map(move |n| Declared {
                            name: name(n),
                            access,
                            nested,
                            is_static: is_static || nested,
                            extension,
                            explicit,
                            arity,
                            conditional,
                        })
                })
                .collect();
            let properties = if matches!(ty, b"record_declaration" | b"record_struct_declaration") {
                n.children()
                    .into_iter()
                    .filter(|c| c.ty() == b"parameter_list")
                    .flat_map(|list| list.children())
                    .filter(|p| p.ty() == b"parameter")
                    .filter_map(name_of)
                    .map(name)
                    .collect()
            } else {
                vec![]
            };
            // The names this declaration declares, spelled verbatim.
            let declared = n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"declaration_list")
                .flat_map(|list| list.children())
                .flat_map(csharp_member_names)
                .chain(
                    n.children()
                        .into_iter()
                        .filter(|c| c.ty() == b"parameter_list")
                        .flat_map(|list| list.children())
                        .filter_map(name_of),
                )
                .chain(name_of(n));
            out.verbatim
                .extend(declared.filter(|d| csharp_verbatim(*d, source)).map(name));
            if let Some(type_name) = name_of(n) {
                out.containers.push(Container {
                    span: span.clone(),
                    name: name(type_name),
                    bases,
                    file_local: csharp_modifiers(n).any(|m| m == b"file"),
                    arity: csharp_arity(n),
                    members,
                    properties,
                    module: false,
                    glob_super: false,
                });
            }
        }
        b"local_function_statement" => declare(block.clone(), name_of(n)),
        b"parameter" => declare(block.clone(), name_of(n)),
        b"implicit_parameter" => declare(block.clone(), Some(n)),
        b"type_parameter" => declare(block.clone(), name_of(n)),
        b"variable_declarator" => declare(block.clone(), name_of(n)),
        b"catch_declaration" => declare(
            block.clone(),
            n.field(b"name").or_else(|| {
                n.children()
                    .into_iter()
                    .filter(|c| c.ty() == b"identifier")
                    .last()
            }),
        ),
        _ => {}
    }
    // Pattern, out and deconstruction variables, from the list both scope
    // tables share.
    for name in super::csharp_patterns::declares(n) {
        declare(block.clone(), Some(name));
    }
    if ty == b"foreach_statement" {
        declare(span.clone(), n.field(b"left"));
    }
    out.verbatim.extend(verbatim);
    csharp_typed(n, block, out, source);
    // A `set`, `init`, `add` or `remove` accessor, of a property, an
    // indexer or an event, declares its implicit `value` parameter.
    if ty == b"accessor_declaration"
        && n.field(b"name")
            .is_some_and(|k| matches!(csharp_keyword(k), Some("set" | "init" | "add" | "remove")))
    {
        out.decls.push((span, "value".to_owned()));
    }
}

// Record the variables a node declares with a type, and the values given
// to a plain name.
fn csharp_typed(n: Node, block: &Range<usize>, out: &mut Scopes, source: &str) {
    let name = |n: Node| csharp_name(n, source).unwrap_or_default().to_owned();
    let local = match n.ty() {
        b"foreach_statement" | b"variable_declaration" => true,
        b"parameter" => false,
        b"assignment_expression" => {
            if let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) {
                if left.ty() == b"identifier" {
                    if right.ty() != b"null_literal" {
                        let made = csharp_made(right, source).0;
                        out.writes.push((left.start(), name(left), made));
                    }
                } else {
                    csharp_targets(left, out, source);
                }
            }
            return;
        }
        b"argument" => {
            let passed = n.all_children();
            if passed.iter().any(|c| matches!(c.ty(), b"ref" | b"out")) {
                // The one before a colon names the parameter.
                if let Some(to) = passed.iter().rfind(|c| c.ty() == b"identifier") {
                    out.writes.push((to.start(), name(*to), None));
                }
            }
            return;
        }
        // `ref r`, through which anything can be written.
        b"ref_expression" => return csharp_targets(n, out, source),
        _ => return,
    };
    // `foreach ((a, b) in ...)` has no type of its own.
    if n.ty() == b"foreach_statement" {
        if let Some(left) = n.field(b"left").filter(|l| l.ty() != b"identifier") {
            return csharp_targets(left, out, source);
        }
    }
    let Some(ty) = n.field(b"type") else { return };
    let (named, element) = csharp_held(ty, source);
    let mut add = |span: Range<usize>, node: Node, each: Option<(String, usize)>| {
        out.typed.push(Typed {
            span,
            name: name(node),
            local,
            ty: named.clone(),
            made: None,
            element: element.clone(),
            each,
        });
    };
    match n.ty() {
        b"foreach_statement" => {
            let Some(left) = n.field(b"left") else { return };
            let each = (ty.ty() == b"implicit_type")
                .then(|| n.field(b"right"))
                .flatten()
                .map(|r| match r.ty() {
                    b"identifier" => (name(r), r.start()),
                    _ => Default::default(),
                });
            add(n.start()..n.end(), left, each);
        }
        b"variable_declaration" => {
            for d in n.children() {
                let Some(declared) = name_of(d).filter(|_| d.ty() == b"variable_declarator") else {
                    continue;
                };
                let value = d
                    .children()
                    .into_iter()
                    .find(|c| c.start() > declared.end());
                let value = match value {
                    Some(v) if v.ty() == b"equals_value_clause" => v.children().into_iter().next(),
                    other => other,
                };
                let (made, held) = value.map_or((None, None), |v| csharp_made(v, source));
                let implicit = ty.ty() == b"implicit_type";
                // The static type of `var` is that of its first value.
                out.typed.push(Typed {
                    span: block.clone(),
                    name: name(declared),
                    local,
                    ty: if implicit {
                        made.clone()
                    } else {
                        named.clone()
                    },
                    element: if implicit { held } else { element.clone() },
                    each: None,
                    made,
                });
                let first = value.filter(|v| !matches!(v.ty(), b"null_literal"));
                if first.is_some_and(|v| v.ty() != b"object_creation_expression") {
                    out.writes.push((declared.start(), name(declared), None));
                }
            }
        }
        _ => {
            if let Some(declared) = name_of(n) {
                add(block.clone(), declared, None);
            }
        }
    }
}

// The names a deconstruction such as `(a, (b, _)) = ...` writes, each with
// a value of its own.
fn csharp_targets(n: Node, out: &mut Scopes, source: &str) {
    let mut pending = vec![n];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"identifier" => {
                let name = csharp_name(n, source).unwrap_or_default().to_owned();
                out.writes.push((n.start(), name, None));
            }
            b"tuple_expression"
            | b"tuple_pattern"
            | b"parenthesized_expression"
            | b"parenthesized_variable_designation"
            | b"ref_expression"
            | b"argument" => pending.extend(n.children()),
            _ => {}
        }
    }
}

// The type `new X()` constructs, and that of the elements it holds.
fn csharp_made(value: Node, source: &str) -> (Option<String>, Option<String>) {
    if value.ty() != b"object_creation_expression" {
        return (None, None);
    }
    value
        .field(b"type")
        .map_or((None, None), |ty| csharp_held(ty, source))
}

// The locals whose type is known (see `Scopes::typed_locals`). A local that
// only ever holds what `new X()` constructs is an `X`, however it is
// declared: a call on it runs the member `X` has. Any other local has its
// declared type.
fn csharp_locals(out: &mut Scopes) -> (Vec<TypedLocal>, Spans) {
    let mut names: HashMap<&str, Vec<Range<usize>>> = HashMap::new();
    for (span, name) in &out.decls {
        names.entry(name).or_default().push(span.clone());
    }
    let decls: HashMap<&str, (Spans, Vec<Range<usize>>)> = names
        .into_iter()
        .map(|(name, spans)| (name, (Spans::new(spans.iter().cloned()), spans)))
        .collect();
    // The innermost declaration of a name around `at`.
    let around = |name: &str, at: usize| {
        let (index, spans) = decls.get(name)?;
        index.around(at).next().map(|i| &spans[i])
    };
    let mut typed: HashMap<(&str, usize, usize), Vec<usize>> = HashMap::new();
    for (i, t) in out.typed.iter().enumerate() {
        typed
            .entry((&t.name, t.span.start, t.span.end))
            .or_default()
            .push(i);
    }
    let read = |name: &str, at: usize| {
        let span = around(name, at)?;
        match typed.get(&(name, span.start, span.end))?.as_slice() {
            [i] => Some(*i),
            _ => None,
        }
    };
    let mut made: HashMap<usize, Option<&str>> = HashMap::new();
    for (i, t) in out.typed.iter().enumerate() {
        if let Some(ty) = &t.made {
            made.insert(i, Some(ty));
        }
    }
    for (at, name, ty) in &out.writes {
        if let Some(i) = read(name, *at) {
            made.entry(i)
                .and_modify(|held| *held = held.filter(|h| Some(*h) == ty.as_deref()))
                .or_insert(ty.as_deref());
        }
    }
    let types: HashSet<_> = out
        .containers
        .iter()
        .map(|c| (c.span.start, c.span.end))
        .collect();
    let mut locals: Vec<_> = out
        .typed
        .iter()
        .enumerate()
        .filter(|(_, t)| t.local && !types.contains(&(t.span.start, t.span.end)))
        .filter_map(|(i, t)| {
            let mut collection = None;
            let ty = match &t.each {
                Some((held, at)) => {
                    let held = &out.typed[read(held, *at)?];
                    collection = held.ty.clone();
                    held.element.as_deref()?
                }
                None => made.get(&i).copied().flatten().or(t.ty.as_deref())?,
            };
            // A type parameter names no declared type.
            if around(ty, t.span.start).is_some() {
                return None;
            }
            let ty = match ty.contains('`') {
                true => ty.to_owned(),
                false => format!("{ty}`0"),
            };
            Some(TypedLocal {
                span: t.span.clone(),
                name: t.name.clone(),
                ty,
                collection,
            })
        })
        .collect();
    locals.sort_by_key(|l| (l.span.start, std::cmp::Reverse(l.span.end)));
    let spans = Spans::new(locals.iter().map(|l| l.span.clone()));
    (locals, spans)
}

// The name of a written C# type, with the number of its type arguments if
// it has any, and that of the elements an array or a standard collection of
// that type holds.
fn csharp_held(ty: Node, source: &str) -> (Option<String>, Option<String>) {
    const COLLECTIONS: &[&str] = &[
        "List",
        "IList",
        "IEnumerable",
        "ICollection",
        "IReadOnlyList",
        "IReadOnlyCollection",
        "HashSet",
        "ISet",
        "SortedSet",
        "Queue",
        "Stack",
        "LinkedList",
        "ObservableCollection",
        "ConcurrentBag",
        "ConcurrentQueue",
        "ImmutableArray",
        "ImmutableList",
    ];
    let first = |n: Node| n.children().into_iter().next();
    match ty.ty() {
        b"identifier" => (csharp_name(ty, source).map(str::to_owned), None),
        b"qualified_name" => {
            let text = source.get(ty.start()..ty.end()).unwrap_or_default();
            let arity = csharp_type_arguments(ty);
            let text = match text.split_once('<') {
                Some((path, _)) if arity > 0 => path.trim_end(),
                _ => text,
            };
            let last = ty.field(b"name").map_or(0, |n| n.start());
            let plain = ty.start() + text.len() > last
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'));
            let suffix = if arity > 0 {
                format!("`{arity}")
            } else {
                String::new()
            };
            (plain.then(|| format!("{text}{suffix}")), None)
        }
        b"nullable_type" => first(ty).map_or((None, None), |t| csharp_held(t, source)),
        b"array_type" => {
            let element = ty.field(b"type").or_else(|| first(ty));
            (None, element.and_then(|t| csharp_held(t, source).0))
        }
        b"generic_name" => {
            let name = first(ty).and_then(|n| csharp_name(n, source));
            let args = ty
                .children()
                .into_iter()
                .find(|c| c.ty() == b"type_argument_list")
                .map(Node::children)
                .unwrap_or_default();
            let element = match args.as_slice() {
                [arg] if name.is_some_and(|n| COLLECTIONS.contains(&n)) => {
                    csharp_held(*arg, source).0
                }
                _ => None,
            };
            let arity = csharp_type_arguments(ty);
            (name.map(|n| format!("{n}`{arity}")), element)
        }
        _ => (None, None),
    }
}

// A Java method declaration with its modifiers. The modifier keywords are
// the `modifiers` node's unnamed tokens: its text outside the named
// children (annotations and comments).
fn java_node(n: Node, out: &mut Scopes, source: &str) {
    if n.ty() != b"method_declaration" {
        return;
    }
    let mut modifiers = JavaModifiers::default();
    for m in n.children().into_iter().filter(|c| c.ty() == b"modifiers") {
        let mut at = m.start();
        let mut keywords = String::new();
        for named in m.children() {
            keywords.push_str(source.get(at..named.start()).unwrap_or_default());
            keywords.push(' ');
            at = named.end();
        }
        keywords.push_str(source.get(at..m.end()).unwrap_or_default());
        for keyword in keywords.split_whitespace() {
            match keyword {
                "static" => modifiers.is_static = true,
                "private" => modifiers.is_private = true,
                _ => {}
            }
        }
    }
    out.methods.push((n.start()..n.end(), modifiers));
}

// A Rust name as written, without the `r#` of a raw identifier.
fn rust_name(name: String) -> String {
    match name.strip_prefix("r#") {
        Some(bare) => bare.to_owned(),
        None => name,
    }
}

// Whether a Rust item is exactly `use super::*;`, with any visibility.
fn rust_glob_super(item: Node, text: &dyn Fn(Node) -> String) -> bool {
    if item.ty() != b"use_declaration" {
        return false;
    }
    let item: String = text(item).chars().filter(|c| !c.is_whitespace()).collect();
    let item = match item.strip_prefix("pub") {
        Some(rest) if rest.starts_with('(') => rest.split_once(')').map_or("", |p| p.1),
        Some(rest) => rest,
        None => &item,
    };
    item == "usesuper::*;"
}

// A Rust path head (`jobs::run()`, `Wrapper::build()`) resolves in the type
// and module namespace, where locals, parameters and `fn`/`const`/`static`
// items do not live. Record only that namespace: generics, and the
// struct, enum, union, trait, type and module items of a block or an
// inline module body. A block-level `use` is itself the binding, which the
// file's use scan supplies, so it does not shadow.
fn rust_node(n: Node, out: &mut Scopes, text: &dyn Fn(Node) -> String) {
    let span = n.start()..n.end();
    if n.ty() == b"source_file" {
        for item in n.children() {
            if item.ty() == b"mod_item" {
                if let Some(name) = name_of(item) {
                    out.top_modules.push(rust_name(text(name)));
                }
            }
        }
    }
    if let Some(params) = n.field(b"type_parameters") {
        for p in params.children() {
            // Lifetimes are not type names.
            if let Some(name) = name_of(p).map(text).filter(|n| !n.starts_with('\'')) {
                out.decls.push((span.clone(), name));
            }
        }
    }
    let body = match n.ty() {
        b"block" => Some(n),
        b"mod_item" => {
            let body = n.field(b"body").or_else(|| {
                n.children()
                    .into_iter()
                    .find(|c| c.ty() == b"declaration_list")
            });
            if let (Some(body), Some(name)) = (body, name_of(n)) {
                out.containers.push(Container {
                    span: span.clone(),
                    name: rust_name(text(name)),
                    bases: vec![],
                    file_local: false,
                    arity: 0,
                    members: vec![],
                    properties: vec![],
                    module: true,
                    glob_super: body
                        .children()
                        .into_iter()
                        .any(|c| rust_glob_super(c, text)),
                });
            }
            body
        }
        _ => None,
    };
    for item in body.into_iter().flat_map(|b| b.children()) {
        if matches!(
            item.ty(),
            b"struct_item"
                | b"enum_item"
                | b"union_item"
                | b"mod_item"
                | b"type_item"
                | b"trait_item"
        ) {
            if let Some(name) = name_of(item) {
                out.decls.push((span.clone(), rust_name(text(name))));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scopes_of(lang: &str, path: &str, src: &str) -> Scopes {
        let file = File {
            path: path.into(),
            language: lang.into(),
            ..Default::default()
        };
        scopes(&file, src, None).unwrap()
    }

    #[test]
    fn csharp_locals_parameters_and_types() {
        let src = "namespace N { partial class Outer : Base<int>, IThing { class Inner { void Go(int p) { var x = 1; foreach (var y in z) {} Func<int,int> f = q => q; void L() {} Write(); } } } }";
        let s = scopes_of("C#", "a.cs", src);
        let at = src.find("Write();").unwrap();
        for name in ["p", "x", "f", "L"] {
            assert!(s.declares(name, at), "{name}");
        }
        assert!(!s.declares("Write", at));
        let src = "class C { int M(object o) { if (o is Other c) { return c.Max; } return 0; } }";
        let s2 = scopes_of("C#", "b.cs", src);
        assert!(s2.declares("c", src.find("c.Max").unwrap()));
        // A switch expression arm's variable stays in its arm.
        let src = "class C { int M(object o) { var r = o switch { Other c => c.Max, _ => 0 }; return c.Max; } }";
        let s3 = scopes_of("C#", "c.cs", src);
        assert!(s3.declares("c", src.find("c.Max").unwrap()));
        assert!(!s3.declares("c", src.rfind("c.Max").unwrap()));
        let names: Vec<_> = s
            .enclosing(at)
            .map(|c| {
                let bases: Vec<String> = c
                    .bases
                    .iter()
                    .filter_map(|b| b.last())
                    .map(str::to_owned)
                    .collect();
                (c.name.clone(), bases)
            })
            .collect();
        assert_eq!(names[0].0, "Inner");
        assert_eq!(
            names[1],
            ("Outer".into(), vec!["Base".into(), "IThing".into()])
        );
    }

    #[test]
    fn java_static_methods_come_from_their_modifiers() {
        let src = "class A {\n    public static int s() { return 1; }\n    int i() { return 2; }\n    @Deprecated static synchronized int t() { Runnable r = new Runnable() { public void run() {} }; return 3; }\n    String doc = \"static\";\n}\ninterface I { static int u() { return 4; } default int v() { return 5; } int w(); private static int p() { return 6; } }\n";
        let s = scopes_of("Java", "A.java", src);
        for (name, want) in [
            ("s()", true),
            ("i()", false),
            ("t()", true),
            ("run()", false),
            ("u()", true),
            ("v()", false),
            ("w()", false),
        ] {
            assert_eq!(
                s.java_method(src.find(name).unwrap()).unwrap().is_static,
                want,
                "{name}"
            );
        }
        let private = |name: &str| s.java_method(src.find(name).unwrap()).unwrap().is_private;
        assert!(!private("s()") && !private("u()"));
        assert!(private("p()"));
    }

    #[test]
    fn rust_glob_imports_raw_names_and_file_modules_come_from_the_tree() {
        let src = "mod child;\npub(crate) mod r#other { }\n#[cfg(test)] mod o1 {\n    pub(crate) use super::*;\n    mod r#inner {\n        fn t1() { child::f1(); }\n    }\n    mod glob {\n        use super :: * ;\n        fn t2() { child::f1(); }\n    }\n    // use super::*;\n}\n";
        let s = scopes_of("Rust", "a.rs", src);
        assert!(s.top_module("child") && s.top_module("other") && s.top_module("o1"));
        assert!(!s.top_module("inner"));
        let t1 = src.find("child::f1(); }\n    }\n    mod glob").unwrap();
        assert!(
            !s.parent_names_visible(t1),
            "r#inner has no glob of its own"
        );
        let t2 = src.rfind("child::f1").unwrap();
        assert!(
            s.parent_names_visible(t2),
            "o1 and glob both import their parent"
        );
        let names: Vec<_> = s.enclosing(t1).map(|c| c.name.clone()).collect();
        assert_eq!(names, ["inner", "o1"]);
    }

    #[test]
    fn rust_type_namespace_items_generics_and_modules() {
        let src = "mod m { mod jobs; struct Job; fn f() {} }\nimpl<'a, W: Default> Holder<W> { fn run<T>(a: u32) { let d = 1; struct S; fn h() {} use x::Y; Wrapper::build(); } }\nfn other() { Wrapper::build(); }";
        let s = scopes_of("Rust", "a.rs", src);
        let at = src.find("Wrapper::build();").unwrap();
        for name in ["W", "T", "S"] {
            assert!(s.declares(name, at), "{name}");
        }
        // Values and use bindings live elsewhere.
        for name in ["a", "d", "h", "Y", "Wrapper", "'a"] {
            assert!(!s.declares(name, at), "{name}");
        }
        let in_mod = src.find("fn f").unwrap();
        assert!(s.declares("jobs", in_mod) && s.declares("Job", in_mod));
        assert_eq!(s.enclosing(in_mod).filter(|c| c.module).count(), 1);
        let other = src.rfind("Wrapper::build").unwrap();
        assert!(!s.declares("S", other) && !s.declares("jobs", other));
    }
}
