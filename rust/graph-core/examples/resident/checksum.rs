// Bind the optional key dictionary to the corresponding immutable numeric index.
// Read bounded blocks so verification never needs a second in-memory index.
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Seek};

pub fn checksum(index: &mut File, keys: &mut File, key_bytes: u64) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(b"graph-resident-keys-v1");
    hash.update(key_bytes.to_le_bytes());
    let mut buf = vec![0; 256 << 10];
    let index_bytes = index.metadata()?.len();
    for (input, size) in [(index, index_bytes), (keys, key_bytes)] {
        input.rewind()?;
        let mut data = input.take(size);
        while data.limit() > 0 {
            let n = data.read(&mut buf)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated projection",
                ));
            }
            hash.update(&buf[..n]);
        }
    }
    Ok(hash.finalize().into())
}
