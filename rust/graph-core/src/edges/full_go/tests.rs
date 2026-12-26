use super::*;

fn symbol(kind: &str, owner: &str, name: &str, sig: &str) -> Symbol {
    let full = if owner.is_empty() {
        name.into()
    } else {
        format!("{owner}.{name}")
    };
    Symbol {
        id: full.clone(),
        file_path: "app.go".into(),
        language: "Go".into(),
        kind: kind.into(),
        name: name.into(),
        qualified_name: full,
        container_id: owner.into(),
        signature: sig.into(),
        start_line: 1,
        end_line: 1,
        ..Default::default()
    }
}

fn inventory(symbols: Vec<Symbol>) -> Inventory {
    Inventory {
        full: true,
        files: vec![File {
            path: "app.go".into(),
            language: "Go".into(),
            symbols,
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn interface_calls_require_all_signatures_and_reject_nonmatching_results() {
    let inv = inventory(vec![
        symbol("function", "", "test", "func test(r Reader)"),
        symbol("type", "", "Reader", "type Reader interface"),
        symbol("method", "Reader", "Read", "Read([]byte) (int, error)"),
        symbol("method", "Reader", "Close", "Close() error"),
        symbol(
            "method",
            "Buffer",
            "Read",
            "func (b *Buffer) Read(data []byte) (n int, err error)",
        ),
        symbol(
            "method",
            "Buffer",
            "Close",
            "func (b *Buffer) Close() error",
        ),
        symbol(
            "method",
            "Other",
            "Read",
            "func (b *Other) Read(data []byte) (int,error)",
        ),
        symbol("method", "Other", "Close", "func (b *Other) Close() bool"),
    ]);
    let idx = Index::new(&inv);
    let f = &inv.files[0];
    let mut relations = vec![];
    idx.receivers(
        f,
        &f.symbols[0],
        "func test(r Reader) { r.Read(nil) }",
        0,
        &Default::default(),
        &mut |r| relations.push(r),
        None,
    );
    assert_eq!(
        relations
            .iter()
            .map(|r| r.to_id.as_str())
            .collect::<Vec<_>>(),
        ["Reader.Read", "Buffer.Read"]
    );
    assert_eq!(relations[1].confidence, 0.7);
    assert_eq!(relations[1].evidence[0].detail, "r.Read");
}

#[test]
fn field_access_and_method_call_evidence_have_distinct_kinds() {
    let inv = inventory(vec![
        symbol("method", "Box", "Test", "func (b *Box) Test()"),
        symbol("type", "", "Box", "type Box struct"),
        symbol("field", "Box", "value", "value int"),
        symbol("method", "Box", "Reset", "func (b *Box) Reset()"),
        symbol("function", "", "build", "func build() *Box"),
    ]);
    let idx = Index::new(&inv);
    let f = &inv.files[0];
    let mut relations = vec![];
    idx.receivers(
        f,
        &f.symbols[0],
        "func (b *Box) Test() { build().Reset(); b.value++; x := b.value; p := &b.value }",
        0,
        &Default::default(),
        &mut |r| relations.push(r),
        None,
    );
    assert_eq!(
        relations
            .iter()
            .map(|r| r.kind.as_str())
            .collect::<Vec<_>>(),
        ["CALLS", "WRITES_FIELD", "READS_FIELD", "ACCESSES"]
    );
    assert_eq!(relations[0].evidence[0].detail, "build().Reset");
    assert_eq!(relations[1].evidence[0].detail, "b.value");
}

#[test]
fn bare_async_call_and_conversion_keep_evidence() {
    let inv = inventory(vec![
        symbol("function", "", "run", "func run()"),
        symbol("function", "", "work", "func work()"),
        symbol("type", "", "ID", "type ID int"),
    ]);
    let idx = Index::new(&inv);
    let f = &inv.files[0];
    let mut relations = vec![];
    idx.scan(
        f,
        Some(&f.symbols[0]),
        "func run(){ go work(); x:= ID(2) }",
        0,
        &mut |r| relations.push(r),
        None,
    );
    assert_eq!(
        relations
            .iter()
            .map(|r| r.kind.as_str())
            .collect::<Vec<_>>(),
        ["CONSTRUCTS", "CALLS", "ASYNC_CALLS"]
    );
    assert_eq!(relations[2].evidence[0].kind, "async_call_site");
}

#[test]
fn function_parameters_ignore_nested_argument_names() {
    let inv = inventory(vec![
        symbol("method", "Reader", "Visit", "Visit(func([]byte) error)"),
        symbol("method", "Reader", "Log", "Log(...interface{})"),
        symbol(
            "method",
            "Buffer",
            "Visit",
            "func (b *Buffer) Visit(fn func(value []uint8) error)",
        ),
        symbol(
            "method",
            "Buffer",
            "Log",
            "func (b *Buffer) Log(args ...any)",
        ),
    ]);
    let idx = Index::new(&inv);
    let s = &inv.files[0].symbols;
    let matches = idx.implementations(&s[0]);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].id, "Buffer.Visit");
}

// These signature and import tests supply method records directly. Load
// parsed package bindings without running the interface dispatch pass.
fn package_index(inv: &Inventory) -> Index<'_> {
    let mut index = Index::new(inv);
    let files: Vec<_> = inv.files.iter().collect();
    index.collect(inv, &files, &HashMap::new());
    index
}

#[test]
fn import_bindings_distinguish_direct_calls_and_method_flow_targets() {
    let mut inv = inventory(vec![symbol("function", "", "run", "func run()")]);
    inv.files[0].content = b"package app\nimport \"sync\"".to_vec();
    let mut method = symbol(
        "method",
        "Controller",
        "sync",
        "func (c *Controller) sync()",
    );
    method.file_path = "pkg/sync.go".into();
    inv.files.push(File {
        path: method.file_path.to_string(),
        language: "Go".into(),
        symbols: vec![method],
        ..Default::default()
    });
    let idx = package_index(&inv);
    let f = &inv.files[0];
    let mut relations = vec![];
    idx.scan(
        f,
        Some(&f.symbols[0]),
        "func run(){ sync() }",
        0,
        &mut |r| relations.push(r),
        None,
    );
    assert_eq!(relations[0].to_id, "external:symbol:sync.sync");
    let targets = idx.targets(&f.symbols[0], "sync");
    assert_eq!(targets[0].to_id, "Controller.sync");
    assert_eq!(targets[0].resolution, "import_resolved");
}

#[test]
fn channel_returns_do_not_compete_with_watch_factories() {
    let inv = inventory(vec![
        symbol(
            "method",
            "Client",
            "Watch",
            "func (w *Client) Watch() (watch.Interface, error)",
        ),
        symbol(
            "method",
            "Other",
            "Watch",
            "func (w *Other) Watch() chan *Event",
        ),
        symbol("type", "", "Interface", "type Interface interface"),
        symbol("method", "Interface", "Stop", "Stop()"),
        symbol("function", "", "start", "func start()"),
    ]);
    let idx = Index::new(&inv);
    let f = &inv.files[0];
    let mut relations = vec![];
    idx.receivers(
        f,
        &f.symbols[4],
        "func start(){\n w, err := client.Watch()\n w.Stop()\n}",
        0,
        &Default::default(),
        &mut |r| relations.push(r),
        None,
    );
    assert!(relations
        .iter()
        .any(|r| r.to_id == "Interface.Stop" && r.confidence == 0.77));
}

#[test]
fn function_aliases_preserve_the_declaring_import_scope() {
    let mut inv = inventory(vec![
        symbol("method", "Runner", "Set", "Set(func(*Item) bool)"),
        symbol(
            "method",
            "Worker",
            "Set",
            "func (w Worker) Set(check Predicate)",
        ),
    ]);
    inv.files[0].content = b"package app\ntype Predicate = func(*Item) bool".to_vec();
    let idx = package_index(&inv);
    let result = idx.implementations(&inv.files[0].symbols[0]);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].id, "Worker.Set");
}

#[test]
fn package_alias_uses_import_from_separate_declaration_file() {
    let mut inv = inventory(vec![
        symbol("method", "Runner", "Run", "Run(*api.Request)"),
        symbol("method", "Worker", "Run", "func (w Worker) Run(r *Request)"),
    ]);
    inv.files[0].content = b"package app\nimport api \"example.org/types\"".to_vec();
    inv.files.push(File {
        language: "Go".into(),
        path: "aliases.go".into(),
        content: b"package app\nimport t \"example.org/types\"\ntype Request = t.Request".to_vec(),
        ..Default::default()
    });
    let idx = package_index(&inv);
    let result = idx.implementations(&inv.files[0].symbols[0]);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].id, "Worker.Run");
}

#[test]
fn signature_budget_omits_expansive_aliases_and_reports_one_failure_per_file() {
    let mut inv = inventory(vec![
        symbol("method", "Runner", "Run", "Run(A0)"),
        symbol("method", "Worker", "Run", "func (Worker) Run(A0)"),
    ]);
    let mut src = String::from("package app\n");
    for i in 0..11 {
        src.push_str(&format!("type A{i} = func(a, b, c A{})\n", i + 1));
    }
    src.push_str("type A11 = int\n");
    inv.files[0].content = src.into_bytes();
    let idx = package_index(&inv);
    assert!(idx.implementations(&inv.files[0].symbols[0]).is_empty());
    let failures = idx.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].code, "E_GO_SIGNATURE_BUDGET_EXCEEDED");
    assert_eq!(failures[0].file_path, "app.go");

    inv.files[0].content = b"package app\ntype A0 = A1\ntype A1 = A0".to_vec();
    let idx = package_index(&inv);
    assert!(idx.implementations(&inv.files[0].symbols[0]).is_empty());
    assert!(idx.failures().is_empty());
}

#[test]
fn unresolved_first_result_keeps_flat_lookup_without_a_typed_target() {
    let src = r#"package app
import ext "example.org/missing"
type Other struct{}
func (Other) M() {}
func Unresolved() { x, err := ext.New(); if err == nil { x.M() } }
"#;
    let mut caller = symbol("function", "", "Unresolved", "func Unresolved()");
    caller.source_start_byte = src.find("func Unresolved").unwrap();
    let mut method = symbol("method", "Other", "M", "func (Other) M()");
    method.source_start_byte = src.find("func (Other)").unwrap();
    let mut inv = inventory(vec![caller, method]);
    inv.files[0].content = src.as_bytes().to_vec();
    let mut index = Index::new(&inv);
    index.index_dispatch(&inv, &HashMap::new(), &mut |_| {}, None);
    assert!(index.dispatch.plans["Unresolved"].flat.contains("x.M"));
    assert!(index
        .dispatch_hits(&inv.files[0].symbols[0], None)
        .is_empty());
}

#[cfg(target_pointer_width = "64")]
#[test]
fn selector_positions_fit_existing_dispatch_plan_storage() {
    use crate::syntax::go_dispatch::{Receiver, Selector};
    assert_eq!(
        std::mem::size_of::<(Receiver, String, String, Selector)>(),
        std::mem::size_of::<(Receiver, String, String, bool)>(),
    );
}
