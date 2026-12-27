//! The language of `.m` files, MATLAB or Objective-C, decided for the
//! repository first, for a folder only where the repository mixes both, and
//! for a file only where its folder mixes both.
//!
//! Evidence that needs no file read comes from the listing: Objective-C
//! headers, Objective-C++ sources, prefix headers, interface files, Xcode
//! projects and workspaces, pod specifications and `Podfile`; MATLAB data,
//! live scripts, figures, models, apps, projects and `.m` files inside
//! `+package`, `@class` or `private` folders. A repository with evidence for
//! one language only is that language. One with none is decided by the
//! content of its `.m` files when every file that names a language agrees,
//! and is Objective-C when none does. One with evidence for both decides
//! each folder by the evidence in it, then by the nearest parent folder with
//! one-sided evidence, and is Objective-C where neither decides; a folder
//! with evidence for both decides each file by its content.
//!
//! Objective-C is the default: MATLAB needs positive evidence with none for
//! Objective-C in the deciding scope, and a file read under a MATLAB verdict
//! that carries a decisive Objective-C marker is still read as Objective-C.
//!
//! The verdict depends only on the listing and, where content is consulted,
//! on the bytes of the `.m` files: never on order or earlier state.
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

pub(crate) const MATLAB: &str = "MATLAB";
pub(crate) const OBJECTIVE_C: &str = "Objective-C";

/// What decided a `.m` file's language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Tier {
    /// The listing's evidence for the whole repository.
    Repo,
    /// The content of the repository's `.m` files, without listing evidence.
    RepoContent,
    /// The listing's evidence for the folder or a parent; Objective-C where
    /// neither decides.
    Folder,
    /// The file's own content: its folder holds evidence for both.
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Verdict {
    pub(crate) language: &'static str,
    pub(crate) tier: Tier,
}

impl Verdict {
    /// Whether the file's own content decides: only then is the content
    /// rule applied when the file is read.
    pub(crate) fn decided(&self) -> bool {
        self.tier != Tier::File
    }
}

/// The language a `.m` file is read as under its verdict: the verdict's,
/// unless the verdict is MATLAB and the file carries a decisive Objective-C
/// marker. That override follows from the file's bytes alone, which the
/// host's key for the file already holds beside the verdict.
pub(crate) fn read_as(verdict: Verdict, data: &[u8]) -> &'static str {
    decided_language(verdict.language, data).unwrap_or(verdict.language)
}

/// Objective-C where a decided MATLAB file carries a decisive Objective-C
/// marker or content the content rule names Objective-C (a C comment, a
/// preprocessor line, an Objective-C directive, a C body); None keeps the
/// decided language.
pub(crate) fn decided_language(language: &str, data: &[u8]) -> Option<&'static str> {
    (language == MATLAB
        && (objc_marked(data)
            || super::shared::m_content(&String::from_utf8_lossy(data)) == Some(false)))
    .then_some(OBJECTIVE_C)
}

/// Whether a line, after blanks, opens with `@interface`, `@implementation`,
/// `@protocol`, `@import`, `#import` or `#include`, or is `@end`.
pub(crate) fn objc_marked(data: &[u8]) -> bool {
    const MARKS: [&[u8]; 6] = [
        b"@interface",
        b"@implementation",
        b"@protocol",
        b"@import",
        b"#import",
        b"#include",
    ];
    data.split(|&b| b == b'\n').any(|line| {
        let line = line.trim_ascii();
        line == b"@end"
            || MARKS.iter().any(|m| {
                line.starts_with(m)
                    && line
                        .get(m.len())
                        .is_none_or(|&c| !(c.is_ascii_alphanumeric() || c == b'_'))
            })
    })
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

// The folder a path gives evidence for, and for which language.
fn evidence(path: &str) -> Option<(&str, bool)> {
    let parts: Vec<&str> = path.split('/').collect();
    // A file inside an Xcode project or workspace speaks for the folder
    // holding the project.
    if let Some(k) = parts[..parts.len().saturating_sub(1)]
        .iter()
        .position(|c| c.ends_with(".xcodeproj") || c.ends_with(".xcworkspace"))
    {
        return Some((path.get(..parts[..k].join("/").len()).unwrap_or(""), true));
    }
    let name = parts.last().copied().unwrap_or("");
    if name == "Podfile" {
        return Some((dir(path), true));
    }
    let ext = extension(path)?.to_ascii_lowercase();
    match ext.as_str() {
        "h" | "mm" | "pch" | "xib" | "storyboard" | "podspec" => Some((dir(path), true)),
        "mat" | "mlx" | "fig" | "slx" | "mlapp" | "prj" => Some((dir(path), false)),
        "m" if parts[..parts.len() - 1]
            .iter()
            .any(|c| c.starts_with('+') || c.starts_with('@') || *c == "private") =>
        {
            Some((dir(path), false))
        }
        _ => None,
    }
}

/// The verdicts the listing alone decides, and the `.m` files whose content
/// the rest needs.
pub(crate) struct Plan {
    decided: BTreeMap<String, Verdict>,
    /// A repository without listing evidence: every `.m` file's content
    /// decides together.
    bare: Vec<String>,
    /// Files of folders with evidence for both: each by its own content.
    by_file: Vec<String>,
}

pub(crate) fn plan<'a>(paths: impl IntoIterator<Item = &'a str>) -> Plan {
    let mut folders: BTreeMap<&str, Evidence> = BTreeMap::new();
    let mut ms: BTreeSet<&str> = BTreeSet::new();
    for path in paths {
        if is_m(path) {
            ms.insert(path);
        }
        if let Some((folder, objc)) = evidence(path) {
            let e = folders.entry(folder).or_default();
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
        bare: Vec::new(),
        by_file: Vec::new(),
    };
    if !repo.objc && !repo.matlab {
        out.bare = ms.iter().map(|p| p.to_string()).collect();
        return out;
    }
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
        return out;
    }
    // A mixed repository: each folder by its own evidence, then the nearest
    // parent's; a folder neither decides is in doubt, so Objective-C.
    for p in ms {
        let own = dir(p);
        if folders.get(own).is_some_and(|e| e.objc && e.matlab) {
            out.by_file.push(p.to_owned());
            continue;
        }
        let mut folder = Some(own);
        let mut language = None;
        while let Some(f) = folder {
            if let Some(l) = folders.get(f).and_then(|e| e.one_sided()) {
                language = Some(l);
                break;
            }
            folder = (!f.is_empty()).then(|| dir(f));
        }
        out.decided.insert(
            p.to_owned(),
            Verdict {
                language: language.unwrap_or(OBJECTIVE_C),
                tier: Tier::Folder,
            },
        );
    }
    out
}

impl Plan {
    /// The `.m` files whose bytes the verdict needs, in path order.
    pub(crate) fn needs(&self) -> Vec<String> {
        let mut need: Vec<String> = self.bare.iter().chain(&self.by_file).cloned().collect();
        need.sort();
        need
    }

    /// Every `.m` file's verdict, given the bytes of the files `needs`
    /// names; a file whose bytes are missing names no language.
    pub(crate) fn decide<'b>(
        self,
        content: impl Fn(&str) -> Option<&'b [u8]>,
    ) -> BTreeMap<String, Verdict> {
        let Plan {
            mut decided,
            bare,
            by_file,
        } = self;
        let named = |p: &str| {
            content(p).and_then(|b| super::shared::m_content(&String::from_utf8_lossy(b)))
        };
        let by_content = |matlab: Option<bool>| {
            if matlab == Some(true) {
                MATLAB
            } else {
                OBJECTIVE_C
            }
        };
        if !bare.is_empty() {
            let named: Vec<Option<bool>> = bare.iter().map(|p| named(p)).collect();
            let sides: BTreeSet<bool> = named.iter().flatten().copied().collect();
            match sides.len() {
                // All agree, or none names a language (Objective-C).
                0 | 1 => {
                    let language = if sides.contains(&true) {
                        MATLAB
                    } else {
                        OBJECTIVE_C
                    };
                    for p in bare {
                        decided.insert(
                            p,
                            Verdict {
                                language,
                                tier: Tier::RepoContent,
                            },
                        );
                    }
                }
                // They disagree: each file by its own content.
                _ => {
                    for (p, n) in bare.into_iter().zip(named) {
                        decided.insert(
                            p,
                            Verdict {
                                language: by_content(n),
                                tier: Tier::File,
                            },
                        );
                    }
                }
            }
        }
        for p in by_file {
            let language = by_content(named(&p));
            decided.insert(
                p,
                Verdict {
                    language,
                    tier: Tier::File,
                },
            );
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
/// `{"need": [...]}` out, one line `{"contents": {path: text}}` in, one line
/// `{"verdicts": {path: {"language", "tier"}}}` out.
pub(crate) fn run() -> std::io::Result<()> {
    use std::io::{BufRead, Write};
    #[derive(serde::Deserialize)]
    struct Listing {
        paths: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct Contents {
        contents: BTreeMap<String, String>,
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
    line.clear();
    input.read_line(&mut line)?;
    let contents: Contents = serde_json::from_str(&line).map_err(std::io::Error::other)?;
    let verdicts = plan.decide(|p| contents.contents.get(p).map(|s| s.as_bytes()));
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
                row("a/empty.m", MATLAB, Repo),
            ]
        );
        // Objective-C evidence alone: no content consulted, even content
        // that reads as MATLAB.
        let plan = plan(["a/A.h", "a/A.m", "b/f.m"]);
        assert!(plan.needs().is_empty());
        assert_eq!(
            run(&[("a/A.h", b""), ("a/A.m", OBJC), ("b/f.m", FUNCTION)]),
            [
                row("a/A.m", OBJECTIVE_C, Repo),
                row("b/f.m", OBJECTIVE_C, Repo)
            ]
        );
        // Both: each folder by its own evidence; a folder without any takes
        // its nearest decided parent; a folder with both goes by file.
        assert_eq!(
            run(&[
                ("app/A.h", b""),
                ("app/A.m", OBJC),
                ("app/sub/B.m", FUNCTION),
                ("tools/model.slx", b""),
                ("tools/run.m", CALLS),
                ("mixed/x.h", b""),
                ("mixed/y.mat", b""),
                ("mixed/f.m", FUNCTION),
                ("mixed/g.m", OBJC),
            ]),
            [
                row("app/A.m", OBJECTIVE_C, Folder),
                row("app/sub/B.m", OBJECTIVE_C, Folder),
                row("mixed/f.m", MATLAB, File),
                row("mixed/g.m", OBJECTIVE_C, File),
                row("tools/run.m", MATLAB, Folder),
            ]
        );
        // A folder no evidence decides, up to the root, is Objective-C,
        // whatever most decided folders are.
        assert_eq!(
            run(&[("a/x.h", b""), ("b/y.mat", b""), ("c/f.m", FUNCTION)]),
            [row("c/f.m", OBJECTIVE_C, Folder)]
        );
        assert_eq!(
            run(&[
                ("a/x.h", b""),
                ("b/y.mat", b""),
                ("d/z.fig", b""),
                ("c/f.m", OBJC)
            ]),
            [row("c/f.m", OBJECTIVE_C, Folder)]
        );
        // No listing evidence: the content of every `.m` decides together.
        assert_eq!(
            run(&[("f.m", FUNCTION), ("calls.m", CALLS), ("empty.m", b"")]),
            [
                row("calls.m", MATLAB, RepoContent),
                row("empty.m", MATLAB, RepoContent),
                row("f.m", MATLAB, RepoContent),
            ]
        );
        // None names a language: Objective-C, as before.
        assert_eq!(
            run(&[("calls.m", CALLS), ("empty.m", b"")]),
            [
                row("calls.m", OBJECTIVE_C, RepoContent),
                row("empty.m", OBJECTIVE_C, RepoContent)
            ]
        );
        // They disagree: each file by its content.
        assert_eq!(
            run(&[("f.m", FUNCTION), ("g.m", OBJC), ("calls.m", CALLS)]),
            [
                row("calls.m", OBJECTIVE_C, File),
                row("f.m", MATLAB, File),
                row("g.m", OBJECTIVE_C, File),
            ]
        );
    }

    #[test]
    fn the_verdict_ignores_order_and_follows_the_listing() {
        let files: Vec<(&str, &[u8])> = vec![
            ("app/A.h", b""),
            ("app/A.m", OBJC),
            ("tools/model.slx", b""),
            ("tools/run.m", CALLS),
            ("lib/f.m", FUNCTION),
        ];
        let mut reversed = files.clone();
        reversed.reverse();
        assert_eq!(run(&files), run(&reversed));
        // One header added to a MATLAB-only repository's folder: that folder
        // turns Objective-C, the others follow their own evidence or their
        // parents', and one neither decides is Objective-C.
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
            ("a/x.h", b""),
            ("b/h.m", FUNCTION),
        ]);
        assert_eq!(
            after,
            [
                row("+pkg/f.m", MATLAB, Tier::Folder),
                row("a/g.m", OBJECTIVE_C, Tier::Folder),
                // No evidence in `b` or above it: Objective-C.
                row("b/h.m", OBJECTIVE_C, Tier::Folder),
            ]
        );
    }

    #[test]
    fn an_objective_c_file_under_a_matlab_verdict_is_read_as_objective_c() {
        let objc = b"#import <Foundation/Foundation.h>\n@implementation A\n@end\n";
        // An Objective-C file alone among MATLAB data files.
        let v = run(&[("a.mat", b""), ("A.m", objc)]);
        assert_eq!(v, [row("A.m", MATLAB, Tier::Repo)]);
        let verdict = Verdict {
            language: MATLAB,
            tier: Tier::Repo,
        };
        assert_eq!(read_as(verdict, objc), OBJECTIVE_C);
        // The same inside a package folder, which is MATLAB evidence itself.
        let v = run(&[("+pkg/A.m", objc)]);
        assert_eq!(v, [row("+pkg/A.m", MATLAB, Tier::Repo)]);
        assert_eq!(read_as(verdict, objc), OBJECTIVE_C);
        // Each marker, and `@end` only as a whole line.
        for mark in [
            "@interface A",
            "@implementation A",
            "@protocol P",
            "@import UIKit;",
            "#import \"a.h\"",
            "#include <a.h>",
            "  @end  ",
        ] {
            assert!(objc_marked(mark.as_bytes()), "{mark}");
        }
        for text in [
            "% @interface in a comment",
            "x = 1; @end",
            "#imported = 1",
            "function f()\nend\n",
        ] {
            assert!(!objc_marked(text.as_bytes()), "{text}");
        }
        assert_eq!(read_as(verdict, FUNCTION), MATLAB);
        // Content the content rule names Objective-C, with no directive: a
        // C body, a C comment, a preprocessor definition.
        for text in [
            "static int helper(int x) {\n  return x + 1;\n}\n",
            "// helpers\nint x;\n",
            "#define N 3\n",
        ] {
            assert_eq!(read_as(verdict, text.as_bytes()), OBJECTIVE_C, "{text}");
        }
        // An Objective-C verdict is never changed.
        let objc_verdict = Verdict {
            language: OBJECTIVE_C,
            tier: Tier::Folder,
        };
        assert_eq!(read_as(objc_verdict, FUNCTION), OBJECTIVE_C);
    }

    #[test]
    fn xcode_projects_and_podfiles_speak_for_their_folder() {
        assert_eq!(
            run(&[
                ("ios/App.xcodeproj/project.pbxproj", b""),
                ("ios/main.m", FUNCTION)
            ]),
            [row("ios/main.m", OBJECTIVE_C, Tier::Repo)]
        );
        assert_eq!(
            run(&[("Podfile", b""), ("main.m", FUNCTION)]),
            [row("main.m", OBJECTIVE_C, Tier::Repo)]
        );
    }
}
