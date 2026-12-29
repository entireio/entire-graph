use super::{Extent, FilePass, Names, Rules, Stage};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "R" => Rules {
            extent: Extent::Bytes,
            mask: Some(mask_nested_r),
            ..Rules::default()
        },
        "MATLAB" => Rules {
            project: Some(Stage::Matlab),
            pass: FilePass::ProjectOnly,
            ..Rules::default()
        },
        "Julia" => Rules {
            extent: Extent::Bytes,
            names: Names::Julia,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

// The nested function is scanned as its own caller. Preserve byte offsets
// for the enclosing function and keep its calls after the definition.
fn mask_nested_r(calls: &crate::edges::Calls<'_>, block: &str, offset: usize) -> Option<String> {
    if block.match_indices("function").nth(1).is_none() {
        return None;
    }
    let mut masked = None;
    for child in &calls.source.symbols {
        if child.kind != "function"
            || !child.local
            || child.source_start_byte <= offset
            || child.source_end_byte > offset + block.len()
        {
            continue;
        }
        let bytes = masked.get_or_insert_with(|| block.as_bytes().to_vec());
        for b in &mut bytes[child.source_start_byte - offset..child.source_end_byte - offset] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }
    String::from_utf8(masked?).ok()
}
