//! Persistent change-analysis worker. One request at a time per pipe.
//! Each field (path, language, source) starts with its u32 little-endian
//! byte length. Source bytes go directly to the grammar, including NULs.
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
        let content = field(&mut input, 4 << 20)?;
        let lower = path.to_ascii_lowercase();
        let language = if let Some(refined) =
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
        let file = File {
            path,
            language,
            content,
            ..Default::default()
        };
        let unclassified = (file.language == "Apex"
            && crate::syntax::apex::unrelated_class(&file.path, &file.content))
            || (file.language == "Pascal"
                && crate::pascal::unrelated_include(&file.path, &file.content))
            || crate::fallback::scripts::unclassified(&file.path, &file.language, &file.content);
        // Raw changes always need the full grammar, including C/C++.
        let mut parsed = match file.language.as_str() {
            _ if unclassified => Default::default(),
            "C" | "C++" => crate::syntax::c_family::parse(&file),
            _ => crate::parse(&file),
        };
        combine_diagnostics(&mut parsed);
        let change = (!unclassified)
            .then(|| {
                crate::syntax::change::keys(
                    &file.path,
                    &file.language,
                    &file.content,
                    &parsed.entities,
                )
            })
            .flatten();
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
