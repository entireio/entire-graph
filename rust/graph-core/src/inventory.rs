//! Committed provider inventory. Always use object IDs from a single pinned
//! listing, including when a path contains a newline or collides on disk.
pub(crate) mod history;
mod languages;
pub(crate) mod m_verdict;
mod platform;
mod shared;
mod vendor;

use crate::model::{digest_hex, Diagnostic, File, Inventory};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};

pub(crate) const LIMIT: usize = 4 * 1024 * 1024;
// Keep the inventory bounds aligned with internal/sem/ignore.go.
const MAX_NESTED_IGNORE_FILES: usize = 512;
const MAX_IGNORE_FILE_BYTES: usize = 1 << 20;

fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetConsoleProcessList(processes: *mut u32, count: u32) -> u32;
        }
        // As in gitutil, let Git share an existing console for Ctrl-C.
        // A windowless console also counts. A short buffer returns the
        // required count, so one slot suffices to test for attachment.
        let mut pid = 0;
        // SAFETY: pid provides one writable DWORD for the duration of the call.
        if unsafe { GetConsoleProcessList(&mut pid, 1) } == 0 {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
    }
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(name);
        }
    }
    // Match gitutil.gitSubprocessEnvironment. Repository-local config still
    // applies even when global/system config and inherited overrides are gone.
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    cmd.current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", null)
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "log.showSignature=false",
            "-c",
            "core.excludesFile=",
            "-c",
            "core.attributesFile=",
            "-c",
            "submodule.recurse=false",
            "-c",
            "log.mailmap=false",
            "-c",
            &format!("diff.orderFile={null}"),
        ]);
    cmd
}

fn read_git(root: &Path, args: &[&str]) -> io::Result<String> {
    let out = git(root).args(args).output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| io::Error::other("expected UTF-8 repository paths"))
}

fn github(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let rel = [
        "git@github.com:",
        "https://github.com/",
        "http://github.com/",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|p| url.strip_prefix(p))?;
    let (owner, name) = rel.split_once('/')?;
    let (owner, name) = (owner.trim(), name.trim());
    (!owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .then(|| format!("gh/{owner}/{name}"))
}

fn key(root: &Path) -> String {
    let mut origin = None;
    let mut others = Vec::new();
    if let Ok(config) = read_git(
        root,
        &[
            "config",
            "--local",
            "--no-includes",
            "--null",
            "--get-regexp",
            r"^remote\..*\.url$",
        ],
    ) {
        for line in config.split('\0') {
            if let Some((name, url)) = line.split_once('\n') {
                if name == "remote.origin.url" {
                    origin = Some(url)
                } else {
                    others.push(url)
                }
            }
        }
        if let Some(k) = origin.into_iter().chain(others).find_map(github) {
            return k;
        }
    }
    format!(
        "local/{}",
        root.file_name().unwrap_or_default().to_string_lossy()
    )
}

struct Blob<'a> {
    path: &'a str,
    oid: &'a str,
}

impl Blob<'_> {
    // ls-tree already supplies the object ID. These are the SHA-1 and
    // SHA-256 Git object IDs of "blob 0\0", respectively.
    fn is_empty(&self) -> bool {
        matches!(
            self.oid,
            "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
                | "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813"
        )
    }
}

struct Contents {
    data: Vec<u8>,
    size: usize,
    digest: Option<String>,
}

// Over-limit objects still contribute their file size and digest. Only their
// first KiB is retained for language detection, never the entire blob.
fn read_blob(r: &mut impl BufRead, oid: &str) -> io::Result<Contents> {
    let mut hdr = String::new();
    r.read_line(&mut hdr)?;
    let mut fields = hdr.split_whitespace();
    if fields.next() != Some(oid) || fields.next() != Some("blob") {
        return Err(io::Error::other(format!("expected blob {oid}, got {hdr}")));
    }
    let size = fields
        .next()
        .and_then(|n| n.parse::<usize>().ok())
        .ok_or_else(|| io::Error::other("invalid blob size"))?;
    let mut data = vec![0u8; if size > LIMIT { 1024 } else { size }];
    r.read_exact(&mut data)?;
    let digest = if size > LIMIT {
        let mut h = Sha256::new();
        h.update(&data);
        let mut left = size - data.len();
        while left != 0 {
            let part = r.fill_buf()?;
            if part.is_empty() {
                return Err(io::Error::other("truncated oversized blob"));
            }
            let n = left.min(part.len());
            h.update(&part[..n]);
            r.consume(n);
            left -= n;
        }
        Some(digest_hex(&h.finalize()))
    } else {
        None
    };
    let mut end = [0];
    r.read_exact(&mut end)?;
    if end[0] != b'\n' {
        return Err(io::Error::other("incorrect blob terminator"));
    }
    Ok(Contents { data, size, digest })
}

// Pipelining requests amortizes the per-process I/O cost without retaining
// the entire raw Git response. Close both pipes before waiting on any error.
fn batch(
    root: &Path,
    entries: &[&Blob<'_>],
    mut consume: impl FnMut(&str, Contents) -> io::Result<()>,
) -> io::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut child = git(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let output = child.stdout.take().unwrap();
    let input = child.stdin.take().unwrap();
    let result = std::thread::scope(|s| -> io::Result<()> {
        let tx = s.spawn(move || -> io::Result<()> {
            let mut writer = BufWriter::new(input);
            for item in entries {
                writeln!(writer, "{}", item.oid)?;
            }
            writer.flush()
        });
        let mut reader = BufReader::with_capacity(256 * 1024, output);
        for item in entries {
            consume(item.path, read_blob(&mut reader, item.oid)?)?;
        }
        drop(reader);
        tx.join()
            .map_err(|_| io::Error::other("git batch writer panicked"))?
    });
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(io::Error::other("git cat-file failed"));
    }
    Ok(())
}

fn shebang(src: &[u8]) -> Option<&'static str> {
    let prefix = &src[..src.len().min(1024)];
    if prefix.contains(&0) {
        return None;
    }
    let line = prefix
        .strip_prefix(b"#!")?
        .split(|&c| matches!(c, b'\r' | b'\n'))
        .next()?;
    let line = String::from_utf8_lossy(line);
    let mut fields = line.split_whitespace();
    let mut name = fields.next()?.rsplit('/').next()?;
    if name == "env" {
        name = fields
            .find(|v| !v.starts_with('-') && !v.contains('='))?
            .rsplit('/')
            .next()?
    }
    match name
        .to_ascii_lowercase()
        .trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
    {
        "sh" | "bash" => Some("Bash"),
        "zsh" => Some("Zsh"),
        "python" => Some("Python"),
        "perl" => Some("Perl"),
        "ruby" => Some("Ruby"),
        "node" | "nodejs" => Some("JavaScript"),
        "rscript" => Some("R"),
        _ => None,
    }
}

fn minified(src: &[u8]) -> bool {
    src.len() > 5000
        && src
            .split(|&v| v == b'\n')
            .map(<[u8]>::len)
            .filter(|n| *n > 5000)
            .sum::<usize>() as f64
            >= 0.7 * src.len() as f64
}

fn failure(path: &str, code: &str, detail: String) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity: "warning".into(),
        file_path: path.into(),
        effect_on_semantic_completeness: if code == "E_UNSUPPORTED_LANGUAGE" {
            "file omitted because no parser is available"
        } else {
            "file record emitted but symbol parsing skipped"
        }
        .into(),
        effect_scope: "file".into(),
        detail,
        ..Default::default()
    }
}

// V and Verilog share .v and both can start with "module name". Look for
// HDL headers and paired declarations outside comments and literals.
pub(crate) fn verilog_source(data: &[u8]) -> bool {
    enum State {
        Search,
        Name,
        Header,
        Import,
        Package,
        Colon,
        Standalone,
        PossibleVFunction(usize),
        Body,
    }

    // Only plain "module name;" can introduce declarations in either
    // language. Track V declaration shapes without looking through comments,
    // strings or macro bodies for a matching delimiter.
    enum VDecl {
        Hdl,
        Start,
        Name(u8),
        Delimiter(u8),
        Generics(u8),
        Found,
    }
    let mut v_decl = VDecl::Hdl;

    // Advance through each byte once. A quote inside an escaped run can
    // never restart a second scan of the remainder of that run.
    let mut state = State::Search;
    let mut terminator: &[u8] = b"";
    let mut can_end = false;
    let mut line_start = true;
    let mut in_define = false;
    let mut i = 0;
    let ident = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$');
    while i < data.len() {
        let start = i;
        let byte = data[i];
        i += 1;
        if byte.is_ascii_whitespace() {
            if byte == b'\n' {
                line_start = true;
                in_define &= data[..start].ends_with(b"\\") || data[..start].ends_with(b"\\\r");
            }
            continue;
        }
        if byte == b'/' && data.get(i) == Some(&b'/') {
            while i < data.len() && data[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if byte == b'/' && data.get(i) == Some(&b'*') {
            i += 1;
            while i < data.len() {
                if data[i] == b'\n' {
                    line_start = true;
                    in_define = false;
                }
                if data[i] == b'*' && data.get(i + 1) == Some(&b'/') {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // A leading directive or in-module macro is a single token, not
        // the start of a quoted span ending at a later `endif.
        let hdl = in_define
            || (!matches!(v_decl, VDecl::Found)
                && matches!(
                    state,
                    State::Body | State::Standalone | State::PossibleVFunction(_)
                ));
        if byte == b'`' && (line_start || hdl) && data.get(i).is_some_and(ident) {
            while data.get(i).is_some_and(ident) {
                i += 1;
            }
            if !in_define && matches!(&data[start + 1..i], b"timescale" | b"include") {
                return true;
            }
            // Macro bodies can contain nested macros and apostrophes,
            // but declarations there are not part of the source yet.
            in_define |= &data[start + 1..i] == b"define";
            line_start = false;
            continue;
        }
        let declaration_start = can_end || (line_start && !matches!(v_decl, VDecl::Hdl));
        line_start = false;
        // Apostrophes in HDL denote numbers such as 1'b0 and 'hff.
        // Quoted V text is skipped before it can start a declaration.
        if byte == b'"' || !hdl && matches!(byte, b'\'' | b'`') {
            while i < data.len() {
                let c = data[i];
                i += 1;
                if c == byte {
                    break;
                }
                if c == b'\\' && i < data.len() {
                    i += 1;
                }
            }
            can_end = false;
            continue;
        }
        if ident(&byte) {
            while data.get(i).is_some_and(ident) {
                i += 1;
            }
        } else if byte == b'\\' {
            while i < data.len() && !data[i].is_ascii_whitespace() {
                i += 1;
            }
        }
        if in_define {
            continue;
        }
        let token = &data[start..i];
        // A sized literal in a preamble (e.g. parameter W = 8'shff)
        // must not open a V string that hides a later module.
        if byte.is_ascii_digit()
            && data.get(i) == Some(&b'\'')
            && token.iter().all(|c| c.is_ascii_digit() || *c == b'_')
        {
            let base = i + 1 + usize::from(matches!(data.get(i + 1), Some(b's' | b'S')));
            if data
                .get(base)
                .is_some_and(|c| matches!(c.to_ascii_lowercase(), b'b' | b'o' | b'd' | b'h'))
            {
                i = base + 1;
                while data.get(i).is_some_and(ident) {
                    i += 1;
                }
            }
        }
        match state {
            State::Search => {
                v_decl = if token == b"module" {
                    VDecl::Start
                } else {
                    VDecl::Hdl
                };
                terminator = match token {
                    b"module" | b"macromodule" => b"endmodule",
                    b"package" => b"endpackage",
                    b"function" => b"endfunction",
                    b"task" => b"endtask",
                    b"class" => b"endclass",
                    b"interface" => b"endinterface",
                    b"fn" => return false,
                    b"primitive" => b"endprimitive",
                    _ => continue,
                };
                state = if matches!(terminator, b"endmodule" | b"endprimitive") {
                    State::Name
                } else {
                    State::Standalone
                };
            }
            State::Name => {
                if matches!(token, b"automatic" | b"static") {
                    v_decl = VDecl::Hdl;
                    continue;
                }
                state = if byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'\\') {
                    State::Header
                } else {
                    State::Search
                };
            }
            State::Header => {
                // V follows the module name with declarations like
                // "fn endmodule()". HDL requires a header delimiter.
                state = if token == b"import" {
                    State::Import
                } else if matches!(token, b";" | b"(" | b"#") {
                    State::Body
                } else {
                    State::Search
                };
                can_end = token == b";";
                if !can_end {
                    v_decl = VDecl::Hdl;
                }
            }
            // SystemVerilog permits package imports before a module's
            // port list. V imports have no double colon.
            State::Import => state = State::Package,
            State::Package if token == b":" => state = State::Colon,
            State::Colon if token == b":" => return true,
            State::Package | State::Colon => state = State::Search,
            State::Standalone => {
                if token == terminator {
                    return true;
                }
            }
            // After "module name;" both a V function and an HDL
            // instantiation can start with "fn name(...)". Braces in
            // port expressions are concatenations, not a function body.
            State::PossibleVFunction(depth) => match token {
                b"(" => state = State::PossibleVFunction(depth + 1),
                b")" => state = State::PossibleVFunction(depth.saturating_sub(1)),
                b"{" if depth == 0 => return false,
                b";" | b"=" if depth == 0 => {
                    state = State::Body;
                    can_end = token == b";";
                }
                _ => {}
            },
            State::Body => {
                if declaration_start && token == b"pub" {
                    can_end = true;
                    continue;
                }
                if declaration_start && token == b"fn" {
                    state = State::PossibleVFunction(0);
                    continue;
                }
                // V types have capitalized names. Requiring a name and the
                // right delimiter excludes HDL forms such as "struct packed
                // {...}", "enum logic {...}", and "const int N = ...".
                v_decl = match v_decl {
                    VDecl::Hdl | VDecl::Found => v_decl,
                    VDecl::Name(end)
                        if byte.is_ascii_uppercase()
                            || (end == b'=' && byte.is_ascii_lowercase()) =>
                    {
                        VDecl::Delimiter(end)
                    }
                    VDecl::Delimiter(end) if byte == end => VDecl::Found,
                    VDecl::Delimiter(end) if byte == b'[' => VDecl::Generics(end),
                    VDecl::Generics(end) if byte == b']' => VDecl::Delimiter(end),
                    VDecl::Generics(_) if ident(&byte) || byte == b',' => v_decl,
                    _ if declaration_start => match token {
                        b"struct" | b"union" | b"interface" | b"enum" => VDecl::Name(b'{'),
                        b"type" | b"const" => VDecl::Name(b'='),
                        _ => VDecl::Start,
                    },
                    _ => VDecl::Start,
                };
                if matches!(token, b"endmodule" | b"endprimitive") && token != terminator {
                    return false;
                }
                if can_end && token == terminator && !data[i..].trim_ascii_start().starts_with(b"(")
                {
                    return true;
                }
                can_end = matches!(
                    token,
                    b";" | b"end"
                        | b"endgenerate"
                        | b"endfunction"
                        | b"endtask"
                        | b"endcase"
                        | b"endtable"
                        | b"endspecify"
                        | b"join"
                );
            }
        }
    }
    // Keep unterminated modules for HDL diagnostics unless an ambiguous
    // header was followed by a V declaration. A paired terminator wins above.
    matches!(state, State::Body) && !matches!(v_decl, VDecl::Found)
}

// The language a shared extension's content selects, if not the extension's own.
pub(crate) fn shared_extension_language(
    path: &str,
    language: &str,
    data: &[u8],
) -> Option<&'static str> {
    shared::classify(path, language, data)
}

pub(crate) fn classify_content<'a>(path: &str, language: &'a str, data: &[u8]) -> &'a str {
    if let Some(other) = shared::classify(path, language, data) {
        return other;
    }
    if language == "Puppet" && crate::pascal::is_source(data) {
        return "Pascal";
    }
    if language == "V" && verilog_source(data) {
        return "Verilog";
    }
    // A Flux resource can share a filename with a Kustomize overlay.
    if language == "Kustomize"
        && data.split(|b| *b == b'\n').any(|line| {
            line.starts_with(b"apiVersion:")
                && line[b"apiVersion:".len()..]
                    .trim_ascii_start()
                    .starts_with(b"kustomize.toolkit.fluxcd.io/")
        })
        && data.split(|b| *b == b'\n').any(|line| {
            line.strip_prefix(b"kind:")
                .is_some_and(|v| v.trim_ascii() == b"Kustomization")
        })
    {
        "YAML"
    } else {
        language
    }
}

// Both Go import indexes and the module symbol use the same path and
// one-based declaration line, including the path inside a directive block.
pub(crate) fn go_module(content: &[u8]) -> Option<(usize, &str)> {
    let mut lines = std::str::from_utf8(content)
        .ok()?
        .lines()
        .enumerate()
        .map(|(i, line)| (i + 1, line.split("//").next().unwrap().trim()))
        .filter(|(_, text)| !text.is_empty());
    let (mut line, declaration) = lines.find_map(|(i, text)| {
        text.strip_prefix("module")
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map(|rest| (i, rest.trim()))
    })?;
    let path = if let Some(rest) = declaration.strip_prefix('(') {
        let (i, value) = if rest.trim().is_empty() {
            lines.next()?
        } else {
            (line, rest.trim())
        };
        line = i;
        if let Some(value) = value.strip_suffix(')') {
            value.trim()
        } else if lines.next()?.1 == ")" {
            value
        } else {
            return None;
        }
    } else {
        declaration
    };
    let name = path.trim_matches(['"', '\x60']);
    (!name.is_empty() && !name.contains(char::is_whitespace) && !name.contains(['(', ')']))
        .then_some((line, name))
}

fn unsupported_extension(path: &str) -> Option<&str> {
    let (_, ext) = path.rsplit_once('.')?;
    matches!(ext.to_ascii_lowercase().as_str(), "for" | "fsharp").then_some(ext)
}

fn manifest_input(path: &str) -> bool {
    matches!(
        path.rsplit('/').next(),
        Some(
            "go.work"
                | "go.sum"
                | "setup.cfg"
                | "project.godot"
                | "artisan"
                | "Directory.Build.props"
                | "Directory.Build.targets"
        )
    )
}

fn source_requests<'a>(paths: impl Iterator<Item = &'a Blob<'a>>) -> Vec<&'a Blob<'a>> {
    paths
        // Only empty files can be ruled out as scripts from the listing.
        // Read every input that can still produce a record or diagnostic.
        .filter(|b| {
            !b.is_empty()
                || languages::for_path(b.path).is_some()
                || unsupported_extension(b.path).is_some()
                || manifest_input(b.path)
        })
        .collect()
}

fn include(inv: &mut Inventory, path: &str, blob: Contents) {
    let Contents {
        mut data,
        size,
        mut digest,
    } = blob;
    // A UTF-16 or UTF-32 script routes by its decoded first line.
    let Some(language) = languages::for_path(path)
        .or_else(|| shebang(&data))
        .or_else(|| {
            crate::encoding::decode_prefix(&data[..data.len().min(4096)])
                .and_then(|text| shebang(&text))
        })
    else {
        if let Some(ext) = unsupported_extension(path) {
            inv.failures.push(failure(
                path,
                "E_UNSUPPORTED_LANGUAGE",
                format!("unsupported source extension .{ext}"),
            ));
        }
        if size <= LIMIT && manifest_input(path) {
            inv.manifests.insert(path.to_owned(), data);
        }
        return;
    };
    let mut failures = Vec::new();
    let mut warning = None;
    if size <= LIMIT {
        match crate::encoding::decode(&data) {
            Ok(None) => {}
            Ok(Some(text)) => {
                // The file record names the bytes on disk, not their decoding.
                digest.get_or_insert_with(|| digest_hex(&Sha256::digest(&data)));
                data = text;
            }
            Err(problem) if problem.marked => {
                failures.push(crate::encoding::diagnostic(path, problem))
            }
            Err(problem) => warning = Some(problem),
        }
    }
    if language == "Pascal" && crate::pascal::unrelated_include(path, &data) {
        return;
    }
    if crate::fallback::scripts::unclassified_input(path, language, &data, size) {
        return;
    }
    if size <= LIMIT && language == "Apex" && crate::syntax::apex::unrelated_class(path, &data) {
        return;
    }
    let language = match inv.m_verdicts.get(path) {
        Some(&v) => m_verdict::read_as(v, &data),
        _ => classify_content(path, language, &data),
    };
    if language == "Go Module" && size <= LIMIT {
        // Full Go import resolution reads the manifests independently of symbols.
        inv.manifests.insert(path.to_owned(), data.clone());
    }
    if size <= LIMIT && language == "Go" && !platform::include(path, &data) {
        return;
    }
    if size <= LIMIT && failures.is_empty() && crate::encoding::binary(&data) {
        failures.push(crate::encoding::binary_failure(path, language));
        digest.get_or_insert_with(|| digest_hex(&Sha256::digest(&data)));
        data.clear();
    } else if let Some(problem) = warning {
        inv.warnings
            .push(crate::encoding::diagnostic(path, problem));
    }
    if size > LIMIT {
        data.clear();
        failures.push(failure(path,"E_FILE_TOO_LARGE",format!("file is {size} bytes, above max parser input {LIMIT} bytes; content was never held in memory")));
    } else if failures.is_empty() && minified(&data) {
        failures.push(failure(
            path,
            "E_MINIFIED",
            "file appears minified/bundled (very long lines); not analyzed as source".into(),
        ));
    }
    inv.files.push(File {
        record_type: "file",
        id: format!("{}:file:{}", inv.key, path),
        path: path.into(),
        blob: digest.unwrap_or_else(|| digest_hex(&Sha256::digest(&data))),
        language: language.into(),
        bytes: size,
        content: data,
        skip: !failures.is_empty(),
        failures,
        ..Default::default()
    });
}

// Mirror the built-in credential-store exclusions before requesting any
// contents from Git. A credentials/ source package is not itself a store.
fn credential(path: &str) -> bool {
    let path = path.to_lowercase();
    let base = path.rsplit('/').next().unwrap();
    if matches!(
        base,
        "credentials"
            | ".git-credentials"
            | "credentials.tfrc.json"
            | "application_default_credentials.json"
    ) || [".docker/config.json", ".kube/config"].iter().any(|key| {
        path.strip_suffix(key)
            .is_some_and(|p| p.is_empty() || p.ends_with('/'))
    }) {
        return true;
    }
    let mut store = false;
    for part in path.split('/') {
        let ext = part.rsplit_once('.').map_or("", |(_, ext)| ext);
        if matches!(
            part,
            ".envrc"
                | ".npmrc"
                | ".netrc"
                | "_netrc"
                | ".pgpass"
                | ".htpasswd"
                | ".pypirc"
                | ".dockercfg"
                | ".boto"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
        ) || part.starts_with(".env.")
            || matches!(
                ext,
                "env"
                    | "pem"
                    | "key"
                    | "pfx"
                    | "p12"
                    | "pkcs12"
                    | "jks"
                    | "keystore"
                    | "truststore"
                    | "ppk"
                    | "kdbx"
                    | "asc"
                    | "gpg"
            )
            || (matches!(ext, "json" | "yml" | "yaml" | "ini" | "toml")
                && (store
                    || matches!(part.split_once('.').unwrap().0, "secrets" | "credentials")
                        && part.matches('.').count() == 1))
            || (store && matches!(ext, "cfg" | "conf" | "properties" | "txt" | "enc"))
        {
            return true;
        }
        store |= matches!(part, "secrets" | "credentials");
    }
    false
}

pub fn load(root: &Path) -> io::Result<Inventory> {
    let root =
        std::path::absolute(root)?
            .components()
            .fold(std::path::PathBuf::new(), |mut p, c| {
                if c == std::path::Component::ParentDir {
                    p.pop();
                } else {
                    p.push(c);
                }
                p
            });
    let commit = read_git(&root, &["rev-parse", "--verify", "HEAD^{commit}"])?
        .trim()
        .to_owned();
    let tree = read_git(
        &root,
        &["rev-parse", "--verify", &format!("{commit}^{{tree}}")],
    )?
    .trim()
    .to_owned();
    let mut inv = Inventory {
        root: root.to_string_lossy().into_owned(),
        key: key(&root),
        commit,
        tree,
        ..Default::default()
    };
    let raw = read_git(&root, &["ls-tree", "-rz", "--end-of-options", &inv.tree])?;
    let mut paths = Vec::new();
    for row in raw.split_terminator('\0') {
        let (header, path) = row
            .split_once('\t')
            .ok_or_else(|| io::Error::other("malformed ls-tree record"))?;
        let mut fields = header.split_whitespace();
        let mode = fields
            .next()
            .and_then(|s| u32::from_str_radix(s, 8).ok())
            .ok_or_else(|| io::Error::other("invalid git file mode"))?;
        if mode & 0o170000 != 0o100000 || credential(path) {
            continue;
        }
        let oid = fields
            .nth(1)
            .ok_or_else(|| io::Error::other("missing blob ID"))?;
        paths.push(Blob { path, oid });
    }
    let policies: Vec<_> = paths
        .iter()
        .filter(|b| {
            b.path.rsplit('/').next() == Some(".gitignore") || b.path.ends_with("/.graphignore")
        })
        .collect();
    if policies.iter().filter(|b| b.path.contains('/')).count() > MAX_NESTED_IGNORE_FILES {
        return Err(io::Error::other("too many nested ignore files"));
    }
    let mut graph_ignore = vendor::GraphIgnore::load(&root)?;
    let mut rules = vendor::Rules::default();
    batch(&root, &policies, |file, blob| {
        if blob.size > MAX_IGNORE_FILE_BYTES {
            return Err(io::Error::other(format!("oversize ignore file {file}")));
        }
        let content = String::from_utf8_lossy(&blob.data);
        if let Some(dir) = file.strip_suffix("/.graphignore") {
            graph_ignore.add(dir, &content)?;
        }
        rules.add(file, content.trim_start_matches('\u{feff}'));
        Ok(())
    })?;
    let selected = source_requests(
        paths
            .iter()
            .filter(|b| rules.keep(b.path) && graph_ignore.keep(b.path)),
    );
    // The language of `.m` files, from the whole listing first; only the
    // files whose content the verdict needs are read for it.
    let plan = m_verdict::plan(
        paths
            .iter()
            .filter(|b| rules.keep(b.path) && graph_ignore.keep(b.path))
            .map(|b| b.path),
    );
    let needs: std::collections::BTreeSet<String> = plan.needs().into_iter().collect();
    let wanted: Vec<_> = selected
        .iter()
        .copied()
        .filter(|b| needs.contains(b.path))
        .collect();
    // Each needed file is classified as it is read; only that is kept.
    let mut named: std::collections::BTreeMap<String, Option<bool>> =
        std::collections::BTreeMap::new();
    batch(&root, &wanted, |path, blob| {
        named.insert(path.to_owned(), m_verdict::classify_bytes(&blob.data));
        Ok(())
    })?;
    inv.m_verdicts = plan.decide_classified(&named);
    batch(&root, &selected, |path, blob| {
        include(&mut inv, path, blob);
        Ok(())
    })?;
    Ok(inv)
}

// Classifies in-memory files exactly as load does, without a repository.
#[cfg(test)]
pub(crate) fn fixture_files(files: &[(String, String)]) -> Inventory {
    let files: Vec<_> = files
        .iter()
        .map(|(path, code)| (path.as_str(), code.as_bytes()))
        .collect();
    fixture_bytes(&files)
}

// The same for content that need not be UTF-8.
#[cfg(test)]
pub(crate) fn fixture_bytes(files: &[(&str, &[u8])]) -> Inventory {
    let mut inv = Inventory {
        full: true,
        key: "fixture".into(),
        ..Default::default()
    };
    let mut files = files.to_vec();
    files.sort();
    for (path, code) in files {
        include(
            &mut inv,
            path,
            Contents {
                data: code.to_vec(),
                size: code.len(),
                digest: None,
            },
        );
    }
    inv
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    struct TestRepo(PathBuf);

    impl TestRepo {
        fn new() -> Self {
            let id = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("graph-ignore-{}-{id}", std::process::id()));
            fs::create_dir(&root).unwrap();
            let repo = Self(root);
            read_git(&repo.0, &["init", "-q"]).unwrap();
            repo
        }

        fn write(&self, name: &str, content: &str) {
            let file = self.0.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }

        fn commit(&self) {
            read_git(&self.0, &["add", "-f", "."]).unwrap();
            read_git(
                &self.0,
                &[
                    "-c",
                    "user.name=Graph Test",
                    "-c",
                    "user.email=test@example.org",
                    "commit",
                    "-qm",
                    "fixture",
                ],
            )
            .unwrap();
        }
    }

    impl Drop for TestRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn empty_unknown_files_need_no_batch_requests() {
        // git hash-object --stdin for empty input (both object formats)
        // and for the single byte x (SHA-1).
        let empty = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
        let empty256 = "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813";
        let nonempty = "c1b0730e0133447badcfd47fd144e254807b06e1";
        let entries = [
            ("a.unknown", empty),
            ("bin/empty", empty256),
            ("bin/tool.unknown", nonempty),
            // A missing blob for recognised source must still fail the read.
            ("empty.py", empty),
            ("main.py", nonempty),
            ("Cargo.toml", empty),
        ]
        .map(|(path, oid)| Blob { path, oid });
        let requests = source_requests(entries.iter());
        let paths: Vec<_> = requests.iter().map(|b| b.path).collect();
        assert_eq!(
            paths,
            ["bin/tool.unknown", "empty.py", "main.py", "Cargo.toml"]
        );
    }

    #[test]
    fn empty_files_keep_their_inventory_semantics() {
        let repo = TestRepo::new();
        repo.write("a.py", "");
        repo.write("b.unmapped", "#!/usr/bin/env python3\ndef tool(): pass\n");
        repo.write("c.unmapped", "");
        repo.write("d.py", "def run(): pass\n");
        repo.write("e.for", "");
        repo.write("go.work", "");
        repo.commit();
        let inv = load(&repo.0).unwrap();
        let files: Vec<_> = inv.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(files, ["a.py", "b.unmapped", "d.py"]);
        assert_eq!(inv.files[0].bytes, 0);
        assert_eq!(inv.files[1].language, "Python");
        assert_eq!(inv.files[2].content, b"def run(): pass\n");
        assert_eq!(inv.failures.len(), 1);
        assert_eq!(inv.failures[0].code, "E_UNSUPPORTED_LANGUAGE");
        assert!(inv.manifests["go.work"].is_empty());
    }

    #[test]
    fn committed_ignore_modes_match_host() {
        #[derive(serde::Deserialize)]
        struct Case {
            name: String,
            policies: std::collections::BTreeMap<String, String>,
            files: Vec<String>,
            want: Vec<String>,
        }
        // Also exercised by TestIgnoreModes across the Go host's three views.
        let cases: Vec<Case> = serde_json::from_str(include_str!(
            "../../../internal/sem/testdata/ignore_modes.json"
        ))
        .unwrap();
        for case in cases {
            let repo = TestRepo::new();
            for (path, content) in &case.policies {
                repo.write(path, content);
            }
            for path in &case.files {
                repo.write(path, "package p\n");
            }
            repo.commit();
            // Nested policy comes from the pinned tree, even after a local edit.
            for path in case
                .policies
                .keys()
                .filter(|p| p.ends_with("/.graphignore"))
            {
                repo.write(path, "*.go\n");
            }
            let actual: Vec<_> = load(&repo.0)
                .unwrap()
                .files
                .into_iter()
                .map(|file| file.path)
                .filter(|path| path.ends_with(".go"))
                .collect();
            assert_eq!(actual, case.want, "{}", case.name);
        }
    }

    #[test]
    fn committed_ignore_limits() {
        let repo = TestRepo::new();
        repo.write("pkg/.gitignore", &"#".repeat(MAX_IGNORE_FILE_BYTES + 1));
        repo.commit();
        assert!(
            matches!(load(&repo.0),Err(e) if e.to_string().contains("oversize ignore file pkg/.gitignore"))
        );

        // Both filenames draw from one limit, excluding the root policy.
        repo.write("pkg/.gitignore", "# policy\n");
        repo.write(".gitignore", "# root\n");
        for i in 1..MAX_NESTED_IGNORE_FILES {
            repo.write(&format!("dir{i}/.graphignore"), "# policy\n");
        }
        repo.commit();
        load(&repo.0).unwrap();
        repo.write("pkg/.graphignore", "# extra\n");
        repo.commit();
        assert!(
            matches!(load(&repo.0),Err(e) if e.to_string().contains("too many nested ignore files"))
        );
    }

    #[test]
    fn oversized_includes_require_pascal_evidence_in_the_prefix() {
        let mut inv = Inventory::default();
        for (path, prefix) in [
            ("table.inc", "#define TABLE"),
            ("index.INC", "<?php function foo() {}"),
            ("extra.Inc", "procedure Extra;"),
        ] {
            include(
                &mut inv,
                path,
                Contents {
                    data: prefix.as_bytes().to_vec(),
                    size: LIMIT + 1,
                    digest: Some("digest".into()),
                },
            );
        }
        assert_eq!(inv.files.len(), 1);
        let file = &inv.files[0];
        assert_eq!(file.path, "extra.Inc");
        assert!(file.skip && file.content.is_empty());
        assert_eq!(file.failures[0].code, "E_FILE_TOO_LARGE");
    }

    #[test]
    fn go_module_is_both_a_symbol_and_import_context() {
        let mut inv = Inventory::default();
        let data =
            b"// example\nmodule \"example.org/~user/a.b\"\nrequire example.org/dep v1.0.0\n";
        let path = "sub/go.mod";
        include(
            &mut inv,
            path,
            Contents {
                data: data.to_vec(),
                size: data.len(),
                digest: None,
            },
        );
        assert_eq!(inv.manifests[path], data);
        assert!(languages::for_path("other.mod").is_none());
        // Rake files are Ruby, so their task blocks are read (trail #3480).
        for path in ["Rakefile", "lib/tasks/ops.rake", "Rakefile.rb"] {
            assert_eq!(languages::for_path(path), Some("Ruby"), "{path}");
        }
        let file = &inv.files[0];
        let symbols = crate::symbols::records("test", file, crate::parse(file).entities);
        // The module, then its one required dependency.
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].kind, "module");
        assert_eq!(symbols[0].name, "example.org/~user/a.b");
        assert_eq!(symbols[0].start_line, 2);
        assert_eq!(symbols[1].kind, "dependency");
        assert_eq!(symbols[1].name, "example.org/dep");
        assert_eq!(symbols[1].start_line, 3);
    }

    #[test]
    fn go_module_block_skips_comments_and_empty_lines() {
        let src = b"module (\n  // comment\n\n  \"example.org/a.b\" // module\n)\n";
        let parsed = crate::fallback::parse("go.mod", "Go Module", src);
        assert_eq!(go_module(src), Some((4, "example.org/a.b")));
        assert_eq!(parsed.entities.len(), 1);
        assert_eq!(parsed.entities[0].name, "example.org/a.b");
        assert_eq!(parsed.entities[0].start_line, 4);
        assert_eq!(go_module(b"module (\n)"), None);
        assert_eq!(go_module(b"module (\nfirst\nsecond\n)"), None);
        assert_eq!(go_module(b"module (\nexample.org/missing"), None);
        assert_eq!(
            go_module(b"module (example.org/lib)"),
            Some((1, "example.org/lib"))
        );
        assert_eq!(
            go_module(b"module\texample.org/test // comment"),
            Some((1, "example.org/test"))
        );
    }

    fn fixture(path: &str, code: &str) -> Inventory {
        fixture_bytes(path, code.as_bytes())
    }

    fn fixture_bytes(path: &str, code: &[u8]) -> Inventory {
        let mut inv = Inventory {
            full: true,
            key: "fixture".into(),
            ..Default::default()
        };
        include(
            &mut inv,
            path,
            Contents {
                data: code.to_vec(),
                size: code.len(),
                digest: None,
            },
        );
        crate::populate(&mut inv);
        inv
    }

    #[test]
    fn nested_declarations_do_not_call_constructors() {
        for (path, expected, source) in [
            ("billing.rb", "Billing.render", "class Invoice\nend\nmodule Billing\n  TYPE = Invoice\n  def render()\n  end\nend"),
            ("billing.rb", "Billing.render", "class Invoice\nend\nmodule Billing\n  def Invoice.render()\n  end\nend"),
            ("billing.rb", "Invoice.initialize", "module Billing\n  class Invoice\n    def initialize(amount)\n    end\n  end\nend"),
            ("billing.rb", "Invoice.initialize", "class Billing\n  class Invoice\n    def initialize()\n    end\n  end\nend"),
            ("billing.rb", "Invoice.render", "module Billing\n  module Invoice\n    def render()\n    end\n  end\nend"),
            ("billing.rb", "Invoice.initialize", "module Billing\n  class Invoice\n  end\n  class Invoice\n    def initialize()\n    end\n  end\nend"),
            ("billing.py", "Billing.Invoice.__init__", "class Billing:\n    class Invoice:\n        def __init__(self):\n            pass\n"),
            ("billing.cr", "billing", "module Billing\n  class Invoice\n    def initialize()\n    end\n  end\nend"),
            ("billing.ex", "Invoice.new", "defmodule Billing do\n  defmodule Invoice do\n    def new(), do: %{}\n  end\nend"),
        ] {
            let mut inv = fixture(path, source);
            let file = &inv.files[0];
            assert!(file.failures.is_empty(), "{path}: {:?}", file.failures);
            // Crystal has inventory coverage only. Verify the document reaches
            // resolution without claiming it has a parsed constructor.
            let kind = if path == "billing.cr" {
                assert_eq!(file.language, "Crystal");
                "document"
            } else {
                "method"
            };
            assert!(file.symbols.iter().any(|s| s.kind == kind && s.qualified_name == expected), "{path}: {expected}");
            for full in [false, true] {
                inv.full = full;
                crate::edges::resolve(&inv, &mut |row| {
                    assert!(!matches!(row.kind.as_str(), "CALLS" | "CONSTRUCTS"), "{path} full={full}: {} {} -> {}\n{source}", row.kind, row.from_id, row.to_id);
                });
            }
        }
    }

    #[test]
    fn other_encodings_yield_the_symbols_of_their_utf8_twin() {
        let text = "class Grüße:\n    def größe(self):\n        return 1\n";
        let names = |inv: &Inventory| -> Vec<String> {
            inv.files[0]
                .symbols
                .iter()
                .map(|s| format!("{} {}", s.qualified_name.as_str(), s.signature))
                .collect()
        };
        let twin = fixture("twin.py", text);
        assert_eq!(
            names(&twin),
            ["Grüße class Grüße", "Grüße.größe def größe(self)"]
        );
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let latin: Vec<u8> = text
            .chars()
            .map(|c| u8::try_from(u32::from(c)).unwrap())
            .collect();
        for data in [utf16, latin] {
            let inv = fixture_bytes("twin.py", &data);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            assert_eq!(names(&inv), names(&twin));
            // The file record still describes the bytes on disk.
            assert_eq!(inv.files[0].bytes, data.len());
            assert_eq!(inv.files[0].blob, digest_hex(&Sha256::digest(&data)));
        }
        // Unmarked text in another encoding (a byte Windows-1252 leaves
        // unassigned; Shift-JIS punctuation 、。 is 81 41 81 42) is parsed as
        // it is, as before decoding, so its ASCII identifiers survive.
        for data in [
            b"def plain():\n    return '\x81'\n".as_slice(),
            b"# \x81\x41\x81\x42\ndef plain():\n    return 1\n",
        ] {
            let inv = fixture_bytes("other.py", data);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            assert!(!inv.files[0].skip);
            assert_eq!(names(&inv), ["plain def plain()"]);
            assert_eq!(inv.warnings.len(), 1, "{:?}", inv.warnings);
            assert_eq!(inv.warnings[0].code, "W_UNDECODED_SOURCE");
            assert_eq!(inv.warnings[0].file_path, "other.py");
        }
        // An extensionless UTF-16 script routes by its decoded shebang.
        let script: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(
                "#!/usr/bin/env python3\ndef tool():\n    return 1\n"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            )
            .collect();
        let inv = fixture_bytes("bin/tool", &script);
        assert_eq!(inv.files.len(), 1);
        assert_eq!(inv.files[0].language, "Python");
        assert_eq!(names(&inv), ["tool def tool()"]);
        // A byte-order mark that misdescribes the file: nothing to parse.
        let inv = fixture_bytes("bad.py", b"\xff\xfed\x00e\x00f");
        assert!(inv.files[0].symbols.is_empty() && inv.files[0].skip);
        assert_eq!(inv.failures.len(), 1);
        assert_eq!(inv.failures[0].code, "E_UNSUPPORTED_ENCODING");
        assert_eq!(inv.failures[0].file_path, "bad.py");
    }

    #[test]
    fn cuda_launch_bounds_are_not_parameter_types() {
        let mut inv = fixture(
            "bounds.cu",
            "struct Policy { static constexpr int size = 32; };\n\
             struct Item {};\n\
             __global__ void __launch_bounds__(Policy::size * 2) update(Item *out) {}",
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut params = Vec::new();
        crate::resolve_base_relations(&mut inv, |r| {
            if r.kind == "PARAM_TYPE" && r.from_id.ends_with(":update") {
                params.push(r.to_id.clone());
            }
        });
        assert_eq!(params.len(), 1, "{params:?}");
        assert!(params[0].ends_with(":struct:Item"), "{params:?}");
    }

    #[test]
    fn kernel_entry_points_and_launches() {
        let mut inv = fixture(
            "totals.cu",
            r#"
__global__ void line_totals(float *p) {}
__device__ float helper(float x) { return x; }
void unrelated() { /* line_totals<<<1, 1>>>(0); */ }
void run_totals(float *p, int grid, int block) {
    line_totals<<<grid, block>>>(p);
}
"#,
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols = &inv.files[0].symbols;
        let kernel = symbols.iter().find(|s| s.name == "line_totals").unwrap();
        assert_eq!(kernel.aliases, ["kernel:line_totals"]);
        assert_eq!(kernel.signature, "__global__ void line_totals(float *p)");
        assert!(symbols
            .iter()
            .filter(|s| s.id != kernel.id)
            .all(|s| s.aliases.is_empty()));
        let target = kernel.id.clone();
        let caller = symbols
            .iter()
            .find(|s| s.name == "run_totals")
            .unwrap()
            .id
            .clone();
        let mut callers = Vec::new();
        crate::resolve_base_relations(&mut inv, |r| {
            if r.kind == "CALLS" && r.to_id == target {
                callers.push(r.from_id.clone());
            }
        });
        assert_eq!(callers, [caller]);

        let inv = fixture(
            "scale.metal",
            "kernel void scale(device float *p [[buffer(0)]]) { p[0] *= 2; }",
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let kernel = &inv.files[0].symbols[0];
        assert_eq!(kernel.aliases, ["kernel:scale"]);
        assert_eq!(
            kernel.signature,
            "kernel void scale(device float *p [[buffer(0)]])"
        );
        let invalid = fixture(
            "broken.cu",
            "__global__ void k() {} void run() { k<<<1, >>>(); }",
        );
        assert!(invalid.failures.iter().any(|f| f.code == "E_PARSE_ERROR"));
    }

    #[test]
    fn dialect_extensions_resolve_local_calls() {
        for (path, language, source) in [
            (
                "lib.luau",
                "Lua",
                "function target() end\nfunction caller() target() end\n",
            ),
            (
                "lib.ets",
                "TypeScript",
                "function target(): void {}\nfunction caller() { target(); }\n",
            ),
            (
                "lib.cu",
                "C++",
                "void target() {}\nvoid caller() { target(); }\n",
            ),
            (
                "lib.cuh",
                "C++",
                "void target() {}\nvoid caller() { target(); }\n",
            ),
            (
                "lib.ino",
                "C++",
                "void target() {}\nvoid caller() { target(); }\n",
            ),
            (
                "lib.METAL",
                "C++",
                "void target() {}\nvoid caller() { target(); }\n",
            ),
        ] {
            let mut inv = fixture(path, source);
            assert!(inv.failures.is_empty(), "{path}: {:?}", inv.failures);
            let file = &inv.files[0];
            assert_eq!(file.language, language, "{path}");
            let id = |name: &str| {
                file.symbols
                    .iter()
                    .find(|s| s.name == name)
                    .unwrap_or_else(|| panic!("{path}: missing {name}"))
                    .id
                    .clone()
            };
            let (from, to) = (id("caller"), id("target"));
            let mut found = false;
            crate::resolve_base_relations(&mut inv, |r| {
                found |= r.kind == "CALLS" && r.from_id == from && r.to_id == to;
            });
            assert!(found, "{path}: no call to {to} from {from}");
        }
    }

    #[test]
    fn dialect_recovery_keeps_symbols_and_reports_failure() {
        // Valid Luau is read through its projection onto Lua.
        let inv = fixture("lib.luau", "function keep() end\nlocal x: number = 42\n");
        assert!(inv.files[0].symbols.iter().any(|s| s.name == "keep"));
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        // Invalid source keeps its recovered symbols and its failure.
        let inv = fixture("lib.luau", "function keep() end\nlocal x: = 42\n");
        assert!(inv.files[0].symbols.iter().any(|s| s.name == "keep"));
        assert!(inv
            .failures
            .iter()
            .any(|f| f.file_path == "lib.luau" && f.code == "E_PARSE_ERROR"));
    }

    #[test]
    fn dialect_extensions_resolve_imports() {
        for (path, source, target) in [
            ("main.luau", "local api = require('./api')\n", "api.luau"),
            ("main.ets", "import { run } from './api';\n", "api.ets"),
            ("main.cu", "#include \"api.cuh\"\n", "api.cuh"),
            ("main.cuh", "#include \"api.h\"\n", "api.h"),
            ("main.ino", "#include \"api.h\"\n", "api.h"),
            ("main.metal", "#include \"api.h\"\n", "api.h"),
        ] {
            let mut inv = fixture(path, source);
            inv.files.extend(fixture(target, "\n").files);
            let mut targets = Vec::new();
            crate::resolve_base_relations(&mut inv, |r| {
                if r.kind == "IMPORTS" {
                    targets.push(r.to_id.to_string());
                }
            });
            assert_eq!(targets, [format!("fixture:file:{target}")], "{path}");
        }
    }

    #[test]
    fn verilog_check_skips_long_escaped_quotes_without_rescanning() {
        for quote in [b'\'', b'`'] {
            let mut input = vec![quote];
            input.extend([b'\\', quote].repeat(250_000));
            input.extend([quote, b'a']);
            assert!(!verilog_source(&input));
            input.extend_from_slice(b"\nmodule real_chip; endmodule");
            assert!(verilog_source(&input));
        }
    }

    #[test]
    fn verilog_ambiguous_module_preserves_v_declarations() {
        for source in [
            "module main;\nstruct User { name string }",
            "module main;\npub struct /* comment */ Box[T] { value T }",
            "module main;\nimport os\npub interface Reader { read() string }",
            "module main;\n@[flag]\npub enum Color { red green }",
            "module main; union Value { i int }",
            "module main;\ntype UserId = int",
            "module main;\npub const answer = 42",
            "module main;\nconst text = '; endmodule'",
            "module main;\nimport os\nfn main() { println(os.args) }",
        ] {
            let inv = fixture("example.v", source);
            assert_eq!(inv.files[0].language, "V", "{source}");
            assert!(inv.failures.is_empty(), "{source}: {:?}", inv.failures);
            assert_eq!(inv.files[0].symbols[0].kind, "document", "{source}");
        }

        for source in [
            "module chip;",
            "module chip;\nwire w; // struct User { name string }",
            r#"module chip; initial $display("struct User { name string }");"#,
            "module chip; struct packed {logic a;} bus;",
            "module chip; enum logic [1:0] {IDLE, RUN} state;",
            "module chip; const int WIDTH = 4;",
            "module chip; interface Link;",
            "module chip; struct Child({a, b});",
            "module chip; import types::*;",
            "module chip;\n`define BODY struct User { name string }\n",
        ] {
            let inv = fixture("chip.v", source);
            assert_eq!(inv.files[0].language, "Verilog", "{source}");
            assert!(
                inv.failures.iter().any(|f| f.code == "E_PARSE_ERROR"),
                "{source}"
            );
        }
    }

    #[test]
    fn listed_extensions_filenames_and_shebangs_map_to_their_language() {
        for (path, source, language) in [
            (
                "Jenkinsfile",
                "pipeline {\n  agent any\n  stages {\n    stage('Build') {\n      steps { sh 'make' }\n    }\n  }\n}\n",
                "Groovy",
            ),
            ("ci/deploy.jenkinsfile", "node {\n  stage('Deploy') { echo 'go' }\n}\n", "Groovy"),
            ("Code.gs", "function onOpen() {\n  SpreadsheetApp.getUi();\n}\n", "JavaScript"),
            ("shader.gs", "#version 330\nvoid main() {}\n", "GLSL"),
            (
                "rtl/counter.vhd",
                "library ieee;\nentity counter is\n  port (clk : in bit);\nend counter;\n",
                "VHDL",
            ),
            ("Main.lhs", "Prose.\n\n> module Main where\n> main = putStrLn \"hi\"\n", "Literate Haskell"),
            ("db/billing.pks", "CREATE OR REPLACE PACKAGE billing AS\n  PROCEDURE charge;\nEND billing;\n/\n", "PLSQL"),
            ("db/billing.pkb", "CREATE OR REPLACE PACKAGE BODY billing AS\nEND billing;\n/\n", "PLSQL"),
            ("recipes/demo_1.0.bb", "SUMMARY = \"demo\"\nLICENSE = \"MIT\"\n", "BitBake"),
            ("bb/tasks.bb", "(ns tasks)\n(defn run [] (println 1))\n", "Clojure"),
            ("report.qmd", "---\ntitle: Report\n---\n\n# Intro\n\nText.\n", "Markdown"),
            ("views/page.phtml", "<?php\nfunction render($x) { return $x; }\n?>\n<div><?= render(1) ?></div>\n", "PHP"),
            ("bin/analyze", "#!/usr/bin/env Rscript\nsquare <- function(x) x * x\n", "R"),
            ("bin/report", "#!/usr/local/bin/Rscript --vanilla\nprint(1)\n", "R"),
        ] {
            let inv = fixture(path, source);
            assert_eq!(inv.files.len(), 1, "{path}");
            assert_eq!(inv.files[0].language, language, "{path}");
            assert!(inv.failures.is_empty(), "{path}: {:?}", inv.failures);
        }
        // Controls: extensions main already read keep their language.
        for (path, source, language) in [
            ("a.js", "function f() {}\n", "JavaScript"),
            ("a.hs", "module A where\nf = 1\n", "Haskell"),
            ("a.php", "<?php function f() {}\n", "PHP"),
            ("a.sql", "SELECT 1;\n", "SQL"),
            ("a.vhdl", "entity e is\nend e;\n", "VHDL"),
            ("a.mdx", "# T\n", "Markdown"),
            ("build.groovy", "def f() { 1 }\n", "Groovy"),
            ("bin/tool", "#!/usr/bin/env python3\nprint(1)\n", "Python"),
        ] {
            assert_eq!(fixture(path, source).files[0].language, language, "{path}");
        }
        // Names that only contain a listed word are not matched.
        for path in [
            "Jenkinsfile.txt.bak",
            "notes.jenkins",
            "a.lhs.orig",
            "bin/r-like",
        ] {
            assert!(fixture(path, "R\n").files.is_empty(), "{path}");
        }
        // A Virtual Hard Disk image shares the .vhd extension.
        let mut image = b"conectix".to_vec();
        image.extend([0u8; 64]);
        let mut inv = Inventory {
            full: true,
            key: "fixture".into(),
            ..Default::default()
        };
        include(
            &mut inv,
            "disk.vhd",
            Contents {
                size: image.len(),
                data: image,
                digest: None,
            },
        );
        assert!(
            inv.files.is_empty(),
            "{:?}",
            inv.files.iter().map(|f| &f.language).collect::<Vec<_>>()
        );
    }

    #[test]
    fn shared_m_and_fs_extensions_follow_content() {
        for (path, source, language) in [
            (
                "foo.m",
                "function y = foo(x)\n  y = bar(x);\nend\nfunction y = bar(x)\n  y = x + 1;\nend\n",
                "MATLAB",
            ),
            (
                "shader.fs",
                "#version 330 core\nout vec4 FragColor;\nvoid main() {\n  FragColor = vec4(1.0);\n}\n",
                "GLSL",
            ),
            ("forth.fs", ": square ( n -- n ) dup * ;\n", "Forth"),
        ] {
            let inv = fixture(path, source);
            assert_eq!(inv.files[0].language, language, "{path}");
            assert!(inv.failures.is_empty(), "{path}: {:?}", inv.failures);
            // MATLAB is parsed; GLSL and Forth are inventoried.
            let kind = if language == "MATLAB" { "function" } else { "document" };
            assert_eq!(inv.files[0].symbols[0].kind, kind, "{path}");
        }
        // Controls keep the extension's parsed language.
        let inv = fixture(
            "ctrl.m",
            "#import <Foundation/Foundation.h>\n@implementation Foo\n- (int)bar { return 1; }\n@end\n",
        );
        assert_eq!(inv.files[0].language, "Objective-C");
        assert!(inv.files[0].symbols.iter().any(|s| s.name.ends_with("bar")));
        let inv = fixture("a.fs", "module M\nlet f x = x + 1\n");
        assert_eq!(inv.files[0].language, "F#");
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    }

    #[test]
    fn verilog_shares_extension_with_v() {
        for (path, source, expected) in [
            (
                "chip.v",
                "module chip(input a); wire b = 1'b0; endmodule",
                "Verilog",
            ),
            (
                "sized.v",
                "module chip; assign a = 1'b0; endmodule // 'x'",
                "Verilog",
            ),
            (
                "two.v",
                "module a; assign b = 1'b0; endmodule module c; assign d = 1'b1; endmodule",
                "Verilog",
            ),
            (
                "tick.v",
                "module main\nfn main() { println(`endmodule`) }",
                "V",
            ),
            (
                "conditional.v",
                "`ifdef FLAG module x; endmodule `endif",
                "Verilog",
            ),
            ("define.v", "`define RESET 8'h00\nmodule m; endmodule", "Verilog"),
            ("alias.v", "`define W `DATA_W\nmodule m; endmodule", "Verilog"),
            ("continued.v", "`define W \\\r\n  `DATA_W\r\nmodule m; endmodule", "Verilog"),
            ("top.v", "parameter W = 4'd3; module m; endmodule", "Verilog"),
            ("signed.v", "parameter W = 12'SHabc; module m; endmodule", "Verilog"),
            ("only-macro.v", "`define BODY module fake; endmodule\nmodule main\nfn main() {}", "V"),
            ("digit.v", "module main\nfn f() { println('1\\'b0 module fake; endmodule') }", "V"),
            ("macro.v", "`FEATURE module x; endmodule `NEXT", "Verilog"),
            (
                "based.v",
                "module a; assign b = 'hF; endmodule module c; assign d = 'sB10;",
                "Verilog",
            ),
            (
                "udp.v",
                "primitive a; table 'o17; endprimitive primitive b; table 'd3;",
                "Verilog",
            ),
            (
                "fill.v",
                "module a; assign b = '0; endmodule module c; assign d = '1;",
                "Verilog",
            ),
            (
                "single.v",
                "module main\nfn main() { println('hello endmodule') }",
                "V",
            ),
            (
                "word.v",
                "module main\nfn main() { println('hfeed endmodule') }",
                "V",
            ),
            (
                "escaped.v",
                r#"module main
fn main() { println(`hello \` endmodule`) }"#,
                "V",
            ),
            ("ident.v", "module main\nfn endmodule() {}", "V"),
            ("func.v", "module main;\nfn endmodule() {}", "V"),
            ("simple-fn.v", "module main;\nfn main() { println('; endmodule') }", "V"),
            ("public-fn.v", "module main;\npub fn run[T](x T) T { return x }", "V"),
            ("method.v", "module main;\nfn (r Reader) read() string { return 'ok' }", "V"),
            ("fn-child.v", "module Board; fn child(); endmodule module fn; endmodule", "Verilog"),
            ("fn-ports.v", "module Board; fn /* gap */ #(.N(1)) child(.x({a,b})), peer(); endmodule", "Verilog"),
            ("fn-concat.v", "module Board; fn child({a, b}); endmodule", "Verilog"),
            ("enum.v", "module chip; enum State {Idle, Run} current; endmodule", "Verilog"),
            ("fn-broken.v", "module Board; fn child();", "Verilog"),
            ("identifier.v", "module main\nconst endtask = 1", "V"),
            ("reserved.v", "module chip; wire fn; endmodule", "Verilog"),
            ("broken.v", "module chip(input logic clk);", "Verilog"),
            ("variable.v", "module main\nconst endmodule = 1", "V"),
            ("literal.v", "module main\nfn f(){ println(`module fake; endmodule`) }", "V"),
            ("string.v", "module main\nfn f(){ println('primitive fake; endprimitive') }", "V"),
            ("comment.v", "module main\n/* module fake; endmodule */", "V"),
            ("mismatch.v", "module broken; endprimitive", "V"),
            ("params.v", "module /* target */ chip #(parameter N=1) (); initial begin out = N; end endmodule", "Verilog"),
            ("table.v", "primitive gate(x); table 0:1; endtable endprimitive", "Verilog"),
            ("defs.vh", "parameter WIDTH = 4;", "Verilog"),
            (
                "app.v",
                "module main\n// endmodule\nfn main() { println('endmodule') }",
                "V",
            ),
        ] {
            assert_eq!(fixture(path, source).files[0].language, expected, "{path}");
        }
    }

    #[test]
    fn git_disables_repository_helpers() {
        for key in [
            "log.showSignature",
            "core.fsmonitor",
            "submodule.recurse",
            "log.mailmap",
        ] {
            let value = read_git(Path::new("."), &["config", "--get", key]).unwrap();
            assert_eq!(value.trim(), "false", "{key}");
        }
    }

    #[test]
    fn credential_exclusions() {
        for path in [
            ".npmrc",
            ".env.prod",
            "certs/key.PEM",
            "examples/SecretS/keys/demo.YAML",
            ".aws/credentials",
            "secrets.json",
            "a/.docker/config.json",
        ] {
            assert!(credential(path), "{path}");
        }
        for path in [
            "credentials/provider.go",
            "secrets/db.rs",
            "other.json",
            "secrets.list.yml",
            "x.docker/config.json",
        ] {
            assert!(!credential(path), "{path}");
        }
    }

    #[test]
    fn oversized_shared_extensions_require_script_prefixes() {
        let mut inv = Inventory::default();
        for (path, prefix) in [
            ("kernel.cl", "__kernel void add() {}"),
            ("other.resource", "<resources/>"),
            ("code.cl", "; comment\n(defun f () nil)"),
            ("suite.resource", "*** Keywords ***\n"),
            ("license.cl", ";;; license continues beyond the prefix"),
            ("license.resource", "# license continues beyond the prefix"),
        ] {
            include(
                &mut inv,
                path,
                Contents {
                    data: prefix.as_bytes().to_vec(),
                    size: LIMIT + 1,
                    digest: Some("abc".into()),
                },
            );
        }
        assert_eq!(inv.files.len(), 4);
        assert_eq!(inv.files[2].path, "license.cl");
        assert_eq!(inv.files[3].path, "license.resource");
        assert_eq!(inv.files[0].path, "code.cl");
        assert_eq!(inv.files[1].path, "suite.resource");
        for f in inv.files {
            assert_eq!(f.failures[0].code, "E_FILE_TOO_LARGE");
        }
    }
}

#[cfg(test)]
#[test]
fn apex_class_extension_is_shared() {
    let mut inv = Inventory::default();
    for (path, source) in [
        ("article.cls", r"\ProvidesClass{article}"),
        ("module.cls", "VERSION 1.0 CLASS"),
        (
            "Class.CLS",
            "// docs
public with sharing class AccountHandler {}",
        ),
        ("Broken.cls", "class Broken {"),
        ("Example.trigger", "trigger T on Account (before insert) {}"),
    ] {
        include(
            &mut inv,
            path,
            Contents {
                data: source.as_bytes().to_vec(),
                size: source.len(),
                digest: None,
            },
        );
    }
    assert_eq!(
        inv.files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["Class.CLS", "Broken.cls", "Example.trigger"]
    );
    crate::populate(&mut inv);
    assert_eq!(inv.failures.len(), 1);
    assert_eq!(inv.failures[0].file_path, "Broken.cls");
}
