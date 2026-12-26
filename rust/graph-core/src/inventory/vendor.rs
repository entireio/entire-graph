//! Committed files under build/, dist/ etc. remain visible. Explicit
//! .gitignore and nested .graphignore *negations* can opt dependencies back in under vendor trees.
use regex::Regex;

// Both file formats support single-component and recursive wildcards.
fn append_glob(pattern: &mut String, pat: &str) {
    let mut chars = pat.chars();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.as_str().starts_with('*') => {
                chars.next();
                if chars.as_str().starts_with('/') {
                    chars.next();
                    pattern.push_str("(?:.*/)?");
                } else {
                    pattern.push_str(".*")
                }
            }
            '*' => pattern.push_str("[^/]*"),
            '?' => pattern.push_str("[^/]"),
            '\\' => pattern.push_str(&regex::escape(&chars.next().unwrap_or('\\').to_string())),
            '[' => {
                let start = chars.as_str();
                let mut group = String::from("[");
                if start.starts_with(['!', '^']) {
                    chars.next();
                    group.push_str("^/");
                }
                let mut first = true;
                let mut valid = false;
                while let Some(ch) = chars.clone().next() {
                    if ch == '/' {
                        break;
                    }
                    if ch == ']' && !first {
                        chars.next();
                        group.push(']');
                        valid = true;
                        break;
                    }
                    first = false;
                    let lo = class_char(&mut chars);
                    let mut hi = lo;
                    if chars.as_str().starts_with('-')
                        && !matches!(chars.clone().nth(1), None | Some(']'))
                    {
                        chars.next();
                        hi = class_char(&mut chars);
                    }
                    if hi < lo || lo == '/' || hi == '/' {
                        break;
                    }
                    group.extend(lo.escape_unicode());
                    if hi != lo {
                        if lo < '/' && hi > '/' {
                            group.push_str(r"-\x2e\x30");
                        }
                        group.push('-');
                        group.extend(hi.escape_unicode());
                    }
                }
                if valid {
                    pattern.push_str(&group);
                } else {
                    // Quote a malformed group once without re-scanning its contents.
                    pattern.push_str(r"\[");
                    let consumed = start.len() - chars.as_str().len();
                    pattern.push_str(&regex::escape(&start[..consumed]));
                }
            }
            _ => pattern.push_str(&regex::escape(&c.to_string())),
        }
    }
}

fn trim_rule(line: &str) -> &str {
    let line = line.trim_start();
    let trimmed = line.trim_end();
    if line[trimmed.len()..].starts_with(' ')
        && trimmed.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
    {
        &line[..trimmed.len() + 1]
    } else {
        trimmed
    }
}

fn class_char(chars: &mut impl Iterator<Item = char>) -> char {
    match chars.next() {
        Some('\\') => chars.next().unwrap_or('\\'),
        Some(c) => c,
        None => unreachable!(),
    }
}

#[derive(Default)]
pub(super) struct Rules(Vec<(String, Regex)>);
impl Rules {
    pub(super) fn add(&mut self, path: &str, content: &str) {
        let dir = path.rfind('/').map_or("", |i| &path[..=i]);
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
            append_glob(&mut pattern, pat.trim_start_matches('/'));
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

/// The root .graphignore is a checkout override. Nested scopes are pinned
/// to the same committed tree as the files they govern. This is separate from the vendor opt-in rules in
/// committed .gitignore files, which do not hide already tracked paths.
#[derive(Default)]
pub(super) struct GraphIgnore {
    scopes: std::collections::HashMap<String, Vec<GraphRule>>,
    count: usize,
}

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
        const MAX_BYTES: u64 = super::MAX_IGNORE_FILE_BYTES as u64;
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
        let mut rules = Self::default();
        rules.add("", source)?;
        Ok(rules)
    }

    pub(super) fn add(&mut self, dir: &str, source: &str) -> std::io::Result<()> {
        use std::io;
        let rules = self.scopes.entry(dir.to_string()).or_default();
        for line in source.strip_prefix('\u{feff}').unwrap_or(source).lines() {
            if line.len() > 64 * 1024 {
                return Err(io::Error::other(".graphignore rule exceeds 64 KiB"));
            }
            let line = trim_rule(line);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line = if line.starts_with(r"\#") {
                &line[1..]
            } else {
                line
            };
            let exclude = !line.starts_with('!');
            let line = trim_rule(line.strip_prefix('!').unwrap_or(line));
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
            if self.count >= 16 * 1024 {
                return Err(io::Error::other("too many .graphignore rules"));
            }
            let basename = !anchored && parts.len() == 1;
            let source = parts.join("/");
            let mut expression = "^".to_owned();
            append_glob(&mut expression, &source);
            expression.push('$');
            let pattern = Regex::new(&expression).map_err(io::Error::other)?;
            self.count += 1;
            rules.push(GraphRule {
                pattern,
                directory,
                basename,
                exclude,
            });
        }
        Ok(())
    }

    pub(super) fn keep(&self, path: &str) -> bool {
        // Git never looks inside an excluded directory, so no rule re-includes
        // a path below one: decide each ancestor directory on the rules naming
        // it first, as scopedRule in ignore.go does.
        for (i, _) in path.match_indices('/') {
            if self.decide_self(&path[..i]) == Some(false) {
                return false;
            }
        }
        let mut parent = path;
        while let Some((dir, _)) = parent.rsplit_once('/') {
            if let Some(keep) = self.decide(dir, &path[dir.len() + 1..]) {
                return keep;
            }
            parent = dir;
        }
        self.decide("", path).unwrap_or(true)
    }

    /// The verdict on directory `dir` from the deepest policy whose rules name
    /// it, ignoring rules that only name one of its ancestors.
    fn decide_self(&self, dir: &str) -> Option<bool> {
        let mut parent = dir;
        loop {
            let (scope, rel) = match parent.rsplit_once('/') {
                Some((scope, _)) => (scope, &dir[scope.len() + 1..]),
                None => ("", dir),
            };
            let verdict = self.scopes.get(scope).and_then(|rules| {
                rules.iter().rev().find_map(|rule| {
                    let name = if rule.basename {
                        rel.rsplit('/').next().unwrap_or(rel)
                    } else {
                        rel
                    };
                    rule.pattern.is_match(name).then_some(!rule.exclude)
                })
            });
            if verdict.is_some() || scope.is_empty() {
                return verdict;
            }
            parent = scope;
        }
    }

    fn decide(&self, dir: &str, path: &str) -> Option<bool> {
        // A direct match beats one on a directory ancestor, then the last
        // matching rule wins. A trailing slash matches directories only.
        let mut ancestor = None;
        for rule in self.scopes.get(dir)?.iter().rev() {
            let matches = |p: &str| {
                rule.pattern.is_match(if rule.basename {
                    p.rsplit('/').next().unwrap_or(p)
                } else {
                    p
                })
            };
            if !rule.directory && matches(path) {
                return Some(!rule.exclude);
            }
            if ancestor.is_none() && path.match_indices('/').any(|(i, _)| matches(&path[..i])) {
                ancestor = Some(!rule.exclude);
            }
        }
        ancestor
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn graph_rules_use_one_bom_and_follow_git_negation() {
        let rules=super::GraphIgnore::parse("\u{feff}zzcustom/\n!generated/kept.js\ngenerated/\n**/trace?.go\n/app.generated.js\n\\#tag.js\n# comment\nopen/*\n!open/kept.js\n").unwrap();
        for path in [
            "zzcustom/lib.js",
            "src/generated/kept.js",
            // Git cannot re-include a file below an excluded directory.
            "generated/kept.js",
            "generated/drop.js",
            "open/drop.js",
            "src/trace1.go",
            "trace2.go",
            "app.generated.js",
            "#tag.js",
        ] {
            assert!(!rules.keep(path), "{path}");
        }
        for path in [
            "zzcustom",
            "open/kept.js",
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
    fn scoped_graph_patterns() {
        let mut rules = super::GraphIgnore::parse(
            "*.gen.go\ngen[0-3].go\nfile[!x].go\n\\!literal.go\nfoo\\[bar\\].go\nx\\*.go\nspace\\ \nend[ab]\n[broken\n",
        ).unwrap();
        rules.add("pkg", "/drop.go\n!keep.gen.go\n").unwrap();
        rules.add("pkg/lib", "keep.gen.go\n").unwrap();
        for path in [
            "pkg/drop.go",
            "keep.gen.go",
            "pkg/lib/keep.gen.go",
            "gen1.go",
            "filea.go",
            "!literal.go",
            "foo[bar].go",
            "x*.go",
            "space ",
            "enda",
            "[broken",
        ] {
            assert!(!rules.keep(path), "{path}");
        }
        for path in [
            "drop.go",
            "pkg/lib/drop.go",
            "pkg/keep.gen.go",
            "gen4.go",
            "filex.go",
            "x2.go",
            "endc",
        ] {
            assert!(rules.keep(path), "{path}");
        }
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
