//! Committed provider inventory. Always use object IDs from a single pinned
//! listing, including when a path contains a newline or collides on disk.
#[cfg(windows)]
#[path = "../../shared/console.rs"]
pub(crate) mod console;
#[path = "../../inventory/history.rs"]
pub(crate) mod history;
#[path = "../../inventory/languages.rs"]
mod languages;
#[path = "../../inventory/m_verdict.rs"]
pub(crate) mod m_verdict;
#[path = "../../inventory/platform.rs"]
mod platform;
#[path = "../../inventory/shared.rs"]
mod shared;
#[path = "../../inventory/vendor.rs"]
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
    console::hide_if_detached(&mut cmd);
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
    let output = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing git cat-file output"))?;
    let input = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing git cat-file input"))?;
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
        .map(|(i, line)| (i + 1, line.split("//").next().unwrap_or_default().trim()))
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

/// The data family also reads Oracle's script suffixes as SQL. The host routes
/// the same ones through `nextOracleExtensions` in `internal/sem/next.go`.
fn language_for_path(path: &str) -> Option<&'static str> {
    let language = languages::for_path(path);
    if matches!(language, None | Some("PLSQL"))
        && crate::next::selected("SQL")
        && oracle_script(path)
    {
        return Some("SQL");
    }
    language
}

fn oracle_script(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        matches!(
            extension.to_ascii_lowercase().as_str(),
            "fnc"
                | "pck"
                | "pkb"
                | "pkg"
                | "pks"
                | "plb"
                | "pls"
                | "plsql"
                | "prc"
                | "tpb"
                | "tps"
                | "trg"
        )
    })
}

// Words that start a statement or a SQL*Plus command. Keep them aligned with
// oracleScriptWords in internal/sem/next.go.
const ORACLE_WORDS: &str = "\
    accept alter analyze associate audit begin break btitle call clear col column comment \
    commit compute conn connect create declare def define delete desc describe drop exec \
    execute exit explain flashback function grant insert lock merge noaudit package pro \
    procedure prompt purge rem remark rename revoke rollback savepoint select set sho \
    show shutdown spo spool start startup trigger truncate ttitle type undef undefine \
    update variable whenever with";

/// Whether the first bytes of a file can start an Oracle script. See
/// `oracleScript` in `internal/sem/next.go`, which must give the same answer.
fn oracle_content(data: &[u8]) -> bool {
    let prefix = &data[..data.len().min(1024)];
    let decoded = crate::encoding::decode_prefix(prefix);
    let mut text = decoded.as_deref().unwrap_or(prefix);
    if text.contains(&0) {
        return false;
    }
    text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text);
    let after = |text: &[u8], close: &[u8]| {
        text.windows(close.len())
            .position(|w| w == close)
            .map(|i| i + close.len())
    };
    loop {
        text = text.trim_ascii_start();
        let (from, close): (_, &[u8]) = if text.is_empty() {
            return true;
        } else if text.starts_with(b"--") {
            (0, b"\n")
        } else if text.starts_with(b"/*") {
            (2, b"*/")
        } else {
            break;
        };
        text = &text[from..];
        let Some(end) = after(text, close) else {
            return true;
        };
        text = &text[end..];
    }
    let marks: [&[u8]; 7] = [b"@", b"&", b"<<", b"{{", b"{%", b"/\n", b"/\r"];
    if marks.iter().any(|m| text.starts_with(m)) {
        return true;
    }
    let end = text.iter().take_while(|c| c.is_ascii_alphabetic()).count();
    ORACLE_WORDS
        .split(' ')
        .any(|w| text[..end].eq_ignore_ascii_case(w.as_bytes()))
        && text
            .get(end)
            .is_none_or(|c| b" \t\r\n\x0C;\"(/-<".contains(c))
}

/// `oracle_content` for a file with this suffix. Two of them are more often
/// those of installers and of wrapped code, and need more to be SQL. See
/// `oracleSource` in `internal/sem/next.go`, which must give the same answer.
fn oracle_source(path: &str, data: &[u8]) -> bool {
    let shared = path
        .rsplit_once('.')
        .is_some_and(|(_, e)| ["pkg", "plb"].iter().any(|s| e.eq_ignore_ascii_case(s)));
    if !oracle_content(data) {
        return false;
    }
    if !shared {
        return true;
    }
    let prefix = &data[..data.len().min(1024)];
    let decoded = crate::encoding::decode_prefix(prefix);
    let text = decoded.as_deref().unwrap_or(prefix).to_ascii_lowercase();
    let wrapped = |line: &[u8]| {
        let line = line.trim_ascii_end();
        line.ends_with(b" wrapped") || line == b"wrapped"
    };
    if text.split(|c| *c == b'\n').any(wrapped) {
        return false;
    }
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&text);
    let text = text.trim_ascii_start();
    text.is_empty()
        || text.starts_with(b"--")
        || text.starts_with(b"/*")
        || text.windows(7).any(|w| w == b"create ")
}

fn source_requests<'a>(paths: impl Iterator<Item = &'a Blob<'a>>) -> Vec<&'a Blob<'a>> {
    paths
        // Only empty files can be ruled out as scripts from the listing.
        // Read every input that can still produce a record or diagnostic.
        .filter(|b| {
            !b.is_empty()
                || language_for_path(b.path).is_some()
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
    // Oracle's suffixes are also those of playlists, archives and programs.
    // Without SQL in it, such a file is read as on any other route.
    let named = match language_for_path(path) {
        Some("SQL") if oracle_script(path) && !oracle_source(path, &data) => {
            languages::for_path(path)
        }
        named => named,
    };
    // A UTF-16 or UTF-32 script routes by its decoded first line.
    let Some(language) = named.or_else(|| shebang(&data)).or_else(|| {
        crate::encoding::decode_prefix(&data[..data.len().min(4096)])
            .and_then(|text| shebang(&text))
    }) else {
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
    } else if failures.is_empty()
        && minified(&data)
        && !(language == "Blade"
            && crate::next::selected("Blade")
            && crate::fallback::templates::blade_style_only(&data))
    {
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
    let base = path.rsplit('/').next().unwrap_or_default();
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
                    || matches!(part.split_once('.'), Some(("secrets" | "credentials", _)))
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

// The data family also runs these tests with its route selected.
#[test]
fn oracle_suffixes_are_sql_only_for_the_data_family() {
    for (path, otherwise) in [
        ("db/a.pks", Some("PLSQL")),
        ("db/a.PKB", Some("PLSQL")),
        ("db/a.pls", None),
        ("db/a.plsql", None),
        ("db/a.prc", None),
        ("db/a.fnc", None),
        ("db/a.trg", None),
        ("db/a.tps", None),
        ("db/a.tpb", None),
        ("db/a.pck", None),
    ] {
        let expected = if crate::next::selected("SQL") {
            Some("SQL")
        } else {
            otherwise
        };
        assert_eq!(language_for_path(path), expected, "{path}");
    }
    for path in ["a.syn", "pks", "trg/a"] {
        assert_eq!(language_for_path(path), None, "{path}");
    }
    assert_eq!(language_for_path("Dockerfile.pks"), Some("Dockerfile"));
}

// The cases are those of TestOracleContent in internal/sem.
#[test]
fn oracle_content_matches_the_host() {
    let cases = include_str!("../../../../../internal/sem/testdata/oracle_content.txt");
    for case in cases.lines().filter(|l| !l.is_empty()) {
        let (expected, text) = case.split_once(' ').expect("verdict and text");
        let text = text
            .replace("\\n", "\n")
            .replace("\\0", "\0")
            .replace("\\r", "\r");
        let text = text.as_bytes();
        assert_eq!(oracle_source("a.PLS", text), expected != "no", "{case}");
        assert_eq!(oracle_source("a.plb", text), expected == "sql", "{case}");
        assert_eq!(oracle_source("a.pkg", text), expected == "sql", "{case}");
    }
    assert!(!oracle_content(b"\xFF\xFE[\0p\0l\0a\0y\0"));
    assert!(oracle_content(b"\xFF\xFEr\0e\0m\0 \0"));
    assert!(oracle_content(&[b"--".as_slice(), &[b'x'; 2000]].concat()));
}

// Inspect the actual command, without invoking Git or contacting a remote.
#[test]
fn standalone_git_disables_transport_and_lazy_fetch() {
    use std::ffi::OsStr;

    let cmd = git(Path::new("."));
    let env: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
    for (key, value) in [
        ("GIT_ALLOW_PROTOCOL", ""),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        (
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        ),
    ] {
        assert_eq!(
            env.get(OsStr::new(key)),
            Some(&Some(OsStr::new(value))),
            "{key}"
        );
    }
    let args: Vec<_> = cmd.get_args().collect();
    for option in ["submodule.recurse=false", "core.fsmonitor=false"] {
        assert!(
            args.windows(2).any(|pair| pair == ["-c", option]),
            "{option}"
        );
    }
}
