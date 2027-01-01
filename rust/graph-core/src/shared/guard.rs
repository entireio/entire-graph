fn worker_failure(path: &str, language: &str, code: &str, detail: String) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity: "warning".into(),
        file_path: path.into(),
        language: language.into(),
        effect_scope: "file".into(),
        effect_on_semantic_completeness: "file worker failed; semantic facts may be missing".into(),
        detail,
    }
}

fn process_guarded<T: Default>(f: &mut File, parse: impl FnOnce(&mut File) -> T) -> T {
    let result = syntax::isolation::guard(|| {
        if f.cached || !f.symbols.is_empty() {
            syntax::isolation::retain_declarations();
        }
        let items = parse(f);
        if syntax::isolation::secondary_timeout()
            && !f.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT")
        {
            f.failures.push(syntax::diagnostic(
                &f.path,
                "E_PARSE_TIMEOUT",
                "native parsing exhausted the file budget during a secondary scan".into(),
            ));
        }
        items
    });
    let (code, detail) = match result {
        Ok(items) => return items,
        Err(fault) => fault,
    };
    // Discard all partially rewritten source views, cached symbols and
    // resolver inputs. Only the file's inventory record survives an unwind.
    let failure = worker_failure(&f.path, &f.language, code, detail);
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

// Catch only a grouped primary deadline here, while the input is still
// intact. Use the scheduler's ordered, bounded retry queue. All other
// faults continue to the file guard, including a second deadline.
fn grouped_declarations<V>(
    grouped: bool,
    file: &mut File,
    parse: impl FnOnce(&mut File) -> (Parsed, Option<V>),
) -> (Parsed, Option<V>) {
    if !grouped {
        return parse(file);
    }
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parse(file))) {
        Ok(parsed) => parsed,
        Err(reason) => match reason.downcast::<syntax::isolation::Fault>() {
            Ok(fault) if fault.0 == "E_PARSE_BUDGET" => (
                Parsed {
                    failures: vec![worker_failure(&file.path, &file.language, fault.0, fault.1)],
                    ..Default::default()
                },
                None,
            ),
            Ok(fault) => std::panic::resume_unwind(fault),
            Err(other) => std::panic::resume_unwind(other),
        },
    }
}

fn retryable_timeout(parsed: &Parsed) -> bool {
    // A second primary parse can lose declarations from a usable tree.
    !parsed.recovery_timed_out
        && !syntax::isolation::secondary_timeout()
        && parsed
            .failures
            .iter()
            .any(|d| matches!(d.code.as_str(), "E_PARSE_TIMEOUT" | "E_PARSE_BUDGET"))
}
