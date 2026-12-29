//! Production lexical and cross-file containment, local import resolution and
//! Go package imports. All indices into Go slices are one-based (0 = absent).
use std::collections::HashMap;
#[cfg(not(feature = "standalone"))]
use std::slice;

#[cfg(not(feature = "standalone"))]
#[repr(C)]
pub struct View {
    bytes: *const u8,
    size: usize,
}

#[cfg(not(feature = "standalone"))]
impl View {
    fn get(&self) -> &[u8] {
        if self.size == 0 {
            return &[];
        }
        // Go pins string bytes for this call. No borrowed data escapes it.
        unsafe { slice::from_raw_parts(self.bytes, self.size) }
    }
}

#[cfg(not(feature = "standalone"))]
#[repr(C)]
pub struct Range {
    start: isize,
    end: isize,
    parent: isize,
}

#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub unsafe extern "C" fn rust_lexical(rows: *mut Range, count: usize) {
    if count == 0 {
        return;
    }
    let rows = slice::from_raw_parts_mut(rows, count);
    let mut stack: Vec<(isize, isize, isize)> = Vec::new();
    for (i, row) in rows.iter_mut().enumerate() {
        row.parent = -1;
        if row.start <= 0 || row.end < row.start {
            continue;
        }
        while stack
            .last()
            .is_some_and(|&(s, e, _)| s > row.start || e < row.end)
        {
            stack.pop();
        }
        // Equal ranges have the same strict parent. Skip all such siblings
        // in one step, retaining the most recent equal range for its children.
        if let Some(&(s, e, j)) = stack.last() {
            if s == row.start && e == row.end {
                // The caller needs the strict parent of the preceding peer.
                row.parent = stack
                    .iter()
                    .rev()
                    .find(|&&(a, b, _)| a < s || e < b)
                    .map_or(-1, |t| t.2);
                stack.pop();
            } else {
                row.parent = j;
            }
        }
        stack.push((row.start, row.end, i as isize));
    }
}

// Build the indexes on a single thread before publishing to reader workers.
// Strings owned by Rust may outlive individual cgo calls. Only ordinals return.
#[derive(Default)]
pub struct Index {
    files: HashMap<Vec<u8>, usize>,
    // Separate from files so an alias cannot hide a .py or .pyi, including
    // a native package initializer reached by the same relative import.
    python_aliases: HashMap<Vec<u8>, usize>,
    suffixes: HashMap<Vec<u8>, usize>,
    #[cfg(not(feature = "standalone"))]
    types: HashMap<Vec<u8>, Vec<(Vec<u8>, usize)>>,
    #[cfg(not(feature = "standalone"))]
    packages: HashMap<Vec<u8>, usize>,
}

#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub extern "C" fn rust_index_new() -> *mut Index {
    Box::into_raw(Box::new(Index::default()))
}

#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub unsafe extern "C" fn rust_index_free(index: *mut Index) {
    drop(Box::from_raw(index));
}

#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub unsafe extern "C" fn rust_index_add(
    index: &mut Index,
    kind: u32,
    name: View,
    file: View,
    n: usize,
) {
    let name = name.get();
    match kind {
        0 => index.add_file(name, n),
        1 => index
            .types
            .entry(name.to_vec())
            .or_default()
            .push((file.get().to_vec(), n)),
        2 => {
            index.packages.insert(name.to_vec(), n);
        }
        _ => unreachable!(),
    }
}

fn directory(path: &[u8]) -> &[u8] {
    path.iter()
        .rposition(|&b| b == b'/')
        .map_or(b".", |i| &path[..i.max(1)])
}

#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub extern "C" fn rust_container(index: &Index, name: View, file: View) -> usize {
    let Some(bucket) = index.types.get(name.get()) else {
        return 0;
    };
    if bucket.len() == 1 {
        return bucket[0].1;
    }
    let path = file.get();
    let dir = directory(path);
    let mut exact = 0;
    let mut sibling = None;
    for (target, n) in bucket {
        if path == target {
            if exact != 0 {
                return 0;
            }
            exact = *n;
        } else if directory(target) == dir {
            sibling = Some(if sibling.is_some() { 0 } else { *n });
        }
    }
    if exact != 0 {
        exact
    } else {
        sibling.unwrap_or(0)
    }
}

fn extension(path: &[u8]) -> &[u8] {
    let last = path.rsplit(|&b| b == b'/').next().unwrap_or_default();
    last.iter()
        .rposition(|&b| b == b'.')
        .map_or(b"", |i| &last[i..])
}

// filepath.Join on slash-separated repository paths. A leading slash in
// the second component does not discard the first path, unlike Path::join.
fn join(dir: &[u8], relative: &[u8]) -> Vec<u8> {
    let absolute = dir.starts_with(b"/");
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in [dir, relative].iter().flat_map(|x| x.split(|&v| v == b'/')) {
        match part {
            b"" | b"." => (),
            b".." if parts.last().is_some_and(|&s| s != b"..") => {
                parts.pop();
            }
            b".." if absolute => (),
            _ => parts.push(part),
        }
    }
    let mut result = Vec::new();
    if absolute {
        result.push(b'/');
    }
    result.extend(parts.join(&b'/'));
    if result.is_empty() {
        result.push(b'.');
    }
    result
}

impl Index {
    fn local(&self, path: &[u8], spec: &[u8], alias: Option<&str>) -> Option<usize> {
        let find = |s: &[u8]| self.files.get(s).copied();
        let dir = directory(path);
        let importer = alias
            .map_or_else(|| extension(path), str::as_bytes)
            .to_ascii_lowercase();
        match importer.as_slice() {
            b".c" | b".h" | b".cc" | b".cpp" | b".cxx" | b".hh" | b".hpp" | b".hxx" | b".cu"
            | b".cuh" | b".ino" | b".metal" => {
                if extension(spec).is_empty() {
                    return None;
                }
                find(&join(dir, spec))
                    .or_else(|| find(spec))
                    .or_else(|| find(&join(b"include", spec)))
                    .or_else(|| {
                        if spec.contains(&b'/') {
                            self.suffixes.get(spec).copied()
                        } else {
                            find(&join(b"test", spec))
                        }
                    })
            }
            b".ts" | b".tsx" | b".js" | b".jsx" | b".vue" | b".mts" | b".cts" | b".mjs"
            | b".cjs" | b".ets" | b".astro" | b".svelte" => {
                if !spec.starts_with(b"./") && !spec.starts_with(b"../") {
                    return None;
                }
                // Only the maintained TypeScript resolver uses declaration
                // files as a fallback. Keep runtime and legacy imports intact.
                let declarations = cfg!(feature = "standalone")
                    && matches!(importer.as_slice(), b".ts" | b".tsx" | b".mts" | b".cts");
                let lookup = |prefixes: &[&[u8]], sources: &[&[u8]], types: &[&[u8]]| {
                    // Exhaust the ordinary candidates (including index files)
                    // before trying any declaration-only target.
                    for suffixes in [sources, if declarations { types } else { &[] }] {
                        for &prefix in prefixes {
                            for &suffix in suffixes {
                                if let Some(i) = find(&[prefix, suffix].concat()) {
                                    return Some(i);
                                }
                            }
                        }
                    }
                    None
                };
                let base = join(dir, spec);
                let ext = extension(&base);
                if !ext.is_empty() {
                    let stem = &base[..base.len() - ext.len()];
                    if let Some(i) = find(&base) {
                        return Some(i);
                    }
                    match ext.to_ascii_lowercase().as_slice() {
                        b".js" => return lookup(&[stem], &[b".ts", b".tsx"], &[b".d.ts"]),
                        b".mjs" => return lookup(&[stem], &[b".mts"], &[b".d.mts"]),
                        b".cjs" => return lookup(&[stem], &[b".cts"], &[b".d.cts"]),
                        b".jsx" => return lookup(&[stem], &[b".tsx"], &[b".d.ts"]),
                        b".ts" | b".tsx" | b".vue" | b".mts" | b".cts" | b".ets" => return None,
                        _ if base.starts_with(b"../") || base == b".." => return None,
                        // Other suffixes may be part of the stem, e.g. foo.shared.ts.
                        _ => {}
                    }
                }
                lookup(
                    &[&base, &join(&base, b"index")],
                    &[
                        b".ts", b".tsx", b".js", b".jsx", b".vue", b".mts", b".cts", b".mjs",
                        b".cjs", b".ets",
                    ],
                    &[b".d.ts", b".d.mts", b".d.cts"],
                )
            }
            b".luau" if spec.starts_with(b"./") || spec.starts_with(b"../") => {
                let base = join(dir, spec);
                find(&base)
                    .or_else(|| find(&[base.as_slice(), b".luau"].concat()))
                    .or_else(|| find(&[base.as_slice(), b".lua"].concat()))
                    .or_else(|| find(&join(&base, b"init.luau")))
                    .or_else(|| find(&join(&base, b"init.lua")))
            }
            b".py" | b".pyi" if spec.starts_with(b".") => {
                let dots = spec.iter().take_while(|&&b| b == b'.').count();
                let mut parent = dir;
                for _ in 1..dots {
                    parent = directory(parent)
                }
                let mut module = spec[dots..].to_vec();
                for b in &mut module {
                    if *b == b'.' {
                        *b = b'/'
                    }
                }
                let base = join(parent, &module);
                find(&[base.as_slice(), b".py"].concat())
                    .or_else(|| find(&join(&base, b"__init__.py")))
                    .or_else(|| find(&[base.as_slice(), b".pyi"].concat()))
                    .or_else(|| find(&join(&base, b"__init__.pyi")))
                    .or_else(|| self.python_aliases.get(&base).copied())
                    .or_else(|| {
                        if self.python_aliases.is_empty() {
                            return None;
                        }
                        self.python_aliases.get(&join(&base, b"__init__")).copied()
                    })
            }
            _ => None,
        }
    }
}

#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub extern "C" fn rust_local(index: &Index, path: View, spec: View) -> usize {
    index.local(path.get(), spec.get(), None).unwrap_or(0)
}

#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub extern "C" fn rust_go_package(index: &Index, module: View, spec: View) -> usize {
    let (module, spec) = (module.get(), spec.get());
    if module.is_empty()
        || !(spec == module
            || spec
                .strip_prefix(module)
                .is_some_and(|s| s.starts_with(b"/")))
    {
        return 0;
    }
    index.packages.get(spec).copied().unwrap_or(0)
}

impl Index {
    fn add_file(&mut self, name: &[u8], n: usize) {
        if self.files.insert(name.to_vec(), n).is_some() {
            return;
        }
        // Only multi-component suffixes are eligible for the C fallback.
        for (i, _) in name.iter().enumerate().filter(|(_, c)| **c == b'/') {
            let suffix = &name[i + 1..];
            if !suffix.contains(&b'/') {
                break;
            }
            // A symlink alias registers a second path for the same file;
            // only a different file makes the suffix ambiguous.
            self.suffixes
                .entry(suffix.to_vec())
                .and_modify(|v| {
                    if *v != n {
                        *v = 0
                    }
                })
                .or_insert(n);
        }
    }
    // Standalone callers pass zero-based ordinals. Keep zero reserved for
    // ambiguous includes internally in both variants.
    // A path recorded in another normal form is also registered composed;
    // lookups compose the importer and specifier, so either spelling finds it.
    #[cfg(feature = "standalone")]
    pub(crate) fn push_file(&mut self, path: &str, ordinal: usize) {
        self.add_file(path.as_bytes(), ordinal + 1);
        if let std::borrow::Cow::Owned(composed) = crate::unicode::nfc(path) {
            if !self.files.contains_key(composed.as_bytes()) {
                self.add_file(composed.as_bytes(), ordinal + 1);
            }
        }
    }
    #[cfg(feature = "standalone")]
    pub(crate) fn push_python_alias(&mut self, stem: &str, ordinal: usize) {
        self.python_aliases
            .entry(crate::unicode::nfc(stem).as_bytes().to_vec())
            .or_insert(ordinal + 1);
    }
    #[cfg(feature = "standalone")]
    pub(crate) fn file(&self, path: &str) -> Option<usize> {
        self.files
            .get(path.as_bytes())
            .or_else(|| self.files.get(crate::unicode::nfc(path).as_bytes()))?
            .checked_sub(1)
    }
    #[cfg(feature = "standalone")]
    pub(crate) fn import(&self, path: &str, spec: &str) -> Option<usize> {
        self.import_as(path, spec, None)
    }
    #[cfg(feature = "standalone")]
    pub(crate) fn import_as(&self, path: &str, spec: &str, alias: Option<&str>) -> Option<usize> {
        self.local(path.as_bytes(), spec.as_bytes(), alias)
            .or_else(|| {
                let (path, spec) = (crate::unicode::nfc(path), crate::unicode::nfc(spec));
                self.local(path.as_bytes(), spec.as_bytes(), alias)
            })?
            .checked_sub(1)
    }
}
