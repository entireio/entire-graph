//! Names supplied by an enclosing binding rather than a declaration keyword.
use super::*;

pub(super) fn binding(
    n: Node,
    src: &[u8],
    lang: u32,
    ctx: Context,
    out: &mut Declarations,
    next: &mut Context,
) -> bool {
    match n.ty() {
        b"const_spec" | b"var_spec" if lang == Language::Go as u32 && !ctx.local => {
            // Only the direct identifiers are bindings. Type names and initializer
            // expressions live under their own nodes. Exclude function literals.
            let parent = n.parent();
            let declaration = if ctx.parent == b"var_spec_list" {
                parent.and_then(Node::parent)
            } else {
                parent
            };
            if declaration
                .and_then(Node::parent)
                .is_some_and(|p| p.ty() == b"source_file")
            {
                for name in n.children().into_iter().filter(|c| c.ty() == b"identifier") {
                    if !matches!(name.text(src), b"_" | b"") {
                        out.emit(n, Kind::Variable, None, name.text(src), 0);
                    }
                }
            }
        }
        b"variable_declarator"
            if lang == Language::JavaScript as u32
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
            if lang == Language::JavaScript as u32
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
            if !callable && out.rows.len() - ctx.scope.unwrap() > MEMBER_BUDGET {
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
            if lang == Language::TypeScript as u32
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
