//! Source text that is not UTF-8 is decoded before any parser reads it.
//!
//! Every parser works on UTF-8 bytes. A UTF-16 file handed over unchanged has
//! a NUL byte beside every ASCII character and yields no symbols, and a
//! Windows-1252 file loses each identifier at its first accented letter. Line
//! breaks survive decoding, so line numbers still refer to the file on disk.
use crate::model::Diagnostic;

pub(crate) const UNSUPPORTED: &str = "E_UNSUPPORTED_ENCODING";
pub(crate) const UNDECODED: &str = "W_UNDECODED_SOURCE";

// Check the wire format before single-byte decoding can expand a packet.
// Require repeated sync and adaptation/payload flags plus non-text bytes.
fn transport_stream(data: &[u8]) -> bool {
    data.len() >= 3 * 188
        && data
            .chunks_exact(188)
            .all(|packet| packet[0] == 0x47 && packet[3] & 0x30 != 0)
        && (std::str::from_utf8(data).is_err()
            || data
                .iter()
                .any(|&b| matches!(b, 0..=8 | 14..=26 | 28..=31 | 127)))
}

/// Test the decoded source, so zero bytes in a wide encoding do not
/// count. Keep the same content policy as the host's pre-dispatch check.
pub(crate) fn binary(data: &[u8]) -> bool {
    if transport_stream(data) {
        return true;
    }
    let control = |b: &u8| matches!(*b, 0..=8 | 14..=26 | 28..=31 | 127);
    if data.contains(&0) {
        // An unmarked wide Latin-1 stream is text. Leave its decoding
        // and diagnostics unchanged.
        let low = usize::from(data[0] == 0);
        if data.len() % 2 == 0
            && data.chunks_exact(2).any(|pair| pair[low].is_ascii())
            && data.chunks_exact(2).all(|pair| {
                pair[1 - low] == 0 && matches!(pair[low], 9..=13 | 32..=126 | 160..=255)
            })
        {
            return false;
        }
    } else {
        let controls = data.iter().copied().filter(control).count();
        if controls < 4 || controls <= data.len() / 20 {
            return false;
        }
    }
    // Local damage can leave declarations intact on other lines.
    let clean: usize = data
        .split_inclusive(|&b| b == b'\n')
        .filter(|line| {
            line.ends_with(b"\n") && std::str::from_utf8(line).is_ok() && !line.iter().any(control)
        })
        .map(|line| line.len())
        .sum();
    clean <= data.len() / 2
}

pub(crate) fn binary_failure(path: &str, language: &str) -> Diagnostic {
    Diagnostic {
        code: "E_BINARY".into(),
        severity: "warning".into(),
        file_path: path.into(),
        language: language.into(),
        effect_scope: "file".into(),
        effect_on_semantic_completeness: "file record emitted but symbol parsing skipped".into(),
        detail: "binary content detected before parsing".into(),
    }
}

/// Why a source could not be decoded. A byte-order mark declares the
/// encoding, so a source it misdescribes (`marked`) is not parsed at all.
/// Unmarked text in some other encoding (Shift-JIS, GBK, a stray byte) is
/// parsed as it is, as before decoding existed, so its ASCII identifiers
/// survive.
#[derive(Debug, PartialEq)]
pub(crate) struct Undecodable {
    pub(crate) detail: String,
    pub(crate) marked: bool,
}

/// Returns `Ok(None)` for content parsed as is, `Ok(Some(utf8))` for content
/// decoded from another encoding, and `Err` for content that is neither UTF-8
/// nor decodable here.
///
/// A file whose well-formed multi-byte UTF-8 characters outnumber its invalid
/// bytes is damaged UTF-8 and stays as it is: decoding it as Windows-1252
/// would garble the identifiers it spells correctly. Otherwise a stray valid
/// sequence (`é…”` in Windows-1252 is `E9 85 94`) does not stop decoding.
pub(crate) fn decode(data: &[u8]) -> Result<Option<Vec<u8>>, Undecodable> {
    let marked = |detail| Undecodable {
        detail,
        marked: true,
    };
    // UTF-32 marks first: the UTF-32LE mark begins with the UTF-16LE one.
    if let Some(rest) = data.strip_prefix(&[0xFF, 0xFE, 0, 0]) {
        return utf32(rest, u32::from_le_bytes, "UTF-32LE")
            .map(Some)
            .map_err(marked);
    }
    if let Some(rest) = data.strip_prefix(&[0, 0, 0xFE, 0xFF]) {
        return utf32(rest, u32::from_be_bytes, "UTF-32BE")
            .map(Some)
            .map_err(marked);
    }
    if let Some(rest) = data.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes, "UTF-16LE")
            .map(Some)
            .map_err(marked);
    }
    if let Some(rest) = data.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes, "UTF-16BE")
            .map(Some)
            .map_err(marked);
    }
    if transport_stream(data) || std::str::from_utf8(data).is_ok() {
        return Ok(None);
    }
    let (mut multibyte, mut invalid) = (0, 0);
    for chunk in data.utf8_chunks() {
        multibyte += chunk.valid().chars().filter(|c| !c.is_ascii()).count();
        invalid += chunk.invalid().len();
    }
    if multibyte > invalid {
        return Ok(None);
    }
    let unmarked = |detail| Undecodable {
        detail,
        marked: false,
    };
    if data.contains(&0) {
        return Err(unmarked(
            "source is not UTF-8 and contains NUL bytes; UTF-16 and UTF-32 \
             are decoded only with a byte-order mark"
                .into(),
        ));
    }
    windows_1252(data).map(Some).map_err(unmarked)
}

/// Decodes the leading bytes of a file holding a UTF-16 or UTF-32 byte-order
/// mark, for routing by its first line. The prefix is cut back to whole code
/// units, and past a split surrogate pair, first. Other text needs no
/// decoding for that: a shebang line is ASCII in every encoding decoded here.
pub(crate) fn decode_prefix(prefix: &[u8]) -> Option<Vec<u8>> {
    let unit = if prefix.starts_with(&[0xFF, 0xFE, 0, 0]) || prefix.starts_with(&[0, 0, 0xFE, 0xFF])
    {
        4
    } else if prefix.starts_with(&[0xFF, 0xFE]) || prefix.starts_with(&[0xFE, 0xFF]) {
        2
    } else {
        return None;
    };
    let mut whole = &prefix[..prefix.len() - prefix.len() % unit];
    for _ in 0..2 {
        if let Ok(Some(text)) = decode(whole) {
            return Some(text);
        }
        if whole.len() < unit {
            break;
        }
        whole = &whole[..whole.len() - unit];
    }
    None
}

/// The diagnostic for a source `decode` refused: a partial failure for a
/// marked source, which is not parsed, and a warning for an unmarked one,
/// which is parsed as it is.
pub(crate) fn diagnostic(path: &str, problem: Undecodable) -> Diagnostic {
    let (code, effect) = if problem.marked {
        (
            UNSUPPORTED,
            "file record emitted but symbol parsing skipped",
        )
    } else {
        (
            UNDECODED,
            "file parsed as it is; identifiers and text outside ASCII may be lost",
        )
    };
    Diagnostic {
        code: code.into(),
        severity: "warning".into(),
        file_path: path.into(),
        effect_on_semantic_completeness: effect.into(),
        effect_scope: "file".into(),
        detail: problem.detail,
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
            #[serde(default)]
            marked: bool,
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
                (Err(got), None, Some(want)) => {
                    assert!(got.detail.contains(want), "{}: {got:?}", case.name);
                    assert_eq!(got.marked, case.marked, "{}", case.name);
                }
                (got, _, _) => panic!("{}: {got:?}", case.name),
            }
        }
    }

    #[test]
    fn prefixes_decode_to_whole_characters() {
        let text = "#!/usr/bin/env python3\nx = '\u{1F600}'\n";
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        // Cut inside the surrogate pair of the emoji, and at an odd byte.
        let cut = 2 + 2 * text.find('\u{1F600}').unwrap() + 3;
        let decoded = decode_prefix(&utf16[..cut]).unwrap();
        assert!(decoded.starts_with(b"#!/usr/bin/env python3\nx = '"));
        assert_eq!(decode_prefix(b"#!/bin/sh\n"), None);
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
        assert!(decode(bare).unwrap_err().detail.contains("byte-order mark"));
        // A byte Windows-1252 leaves unassigned.
        assert!(decode(b"x = '\x81\xE9'\n")
            .unwrap_err()
            .detail
            .contains("0x81"));
        // A truncated UTF-16 file and a lone surrogate.
        let mut odd = bom16(true);
        odd.push(b'x');
        assert!(decode(&odd).unwrap_err().detail.contains("odd number"));
        assert!(decode(&[0xFF, 0xFE, 0x00, 0xD8, b'a', 0])
            .unwrap_err()
            .detail
            .contains("unpaired surrogate"));
    }
}

#[test]
fn wide_text_keeps_its_encoding_warning() {
    for data in [b"a\0\xe9\0c\0", b"\0a\0\xe9\0c"] {
        assert!(!binary(data));
        assert!(matches!(
            decode(data),
            Err(Undecodable { marked: false, .. })
        ));
    }
    assert!(binary(b"\0a\0\x81\0c"));
    assert!(binary(b"\0\xff\0\xff"));
}

#[test]
fn transport_packets_keep_their_wire_boundaries() {
    let mut packet = [0xff; 188];
    packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
    let bytes = packet.repeat(7);
    assert!(binary(&bytes));
    assert!(matches!(decode(&bytes), Ok(None)));
    let mut line = [b' '; 188];
    line[0] = b'G';
    assert!(!binary(&line.repeat(7)));
}
