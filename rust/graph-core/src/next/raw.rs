//! Persistent change-analysis worker. One request at a time per pipe.
//! Each field (path, language, source) starts with its u32 little-endian
//! byte length. The worker checks for binary content
//! once a UTF-16, UTF-32 or Windows-1252 source is decoded (see encoding.rs).
//! A response is one private JSON record, flushed before the next request.
use crate::model::{Diagnostic, Entity, File, Parsed};
use serde::Serialize;
use std::io::{self, BufRead, Read, Write};

#[derive(Serialize)]
struct Response<'a> {
    sequence: u64,
    unclassified: bool,
    language: &'a str,
    entities: &'a [Entity],
    failures: &'a [Diagnostic],
    warnings: &'a [Diagnostic],
    // Comment- and whitespace-insensitive keys aligned with `entities`.
    change: Option<crate::syntax::change::Change>,
    // Per entity, a digest of the signature as written when the shown one
    // redacts values (empty otherwise), so a diff without change keys still
    // sees password="a" become password="b" as a signature change. Only the
    // digest crosses the protocol, never the value.
    #[serde(serialize_with = "write_signatures")]
    written: &'a [Entity],
}

// A changed file can have many declarations. Serialize the per-declaration
// signatures in entity order without materializing a second Vec of strings.
fn write_signatures<S: serde::Serializer>(
    entities: &[Entity],
    output: S,
) -> Result<S::Ok, S::Error> {
    output.collect_seq(entities.iter().map(|e| {
        e.id_signature
            .as_deref()
            .map(crate::model::hash)
            .unwrap_or_default()
    }))
}

fn field(input: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let len = u32::from_le_bytes(size) as usize;
    if len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversize parse request",
        ));
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

// The change host accepts one status per file, even when component scripts
// were parsed independently. Leave the provider's separate diagnostics intact.
fn combine_diagnostics(parsed: &mut Parsed) {
    if parsed.failures.len() + parsed.warnings.len() <= 1 {
        return;
    }
    let issues = if parsed.failures.is_empty() {
        &mut parsed.warnings
    } else {
        // A syntax error makes recovered declarations untrustworthy even if
        // another script only hit a depth limit (a usable partial result).
        let primary = parsed
            .failures
            .iter()
            .position(|d| {
                !matches!(
                    d.code.as_str(),
                    "E_PARSE_DEPTH_EXCEEDED" | "E_UNSUPPORTED_LANGUAGE"
                )
            })
            .unwrap_or(0);
        parsed.failures.swap(0, primary);
        parsed.failures.append(&mut parsed.warnings);
        &mut parsed.failures
    };
    let mut status = issues.remove(0);
    for issue in issues.drain(..) {
        status.detail.push_str("; ");
        if issue.code != status.code {
            status.detail.push_str(&issue.code);
            status.detail.push_str(": ");
            // The host also recognizes this marker on a malformed tree.
            if issue.code == "E_PARSE_DEPTH_EXCEEDED" {
                status
                    .detail
                    .push_str("AST nesting also exceeded the walk limit; ");
            }
        }
        status.detail.push_str(&issue.detail);
    }
    issues.push(status);
}

fn serve(mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut sequence = 0;
    while !input.fill_buf()?.is_empty() {
        // Git paths can contain non-UTF8 bytes. The Go caller retains the
        // original path for reporting and selects the language before dispatch.
        let path = String::from_utf8(field(&mut input, 4 << 20)?)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        let language = String::from_utf8(field(&mut input, 64)?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut content = field(&mut input, 4 << 20)?;
        // A marked source that does not decode is not parsed; an unmarked
        // one is parsed as it is, with a warning.
        let (mut undecodable, mut undecoded) = (None, None);
        // The original bytes of a decoded source: its encoding is part of the
        // change, so it goes into the module key.
        let mut decoded_from = None;
        match crate::encoding::decode(&content) {
            Ok(None) => {}
            Ok(Some(text)) => decoded_from = Some(std::mem::replace(&mut content, text)),
            Err(problem) if problem.marked => {
                undecodable = Some(crate::encoding::diagnostic(&path, problem))
            }
            Err(problem) => undecoded = Some(crate::encoding::diagnostic(&path, problem)),
        }
        // `SQL;dialect;dbt`: what the host knows of the file's neighbours and
        // of the project around it. Either can be missing.
        let mut sql = None;
        let language = match language.strip_prefix("SQL;") {
            Some(known) => {
                let (dialect, dbt) = known.split_once(';').unwrap_or((known, ""));
                sql = Some(crate::syntax::sql_fallback::Surroundings {
                    dialect: dialect.to_owned(),
                    dbt: dbt == "dbt",
                });
                "SQL".to_owned()
            }
            None => language,
        };
        // `=Language`: the host decided a `.m` file's language for its
        // repository or folder; only the Objective-C guard applies.
        let language = if let Some(decided) = language.strip_prefix('=') {
            crate::inventory::m_verdict::decided_language(decided, &content)
                .map_or_else(|| decided.to_owned(), str::to_owned)
        } else if let Some(refined) =
            crate::inventory::shared_extension_language(&path, &language, &content)
        {
            refined.to_owned()
        } else if path.rsplit_once('.').is_some_and(|(_, suffix)| {
            (language == "V" && suffix.eq_ignore_ascii_case("v"))
                || (language == "Puppet" && suffix.eq_ignore_ascii_case("pp"))
        }) {
            crate::inventory::classify_content(&path, &language, &content).to_owned()
        } else {
            language
        };
        let mut file = File {
            path,
            language,
            content,
            ..Default::default()
        };
        if let Some(around) = &sql {
            crate::syntax::sql_fallback::decide(&mut file, around);
        }
        if undecodable.is_none() && crate::encoding::binary(&file.content) {
            undecoded = None;
            undecodable = Some(crate::encoding::binary_failure(&file.path, &file.language));
        }
        let (unclassified, parsed, change) = crate::syntax::isolation::guard(|| {
            let skip = undecodable.is_some();
            let unclassified = (file.language == "Apex"
                && crate::syntax::apex::unrelated_class(&file.path, &file.content))
                || (file.language == "Pascal"
                    && crate::pascal::unrelated_include(&file.path, &file.content))
                || crate::fallback::scripts::unclassified(
                    &file.path,
                    &file.language,
                    &file.content,
                );
            // Raw changes always need the full grammar, including C/C++.
            let mut tree = None;
            let backend = crate::syntax::families::lookup(&file.language);
            let mut parsed = match backend {
                _ if unclassified => Default::default(),
                _ if undecodable.is_some() => Parsed {
                    failures: undecodable.take().into_iter().collect(),
                    ..Default::default()
                },
                // The host sends a sniffed header language; the grammar can still
                // find Objective-C in a header it sent as C.
                Some((_, backend)) => backend.raw(&mut file, &mut tree),
                None => crate::fallback::parse_file(&file),
            };
            if !skip && sql.as_ref().is_some_and(|around| around.dbt) {
                crate::syntax::sql_templated::declare_model(&file, &mut parsed);
            }
            if !unclassified {
                parsed.warnings.extend(undecoded);
            }
            combine_diagnostics(&mut parsed);
            let change = (!unclassified && !skip)
                .then(|| {
                    crate::syntax::change::keys(
                        &file.path,
                        &file.language,
                        &file.content,
                        &parsed.entities,
                        tree.take(),
                    )
                })
                .flatten()
                .map(|mut change| {
                    if let Some(original) = &decoded_from {
                        change.mark_encoding(original);
                    }
                    change
                });
            (unclassified, parsed, change)
        })
        .unwrap_or_else(|(code, detail)| {
            let failure = crate::worker_failure(&file.path, &file.language, code, detail);
            (
                false,
                Parsed {
                    failures: vec![failure],
                    ..Default::default()
                },
                None,
            )
        });
        sequence += 1;
        crate::next::emit::row(
            &mut output,
            &Response {
                sequence,
                unclassified,
                language: &file.language,
                entities: &parsed.entities,
                failures: &parsed.failures,
                warnings: &parsed.warnings,
                change,
                written: &parsed.entities,
            },
        )?;
        output.flush()?;
    }
    Ok(())
}

/// Name the dialect that the neighbours of some SQL files have. The request is
/// a line with the number of these files, and then each with its path and
/// source as in `serve`. The reply says whether the other SQL files of the tree
/// are needed. If so they follow until the end of the input, and the second
/// reply has the dialects by path.
pub(crate) fn sql_context() -> io::Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    let mut line = String::new();
    input.read_line(&mut line)?;
    let count: usize = serde_json::from_str(&line)?;
    let mut context = crate::syntax::sql_fallback::Context::default();
    let mut file = |input: &mut io::StdinLock<'_>| -> io::Result<bool> {
        let path = String::from_utf8(field(input, 4 << 20)?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let content = field(input, 4 << 20)?;
        let decoded = crate::encoding::decode(&content).ok().flatten();
        Ok(context.add(path, decoded.as_deref().unwrap_or(&content)))
    };
    let mut need = false;
    for _ in 0..count {
        need |= file(&mut input)?;
    }
    crate::next::emit::row(&mut output, serde_json::json!({ "need": need }))?;
    output.flush()?;
    if need {
        while !input.fill_buf()?.is_empty() {
            file(&mut input)?;
        }
        crate::next::emit::row(&mut output, context.guesses(count))?;
    }
    output.flush()
}

pub(crate) fn run() -> io::Result<()> {
    serve(io::stdin().lock(), io::BufWriter::new(io::stdout().lock()))
}
