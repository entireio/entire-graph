//! Metal-backed checks for the two barriers that can silently change a
//! token stream: shard transitions within a file and arena reuse across files.
use super::{job, test_tokens, Batch, File, MAX_FILE};

fn source(language: &str, text: &str) -> File {
    File {
        language: language.into(),
        content: text.as_bytes().to_vec(),
        ..File::default()
    }
}

#[test]
fn metal_kernel_exact_shard_boundary_spans() {
    if !crate::next::gpu::available() {
        return;
    }
    // Each lane owns physical lines starting in 128 bytes. Its neighbors
    // can begin inside a block comment or multiline raw string. 16 KiB also
    // crosses a whole group iteration and requires persistent lexical state.
    for boundary in [127, 128, 129, 16383, 16384, 16385] {
        for (language, literal, kind) in [
            ("C", "/*\n)}] # \"\n*/", 6),
            ("Go", "`\n)}] // /*\n`", 3),
            ("TypeScript", "`\n)}] // /*\n`", 3),
        ] {
            let mut text = String::from("(\n");
            text.push_str(&" ".repeat(boundary - text.len()));
            text.push_str(literal);
            text.push_str("\n[2]\n)");
            let tokens = test_tokens(&source(language, &text)).expect("valid structure");
            let end = boundary + literal.len();
            let expected = [
                (0, 1, 4, 5),
                (boundary, end, kind, u32::MAX),
                (end + 1, end + 2, 4, 4),
                (end + 2, end + 3, 2, u32::MAX),
                (end + 3, end + 4, 4, 2),
                (end + 5, end + 6, 4, 0),
            ];
            assert_eq!(tokens.len(), expected.len());
            for (token, (start, end, kind, mate)) in tokens.iter().zip(expected) {
                assert_eq!(
                    (
                        token.start as usize,
                        token.end as usize,
                        token.kind,
                        token.mate,
                        token.tag
                    ),
                    (start, end, kind, mate, 0),
                    "{language}, byte {boundary}",
                );
            }
        }
    }
}

#[test]
fn metal_kernel_cross_iteration_pairs_and_rejections() {
    if !crate::next::gpu::available() {
        return;
    }
    let text = "(\n".repeat(9000) + &")\n".repeat(9000);
    let pairs = test_tokens(&source("C++", &text)).unwrap();
    assert_eq!(pairs.len(), 18000);
    for (i, t) in pairs.iter().enumerate() {
        assert_eq!(t.start as usize, 2 * i);
        assert_eq!(t.mate as usize, pairs.len() - i - 1);
    }
    let mut wrong = text;
    wrong.replace_range(18000..18001, "]");
    assert!(test_tokens(&source("C++", &wrong)).is_none());
    for (language, text) in [
        ("C", "/*\nunterminated"),
        ("Go", "\n`unterminated"),
        ("JavaScript", "let x = /[)]/"),
        ("TypeScript", "const x = `x ${foo}`"),
    ] {
        assert!(test_tokens(&source(language, text)).is_none());
    }
    assert!(test_tokens(&source("C", &" ".repeat(MAX_FILE)))
        .unwrap()
        .is_empty());
    assert!(test_tokens(&source("C", &" ".repeat(MAX_FILE + 1))).is_none());
}

#[test]
fn metal_kernel_eligibility_and_reused_arenas() {
    if !crate::next::gpu::available() {
        return;
    }
    // Reuse one allocation across raw, filtered and smaller submissions.
    // Verify every accepted result against the corresponding unfiltered
    // token stream and require no readback from declined files.
    let examples = [
        ("C", "struct A { int v; };", false),
        ("C", "#define MAX 1\n#endif /* MAX */", true),
        ("Go", "package p\nfunc Read() {}", false),
        ("Go", "package p\nconst N = 3", true),
        ("TypeScript", "const f = () => 1", false),
        ("JavaScript", "function read() {}", false),
        ("TypeScript", "interface Value { x: number }", true),
    ];
    let files: Vec<_> = (0..129)
        .map(|i| {
            let (lang, text, _) = examples[i % examples.len()];
            source(lang, text)
        })
        .collect();
    let jobs: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(i, f)| job(i, f).unwrap())
        .collect();
    let mut batch = Batch::new().unwrap();
    for size in [129, 128, 127, 33, 32, 31, 1] {
        let jobs = &jobs[..size];
        let mut raw = vec![None; size];
        assert!(batch.submit(&files, jobs, 0));
        assert!(batch.read(|j, count, rows| {
            assert!(count > 0);
            raw[j.i] = Some((count, rows.to_vec()));
        }));
        assert!(raw.iter().all(Option::is_some));
        assert!(batch.submit(&files, jobs, 8 | 16));
        let mut observed = vec![false; size];
        assert!(batch.read(|j, count, rows| {
            let (n, tokens) = raw[j.i].as_ref().unwrap();
            assert_eq!(count, *n);
            assert_eq!(rows, tokens.as_slice());
            observed[j.i] = true;
        }));
        for (i, ok) in observed.into_iter().enumerate() {
            assert_eq!(ok, examples[i % examples.len()].2, "batch {size}, file {i}");
        }
    }
}
