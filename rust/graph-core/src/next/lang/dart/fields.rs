//! Typed instance fields of a Dart class. A method, qualified type, generic
//! parameter or inferred initializer does not establish a local nominal type.
use super::*;

pub(super) fn fields(n: Node, src: &[u8], sites: &mut Sites) {
    let (Some(class), Some(body)) = (n.field(b"name"), n.field(b"body")) else {
        return;
    };
    let params = n.child(b"type_parameters");
    for field in body.children() {
        if field.ty() != b"declaration" || field.has_error() {
            continue;
        }
        let (Some(ty), Some(vars)) = (
            field.child(b"type_identifier"),
            field.child(b"initialized_identifier_list"),
        ) else {
            continue;
        };
        let name = ty.text_str(src);
        if matches!(name, "dynamic" | "void" | "Never")
            || field
                .all_children()
                .iter()
                .any(|c| matches!(c.ty(), b"." | b"static"))
            || params.is_some_and(|p| {
                p.children().iter().any(|param| {
                    param
                        .child(b"type_identifier")
                        .is_some_and(|id| id.text(src) == ty.text(src))
                })
            })
        {
            continue;
        }
        for var in vars.children() {
            if var.ty() == b"initialized_identifier" {
                if let Some(id) = var.child(b"identifier") {
                    sites.dart_fields.push((
                        class.text_str(src).into(),
                        id.text_str(src).into(),
                        name.into(),
                    ));
                }
            }
        }
    }
}

#[test]
fn dart_nominal_fields_exclude_static_generic_and_qualified_receivers() {
    let src = br#"class Owner<T> {
        final Sink<int> _output;
        Worker? job;
        T unknown;
        lib.Worker qualified;
        static Worker shared = Worker();
        void act(Other job) { _output.add(4); job?.run(); job!.stop(); }
    }"#;
    let parsed = crate::syntax::parse("field.dart", "Dart", src);
    let facts = parsed.module_sites.expect("Dart module facts");
    assert!(facts.calls.iter().any(|c| c.name == "job.stop"));
    assert_eq!(
        facts.dart_fields,
        [
            ("Owner".into(), "_output".into(), "Sink".into()),
            ("Owner".into(), "job".into(), "Worker".into())
        ]
    );
    let job = facts
        .calls
        .iter()
        .find(|c| c.name == "job.run")
        .expect("conditional selector");
    assert!(facts.locals["job"]
        .iter()
        .any(|l| l.scope.contains(&job.span.start)));
}
