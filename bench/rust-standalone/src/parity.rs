//! Test-only interface for the in-package Go parser assertions. This is
//! excluded from the standalone build, including performance measurements.
use crate::{model::File, parse};
use serde::Deserialize;
use serde_json::json;
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
struct Request {
    path: String,
    language: String,
    source: String,
}

pub(crate) fn dispatch() -> bool {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("--parity-parse")) {
        return false;
    }
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let req: Request =
            serde_json::from_str(&line.expect("read parser input")).expect("parse request");
        let file = File {
            path: req.path,
            language: req.language,
            content: req.source.into_bytes(),
            ..Default::default()
        };
        // Raw ParseWithStatusCtx uses the full C/C++ grammar. Production fast
        // snapshots go through the separate structural scanner in parse().
        let parsed = match file.language.as_str() {
            "C" | "C++" => crate::syntax::c_family::parse(&file),
            _ => parse(&file),
        };
        let entities=parsed.entities.iter().map(|s|json!({
            "kind":s.kind,"name":s.name,"signature":s.signature,"start_line":s.start_line,
            "end_line":s.end_line,"body_hash":s.body_hash,"fingerprint":s.fingerprint,
            "nameLine":s.name_line, "local":s.local,"bodyless":s.bodyless,"start":s.source_start_byte,"end":s.source_end_byte,
            "parameterNames":s.parameter_names,
            "parameterNamesKnown":s.parameter_names.is_some(),
            "similarity_source":if file.language == "Julia" {
                std::str::from_utf8(&file.content[s.source_start_byte..s.source_end_byte])
                    .expect("Julia definition must span valid UTF-8")
            } else { "" }
        })).collect::<Vec<_>>();
        let output = json!({"language":file.language,"entities":entities,"failures":parsed.failures,"warnings":parsed.warnings});
        writeln!(out, "{output}").expect("write parser result");
        out.flush().expect("flush parser result");
    }
    true
}
