use super::{Recursion, Rules};

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        mask: Some(mask),
        augment: Some(augment),
        methods: true,
        recursion: Recursion::Generic,
        ..Rules::default()
    }
}

/// Account for bare calls with explicit type arguments, such as f::<T>(x).
pub(in crate::edges) fn generic_sites(
    bytes: &[u8],
    name: &[u8],
    uses: &[usize],
    calls: &mut Vec<usize>,
) {
    for &at in uses {
        let rest = &bytes[at + name.len()..];
        let Some(args) = rest.trim_ascii_start().strip_prefix(b"::") else {
            continue;
        };
        let Some(args) = args.trim_ascii_start().strip_prefix(b"<") else {
            continue;
        };
        let mut depth = 1usize;
        let mut end = None;
        for (i, &b) in args.iter().enumerate() {
            match b {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                b'(' | b')' | b'{' | b'}' | b';' => break,
                _ => {}
            }
        }
        if end.is_some_and(|e| args[e + 1..].trim_ascii_start().starts_with(b"(")) {
            calls.push(at);
        }
    }
    calls.sort_unstable();
    calls.dedup();
}

pub(in crate::edges::bind) fn mask(
    _: &crate::edges::Calls<'_>,
    block: &str,
    _: usize,
) -> Option<String> {
    crate::edges::modules::mask_codegen(block)
}

pub(in crate::edges::bind) fn augment<'a>(
    block: &'a str,
    scratch: &'a mut String,
    names: &mut std::collections::BTreeMap<&'a str, bool>,
) {
    if block.contains("::") {
        *scratch = crate::edges::resolver::masked(block);
        for cap in re!(r"\b([a-z_]\w*)\s*::\s*<[^()\n]+>\s*\(").captures_iter(scratch) {
            if let Some(name) = cap.get(1) {
                names.insert(name.as_str(), false);
            }
        }
    }
}
