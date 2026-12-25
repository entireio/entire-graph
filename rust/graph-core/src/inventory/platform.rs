//! Match the provider's default Go build (gc, cgo, no custom tags, Go 1.27).
fn host_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}
fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        "x86" => "386",
        other => other,
    }
}
fn known_os(name: &str) -> bool {
    matches!(
        name,
        "aix"
            | "android"
            | "darwin"
            | "dragonfly"
            | "freebsd"
            | "illumos"
            | "ios"
            | "js"
            | "linux"
            | "netbsd"
            | "openbsd"
            | "plan9"
            | "solaris"
            | "wasip1"
            | "windows"
    )
}
fn known_arch(name: &str) -> bool {
    matches!(
        name,
        "386"
            | "amd64"
            | "arm"
            | "arm64"
            | "loong64"
            | "mips"
            | "mips64"
            | "mips64le"
            | "mipsle"
            | "ppc64"
            | "ppc64le"
            | "riscv64"
            | "s390x"
            | "wasm"
    )
}
fn filename(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name.strip_suffix(".go").unwrap_or(name);
    let name = name.strip_suffix("_test").unwrap_or(name);
    let Some((stem, last)) = name.rsplit_once('_') else {
        return true;
    };
    if known_os(last) {
        return last == host_os();
    }
    if !known_arch(last) {
        return true;
    }
    if last != host_arch() {
        return false;
    }
    stem.rsplit_once('_')
        .is_none_or(|(_, os)| !known_os(os) || os == host_os())
}

fn tag(name: &str) -> bool {
    match name {
        "unix" => cfg!(unix),
        "gc" | "cgo" => true,
        n if n == host_os() || n == host_arch() => true,
        _ => name
            .strip_prefix("go1.")
            .is_some_and(|v| !v.starts_with('0') && matches!(v.parse::<u8>(), Ok(1..=27))),
    }
}

// Parse constraints before evaluating the header. A malformed //go:build
// directive must not hide an earlier valid directive or legacy // +build.
struct Expr<'a>(&'a str);
impl Expr<'_> {
    fn token(&mut self, prefix: &str) -> bool {
        self.0 = self.0.trim_start();
        if let Some(tail) = self.0.strip_prefix(prefix) {
            self.0 = tail;
            true
        } else {
            false
        }
    }
    fn atom(&mut self, depth: u32) -> Option<bool> {
        if depth > 256 {
            return None;
        }
        let invert = self.token("!");
        let value = if self.token("(") {
            let v = self.or(depth + 1)?;
            if !self.token(")") {
                return None;
            }
            v
        } else {
            let end = self
                .0
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(self.0.len());
            if end == 0 {
                return None;
            }
            let word = &self.0[..end];
            self.0 = &self.0[end..];
            tag(word)
        };
        Some(value ^ invert)
    }
    fn and(&mut self, depth: u32) -> Option<bool> {
        let mut v = self.atom(depth)?;
        while self.token("&&") {
            v &= self.atom(depth)?;
        }
        Some(v)
    }
    fn or(&mut self, depth: u32) -> Option<bool> {
        let mut v = self.and(depth)?;
        while self.token("||") {
            v |= self.and(depth)?;
        }
        Some(v)
    }
    fn parse(&mut self) -> Option<bool> {
        let v = self.or(0)?;
        self.0.trim().is_empty().then_some(v)
    }
}
pub(super) fn include(path: &str, content: &[u8]) -> bool {
    if !filename(path) {
        return false;
    }
    let mut modern = None;
    let mut legacy = true;
    for line in content.split(|b| *b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(comment) = line.strip_prefix("//") else {
            break;
        };
        if let Some(expr) = comment
            .strip_prefix("go:build")
            .filter(|s| s.starts_with(char::is_whitespace))
        {
            if let Some(ok) = Expr(expr).parse() {
                modern = Some(ok)
            }
        } else if let Some(options) = comment
            .trim_start()
            .strip_prefix("+build")
            .filter(|s| s.is_empty() || s.starts_with(char::is_whitespace))
        {
            legacy &= options.split_whitespace().any(|option| {
                option.split(',').all(|term| {
                    if let Some(negative) = term.strip_prefix('!') {
                        !negative.is_empty() && !negative.starts_with('!') && !tag(negative)
                    } else {
                        tag(term)
                    }
                })
            });
        }
    }
    modern.unwrap_or(legacy)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constraints() {
        assert!(!include(
            "foo.go",
            b"//go:build unix && (gc || ignore) && !cgo"
        ));
        assert!(include(
            "foo.go",
            b"//go:build cgo && !ignore\n// +build ignore"
        ));
        assert!(!include("foo.go", b"// +build gc,ignore !cgo"));
        assert!(include("foo.go", b"/* license */\n//go:build ignore"));
        assert!(include(
            &format!("x_{}_{}_test.go", host_os(), host_arch()),
            b""
        ));
        assert!(!include("x_js_wasm.go", b""));
        assert!(include("linux.go", b""));
    }
}
