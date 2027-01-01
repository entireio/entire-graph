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
        "export function outer(){\n function helper(x){return x}\n return helper(1)\n}",
        &["CALLS outer helper exact 0.92"],
    );
}

#[test]
fn lexical_owner_is_innermost() {
    calls(
        "export function outer(){\n const wake=()=>{};\n const push=()=>{wake()};\n push()\n}",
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
        "function g(a){\n function a(){return 'f'}\n return a()\n}",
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
        "(function(){\n async function run(input){return await go(input)}\n async function go(v){return v}\n})()",
        "TypeScript",
        true,
    );
    assert!(
        actual.iter().any(|x| x == "CALLS run go exact 0.92"),
        "{actual:?}"
    );
    assert!(
        actual.iter().any(|x| x == "ASYNC_CALLS run go exact 0.85"),
        "{actual:?}"
    );
    assert!(
        actual.iter().any(|x| x == "DATA_FLOWS run go exact 0.70"),
        "{actual:?}"
    );
}

#[test]
fn no_call_through_unrelated_receiver() {
    calls(
        "export function box(other){return {\n stop(){},\n use(){other.stop()}\n}}",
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

#[test]
fn assignment_callback_sees_block_initializer() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let actual=edges("'use strict';\n{\n const init=function(value){return value};\n $.fn.setup=function(x){run(()=>{init(x)})}\n}","TypeScript",true);
    assert!(
        actual.iter().any(|x| x == "CALLS setup init exact 0.92"),
        "{actual:?}"
    );
}

#[test]
fn assigned_function_owns_its_recursive_reference() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let actual = edges(
        "module.exports = function go(input){\n if(input) return go(false)\n}",
        "TypeScript",
        true,
    );
    assert!(
        !actual.iter().any(|x| x.starts_with("CALLS exports go ")),
        "{actual:?}"
    );
}

#[test]
fn forwarded_value_and_result_use_the_same_target() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let actual = edges(
        "(function(){\n function run(input){return go(input)}\n function go(v){return v}\n})()",
        "TypeScript",
        true,
    );
    for expected in [
        "DATA_FLOWS run go exact 0.70",
        "DATA_FLOWS go run exact 0.75",
    ] {
        assert!(actual.iter().any(|x| x == expected), "{actual:?}");
    }
}

#[test]
fn parameter_flow_stays_inside_child() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    for src in [
    "function outer(x){\nfunction child(x){return go(x)}\nfunction go(v){return v}\n}\nfunction go(){}",
    "function outer(x){\nfunction child(x){return go(0)}\nfunction go(x){return x}\n}"] {
        let actual=edges(src,"JavaScript",true);
        assert!(!actual.iter().any(|x|x.starts_with("DATA_FLOWS outer go ")),"{actual:?}");
        assert!(actual.iter().any(|x|x=="DATA_FLOWS go child exact 0.75"),"{actual:?}");
    }
}

#[test]
fn named_assignment_shares_body_but_not_wrapper() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "function run(){\nfunction work(x){return x}\nobj.use = function use(x){ return work(x) };\n}";
    let actual = edges(src, "JavaScript", true);
    assert_eq!(
        actual
            .iter()
            .filter(|r| r.starts_with("CALLS use work "))
            .count(),
        2,
        "{actual:?}"
    );
    assert!(
        !actual
            .iter()
            .any(|r| r.starts_with("CALLS run work ") || r.starts_with("DATA_FLOWS work run ")),
        "{actual:?}"
    );
}

#[test]
fn anonymous_assignment_owns_return_flow() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src =
        "function run(){\nfunction work(x){return x}\nobj.use = function(x){ return work(x) };\n}";
    let actual = edges(src, "JavaScript", true);
    assert!(
        actual.iter().any(|r| r == "CALLS use work exact 0.92"),
        "{actual:?}"
    );
    assert!(
        actual.iter().any(|r| r == "DATA_FLOWS work use exact 0.75"),
        "{actual:?}"
    );
    assert!(
        !actual
            .iter()
            .any(|r| r.starts_with("CALLS run work ") || r.starts_with("DATA_FLOWS work run ")),
        "{actual:?}"
    );
}

#[test]
fn nested_await_is_not_an_outer_call() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let actual = edges("async function parent(){\n async function leaf(){}\n async function child(){ await leaf() }\n}", "JavaScript", true);
    for kind in ["ASYNC_CALLS", "CALLS"] {
        assert!(
            actual
                .iter()
                .any(|r| r.starts_with(&format!("{kind} child leaf "))),
            "{actual:?}"
        );
        assert!(
            !actual
                .iter()
                .any(|r| r.starts_with(&format!("{kind} parent leaf "))),
            "{actual:?}"
        );
    }
}

#[test]
fn nested_ambiguous_wrapper_keeps_legacy_confidence() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "function outer(){\n function child(){\n  function step(){}\n  return step()\n }\n}\nfunction step(){}";
    let rows = edges(src, "JavaScript", true);
    for edge in [
        "CALLS outer step name_only 0.62",
        "DATA_FLOWS step outer name_only 0.62",
        "CALLS child step exact 0.92",
        "DATA_FLOWS step child exact 0.75",
    ] {
        assert!(rows.iter().any(|r| r == edge), "{edge}: {rows:?}");
    }
}

#[test]
fn mixed_owner_evidence_only_describes_direct_arguments() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "function parent(x){\n function go(y){return y}\n function child(x){ return go(x.value) }\n return go(x)\n}";
    assert_eq!(
        argument_details(src),
        ["child x.value -> go()", "parent x -> go()"]
    );
    let declaration = src
        .replace("go(y){return y}", "go(x){return x}")
        .replace("return go(x)", "return go(x.id)");
    assert_eq!(
        argument_details(&declaration),
        ["child x.value -> go()", "parent x.id -> go()"]
    );
}

fn argument_details(src: &str) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "case.js".into(),
            id: "file:case.js".into(),
            language: "JavaScript".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let id = |name| {
        inv.files[0]
            .symbols
            .iter()
            .find(|s| s.name == name)
            .unwrap()
            .id
            .clone()
    };
    let (parent, child, go) = (id("parent"), id("child"), id("go"));
    let mut rows = vec![];
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "DATA_FLOWS" && r.to_id == go {
                let owner = if r.from_id == parent {
                    "parent"
                } else if r.from_id == child {
                    "child"
                } else {
                    return;
                };
                for evidence in &r.evidence {
                    rows.push(format!("{owner} {}", evidence.detail));
                }
            }
        },
        None,
    );
    rows.sort();
    rows
}

#[test]
fn enclosing_method_can_invoke_its_own_recursive_child() {
    calls(
        "function parent(){\n function step(n){ if(n>0) step(n-1) }\n step(1)\n}",
        &["CALLS parent step exact 0.92"],
    );
}

#[test]
fn child_alone_returns_its_own_local_call() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "function outer(){\n function child(){\n  function step(){}\n  return step()\n }\n}";
    let rows = edges(src, "JavaScript", true);
    for edge in [
        "CALLS child step exact 0.92",
        "DATA_FLOWS step child exact 0.75",
    ] {
        assert!(rows.iter().any(|r| r == edge), "{edge}: {rows:?}");
    }
    assert!(
        !rows
            .iter()
            .any(|r| r.starts_with("CALLS outer step ") || r.starts_with("DATA_FLOWS step outer ")),
        "{rows:?}"
    );
}

#[test]
fn child_argument_is_not_a_reverse_return() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "(function(){\n function wait(x){\n  var done = function(){ use(x) }\n }\n function use(x){ return wait(x) }\n})();";
    let rows = edges(src, "JavaScript", true);
    let actual: Vec<_> = rows
        .iter()
        .filter(|r| r.starts_with("DATA_FLOWS wait use "))
        .map(String::as_str)
        .collect();
    assert_eq!(actual, ["DATA_FLOWS wait use exact 0.75"]);
}

#[test]
fn effect_calls_the_wrapped_callback() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let src = r#"import {useCallback, useEffect} from "react";
export function Container(){
 const refresh = useCallback(async function refresh(force=false) {
    return force;
 }, []);
 useEffect(() => {
   void refresh();
 }, [refresh]);
}"#;
    let rows = edges(src, "TypeScript", true);
    assert!(
        rows.iter()
            .any(|r| r == "CALLS Container refresh exact 0.92"),
        "{rows:?}"
    );
}

#[test]
fn two_nested_peers_retain_ambiguous_wrapper_only() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "function outer(){\n function child(){\n  function step(){}\n  return step()\n }\n function peer(){\n  function step(){}\n }\n}";
    let rows = edges(src, "JavaScript", true);
    assert!(
        rows.iter().any(|r| r == "CALLS outer step name_only 0.62"),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|r| r == "CALLS child step exact 0.92"),
        "{rows:?}"
    );
}

#[test]
fn ambiguous_direct_declaration_preserves_flow_without_call() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "function outer(){\n function step(){}\n function child(){\n  let val=step();\n  return val;\n }\n}\nfunction step(){}";
    let rows = edges(src, "JavaScript", true);
    assert!(
        rows.iter()
            .any(|r| r == "DATA_FLOWS step outer name_only 0.62"),
        "{rows:?}"
    );
    assert!(
        !rows.iter().any(|r| r.starts_with("CALLS outer step ")),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|r| r == "DATA_FLOWS step child exact 0.75"),
        "{rows:?}"
    );
}

#[test]
fn flow_ambiguity_counts_method_homonyms() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "function outer(){\n function step(){}\n function child(){\n  let val=step();\n  return val;\n }\n}\nclass Other { step(){} }";
    let rows = edges(src, "JavaScript", true);
    assert!(
        rows.iter()
            .any(|r| r == "DATA_FLOWS step outer name_only 0.62"),
        "{rows:?}"
    );
    assert!(
        !rows.iter().any(|r| r.starts_with("CALLS outer step ")),
        "{rows:?}"
    );
}

#[test]
fn direct_call_does_not_set_nested_return_confidence() {
    if !crate::next::selected("JavaScript") {
        return;
    }
    let src = "function outer(){\n function step(){}\n step();\n function child(){\n  return step()\n }\n}\nfunction step(){}";
    let rows = edges(src, "JavaScript", true);
    for edge in [
        "CALLS outer step exact 0.92",
        "DATA_FLOWS step outer name_only 0.62",
        "DATA_FLOWS step child exact 0.75",
    ] {
        assert!(rows.iter().any(|r| r == edge), "{rows:?}");
    }
}
