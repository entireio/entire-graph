use super::{owners, Sketches};

#[test]
fn member_resolution_honors_winning_scope_and_ambiguity() {
    if !crate::next::gpu::enabled() {
        return;
    }
    let ranges = [[0, 1], [1, 3], [3, 6], [0, 0]];
    let sites = [[9, 0], [1, 1], [2, 2], [1, 1], [1, 1], [4, 1]];
    let queries = [
        [0, 1, 1, 0], // Unique global candidate.
        [1, 1, 1, 0], // Same file.
        [1, 9, 1, 0], // Only sibling.
        [1, 9, 9, 0], // No sibling.
        [2, 1, 1, 0], // Duplicate in same file.
        [2, 8, 1, 0], // Ambiguous siblings.
        [2, 4, 1, 0], // Local beats ambiguous siblings.
        [3, 9, 0, 0], // Absent.
    ];
    assert_eq!(
        owners(&ranges, &sites, &queries).unwrap(),
        [1, 2, 2, 0, 0, 0, 6, 0]
    );
    assert!(owners(&ranges, &sites, &[[4, 0, 0, 0]]).is_none());
    assert!(owners(&ranges, &sites[..5], &queries).is_none());
}

#[test]
fn sketch_join_preserves_collisions_duplicates_and_exact_scores() {
    if !crate::next::gpu::enabled() {
        return;
    }
    // Exercise the automatic path, one lane past a block boundary. Band zero
    // is identical across every row and must reach Rust's >64 group check.
    let count: usize = 32_769;
    let mut rng = 41u64;
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        let row = std::array::from_fn(|j| {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            if j < 4 || j < i % 65 {
                0
            } else {
                rng
            }
        });
        rows.push(row);
    }
    rows[0] = [0; 64];
    let table = Sketches::new(&rows).expect("Metal signature dispatch failed");
    let mut extra = 0;
    for band in 0..16 {
        let mut keys = Vec::with_capacity(count);
        let mut counts = std::collections::HashMap::new();
        for row in &rows {
            let key = row[band * 4..band * 4 + 4]
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .fold(14695981039346656037u64, |h, b| {
                    (h ^ b as u64).wrapping_mul(1099511628211)
                });
            *counts.entry(key).or_insert(0usize) += 1;
            keys.push(key);
        }
        let mut seen = vec![false; count];
        for (hash, ordinal) in table.candidates(band) {
            assert!(!seen[ordinal]);
            seen[ordinal] = true;
            assert_eq!(keys[ordinal], hash);
            extra += usize::from(counts[&hash] == 1);
        }
        for (i, key) in keys.iter().enumerate() {
            assert!(counts[key] == 1 || seen[i]);
        }
        if band == 0 {
            assert!(seen.iter().all(|&v| v));
        }
    }
    assert!(
        extra > 0,
        "test must exercise conservative bitset collisions"
    );
    let pairs: Vec<_> = (0..count).map(|i| (0, i)).collect();
    let scores = table.score(&pairs).expect("Metal score dispatch failed");
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(
            usize::from(scores[i]),
            row.iter().filter(|&&v| v == 0).count()
        );
    }
}
