//! ArkTS and Luau through the production parser, IDs and resolver, each
//! with a TypeScript or Lua control.
use super::*;

fn inventory(files: &[(&str, &str, &str)]) -> Inventory {
    let mut inv = Inventory {
        key: "repo".into(),
        full: true,
        ..Default::default()
    };
    for &(language, path, source) in files {
        inv.files.push(File {
            id: format!("repo:file:{path}"),
            path: path.into(),
            language: language.into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        });
    }
    populate_with_options(&mut inv, 1, false);
    inv
}

fn symbols(inv: &Inventory, path: &str) -> Vec<String> {
    inv.files
        .iter()
        .filter(|f| f.path == path)
        .flat_map(|f| &f.symbols)
        .map(|s| format!("{} {}", s.kind, s.qualified_name))
        .collect()
}

fn failures(inv: &Inventory) -> Vec<(String, String, String)> {
    inv.failures
        .iter()
        .map(|f| (f.file_path.clone(), f.code.clone(), f.detail.clone()))
        .collect()
}

fn calls(inv: &Inventory) -> Vec<String> {
    let name = |id: &str| {
        inv.files
            .iter()
            .flat_map(|f| &f.symbols)
            .find(|s| s.id == id)
            .map(|s| s.qualified_name.clone())
            .unwrap_or_else(|| id.to_owned())
    };
    let mut got = Vec::new();
    edges::resolve(inv, &mut |r| {
        if r.kind == "CALLS" {
            got.push(format!("{} -> {}", name(&r.from_id), name(&r.to_id)));
        }
    });
    got.sort();
    got
}

// The fixture of entireio/graph-worker-kit case N1_ets.
const ARKTS_COMPONENT: &str = "@Entry
@Component
struct Index {
  @State n: number = 0
  build() { Text('x') }
}
export function helper(): number { return 1 }
";

// The fixture of case N1_luau_as_lua: Luau in a .lua file.
const LUAU_MODULE: &str = "--!strict
export type Point = { x: number, y: number }
local M = {}
function M.add(a: number, b: number): number
  return a + b
end
local function helper<T>(v: T): T
  return v
end
function M.run(p: Point): number
  local s = `sum {p.x}`
  local n = helper(p.x) :: number
  n += 1
  for i = 1, 3 do
    if i == 2 then continue end
  end
  local z = if n > 1 then n else 0
  return M.add(n, z)
end
return M
";

#[test]
fn arkts_component_yields_the_struct_and_the_function() {
    let inv = inventory(&[("TypeScript", "entry/Index.ets", ARKTS_COMPONENT)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    assert_eq!(
        symbols(&inv, "entry/Index.ets"),
        [
            "class Index",
            "field Index.n",
            "method Index.build",
            "function helper"
        ]
    );
    // Control: TypeScript has no struct, so the same text in a .ts file is
    // still a syntax error there.
    let ts = inventory(&[("TypeScript", "Index.ts", ARKTS_COMPONENT)]);
    let failures = failures(&ts);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].1, "E_PARSE_ERROR");
    assert!(!failures[0].2.contains("valid ArkTS"), "{failures:?}");
}

#[test]
fn luau_in_a_lua_file_yields_its_functions_and_calls() {
    for path in ["src/mod.lua", "src/mod.luau"] {
        let inv = inventory(&[("Lua", path, LUAU_MODULE)]);
        assert!(inv.failures.is_empty(), "{path}: {:?}", failures(&inv));
        assert_eq!(
            symbols(&inv, path),
            ["function M.add", "function helper", "function M.run"],
            "{path}"
        );
        assert_eq!(calls(&inv), ["M.run -> M.add", "M.run -> helper"], "{path}");
    }
    // Control: plain Lua keeps its names and calls.
    let plain = "local M = {}\nlocal function helper(v)\n  return v\nend\nfunction M.run(p)\n  return helper(p)\nend\nreturn M\n";
    let inv = inventory(&[("Lua", "plain.lua", plain)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    assert_eq!(
        symbols(&inv, "plain.lua"),
        ["function helper", "function M.run"]
    );
    assert_eq!(calls(&inv), ["M.run -> helper"]);
}

#[test]
fn arkui_attribute_calls_get_no_edges() {
    // Every attribute name is also an imported function, so a projection
    // that left `width(...)` as a free call would resolve it.
    let attrs = "export function width(n: string): string { return n }
export function height(n: string): string { return n }
export function fontSize(n: number): number { return n }
export function opacity(n: number): number { return n }
export function load(): void {}
";
    let page = "import { width, height, fontSize, opacity } from './attrs'
@Component
struct Page {
  @State size: number = 1
  load(): void { width('control') }
  @Styles pressed() { .opacity(0.5).fontSize(this.size) }
  build() {
    Column() {
      Text('a')
        .fontSize(this.size)
      Row() { Button('b') }
      .width('100%')
    }
    .height('100%').onClick(() => { this.load() })
  }
}
@Extend(Text) function big(size: number) { .fontSize(size) }
";
    let inv = inventory(&[
        ("TypeScript", "pages/attrs.ets", attrs),
        ("TypeScript", "pages/Page.ets", page),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    assert_eq!(
        symbols(&inv, "pages/Page.ets"),
        [
            "class Page",
            "field Page.size",
            "method Page.load",
            "method Page.pressed",
            "method Page.build",
            "function big",
        ]
    );
    // The control call in load resolves through the import; no attribute
    // reaches width, height, fontSize or opacity.
    assert_eq!(
        calls(&inv),
        ["Page.build -> Page.load", "Page.load -> width"]
    );
}

#[test]
fn source_the_dialect_rejects_keeps_its_parse_error() {
    for (language, path, source, dialect) in [
        (
            "TypeScript",
            "Broken.ets",
            "@Component\nstruct Broken {\n  build() { Text('x')\n",
            "ArkTS",
        ),
        ("Lua", "broken.lua", "function f(a: number\nend\n", "Luau"),
        // A typed numeric for loop is Luau the pinned Luau grammar lacks.
        // The file stays as it was: one parse error, nothing projected.
        (
            "Lua",
            "loop.luau",
            "local function f<T>(v: T): T\n  for i: number = 1, 3 do end\n  return v\nend\n",
            "Luau",
        ),
    ] {
        let inv = inventory(&[(language, path, source)]);
        let failures = failures(&inv);
        assert_eq!(failures.len(), 1, "{path}: {failures:?}");
        assert_eq!(failures[0].1, "E_PARSE_ERROR", "{path}");
        assert!(
            !failures[0].2.contains(&format!("valid {dialect}")),
            "{path}: {failures:?}"
        );
    }
}

#[test]
fn valid_dialect_source_that_cannot_be_mapped_says_so() {
    // Without a byte between the call and its children there is no room
    // for the separator, so the component stays a TypeScript syntax error,
    // and the rest of the struct is still read.
    let source = "@Component\nstruct Tight {\n  build() { Row(){ Text('a') } }\n  other() { helper() }\n}\nfunction helper() {}\n";
    let inv = inventory(&[("TypeScript", "Tight.ets", source)]);
    let failures = failures(&inv);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].1, "E_PARSE_ERROR");
    assert!(
        failures[0]
            .2
            .ends_with("; the file is valid ArkTS, but a construct could not be mapped onto the TypeScript grammar"),
        "{failures:?}"
    );
    let symbols = symbols(&inv, "Tight.ets");
    assert!(
        symbols.contains(&"class Tight".to_owned())
            && symbols.contains(&"method Tight.other".to_owned()),
        "{symbols:?}"
    );
}

// A cached Lua file rebuilds its module sites with the projection a cold
// parse used, so its module calls do not depend on cache state.
#[test]
fn luau_module_sites_rebuild_like_a_cold_parse() {
    let code = "local api: any = require('./api')\nexport type Id = number\nlocal function run<T>(v: T): T\n  return api.ping(v) :: T\nend\nreturn run\n";
    let mut inv = inventory(&[("Lua", "main.luau", code)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    let file = &mut inv.files[0];
    let sites = |sites: &Option<Box<syntax::module_sites::Sites>>| {
        sites
            .as_ref()
            .map(|s| format!("{:?} {:?}", s.imports, s.calls))
    };
    let cold = sites(&file.module_sites);
    assert!(
        cold.as_deref().is_some_and(|c| c.contains("./api")),
        "{cold:?}"
    );
    assert_eq!(cold, sites(&syntax::module_sites::rebuild(file)));
}
