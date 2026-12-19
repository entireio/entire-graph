//! Committed files under build/, dist/ etc. remain visible. Explicit
//! .gitignore *negations* can opt dependencies back in under vendor trees.
use regex::Regex;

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
            let mut chars = pat.trim_start_matches('/').chars().peekable();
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
                    '\\' => {
                        if let Some(c) = chars.next() {
                            pattern.push_str(&regex::escape(&c.to_string()))
                        }
                    }
                    '[' => {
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

#[cfg(test)]
mod tests {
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
