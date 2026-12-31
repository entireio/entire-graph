//! Dart VM flow graphs show initializer field stores and the two method sends.
use crate::model::{File, Inventory};

fn parse(sources: &[(&str, &str)], full: bool) -> Inventory {
    let mut inv = Inventory {
        full,
        files: sources
            .iter()
            .map(|&(path, source)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Dart".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    inv
}

#[test]
fn phase1_dart_constructor() {
    if !crate::next::enabled() {
        return;
    }
    let source = "class Painter {
  Painter(this.color);
  Painter.red() : color = 1;
  Painter._internal() : color = 0;
  final int color;
}";
    let inv = parse(&[("w.dart", source)], true);
    for (name, suffix, hash, signature_hash) in [
        ("red", ": color = 1", "f30c53b9d748d85c", "48459c7d02d4801a"),
        (
            "_internal",
            ": color = 0",
            "4f3f80f74e951b7a",
            "77a58f724b9becf2",
        ),
    ] {
        let method = inv.files[0]
            .symbols
            .iter()
            .find(|s| s.name == name)
            .unwrap();
        if !crate::next::selected("Dart") {
            assert_eq!(method.body_hash.as_ref(), signature_hash);
            continue;
        }
        assert!(source[method.source_start_byte..method.source_end_byte].ends_with(suffix));
        assert_eq!(method.body_hash.as_ref(), hash);
        assert!(!method.signature.contains("color"));
    }
}

fn check(sources: &[(&str, &str)], caller: &str, target: &str, resolution: &str, confidence: f64) {
    if !crate::next::selected("Dart") {
        return;
    }
    for full in [false, true] {
        let mut inv = parse(sources, full);
        let names: std::collections::HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (s.id.clone(), s.qualified_name.to_string()))
            .collect();
        let mut calls = Vec::new();
        crate::next::link::resolve_with_sites(
            &mut inv,
            |r| {
                if r.kind == "CALLS" && names.get(&r.from_id).is_some_and(|s| s == caller) {
                    calls.push((
                        names[&r.to_id].clone(),
                        r.resolution.to_string(),
                        r.confidence,
                    ));
                }
            },
            None,
        );
        assert_eq!(
            calls,
            [(target.to_owned(), resolution.to_owned(), confidence)]
        );
    }
}

#[test]
fn phase1_dart_field() {
    check(
        &[(
            "screen.dart",
            "class Controller {
  void dispose() {}
}
class LoadingView {
  final Controller _controller = Controller();
  void dispose() {
    _controller.dispose();
  }
}",
        )],
        "LoadingView.dispose",
        "Controller.dispose",
        "exact",
        0.92,
    );
}

#[test]
fn phase1_dart_part() {
    check(
        &[
            (
                "lib/lib.dart",
                "library demo;
part 'src/part_a.dart';
class Repo {
  int load() => helperInPart();
}",
            ),
            (
                "lib/src/part_a.dart",
                "part of '../lib.dart';
int helperInPart() => 1;
class Service {
  final Repo repo;
  Service(this.repo);
  int run() {
    return repo.load();
  }
}",
            ),
        ],
        "Service.run",
        "Repo.load",
        "import_resolved",
        0.90,
    );
}
