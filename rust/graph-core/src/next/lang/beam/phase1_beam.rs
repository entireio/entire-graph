use crate::model::{File, Inventory};
use std::collections::HashMap;

fn calls(files: &[(&str, &str)], language: &str, full: bool) -> Vec<String> {
    let mut inv = Inventory {
        full,
        files: files
            .iter()
            .map(|&(path, src)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: language.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| {
            (
                s.id.clone(),
                format!("{}@{}", s.qualified_name, s.start_line),
            )
        })
        .collect();
    let mut rows = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind != "CALLS" {
                return;
            }
            if let (Some(from), Some(to)) = (symbols.get(&r.from_id), symbols.get(&r.to_id)) {
                let line = if full {
                    r.evidence.first().map_or(0, |e| e.start_line)
                } else {
                    0
                };
                rows.push(format!(
                    "{from} {to} {} {:.2} {line}",
                    r.resolution, r.confidence
                ));
            }
        },
        None,
    );
    rows.sort();
    rows.dedup();
    rows
}

#[test]
fn elixir_sibling_modules_and_precise_local_lines() {
    if !crate::next::selected("Elixir") {
        return;
    }
    let src = r#"defmodule A do
  def go(x) do
    process(x)
  end
  def process(x), do: x
end
defmodule B do
  def process(x), do: x
  def run(x) when is_integer(x) do
    process(x)
  end
end
"#;
    for full in [true, false] {
        // Raw resolver candidates also include the legacy name-only
        // route. The exported snapshot chooses the exact candidate.
        let mut rows = calls(&[("two.ex", src)], "Elixir", full);
        assert!(!rows
            .iter()
            .any(|r| r.starts_with("A.go@2 B.") || r.starts_with("B.run@9 A.")));
        rows.retain(|r| r.contains(" exact "));
        assert_eq!(
            rows,
            [
                format!("A.go@2 A.process@5 exact 0.92 {}", if full { 3 } else { 0 }),
                format!(
                    "B.run@9 B.process@8 exact 0.92 {}",
                    if full { 10 } else { 0 }
                )
            ]
        );
    }
}

#[test]
fn elixir_punctuation_current_module_and_overloads() {
    if !crate::next::selected("Elixir") {
        return;
    }
    let src = r#"defmodule Foo do
  def get(x), do: x
  def get!(x), do: x
  def valid?(x), do: x
  def caller(x) do
    get!(x)
    valid?(x)
  end
  def a(x), do: __MODULE__.b(x)
  def b(x), do: x
  def scale(n), do: scale(n, 2)
  def scale(n, factor), do: n * factor
end
"#;
    for full in [true, false] {
        let rows = calls(&[("foo.ex", src)], "Elixir", full);
        let at = |n| if full { n } else { 0 };
        assert_eq!(
            rows,
            [
                format!("Foo.a@9 Foo.b@10 exact 0.92 {}", at(9)),
                format!("Foo.caller@5 Foo.get!@3 exact 0.92 {}", at(6)),
                format!("Foo.caller@5 Foo.valid?@4 exact 0.92 {}", at(7)),
                format!("Foo.scale@11 Foo.scale@12 exact 0.92 {}", at(11))
            ]
        );
    }
}

#[test]
fn erlang_remote_capture_and_recursion_observe_arity() {
    if !crate::next::selected("Erlang") {
        return;
    }
    let srv = r#"-module(srv).
-export([start/0, sum/1]).
-define(MAX, 3).
start() -> util:fmt(?MAX), lists:map(fun util:fmt/1, []), ok.
sum(N) -> sum(N, 0).
sum(N, Acc) ->
    case N of
        0 -> Acc;
        _ -> sum(N - 1, Acc + N)
    end.
"#;
    let util = r#"-module(util).
-export([fmt/1, fmt/2]).
fmt(X) -> fmt(X, 1).
fmt(X, _Y) -> X.
"#;
    for full in [true, false] {
        let rows = calls(&[("srv.erl", srv), ("util.erl", util)], "Erlang", full);
        assert!(
            rows.iter()
                .any(|r| r.starts_with("start@4 fmt@3 exact 0.90 ")),
            "{rows:?}"
        );
        assert!(
            !rows.iter().any(|r| r.starts_with("start@4 fmt@4 ")),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.starts_with("sum@5 sum@6 exact 0.92 ")),
            "{rows:?}"
        );
        assert!(
            !rows.iter().any(|r| r.starts_with("sum@6 sum@5 ")),
            "{rows:?}"
        );
    }
}
