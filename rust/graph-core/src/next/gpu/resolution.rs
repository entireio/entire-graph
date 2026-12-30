//! Exact integer joins. A failed device call leaves the CPU resolver in charge.
#[cfg(metal_gpu)]
unsafe extern "C" {
    fn graph_member_owners(
        ranges: *const [u32; 2],
        buckets: usize,
        types: *const [u32; 2],
        ntypes: usize,
        queries: *const [u32; 4],
        n: u32,
        dest: *mut u32,
    ) -> bool;
}

#[cfg(metal_gpu)]
pub(crate) fn owners(
    ranges: &[[u32; 2]],
    types: &[[u32; 2]],
    queries: &[[u32; 4]],
) -> Option<Vec<u32>> {
    if queries.iter().any(|q| q[0] as usize >= ranges.len())
        || ranges
            .iter()
            .any(|r| r[0] > r[1] || r[1] as usize > types.len())
    {
        return None;
    }
    let count = queries.len().try_into().ok()?;
    let mut answers = vec![0; queries.len()];
    // SAFETY: the synchronous native call copies all three slices, then writes
    // exactly one u32 to the distinct initialized result per query.
    let ok = unsafe {
        graph_member_owners(
            ranges.as_ptr(),
            ranges.len(),
            types.as_ptr(),
            types.len(),
            queries.as_ptr(),
            count,
            answers.as_mut_ptr(),
        )
    };
    if !ok || answers.iter().any(|&id| id as usize > types.len()) {
        return None;
    }
    super::record_resolve(queries.len());
    Some(answers)
}

#[cfg(metal_gpu)]
mod sketches {
    use std::{ffi::c_void, ptr::NonNull};

    unsafe extern "C" {
        fn graph_sketch_bands(
            sigs: *const [u64; 64],
            count: u32,
            keys: *mut u64,
            matches: *mut u32,
            words: u32,
        ) -> *mut c_void;
        fn graph_sketch_scores(
            handle: *mut c_void,
            pairs: *const [u32; 2],
            n: u32,
            scores: *mut u8,
        ) -> bool;
        fn graph_release_sketches(handle: *mut c_void);
    }

    pub(crate) struct Sketches {
        handle: NonNull<c_void>,
        keys: Vec<u64>,
        matches: Vec<u32>,
        count: usize,
    }

    impl Sketches {
        pub(crate) fn new(signatures: &[[u64; 64]]) -> Option<Self> {
            let count = signatures.len();
            // The Metal byte offsets are u32. Bound peak scratch separately.
            if !crate::next::gpu::select(count, 32_768) || count > 1_048_576 {
                return None;
            }
            let mut keys = vec![0; count * 16];
            // At least eight bits per signature in each independent band.
            let words = count.div_ceil(4).next_power_of_two();
            let mut matches = vec![0; words * 16];
            // SAFETY: one key per signature per band. Metal copies signatures
            // synchronously and returns an owning reference to the private table.
            let handle = NonNull::new(unsafe {
                graph_sketch_bands(
                    signatures.as_ptr(),
                    count as u32,
                    keys.as_mut_ptr(),
                    matches.as_mut_ptr(),
                    words as u32,
                )
            })?;
            crate::next::gpu::record_resolve(keys.len());
            Some(Self {
                handle,
                keys,
                matches,
                count,
            })
        }

        // Two keys colliding in the bitset are harmless. Only a bit set
        // by exactly one signature can exclude its bucket from sorting.
        pub(crate) fn candidates(&self, number: usize) -> impl Iterator<Item = (u64, usize)> + '_ {
            let words = self.matches.len() / 16;
            let bits = &self.matches[number * words..(number + 1) * words];
            self.keys[number * self.count..(number + 1) * self.count]
                .iter()
                .enumerate()
                .filter_map(move |(i, &key)| {
                    let word = (key as usize >> 5) & (words - 1);
                    (bits[word] & (1u32 << (key & 31)) != 0).then_some((key, i))
                })
        }

        pub(crate) fn score(mut self, pairs: &[(usize, usize)]) -> Option<Vec<u8>> {
            // Release the band-major host copy before packing candidate ordinals.
            drop(std::mem::take(&mut self.keys));
            drop(std::mem::take(&mut self.matches));
            if !crate::next::gpu::select(pairs.len(), 8192) {
                return None;
            }
            let n = pairs.len().try_into().ok()?;
            let mut packed = Vec::with_capacity(pairs.len());
            for &(a, b) in pairs {
                if a >= self.count || b >= self.count {
                    return None;
                }
                packed.push([a as u32, b as u32]);
            }
            let mut out = vec![0; pairs.len()];
            // SAFETY: checked indices into the live private signature table.
            // Exactly n bytes are written before the call returns.
            let ok = unsafe {
                graph_sketch_scores(self.handle.as_ptr(), packed.as_ptr(), n, out.as_mut_ptr())
            };
            if !ok || out.iter().any(|&count| count > 64) {
                return None;
            }
            crate::next::gpu::record_resolve(pairs.len());
            Some(out)
        }
    }
    impl Drop for Sketches {
        fn drop(&mut self) {
            // SAFETY: only the successful constructor creates this owning reference.
            unsafe { graph_release_sketches(self.handle.as_ptr()) }
        }
    }
}

#[cfg(metal_gpu)]
pub(crate) use sketches::Sketches;

#[cfg(all(test, metal_gpu))]
#[path = "resolution_tests.rs"]
mod tests;
