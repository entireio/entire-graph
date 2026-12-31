use super::*;

fn edges(src: &str, lang: &str, full: bool) -> Vec<String> {
    let path = if lang == "TypeScript" {
        "case.ts"
    } else {
        "case.js"
    };
    let mut inv = Inventory {
        full,
        files: vec![File {
            path: path.into(),
            id: format!("file:{path}"),
            language: lang.into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let names: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();
    assert!(!names.is_empty());
    let mut actual = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if let Some(to) = names.get(&r.to_id) {
                let from = names.get(&r.from_id).map_or("<file>", String::as_str);
                actual.push(format!(
                    "{} {from} {to} {} {:.2}",
                    r.kind, r.resolution, r.confidence
                ));
            }
        },
        None,
    );
    actual.sort();
    actual
}

fn calls(src: &str, expected: &[&str]) {
    for language in ["JavaScript", "TypeScript"] {
        if !crate::next::selected(language) {
            continue;
        }
        for full in [false, true] {
            let actual = edges(src, language, full);
            let found: Vec<_> = actual.iter().filter(|e| e.starts_with("CALLS ")).collect();
            assert_eq!(found, expected, "{language} full={full}: {actual:?}");
        }
    }
}

#[test]
fn declarations_are_not_invocations() {
    calls(
        "function outer(){function middle(){function inner(){}}}",
        &[],
    );
}

#[test]
fn parameter_blocks_homonym() {
    calls("function leaf(){} function run(leaf){leaf()}", &[]);
}

#[test]
fn local_lexical_call() {
    calls(
        "export function outer(){function helper(x){return x;} return helper(1)}",
        &["CALLS outer helper exact 0.92"],
    );
}

#[test]
fn lexical_owner_is_innermost() {
    calls(
        "export function outer(){const wake=()=>{};const push=()=>{ wake() }; push()}",
        &["CALLS outer push exact 0.92", "CALLS push wake exact 0.92"],
    );
}

#[test]
fn block_and_generator_siblings() {
    calls("import {x} from './other'; {function foo() {return bar()} function bar(){return 1}} async function* stream(){const wake=()=>{};const push=()=>{ wake() }}",
      &["CALLS foo bar exact 0.92","CALLS push wake exact 0.92"]);
}

#[test]
fn class_body_is_strict() {
    calls(
        "class A{m(){ if(true){function f(){}} function g(){return f()}return g() }}",
        &["CALLS m g exact 0.92"],
    );
}

#[test]
fn react_named_callback() {
    calls("import {useCallback} from 'react'; export function Container(){const refresh=useCallback(function refresh(){return 1},[]);function visible(){return refresh()} }",
      &["CALLS visible refresh exact 0.92"]);
    calls("import {useCallback} from 'react'; export function Container(useCallback){const refresh=useCallback(function refresh(){return 1},[]);function visible(){return refresh()} }",
      &[]);
}

#[test]
fn initializer_and_immediate_function() {
    calls("export {}; (function(){const init=function(input){return input}; function setup(x){return init(x)}})()",
      &["CALLS setup init exact 0.92"]);
}

#[test]
fn declarations_overwrite_parameters() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let actual = edges(
        "function g(a){function a(){return 'f'}return a()}",
        "JavaScript",
        true,
    );
    assert!(
        actual.iter().any(|x| x == "CALLS g a exact 0.92"),
        "{actual:?}"
    );
}

#[test]
fn local_async_and_argument_flow() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let actual = edges(
        "export async function run(input){async function go(v){return v};return await go(input)}",
        "TypeScript",
        true,
    );
    assert!(
        actual.iter().any(|x| x == "CALLS run go exact 0.92"),
        "{actual:?}"
    );
    assert!(
        actual.iter().any(|x| x.starts_with("ASYNC_CALLS run go ")),
        "{actual:?}"
    );
    assert!(
        actual
            .iter()
            .any(|x| x.starts_with("DATA_FLOWS run go exact")),
        "{actual:?}"
    );
}

#[test]
fn no_call_through_unrelated_receiver() {
    calls(
        "function outside(){function stop(){}} function use(other){other.stop()}",
        &[],
    );
}

#[test]
fn no_private_named_import_from_default_object() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let mut inv = Inventory {
        full: true,
        files: [
            ("lib.js", "const test = value=>value; export default {test}"),
            (
                "app.js",
                "import {test} from './lib'; callback(function(){test(1)})",
            ),
        ]
        .into_iter()
        .map(|(path, source)| File {
            path: path.into(),
            id: format!("file:{path}"),
            language: "JavaScript".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let target = inv.files[0]
        .symbols
        .iter()
        .find(|s| s.name == "test")
        .unwrap()
        .id
        .clone();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| assert!(!(r.kind == "CALLS" && r.to_id == target)),
        None,
    );
}

#[test]
fn this_sibling_call() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let actual = edges(
        "export default enabled ? { write() {}, remove(){this.write()} } : {write(){},remove(){}}",
        "JavaScript",
        true,
    );
    assert!(
        actual.iter().any(|x| x == "CALLS remove write exact 0.92"),
        "{actual:?}"
    );
}

#[test]
fn ambiguous_homonym_uses_lexical_target() {
    calls("export function caller(){function f(){return 1};return f()} export function other(){function f(){return 2}}", &["CALLS caller f exact 0.92"]);
}

#[test]
fn strict_block_prior_return_flow() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let actual = edges(
        "class A{m(){ if(true){function f(){return true}} function g(){return f()}return g() }}",
        "JavaScript",
        true,
    );
    assert!(
        actual.iter().any(|x| x == "DATA_FLOWS f m exact 0.75"),
        "{actual:?}"
    );
}

#[test]
fn anonymous_callback_without_symbol_uses_file() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let actual = edges(
        "export {}; register(()=>{function log(value){return value} log(1)})",
        "TypeScript",
        true,
    );
    assert!(
        actual.iter().any(|x| x == "CALLS <file> log exact 0.80"),
        "{actual:?}"
    );
}

#[test]
fn declaration_parameter_is_not_a_forwarded_argument() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let actual = edges(
        "export function run(arg){function go(arg){return arg};return go('other')}",
        "TypeScript",
        true,
    );
    assert!(
        actual.iter().any(|x| x == "DATA_FLOWS go run exact 0.75"),
        "{actual:?}"
    );
    assert!(
        !actual.iter().any(|x| x.starts_with("DATA_FLOWS run go ")),
        "{actual:?}"
    );
}

#[test]
fn lexical_function_beats_unqualified_method_flow() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let actual = edges(
        "export class C{work(){} execute(input){function work(v){return v};return work(input)}}",
        "TypeScript",
        true,
    );
    assert!(
        actual
            .iter()
            .any(|x| x == "DATA_FLOWS execute work exact 0.70"),
        "{actual:?}"
    );
    assert!(
        actual
            .iter()
            .any(|x| x == "DATA_FLOWS work execute exact 0.75"),
        "{actual:?}"
    );
}
