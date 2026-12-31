use super::*;

// The function-like macros the repository's headers define, read from the
// file the host names in ENTIRE_GRAPH_HEADER_MACROS_FILE (one per line).
// None when the host sent no list.
pub(super) fn header_macros() -> Option<&'static std::collections::HashSet<Vec<u8>>> {
    static MACROS: std::sync::OnceLock<Option<std::collections::HashSet<Vec<u8>>>> =
        std::sync::OnceLock::new();
    MACROS
        .get_or_init(|| {
            let path = std::env::var_os("ENTIRE_GRAPH_HEADER_MACROS_FILE")?;
            let list = std::fs::read(path).ok()?;
            Some(
                list.split(|&b| b == b'\n')
                    .map(<[u8]>::trim_ascii)
                    .filter(|n| !n.is_empty())
                    .map(<[u8]>::to_vec)
                    .collect(),
            )
        })
        .as_ref()
}

// Whether a callee name is spelled like a macro that may stringify its
// arguments: all capitals (the C macro convention), `str`/`xstr`, or a name
// with a stringifying word part (split at `_` and at a lowercase-uppercase
// change: `ck_assert`, `assertEquals`, `g_return_if_fail`, not `checksum`).
pub(super) fn macro_like(name: &[u8]) -> bool {
    let caps = name.iter().any(u8::is_ascii_uppercase) && !name.iter().any(u8::is_ascii_lowercase);
    if caps || matches!(name, b"str" | b"xstr") {
        return true;
    }
    let mut parts: Vec<Vec<u8>> = vec![Vec::new()];
    for (i, &b) in name.iter().enumerate() {
        let split =
            b == b'_' || (i > 0 && b.is_ascii_uppercase() && name[i - 1].is_ascii_lowercase());
        if split {
            parts.push(Vec::new());
        }
        if b != b'_' {
            if let Some(part) = parts.last_mut() {
                part.push(b.to_ascii_lowercase());
            }
        }
    }
    parts.iter().any(|p| {
        STRINGIFYING_WORDS
            .iter()
            .any(|w| w.as_bytes() == p.as_slice())
    })
}

// Names a C-family file defines or declares (prototypes included) as
// functions, plus the standard library functions.
pub(super) fn declared_functions(root: Node, src: &[u8], entities: &[Entity]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = C_LIBRARY_FUNCTIONS
        .iter()
        .map(|f| f.as_bytes().to_vec())
        .collect();
    out.extend(
        entities
            .iter()
            .filter(|e| matches!(e.kind.as_str(), "function" | "method"))
            .map(|e| {
                e.name
                    .rsplit(['.', ':'])
                    .next()
                    .unwrap_or(&e.name)
                    .as_bytes()
                    .to_vec()
            }),
    );
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.ty() == b"function_declarator" {
            if let Some(name) = n.field(b"declarator").filter(|d| d.ty() == b"identifier") {
                out.push(trim(name.text(src)).to_vec());
            }
        }
        stack.extend(n.all_children());
    }
    out
}

// Names defined as function-like macros (`#define NAME(`) in a C-family
// file.
pub(super) fn function_macros(src: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for line in src.split(|&b| b == b'\n') {
        let line = line.trim_ascii_start();
        let Some(rest) = line.strip_prefix(b"#") else {
            continue;
        };
        let Some(rest) = rest.trim_ascii_start().strip_prefix(b"define") else {
            continue;
        };
        let rest = rest.trim_ascii_start();
        let len = rest
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        if len > 0 && rest.get(len) == Some(&b'(') {
            out.push(rest[..len].to_vec());
        }
    }
    out
}
