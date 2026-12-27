//! The language of `.m` files, MATLAB or Objective-C, decided for the
//! repository first, for a folder only where the repository mixes both, and
//! for a file only where nothing above it decides.
//!
//! Strong evidence comes from the listing alone. Objective-C: Objective-C++
//! sources (`.mm`), interface files (`.xib`, `.storyboard`), Xcode projects,
//! workspaces and asset catalogs (`.xcodeproj`, `.xcworkspace`, `.pbxproj`,
//! `.xcassets`), pods (`.podspec`, `Podfile`) and prefix headers (`.pch`).
//! MATLAB: data, live scripts, models and apps (`.mat`, `.mlx`, `.slx`,
//! `.mlapp`) and `.m` files in `+package` or `@class` folders. A `.h` file,
//! a `private` folder, `.fig` and `.prj` are neutral: other tools use them.
//!
//! Content evidence has two strengths. Strong evidence is what only one
//! language writes (preprocessor lines, Objective-C directives, C comments,
//! typed C declarations and message sends; MATLAB `function` and `classdef`
//! lines, `%` comments, `...` continuations, blocks closed by `end`); weak
//! evidence is what both can write. A file with strong evidence for one
//! language only keeps it under any verdict. Every other file takes its
//! scope: strong listing evidence of the repository, else of its folder or
//! nearest parent, else the majority of strong files in its folder, then in
//! the repository, else Objective-C. One classifier (`strength`) serves the
//! votes, the file rule and the guard. The verdict depends only on the
//! listing and the `.m` bytes, never on order or earlier state.
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

pub(crate) const MATLAB: &str = "MATLAB";
pub(crate) const OBJECTIVE_C: &str = "Objective-C";

/// What decided a `.m` file's language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Tier {
    /// Strong listing evidence for the whole repository.
    Repo,
    /// The content of the repository's `.m` files together.
    RepoContent,
    /// Strong evidence or the content of `.m` files together, in the folder
    /// or its nearest decided parent.
    Folder,
    /// The file's own content: nothing above it decides.
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Verdict {
    pub(crate) language: &'static str,
    pub(crate) tier: Tier,
}

/// The language a `.m` file is read as under its verdict: Objective-C
/// wherever its content is decisively Objective-C, else the verdict's.
pub(crate) fn read_as(verdict: Verdict, data: &[u8]) -> &'static str {
    decided_language(verdict.language, data).unwrap_or(verdict.language)
}

/// Objective-C where a decided MATLAB file's content is decisively
/// Objective-C by the one classifier (MATLAB block comments excluded);
/// None keeps the decided language.
pub(crate) fn decided_language(language: &str, data: &[u8]) -> Option<&'static str> {
    (language == MATLAB && strength(data) == Strength::StrongObjc).then_some(OBJECTIVE_C)
}

/// What a `.m` file's content says, in two strengths. Strong evidence is
/// what only one language writes; weak evidence is what both can (bare
/// statements, calls, lone braces). A file with strong evidence for both is
/// `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strength {
    StrongObjc,
    WeakObjc,
    None,
    WeakMatlab,
    StrongMatlab,
}

// A pattern compiled once; one that does not compile matches nothing.
macro_rules! rx {
    ($pattern:literal) => {{
        static RE: std::sync::LazyLock<Option<regex::Regex>> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).ok());
        RE.as_ref()
    }};
}

fn hit(re: Option<&regex::Regex>, text: &str) -> bool {
    re.is_some_and(|r| r.is_match(text))
}

// The code of a line under the MATLAB reading: strings blanked, cut at an
// unquoted `%`, and nothing after a `...` continuation.
fn matlab_code(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut prev: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'%' {
            break;
        }
        if b[i..].starts_with(b"...") {
            out.extend_from_slice(b"...");
            break;
        }
        // A quote after a value is a transpose; otherwise it opens a string.
        let transpose = c == b'\''
            && prev.is_some_and(|p| {
                p.is_ascii_alphanumeric() || matches!(p, b')' | b']' | b'}' | b'.' | b'\'' | b'_')
            });
        if c == b'"' || (c == b'\'' && !transpose) {
            i += 1;
            while i < b.len() {
                if b[i] == c {
                    if b.get(i + 1) == Some(&c) {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.extend_from_slice(&[c, c]);
            prev = Some(c);
            i += 1;
            continue;
        }
        out.push(c);
        if !c.is_ascii_whitespace() {
            prev = Some(c);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// The code of a line under the C reading: strings and character literals
// blanked, cut at `//`, `/* */` removed; `comment` carries an open block
// comment from line to line.
fn c_code(line: &str, comment: &mut bool) -> String {
    let b = line.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if *comment {
            match line[i..].find("*/") {
                Some(k) => {
                    i += k + 2;
                    *comment = false;
                    continue;
                }
                None => break,
            }
        }
        let c = b[i];
        if b[i..].starts_with(b"//") {
            break;
        }
        if b[i..].starts_with(b"/*") {
            *comment = true;
            i += 2;
            continue;
        }
        if c == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            out.extend_from_slice(b"\"\"");
            i += 1;
            continue;
        }
        // A character literal: `'x'` or `'\x'`.
        if c == b'\'' {
            let len = if b.get(i + 1) == Some(&b'\\') { 4 } else { 3 };
            if b.get(i + len - 1) == Some(&b'\'') {
                out.extend_from_slice(b"''");
                i += len;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The one content classifier, over the source decoded as the parser
/// decodes it. Each line is read twice: an Objective-C marker counts only in
/// what is code under the MATLAB reading (nothing after an unquoted `%`,
/// nothing inside a MATLAB string or `%{ %}` block), and a MATLAB marker only
/// in what is code under the C reading (nothing after `//`, nothing inside a
/// C string or `/* */`).
pub(crate) fn strength(data: &[u8]) -> Strength {
    let decoded = crate::encoding::decode(data).ok().flatten();
    let text = String::from_utf8_lossy(decoded.as_deref().unwrap_or(data));
    let directive = rx!(
        r"^(?:#\s*(?:import|include|define|undef|if|ifdef|ifndef|elif|else|endif|pragma)\b|@(?:interface|implementation|protocol|import|class|property|end|synthesize)\b|[-+]\s*\(\s*[A-Za-z_][\w\s*<>]*\)\s*[A-Za-z_])"
    );
    // A C function with a braced body, on its line or the next; attributes
    // may come first. A bare declaration ending in `;` is weak: MATLAB's
    // command syntax writes the same text.
    let c_function = rx!(
        r"^(?:__attribute__\s*\(\(.*?\)\)\s*)*(?:(?:static|extern|inline|const|unsigned|signed|volatile|struct|enum)\s+)*(?:void|char|short|int|long|float|double|bool|BOOL|id|[A-Z]\w*|\w+_t)[\s*]+\w+\s*\([^)]*\)\s*(\{.*)?$"
    );
    let matlab_line = rx!(r"^(?:function(?:\s*\[|\s+[A-Za-z_])|classdef\s+[A-Za-z_(])");
    let block = rx!(r"^(?:if|for|parfor|while|switch|try)\b");
    let end = rx!(r"^end\s*[;,]?$");
    let assignment = rx!(r"^[A-Za-z_][\w.]*(?:\([^)]*\))?\s*=[^=]|^[A-Za-z_][\w.]*\s*\(.*\)\s*;?$");
    let (mut objc, mut matlab, mut weak_o, mut weak_m) = (false, false, false, false);
    let (mut opened, mut closed) = (false, false);
    let (mut in_block, mut in_c_comment) = (false, false);
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    for (k, &line) in lines.iter().enumerate() {
        // The MATLAB reading.
        let m = if in_block {
            in_block = line != "%}";
            String::new()
        } else if line == "%{" {
            in_block = true;
            String::new()
        } else {
            matlab_code(line)
        };
        // The C reading.
        let was_comment = in_c_comment;
        let c = c_code(line, &mut in_c_comment);
        let m = m.trim();
        let c = c.trim();
        // Objective-C evidence, in MATLAB-reading code only.
        if m.contains("//") || m.contains("/*") || hit(directive, m) {
            objc = true;
        } else if let Some(cap) = c_function.and_then(|r| r.captures(m)) {
            let next_brace = lines[k + 1..]
                .iter()
                .find(|l| !l.is_empty())
                .is_some_and(|l| l.starts_with('{'));
            if cap.get(1).is_some() || next_brace {
                objc = true;
            }
        }
        // MATLAB evidence, in C-reading code only.
        if line == "%{" && !was_comment && c == "%{" {
            matlab = true;
        } else if c.starts_with('%') {
            matlab = true;
        } else if let Some(at) = c.find('%') {
            // A trailing `%` is a comment unless the text reads as C: a
            // modulo ends its statement with `;`, and C code holds braces.
            let (before, after) = (c[..at].trim_end(), &c[at + 1..]);
            if !before.is_empty()
                && (after.is_empty() || after.starts_with(' '))
                && !after.trim_end().ends_with(';')
                && !before.contains('{')
                && !before.contains('}')
            {
                matlab = true;
            }
        }
        if hit(matlab_line, c) || c.ends_with("...") {
            matlab = true;
        }
        if hit(block, c) && !c.contains('{') {
            opened = true;
        }
        if hit(end, c) {
            closed = true;
        }
        if m == "{" || m == "}" || m == "};" {
            weak_o = true;
        } else if hit(assignment, m) {
            weak_m = true;
        }
    }
    matlab |= opened && closed;
    match (objc, matlab) {
        (true, false) => Strength::StrongObjc,
        (false, true) => Strength::StrongMatlab,
        (true, true) => Strength::None,
        _ if weak_o && !weak_m => Strength::WeakObjc,
        _ if weak_m && !weak_o => Strength::WeakMatlab,
        _ => Strength::None,
    }
}

// Strong evidence only: Some(true) MATLAB, Some(false) Objective-C.
fn classify(data: &[u8]) -> Option<bool> {
    match strength(data) {
        Strength::StrongMatlab => Some(true),
        Strength::StrongObjc => Some(false),
        _ => None,
    }
}

// The bytes of a hex string, None when it is not one.
fn unhex(text: &str) -> Option<Vec<u8>> {
    let b = text.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    b.chunks(2)
        .map(|p| {
            let digit = |c: u8| (c as char).to_digit(16);
            Some((digit(p[0])? * 16 + digit(p[1])?) as u8)
        })
        .collect()
}

pub(crate) fn is_m(path: &str) -> bool {
    extension(path).is_some_and(|e| e.eq_ignore_ascii_case("m"))
}

fn extension(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next()?;
    name.rsplit_once('.').map(|(_, e)| e)
}

fn dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

#[derive(Clone, Copy, Default)]
struct Evidence {
    objc: bool,
    matlab: bool,
}

impl Evidence {
    fn one_sided(self) -> Option<&'static str> {
        match (self.objc, self.matlab) {
            (true, false) => Some(OBJECTIVE_C),
            (false, true) => Some(MATLAB),
            _ => None,
        }
    }
}

// The folder a path gives strong evidence for, and whether for Objective-C.
fn evidence(path: &str) -> Option<(&str, bool)> {
    let parts: Vec<&str> = path.split('/').collect();
    // A file inside an Xcode project, workspace or asset catalog speaks for
    // the folder holding it.
    if let Some(k) = parts[..parts.len().saturating_sub(1)].iter().position(|c| {
        c.ends_with(".xcodeproj") || c.ends_with(".xcworkspace") || c.ends_with(".xcassets")
    }) {
        return Some((path.get(..parts[..k].join("/").len()).unwrap_or(""), true));
    }
    let name = parts.last().copied().unwrap_or("");
    if name == "Podfile" {
        return Some((dir(path), true));
    }
    let ext = extension(path)?.to_ascii_lowercase();
    match ext.as_str() {
        "mm" | "xib" | "storyboard" | "pbxproj" | "podspec" | "pch" => Some((dir(path), true)),
        "mat" | "mlx" | "slx" | "mlapp" => Some((dir(path), false)),
        "m" if parts[..parts.len() - 1]
            .iter()
            .any(|c| c.starts_with('+') || c.starts_with('@')) =>
        {
            Some((dir(path), false))
        }
        _ => None,
    }
}

/// The verdicts the listing alone decides, or the `.m` files whose content
/// the rest needs.
pub(crate) struct Plan {
    /// Every `.m` file: its content is always read, since a file with
    /// strong evidence keeps its language under any verdict.
    ms: Vec<String>,
    folders: BTreeMap<String, Evidence>,
}

pub(crate) fn plan<'a>(paths: impl IntoIterator<Item = &'a str>) -> Plan {
    let mut folders: BTreeMap<String, Evidence> = BTreeMap::new();
    let mut ms: BTreeSet<&str> = BTreeSet::new();
    for path in paths {
        if is_m(path) {
            ms.insert(path);
        }
        if let Some((folder, objc)) = evidence(path) {
            let e = folders.entry(folder.to_owned()).or_default();
            if objc {
                e.objc = true;
            } else {
                e.matlab = true;
            }
        }
    }
    Plan {
        ms: ms.iter().map(|p| p.to_string()).collect(),
        folders,
    }
}

fn language(matlab: bool) -> &'static str {
    if matlab {
        MATLAB
    } else {
        OBJECTIVE_C
    }
}

// The language the strict majority of decisive classifications names; None
// when none is decisive or they tie.
fn majority(named: impl Iterator<Item = Option<bool>>) -> Option<&'static str> {
    let (m, o) = named.flatten().fold(
        (0usize, 0usize),
        |(m, o), x| if x { (m + 1, o) } else { (m, o + 1) },
    );
    match m.cmp(&o) {
        std::cmp::Ordering::Greater => Some(MATLAB),
        std::cmp::Ordering::Less => Some(OBJECTIVE_C),
        std::cmp::Ordering::Equal => None,
    }
}

/// A `.m` file's content classification: Some(true) MATLAB, Some(false)
/// Objective-C, None when it names neither.
pub(crate) fn classify_bytes(data: &[u8]) -> Option<bool> {
    classify(data)
}

impl Plan {
    /// The `.m` files whose content the verdict needs, in path order.
    pub(crate) fn needs(&self) -> Vec<String> {
        self.ms.clone()
    }

    /// Every `.m` file's verdict, given the bytes of the files `needs`
    /// names; a file whose bytes are missing names no language.
    #[cfg(test)]
    pub(crate) fn decide<'b>(
        self,
        content: impl Fn(&str) -> Option<&'b [u8]>,
    ) -> BTreeMap<String, Verdict> {
        let named = self
            .ms
            .iter()
            .map(|p| (p.clone(), content(p).and_then(classify)))
            .collect();
        self.decide_classified(&named)
    }

    /// Every `.m` file's verdict, given the classification of the files
    /// `needs` names; a file without one names no language.
    pub(crate) fn decide_classified(
        self,
        named: &BTreeMap<String, Option<bool>>,
    ) -> BTreeMap<String, Verdict> {
        let Plan { ms, folders } = self;
        let mut decided = BTreeMap::new();
        let of = |p: &str| named.get(p).copied().flatten();
        let repo = folders.values().fold(Evidence::default(), |a, e| Evidence {
            objc: a.objc || e.objc,
            matlab: a.matlab || e.matlab,
        });
        // Only files with strong evidence vote.
        let mut by_dir: BTreeMap<&str, Vec<Option<bool>>> = BTreeMap::new();
        for p in &ms {
            by_dir.entry(dir(p)).or_default().push(of(p));
        }
        let votes = ms.iter().any(|p| of(p).is_some());
        let repo_majority = majority(ms.iter().map(|p| of(p)));
        for p in &ms {
            let verdict = match of(p) {
                // Strong evidence for one language: the file keeps it.
                Some(n) => Verdict {
                    language: language(n),
                    tier: Tier::File,
                },
                // Weak or no evidence: the verdict of its scope.
                None => scope(p, &folders, repo, &by_dir, repo_majority, votes),
            };
            decided.insert(p.clone(), verdict);
        }
        decided
    }
}

// The verdict of a file's scope: strong listing evidence of the repository,
// else of its folder or the nearest parent with one-sided evidence (a folder
// with evidence for both stops the walk), else the strong-vote majority of
// its folder, then of the repository, else Objective-C.
fn scope(
    p: &str,
    folders: &BTreeMap<String, Evidence>,
    repo: Evidence,
    by_dir: &BTreeMap<&str, Vec<Option<bool>>>,
    repo_majority: Option<&'static str>,
    votes: bool,
) -> Verdict {
    if let Some(language) = repo.one_sided() {
        return Verdict {
            language,
            tier: Tier::Repo,
        };
    }
    let mut folder = Some(dir(p));
    while let Some(f) = folder {
        match folders.get(f) {
            Some(e) if e.objc && e.matlab => break,
            Some(e) => {
                if let Some(language) = e.one_sided() {
                    return Verdict {
                        language,
                        tier: Tier::Folder,
                    };
                }
            }
            None => {}
        }
        folder = (!f.is_empty()).then(|| dir(f));
    }
    let own = dir(p);
    if let Some(language) = by_dir.get(own).and_then(|n| majority(n.iter().copied())) {
        let tier = if own.is_empty() {
            Tier::RepoContent
        } else {
            Tier::Folder
        };
        return Verdict { language, tier };
    }
    if let Some(language) = repo_majority {
        return Verdict {
            language,
            tier: Tier::RepoContent,
        };
    }
    Verdict {
        language: OBJECTIVE_C,
        tier: if votes { Tier::File } else { Tier::RepoContent },
    }
}

/// The verdicts for a listing, reading `.m` bytes only where needed.
#[cfg(test)]
pub(crate) fn verdicts<'a, 'b>(
    paths: impl IntoIterator<Item = &'a str>,
    content: impl Fn(&str) -> Option<&'b [u8]>,
) -> BTreeMap<String, Verdict> {
    plan(paths).decide(content)
}

/// `--m-verdict-v1`: one line `{"paths": [...]}` in, one line
/// `{"need": [...]}` out; then lines `{"batch": {path: hex}}` in, each file
/// classified as it arrives and its bytes dropped, until `{"done": true}`;
/// then one line `{"verdicts": {path: {"language", "tier"}}}` out.
pub(crate) fn run() -> std::io::Result<()> {
    use std::io::{BufRead, Write};
    #[derive(serde::Deserialize)]
    struct Listing {
        paths: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct Batch {
        #[serde(default)]
        batch: BTreeMap<String, String>,
        #[serde(default)]
        done: bool,
    }
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let listing: Listing = serde_json::from_str(&line).map_err(std::io::Error::other)?;
    let plan = plan(listing.paths.iter().map(String::as_str));
    serde_json::to_writer(&mut out, &serde_json::json!({ "need": plan.needs() }))?;
    out.write_all(b"\n")?;
    out.flush()?;
    let mut named: BTreeMap<String, Option<bool>> = BTreeMap::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Err(std::io::Error::other("the .m contents ended before done"));
        }
        let batch: Batch = serde_json::from_str(&line).map_err(std::io::Error::other)?;
        for (p, h) in batch.batch {
            // Raw bytes as hex, so no byte is lost on the way.
            named.insert(p, unhex(&h).and_then(|b| classify(&b)));
        }
        if batch.done {
            break;
        }
    }
    let verdicts = plan.decide_classified(&named);
    serde_json::to_writer(&mut out, &serde_json::json!({ "verdicts": verdicts }))?;
    out.write_all(b"\n")?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FUNCTION: &[u8] = b"function y = f(x)\ny = x;\nend\n";
    const CALLS: &[u8] = b"X(red)\nX(green)\n";
    const OBJC: &[u8] = b"#import <Foundation/Foundation.h>\n@implementation A\n@end\n";
    const C_BODY: &[u8] = b"// helpers\nstatic int util(int x) {\n  return x + 1;\n}\n";
    const FRAG: &[u8] = b"x = 1;\ny = compute(x);\n";

    fn run(files: &[(&str, &[u8])]) -> Vec<(String, &'static str, Tier)> {
        let content = |p: &str| files.iter().find(|(f, _)| *f == p).map(|(_, b)| *b);
        verdicts(files.iter().map(|(p, _)| *p), content)
            .into_iter()
            .map(|(p, v)| (p, v.language, v.tier))
            .collect()
    }

    fn row(p: &str, l: &'static str, t: Tier) -> (String, &'static str, Tier) {
        (p.to_owned(), l, t)
    }

    #[test]
    fn strong_and_weak_evidence() {
        use Strength::*;
        for (text, want) in [
            (FUNCTION, StrongMatlab),
            (OBJC, StrongObjc),
            (C_BODY, StrongObjc),
            (
                b"__attribute__((unused)) int helper(void) { return 1; }\n".as_slice(),
                StrongObjc,
            ),
            (b"int helper(void)\n{\n  return 1;\n}\n", StrongObjc),
            // A message send is weak: `[a b];` is a MATLAB matrix too.
            (b"[self run];\n", None),
            (
                b"function f() % https://example.com\n  y = 1;\nend\n",
                StrongMatlab,
            ),
            (
                b"x = load('d.mat'); % from https://example.org\n",
                StrongMatlab,
            ),
            (b"// see 100% coverage\n", StrongObjc),
            (b"printf(\"%d\", x); // note\n", StrongObjc),
            (b"y = x'; % transpose // old\n", StrongMatlab),
            (b"printf(\"100%\\n\");\n", WeakMatlab),
            (b"/*\n%{\n*/\nint x;\n", StrongObjc),
            (b"int x;\n", None),
            (FRAG, WeakMatlab),
            (CALLS, WeakMatlab),
            (b"total = base ...\n    + (extra * 2);\n", StrongMatlab),
            // Weak on both sides: none.
            (b"c = {\n  'a', 'b'\n}\n", None),
            (b"}\n", WeakObjc),
            (b"if x\n  y = 1;\nend\n", StrongMatlab),
            (b"% notes\n// other\n", None),
            (b"s = 'http://x';\n", WeakMatlab),
            (b"%{\n#include \"mex.h\"\n%}\nx = 1;\n", StrongMatlab),
            (b"", None),
        ] {
            assert_eq!(strength(text), want, "{:?}", String::from_utf8_lossy(text));
        }
        // A UTF-16 MATLAB function with a byte-order mark.
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "function y = f(x)\ny = x;\nend\n".encode_utf16() {
            utf16.extend(unit.to_le_bytes());
        }
        assert_eq!(strength(&utf16), StrongMatlab);
        assert_eq!(unhex("00ff7a"), Some(vec![0, 255, b'z']));
        assert_eq!(unhex("0g"), Option::None);
    }

    #[test]
    fn strong_files_keep_their_language_and_weak_files_follow_their_scope() {
        use Tier::*;
        // R1: statements alone in an Objective-C library are Objective-C.
        assert_eq!(
            run(&[
                ("Sources/A.h", b""),
                ("Sources/A.m", OBJC),
                ("Sources/frag.m", FRAG)
            ]),
            [
                row("Sources/A.m", OBJECTIVE_C, File),
                row("Sources/frag.m", OBJECTIVE_C, Folder)
            ]
        );
        // R2: a continuation and a lone brace in a MATLAB repository.
        assert_eq!(
            run(&[
                ("data.mat", b""),
                ("sum.m", b"total = base ...\n    + (extra * 2);\n"),
                ("cells.m", b"c = {\n  'a', 'b'\n}\n"),
                ("run.m", CALLS),
            ]),
            [
                row("cells.m", MATLAB, Repo),
                row("run.m", MATLAB, Repo),
                row("sum.m", MATLAB, File)
            ]
        );
        // A URL in a MATLAB comment is no Objective-C evidence.
        assert_eq!(
            run(&[
                ("data.mat", b""),
                ("s.m", b"x = load('d.mat'); % from https://example.org\n")
            ]),
            [row("s.m", MATLAB, File)]
        );
        // An attribute-prefixed C function in a `.mat` repository.
        assert_eq!(
            run(&[
                ("data.mat", b""),
                (
                    "helper.m",
                    b"__attribute__((unused)) int helper(void) { return 1; }\n"
                )
            ]),
            [row("helper.m", OBJECTIVE_C, File)]
        );
        // Statements alone, no strong evidence or votes anywhere: Objective-C.
        assert_eq!(
            run(&[("frag.m", FRAG), ("calls.m", CALLS)]),
            [
                row("calls.m", OBJECTIVE_C, RepoContent),
                row("frag.m", OBJECTIVE_C, RepoContent)
            ]
        );
        // Strong evidence for both: none, so the scope decides.
        assert_eq!(
            run(&[("data.mat", b""), ("both.m", b"% notes\n// other\n")]),
            [row("both.m", MATLAB, Repo)]
        );
        // A MATLAB toolbox with C headers: the function files keep MATLAB.
        assert_eq!(
            run(&[("mex/fast.h", b""), ("f.m", FUNCTION), ("calls.m", CALLS)]),
            [
                row("calls.m", MATLAB, RepoContent),
                row("f.m", MATLAB, File)
            ]
        );
        // Strong evidence overrides a contrary scope both ways.
        assert_eq!(
            run(&[
                ("App.xcodeproj/project.pbxproj", b""),
                ("Looks.m", FUNCTION),
                ("A.m", OBJC),
                ("w.m", CALLS)
            ]),
            [
                row("A.m", OBJECTIVE_C, File),
                row("Looks.m", MATLAB, File),
                row("w.m", OBJECTIVE_C, Repo)
            ]
        );
        // Mixed listing: a folder's own evidence, then the votes.
        assert_eq!(
            run(&[
                ("ios/App.xib", b""),
                ("ios/w.m", CALLS),
                ("data/x.mat", b""),
                ("data/w.m", CALLS),
                ("odd/w.m", CALLS),
                ("odd/f.m", FUNCTION)
            ]),
            [
                row("data/w.m", MATLAB, Folder),
                row("ios/w.m", OBJECTIVE_C, Folder),
                row("odd/f.m", MATLAB, File),
                row("odd/w.m", MATLAB, Folder)
            ]
        );
    }

    #[test]
    fn a_file_naming_no_language_follows_the_majority() {
        use Tier::*;
        let names: Vec<String> = (0..20).map(|k| format!("f{k}.m")).collect();
        let mut files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), FUNCTION)).collect();
        files.push(("script.m", CALLS));
        let without = run(&files);
        files.push(("stray.m", OBJC));
        let with = run(&files);
        assert!(with.contains(&row("script.m", MATLAB, RepoContent)));
        assert!(with.contains(&row("stray.m", OBJECTIVE_C, File)));
        let others: Vec<_> = with
            .iter()
            .filter(|(p, _, _)| p != "stray.m")
            .cloned()
            .collect();
        assert_eq!(others, without);
        let mut files: Vec<(&str, &[u8])> = vec![
            ("A.m", OBJC),
            ("B.m", OBJC),
            ("C.m", C_BODY),
            ("calls.m", CALLS),
        ];
        let without = run(&files);
        files.push(("stray.m", FUNCTION));
        let with = run(&files);
        assert!(with.contains(&row("calls.m", OBJECTIVE_C, RepoContent)));
        assert!(with.contains(&row("stray.m", MATLAB, File)));
        let others: Vec<_> = with
            .iter()
            .filter(|(p, _, _)| p != "stray.m")
            .cloned()
            .collect();
        assert_eq!(others, without);
        assert_eq!(
            run(&[("f.m", FUNCTION), ("A.m", OBJC), ("calls.m", CALLS)]),
            [
                row("A.m", OBJECTIVE_C, File),
                row("calls.m", OBJECTIVE_C, File),
                row("f.m", MATLAB, File)
            ]
        );
    }

    #[test]
    fn the_verdict_ignores_order() {
        let files: Vec<(&str, &[u8])> = vec![
            ("ios/App.xib", b""),
            ("ios/A.m", OBJC),
            ("tools/model.slx", b""),
            ("tools/run.m", CALLS),
            ("lib/f.m", FUNCTION),
        ];
        let mut reversed = files.clone();
        reversed.reverse();
        assert_eq!(run(&files), run(&reversed));
    }

    #[test]
    fn the_guard_reads_strong_objective_c_under_matlab() {
        let verdict = Verdict {
            language: MATLAB,
            tier: Tier::Repo,
        };
        assert_eq!(read_as(verdict, OBJC), OBJECTIVE_C);
        assert_eq!(read_as(verdict, C_BODY), OBJECTIVE_C);
        for text in [
            FRAG,
            CALLS,
            b"c = {\n  'a'\n}\n".as_slice(),
            b"%{\n#include \"mex.h\"\n%}\nfunction f()\nend\n",
        ] {
            assert_eq!(
                read_as(verdict, text),
                MATLAB,
                "{:?}",
                String::from_utf8_lossy(text)
            );
        }
        let objc = Verdict {
            language: OBJECTIVE_C,
            tier: Tier::Folder,
        };
        assert_eq!(read_as(objc, FUNCTION), OBJECTIVE_C);
    }

    #[test]
    fn neutral_files_are_no_evidence() {
        for neutral in ["A.h", "private/x.m", "plot.fig", "map.prj"] {
            assert!(evidence(neutral).is_none(), "{neutral}");
        }
        for objc in [
            "A.mm",
            "V.xib",
            "M.storyboard",
            "App.xcodeproj/project.pbxproj",
            "Assets.xcassets/Contents.json",
            "A.podspec",
            "Podfile",
            "Prefix.pch",
        ] {
            assert_eq!(evidence(objc).map(|e| e.1), Some(true), "{objc}");
        }
        for matlab in ["d.mat", "s.mlx", "m.slx", "a.mlapp", "+pkg/f.m", "@Cls/f.m"] {
            assert_eq!(evidence(matlab).map(|e| e.1), Some(false), "{matlab}");
        }
    }
}
