//! Bytecode witnesses: scalac, then javap -c on the caller class.
use crate::model::{File, Inventory};

fn check(files: &[(&str, &str)], caller: &str, target: &str, confidence: f64) {
    if !crate::next::selected("Scala") {
        return;
    }
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|&(path, source)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Scala".into(),
                content: source.as_bytes().to_vec(),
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
        .map(|s| (s.id.clone(), s.qualified_name.to_string()))
        .collect();
    let mut matches = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS"
                && names.get(&r.from_id).is_some_and(|s| s == caller)
                && names.get(&r.to_id).is_some_and(|s| s == target)
            {
                matches.push(r.confidence);
            }
        },
        None,
    );
    assert_eq!(matches, [confidence], "{caller} -> {target}");
}

#[test]
fn phase1_scala_parameterless() {
    check(&[
        ("Point.scala", "package demo\nclass Point(val x: Int, val y: Int) {\n  def norm: Int = x + y\n  def scaled(k: Int): Point = new Point(x * k, y * k)\n}\n"),
        ("Use.scala", "package demo\nobject Use {\n  def run(p: Point): Int = p.norm + p.scaled(2).x\n  def run2(p: Point): Point = p.scaled(3)\n}\n")
    ], "Use.run", "Point.norm", 0.9);
}

#[test]
fn phase1_scala_constructor_parameter() {
    for source in [
        include_str!("../../../../tests/testdata/scala-constructs/inline/Service.scala"),
        include_str!("../../../../tests/testdata/scala-constructs/multiline/Service.scala"),
        include_str!("../../../../tests/testdata/scala-constructs/defaults-inline/Service.scala"),
        include_str!(
            "../../../../tests/testdata/scala-constructs/defaults-multiline/Service.scala"
        ),
    ] {
        check(
            &[("Service.scala", source)],
            "Service.save",
            "Repo.save",
            0.85,
        );
    }
}
