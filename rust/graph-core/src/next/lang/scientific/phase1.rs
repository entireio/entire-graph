//! R bytecode identifies the direct callee of a nested closure.
//! getParseData and getS3method distinguish comments and dotted names.
use crate::model::{File, Inventory};

fn graph(sources: &[(&str, &str)]) -> (Vec<String>, Vec<(String, String, String)>) {
    let mut inv = Inventory {
        full: true,
        files: sources
            .iter()
            .map(|&(path, src)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "R".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let names: std::collections::HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.clone(), s.name.to_string()))
        .collect();
    let mut rows = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if matches!(r.kind.as_str(), "CALLS" | "USES_TYPE") {
                if let Some(target) = names.get(&r.to_id) {
                    rows.push((
                        r.kind.to_string(),
                        names.get(&r.from_id).cloned().unwrap_or_default(),
                        target.clone(),
                    ));
                }
            }
        },
        None,
    );
    (names.into_values().collect(), rows)
}

#[test]
fn phase1_scientific_nested() {
    if !crate::next::enabled() {
        return;
    }
    let src = "leaf <- function(x) x
outer_fn <- function(v) {
  inner_fn <- function(q) {
    leaf(q)
  }
  inner_fn(v)
}";
    let sourced = "source(\"helper.r\")
outer_fn <- function(v) {
  inner_fn <- function(q) {
    helper_fn(q)
  }
  inner_fn(v)
}";
    for (leaf, (_, rows)) in [
        ("leaf", graph(&[("n.r", src)])),
        (
            "helper_fn",
            graph(&[
                ("helper.r", "helper_fn <- function(x) {\n  x + 1\n}"),
                ("main.r", sourced),
            ]),
        ),
    ] {
        let calls = |from: &str, to: &str| rows.contains(&("CALLS".into(), from.into(), to.into()));
        assert_eq!(
            calls("outer_fn", "inner_fn"),
            crate::next::selected("R"),
            "{rows:?}"
        );
        assert!(calls("inner_fn", leaf));
        assert_eq!(calls("outer_fn", leaf), !crate::next::selected("R"));
    }
}

#[test]
fn phase1_scientific_dotted() {
    if !crate::next::enabled() {
        return;
    }
    let (names, rows) = graph(&[(
        "sample.R",
        r#"Animal <- R6::R6Class("Animal", public = list())
print.Animal <- function(x, ...) "printed"
read.thing <- function(p) p"#,
    )]);
    if !crate::next::selected("R") {
        assert!(names.iter().any(|s| s == "thing"));
        assert!(!names.iter().any(|s| s == "print.Animal"));
        return;
    }
    assert!(names.iter().any(|s| s == "print.Animal"));
    assert!(names.iter().any(|s| s == "read.thing"));
    assert!(
        rows.contains(&("USES_TYPE".into(), "print.Animal".into(), "Animal".into())),
        "{rows:?}"
    );
}

#[test]
fn phase1_scientific_comment() {
    if !crate::next::selected("R") {
        return;
    }
    let (_, rows) = graph(&[(
        "sample.R",
        "convert <- function(x) {
  x
}

##print(wrap(convert(1)), include.rownames = FALSE)

convert2 <- function(x) {
  x * 2
}
convert2(2)",
    )]);
    let calls: Vec<_> = rows
        .iter()
        .filter(|(kind, _, _)| kind == "CALLS")
        .map(|(_, _, to)| to.as_str())
        .collect();
    assert_eq!(calls, ["convert2"]);
}
