//! Batched import extraction. Keep offsets local to the exact view that the
//! kernel read. The consumer falls through to the ordinary scanner whenever
//! it sees a projected source, oversized input, or an unsupported token.
use crate::model::File;

// Mirrors the source_imports keyword bits.
pub(crate) const IMPORT: u32 = 2;
pub(crate) const COMPONENT: u32 = 4;
pub(crate) const OPTIONS: u32 = 8;

#[cfg(metal_gpu)]
#[repr(C)]
struct Source {
    bytes: *const u8,
    length: u32,
    mode: u32,
    output: u32,
}

#[cfg(metal_gpu)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Row {
    at: u32,
    kind: u32,
    start: u32,
    end: u32,
    alias: u32,
    limit: u32,
}

#[cfg(metal_gpu)]
unsafe extern "C" {
    fn graph_source_create() -> *mut std::ffi::c_void;
    fn graph_source_destroy(ctx: *mut std::ffi::c_void);
    fn graph_source_imports(
        ctx: *mut std::ffi::c_void,
        files: *const Source,
        count: u32,
        bytes: u32,
        tiles: u32,
        slots: u32,
        result: *mut Row,
    ) -> bool;
}

#[cfg(metal_gpu)]
#[derive(Debug)]
pub(crate) struct Imports {
    mode: u32,
    flags: u32,
    rows: Box<[Row]>,
}

#[cfg(metal_gpu)]
fn mode(file: &File) -> Option<u32> {
    if file.cached || file.skip || file.content.is_empty() || file.content.len() > BATCH {
        return None;
    }
    match file.language.as_str() {
        "C" | "C++" => Some(1),
        "Go" => Some(2),
        "JavaScript" | "TypeScript" => Some(3),
        _ => None,
    }
}

#[cfg(metal_gpu)]
fn decode(mode: u32, slots: &mut [Row], src: &[u8]) -> Option<Box<Imports>> {
    let (header, rows) = slots.split_first_mut()?;
    if header.kind & 1 != 0 {
        return None;
    }
    let rows = rows.get_mut(..header.at as usize)?;
    rows.sort_unstable_by_key(|r| r.at);
    let mut active = false;
    let mut count = 0;
    for i in 0..rows.len() {
        let row = rows[i];
        match (mode, row.kind) {
            (1, 0) => {}
            (2, 1) => {
                active = true;
                continue;
            }
            (2, 2) => {
                active = false;
                continue;
            }
            // In a malformed declaration "import" could itself be an alias.
            (2, 3) if !active => {}
            (2, 4) if active => {}
            (2, 4) => continue,
            _ => return None,
        }
        if row.start >= row.end
            || row.end as usize > src.len()
            || row.alias > row.limit
            || row.limit > row.start
        {
            return None;
        }
        rows[count] = row;
        count += 1;
    }
    Some(Box::new(Imports {
        mode,
        flags: header.kind,
        rows: rows[..count].into(),
    }))
}

#[cfg(metal_gpu)]
const BATCH: usize = 16 << 20;

#[cfg(metal_gpu)]
fn batch(ctx: &mut Context, files: &mut [File]) {
    let mut input = Vec::new();
    let mut bytes = 0;
    let mut tiles = 0;
    let mut slots = 0;
    for f in files.iter() {
        let Some(mode) = mode(f) else { continue };
        let length = f.content.len() as u32;
        input.push(Source {
            bytes: f.content.as_ptr(),
            length,
            mode,
            output: slots,
        });
        bytes += length;
        tiles += length.div_ceil(4096);
        slots += if mode == 3 { 1 } else { 17 + length / 256 };
    }
    if input.is_empty() {
        return;
    }
    let mut output = vec![Row::default(); slots as usize];
    // SAFETY: source slices are immutable through completion. The native
    // call synchronously copies the inputs and writes exactly slots rows.
    if !unsafe {
        graph_source_imports(
            ctx.0.as_ptr(),
            input.as_ptr(),
            input.len() as u32,
            bytes,
            tiles,
            slots,
            output.as_mut_ptr(),
        )
    } {
        return;
    }
    let mut accepted = 0;
    for (i, f) in files.iter_mut().filter(|f| mode(f).is_some()).enumerate() {
        let source = &input[i];
        let end = input.get(i + 1).map_or(slots, |s| s.output);
        f.gpu_imports = decode(
            source.mode,
            &mut output[source.output as usize..end as usize],
            &f.content,
        );
        if f.gpu_imports.is_some() {
            accepted += 1;
        }
    }
    super::record_extract(accepted);
}

#[cfg(metal_gpu)]
pub(crate) struct Context(std::ptr::NonNull<std::ffi::c_void>);

#[cfg(metal_gpu)]
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: Context owns one successful native allocation and the
        // synchronous batch calls have finished before it can be dropped.
        unsafe { graph_source_destroy(self.0.as_ptr()) }
    }
}

#[cfg(metal_gpu)]
impl Context {
    pub(crate) fn begin(files: &[File]) -> Option<Self> {
        let bytes = files
            .iter()
            .filter(|f| mode(f).is_some())
            .map(|f| f.content.len())
            .sum();
        if !super::select(bytes, 4 << 20) {
            return None;
        }
        // SAFETY: no input data crosses the boundary during warmup.
        std::ptr::NonNull::new(unsafe { graph_source_create() }).map(Self)
    }
    pub(crate) fn prepare(mut self, files: &mut [File]) {
        let mut start = 0;
        let mut total = 0;
        for i in 0..files.len() {
            if mode(&files[i]).is_none() {
                continue;
            }
            let length = files[i].content.len();
            if total + length > BATCH || i - start >= 8192 {
                batch(&mut self, &mut files[start..i]);
                start = i;
                total = 0;
            }
            total += length;
        }
        batch(&mut self, &mut files[start..]);
    }
}

#[cfg(metal_gpu)]
fn view<'a>(file: &'a File, text: &str, mode: u32) -> Option<&'a Imports> {
    let scan = file.gpu_imports.as_deref()?;
    (scan.mode == mode && std::ptr::eq(text.as_bytes(), file.content.as_slice())).then_some(scan)
}

#[cfg(metal_gpu)]
pub(crate) fn modules<'a>(
    file: &'a File,
    text: &'a str,
    go: bool,
) -> Option<impl Iterator<Item = (&'a str, Option<&'a str>)>> {
    let scan = view(file, text, if go { 2 } else { 1 })?;
    // An empty successful scan also replaces the CPU line scanner.
    super::record_consumed();
    Some(scan.rows.iter().map(move |r| {
        let alias = (r.alias != r.limit).then(|| &text[r.alias as usize..r.limit as usize]);
        (&text[r.start as usize..r.end as usize], alias)
    }))
}

// A projected script may introduce a keyword. Only trust negative evidence
// on the original source. Positive candidates always use the semantic reader.
pub(crate) fn script_has(file: &File, text: &str, bit: u32) -> bool {
    #[cfg(metal_gpu)]
    if let Some(scan) = view(file, text, 3) {
        if scan.flags & bit == 0 {
            super::record_consumed();
            return false;
        }
    }
    let _ = (file, text, bit);
    true
}

#[cfg(all(test, metal_gpu))]
mod tests {
    use super::*;

    #[test]
    fn metal_extract_imports_and_fallback() {
        if !super::super::available() {
            return;
        }
        let source = |language: &str, text: &str| File {
            language: language.into(),
            content: text.as_bytes().to_owned(),
            ..Default::default()
        };
        let mut files=vec![
            source("C",&format!("{}\n #include <first.h>\r\n# include \"second.h\"","x".repeat(4091))),
            source("Go","import (\n\t alias \"example.com/pkg\"\n \"os\"\n)\n\"ignore\"\nimport _ \"side-effect\"\n"),
            source("TypeScript",&format!("{}import {{ x }} from 'pkg'"," ".repeat(4095))),
            source("C","\u{2002}#include <unicode.h>\n"),
            source("C",&format!("{}\n#include <late.h>","x".repeat(65536))),
            source("C",&"#include <a>\n".repeat(100)),
        ];
        // SAFETY: Context solely owns this allocation until the end of the test.
        let mut ctx = Context(std::ptr::NonNull::new(unsafe { graph_source_create() }).unwrap());
        batch(&mut ctx, &mut files);
        let content = |i: usize| std::str::from_utf8(&files[i].content).unwrap();
        let c = modules(&files[0], content(0), false)
            .unwrap()
            .collect::<Vec<_>>();
        assert_eq!(c, [("first.h", None), ("second.h", None)]);
        let go = modules(&files[1], content(1), true)
            .unwrap()
            .collect::<Vec<_>>();
        assert_eq!(
            go,
            [
                ("example.com/pkg", Some("alias")),
                ("os", None),
                ("side-effect", Some("_"))
            ]
        );
        assert!(script_has(&files[2], content(2), IMPORT));
        assert!(!script_has(&files[2], content(2), COMPONENT));
        assert!(script_has(&files[2], "projected", COMPONENT));
        assert!(files[3..].iter().all(|f| f.gpu_imports.is_none()));
        assert!(modules(&files[0], "#include <other>", false).is_none());
        // Reusing the same arena must not leak the previous batch's rows.
        let mut empty = [source("C", "int x;\n")];
        batch(&mut ctx, &mut empty);
        assert_eq!(
            modules(
                &empty[0],
                std::str::from_utf8(&empty[0].content).unwrap(),
                false
            )
            .unwrap()
            .count(),
            0
        );
    }
}
