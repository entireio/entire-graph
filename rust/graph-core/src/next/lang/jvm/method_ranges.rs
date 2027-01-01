//! Java declarations are published in source order. A method in a local
//! or anonymous class has its own scan. Calling the enclosing method does
//! not by itself call the declared method or anything inside its body.
use super::*;
use std::ops::Range;

pub(super) fn nested(from: &Symbol, rest: &[Symbol], block: &Range<usize>) -> Vec<Range<usize>> {
    rest.iter()
        .take_while(|s| s.source_start_byte < from.source_end_byte)
        .filter(|s| {
            s.kind == "method"
                && from.source_start_byte < s.source_start_byte
                && block.start <= s.source_start_byte
                && s.source_start_byte < s.source_end_byte
                && s.source_end_byte <= from.source_end_byte.min(block.end)
        })
        .map(|s| s.source_start_byte - block.start..s.source_end_byte - block.start)
        .collect()
}

#[test]
fn java_anonymous_implementation_keeps_its_own_calls() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Handler.java".into(),
            path: "Handler.java".into(),
            language: "Java".into(),
            content: br#"abstract class Handler {
    abstract int read();
    static int value() { return 1; }
    static void prepare() {}
    static Handler create() {
        prepare();
        return new Handler() {
            public int read() { return value(); }
        };
    }
    static int consume(Handler h) { return h.read(); }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut pairs = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && lines.contains_key(&r.from_id) && lines.contains_key(&r.to_id) {
                pairs.push((lines[&r.from_id], lines[&r.to_id]));
            }
        },
        None,
    );
    pairs.sort_unstable();
    assert_eq!(pairs, [(5, 4), (8, 3), (11, 2)]);
}

#[cfg(test)]
#[path = "phase1.rs"]
mod phase1;
