//! Typed standalone output. Publish the same numeric topology as resident_index
//! without a second parser, pipe or copy of the entire rich stream.
use crate::model::Relation;
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{self, BufWriter, Write},
    path::Path,
};

fn bad(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}
#[derive(Default)]
struct Keys {
    bytes: Vec<u8>,
    offsets: Vec<u32>,
}
impl Keys {
    fn push(&mut self, id: &str) -> io::Result<u32> {
        if id.is_empty() {
            return Err(bad("empty node ID"));
        }
        if self.offsets.is_empty() {
            self.offsets.push(0);
        }
        let i = (self.offsets.len() - 1) as u32;
        self.bytes.extend_from_slice(id.as_bytes());
        self.offsets.push(
            self.bytes
                .len()
                .try_into()
                .map_err(|_| bad("node dictionary exceeds 4 GiB"))?,
        );
        Ok(i)
    }
    fn count(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }
    fn get(&self, i: usize) -> &[u8] {
        &self.bytes[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }
}

// One contiguous ID arena plus a compact open-addressed ordinal table.
// The hash selects a starting slot. Verify every ID byte before accepting.
#[derive(Default)]
struct Dictionary {
    names: Keys,
    slots: Vec<u32>,
    hash: std::collections::hash_map::RandomState,
}
impl Dictionary {
    fn slot(&self, id: &[u8]) -> usize {
        use std::hash::BuildHasher;
        let mask = self.slots.len() - 1;
        let mut pos = self.hash.hash_one(id) as usize & mask;
        loop {
            let ordinal = self.slots[pos];
            if ordinal == u32::MAX || self.names.get(ordinal as usize) == id {
                return pos;
            }
            pos = (pos + 1) & mask;
        }
    }
    fn install(&mut self) -> io::Result<()> {
        let n = self.names.count();
        self.slots = vec![u32::MAX; (n + n / 2 + 1).next_power_of_two()];
        for i in 0..n {
            let slot = self.slot(self.names.get(i));
            if self.slots[slot] != u32::MAX {
                return Err(bad("duplicate node ID"));
            }
            self.slots[slot] = i as u32;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Projection {
    dictionary: Dictionary,
    nodes: Vec<u64>,
    external: HashMap<Box<str>, u32>,
    kinds: HashMap<Box<str>, u32>,
    edges: Vec<[u32; 4]>,
    high: Vec<u32>,
}
impl Projection {
    pub(super) fn node(&mut self, id: &str, position: u64) -> io::Result<()> {
        if self.nodes.len() >= 1 << 27 {
            return Err(bad("too many resident nodes"));
        }
        self.dictionary.names.push(id)?;
        self.nodes.push(position);
        Ok(())
    }
    pub(super) fn install(&mut self) -> io::Result<()> {
        self.dictionary.install()
    }
    pub(super) fn relation(&mut self, r: &Relation, position: u64) -> io::Result<()> {
        let row = self.edges.len();
        if row >= u32::MAX as usize / 4 {
            return Err(bad("too many resident edges"));
        }
        let mask = if let Some(m) = self.kinds.get(r.kind.as_str()) {
            *m
        } else {
            if r.kind.is_empty() || self.kinds.len() >= 32 {
                return Err(bad("unsupported resident relation kind"));
            }
            let m = 1u32 << self.kinds.len();
            self.kinds.insert(r.kind.as_str().into(), m);
            m
        };
        let mut edge = [0, 0, mask, position as u32];
        for (side, id) in [r.from_id.as_str(), r.to_id.as_str()]
            .into_iter()
            .enumerate()
        {
            if id.starts_with("external:") {
                edge[side] = if let Some(n) = self.external.get(id) {
                    *n
                } else {
                    let n = self.nodes.len() as u32;
                    if n >= 1 << 27 {
                        return Err(bad("too many resident nodes"));
                    }
                    self.external.insert(id.into(), n);
                    self.nodes.push(0);
                    n
                };
            } else {
                let slot = self.dictionary.slot(id.as_bytes());
                let ordinal = self.dictionary.slots[slot];
                if ordinal == u32::MAX {
                    return Err(bad("unknown resident ID"));
                }
                edge[side] = ordinal;
            }
        }
        self.edges.push(edge);
        if position > u32::MAX as u64 {
            self.high.push((position >> 32) as u32);
        }
        Ok(())
    }
    pub(super) fn complete(&mut self) {
        self.dictionary = Dictionary::default();
    }
    pub(super) fn external(&mut self, id: &str, position: u64) -> io::Result<()> {
        let n = self
            .external
            .remove(id)
            .ok_or_else(|| bad("unknown resident external"))?;
        self.nodes[n as usize] = position;
        Ok(())
    }
    pub(super) fn finish(self, bytes: u64, path: &Path) -> io::Result<()> {
        if !self.external.is_empty() || self.nodes.contains(&0) {
            return Err(bad("unpublished resident vertex"));
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let dest = options.open(path)?;
        let result = self.write(bytes, BufWriter::with_capacity(256 << 10, dest));
        if result.is_err() {
            let _ = std::fs::remove_file(path);
        }
        result
    }
    fn write(self, bytes: u64, mut out: BufWriter<File>) -> io::Result<()> {
        let mut word = |x: u32| out.write_all(&x.to_le_bytes());
        for v in [
            self.nodes.len() as u32,
            self.edges.len() as u32,
            bytes as u32,
            self.kinds.len() as u32,
        ] {
            word(v)?;
        }
        for &v in &self.nodes {
            word(v as u32)?;
        }
        for row in &self.edges {
            for &v in row {
                word(v)?;
            }
        }
        if bytes > u32::MAX as u64 {
            word((bytes >> 32) as u32)?;
            for &v in &self.nodes {
                word((v >> 32) as u32)?;
            }
            for _ in self.high.len()..self.edges.len() {
                word(0)?;
            }
            for v in self.high {
                word(v)?;
            }
        }
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_offsets_cross_four_gib_without_a_large_file() {
        let mut index = Projection::default();
        index.node("caller", 10).unwrap();
        index.install().unwrap();
        let relation = Relation {
            kind: "CALLS".into(),
            from_id: "caller".into(),
            to_id: "external:callee".into(),
            ..Default::default()
        };
        let boundary = 1u64 << 32;
        index.relation(&relation, boundary - 1).unwrap();
        index.relation(&relation, boundary + 7).unwrap();
        index.complete();
        index
            .external("external:callee", boundary * 2 + 20)
            .unwrap();
        let path = std::env::temp_dir().join(format!("graph-offsets-{}", std::process::id()));
        index.finish(boundary * 2 + 30, &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let words: Vec<_> = bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(&words[..4], &[2, 2, 30, 1]);
        assert_eq!(&words[4..6], &[10, 20]);
        assert_eq!(&words[6..14], &[0, 1, 1, u32::MAX, 0, 1, 1, 7]);
        assert_eq!(&words[14..], &[2, 0, 2, 0, 1]);
    }
}
