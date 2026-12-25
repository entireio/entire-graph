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

fn dialect_parsed(source: &str) -> bool {
    syntax::dialect::DIALECT_PARSES
        .lock()
        .unwrap()
        .iter()
        .any(|seen| seen == source.as_bytes())
}

// Files the TypeScript or Lua grammar accepts never reach a dialect grammar,
// through any of the parses a full index runs, cold or cached.
#[test]
fn valid_files_are_never_parsed_by_a_dialect_grammar() {
    let pin = |name: &str| {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/testdata/grammar-pin")
                .join(name),
        )
        .unwrap()
    };
    let (ts, lua) = (pin("typescript.ts"), pin("lua.lua"));
    // Plain TypeScript in an .ets file and plain Lua in a .luau file.
    let ets = "// valid-files-never-projected\nexport class Store<T> { items: T[] = []; add(x: T): void { this.items.push(x) } }\n";
    let luau = "-- valid-files-never-projected\nlocal api = require('./api')\nlocal function run(v) return api.ping(v) end\nreturn run\n";
    let mut inv = inventory(&[
        ("TypeScript", "app.ts", &ts),
        ("Lua", "app.lua", &lua),
        ("TypeScript", "store.ets", ets),
        ("Lua", "run.luau", luau),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    calls(&inv);
    for file in &mut inv.files {
        syntax::module_sites::rebuild(file);
    }
    for source in [ts.as_str(), lua.as_str(), ets, luau] {
        assert!(!dialect_parsed(source), "{source}");
    }
    // Control: the projected fixture does reach the Luau grammar.
    inventory(&[("Lua", "control.lua", LUAU_MODULE)]);
    assert!(dialect_parsed(LUAU_MODULE));
}

// Source the dialect grammar rejects is read exactly as without dialects:
// the same declarations, lines, names and diagnostics.
#[test]
fn rejected_source_reads_exactly_as_without_dialects() {
    for (path, language, source) in [
        (
            "Broken.ets",
            "TypeScript",
            "@Component\nstruct Broken {\n  build() { Text('x')\n",
        ),
        (
            "loop.luau",
            "Lua",
            "local function f<T>(v: T): T\n  for i: number = 1, 3 do end\n  return v\nend\nfunction g() return f(1) end\n",
        ),
        ("broken.lua", "Lua", "function f(a: number\nend\nlocal function h<T>() end\n"),
    ] {
        let read = || {
            let parsed = syntax::parse(path, language, source.as_bytes());
            format!(
                "{:?}\n{:?}",
                parsed
                    .entities
                    .iter()
                    .map(|e| (&e.name, &e.kind, e.start_line, e.end_line, &e.signature))
                    .collect::<Vec<_>>(),
                parsed
                    .failures
                    .iter()
                    .map(|f| (&f.code, &f.detail))
                    .collect::<Vec<_>>()
            )
        };
        let with = read();
        syntax::dialect::WITHOUT_DIALECTS.set(true);
        let without = read();
        syntax::dialect::WITHOUT_DIALECTS.set(false);
        assert!(dialect_parsed(source), "{path}: the dialect grammar was not asked");
        assert_eq!(with, without, "{path}");
    }
}

// Erased syntax right before a function (a type alias, an annotation ending
// a statement) must not become part of the function's head: the function
// keeps its name, and its calls stay in their own file.
#[test]
fn erased_syntax_before_a_function_keeps_its_declaration() {
    let typed = "type Point = { x: number, y: number }

local function add(a: number, b: number): number
\treturn a + b
end

local limit: number
local function first<T>(xs: { T }): T
\treturn xs[1]
end

local function run(): number
\tlocal total = 0
\ttotal += add(1, 2)
\treturn first({ total }) :: number
end

return run
";
    let plain = "local function add(a, b)\n\treturn a + b\nend\n\nreturn add\n";
    let inv = inventory(&[("Lua", "typed.luau", typed), ("Lua", "plain.lua", plain)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    assert_eq!(
        symbols(&inv, "typed.luau"),
        ["function add", "function first", "function run"]
    );
    let lines: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.qualified_name.as_str(), s.declaration_line))
        .collect();
    assert_eq!(lines, [("add", 3), ("first", 8), ("run", 12)]);
    let add = &inv.files[0].symbols[0];
    assert_eq!(
        (add.start_line, add.signature.as_str()),
        (3, "local function add(a: number, b: number): number")
    );
    let mut from_run = Vec::new();
    edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" && r.from_id.ends_with("typed.luau:function:run") {
            from_run.push(r.to_id.rsplit_once(":Lua:").unwrap().1.to_owned());
        }
    });
    from_run.sort();
    assert_eq!(
        from_run,
        ["typed.luau:function:add", "typed.luau:function:first"]
    );
}

// A children block opened on the next line keeps every later declaration on
// its own line: the line break is the statement separator, never rewritten.
#[test]
fn a_children_block_on_the_next_line_keeps_later_lines() {
    let source = "@Component
struct Page {
  build() {
    Column()
    {
      Text('a')
    }
  }
  later(): void {}
}
function after() {}
";
    let inv = inventory(&[("TypeScript", "Page.ets", source)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    let lines: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.qualified_name.as_str(), s.start_line, s.end_line))
        .collect();
    assert_eq!(
        lines,
        [
            ("Page", 1, 10),
            ("Page.build", 3, 8),
            ("Page.later", 9, 9),
            ("after", 11, 11)
        ]
    );
}

// Generic scopes of an ArkTS file come from the projected tree: a struct's
// type parameter is bound inside the struct and nowhere else.
#[test]
fn arkts_struct_type_parameters_are_scoped() {
    let source = "@Component\nstruct Card<T> {\n  @State item: T | undefined = undefined\n  build() { Text('a') }\n}\nfunction outside(x: T) {}\n";
    let scopes = syntax::generics::scopes("Card.ets", "TypeScript", source.as_bytes())
        .expect("scopes of a projected ArkTS file");
    let at = |needle: &str| syntax::generics::At::Byte(source.find(needle).unwrap());
    assert!(syntax::generics::binds(
        &scopes,
        at("T | undefined"),
        "T",
        false
    ));
    assert!(!syntax::generics::binds(&scopes, at("T) {}"), "T", false));
    // Control: without the projection, the struct is a syntax error and its
    // type parameter is not bound.
    syntax::dialect::WITHOUT_DIALECTS.set(true);
    let unprojected = syntax::generics::scopes("Card.ets", "TypeScript", source.as_bytes());
    syntax::dialect::WITHOUT_DIALECTS.set(false);
    assert!(!unprojected.is_some_and(|s| syntax::generics::binds(
        &s,
        at("T | undefined"),
        "T",
        false
    )));
}
