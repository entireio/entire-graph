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
//! A repository with strong evidence for one language only is that
//! language. Without any, the content of all its `.m` files decides once:
//! if every file whose content names a language agrees, all of them are
//! that language, and none naming one is Objective-C. Strong evidence for
//! both, or content that disagrees, makes the repository mixed: each folder
//! then goes the same two steps over its own files (strong evidence, then
//! its `.m` files' content together), else takes its nearest decided
//! parent; a folder nothing decides leaves each file to its own content,
//! and content that names no language is Objective-C.
//!
//! Objective-C is never lost: under a MATLAB verdict a file whose content
//! the classifier names Objective-C is read as Objective-C. One classifier
//! (`shared::m_content`) serves the collective steps, the file rule and
//! this guard. The verdict depends only on the listing and the `.m` bytes,
//! never on order or earlier state.
use std::collections::{BTreeMap, BTreeSet, HashMap};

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

impl Verdict {
    /// Whether the verdict is final when the file is read, the guard aside.
    /// Every tier is: the file tier comes from the same classifier and also
    /// carries the majority's language for content that names none.
    pub(crate) fn decided(&self) -> bool {
        true
    }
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
    (language == MATLAB && classify(data) == Some(false)).then_some(OBJECTIVE_C)
}

// The one content classifier: Some(true) MATLAB, Some(false) Objective-C,
// over the source decoded as the parser decodes it (UTF-16 with a BOM).
fn classify(data: &[u8]) -> Option<bool> {
    let decoded = crate::encoding::decode(data).ok().flatten();
    let text = decoded.as_deref().unwrap_or(data);
    super::shared::m_content(&String::from_utf8_lossy(text))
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
    decided: BTreeMap<String, Verdict>,
    /// Without one-sided strong evidence: every `.m` file, whose content
    /// decides for the repository, its folders or itself.
    ms: Vec<String>,
    folders: BTreeMap<String, Evidence>,
    /// Strong evidence for both languages somewhere.
    both: bool,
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
    let repo = folders.values().fold(Evidence::default(), |a, e| Evidence {
        objc: a.objc || e.objc,
        matlab: a.matlab || e.matlab,
    });
    let mut out = Plan {
        decided: BTreeMap::new(),
        ms: Vec::new(),
        folders,
        both: repo.objc && repo.matlab,
    };
    if let Some(language) = repo.one_sided() {
        for p in ms {
            out.decided.insert(
                p.to_owned(),
                Verdict {
                    language,
                    tier: Tier::Repo,
                },
            );
        }
    } else {
        out.ms = ms.iter().map(|p| p.to_string()).collect();
    }
    out
}

// What one folder decides by its own files.
#[derive(Clone, Copy)]
enum Outcome {
    // Strong evidence (true) or the strict majority of its decisive files.
    Decided(&'static str, bool),
    // Strong evidence for both, or decisive files that tie: the files decide.
    Mixed,
    // Nothing: the parent decides.
    Undecided,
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
        let Plan {
            mut decided,
            ms,
            folders,
            both,
        } = self;
        if ms.is_empty() {
            return decided;
        }
        let of = |p: &str| named.get(p).copied().flatten();
        // A content majority never overrides a file whose own content names
        // the other language: that file keeps it, at the file tier.
        let by_majority = |p: &str, l: &'static str, tier: Tier| match of(p) {
            Some(n) if language(n) != l => Verdict {
                language: language(n),
                tier: Tier::File,
            },
            _ => Verdict { language: l, tier },
        };
        let repo_majority = majority(ms.iter().map(|p| of(p)));
        if !both {
            // No strong evidence: the repository's content, by majority.
            if !ms.iter().any(|p| of(p).is_some()) {
                for p in &ms {
                    decided.insert(
                        p.clone(),
                        Verdict {
                            language: OBJECTIVE_C,
                            tier: Tier::RepoContent,
                        },
                    );
                }
                return decided;
            }
            if let Some(l) = repo_majority {
                for p in &ms {
                    decided.insert(p.clone(), by_majority(p, l, Tier::RepoContent));
                }
                return decided;
            }
        }
        // Mixed: each folder by its own strong evidence, then the majority of
        // its own decisive files, then its nearest decided parent.
        let mut by_dir: BTreeMap<&str, Vec<Option<bool>>> = BTreeMap::new();
        for p in &ms {
            by_dir.entry(dir(p)).or_default().push(of(p));
        }
        let mut memo: HashMap<String, Outcome> = HashMap::new();
        let mut outcome = |d: &str| -> Outcome {
            if let Some(&o) = memo.get(d) {
                return o;
            }
            let o = match folders.get(d) {
                Some(e) if e.objc && e.matlab => Outcome::Mixed,
                Some(e) => e
                    .one_sided()
                    .map_or(Outcome::Undecided, |l| Outcome::Decided(l, true)),
                None => {
                    let named = by_dir.get(d).map(Vec::as_slice).unwrap_or(&[]);
                    match majority(named.iter().copied()) {
                        Some(l) => Outcome::Decided(l, false),
                        None if named.iter().any(Option::is_some) => Outcome::Mixed,
                        None => Outcome::Undecided,
                    }
                }
            };
            memo.insert(d.to_owned(), o);
            o
        };
        for p in &ms {
            let mut folder = Some(dir(p).to_owned());
            let mut verdict = None;
            while let Some(f) = folder {
                match outcome(&f) {
                    Outcome::Decided(l, true) => {
                        verdict = Some(Verdict {
                            language: l,
                            tier: Tier::Folder,
                        });
                        break;
                    }
                    Outcome::Decided(l, false) => {
                        verdict = Some(by_majority(p, l, Tier::Folder));
                        break;
                    }
                    Outcome::Mixed => break,
                    Outcome::Undecided => folder = (!f.is_empty()).then(|| dir(&f).to_owned()),
                }
            }
            // The file rule: its own content, else the majority of its
            // folder's decisive files, else the repository's, else
            // Objective-C.
            let verdict = verdict.unwrap_or_else(|| {
                let l = of(p).map(language).unwrap_or_else(|| {
                    let folder = by_dir.get(dir(p)).map(Vec::as_slice).unwrap_or(&[]);
                    majority(folder.iter().copied())
                        .or(repo_majority)
                        .unwrap_or(OBJECTIVE_C)
                });
                Verdict {
                    language: l,
                    tier: Tier::File,
                }
            });
            decided.insert(p.clone(), verdict);
        }
        decided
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
    fn the_repository_decides_first_then_the_folder_then_the_file() {
        use Tier::*;
        // MATLAB evidence alone: every `.m` is MATLAB, calls-only and empty too.
        assert_eq!(
            run(&[
                ("+pkg/f.m", FUNCTION),
                ("a/calls.m", CALLS),
                ("a/empty.m", b""),
                ("data.mat", b"")
            ]),
            [
                row("+pkg/f.m", MATLAB, Repo),
                row("a/calls.m", MATLAB, Repo),
                row("a/empty.m", MATLAB, Repo)
            ]
        );
        // Objective-C evidence alone: no content consulted.
        let plan = plan(["App.xcodeproj/project.pbxproj", "a/A.m", "b/f.m"]);
        assert!(plan.needs().is_empty());
        assert_eq!(
            run(&[
                ("App.xcodeproj/project.pbxproj", b""),
                ("a/A.m", OBJC),
                ("b/f.m", FUNCTION)
            ]),
            [
                row("a/A.m", OBJECTIVE_C, Repo),
                row("b/f.m", OBJECTIVE_C, Repo)
            ]
        );
        // A MATLAB toolbox with C headers and extension sources: `.h` is
        // neutral, the function files decide together.
        assert_eq!(
            run(&[
                ("mex/fast.c", b""),
                ("mex/fast.h", b""),
                ("f.m", FUNCTION),
                ("calls.m", CALLS)
            ]),
            [
                row("calls.m", MATLAB, RepoContent),
                row("f.m", MATLAB, RepoContent)
            ]
        );
        // A library of headers and `.m` files without a project: Objective-C
        // by its imports, together.
        assert_eq!(
            run(&[("A.h", b""), ("A.m", OBJC), ("empty.m", b"")]),
            [
                row("A.m", OBJECTIVE_C, RepoContent),
                row("empty.m", OBJECTIVE_C, RepoContent)
            ]
        );
        // Plain C in a `private` folder beside headers: `private` is neutral.
        assert_eq!(
            run(&[
                ("Sources/A.h", b""),
                ("Sources/A.m", OBJC),
                ("Sources/private/util.m", C_BODY)
            ]),
            [
                row("Sources/A.m", OBJECTIVE_C, RepoContent),
                row("Sources/private/util.m", OBJECTIVE_C, RepoContent)
            ]
        );
        // A `%{ ... %}` comment holding `#include` in a MATLAB repository.
        let mex = b"%{\n#include \"mex.h\"\n%}\nfunction y = g(x)\ny = x;\nend\n";
        assert_eq!(
            run(&[("data.mat", b""), ("g.m", mex)]),
            [row("g.m", MATLAB, Repo)]
        );
        assert_eq!(
            read_as(
                Verdict {
                    language: MATLAB,
                    tier: Repo
                },
                mex
            ),
            MATLAB
        );
        // No evidence and no content naming a language: Objective-C.
        assert_eq!(
            run(&[("calls.m", CALLS), ("empty.m", b"")]),
            [
                row("calls.m", OBJECTIVE_C, RepoContent),
                row("empty.m", OBJECTIVE_C, RepoContent)
            ]
        );
        // Mixed by strong evidence: each folder by its own; a folder nothing
        // decides goes by its files' content together, then by file.
        assert_eq!(
            run(&[
                ("ios/App.xib", b""),
                ("ios/A.m", OBJC),
                ("ios/sub/B.m", FUNCTION),
                ("data/x.mat", b""),
                ("data/run.m", CALLS),
                ("scripts/run.m", b"% build\nfunction run()\nend\n"),
                ("both/x.mm", b""),
                ("both/y.slx", b""),
                ("both/f.m", FUNCTION),
                ("both/g.m", OBJC),
                ("odd/calls.m", CALLS),
            ]),
            [
                row("both/f.m", MATLAB, File),
                row("both/g.m", OBJECTIVE_C, File),
                row("data/run.m", MATLAB, Folder),
                row("ios/A.m", OBJECTIVE_C, Folder),
                row("ios/sub/B.m", MATLAB, Folder),
                row("odd/calls.m", MATLAB, File),
                row("scripts/run.m", MATLAB, Folder),
            ]
        );
        // Mixed by content: each folder's content together, else each file.
        assert_eq!(
            run(&[
                ("m/f.m", FUNCTION),
                ("m/calls.m", CALLS),
                ("o/A.m", OBJC),
                ("x/f.m", FUNCTION),
                ("x/A.m", OBJC)
            ]),
            [
                row("m/calls.m", MATLAB, Folder),
                row("m/f.m", MATLAB, Folder),
                row("o/A.m", OBJECTIVE_C, Folder),
                row("x/A.m", OBJECTIVE_C, File),
                row("x/f.m", MATLAB, File),
            ]
        );
    }

    #[test]
    fn the_verdict_ignores_order_and_follows_the_listing() {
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
        // One interface file added to a folder of a MATLAB-only repository:
        // that folder turns Objective-C, the others keep MATLAB by evidence
        // or content.
        let before = run(&[
            ("+pkg/f.m", FUNCTION),
            ("a/g.m", FUNCTION),
            ("b/h.m", FUNCTION),
        ]);
        assert!(before
            .iter()
            .all(|(_, l, t)| *l == MATLAB && *t == Tier::Repo));
        let after = run(&[
            ("+pkg/f.m", FUNCTION),
            ("a/g.m", FUNCTION),
            ("a/View.xib", b""),
            ("b/h.m", FUNCTION),
        ]);
        assert_eq!(
            after,
            [
                row("+pkg/f.m", MATLAB, Tier::Folder),
                row("a/g.m", OBJECTIVE_C, Tier::Folder),
                row("b/h.m", MATLAB, Tier::Folder),
            ]
        );
    }

    #[test]
    fn decisively_objective_c_content_is_read_as_objective_c_under_matlab() {
        let verdict = Verdict {
            language: MATLAB,
            tier: Tier::Repo,
        };
        // An Objective-C file alone among MATLAB data files, and in a package.
        assert_eq!(
            run(&[("a.mat", b""), ("A.m", OBJC)]),
            [row("A.m", MATLAB, Tier::Repo)]
        );
        assert_eq!(
            run(&[("+pkg/A.m", OBJC)]),
            [row("+pkg/A.m", MATLAB, Tier::Repo)]
        );
        assert_eq!(read_as(verdict, OBJC), OBJECTIVE_C);
        for text in [
            "@interface A",
            "@implementation A",
            "@protocol P",
            "@import UIKit;",
            "#import \"a.h\"",
            "#include <a.h>",
            "  @end  ",
            "static int helper(int x) {\n  return x + 1;\n}\n",
            "// helpers\nint x;\n",
            "#define N 3\n",
        ] {
            assert_eq!(read_as(verdict, text.as_bytes()), OBJECTIVE_C, "{text}");
        }
        for text in [
            "% @interface in a comment",
            "function f()\nend\n",
            "X(red)\n",
            "",
        ] {
            assert_eq!(read_as(verdict, text.as_bytes()), MATLAB, "{text}");
        }
        // An Objective-C verdict is never changed.
        let objc = Verdict {
            language: OBJECTIVE_C,
            tier: Tier::Folder,
        };
        assert_eq!(read_as(objc, FUNCTION), OBJECTIVE_C);
    }

    #[test]
    fn content_is_decoded_as_the_parser_decodes_it() {
        // A UTF-16 MATLAB function with a byte-order mark.
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "function y = f(x)\ny = x;\nend\n".encode_utf16() {
            utf16.extend(unit.to_le_bytes());
        }
        assert_eq!(classify(&utf16), Some(true));
        assert_eq!(unhex("00ff7a"), Some(vec![0, 255, b'z']));
        assert_eq!(unhex("0g"), None);
    }

    #[test]
    fn a_file_naming_no_language_follows_the_majority() {
        use Tier::*;
        // A MATLAB repository of 20 function files, one stray Objective-C file
        // and a call-only script.
        let names: Vec<String> = (0..20).map(|k| format!("f{k}.m")).collect();
        let mut files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), FUNCTION)).collect();
        files.push(("script.m", CALLS));
        let without = run(&files);
        files.push(("stray.m", OBJC));
        let with = run(&files);
        assert!(with.contains(&row("script.m", MATLAB, RepoContent)));
        assert!(with.contains(&row("stray.m", OBJECTIVE_C, File)));
        // The stray file changes no other file's verdict.
        let others: Vec<_> = with
            .iter()
            .filter(|(p, _, _)| p != "stray.m")
            .cloned()
            .collect();
        assert_eq!(others, without);
        // The mirror image: an Objective-C library with one stray MATLAB file.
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
        // A 1:1 tie: decisive files keep their own, the call-only file is
        // Objective-C.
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
    fn neutral_files_are_no_evidence() {
        // Headers, `private` folders, figures and projects of other tools.
        for neutral in ["A.h", "private/x.m", "plot.fig", "map.prj"] {
            assert!(evidence(neutral).is_none(), "{neutral}");
        }
        for objc in [
            "A.mm",
            "V.xib",
            "M.storyboard",
            "App.xcodeproj/project.pbxproj",
            "W.xcworkspace/contents.xcworkspacedata",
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
