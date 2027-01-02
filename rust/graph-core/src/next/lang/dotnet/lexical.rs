use super::*;

// The kinds of the modifier tokens of a C# declaration.
pub(super) fn csharp_modifiers(declaration: Node) -> impl Iterator<Item = &'static [u8]> {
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
pub(super) fn csharp_extension(method: Node, source: &str) -> bool {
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
pub(super) fn csharp_access(declaration: Node) -> Option<Access> {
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
pub(super) fn csharp_member_names(member: Node) -> Vec<Node> {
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
pub(in super::super) fn csharp_arity(declaration: Node) -> usize {
    declaration
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"type_parameter_list")
        .flat_map(|list| list.children())
        .filter(|p| p.ty() == b"type_parameter")
        .count()
}

// How many type arguments the last segment of a C# type name has.
pub(in super::super) fn csharp_type_arguments(name: Node) -> usize {
    let last = match name.ty() {
        b"qualified_name" | b"alias_qualified_name" => name.field(b"name"),
        _ => Some(name),
    };
    last.filter(|n| n.ty() == b"generic_name").map_or(0, |n| {
        n.children()
            .into_iter()
            .filter(|c| c.ty() == b"type_argument_list")
            .flat_map(|list| list.children())
            .filter(|a| unsafe { super::super::ts_node_is_named(*a) })
            .count()
    })
}

// The segments of a C# base type name, root first, into `out`, and where
// its first segment is looked up; None for a node that is no name at all
// (a predefined type, say).
pub(in super::super) fn csharp_base_segments(
    n: Node,
    source: &str,
    out: &mut Vec<String>,
) -> Option<Rooted> {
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

pub(super) fn csharp_node(n: Node, block: &Range<usize>, out: &mut Scopes, source: &str) {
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
    for name in super::super::csharp_patterns::declares(n) {
        declare(block.clone(), Some(name));
    }
    if ty == b"foreach_statement" {
        if let Some(body) = n.field(b"body") {
            declare(
                body.start()..body.end(),
                n.field(b"left").filter(|l| l.ty() == b"identifier"),
            );
        }
    }
    out.verbatim.extend(verbatim);
    // A `set`, `init`, `add` or `remove` accessor, of a property, an
    // indexer or an event, declares its implicit `value` parameter.
    if ty == b"accessor_declaration"
        && n.field(b"name")
            .is_some_and(|k| matches!(csharp_keyword(k), Some("set" | "init" | "add" | "remove")))
    {
        out.decls.push((span, "value".to_owned()));
    }
}
