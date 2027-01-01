//! CUDA and Metal use the C++ declaration and call readers. Give both the
//! same byte-aligned view, keeping the original source for symbol records.
use regex::bytes::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy)]
enum Format {
    Cuda,
    Metal,
}

fn format(path: &str) -> Option<Format> {
    let (_, ext) = path.rsplit_once('.')?;
    if ext.eq_ignore_ascii_case("cu") || ext.eq_ignore_ascii_case("cuh") {
        Some(Format::Cuda)
    } else if ext.eq_ignore_ascii_case("metal") {
        Some(Format::Metal)
    } else {
        None
    }
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).unwrap_or_else(|err| panic!("invalid kernel syntax pattern: {err}"))
}

static CUDA: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?-u)\b__(?:global|device|host|shared|constant|forceinline|noinline|restrict)__\b")
});
static METAL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?-u)\bkernel\s+void\b|\b(?:device|constant|threadgroup|thread)\b",
        r"|\[\[\s*(?:(?:buffer|texture|sampler)\s*\(\s*\d+\s*\)",
        r"|thread_position_in_grid|stage_in)\s*\]\]",
    ))
});

// The shallow probe and C++ projection must recognize the same attributes.
// Bound each scan by the next attribute so malformed input stays linear.
fn launch_bounds(code: &[u8]) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    static OPEN: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?-u)\b__launch_bounds__\s*\("));
    let mut opens = OPEN.find_iter(code).peekable();
    std::iter::from_fn(move || {
        while let Some(open) = opens.next() {
            let limit = opens.peek().map_or(code.len(), |next| next.start());
            if let Some(len) = bounds_len(&code[open.end()..limit]) {
                return Some(open.start()..open.end() + len);
            }
        }
        None
    })
}

// One to three nonempty expressions, including nested calls and casts.
// Leave incomplete lists for the parser to diagnose.
fn bounds_len(args: &[u8]) -> Option<usize> {
    let mut stack = Vec::new();
    let mut start = 0;
    let mut commas = 0;
    for (i, &byte) in args.iter().enumerate() {
        match byte {
            b';' => return None,
            b'(' => stack.push(b')'),
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            b',' | b')' if stack.is_empty() => {
                if args[start..i].trim_ascii().is_empty() {
                    return None;
                }
                if byte == b')' {
                    return Some(i + 1);
                }
                commas += 1;
                if commas > 2 {
                    return None;
                }
                start = i + 1;
            }
            b')' | b']' | b'}' => {
                if stack.pop() != Some(byte) {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn first_bounds(path: &str, src: &[u8]) -> Option<std::ops::Range<usize>> {
    if !matches!(format(path), Some(Format::Cuda)) {
        return None;
    }
    launch_bounds(&crate::c::strip(src)).next()
}

pub(crate) fn has_launch_bounds(path: &str, src: &[u8]) -> bool {
    first_bounds(path, src).is_some()
}

// The original signature retains the attribute. Skip its parentheses when
// finding function parameters, without hiding type uses in the signature.
pub(crate) fn declarator<'a>(path: &str, signature: &'a str) -> &'a str {
    if let Some(bounds) = first_bounds(path, signature.as_bytes()) {
        if !signature[..bounds.start].contains('(') {
            return &signature[bounds.end..];
        }
    }
    signature
}

pub(crate) fn entry_point(path: &str, signature: &str) -> bool {
    let Some(format) = format(path) else {
        return false;
    };
    let code = crate::c::strip(signature.as_bytes());
    let header = code.split(|b| *b == b'(').next().unwrap_or_default();
    match format {
        Format::Cuda => CUDA
            .find_iter(header)
            .any(|m| m.as_bytes() == b"__global__"),
        Format::Metal => METAL
            .find_iter(header)
            .any(|m| m.as_bytes().starts_with(b"kernel")),
    }
}

pub(crate) fn project(path: &str, src: &[u8]) -> Option<Vec<u8>> {
    let format = format(path)?;
    let code = crate::c::strip(src);
    let mut out = src.to_vec();
    // A storage specifier keeps the function's start (and therefore its
    // written qualifier) inside the declaration node.
    match format {
        Format::Cuda => {
            for token in CUDA.find_iter(&code) {
                let span = &mut out[token.range()];
                super::blank(span);
                if matches!(
                    token.as_bytes(),
                    b"__global__" | b"__device__" | b"__host__"
                ) {
                    span[..6].copy_from_slice(b"inline");
                }
            }
            for range in launch_bounds(&code) {
                super::blank(&mut out[range]);
            }
            launches(&code, &mut out);
        }
        Format::Metal => {
            for token in METAL.find_iter(&code) {
                if token.as_bytes().starts_with(b"kernel") {
                    out[token.start()..token.start() + 6].copy_from_slice(b"inline");
                } else if token.as_bytes().starts_with(b"[[")
                    || code[token.end()..]
                        .trim_ascii_start()
                        .first()
                        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                {
                    super::blank(&mut out[token.range()]);
                }
            }
        }
    }
    (out != src).then_some(out)
}

// Turn k<<<grid(), block()>>>(x) into k(( grid(), block() ))(x).
// The grouped comma expression keeps host calls and their offsets intact.
// Only rewrite complete launches, leaving syntax errors visible to C++.
fn launches(code: &[u8], out: &mut [u8]) {
    let mut i = 0;
    while i < code.len() {
        if !code[i..].starts_with(b"<<<") {
            i += 1;
            continue;
        }
        let start = i;
        i += 3;
        let mut arg = i;
        let mut commas = 0;
        let mut stack = Vec::new();
        while i < code.len() {
            match code[i] {
                b';' => break,
                b'{' => stack.push(b'}'),
                b'(' => stack.push(b')'),
                b'[' => stack.push(b']'),
                b')' | b']' | b'}' => {
                    if stack.pop() != Some(code[i]) {
                        break;
                    }
                }
                b',' if stack.is_empty() => {
                    if code[arg..i].trim_ascii().is_empty() {
                        break;
                    }
                    commas += 1;
                    arg = i + 1;
                }
                b'>' if stack.is_empty() && code[i..].starts_with(b">>>") => {
                    if (1..=3).contains(&commas)
                        && !code[arg..i].trim_ascii().is_empty()
                        && code[i + 3..].trim_ascii_start().starts_with(b"(")
                        && code[..start]
                            .trim_ascii_end()
                            .last()
                            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'>'))
                    {
                        out[start..start + 3].copy_from_slice(b"(( ");
                        out[i..i + 3].copy_from_slice(b")) ");
                    }
                    i += 3;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
    }
}
