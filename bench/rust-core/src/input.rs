//! Read a single committed tree, including case-distinct paths on macOS.
//! Each worker owns a parser and a long-lived git cat-file process.
use spike_parser::Parser;
pub use spike_parser::Span;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

struct File {
    path: String,
    oid: String,
    lang: u32,
}

fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    cmd
}

fn files(root: &Path) -> io::Result<(Vec<File>, usize)> {
    let out = git(root).args(["ls-tree", "-rz", "HEAD"]).output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    let mut files = Vec::new();
    let mut total = 0;
    for line in out.stdout.split(|&v| v == 0).filter(|v| !v.is_empty()) {
        total += 1;
        let (header, path) = std::str::from_utf8(line)
            .ok()
            .and_then(|s| s.split_once('\t'))
            .ok_or_else(|| io::Error::other("expected UTF-8 git path"))?;
        if !header.starts_with("100") {
            continue;
        }
        let lang = match path.rsplit_once('.').map(|(_, ext)| ext) {
            Some("c" | "h") => 1,
            Some("go") => 2,
            Some("ts") => 3,
            Some("tsx") => 4,
            _ => continue,
        };
        let oid = header
            .rsplit_once(' ')
            .ok_or_else(|| io::Error::other("missing blob ID"))?
            .1;
        files.push(File {
            path: path.to_owned(),
            oid: oid.to_owned(),
            lang,
        });
    }
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok((files, total))
}

fn blob(
    file: &File,
    request: &mut impl Write,
    reply: &mut impl BufRead,
    buf: &mut Vec<u8>,
) -> io::Result<()> {
    writeln!(request, "{}", file.oid)?;
    let mut line = String::new();
    reply.read_line(&mut line)?;
    let mut header = line.split_ascii_whitespace();
    if header.next() != Some(&file.oid) || header.next() != Some("blob") {
        return Err(io::Error::other("missing git blob"));
    }
    let size = header
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| io::Error::other("invalid blob length"))? as usize;
    buf.resize(size, 0);
    reply.read_exact(buf)?;
    let mut end = [0];
    reply.read_exact(&mut end)?;
    if end[0] != b'\n' {
        return Err(io::Error::other("missing blob terminator"));
    }
    Ok(())
}

pub fn read<T: Send>(
    root: &Path,
    jobs: usize,
    extract: fn(&[u8], &[Span]) -> T,
) -> io::Result<Vec<(String, T)>> {
    let (files, total) = files(root)?;
    let next = AtomicUsize::new(0);
    let worker = || {
        let mut parser = Parser::new()?;
        let mut child = git(root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut read_batch = || -> io::Result<Vec<_>> {
            let mut input = child.stdin.take().unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap());
            let mut data = Vec::new();
            let mut results = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(file) = files.get(i) else { break };
                blob(file, &mut input, &mut output, &mut data)?;
                let (spans, recovered) = parser.parse(file.lang, &data)?;
                results.push((i, extract(&data, spans), data.len(), recovered));
            }
            Ok(results)
        };
        let result = read_batch();
        let status = child.wait()?;
        if !status.success() {
            return Err(io::Error::other("git cat-file failed"));
        }
        result
    };
    let mut rows = thread::scope(|scope| -> io::Result<_> {
        let handles: Vec<_> = (0..jobs.min(files.len()))
            .map(|_| scope.spawn(worker))
            .collect();
        let mut rows = Vec::with_capacity(files.len());
        for handle in handles {
            rows.extend(handle.join().expect("parser worker panicked")?);
        }
        Ok(rows)
    })?;
    rows.sort_unstable_by_key(|row| row.0);
    let mut errors = 0;
    let mut bytes = 0;
    let mut results = Vec::with_capacity(files.len());
    for (file, (_, facts, n, recovered)) in files.into_iter().zip(rows) {
        if recovered {
            errors += 1;
            eprintln!("SYNTAX {:?}", file.path);
        }
        bytes += n;
        results.push((file.path, facts));
    }
    eprintln!(
        "INPUT tracked={total} parsed={} bytes={bytes} syntax_errors={errors}",
        results.len()
    );
    Ok(results)
}
