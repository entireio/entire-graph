//! Mirror gitutil.FileCochanges. Keep the provider's ranking and truncation
//! before filtering paths against the currently indexed files.
use super::{git, Inventory, Path};
use crate::model::{Evidence, Relation};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::io;

fn pairs(log: &[u8]) -> Vec<(usize, &[u8], &[u8])> {
    const MARKER: &[u8] = b"--entire-graph-commit--";
    let mut files = BTreeSet::new();
    let mut counts = HashMap::<_, usize>::new();
    for token in log.split(|&b| b == 0).chain([MARKER]) {
        let mut path = token;
        if let Some(tail) = token.strip_prefix(MARKER) {
            if tail.is_empty() || tail.starts_with(b"\n") {
                if files.len() <= 50 {
                    for (i, &left) in files.iter().enumerate() {
                        for &right in files.iter().skip(i + 1) {
                            *counts.entry((left, right)).or_default() += 1;
                        }
                    }
                }
                files.clear();
                path = tail.strip_prefix(b"\n").unwrap_or_default();
            }
        }
        // Once the mass-change cutoff is crossed the whole commit is ignored.
        if !path.is_empty() && files.len() <= 50 {
            files.insert(path);
        }
    }
    let mut pairs = counts
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .map(|((l, r), n)| (n, l, r))
        .collect::<Vec<_>>();
    pairs.sort_unstable_by_key(|&(n, left, right)| (Reverse(n), left, right));
    pairs.truncate(1000);
    pairs
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) -> io::Result<()> {
    let log = git(Path::new(&inv.root))
        .args([
            "-c",
            "i18n.logOutputEncoding=UTF-8",
            "log",
            "--no-show-signature",
            "--no-relative",
            "--ignore-submodules=none",
            "-z",
            "--name-only",
            "--pretty=format:--entire-graph-commit--",
            "-n",
            "256",
            &inv.commit,
            "--",
        ])
        .output()?;
    if !log.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&log.stderr).trim().to_owned(),
        ));
    }
    let changes = pairs(&log.stdout);
    if changes.is_empty() {
        return Ok(());
    }
    let known: HashMap<_, _> = inv
        .files
        .iter()
        .map(|f| (f.path.as_bytes(), &f.id))
        .collect();
    for (count, left, right) in changes {
        let (Some(&from), Some(&to)) = (known.get(left), known.get(right)) else {
            continue;
        };
        emit(Relation {
            from_id: from.clone(),
            to_id: to.clone(),
            kind: "FILE_CHANGES_WITH".into(),
            confidence: if count >= 3 { 0.7 } else { 0.55 },
            reason: format!("files changed together in {count} recent commits"),
            relation_scope: "workspace".into(),
            resolution: "git_history".into(),
            target_kind: "file".into(),
            evidence: vec![Evidence::new(
                "git_log",
                "",
                0,
                0,
                &format!("{count} commits"),
            )],
            ..Default::default()
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_is_nul_delimited_and_counts_each_pair_once_per_commit() {
        let log = b"--entire-graph-commit--\nx\0x\0a\nb\0\0--entire-graph-commit--\na\nb\0x\0y\0";
        assert_eq!(pairs(log), vec![(2, &b"a\nb"[..], &b"x"[..])]);
    }
    #[test]
    fn skips_large_commits() {
        let commit = format!(
            "--entire-graph-commit--\n{}",
            (0..51).map(|n| format!("{n}\0")).collect::<String>()
        );
        assert!(pairs(commit.repeat(2).as_bytes()).is_empty());
    }
}
