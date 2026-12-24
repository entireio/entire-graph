//! Source text that is not UTF-8 is decoded before any parser reads it.
//!
//! Every parser works on UTF-8 bytes. A UTF-16 file handed over unchanged has
//! a NUL byte beside every ASCII character and yields no symbols, and a
//! Windows-1252 file loses each identifier at its first accented letter. Line
//! breaks survive decoding, so line numbers still refer to the file on disk.
use crate::model::Diagnostic;

pub(crate) const UNSUPPORTED: &str = "E_UNSUPPORTED_ENCODING";

/// Returns `Ok(None)` for content parsed as is, `Ok(Some(utf8))` for content
/// decoded from another encoding, and `Err(detail)` for content that is
/// neither UTF-8 nor decodable here.
///
/// A file that is mostly well-formed UTF-8 with a few stray bytes stays as it
/// is: decoding it as Windows-1252 would garble the identifiers it spells
/// correctly.
pub(crate) fn decode(data: &[u8]) -> Result<Option<Vec<u8>>, String> {
    // UTF-32 marks first: the UTF-32LE mark begins with the UTF-16LE one.
    if let Some(rest) = data.strip_prefix(&[0xFF, 0xFE, 0, 0]) {
        return utf32(rest, u32::from_le_bytes, "UTF-32LE").map(Some);
    }
    if let Some(rest) = data.strip_prefix(&[0, 0, 0xFE, 0xFF]) {
        return utf32(rest, u32::from_be_bytes, "UTF-32BE").map(Some);
    }
    if let Some(rest) = data.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes, "UTF-16LE").map(Some);
    }
    if let Some(rest) = data.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes, "UTF-16BE").map(Some);
    }
    if std::str::from_utf8(data).is_ok() {
        return Ok(None);
    }
    if data.utf8_chunks().any(|c| !c.valid().is_ascii()) {
        return Ok(None);
    }
    if data.contains(&0) {
        return Err(
            "source is not UTF-8 and contains NUL bytes; UTF-16 and UTF-32 \
                    are decoded only with a byte-order mark"
                .into(),
        );
    }
    windows_1252(data).map(Some)
}

pub(crate) fn failure(path: &str, detail: String) -> Diagnostic {
    Diagnostic {
        code: UNSUPPORTED.into(),
        severity: "warning".into(),
        file_path: path.into(),
        effect_on_semantic_completeness: "file record emitted but symbol parsing skipped".into(),
        effect_scope: "file".into(),
        detail,
        ..Default::default()
    }
}

fn utf16(data: &[u8], unit: fn([u8; 2]) -> u16, name: &str) -> Result<Vec<u8>, String> {
    if data.len() % 2 != 0 {
        return Err(format!("{name} source has an odd number of bytes"));
    }
    let units = data.chunks_exact(2).map(|c| unit([c[0], c[1]]));
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map(String::into_bytes)
        .map_err(|e| {
            format!(
                "{name} source has an unpaired surrogate {:#06x}",
                e.unpaired_surrogate()
            )
        })
}

fn utf32(data: &[u8], unit: fn([u8; 4]) -> u32, name: &str) -> Result<Vec<u8>, String> {
    if data.len() % 4 != 0 {
        return Err(format!(
            "{name} source has a length that is not a multiple of four bytes"
        ));
    }
    data.chunks_exact(4)
        .map(|c| {
            let value = unit([c[0], c[1], c[2], c[3]]);
            char::from_u32(value)
                .ok_or_else(|| format!("{name} source has an invalid code point {value:#x}"))
        })
        .collect::<Result<String, _>>()
        .map(String::into_bytes)
}

// Windows-1252 assigns 0x80-0x9F to punctuation and a few letters; the rest of
// the high half is Latin-1. Five bytes are unassigned, and text holding one is
// in some other encoding.
const HIGH: [Option<char>; 32] = [
    Some('\u{20AC}'),
    None,
    Some('\u{201A}'),
    Some('\u{0192}'),
    Some('\u{201E}'),
    Some('\u{2026}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{02C6}'),
    Some('\u{2030}'),
    Some('\u{0160}'),
    Some('\u{2039}'),
    Some('\u{0152}'),
    None,
    Some('\u{017D}'),
    None,
    None,
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201C}'),
    Some('\u{201D}'),
    Some('\u{2022}'),
    Some('\u{2013}'),
    Some('\u{2014}'),
    Some('\u{02DC}'),
    Some('\u{2122}'),
    Some('\u{0161}'),
    Some('\u{203A}'),
    Some('\u{0153}'),
    None,
    Some('\u{017E}'),
    Some('\u{0178}'),
];

fn windows_1252(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = String::with_capacity(data.len() + data.len() / 8);
    for &b in data {
        out.push(match b {
            0x80..=0x9F => HIGH[usize::from(b - 0x80)].ok_or_else(|| {
                format!("source is neither UTF-8 nor Windows-1252: byte {b:#04x} is unassigned in Windows-1252")
            })?,
            _ => char::from(b),
        });
    }
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "class Grüße:\n    def größe(self):\n        return '€'\n";

    fn bom16(le: bool) -> Vec<u8> {
        let mut out = if le {
            vec![0xFF, 0xFE]
        } else {
            vec![0xFE, 0xFF]
        };
        for unit in TEXT.encode_utf16() {
            out.extend(if le {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        out
    }

    fn cp1252(text: &str) -> Vec<u8> {
        text.chars()
            .map(|c| match c {
                '€' => 0x80,
                c => u8::try_from(u32::from(c)).unwrap(),
            })
            .collect()
    }

    // The Go host decodes displayed source by the same rule and runs the
    // same cases (TestDecodeSourceSharedCases).
    #[test]
    fn shared_cases_match_the_host() {
        #[derive(serde::Deserialize)]
        struct Case {
            name: String,
            input_hex: String,
            want: Option<String>,
            error: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Cases {
            cases: Vec<Case>,
        }
        let cases: Cases = serde_json::from_str(include_str!(
            "../../../internal/sem/testdata/source_encodings.json"
        ))
        .unwrap();
        assert!(cases.cases.len() > 10);
        for case in cases.cases {
            let input: Vec<u8> = (0..case.input_hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&case.input_hex[i..i + 2], 16).unwrap())
                .collect();
            match (decode(&input), &case.want, &case.error) {
                (Ok(None), None, None) => {}
                (Ok(Some(got)), Some(want), None) => {
                    assert_eq!(String::from_utf8(got).unwrap(), *want, "{}", case.name)
                }
                (Err(got), None, Some(want)) => assert!(got.contains(want), "{}: {got}", case.name),
                (got, _, _) => panic!("{}: {got:?}", case.name),
            }
        }
    }

    #[test]
    fn utf16_with_a_byte_order_mark_decodes_to_its_utf8_twin() {
        for le in [true, false] {
            assert_eq!(decode(&bom16(le)), Ok(Some(TEXT.as_bytes().to_vec())));
        }
    }

    #[test]
    fn utf32_with_a_byte_order_mark_decodes_to_its_utf8_twin() {
        let le: Vec<u8> = [0xFF, 0xFE, 0, 0]
            .into_iter()
            .chain(TEXT.chars().flat_map(|c| u32::from(c).to_le_bytes()))
            .collect();
        let be: Vec<u8> = [0, 0, 0xFE, 0xFF]
            .into_iter()
            .chain(TEXT.chars().flat_map(|c| u32::from(c).to_be_bytes()))
            .collect();
        assert_eq!(decode(&le), Ok(Some(TEXT.as_bytes().to_vec())));
        assert_eq!(decode(&be), Ok(Some(TEXT.as_bytes().to_vec())));
    }

    #[test]
    fn windows_1252_keeps_its_accented_letters() {
        assert_eq!(decode(&cp1252(TEXT)), Ok(Some(TEXT.as_bytes().to_vec())));
    }

    #[test]
    fn utf8_and_ascii_are_left_alone() {
        assert_eq!(decode(TEXT.as_bytes()), Ok(None));
        assert_eq!(decode(b"def plain():\n    return 1\n"), Ok(None));
        // A NUL inside valid UTF-8 is still UTF-8.
        assert_eq!(decode(b"x = '\0'\n"), Ok(None));
        // A UTF-8 byte-order mark is UTF-8.
        assert_eq!(decode("\u{FEFF}def f(): pass\n".as_bytes()), Ok(None));
    }

    #[test]
    fn damaged_utf8_is_not_reinterpreted() {
        let mut data = TEXT.as_bytes().to_vec();
        data.extend(b"# stray \xE9 byte\n");
        assert_eq!(decode(&data), Ok(None));
    }

    #[test]
    fn undecodable_sources_are_named() {
        // UTF-16 without a mark.
        let bare = &bom16(true)[2..];
        assert!(decode(bare).unwrap_err().contains("byte-order mark"));
        // A byte Windows-1252 leaves unassigned.
        assert!(decode(b"x = '\x81\xE9'\n").unwrap_err().contains("0x81"));
        // A truncated UTF-16 file and a lone surrogate.
        let mut odd = bom16(true);
        odd.push(b'x');
        assert!(decode(&odd).unwrap_err().contains("odd number"));
        assert!(decode(&[0xFF, 0xFE, 0x00, 0xD8, b'a', 0])
            .unwrap_err()
            .contains("unpaired surrogate"));
    }
}
