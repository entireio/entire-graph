//! Generate a typed session patch from two standalone graph streams.
//! resident_delta BASE.ndjson < NEW.ndjson > edit.delta
//! Only emit output after validating both streams and checking patch limits.
//! resident_delta --indexed BASE_DIR NEW_DIR > edit.delta
#[path = "resident/checksum.rs"]
mod checksum;
#[path = "resident/indexed.rs"]
mod indexed;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

const MAX_NODES: usize = 1 << 27;
const MAX_EDGES: usize = (1 << 30) - 1;
const MAX_CHANGES: usize = 131072;
const BUFFER: usize = 256 << 10;

#[derive(Deserialize, PartialEq)]
struct Header {
    provider: String,
    schema_version: String,
    repo_key: String,
    identity_revision: String,
    profile: String,
    totals_in_summary: bool,
}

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

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

// Keep the complete stable key. Equal hashes alone never imply equal nodes.
// Old ordinals remain stable. Forward references reserve a slot on first use.
#[derive(Default)]
struct Intern {
    ids: HashMap<Box<str>, u32>,
    types: HashMap<Box<str>, u32>,
    flags: Vec<u8>,
}

impl Intern {
    fn node(&mut self, key: &str) -> io::Result<u32> {
        if let Some(&i) = self.ids.get(key) {
            self.flags[i as usize] |= 1;
            return Ok(i);
        }
        if key.is_empty() || self.ids.len() >= MAX_NODES {
            return Err(invalid("empty node ID or too many nodes"));
        }
        let i = self.ids.len() as u32;
        self.ids.insert(key.into(), i);
        self.flags.push(1);
        Ok(i)
    }

    fn tag(&mut self, key: &str) -> io::Result<u32> {
        if let Some(&i) = self.types.get(key) {
            return Ok(i);
        }
        if key.is_empty() || self.types.len() >= 32 {
            return Err(invalid("empty relation type or too many relation types"));
        }
        let i = self.types.len() as u32;
        self.types.insert(key.into(), i);
        Ok(i)
    }

    fn read(
        &mut self,
        mut input: impl BufRead,
        base: Option<&Header>,
        capacity: usize,
    ) -> io::Result<(Header, Vec<u64>)> {
        let mut line = Vec::new();
        input.read_until(b'\n', &mut line)?;
        let header: Header = serde_json::from_slice(&line)?;
        if !header.totals_in_summary || base.is_some_and(|b| *b != header) {
            return Err(invalid("incompatible snapshot headers"));
        }
        self.flags.fill(0);
        let mut edges = Vec::with_capacity(capacity);
        let (mut files, mut symbols) = (0, 0);
        let mut done = false;
        loop {
            line.clear();
            if input.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            if done {
                return Err(invalid("trailing data after summary"));
            }
            let row: Row = serde_json::from_slice(&line)?;
            match row.record_type {
                "file" | "symbol" | "external" => {
                    let slot = self.node(&row.id)? as usize;
                    if self.flags[slot] & 2 != 0 {
                        return Err(invalid("duplicate node"));
                    }
                    self.flags[slot] |= 2;
                    files += usize::from(row.record_type == "file");
                    symbols += usize::from(row.record_type == "symbol");
                }
                "relation" => {
                    if edges.len() >= MAX_EDGES {
                        return Err(invalid("too many relations"));
                    }
                    let source = self.node(&row.from_id)?;
                    let target = self.node(&row.to_id)?;
                    let tag = self.tag(&row.kind)?;
                    // Numeric order is source, type, target, matching delta.py.
                    edges.push((u64::from(source) << 32) | u64::from((tag << 27) | target));
                }
                "summary" => {
                    let s = row.stats.ok_or_else(|| invalid("missing stats"))?;
                    if s.files != files
                        || s.symbols != symbols
                        || s.relations != edges.len()
                        || self.flags.contains(&1)
                    {
                        return Err(invalid("missing endpoint or wrong snapshot totals"));
                    }
                    done = true;
                }
                _ => return Err(invalid("unknown record type")),
            }
        }
        if !done {
            return Err(invalid("missing summary"));
        }
        Ok((header, edges))
    }
}

// Consume equal occurrences in lockstep. An excess run on either side
// contributes exactly one signed delta, including duplicate edges and loops.
fn changes(mut old: &[u64], mut new: &[u64]) -> io::Result<Vec<(u64, i32)>> {
    let mut edits = Vec::new();
    let mut total = old.len();
    while !old.is_empty() || !new.is_empty() {
        let a = old.first().copied().unwrap_or(u64::MAX);
        let b = new.first().copied().unwrap_or(u64::MAX);
        if a == b {
            old = &old[1..];
            new = &new[1..];
            continue;
        }
        if edits.len() >= MAX_CHANGES {
            return Err(invalid("patch exceeds dirty key limit"));
        }
        if a < b {
            let count = old.partition_point(|&v| v == a);
            old = &old[count..];
            edits.push((a, -(count as i32)));
        } else {
            let count = new.partition_point(|&v| v == b);
            new = &new[count..];
            total += count;
            if total > MAX_EDGES {
                return Err(invalid("patch exceeds session capacity"));
            }
            edits.push((b, count as i32));
        }
    }
    Ok(edits)
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    let (union, mut old, mut new) = if args.len() == 4 && args[1] == "--indexed" {
        indexed::pair(Path::new(&args[2]), Path::new(&args[3]))?
    } else if args.len() == 2 {
        let mut ids = Intern::default();
        let file = BufReader::with_capacity(BUFFER, File::open(&args[1])?);
        let (head, old) = ids.read(file, None, 0)?;
        let input = BufReader::with_capacity(BUFFER, io::stdin().lock());
        let (_, new) = ids.read(input, Some(&head), old.len())?;
        (ids.ids.len(), old, new)
    } else {
        return Err(invalid("usage: resident_delta BASE.ndjson < NEW.ndjson | resident_delta --indexed BASE_DIR NEW_DIR"));
    };
    old.sort_unstable();
    new.sort_unstable();
    let edits = changes(&old, &new)?;
    let mut out = BufWriter::new(io::stdout().lock());
    writeln!(out, "{union}")?;
    for (key, delta) in edits {
        let source = key >> 32;
        let target = key & (MAX_NODES - 1) as u64;
        let mask = 1u32 << ((key >> 27) & 31);
        writeln!(out, "{source} {target} {mask} {delta}")?;
    }
    out.flush()
}
