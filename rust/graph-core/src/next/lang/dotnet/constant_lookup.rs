use super::*;

// C# generic type arguments in code, such as `Get<Widget>()`,
// `new List<Widget>()` or `List<Widget> items = ...`.
pub(super) fn csharp_type_arguments(
    masked: &str,
    sites: &mut Vec<(usize, String, &'static str, &'static str, bool)>,
) {
    for m in re!(r"[A-Za-z_]\w*<").find_iter(masked) {
        let open = m.end() - 1;
        // Type arguments hold only names and punctuation, so the scan stops
        // at the first other byte: a comparison never runs far.
        let mut depth = 0usize;
        let mut close = None;
        for (i, &b) in masked.as_bytes()[open..].iter().enumerate() {
            match b {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                b if b.is_ascii_alphanumeric() || b" _.,[]?\t\r\n".contains(&b) => {}
                _ => break,
            }
        }
        let Some(close) = close.filter(|&c| c > open + 1) else {
            continue;
        };
        let args = &masked[open + 1..close];
        let after = masked[close + 1..].trim_start();
        let declaration = re!(r"^[A-Za-z_]\w*\s*(?:[=;,)]|\bin\b)").is_match(after);
        if !(after.starts_with('(') || after.starts_with('.') || declaration) {
            continue;
        }
        // A qualified argument keeps its qualifier, which the resolver binds
        // by namespace or not at all.
        for name in type_paths(args) {
            let offset = name.as_ptr() as usize - masked.as_ptr() as usize;
            sites.push((offset, name.into(), "USES_TYPE", "type argument", true));
        }
    }
}
