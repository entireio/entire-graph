//! Persistent change-analysis worker. One request at a time per pipe.
//! Each field (path, language, source) starts with its u32 little-endian
//! byte length. Source bytes go directly to the grammar, including NULs.
//! A response is one private JSON record, flushed before the next request.
use crate::model::{Diagnostic, Entity, File};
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

fn serve(mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut sequence = 0;
    while !input.fill_buf()?.is_empty() {
        // Git paths can contain non-UTF8 bytes. The Go caller retains the
        // original path for reporting and selects the language before dispatch.
        let path = String::from_utf8_lossy(&field(&mut input, 4 << 20)?).into_owned();
        let language = String::from_utf8(field(&mut input, 64)?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let content = field(&mut input, 4 << 20)?;
        let language = if language == "V" && path.to_ascii_lowercase().ends_with(".v") {
            crate::inventory::classify_content(&language, &content).to_owned()
        } else {
            language
        };
        let file = File {
            path,
            language,
            content,
            ..Default::default()
        };
        let unclassified = file.language == "Apex"
            && crate::syntax::apex::unrelated_class(&file.path, &file.content);
        // Raw changes always need the full grammar, including C/C++.
        let parsed = match file.language.as_str() {
            _ if unclassified => Default::default(),
            "C" | "C++" => crate::syntax::c_family::parse(&file),
            _ => crate::parse(&file),
        };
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
