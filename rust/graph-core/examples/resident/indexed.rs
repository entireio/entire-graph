//! Merge sorted exact ID dictionaries without retaining their text. Assign any
//! new ordinals in first-use order, independent of dictionary sort order.
use super::{checksum, invalid, Header, Intern, BUFFER, MAX_EDGES, MAX_NODES};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, Take};
use std::path::Path;

struct Source {
    head: Header,
    keys: BufReader<Take<File>>,
    index: BufReader<File>,
    tags: Vec<u32>,
    seen: Vec<bool>,
    edges: usize,
    line: Vec<u8>,
    key: String,
    slot: usize,
}

fn word(row: &[u8; 16], i: usize) -> u32 {
    u32::from_le_bytes(row[i..i + 4].try_into().unwrap())
}

impl Source {
    fn open(dir: &Path, types: &mut Intern) -> io::Result<Self> {
        let mut file = File::open(dir.join("graph.idx"))?;
        let mut dict = File::open(dir.join("graph.keys"))?;
        let size = dict
            .metadata()?
            .len()
            .checked_sub(32)
            .ok_or_else(|| invalid("short dictionary"))?;
        let hash = checksum::checksum(&mut file, &mut dict, size)?;
        let mut trailer = [0; 32];
        dict.read_exact(&mut trailer)?;
        if hash != trailer {
            return Err(invalid("dictionary or numeric index checksum mismatch"));
        }
        file.rewind()?;
        dict.rewind()?;
        let mut keys = BufReader::with_capacity(BUFFER, dict.take(size));
        let mut index = BufReader::with_capacity(BUFFER, file);
        let mut line = Vec::new();
        keys.read_until(b'\n', &mut line)?;
        let head: Header = serde_json::from_slice(&line)?;
        let mut prefix = [0; 16];
        index.read_exact(&mut prefix)?;
        let n = word(&prefix, 0) as usize;
        let edges = word(&prefix, 4) as usize;
        let t = word(&prefix, 12) as usize;
        if !head.totals_in_summary
            || n > MAX_NODES
            || edges > MAX_EDGES
            || t > 32
            || n as u64 > size / 3
        {
            return Err(invalid("invalid graph dimensions"));
        }
        let bytes = index.get_ref().metadata()?.len();
        let low = 16 + n as u64 * 4 + edges as u64 * 16;
        if bytes != low && bytes != low + 4 * (1 + n as u64 + edges as u64) {
            return Err(invalid("invalid graph length"));
        }
        // Skip node offsets. Optional high words follow the edge array.
        index.seek_relative((4 * n) as i64)?;
        line.clear();
        keys.read_until(b'\n', &mut line)?;
        let names: Vec<String> = serde_json::from_slice(&line)?;
        if names.len() != t {
            return Err(invalid("wrong relation type count"));
        }
        let mut tags = Vec::with_capacity(t);
        for name in names {
            let tag = types.tag(&name)?;
            if tags.contains(&tag) {
                return Err(invalid("duplicate relation type"));
            }
            tags.push(tag);
        }
        Ok(Self {
            head,
            keys,
            index,
            tags,
            seen: vec![false; n],
            edges,
            line,
            key: String::new(),
            slot: 0,
        })
    }

    fn next(&mut self) -> io::Result<bool> {
        self.line.clear();
        if self.keys.read_until(b'\n', &mut self.line)? == 0 {
            if self.seen.contains(&false) {
                return Err(invalid("missing key"));
            }
            return Ok(false);
        }
        let (key, slot): (String, usize) = serde_json::from_slice(&self.line)?;
        if key <= self.key || slot >= self.seen.len() || self.seen[slot] {
            return Err(invalid("invalid key order or ordinal"));
        }
        self.seen[slot] = true;
        self.key = key;
        self.slot = slot;
        Ok(true)
    }

    fn edges(mut self, remap: Option<&[u32]>) -> io::Result<Vec<u64>> {
        let mut edges = Vec::with_capacity(self.edges);
        let mut row = [0; 16];
        for _ in 0..self.edges {
            self.index.read_exact(&mut row)?;
            let a = word(&row, 0) as usize;
            let b = word(&row, 4) as usize;
            let mask = word(&row, 8);
            let bit = mask.trailing_zeros() as usize;
            if a >= self.seen.len()
                || b >= self.seen.len()
                || !mask.is_power_of_two()
                || bit >= self.tags.len()
            {
                return Err(invalid("invalid typed edge"));
            }
            let node = |v: usize| remap.map_or(v as u32, |m| m[v]);
            edges.push((u64::from(node(a)) << 32) | u64::from((self.tags[bit] << 27) | node(b)));
        }
        Ok(edges)
    }
}

pub fn pair(base: &Path, edit: &Path) -> io::Result<(usize, Vec<u64>, Vec<u64>)> {
    let mut types = Intern::default();
    let mut old = Source::open(base, &mut types)?;
    let mut new = Source::open(edit, &mut types)?;
    if old.head != new.head {
        return Err(invalid("incompatible snapshot headers"));
    }
    let mut union = old.seen.len();
    let mut remap = vec![u32::MAX; new.seen.len()];
    let mut active = old.next()?;
    while new.next()? {
        while active && old.key < new.key {
            active = old.next()?;
        }
        if active && old.key == new.key {
            remap[new.slot] = old.slot as u32;
        }
    }
    // Validate the tail even if the edited graph removed those nodes.
    while active {
        active = old.next()?;
    }
    for entry in &mut remap {
        if *entry == u32::MAX {
            if union == MAX_NODES {
                return Err(invalid("too many nodes"));
            }
            *entry = union as u32;
            union += 1;
        }
    }
    Ok((union, old.edges(None)?, new.edges(Some(&remap))?))
}
