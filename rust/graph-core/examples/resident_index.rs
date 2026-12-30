//! Stream a standalone graph snapshot to stdout while assembling a compact
//! index for the local Metal/CPU experiment. No re-reading JSON after indexing.
#[path = "resident/checksum.rs"]
mod checksum;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};

#[derive(Deserialize)]
struct Row<'a> {
    #[serde(borrow)]
    record_type: &'a str,
    #[serde(default, borrow)]
    id: Cow<'a, str>,
    #[serde(default, borrow)]
    from_id: Cow<'a, str>,
    #[serde(default, borrow)]
    to_id: Cow<'a, str>,
    #[serde(default, borrow, rename = "type")]
    kind: Cow<'a, str>,
    stats: Option<Stats>,
}

#[derive(Deserialize)]
struct Stats {
    files: usize,
    symbols: usize,
    relations: usize,
}

#[derive(Default)]
struct Index {
    header: Vec<u8>,
    bytes: u64,
    nodes: Vec<u64>,
    edges: Vec<([u32; 3], u64)>,
    ids: HashMap<Box<str>, u32>,
    types: HashMap<Box<str>, u32>,
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

impl Index {
    fn intern(&mut self, id: &str) -> io::Result<u32> {
        if let Some(&v) = self.ids.get(id) {
            return Ok(v);
        }
        if id.is_empty() || self.nodes.len() >= 1 << 27 {
            return Err(invalid("empty ID or too many vertices"));
        }
        let v = self.nodes.len() as u32;
        self.ids.insert(id.into(), v);
        self.nodes.push(0);
        Ok(v)
    }

    fn consume(mut input: impl BufRead, mut copy: impl Write) -> io::Result<Self> {
        let mut index = Self::default();
        let mut line = Vec::new();
        let mut declared = 0;
        let mut done = false;
        while input.read_until(b'\n', &mut line)? != 0 {
            if done {
                return Err(invalid("unexpected row after summary"));
            }
            if index.bytes == 0 {
                index.header.clone_from(&line);
                let head: serde_json::Value = serde_json::from_slice(&line)?;
                if head.get("totals_in_summary") != Some(&serde_json::Value::Bool(true)) {
                    return Err(invalid("expected standalone stream header"));
                }
            } else {
                let row: Row = serde_json::from_slice(&line)?;
                match row.record_type {
                    "symbol" | "file" | "external" => {
                        let v = index.intern(&row.id)? as usize;
                        if index.nodes[v] != 0 {
                            return Err(invalid("duplicate graph ID"));
                        }
                        index.nodes[v] = index.bytes;
                        declared += usize::from(row.record_type != "external");
                    }
                    "relation" => {
                        let src = index.intern(&row.from_id)?;
                        let dst = index.intern(&row.to_id)?;
                        let bit = if let Some(&mask) = index.types.get(row.kind.as_ref()) {
                            mask
                        } else {
                            if row.kind.is_empty() || index.types.len() >= 32 {
                                return Err(invalid("invalid relation kind or too many kinds"));
                            }
                            let mask = 1u32 << index.types.len();
                            index.types.insert(row.kind.into(), mask);
                            mask
                        };
                        if index.edges.len() >= u32::MAX as usize / 4 {
                            return Err(invalid("too many edges"));
                        }
                        index.edges.push(([src, dst, bit], index.bytes));
                    }
                    "summary" => {
                        let s = row.stats.ok_or_else(|| invalid("summary needs stats"))?;
                        if s.files.checked_add(s.symbols) != Some(declared)
                            || s.relations != index.edges.len()
                            || index.nodes.contains(&0)
                        {
                            return Err(invalid("incomplete graph or count mismatch"));
                        }
                        done = true;
                    }
                    _ => return Err(invalid("unknown record type")),
                }
            }
            copy.write_all(&line)?;
            index.bytes += line.len() as u64;
            line.clear();
        }
        if !done {
            return Err(invalid("stream ended before summary"));
        }
        copy.flush()?;
        Ok(index)
    }

    fn keys(&self, file: &mut File) -> io::Result<()> {
        let mut out = BufWriter::with_capacity(256 << 10, file);
        out.write_all(&self.header)?;
        // Preserve first-use ordinals, including forward references. The
        // sorted dictionary lets a delta merge two streams in bounded space.
        let mut tags = vec![""; self.types.len()];
        for (key, &mask) in &self.types {
            tags[mask.trailing_zeros() as usize] = key;
        }
        serde_json::to_writer(&mut out, &tags)?;
        out.write_all(b"\n")?;
        let mut nodes: Vec<_> = self.ids.iter().map(|(k, &v)| (k.as_ref(), v)).collect();
        nodes.sort_unstable();
        for pair in nodes {
            serde_json::to_writer(&mut out, &pair)?;
            out.write_all(b"\n")?;
        }
        out.flush()
    }

    fn write(self, mut out: impl Write) -> io::Result<()> {
        drop(self.ids);
        let mut word = |v: u32| out.write_all(&v.to_le_bytes());
        word(self.nodes.len() as u32)?;
        word(self.edges.len() as u32)?;
        word(self.bytes as u32)?;
        word(self.types.len() as u32)?;
        for &v in &self.nodes {
            word(v as u32)?;
        }
        for &([a, b, mask], offset) in &self.edges {
            for v in [a, b, mask, offset as u32] {
                word(v)?;
            }
        }
        if self.bytes > u32::MAX as u64 {
            word((self.bytes >> 32) as u32)?;
            for &v in &self.nodes {
                word((v >> 32) as u32)?;
            }
            for &(_, offset) in &self.edges {
                word((offset >> 32) as u32)?;
            }
        }
        out.flush()
    }
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    if !(2..=3).contains(&args.len()) {
        return Err(invalid(
            "usage: resident_index OUTPUT.idx [OUTPUT.keys] < input.ndjson > retained.ndjson",
        ));
    }
    let mut options = OpenOptions::new();
    options.create_new(true).write(true).read(args.len() == 3);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut dest = options.open(&args[1])?;
    let mut keys = None;
    let result = Index::consume(
        BufReader::with_capacity(256 << 10, io::stdin().lock()),
        BufWriter::with_capacity(256 << 10, io::stdout().lock()),
    )
    .and_then(|index| {
        if let Some(path) = args.get(2) {
            keys = Some(options.open(path)?);
        }
        if let Some(file) = &mut keys {
            index.keys(file)?;
        }
        index.write(BufWriter::with_capacity(256 << 10, &mut dest))?;
        if let Some(file) = &mut keys {
            let size = file.metadata()?.len();
            let digest = checksum::checksum(&mut dest, file, size)?;
            file.write_all(&digest)?;
        }
        Ok(())
    });
    if result.is_err() {
        let _ = fs::remove_file(&args[1]);
        if keys.is_some() {
            let _ = fs::remove_file(&args[2]);
        }
    }
    result
}
