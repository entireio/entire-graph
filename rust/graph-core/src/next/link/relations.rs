//! Declaration selection for production CALLS and CONSTRUCTS. The bridge
//! supplies the provider's language-filtered index and path matching results.
//! Keep candidate order, including ties. An ambiguous import or local match
//! cannot fall through to a weaker resolution tier.

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Text {
    start: usize,
    size: usize,
}

#[cfg(not(feature = "standalone"))]
#[repr(C)]
pub struct Symbol {
    id: Text,
    name: Text,
    path: Text,
    language: Text,
    kind: Text,
    qualified: Text,
    signature: Text,
    first: i64,
    last: i64,
    index: usize,
    group: usize,
    local: u8,
    bodyless: u8,
    matched: u8,
    package_dir: u8,
}

// Discriminants are the private ABI shared with relTarget in Go.
#[cfg(not(feature = "standalone"))]
#[repr(usize)]
#[derive(Clone, Copy)]
enum Rule {
    Local = 1,
    Nearest,
    Imported,
    Exported,
    AmbiguousImport,
    Foreign,
    Package,
    Directory,
    Global,
    Php,
    COverload,
}

#[cfg(not(feature = "standalone"))]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Choice {
    pos: usize,
    rule: usize,
    count: usize,
}

#[cfg(not(feature = "standalone"))]
impl Choice {
    fn new(pos: usize, rule: Rule, count: usize) -> Self {
        Self {
            pos,
            rule: rule as usize,
            count,
        }
    }
}

pub(crate) fn type_like(kind: &[u8]) -> bool {
    matches!(
        kind,
        b"class"
            | b"interface"
            | b"struct"
            | b"trait"
            | b"type"
            | b"enum"
            | b"record"
            | b"object"
            | b"protocol"
            | b"union"
    )
}

pub(crate) fn exported(signature: &[u8], name: &[u8]) -> bool {
    let prefixes: &[&[u8]] = &[
        b"export function ",
        b"export async function ",
        b"export const ",
        b"export let ",
        b"export var ",
        b"export class ",
    ];
    prefixes.iter().any(|&p| {
        signature
            .strip_prefix(p)
            .is_some_and(|tail| tail.starts_with(name))
    })
}

#[cfg(not(feature = "standalone"))]
struct Lookup<'a> {
    bytes: &'a [u8],
    symbols: &'a [Symbol],
    global_start: usize,
    raw_start: usize,
    bound: bool,
    allow_methods: bool,
    check_exports: bool,
    imports_only: bool,
}

#[cfg(not(feature = "standalone"))]
impl Lookup<'_> {
    fn text(&self, t: Text) -> &[u8] {
        &self.bytes[t.start..t.start + t.size]
    }

    fn resolve(&self, out: &mut [Choice]) -> usize {
        let s = self.symbols;
        let from = &s[0];
        let text = |t| self.text(t);
        let lang = text(from.language);
        let methods = self.allow_methods
            || matches!(
                lang,
                b"Java"
                    | b"C#"
                    | b"C++"
                    | b"Dart"
                    | b"Elixir"
                    | b"Groovy"
                    | b"Kotlin"
                    | b"Scala"
                    | b"Ruby"
                    | b"Swift"
                    | b"Rust"
            );
        let eligible = |&i: &usize| {
            let to = &s[i];
            let kind = text(to.kind);
            (kind == b"function" || (methods && kind == b"method") || type_like(kind))
                && text(to.id) != text(from.id)
                && (to.local == 0
                    || (text(to.path) == text(from.path)
                        && from.first <= to.first
                        && to.first <= from.last))
        };

        // Same-file list is indexed by exact name in the bridge. Ties use
        // the first declaration in file order, with reduced confidence.
        let mut local = (1..self.global_start).filter(eligible);
        if let Some(mut best) = local.next() {
            let mut n = 1;
            for i in local {
                n += 1;
                if s[i].first.abs_diff(from.first) < s[best].first.abs_diff(from.first) {
                    best = i;
                }
            }
            out[0] = Choice::new(best, if n == 1 { Rule::Local } else { Rule::Nearest }, n);
            return 1;
        }

        let candidates = (self.global_start..self.raw_start).filter(eligible);
        let mut imported = 0;
        for i in candidates.clone().filter(|&i| s[i].matched != 0) {
            out[imported] = Choice::new(i, Rule::Imported, 1);
            imported += 1;
        }
        if imported == 1 {
            return 1;
        }
        if imported > 1 {
            // A declaration set with one body represents one target. Match
            // all four identity fields before discarding signatures.
            let first = &s[out[0].pos];
            let mut implementation = None;
            let mut overload = first.path.size != 0 && first.qualified.size != 0;
            for hit in &mut out[..imported] {
                let to = &s[hit.pos];
                overload &= text(to.path) == text(first.path)
                    && text(to.language) == text(first.language)
                    && text(to.qualified) == text(first.qualified)
                    && text(to.kind) == text(first.kind);
                if to.bodyless == 0 && implementation.replace(hit.pos).is_some() {
                    overload = false;
                }
                *hit = Choice::new(hit.pos, Rule::AmbiguousImport, imported);
            }
            if let (true, Some(pos)) = (overload, implementation) {
                out[0] = Choice::new(pos, Rule::Imported, 1);
                return 1;
            }
            return imported;
        }
        if self.check_exports {
            let mut exports = candidates
                .clone()
                .filter(|&i| exported(text(s[i].signature), text(from.name)));
            if let (Some(i), None) = (exports.next(), exports.next()) {
                out[0] = Choice::new(i, Rule::Exported, 1);
                return 1;
            }
        }

        // Raw workspace candidates are grouped by import binding. An
        // explicit binding blocks package/global fallback even if empty.
        if self.bound {
            let mut n = 0;
            let mut pos = self.raw_start;
            while pos < s.len() {
                let start = pos;
                while pos < s.len() && s[pos].group == s[start].group {
                    pos += 1
                }
                let mut matches = (start..pos)
                    .filter(eligible)
                    .filter(|&i| text(s[i].name) == text(from.name));
                if let (Some(i), None) = (matches.next(), matches.next()) {
                    if !out[..n]
                        .iter()
                        .any(|hit| text(s[hit.pos].id) == text(s[i].id))
                    {
                        out[n] = Choice::new(i, Rule::Foreign, 1);
                        n += 1;
                    }
                }
            }
            return n;
        }
        if self.imports_only {
            return 0;
        }

        if matches!(lang, b"Go" | b"Dart") {
            let mut siblings = candidates
                .clone()
                .filter(|&i| s[i].package_dir != 0 && text(s[i].kind) != b"method");
            if let (Some(i), None) = (siblings.next(), siblings.next()) {
                out[0] = Choice::new(
                    i,
                    if lang == b"Go" {
                        Rule::Package
                    } else {
                        Rule::Directory
                    },
                    1,
                );
                return 1;
            }
        }

        // Reuse the result slice as scratch instead of cloning records.
        let mut n = 0;
        for i in candidates {
            out[n] = Choice::new(i, Rule::Global, 1);
            n += 1;
        }
        if n < 2 {
            return n;
        }
        if lang == b"PHP" {
            out[..n].sort_by_key(|hit| {
                let to = &s[hit.pos];
                std::cmp::Reverse(to.last - to.first)
            });
            for hit in &mut out[..n.min(4)] {
                *hit = Choice::new(hit.pos, Rule::Php, n)
            }
            return n.min(4);
        }
        if matches!(lang, b"C" | b"C++") {
            let first = &s[out[0].pos];
            if first.path.size == 0 || first.name.size == 0 {
                return 0;
            }
            for hit in &mut out[..n] {
                let to = &s[hit.pos];
                if text(to.path) != text(first.path)
                    || text(to.language) != text(first.language)
                    || text(to.name) != text(first.name)
                {
                    return 0;
                }
                *hit = Choice::new(hit.pos, Rule::COverload, n);
            }
            return n;
        }
        0
    }
}

/// # Safety
/// Caller must supply the initialized arena and symbols, with entry zero
/// the caller, plus a disjoint writable slice of n initialized choices.
/// Go owns all three for this synchronous invocation only.
#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub unsafe extern "C" fn rust_call_targets(
    bytes: *const u8,
    size: usize,
    symbols: *const Symbol,
    n: usize,
    global_start: usize,
    raw_start: usize,
    bindings: usize,
    allow_methods: u8,
    check_exports: u8,
    imports_only: u8,
    out: *mut Choice,
) -> usize {
    let bytes = if size == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(bytes, size) }
    };
    let symbols = unsafe { std::slice::from_raw_parts(symbols, n) };
    let out = unsafe { std::slice::from_raw_parts_mut(out, n) };
    Lookup {
        bytes,
        symbols,
        global_start,
        raw_start,
        bound: bindings != 0,
        allow_methods: allow_methods != 0,
        check_exports: check_exports != 0,
        imports_only: imports_only != 0,
    }
    .resolve(out)
}

// Mirror the generic literal masker byte-for-byte, including its cursor
// advance after block comments and behavior on incomplete source.
fn mask_calls(text: &mut [u8]) {
    let n = text.len();
    let mut i = 0;
    while i < n {
        let start = i;
        let mut end = i;
        match text[i] {
            quote @ (b'"' | b'\'' | b'`') => {
                let mut j = i + 1;
                while j < n {
                    if quote != b'`' && matches!(text[j], b'\n' | b'\r') {
                        i = j;
                        break;
                    }
                    if text[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if text[j] == quote {
                        end = j + 1;
                        i = j;
                        break;
                    }
                    j += 1;
                }
            }
            b'/' if text.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < n && !matches!(text[i], b'\r' | b'\n') {
                    i += 1
                }
                end = i;
            }
            b'/' if text.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < n && &text[i..i + 2] != b"*/" {
                    i += 1
                }
                if i + 1 < n {
                    i += 2
                }
                end = i;
            }
            _ => {}
        }
        for b in &mut text[start..end] {
            if !matches!(*b, b'\r' | b'\n') {
                *b = b' '
            }
        }
        i += 1;
    }
}

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

// The character whose UTF-8 encoding starts at s[i]. Continuation bytes and
// malformed sequences decode to None.
fn char_at(s: &[u8], i: usize) -> Option<char> {
    let b = *s.get(i)?;
    let n = match b {
        0..=0x7f => return Some(b as char),
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => return None,
    };
    std::str::from_utf8(s.get(i..i + n)?).ok()?.chars().next()
}

// The character whose UTF-8 encoding ends just before s[i].
fn char_before(s: &[u8], i: usize) -> Option<char> {
    let last = *s.get(i.checked_sub(1)?)?;
    if last < 0x80 {
        return Some(last as char);
    }
    let mut start = i - 1;
    while start > 0 && i - start < 4 && s[start] & 0xc0 == 0x80 {
        start -= 1
    }
    char_at(s, start).filter(|c| start + c.len_utf8() == i)
}

// Letters, digits and combining marks outside ASCII continue a name in every
// language whose identifiers admit them; the parsers have already decided
// which names are declarations.
pub(crate) fn name_char(c: char) -> bool {
    if c.is_ascii() {
        word(c as u8)
    } else {
        unicode_ident::is_xid_continue(c)
    }
}

fn name_start(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphabetic() || c == '_' || c == '$'
    } else {
        unicode_ident::is_xid_start(c)
    }
}

fn word_before(s: &[u8], i: usize) -> bool {
    char_before(s, i).is_some_and(name_char)
}
fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\r' | b'\t')
}
fn skip_back(s: &[u8], mut i: usize) -> usize {
    while i > 0 && space(s[i - 1]) {
        i -= 1
    }
    i
}

// Syntax is filtered before lookup. Built-ins are ordinary identifiers:
// a declaration or an import can shadow one. The two name sets below
// describe the old scanner for unselected families in a mixed request.
fn keyword(name: &[u8]) -> bool {
    matches!(
        name,
        b"if"
            | b"for"
            | b"while"
            | b"switch"
            | b"catch"
            | b"function"
            | b"return"
            | b"typeof"
            | b"sizeof"
    )
}

fn go_builtin(name: &[u8]) -> bool {
    matches!(
        name,
        b"append"
            | b"cap"
            | b"close"
            | b"complex"
            | b"copy"
            | b"delete"
            | b"imag"
            | b"len"
            | b"make"
            | b"new"
            | b"panic"
            | b"print"
            | b"println"
            | b"real"
            | b"recover"
    )
}

fn script_global(name: &[u8]) -> bool {
    matches!(
        name,
        b"Array"
            | b"Boolean"
            | b"Date"
            | b"Error"
            | b"Map"
            | b"Math"
            | b"Number"
            | b"Object"
            | b"Promise"
            | b"RegExp"
            | b"Request"
            | b"Response"
            | b"Set"
            | b"String"
            | b"URL"
            | b"URLSearchParams"
    )
}

pub(crate) fn formerly_filtered(name: &str) -> bool {
    go_builtin(name.as_bytes()) || script_global(name.as_bytes())
}

#[derive(Clone, Copy)]
enum CallFilter {
    Scoped,
    Legacy { allow_globals: bool },
}

impl CallFilter {
    fn for_language(language: &str) -> Self {
        if crate::next::use_family(language) {
            Self::Scoped
        } else {
            Self::Legacy {
                allow_globals: language == "Dart",
            }
        }
    }

    fn direct(language: &str) -> Self {
        // Rust and C++ supply names from parsed calls. Preserve the previous
        // scanner as a fallback for opaque syntax such as macro token trees.
        if matches!(language, "Rust" | "Rattle" | "C++") {
            Self::Legacy {
                allow_globals: false,
            }
        } else {
            Self::for_language(language)
        }
    }

    fn excludes(self, name: &[u8]) -> bool {
        keyword(name)
            || match self {
                Self::Scoped => false,
                Self::Legacy { allow_globals } => {
                    go_builtin(name) || (!allow_globals && script_global(name))
                }
            }
    }
}

// Equivalent to the production expression
// \b([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:<[^>\n;{}()]*>)?\(
// with the letter and digit classes widened by name_start and name_char to
// identifiers outside ASCII. Note the word boundary before '$' and the lack
// of a space after '>'.
fn bare_calls(s: &[u8], filter: CallFilter, out: &mut Vec<Text>) {
    let mut i = 0;
    let mut generic_end = 0;
    while i < s.len() {
        let c = char_at(s, i);
        if !c.is_some_and(name_start) || word_before(s, i) == c.is_some_and(name_char) {
            i += 1;
            continue;
        }
        let start = i;
        while let Some(c) = char_at(s, i).filter(|&c| name_char(c) || c == '$') {
            i += c.len_utf8()
        }
        let end = i;
        while i < s.len() && (space(s[i]) || s[i] == 12) {
            i += 1
        }
        let mut pos = i;
        if s.get(pos) == Some(&b'<') {
            if generic_end <= pos {
                generic_end = pos + 1;
                while generic_end < s.len()
                    && !matches!(
                        s[generic_end],
                        b'>' | b'\n' | b';' | b'{' | b'}' | b'(' | b')'
                    )
                {
                    generic_end += 1
                }
            }
            if s.get(generic_end) != Some(&b'>') {
                continue;
            }
            pos = generic_end + 1;
        }
        if s.get(pos) != Some(&b'(') {
            continue;
        }
        i = pos + 1;
        let before = skip_back(s, start);
        if (before > 0 && s[before - 1] == b'.') || filter.excludes(&s[start..end]) {
            continue;
        }
        out.push(Text {
            start,
            size: end - start,
        });
    }
}

fn identifier_before(s: &[u8], pos: usize) -> (&[u8], usize) {
    let end = skip_back(s, pos);
    let mut start = end;
    while let Some(c) = char_before(s, start).filter(|&c| name_char(c) || c == '$') {
        start -= c.len_utf8()
    }
    (&s[start..end], start)
}

fn js_arg(s: &[u8], start: usize, end: usize, out: &mut Vec<Text>) -> bool {
    let Ok(value) = std::str::from_utf8(&s[start..end]) else {
        return true;
    };
    let name = value.trim().as_bytes();
    if name.is_empty() {
        return false;
    }
    if !name[0].is_ascii_digit()
        && value.trim().chars().all(name_char)
        && !matches!(name, b"false" | b"null" | b"this" | b"true" | b"undefined")
    {
        out.push(Text {
            start: end - value.trim_start().len(),
            size: name.len(),
        });
    }
    true
}

// Match the outer argument list. A malformed top-level comma or bracket
// discards all names in the list. An arrow after ')' invalidates the match
// and permits nested calls to be considered by the outer scanner.
fn js_args(s: &[u8], out: &mut Vec<Text>) {
    let mut i = 0;
    while i < s.len() {
        let open = i;
        i += 1;
        if s[open] != b'(' {
            continue;
        }
        let (name, before) = identifier_before(s, open);
        if matches!(
            name,
            b"" | b"catch" | b"for" | b"function" | b"if" | b"switch" | b"while" | b"with"
        ) || identifier_before(s, before).0 == b"function"
        {
            continue;
        }
        let saved = out.len();
        let mut depth = 1;
        let mut brace = 0i32;
        let mut bracket = 0i32;
        let mut quote = 0;
        let mut escaped = false;
        let mut part = i;
        let mut valid = true;
        let mut closed = false;
        for j in i..s.len() {
            let b = s[j];
            if quote != 0 {
                if escaped {
                    escaped = false
                } else if b == b'\\' {
                    escaped = true
                } else if b == quote {
                    quote = 0
                }
                continue;
            }
            match b {
                b'\'' | b'"' | b'`' => quote = b,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        let mut next = j + 1;
                        while next < s.len() && space(s[next]) {
                            next += 1
                        }
                        if s[next..].starts_with(b"=>") || s.get(next) == Some(&b'{') {
                            break;
                        }
                        valid &= brace == 0 && bracket == 0 && js_arg(s, part, j, out);
                        closed = true;
                        i = j + 1;
                        break;
                    }
                }
                b'[' => bracket += 1,
                b']' => {
                    bracket -= 1;
                    valid &= bracket >= 0
                }
                b'{' => brace += 1,
                b'}' => {
                    brace -= 1;
                    valid &= brace >= 0
                }
                b',' if depth == 1 && brace == 0 && bracket == 0 => {
                    valid &= js_arg(s, part, j, out);
                    part = j + 1;
                }
                _ => {}
            }
        }
        if !valid || !closed {
            out.truncate(saved)
        }
    }
}

/// # Safety
/// Caller lends n source bytes until return, and provides a writable count.
/// Returned spans are offsets into the original length-preserved source.
#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub unsafe extern "C" fn rust_call_names(
    src: *const u8,
    n: usize,
    masked: u8,
    dart: u8,
    args: u8,
    count: *mut usize,
) -> *mut Text {
    let s = if n == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(src, n) }
    };
    let mut owned;
    let s = if masked == 0 {
        owned = s.to_vec();
        mask_calls(&mut owned);
        &owned[..]
    } else {
        s
    };
    let mut out = Vec::new();
    if args == 0 {
        bare_calls(
            s,
            CallFilter::Legacy {
                allow_globals: dart != 0,
            },
            &mut out,
        )
    } else {
        js_args(s, &mut out)
    }
    unsafe { *count = out.len() }
    if out.is_empty() {
        std::ptr::null_mut()
    } else {
        Box::into_raw(out.into_boxed_slice()) as *mut Text
    }
}

/// # Safety
/// The arguments must be the nonempty slice returned by rust_call_names.
#[cfg(not(feature = "standalone"))]
#[no_mangle]
pub unsafe extern "C" fn rust_free_names(spans: *mut Text, count: usize) {
    unsafe {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            spans, count,
        )))
    }
}

// Flow facts retain the offset of the terminal identifier, whereas a PHP
// constructor can name an absolute, relative or imported namespace path.
#[cfg(feature = "standalone")]
pub(crate) fn php_constructor_start(bytes: &[u8], mut start: usize) -> Option<usize> {
    if start > 0 && bytes[start - 1] == b'\\' {
        while let Some(c) = char_before(bytes, start).filter(|&c| name_char(c) || c == '\\') {
            start -= c.len_utf8();
        }
    }
    let end = skip_back(bytes, start);
    (end >= 3 && bytes[end - 3..end].eq_ignore_ascii_case(b"new") && !word_before(bytes, end - 3))
        .then_some(start)
}

// PHP functions and types have independent name tables. Preserve both
// entry() and new entry(), and keep qualified constructor names intact.
#[cfg(feature = "standalone")]
pub(crate) fn scan_php_names<'a>(
    content: &'a str,
    masked: &str,
) -> (
    Vec<(&'a str, usize)>,
    std::collections::BTreeSet<(&'a str, usize)>,
) {
    let bytes = masked.as_bytes();
    let mut spans = Vec::new();
    bare_calls(bytes, CallFilter::for_language("PHP"), &mut spans);
    let mut names = Vec::new();
    let mut constructors = std::collections::BTreeSet::new();
    for token in spans {
        if let Some(start) = php_constructor_start(bytes, token.start) {
            constructors.insert((&content[start..token.start + token.size], start));
        } else {
            // A single top-level scan can cover multiple namespace blocks.
            // Defer deduplication until imports have been selected at each site.
            names.push((&content[token.start..token.start + token.size], token.start));
        }
    }
    (names, constructors)
}

// Safe, allocation-bounded scanner entry point for the standalone provider.
// Spans refer to the unmasked source. Masking preserves byte positions.
#[cfg(feature = "standalone")]
pub(crate) fn scan_names<'a>(
    content: &'a str,
    javascript: bool,
    language: &str,
    masked: bool,
) -> std::collections::BTreeMap<&'a str, bool> {
    scan_names_with_sites(content, javascript, language, masked, None, None)
}

// A component's top-level block spans the whole file. Retain the first
// direct call per name before deduplication for precise script evidence.
#[cfg(feature = "standalone")]
pub(crate) fn scan_names_with_sites<'a>(
    content: &'a str,
    javascript: bool,
    language: &str,
    masked: bool,
    sites: Option<&mut std::collections::BTreeMap<&'a str, usize>>,
    tokens: Option<&mut super::scip::Tokens>,
) -> std::collections::BTreeMap<&'a str, bool> {
    scan_filtered(
        content,
        javascript,
        CallFilter::direct(language),
        masked,
        sites,
        tokens,
    )
}

/// Go and C# historically retained script globals in their scoped
/// declaration pass only. Keep that opt-in local to those two readers.
pub(crate) fn scan_declarations<'a>(
    block: &'a str,
    language: &str,
    masked: bool,
    tokens: Option<&mut super::scip::Tokens>,
) -> std::collections::BTreeMap<&'a str, bool> {
    let filter = if crate::next::use_family(language) {
        CallFilter::Scoped
    } else {
        CallFilter::Legacy {
            allow_globals: true,
        }
    };
    scan_filtered(block, false, filter, masked, None, tokens)
}

pub(crate) fn scan_recursion(
    block: &str,
    script: bool,
    language: &str,
    tokens: &mut super::scip::Tokens,
) {
    scan_filtered(
        block,
        script,
        CallFilter::for_language(language),
        false,
        None,
        Some(tokens),
    );
}

fn scan_filtered<'a>(
    content: &'a str,
    javascript: bool,
    filter: CallFilter,
    masked: bool,
    sites: Option<&mut std::collections::BTreeMap<&'a str, usize>>,
    mut tokens: Option<&mut super::scip::Tokens>,
) -> std::collections::BTreeMap<&'a str, bool> {
    let mut scratch;
    let bytes = if masked {
        content.as_bytes()
    } else {
        scratch = content.as_bytes().to_vec();
        mask_calls(&mut scratch);
        &scratch[..]
    };
    let mut spans = Vec::new();
    bare_calls(bytes, filter, &mut spans);
    let mut names = collect_names(content, &spans, sites, tokens.as_deref_mut());
    spans.clear();
    if javascript {
        js_args(bytes, &mut spans);
        for token in spans {
            let name = &content[token.start..token.start + token.size];
            if let Some(found) = tokens.as_deref_mut() {
                found.push_callback(name, token.start);
            }
            names.entry(name).or_insert(true);
        }
    }
    names
}

#[cfg(feature = "standalone")]
pub(crate) fn masked(content: &str) -> String {
    let mut bytes = content.as_bytes().to_vec();
    mask_calls(&mut bytes);
    String::from_utf8(bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

#[cfg(feature = "standalone")]
fn collect_names<'a>(
    content: &'a str,
    spans: &[Text],
    mut sites: Option<&mut std::collections::BTreeMap<&'a str, usize>>,
    mut tokens: Option<&mut super::scip::Tokens>,
) -> std::collections::BTreeMap<&'a str, bool> {
    let mut names = std::collections::BTreeMap::new();
    let (mut line, mut pos) = (0, 0);
    for token in spans {
        let name = &content[token.start..token.start + token.size];
        if let Some(found) = tokens.as_deref_mut() {
            found.push(name, token.start);
        }
        if let Some(lines) = sites.as_deref_mut() {
            line += content.as_bytes()[pos..token.start]
                .iter()
                .filter(|&&c| c == b'\n')
                .count();
            pos = token.start;
            lines.entry(name).or_insert(line);
        }
        names.insert(name, false);
    }
    names
}

/// Per-body spans are valid only on the same view used to make the mask.
/// Language-specific replacements use the original scanner instead.
#[cfg(feature = "standalone")]
pub(crate) struct Prepared {
    pub(crate) masked: String,
    spans: Vec<Text>,
}

#[cfg(feature = "standalone")]
impl Prepared {
    pub(crate) fn new(block: &str, language: &str) -> Self {
        let masked = masked(block);
        let mut spans = Vec::new();
        if !matches!(
            language,
            "Go" | "Python" | "C#" | "Scala" | "Clojure" | "ClojureScript"
        ) {
            bare_calls(masked.as_bytes(), CallFilter::direct(language), &mut spans);
        }
        Self { masked, spans }
    }
    pub(crate) fn names<'a>(
        &self,
        block: &'a str,
        sites: Option<&mut std::collections::BTreeMap<&'a str, usize>>,
        tokens: Option<&mut super::scip::Tokens>,
    ) -> std::collections::BTreeMap<&'a str, bool> {
        collect_names(block, &self.spans, sites, tokens)
    }
}
