use super::*;

pub(super) struct Script<const TYPED: bool>;
impl<const TYPED: bool> Primary for Script<TYPED> {
    const NESTED: bool = true;
    fn child(n: Node, ctx: Context, next: &mut Context) {
        let ty = n.ty();
        next.top_export = ty == b"export_statement" && ctx.parent == b"program";
        next.export_decl =
            ctx.top_export && matches!(ty, b"lexical_declaration" | b"variable_declaration");
    }
    fn anonymous(n: Node) -> bool {
        matches!(
            n.ty(),
            b"arrow_function" | b"function_expression" | b"generator_function"
        )
    }
    fn field(
        n: Node,
        children: &[Node],
        src: &[u8],
        next: &mut Context,
        out: &mut Declarations,
    ) -> Option<FieldWalk> {
        if !matches!(
            n.ty(),
            b"public_field_definition" | b"field_definition" | b"property_signature"
        ) {
            return None;
        }
        let name = if let Some(name) = n.field(b"name") {
            name.text(src)
        } else {
            let c = children
                .iter()
                .find(|c| matches!(c.ty(), b"property_identifier" | b"field_identifier"))?;
            if c.text(src).is_empty() {
                return None;
            }
            c.text(src)
        };
        if n.ty() != b"property_signature" {
            if let Some(value) = n.function_value() {
                next.scope = Some(out.emit(n, Kind::Method, next.scope, name, METHOD_FIELD));
                return Some(FieldWalk::Callable(value));
            }
        }
        out.emit(n, Kind::Field, next.scope, name, 0);
        Some(FieldWalk::Initializer)
    }

    fn candidate<'a>(
        n: Node,
        _children: &[Node],
        src: &'a [u8],
        ctx: Context,
    ) -> Option<Candidate<'a>> {
        let ty = n.ty();
        let mut flags = 0;
        let scoped = if ctx.scope.is_some() {
            Kind::Method
        } else {
            Kind::Function
        };
        let mut kind = match ty {
            b"class" | b"class_declaration" | b"abstract_class_declaration" => Some(Kind::Class),
            b"interface_declaration" => Some(Kind::Interface),
            b"type_alias_declaration" => Some(Kind::Type),
            b"enum_declaration" => Some(Kind::Enum),
            b"abstract_method_signature" if TYPED => Some(Kind::Method),
            b"method_signature" if TYPED && ctx.parent == b"class_body" => {
                flags = BODYLESS;
                Some(Kind::Method)
            }
            b"function_signature" if TYPED => {
                flags = BODYLESS;
                Some(scoped)
            }
            b"function_declaration" => Some(scoped),
            b"method_definition" => Some(Kind::Method),
            b"variable_declarator" if n.function_value().is_some() => Some(Kind::Function),
            b"variable_declarator" if ctx.export_decl => Some(Kind::Variable),
            b"function_expression" | b"generator_function"
                if ctx.parent != b"variable_declarator" =>
            {
                Some(scoped)
            }
            _ => None,
        }?;
        let name = match ty {
            b"function_expression" | b"generator_function" => trim(n.field(b"name")?.text(src)),
            _ => n.name(src, LIMIT),
        };
        let scope = if kind == Kind::Method {
            ctx.scope
        } else {
            None
        };
        if kind == Kind::Method
            && ctx.callable
            && matches!(
                ty,
                b"function_declaration" | b"function_expression" | b"generator_function"
            )
        {
            kind = Kind::Function;
        }
        Some(Candidate {
            kind,
            scope,
            name: Cow::Borrowed(name),
            flags,
        })
    }
    fn binding(
        n: Node,
        src: &[u8],
        ctx: Context,
        out: &mut Declarations,
        next: &mut Context,
    ) -> bool {
        match n.ty() {
        b"variable_declarator"
            if !TYPED
                && !ctx.local
                && (ctx.export_decl || n.parent().and_then(Node::parent).is_some_and(|p| p.ty() == b"program"))
                && n.field(b"value").is_some_and(|v| v.ty() == b"object"
                    // Shorthand methods already have stable names. Only create
                    // a binding for otherwise unnamed callable properties.
                    && v.children().iter().any(|p| p.ty() == b"pair" && p.function_value().is_some())) =>
        {
            let Some(name) = n.field(b"name").filter(|n| n.ty() == b"identifier") else {
                return false;
            };
            if vue::option_group(n, name, src) {
                return false;
            }
            next.scope = Some(out.emit(n, Kind::Variable, None, name.text(src), 0));
        }
        b"pair" | b"shorthand_property_identifier"
            if !TYPED
                && !ctx.local
                && ctx.scope.is_some_and(|owner| out.rows[owner].kind == Kind::Variable)
                && ctx.parent == b"object"
                && n.parent().and_then(Node::parent).is_some_and(|p| p.ty() == b"variable_declarator") =>
        {
            let key = n.field(b"key").unwrap_or(n);
            let name = match key.ty() {
                b"property_identifier" | b"shorthand_property_identifier" => key.text(src),
                b"string" => match key.text(src) {
                    [b'\'', name @ .., b'\''] | [b'"', name @ .., b'"'] => name,
                    _ => return false,
                },
                _ => return false,
            };
            if name.is_empty() || name.contains(&b'.') {
                return false;
            }
            let callable = n.function_value().is_some();
            // Bound field noise from mixed code/data tables. Always keep
            // callable declarations, including those after the field budget.
            const MEMBER_BUDGET: usize = 64;
            if !callable && ctx.scope.is_some_and(|scope| out.rows.len() - scope > MEMBER_BUDGET) {
                next.scope = None;
                return true;
            }
            let (kind, flag) = if callable {
                (Kind::Method, METHOD_FIELD)
            } else {
                (Kind::Field, 0)
            };
            let id = out.emit(n, kind, ctx.scope, name, flag);
            next.scope = (callable || n.field(b"value").is_some_and(|v| v.ty() == b"object")).then_some(id);
            next.callable = callable;
            next.local = callable;
        }
        b"class"
            if TYPED
                && n.field(b"name").is_none()
                && n.child(b"class_heritage").is_some() =>
        {
            // An anonymous class returned by a mixin factory has no declared
            // name. The first identifier under 'extends' names its base.
            let Some(name) = factory_name(n) else {
                return false;
            };
            next.scope = Some(out.emit(n, Kind::Class, None, name.text(src), 0));
            next.callable = false;
            next.local = false;
        }
        _ => return false,
    }
        true
    }
}

fn factory_name(n: Node) -> Option<Node> {
    let mut p = n.parent()?;
    if p.ty() == b"return_statement" {
        p = p.parent()?.parent()?;
    }
    match p.ty() {
        b"function_declaration" => p.field(b"name"),
        b"arrow_function" | b"function_expression" => p.parent()?.field(b"name"),
        _ => None,
    }
}
