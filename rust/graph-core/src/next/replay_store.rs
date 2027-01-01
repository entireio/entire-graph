//! Bounded scratch for optional facts, sketches and ordered relation passes.
//! No path from the request is opened. One private file per invocation.
use super::{Pass, Resolution};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

#[derive(Default, Debug)]
struct Store {
    file: Option<File>,
    unavailable: bool,
    end: u64,
    failed: bool,
}

#[derive(Debug)]
pub(crate) struct Span {
    store: ReplayStore,
    start: u64,
    size: usize,
    digest: [u8; 32],
}

impl Span {
    pub(crate) fn read(&self) -> io::Result<Vec<u8>> {
        let mut store = self.store.lock()?;
        let mut bytes = vec![0; self.size];
        let file = store
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("missing scratch"))?;
        let read = file
            .seek(SeekFrom::Start(self.start))
            .and_then(|_| file.read_exact(&mut bytes));
        if read.is_ok() && Sha256::digest(&bytes).as_slice() == self.digest {
            return Ok(bytes);
        }
        // A previously accepted pass cannot be silently replaced with an
        // empty one. Fail before the provider sends the final success frame.
        store.failed = true;
        Err(io::Error::other("damaged resolution scratch"))
    }

    pub(super) fn load<T: serde::de::DeserializeOwned>(&self) -> io::Result<T> {
        serde_json::from_slice(&self.read()?).map_err(|e| {
            if let Ok(mut store) = self.store.lock() {
                store.failed = true;
            }
            e.into()
        })
    }
}

#[derive(Clone, Default, Debug)]
pub(crate) struct ReplayStore(Arc<Mutex<Store>>);

impl ReplayStore {
    fn lock(&self) -> io::Result<std::sync::MutexGuard<'_, Store>> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("resolution scratch failed"))
    }

    pub(crate) fn save(&self, data: &[u8]) -> io::Result<Span> {
        let digest = Sha256::digest(data).into();
        let mut dst = self.lock()?;
        let start = dst.end;
        if dst.unavailable || data.len() as u64 > (192 << 20) - start {
            return Err(io::Error::other("no resolution scratch"));
        }
        if dst.file.is_none() {
            dst.unavailable = true;
            dst.file = Some(scratch()?);
            dst.unavailable = false;
        }
        let file = dst
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("no resolution scratch"))?;
        file.seek(SeekFrom::Start(start))?;
        file.write_all(data)?;
        dst.end += data.len() as u64;
        Ok(Span {
            store: self.clone(),
            start,
            size: data.len(),
            digest,
        })
    }

    pub(super) fn save_pass(&self, pass: &mut Pass) -> io::Result<()> {
        if !pass.records.is_empty() {
            *pass = Pass {
                spill: Some(Box::new(self.save(&serde_json::to_vec(&*pass)?)?)),
                ..Default::default()
            };
        }
        Ok(())
    }

    pub(crate) fn spill(&self, state: &mut Resolution) -> io::Result<()> {
        state.sketches.spill(self)?;
        for pass in &mut state.passes {
            self.save_pass(
                pass.get_mut()
                    .map_err(|_| io::Error::other("invalid pass"))?,
            )?;
        }
        Ok(())
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        if self.lock()?.failed {
            return Err(io::Error::other("could not restore a cached relation pass"));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) enum Frame {
    Memory(Vec<u8>),
    Disk(Span),
}
impl Frame {
    pub(crate) fn bytes(self) -> io::Result<Vec<u8>> {
        match self {
            Self::Memory(bytes) => Ok(bytes),
            Self::Disk(span) => span.read(),
        }
    }
}

type Entries = Vec<(String, Vec<u64>)>;
#[derive(Debug, Default, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct Sketches {
    pub(crate) items: Entries,
    #[serde(skip)]
    saved: Option<Box<Span>>,
}

impl Sketches {
    pub(super) fn spill(&mut self, store: &ReplayStore) -> io::Result<()> {
        if !self.items.is_empty() {
            self.saved = Some(Box::new(store.save(&serde_json::to_vec(&self.items)?)?));
            self.items = Vec::new();
        }
        Ok(())
    }
    pub(crate) fn read(&self) -> io::Result<std::borrow::Cow<'_, Entries>> {
        match &self.saved {
            Some(span) => Ok(std::borrow::Cow::Owned(span.load()?)),
            None => Ok(std::borrow::Cow::Borrowed(&self.items)),
        }
    }
}
impl serde::Serialize for Sketches {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        self.read()
            .map_err(serde::ser::Error::custom)?
            .serialize(ser)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interleaved_reads_keep_offsets_and_damage_aborts_completion() {
        let store = ReplayStore::default();
        let a = store.save(b"one").unwrap();
        let b = store.save(b"two").unwrap();
        assert_eq!(a.read().unwrap(), b"one");
        let c = store.save(b"three").unwrap();
        assert_eq!(b.read().unwrap(), b"two");
        assert_eq!(c.read().unwrap(), b"three");
        store.check().unwrap();
        store
            .lock()
            .unwrap()
            .file
            .as_mut()
            .unwrap()
            .set_len(1)
            .unwrap();
        assert!(a.read().is_err());
        assert!(store.check().is_err());
    }
}

#[cfg(any(unix, windows))]
fn scratch() -> io::Result<File> {
    use std::fs::OpenOptions;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_DELETE_ON_CLOSE. No other process may open this file.
        options.share_mode(0).custom_flags(0x04000000);
    }
    let dir = std::env::temp_dir();
    for _ in 0..8 {
        use std::hash::{BuildHasher, RandomState};
        let nonce = RandomState::new().hash_one(std::process::id());
        let path = dir.join(format!("entire-graph-{nonce:016x}"));
        match options.open(&path) {
            Ok(file) => {
                #[cfg(unix)]
                std::fs::remove_file(path)?;
                return Ok(file);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("cannot open resolution scratch"))
}

#[cfg(not(any(unix, windows)))]
fn scratch() -> io::Result<File> {
    Err(io::Error::other("no resolution scratch"))
}
