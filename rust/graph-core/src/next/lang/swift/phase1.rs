//! swiftc -typecheck -dump-ast Probe.swift records the target of each declref_expr.
use crate::model::{File, Inventory};

fn check(source: &str, expected: &[(usize, usize)], confidence: f64) {
    if !crate::next::selected("Swift") {
        return;
    }
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Probe.swift".into(),
            path: "Probe.swift".into(),
            language: "Swift".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: std::collections::HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" {
                if let (Some(&caller), Some(&target)) = (lines.get(&r.from_id), lines.get(&r.to_id))
                {
                    if expected.iter().any(|(site, _)| *site == caller) {
                        calls.push((caller, target, r.confidence));
                    }
                }
            }
        },
        None,
    );
    calls.sort_by_key(|e| e.0);
    assert_eq!(
        calls,
        expected
            .iter()
            .map(|&(from, to)| (from, to, confidence))
            .collect::<Vec<_>>()
    );
}

#[test]
fn phase1_swift_literal() {
    check(
        r#"typealias Object = [String:String]
struct Service {
    func issue(_ values: Object) {}
    func issue(_ values: Object, extra: Int, final: Bool) {}
    func clear() { issue(["action":"stop"]) }
}"#,
        &[(5, 3)],
        0.83,
    );
}

#[test]
fn phase1_swift_static_self() {
    check(
        r#"struct Option {
    static func ready(_ value: Int) -> Bool { true }
    func test() -> Bool { !Self.ready(1) }
    static func check(from a: Int, to b: Int) -> Bool { true }
}
extension Option {
    func testAgain() -> Bool { !Self.check(from: 1, to: 2) }
    static func list(_ id: Int, _ ids: [Int], limit: Int = 1) -> Bool { true }
}
extension Option {
    func load() { _ = !Self.list(1, [1]) }
    func loadMore() { _ = !Self.list(1, [1], limit: 2) }
}"#,
        &[(3, 2), (7, 4), (11, 8), (12, 8)],
        0.92,
    );
}

#[test]
fn phase1_swift_kind() {
    check(
        r#"struct Handle {
    func access(create: Bool = false) {}
    static func access(_ path: String, create: Bool) {}
    func read() { access() }
    func store() { access(create: true) }
}
struct Reader {
    func load() { Handle.access("path", create: false) }
}"#,
        &[(4, 2), (5, 2), (8, 3)],
        0.83,
    );
}

#[test]
fn phase1_swift_labels() {
    check(
        r#"struct Queue {
    func submit(message: Int) {}
    func submit(text: String) {}
    func report() { submit(message: 0) }
    func resume(_ id: Int, throwing error: Int) {}
    func resume(_ id: Int, returning value: Int) {}
    func fail() { resume(1, throwing: 0) }
    func save(name: Int) {}
    func save(size: Int) {}
    func save(value: Int) {}
    func one() { save(name: 1) }
    func two() { save(value: 2) }
}"#,
        &[(4, 2), (7, 5), (11, 8), (12, 10)],
        0.83,
    );
}

#[test]
fn phase1_swift_defaults() {
    check(
        r#"struct Reader {
    func list(query: String? = nil, id: Int? = nil, limit: Int = 1, start: Int = 0) async {}
    func list(id: Int, limit: Int = 1, start: Int = 0) async {}
    func fetch(id: Int, limit: Int, start: Int) async {
        await list(query: nil, id: id, limit: limit, start: start)
    }
    func list(for key: String, limit: Int = 1, start: Int = 0) async {}
    func load() async { await list(for: "id", limit: 1) }
}"#,
        &[(4, 2), (8, 7)],
        0.83,
    );
}
