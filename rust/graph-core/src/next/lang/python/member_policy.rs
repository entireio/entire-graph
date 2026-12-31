use super::*;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        enabled: true,
        reads: Reads::Module,
        mask: Some(|_, text| crate::edges::python::mask(text)),
        import: Some(|pass, name, candidates| pass.python_import(name, candidates)),
        payload: Payload::Declared(|_| true),
        decoration: Some(Accept::Decorators),
        // The module already owns calls to decorator factories.
        accept_annotation: Some(|_, rest| !rest.trim_start().starts_with('(')),
        ..Rules::default()
    }
}
