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
//! Strong content evidence is a short list of line-start forms only one
//! language writes (see `strength`); anything else is weak and never acts.
//! A file with strong evidence for one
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

/// What a `.m` file's content says. Strong evidence is a short list of
/// line-start forms only one language writes; anything else never acts. A
/// file with strong forms of neither or both languages is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strength {
    StrongObjc,
    None,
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

/// The one content classifier, over the source decoded as the parser
/// decodes it. It judges each line's start only. Strong Objective-C:
/// `#import` or `#include` followed by `<` or `"`; `@interface`,
/// `@implementation`, `@protocol`, `@end`, `@import`, `@class`, `@property`,
/// `@synthesize`; a line opening with `//` or `/*`; a C function header
/// whose body brace ends the line or stands alone on the next. Strong
/// MATLAB: a `function` header, `classdef`, a line opening with `%`, a
/// block keyword line without braces with a later `end` line. Lines inside
/// a C `/* */` comment are not judged for MATLAB, lines inside a MATLAB
/// `%{ %}` block not for C; nothing else is tracked.
pub(crate) fn strength(data: &[u8]) -> Strength {
    let decoded = crate::encoding::decode(data).ok().flatten();
    let text = String::from_utf8_lossy(decoded.as_deref().unwrap_or(data));
    let objc_line = rx!(
        r#"^(?:#(?:import|include)\s*[<"]|#(?:define|undef|if|ifdef|ifndef|elif|else|endif|pragma|error|warning|line)(?:\s|$)|@(?:interface|implementation|protocol|end|import|class|property|synthesize)(?:\s|;|$)|//|/\*)"#
    );
    let c_header = rx!(
        r"^(?:__attribute__\s*\(\(.*?\)\)\s*)*(?:[A-Za-z_]\w*[\s*]+)+\**[A-Za-z_]\w*\s*\([^)]*\)\s*(\{.*)?$"
    );
    let matlab_line = rx!(r"^(?:function\s+[\[A-Za-z_]|classdef\s|%)");
    let block = rx!(r"^(?:if|for|while|switch|try|parfor)\b");
    let end = rx!(r"^end\s*;?\s*(?:%.*)?$");
    // A call line whose body brace stands alone on the next line.
    let call_header = rx!(r"^[A-Za-z_]\w*\s*\([^)]*\)\s*$");
    let (mut objc, mut matlab) = (false, false);
    let (mut opened, mut closed) = (false, false);
    let (mut in_c, mut in_m) = (false, false);
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    // The last line holding `*/`, found once.
    let last_close = lines.iter().rposition(|l| l.contains("*/"));
    for (k, &line) in lines.iter().enumerate() {
        if line.is_empty() {
            continue;
        }
        if in_c {
            in_c = !line.contains("*/");
            continue;
        }
        if in_m {
            in_m = line != "%}";
            continue;
        }
        if line == "%{" {
            in_m = true;
            matlab = true;
            continue;
        }
        if line.starts_with("/*") {
            in_c = !line.contains("*/");
            objc = true;
            continue;
        }
        let next_brace = || lines[k + 1..].iter().find(|l| !l.is_empty()) == Some(&"{");
        // A line-start `%` that continues an unfinished C line is a modulo,
        // no evidence. Before the file reads as C only a line that begins
        // with `return` or ends with a binary operator, `(` or `,` is
        // unfinished; once it does, any line that does not end with `;`,
        // `{`, `}`, `:` or `...` and is no `%` line.
        let continues_c = || {
            lines[..k]
                .iter()
                .rev()
                .find(|l| !l.is_empty())
                .is_some_and(|p| {
                    let narrow = p.starts_with("return")
                        || (!p.ends_with("...") && p.ends_with(|c| "+-*/&|^<>=%?:(,".contains(c)));
                    let wide = !p.starts_with('%')
                        && !p.ends_with("...")
                        && !p.ends_with(|c| ";{}:".contains(c));
                    narrow || (objc && wide)
                })
        };
        if hit(objc_line, line) {
            objc = true;
        } else if hit(matlab_line, line) {
            matlab |= !(line.starts_with('%') && continues_c());
        } else if let Some(cap) = c_header.and_then(|r| r.captures(line)) {
            if cap.get(1).is_some() || next_brace() {
                objc = true;
            }
        } else if hit(call_header, line) && next_brace() {
            objc = true;
        }
        // A `/*` the line leaves open starts a C block, which only suppresses
        // what follows: once the file reads as C, anywhere; before that only
        // after no `%` and an even count of each quote, with a later `*/`.
        if let Some(at) = line
            .rfind("/*")
            .filter(|&at| !line[at + 2..].contains("*/"))
        {
            let before = &line[..at];
            in_c = objc
                || (!before.contains('%')
                    && before.matches('\'').count() % 2 == 0
                    && before.matches('"').count() % 2 == 0
                    && last_close.is_some_and(|c| c > k));
        }
        if hit(block, line) && !line.contains('{') {
            opened = true;
        } else if opened && hit(end, line) {
            closed = true;
        }
    }
    matlab |= opened && closed;
    match (objc, matlab) {
        (true, false) => Strength::StrongObjc,
        (false, true) => Strength::StrongMatlab,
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
        // Each folder's majority, computed once.
        let dir_majority: BTreeMap<&str, Option<&'static str>> = by_dir
            .iter()
            .map(|(d, n)| (*d, majority(n.iter().copied())))
            .collect();
        let repo_majority = majority(ms.iter().map(|p| of(p)));
        for p in &ms {
            let verdict = match of(p) {
                // Strong evidence for one language: the file keeps it.
                Some(n) => Verdict {
                    language: language(n),
                    tier: Tier::File,
                },
                // No strong evidence: the verdict of its scope.
                None => scope(p, &folders, repo, &dir_majority, repo_majority, votes),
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
    dir_majority: &BTreeMap<&str, Option<&'static str>>,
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
    if let Some(language) = dir_majority.get(own).copied().flatten() {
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
    const WRAP: &[u8] = b"static int\nwrap(int n)\n{\n    return n\n        % 7;\n}\n";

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
    fn strong_evidence_is_line_start_forms_only() {
        use Strength::*;
        for (text, want) in [
            (FUNCTION, StrongMatlab),
            (OBJC, StrongObjc),
            (C_BODY, StrongObjc),
            // A string quote mistaken for a transpose exposed `/*`; no more.
            (
                b"function list(folder)\nfiles = dir([folder '/*.m']);\nend\n".as_slice(),
                StrongMatlab,
            ),
            (b"url = [scheme '://' host];\n", None),
            // A modulo inside a C function: the header decides.
            (
                b"int odd(Node *n) {\n  if (n->v % 2)\n    return 1;\n  return 0;\n}\n",
                StrongObjc,
            ),
            (b"delete results/*.mat\n", None),
            (b"web https://example.com\n", None),
            (b"# define the grid\n", None),
            (
                b"function f() % https://example.com\n  y = 1;\nend\n",
                StrongMatlab,
            ),
            (b"x = load('d.mat'); % from https://example.org\n", None),
            (FRAG, None),
            (b"    + (extra * 2);\n", None),
            (b"}\n", None),
            (
                b"__attribute__((unused)) int helper(void) { return 1; }\n",
                StrongObjc,
            ),
            (b"int helper(void)\n{\n  return 1;\n}\n", StrongObjc),
            (b"printf(\"%d\", x); // note\n", None),
            (
                b"void log(int x) {\n  printf(\"%d\", x); // note\n}\n",
                StrongObjc,
            ),
            (b"% notes\n// other\n", None),
            (b"if x\n  y = 1;\nend\n", StrongMatlab),
            (b"%{\n#include \"mex.h\"\n%}\nx = 1;\n", StrongMatlab),
            (b"/*\n% inside\n*/\nx = 1;\n", StrongObjc),
            (b"#define N 3\n", StrongObjc),
            (b"#define N 4\nint r = (8 * 3)\n    % N;\n", StrongObjc),
            (b"% header\nx = 1\n% note\n", StrongMatlab),
            // MATLAB statements need no `;`: a `%` after them is a comment.
            (
                b"clc\nclear\n% load data\nx = load('a.txt');\nplot(x)\n",
                StrongMatlab,
            ),
            (b"hold on\n% note\n", StrongMatlab),
            (b"[self run];\n", None),
            // A comment opened mid-line suppresses what it holds.
            (
                b"int helper(void) { /*\nfunction example()\n*/\n  return 1;\n}\n",
                StrongObjc,
            ),
            // A header whose output list is continued.
            (
                b"function [a, ...\n    b] = pair(x)\na = x; b = x;\nend\n",
                StrongMatlab,
            ),
            (b"functionTable[i] = 0;\n", None),
            // A `/*` in MATLAB text opens no block before any C form.
            (
                b"files = dir('/*.m');\nshow(files)\n\nfunction show(f)\ndisp(f)\nend\n",
                StrongMatlab,
            ),
            (
                b"% inputs in raw/*.csv\nx = 1;\nfunction y = g(x)\ny = x;\nend\n",
                StrongMatlab,
            ),
            (
                b"d = dir('data/*.mat');\n% count them\nn = numel(d);\n",
                StrongMatlab,
            ),
            (b"a = 'x/*';\nfunction f()\nend\nb = '*/';\n", StrongMatlab),
            // A C function laid out over lines, with a wrapped modulo.
            (WRAP, StrongObjc),
            // A string holding `/*` suppresses later lines, never earlier.
            (b"% header\nfunction f()\ns = 'a/*b';\nend\n", StrongMatlab),
            // A `%{` block holding an import: no Objective-C evidence.
            (b"%{\n#import <x.h>\n%}\n", StrongMatlab),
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
                row("sum.m", MATLAB, Repo)
            ]
        );
        // A URL in a MATLAB comment is no Objective-C evidence.
        assert_eq!(
            run(&[
                ("data.mat", b""),
                ("s.m", b"x = load('d.mat'); % from https://example.org\n")
            ]),
            [row("s.m", MATLAB, Repo)]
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
    fn weak_files_take_their_scope_and_strong_ones_keep_theirs() {
        use Tier::*;
        let odd: &[u8] = b"int odd(Node *n) {\n  if (n->v % 2)\n    return 1;\n  return 0;\n}\n";
        assert_eq!(
            run(&[("App.xcodeproj/project.pbxproj", b""), ("odd.m", odd)]),
            [row("odd.m", OBJECTIVE_C, File)]
        );
        assert_eq!(
            run(&[("data.mat", b""), ("odd.m", odd)]),
            [row("odd.m", OBJECTIVE_C, File)]
        );
        assert_eq!(
            run(&[("App.xcodeproj/project.pbxproj", b""), ("wrap.m", WRAP)]),
            [row("wrap.m", OBJECTIVE_C, File)]
        );
        assert_eq!(
            run(&[("data.mat", b""), ("wrap.m", WRAP)]),
            [row("wrap.m", OBJECTIVE_C, File)]
        );
        let commented: &[u8] = b"int helper(void) { /*\nfunction example()\n*/\n  return 1;\n}\n";
        assert_eq!(
            run(&[("data.mat", b""), ("h.m", commented)]),
            [row("h.m", OBJECTIVE_C, File)]
        );
        for weak in [
            b"url = [scheme '://' host];\n".as_slice(),
            b"delete results/*.mat\n",
            b"web https://example.com\n",
        ] {
            assert_eq!(
                run(&[("data.mat", b""), ("w.m", weak)]),
                [row("w.m", MATLAB, Repo)]
            );
        }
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
    fn majorities_are_computed_once() {
        // 50,000 files without evidence in one folder.
        let names: Vec<String> = (0..50_000).map(|k| format!("d/f{k}.m")).collect();
        let named: BTreeMap<String, Option<bool>> =
            names.iter().map(|n| (n.clone(), Option::None)).collect();
        let start = std::time::Instant::now();
        let v = plan(names.iter().map(String::as_str)).decide_classified(&named);
        assert_eq!(v.len(), 50_000);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn open_comments_are_judged_in_one_pass() {
        // 200,000 lines that each leave a `/*` open, of both shapes.
        for line in ["a/*\n", "d = dir(\"data/*.mat\");\n"] {
            let text = line.repeat(200_000);
            let start = std::time::Instant::now();
            let _ = strength(text.as_bytes());
            assert!(
                start.elapsed() < std::time::Duration::from_secs(5),
                "{line:?}: {:?}",
                start.elapsed()
            );
        }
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
