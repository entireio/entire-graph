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
    written: Vec<String>,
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
        let path = String::from_utf8_lossy(&field(&mut input, 4 << 20)?).into_owned();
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
        let lower = path.to_ascii_lowercase();
        // `=Language`: the host decided a `.m` file's language for its
        // repository or folder; only the Objective-C guard applies.
        let language = if let Some(decided) = language.strip_prefix('=') {
            crate::inventory::m_verdict::decided_language(decided, &content)
                .map_or_else(|| decided.to_owned(), str::to_owned)
        } else if let Some(refined) =
            crate::inventory::shared_extension_language(&path, &language, &content)
        {
            refined.to_owned()
        } else if (language == "V" && lower.ends_with(".v"))
            || (language == "Puppet" && lower.ends_with(".pp"))
        {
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
        if undecodable.is_none() && crate::encoding::binary(&file.content) {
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
            let mut parsed = match file.language.as_str() {
                _ if unclassified => Default::default(),
                _ if undecodable.is_some() => Parsed {
                    failures: undecodable.take().into_iter().collect(),
                    ..Default::default()
                },
                // The host sends a sniffed header language; the grammar can still
                // find Objective-C in a header it sent as C.
                "C" | "C++" => crate::syntax::c_family::parse_refined(&mut file),
                _ => crate::parse_keeping(&file, Some(&mut tree)),
            };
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
            let failure = Diagnostic {
                code: code.into(),
                severity: "warning".into(),
                file_path: file.path.clone(),
                language: file.language.clone(),
                effect_scope: "file".into(),
                effect_on_semantic_completeness:
                    "file worker failed; semantic facts may be missing".into(),
                detail,
            };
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
        serde_json::to_writer(
            &mut output,
            &Response {
                sequence,
                unclassified,
                language: &file.language,
                entities: &parsed.entities,
                failures: &parsed.failures,
                warnings: &parsed.warnings,
                change,
                written: parsed
                    .entities
                    .iter()
                    .map(|e| {
                        e.id_signature
                            .as_deref()
                            .map(crate::model::hash)
                            .unwrap_or_default()
                    })
                    .collect(),
            },
        )?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

pub(crate) fn run() -> io::Result<()> {
    serve(io::stdin().lock(), io::BufWriter::new(io::stdout().lock()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svelte_change_reports_both_scripts_in_one_diagnostic() {
        let mut input = Vec::new();
        for source in [
            "<script module>\nconst a = ;\n</script>\n<script lang='ts'>\nconst b: number = ;\n</script>",
            "<script>function ok() {}</script>",
        ] {
            for field in ["Page.svelte", "Svelte", source] {
                input.extend((field.len() as u32).to_le_bytes());
                input.extend(field.as_bytes());
            }
        }
        let mut output = Vec::new();
        serve(&input[..], &mut output).unwrap();
        let replies: Vec<_> = serde_json::Deserializer::from_slice(&output)
            .into_iter::<serde_json::Value>()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(replies.len(), 2);
        let failure = &replies[0]["failures"];
        assert_eq!(failure.as_array().unwrap().len(), 1);
        assert_eq!(replies[0]["warnings"], serde_json::json!([]));
        assert_eq!(failure[0]["code"], "E_PARSE_ERROR");
        assert_eq!(failure[0]["file_path"], "Page.svelte");
        let detail = failure[0]["detail"].as_str().unwrap();
        assert!(
            detail.contains("line 2 ") && detail.contains("line 5 "),
            "{detail}"
        );
        assert_eq!(replies[1]["sequence"], 2);
        assert_eq!(replies[1]["failures"], serde_json::json!([]));
        assert_eq!(replies[1]["warnings"], serde_json::json!([]));
    }

    #[test]
    fn shared_extensions_follow_content_in_changes() {
        let mut input = Vec::new();
        for request in [
            [
                "foo.m",
                "Objective-C",
                "function y = foo(x)\n  y = x;\nend\n",
            ],
            [
                "ctrl.m",
                "Objective-C",
                "@implementation Foo\n- (int)bar { return 1; }\n@end\n",
            ],
            ["shader.fs", "F#", "#version 330\nvoid main() {}\n"],
            ["a.fs", "F#", "module M\nlet f x = x + 1\n"],
        ] {
            for field in request {
                input.extend((field.len() as u32).to_le_bytes());
                input.extend(field.as_bytes());
            }
        }
        let mut output = Vec::new();
        serve(&input[..], &mut output).unwrap();
        let replies: Vec<_> = serde_json::Deserializer::from_slice(&output)
            .into_iter::<serde_json::Value>()
            .collect::<Result<_, _>>()
            .unwrap();
        let languages: Vec<_> = replies.iter().map(|r| r["language"].clone()).collect();
        assert_eq!(languages, ["MATLAB", "Objective-C", "GLSL", "F#"]);
        for reply in &replies {
            assert_eq!(reply["failures"], serde_json::json!([]), "{reply}");
        }
    }

    #[test]
    fn syntax_errors_take_precedence_over_partial_results_and_warnings() {
        let issue = |code: &str, detail: &str| Diagnostic {
            code: code.into(),
            detail: detail.into(),
            ..Default::default()
        };
        let mut parsed = Parsed {
            failures: vec![
                issue("E_PARSE_DEPTH_EXCEEDED", "module depth limit"),
                issue("E_PARSE_ERROR", "instance syntax error"),
            ],
            warnings: vec![issue("W_OTHER", "additional warning")],
            ..Default::default()
        };
        combine_diagnostics(&mut parsed);
        assert!(parsed.warnings.is_empty());
        assert_eq!(parsed.failures.len(), 1);
        assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        for expected in [
            "instance syntax error",
            "AST nesting also exceeded",
            "module depth limit",
            "W_OTHER",
            "additional warning",
        ] {
            assert!(parsed.failures[0].detail.contains(expected));
        }
    }

    #[test]
    fn decodes_other_encodings_and_names_undecodable_sources() {
        let text = "def größe():\n    return 1\n";
        let utf16: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        let mut input = Vec::new();
        for source in [
            text.as_bytes(),
            &utf16,
            b"def a():\n    return '\x81'\n",
            b"\xff\xfed\x00e\x00f",
        ] {
            for field in [b"a.py".as_slice(), b"Python", source] {
                input.extend((field.len() as u32).to_le_bytes());
                input.extend(field);
            }
        }
        let mut output = Vec::new();
        serve(&input[..], &mut output).unwrap();
        let replies: Vec<serde_json::Value> = serde_json::Deserializer::from_slice(&output)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(replies[0]["entities"][0]["name"], "größe");
        assert_eq!(replies[1]["entities"], replies[0]["entities"]);
        assert_eq!(replies[1]["failures"], serde_json::json!([]));
        // Unmarked and undecodable: parsed as it is, with a warning.
        assert_eq!(replies[2]["entities"][0]["name"], "a");
        assert_eq!(replies[2]["failures"], serde_json::json!([]));
        assert_eq!(replies[2]["warnings"][0]["code"], "W_UNDECODED_SOURCE");
        // A malformed UTF-16 source behind its mark is not parsed.
        assert_eq!(replies[3]["entities"], serde_json::json!([]));
        assert_eq!(replies[3]["failures"][0]["code"], "E_UNSUPPORTED_ENCODING");
    }

    #[test]
    fn rejects_incomplete_and_oversize_frames() {
        for input in [&[1u8][..], &[0xff; 4], &[1, 0, 0, 0, b'x']] {
            assert!(serve(input, io::sink()).is_err());
        }
        assert!(serve(&[][..], io::sink()).is_ok());
    }

    #[test]
    fn verilog_and_v_changes_share_the_inventory_classifier() {
        for (source, language, kind, error) in [
            (
                "module main;\nstruct User { name string }",
                "V",
                "document",
                false,
            ),
            ("module main;\nwire clk;", "Verilog", "module", true),
            ("module main; endmodule", "Verilog", "module", false),
        ] {
            let mut input = Vec::new();
            for field in ["sample.v", "V", source] {
                input.extend((field.len() as u32).to_le_bytes());
                input.extend(field.as_bytes());
            }
            let mut output = Vec::new();
            serve(&input[..], &mut output).unwrap();
            let reply: serde_json::Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(reply["language"], language, "{source}");
            assert_eq!(reply["entities"][0]["kind"], kind, "{source}");
            assert_eq!(
                reply["failures"].as_array().unwrap().len(),
                usize::from(error),
                "{source}"
            );
        }
    }
}

#[cfg(test)]
#[path = "raw_change_tests.rs"]
mod change_tests;
