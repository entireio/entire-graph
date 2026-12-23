//! Committed provider inventory. Always use object IDs from a single pinned
//! listing, including when a path contains a newline or collides on disk.
pub(crate) mod history;
mod languages;
mod platform;
mod vendor;

use crate::model::{Diagnostic, File, Inventory};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const LIMIT: usize = 4 * 1024 * 1024;
// Keep the inventory bounds aligned with internal/sem/ignore.go.
const MAX_NESTED_IGNORE_FILES: usize = 512;
const MAX_IGNORE_FILE_BYTES: usize = 1 << 20;

fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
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
struct Contents {
    data: Vec<u8>,
    size: usize,
    digest: Option<String>,
}

// Over-limit objects still contribute their file size and digest. Only their
// first KiB is retained for shebang detection, never the entire blob.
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
        Some(format!("{:x}", h.finalize()))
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

// A Flux resource can share a filename with a Kustomize overlay. Only the
// combination of its top-level API group and kind switches the grammar.
pub(crate) fn classify_content<'a>(language: &'a str, data: &[u8]) -> &'a str {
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
// one-based declaration line. In a directive block the path is on its own line.
pub(crate) fn go_module(content: &[u8]) -> Option<(usize, &str)> {
    let mut block = false;
    for (i, line) in std::str::from_utf8(content).ok()?.lines().enumerate() {
        let mut fields = line.split("//").next()?.split_whitespace();
        let Some(first) = fields.next() else {
            continue;
        };
        let token = if block {
            first
        } else if first == "module" {
            let next = fields.next()?;
            if next == "(" {
                block = true;
                continue;
            }
            next
        } else {
            continue;
        };
        let name = token.trim_matches(['"', '`']);
        return (!matches!(name, "" | "(" | ")")).then_some((i + 1, name));
    }
    None
}

fn include(inv: &mut Inventory, path: &str, blob: Contents) {
    let Contents {
        mut data,
        size,
        digest,
    } = blob;
    let Some(language) = languages::for_path(path).or_else(|| shebang(&data)) else {
        if let Some((_, ext)) = path.rsplit_once('.') {
            if matches!(ext.to_ascii_lowercase().as_str(), "f90" | "for" | "fsharp") {
                inv.failures.push(failure(
                    path,
                    "E_UNSUPPORTED_LANGUAGE",
                    format!("unsupported source extension .{ext}"),
                ));
            }
        }
        if size <= LIMIT
            && matches!(
                path.rsplit('/').next(),
                Some("go.work" | "Cargo.toml" | "go.sum" | "setup.cfg")
            )
        {
            inv.manifests.insert(path.to_owned(), data);
        }
        return;
    };
    let language = classify_content(language, &data);
    if language == "Go Module" && size <= LIMIT {
        // Full Go import resolution reads the manifests independently of symbols.
        inv.manifests.insert(path.to_owned(), data.clone());
    }
    if size <= LIMIT && language == "Go" && !platform::include(path, &data) {
        return;
    }
    let mut failures = Vec::new();
    if size > LIMIT {
        data.clear();
        failures.push(failure(path,"E_FILE_TOO_LARGE",format!("file is {size} bytes, above max parser input {LIMIT} bytes; content was never held in memory")));
    } else if minified(&data) {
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
        blob: digest.unwrap_or_else(|| format!("{:x}", Sha256::digest(&data))),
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
    let selected: Vec<_> = paths
        .iter()
        .filter(|b| rules.keep(b.path) && graph_ignore.keep(b.path))
        .collect();
    batch(&root, &selected, |path, blob| {
        include(&mut inv, path, blob);
        Ok(())
    })?;
    Ok(inv)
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
        let file = &inv.files[0];
        let symbols = crate::symbols::records("test", file, crate::parse(file).entities);
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].kind, "module");
        assert_eq!(symbols[0].name, "example.org/~user/a.b");
        assert_eq!(symbols[0].start_line, 2);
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
        assert_eq!(
            go_module(b"module\texample.org/test // comment"),
            Some((1, "example.org/test"))
        );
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
}
