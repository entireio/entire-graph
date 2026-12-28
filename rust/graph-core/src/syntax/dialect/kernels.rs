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
    pattern(concat!(
        r"(?-u)\b__(?:global|device|host|shared|constant|forceinline|noinline|restrict)__\b",
        r"|\b__launch_bounds__\s*\(\s*\w+\s*(?:,\s*\w+\s*){0,2}\)",
    ))
});
static METAL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?-u)\bkernel\s+void\b|\b(?:device|constant|threadgroup|thread)\b",
        r"|\[\[\s*(?:(?:buffer|texture|sampler)\s*\(\s*\d+\s*\)",
        r"|thread_position_in_grid|stage_in)\s*\]\]",
    ))
});

pub(crate) fn has_launch_bounds(path: &str, src: &[u8]) -> bool {
    matches!(format(path), Some(Format::Cuda))
        && CUDA
            .find_iter(&crate::c::strip(src))
            .any(|token| token.as_bytes().starts_with(b"__launch_bounds__"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_is_local_to_gpu_syntax() {
        let source = b"__global__ void f() {}\nvoid run(){ f<<<1,2>>>(); }";
        for path in ["x.cpp", "x.h", "x.ino", "x.metal"] {
            assert!(project(path, source).is_none());
            assert!(!entry_point(path, "__global__ void f()"));
        }
        assert!(entry_point("x.CUH", "extern \"C\" __global__ void f()"));
        assert!(!has_launch_bounds(
            "x.cpp",
            b"void __launch_bounds__(int) {}"
        ));
        assert!(!has_launch_bounds("x.cu", b"// __launch_bounds__(64)"));
        assert!(!has_launch_bounds(
            "x.cu",
            br#"auto s = "__launch_bounds__(64)";"#
        ));
        assert!(!entry_point("x.cu", "__device__ void helper()"));
        assert!(!entry_point("x.cu", "/* __global__ */ void helper()"));
        assert!(!entry_point("x.metal", "void kernel(device int *p)"));
        assert!(entry_point(
            "x.METAL",
            "kernel void f(device int *p [[buffer(0)]])"
        ));
        assert!(project(
            "x.cu",
            b"// __global__ void k()\nconst char *s = \"k<<<1,2>>>()\";"
        )
        .is_none());
        assert!(project("x.metal", b"// kernel void f()\nvoid device() {}").is_none());
    }

    #[test]
    fn launch_preserves_positions_and_rejects_incomplete_configs() {
        let src = b"launch<<<dim3(1, 2),\n blocks[0], 0, stream>>>(arg());";
        let projected = project("x.cu", src).unwrap();
        assert_eq!(src.len(), projected.len());
        assert_eq!(
            src.iter().position(|b| *b == b'\n'),
            projected.iter().position(|b| *b == b'\n')
        );
        assert_eq!(
            projected,
            b"launch(( dim3(1, 2),\n blocks[0], 0, stream)) (arg());"
        );
        assert!(projected.ends_with(b" (arg());"));
        for bad in [
            "k<<<1>>>();",
            "k<<<1,>>>();",
            "k<<<,2>>>();",
            "k<<<1,2>>();",
            "k<<<1,2>>>;",
            "k<<<1,f(2>>>();",
            "k<<<1,2,3,4,5>>>();",
            "k<<<dim3{1,2], 3>>>();",
            "k<<<dim3{1,2,3}, >>>();",
        ] {
            assert!(project("x.cu", bad.as_bytes()).is_none(), "{bad}");
        }
    }
}
