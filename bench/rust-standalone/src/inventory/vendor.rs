//! Committed files under build/, dist/ etc. remain visible. Explicit
//! .gitignore *negations* can opt dependencies back in under vendor trees.
use regex::Regex;

// Both file formats support single-component and recursive wildcards.
// Graph rules treat character classes and backslashes as literal text.
fn append_glob(pattern: &mut String, pat: &str, git_syntax: bool) {
    let mut chars = pat.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    chars.next();
                    pattern.push_str("(?:.*/)?");
                } else {
                    pattern.push_str(".*")
                }
            }
            '*' => pattern.push_str("[^/]*"),
            '?' => pattern.push_str("[^/]"),
            '\\' if git_syntax => {
                if let Some(c) = chars.next() {
                    pattern.push_str(&regex::escape(&c.to_string()))
                }
            }
            '[' if git_syntax => {
                let mut group = "[".to_owned();
                if chars.peek() == Some(&'!') {
                    chars.next();
                    group.push('^');
                }
                for c in chars.by_ref() {
                    group.push(c);
                    if c == ']' {
                        break;
                    }
                }
                pattern.push_str(&group)
            }
            _ => pattern.push_str(&regex::escape(&c.to_string())),
        }
    }
}

#[derive(Default)]
pub(super) struct Rules(Vec<(String, Regex)>);
impl Rules {
    pub(super) fn add(&mut self, path: &str, content: &str) {
        let dir = path.strip_suffix(".gitignore").unwrap_or("");
        for line in content.lines() {
            let Some(pat) = line.trim().strip_prefix('!') else {
                continue;
            };
            let pat = pat.trim();
            let directory = pat.ends_with('/');
            let pat = pat.trim_end_matches('/');
            let basename = !pat.contains('/');
            if pat.is_empty() || (basename && dir.is_empty()) {
                continue;
            }
            let mut pattern = String::from(if basename { r"(?:^|/)" } else { "^" });
            append_glob(&mut pattern, pat.trim_start_matches('/'), true);
            pattern.push_str(if directory { "/" } else { "(?:/|$)" });
            if let Ok(re) = Regex::new(&pattern) {
                self.0.push((dir.into(), re))
            }
        }
    }

    pub(super) fn keep(&self, path: &str) -> bool {
        let mut parts = path.split('/');
        let base = parts.next_back().unwrap_or("");
        if path.ends_with(".map")
            || matches!(
                base,
                "package-lock.json"
                    | "npm-shrinkwrap.json"
                    | "yarn.lock"
                    | "pnpm-lock.yaml"
                    | "bun.lock"
                    | "bun.lockb"
                    | "poetry.lock"
                    | "Pipfile.lock"
                    | "composer.lock"
                    | "Gemfile.lock"
                    | "Cargo.lock"
            )
        {
            return false;
        }
        let mut vendored = false;
        for (i, p) in parts.enumerate() {
            if p == ".git" {
                return false;
            }
            if matches!(
                p,
                "node_modules"
                    | "vendor"
                    | ".next"
                    | "third_party"
                    | "third-party"
                    | "thirdparty"
                    | "3rdparty"
                    | "Pods"
                    | "Carthage"
            ) || (i > 0
                && matches!(
                    p,
                    "libc"
                        | "libcxx"
                        | "libcxxabi"
                        | "libunwind"
                        | "libtsan"
                        | "libubsan"
                        | "libasan"
                        | "compiler-rt"
                        | "musl"
                        | "glibc"
                        | "mingw"
                        | "mingw-w64"
                        | "wasi-libc"
                ))
            {
                vendored = true;
            }
        }
        !vendored
            || self
                .0
                .iter()
                .any(|(dir, re)| path.strip_prefix(dir).is_some_and(|p| re.is_match(p)))
    }
}

/// Committed snapshots apply the repository's current root .graphignore to
/// the tracked path list. This is separate from the vendor opt-in rules in
/// committed .gitignore files, which do not hide already tracked paths.
#[derive(Default)]
pub(super) struct GraphIgnore(Vec<GraphRule>);

struct GraphRule {
    pattern: Regex,
    directory: bool,
    basename: bool,
    exclude: bool,
}

impl GraphIgnore {
    pub(super) fn load(root: &std::path::Path) -> std::io::Result<Self> {
        use std::{
            fs,
            io::{self, Read},
        };
        const MAX_BYTES: u64 = 1 << 20;
        let path = root.join(".graphignore");
        let before = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        if !before.is_file() || before.len() > MAX_BYTES {
            return Err(io::Error::other(
                "expected a regular .graphignore of at most 1 MiB",
            ));
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        // O_NOFOLLOW | O_NONBLOCK. Do not follow a link or block on a FIFO
        // raced into place after symlink_metadata. Check the opened inode
        // before any bytes are read, as in readRepoIgnoreFile in ignore.go.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            #[cfg(any(target_os = "linux", target_os = "android"))]
            options.custom_flags(0o400000 | 0o4000);
            #[cfg(any(
                target_vendor = "apple",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd",
                target_os = "dragonfly"
            ))]
            options.custom_flags(0x100 | 0x4);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let file = options.open(path)?;
        let after = file.metadata()?;
        if !after.is_file() {
            return Err(io::Error::other(".graphignore is not a regular file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
                return Err(io::Error::other(".graphignore changed during open"));
            }
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other(".graphignore exceeds 1 MiB"));
        }
        Self::parse(&String::from_utf8_lossy(&bytes))
    }

    fn parse(source: &str) -> std::io::Result<Self> {
        use std::io;
        let mut rules = Vec::new();
        for line in source.strip_prefix('\u{feff}').unwrap_or(source).lines() {
            if line.len() > 64 * 1024 {
                return Err(io::Error::other(".graphignore rule exceeds 64 KiB"));
            }
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line = if line.starts_with(r"\#") {
                &line[1..]
            } else {
                line
            };
            let exclude = !line.starts_with('!');
            let line = line.strip_prefix('!').unwrap_or(line).trim();
            let line = line.strip_prefix("./").unwrap_or(line);
            let anchored = line.starts_with('/');
            let directory = line.ends_with('/');
            let mut parts = Vec::new();
            for component in line.split('/') {
                match component {
                    "" | "." => {}
                    ".." if parts.last().is_some_and(|p| *p != "..") => {
                        parts.pop();
                    }
                    p => parts.push(p),
                }
            }
            if parts.is_empty() {
                continue;
            }
            if rules.len() >= 16 * 1024 {
                return Err(io::Error::other("too many .graphignore rules"));
            }
            let basename = !anchored && parts.len() == 1;
            let source = parts.join("/");
            let mut expression = "^".to_owned();
            append_glob(&mut expression, &source, false);
            expression.push('$');
            let pattern = Regex::new(&expression).map_err(io::Error::other)?;
            rules.push(GraphRule {
                pattern,
                directory,
                basename,
                exclude,
            });
        }
        Ok(Self(rules))
    }

    pub(super) fn keep(&self, path: &str) -> bool {
        // A direct match beats one on a directory ancestor, then the last
        // matching rule wins. A trailing slash matches directories only.
        let mut ancestor = None;
        for rule in self.0.iter().rev() {
            let matches = |p: &str| {
                rule.pattern.is_match(if rule.basename {
                    p.rsplit('/').next().unwrap_or(p)
                } else {
                    p
                })
            };
            if !rule.directory && matches(path) {
                return !rule.exclude;
            }
            if ancestor.is_none() && path.match_indices('/').any(|(i, _)| matches(&path[..i])) {
                ancestor = Some(!rule.exclude);
            }
        }
        ancestor.unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn graph_rules_use_one_bom_and_prefer_file_matches() {
        let rules=super::GraphIgnore::parse("\u{feff}zzcustom/\n!generated/kept.js\ngenerated/\n**/trace?.go\n/app.generated.js\n\\#tag.js\n# comment\n").unwrap();
        for path in [
            "zzcustom/lib.js",
            "src/generated/kept.js",
            "generated/drop.js",
            "src/trace1.go",
            "trace2.go",
            "app.generated.js",
            "#tag.js",
        ] {
            assert!(!rules.keep(path), "{path}");
        }
        for path in [
            "zzcustom",
            "generated/kept.js",
            "src/trace13.go",
            "src/app.generated.js",
            "control.js",
        ] {
            assert!(rules.keep(path), "{path}");
        }
        let rules = super::GraphIgnore::parse("\u{feff}\u{feff}zzcustom/\nzzcontrol/\n").unwrap();
        assert!(rules.keep("zzcustom/lib.js"));
        assert!(!rules.keep("zzcontrol/lib.js"));
    }

    #[test]
    fn graph_rules_are_bounded() {
        assert!(super::GraphIgnore::parse(&"z".repeat(64 * 1024 + 1)).is_err());
    }

    #[test]
    fn committed() {
        let mut rules = super::Rules::default();
        rules.add(".gitignore", "!*.go\n!/vendor/src/*.go\n");
        rules.add("x/.gitignore", "!kept/\n");
        for p in [
            "vendor/src/a.go",
            "x/vendor/kept/b",
            "build/thing.go",
            "libc/a.h",
        ] {
            assert!(rules.keep(p), "{p}")
        }
        for p in [
            "vendor/src/d/a.go",
            "x/vendor/other/z.go",
            "a/libc/a.h",
            "vendor/src/yarn.lock",
        ] {
            assert!(!rules.keep(p), "{p}")
        }
    }
}
