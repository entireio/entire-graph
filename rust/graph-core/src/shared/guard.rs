fn process_guarded<T: Default>(f: &mut File, parse: impl FnOnce(&mut File) -> T) -> T {
    let result = syntax::isolation::guard(|| parse(f));
    let (code, detail) = match result {
        Ok(items) => return items,
        Err(fault) => fault,
    };
    // Discard all partially rewritten source views, cached symbols and
    // resolver inputs. Only the file's inventory record survives an unwind.
    let failure = Diagnostic {
        code: code.into(),
        severity: "warning".into(),
        file_path: f.path.clone(),
        language: f.language.clone(),
        effect_scope: "file".into(),
        effect_on_semantic_completeness: "file worker failed; semantic facts may be missing".into(),
        detail,
    };
    *f = File {
        record_type: f.record_type,
        id: std::mem::take(&mut f.id),
        path: std::mem::take(&mut f.path),
        blob: std::mem::take(&mut f.blob),
        language: std::mem::take(&mut f.language),
        bytes: f.bytes,
        skip: true,
        failures: vec![failure],
        ..Default::default()
    };
    T::default()
}
