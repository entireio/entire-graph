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
            [
                "module M",
                "function M.add",
                "function helper",
                "function M.run"
            ],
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
        ["module M", "function helper", "function M.run"]
    );
    assert_eq!(calls(&inv), ["M.run -> helper"]);
}

#[test]
fn lua_module_tables_own_only_their_direct_functions() {
    let source = r#"
local Invoice = {}
local data = { amount = 3 }
function Invoice.total(self) return self.amount end
function Invoice:net() return Invoice.total(self) end
local Other = { new = function() end, ["read"] = function() end }
Other.save = function() end
Other["clear"] = function() end
local function inspect(Invoice)
    function Invoice.hidden() end
    return data
end
Other = data
function Other.late() end
return Invoice
"#;
    for path in ["invoice.lua", "invoice.luau"] {
        let inv = inventory(&[("Lua", path, source)]);
        assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
        let owners: Vec<_> = inv.files[0]
            .symbols
            .iter()
            .map(|s| {
                (
                    s.qualified_name.as_str(),
                    s.container_id.rsplit(':').next().unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            owners,
            [
                ("Invoice", ""),
                ("Invoice.total", "Invoice"),
                ("Invoice.net", "Invoice"),
                ("Other", ""),
                ("Other.new", "Other"),
                ("Other.read", "Other"),
                ("Other.save", "Other"),
                ("Other.clear", "Other"),
                ("inspect", ""),
                ("Invoice.hidden", ""),
                ("Other.late", ""),
            ]
        );
        assert!(calls(&inv)
            .iter()
            .any(|c| c == "Invoice.net -> Invoice.total"));
    }
}

#[test]
fn lua_separate_initialization_keeps_the_file_local_declaration() {
    for (path, ty) in [("lib.lua", ""), ("lib.luau", ": any")] {
        let source = format!(
            "local Invoice{ty}\nInvoice = {{}}\nfunction Invoice.ping() end\nreturn Invoice"
        );
        let mut inv = inventory(&[("Lua", path, &source)]);
        assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
        assert_eq!(
            symbols(&inv, path),
            ["module Invoice", "function Invoice.ping"]
        );
        let file = &mut inv.files[0];
        let table = &file.symbols[0];
        assert_eq!((table.start_line, table.end_line), (1, 1));
        assert_eq!(file.symbols[1].container_id, table.id);
        let rebuilt = syntax::module_sites::rebuild(file);
        let cold = file.module_sites.as_ref().map(|sites| &sites.lua_exports);
        assert!(cold.is_some_and(|exports| exports.contains_key("ping")));
        assert_eq!(cold, rebuilt.as_ref().map(|sites| &sites.lua_exports));

        for body in [
            "Global = {}; function Global.ping() end",
            "local A; do local A = {}; function A.ping() end end; return A",
            "local A; if c then A = {} end; return A",
            "local A; A = {amount = 42}",
        ] {
            let inv = inventory(&[("Lua", path, body)]);
            assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
            assert!(
                !symbols(&inv, path).iter().any(|s| s.starts_with("module ")),
                "{body}"
            );
        }
    }
}

#[test]
fn lua_alias_declarations_keep_the_table_owner_and_member_spelling() {
    for (path, ty) in [("lib.lua", ""), ("lib.luau", ": any")] {
        for tail in ["", "return Invoice"] {
            let source = format!(
                "local Invoice{ty} = {{}}; local writer{ty} = Invoice; \
                 function writer.ping() end; writer['read'] = function() end; \
                 local data = {{}}; local alias = data; alias.rate = 15; {tail}"
            );
            let inv = inventory(&[("Lua", path, &source)]);
            assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
            assert_eq!(
                symbols(&inv, path),
                [
                    "module Invoice",
                    "function writer.ping",
                    "function writer.read"
                ]
            );
            let rows = &inv.files[0].symbols;
            for member in &rows[1..] {
                assert_eq!(member.container_id, rows[0].id, "{source}");
            }
        }
    }
}

#[test]
fn lua_alias_members_can_sort_before_their_table() {
    for (path, ty) in [("lib.lua", ""), ("lib.luau", ": any")] {
        let source = format!(
            "local z{ty} = {{}}; local a{ty} = z; function a.ping() end; \
             local function helper() end; a['read'] = function() end; return z"
        );
        let mut inv = inventory(&[("Lua", path, &source)]);
        assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
        assert_eq!(
            symbols(&inv, path),
            [
                "function a.ping",
                "function a.read",
                "function helper",
                "module z"
            ]
        );
        let rows = &inv.files[0].symbols;
        assert!(rows[2].container_id.is_empty());
        let mut contains = Vec::new();
        crate::symbols::structural(&mut inv, &mut |r| {
            if r.kind == "CONTAINS" {
                contains.push((r.from_id, r.to_id));
            }
        });
        let rows = &inv.files[0].symbols;
        for member in &rows[..2] {
            assert_eq!(member.container_id, rows[3].id, "{source}");
        }
        assert_eq!(
            contains,
            [
                (rows[3].id.clone(), rows[0].id.clone()),
                (rows[3].id.clone(), rows[1].id.clone())
            ]
        );
    }
}

#[test]
fn lua_returned_alias_promotes_only_the_original_table() {
    for (path, alias) in [
        ("lib.lua", "local exported = M"),
        ("lib.luau", "local exported: any = M"),
    ] {
        let source = format!("local data = {{}}; local M = {{}}; {alias}; return exported");
        let inv = inventory(&[("Lua", path, &source)]);
        assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
        assert_eq!(symbols(&inv, path), ["module M"]);
    }
}

#[test]
fn lua_table_promotion_follows_file_bindings() {
    let source = r#"
local stale = {}
local stale = load()
local staleFn = {}
local function staleFn() end
local payload = { note = "function payload.run() end", nested = { f = function() end } }
local computed = {}
computed[key] = function() end
-- function payload.missing() end
local left, Export = payload.note, { value = 4 }
return (Export), stale, staleFn, payload.note, computed[key]
"#;
    let inv = inventory(&[("Lua", "export.lua", source)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    assert_eq!(
        symbols(&inv, "export.lua"),
        ["function staleFn", "module Export"]
    );

    let typed = "export type Entry = { amount: number }\nlocal Invoice: any = {}\nfunction Invoice.total(item: Entry): number\n  return item.amount\nend\n";
    for path in ["bill.lua", "bill.luau"] {
        let inv = inventory(&[("Lua", path, typed)]);
        assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
        assert_eq!(
            symbols(&inv, path),
            ["module Invoice", "function Invoice.total"]
        );
        let table = &inv.files[0].symbols[0];
        assert_eq!(
            (table.start_line, table.end_line, table.signature.as_str()),
            (2, 2, "local Invoice")
        );
        assert_eq!(inv.files[0].symbols[1].container_id.as_str(), table.id);
    }
}

#[test]
fn lua_table_initializer_and_function_calls_have_distinct_owners() {
    let source = "local function init() return 0 end\nlocal function read() return 1 end\nlocal Store = { value = init(), get = function() return read() end }\nreturn Store\n";
    let inv = inventory(&[("Lua", "store.lua", source)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    assert_eq!(
        calls(&inv),
        ["Store.get -> read", "repo:file:store.lua -> init"]
    );
}

#[test]
fn lua_file_blocks_track_writes_and_restore_shadowed_tables() {
    for path in ["blocks.lua", "blocks.luau"] {
        let source = r#"
local Data = {x=1}
do Data = 0 end
local M = {}
do
  function M.run() end
  do local M = {} function M.hidden() end end
  M.read = function() end
end
local Maybe = {}
if condition then Maybe = 0 end
local Kept = {}
do local Kept = 0 end
for Kept in iter() do Kept = 0 end
local Choice = {}
if condition then do Choice = nil end else function Choice.run() end end
Choice.late = function() end
return Data, Maybe, Kept
"#;
        let inv = inventory(&[("Lua", path, source)]);
        assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
        assert_eq!(
            symbols(&inv, path),
            [
                "module M",
                "function M.run",
                "function M.hidden",
                "function M.read",
                "module Kept",
                "module Choice",
                "function Choice.run",
            ]
        );
        let rows = &inv.files[0].symbols;
        assert_eq!(rows[1].container_id.as_str(), rows[0].id);
        assert!(rows[2].container_id.is_empty());
        assert_eq!(rows[3].container_id.as_str(), rows[0].id);
        assert_eq!(rows[6].container_id.as_str(), rows[5].id);
    }
}

#[test]
fn lua_same_line_members_keep_their_own_table_binding() {
    for path in ["tables.lua", "tables.luau"] {
        let src = "local M = { hidden = function() end }; function M.old() end; local M = {}; function M.run() end; return M";
        let inv = inventory(&[("Lua", path, src)]);
        assert!(inv.failures.is_empty(), "{path}: {:?}", failures(&inv));
        let rows = &inv.files[0].symbols;
        let tables: Vec<_> = rows.iter().filter(|s| s.kind == "module").collect();
        assert_eq!(tables.len(), 2);
        assert_ne!(tables[0].id, tables[1].id);
        for (member, index) in [("M.hidden", 0), ("M.old", 0), ("M.run", 1)] {
            let function = rows.iter().find(|s| s.qualified_name == member).unwrap();
            assert_eq!(function.container_id.as_str(), tables[index].id, "{member}");
        }
    }
}

#[test]
fn lua_table_does_not_contain_a_sibling_on_its_closing_line() {
    let src = "local M = {\n  x=1\n} local function helper() end\nfunction M.run() end\nreturn M";
    let mut inv = inventory(&[("Lua", "sibling.lua", src)]);
    assert_eq!(
        symbols(&inv, "sibling.lua"),
        ["module M", "function helper", "function M.run"]
    );
    assert!(inv.files[0].symbols[1].container_id.is_empty());
    let mut contains = Vec::new();
    crate::symbols::structural(&mut inv, &mut |r| {
        if r.kind == "CONTAINS" {
            contains.push((r.from_id, r.to_id))
        }
    });
    let rows = &inv.files[0].symbols;
    assert_eq!(contains, [(rows[0].id.clone(), rows[2].id.clone())]);
}

#[test]
fn lua_function_field_ends_before_a_same_line_helper() {
    for path in ["sibling.lua", "sibling.luau"] {
        let src = "local M = { run = function()\nend }; local function helper() end";
        let mut inv = inventory(&[("Lua", path, src)]);
        assert!(inv.failures.is_empty(), "{path}: {:?}", failures(&inv));
        assert_eq!(
            symbols(&inv, path),
            ["module M", "function M.run", "function helper"]
        );
        let mut contains = Vec::new();
        crate::symbols::structural(&mut inv, &mut |r| {
            if r.kind == "CONTAINS" {
                contains.push((r.from_id, r.to_id))
            }
        });
        let rows = &inv.files[0].symbols;
        assert!(rows[2].container_id.is_empty(), "{path}: {contains:?}");
        assert_eq!(contains, [(rows[0].id.clone(), rows[1].id.clone())]);

        // Inside the field, two declarations can occupy the same line too.
        let nested = "local M = { run = function() local function inner() end end }";
        let inv = inventory(&[("Lua", path, nested)]);
        let rows = &inv.files[0].symbols;
        assert_eq!(rows[2].name, "inner");
        assert_eq!(rows[2].container_id.as_str(), rows[1].id, "{path}");
    }
}

#[test]
fn lua_function_ownership_uses_both_byte_bounds_in_source_order() {
    for path in ["scope.lua", "scope.luau"] {
        let check = |src: &str, expected: &[(&str, &str)]| {
            let mut inv = inventory(&[("Lua", path, src)]);
            assert!(inv.failures.is_empty(), "{path}: {:?}", failures(&inv));
            let rows = &inv.files[0].symbols;
            assert_eq!(rows.len(), expected.len(), "{path}: {src}");
            let mut edges = Vec::new();
            for (row, &(name, owner)) in rows.iter().zip(expected) {
                assert_eq!(row.qualified_name, name, "{path}: {src}");
                if owner.is_empty() {
                    assert!(row.container_id.is_empty(), "{path}: {src}: {name}");
                } else {
                    let parent = rows.iter().find(|s| s.qualified_name == owner).unwrap();
                    assert_eq!(row.container_id.as_str(), parent.id, "{path}: {src}");
                    edges.push((parent.id.clone(), row.id.clone()));
                }
            }
            let mut contains = Vec::new();
            crate::symbols::structural(&mut inv, &mut |r| {
                if r.kind == "CONTAINS" {
                    contains.push((r.from_id, r.to_id));
                }
            });
            assert_eq!(contains, edges, "{path}: {src}");
        };
        // Symbol order stays canonical even when the owner follows its child.
        let siblings = &[("a", ""), ("b", "")];
        check("local function b() end local function a() end", siblings);
        check("local function a() end local function b() end", siblings);
        check(
            "local function z()\nend local function a() end",
            &[("z", ""), ("a", "")],
        );
        check(
            "local function a() local function z() end end",
            &[("a", ""), ("z", "a")],
        );
        check(
            "local function z() local function a() end end",
            &[("a", "z"), ("z", "")],
        );
        check(
            "local function z() local function b() local function a() end end local function c() end end",
            &[("a", "b"), ("b", "z"), ("c", "z"), ("z", "")],
        );
        check(
            "local z = { run = function() local function a() end end }; local function b() end",
            &[("a", "z.run"), ("b", ""), ("z", ""), ("z.run", "z")],
        );
    }
}

#[test]
fn lua_incomplete_bracket_writes_keep_the_diagnostic_and_unrelated_calls() {
    // These grammars can absorb the opening bracket into an adjacent
    // block comment, leaving a recovered string call and an ERROR node.
    let keep = &["use -> keep"][..];
    let both = &["use -> keep", "use -> send"][..];
    for ext in ["lua", "luau"] {
        for (write, expected) in [
            ("M[--[[field]] 'sub'][--[[key]] 'ping'] = nil", keep),
            ("M.sub[--[[key]] 'ping'] = nil", keep),
            ("M[--[[field]] 'sub'].ping = nil", keep),
            ("M.sub[--[[key]] 'other'] = nil", both),
            ("M[--[[field]] 'sub'].other = nil", both),
            ("N.sub[--[[key]] 'ping'] = nil", both),
        ] {
            let lib = format!(
                "local function send() end; local function keep() end; \
                 local M = {{ sub = {{}}, keep = keep }}; local N = {{ sub = {{}} }}; \
                 M.sub.ping = send; {write}; return M"
            );
            let client = "local p = require('./lib')\nfunction use() p.sub.ping() p.keep() end";
            let inv = inventory(&[
                ("Lua", &format!("lib.{ext}"), &lib),
                ("Lua", &format!("main.{ext}"), client),
            ]);
            assert_eq!(inv.failures.len(), 1, "{ext}: {write}");
            assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
            assert_eq!(calls(&inv), expected, "{ext}: {write}");
        }
    }
}

#[test]
fn lua_parallel_assignment_resolves_members_before_rebinding() {
    for assignment in [
        "T, T.run = nil, function() end",
        "T.run, T = function() end, nil",
    ] {
        let src = format!("local T = {{}}\n{assignment}\nT.late = function() end");
        let inv = inventory(&[("Lua", "parallel.lua", &src)]);
        assert_eq!(
            symbols(&inv, "parallel.lua"),
            ["module T", "function T.run"]
        );
        let rows = &inv.files[0].symbols;
        assert_eq!(rows[1].container_id.as_str(), rows[0].id);
    }
}

#[test]
fn lua_nested_function_does_not_replace_a_module_binding() {
    let source = "local Invoice = {}\nlocal function nested()\n  local function Invoice() end\nend\nfunction Invoice.total() end\n";
    let inv = inventory(&[("Lua", "invoice.lua", source)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    let total = inv.files[0]
        .symbols
        .iter()
        .find(|s| s.qualified_name == "Invoice.total")
        .unwrap();
    assert_eq!(
        total.container_id.as_str(),
        "repo:Lua:invoice.lua:module:Invoice"
    );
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
fn lua_alias_exports_survive_cache_rebuild() {
    for (path, alias) in [("lib.lua", "local a = M"), ("lib.luau", "local a: any = M")] {
        let source = format!(
            "local M = {{}}; function M.ping() end; function M.drop() end; \
             {alias}; a.drop = nil; return a"
        );
        let mut inv = inventory(&[("Lua", path, &source)]);
        assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
        let file = &mut inv.files[0];
        let rebuilt = syntax::module_sites::rebuild(file);
        let cold = file.module_sites.as_ref().map(|sites| &sites.lua_exports);
        assert!(cold.is_some_and(|exports| exports.len() == 1 && exports.contains_key("ping")));
        assert_eq!(cold, rebuilt.as_ref().map(|sites| &sites.lua_exports));
    }
}

#[test]
fn lua_array_aliases_invalidate_named_exports_on_cold_and_cached_reads() {
    for (path, ty) in [("lib.lua", ""), ("lib.luau", ": any")] {
        let source = format!(
            "local other = {{read = function() end}}; \
             local M{ty} = {{other, [3] = other, keep = function() end, ping = function() end}}; \
             local holders{ty} = {{M}}; holders[1].ping = nil; return M"
        );
        let mut inv = inventory(&[("Lua", path, &source)]);
        assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
        let file = &mut inv.files[0];
        let rebuilt = syntax::module_sites::rebuild(file);
        let cold = file.module_sites.as_ref().map(|sites| &sites.lua_exports);
        assert!(cold.is_some_and(|exports| exports.len() == 1 && exports.contains_key("keep")));
        assert_eq!(cold, rebuilt.as_ref().map(|sites| &sites.lua_exports));
        assert!(!file.symbols.iter().any(|s| s.qualified_name == "holders"));
    }
}

#[test]
fn lua_conditional_alias_limit_preserves_cache_and_ownership() {
    for path in ["lib.lua", "lib.luau"] {
        for (width, write, expected) in [
            (64, "b.ping = nil", &["keep"][..]),
            (64, "b.other = nil", &["keep", "ping"][..]),
            (
                65,
                "M, b.ping = { ping = send }, nil; function M.keep() end",
                &["keep", "ping"][..],
            ),
            (
                65,
                "M.sub, b.ping = { ping = send }, nil",
                &["keep", "sub.ping"][..],
            ),
            (65, "b.ping = nil", &["keep"][..]),
            (65, "function b:ping() end", &["keep"][..]),
            (65, "b['ping'] = nil", &["keep"][..]),
            (65, "b.other = nil", &["keep", "ping"][..]),
            (65, "b[key] = nil", &[][..]),
            (65, "b.ping = nil; M.ping = send", &["keep", "ping"][..]),
            (
                65,
                "b.ping = nil; M.ping = send; d.ping = nil",
                &["keep"][..],
            ),
            (
                65,
                "local x; while c do x.ping = nil; x = d end",
                &["keep"][..],
            ),
            (65, "b = {}; b.ping = nil", &["keep", "ping"][..]),
            (
                65,
                "do local b = {}; b.ping = nil end",
                &["keep", "ping"][..],
            ),
        ] {
            let mut source = "local function send() end; local M = {}; function M.ping() end; \
                              function M.keep() end; local a; "
                .to_owned();
            for i in 1..width {
                source.push_str(&format!("local t{i} = {{}}; "));
            }
            for i in 1..width {
                let keyword = if i == 1 { "if" } else { "elseif" };
                source.push_str(&format!("{keyword} c{i} then a = t{i} "));
            }
            source.push_str("else a = M end; local b, d; if flag then b = a; d = a end; ");
            source.push_str(write);
            source.push_str("; return M");
            let mut inv = inventory(&[("Lua", path, &source)]);
            assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
            let file = &mut inv.files[0];
            let rebuilt = syntax::module_sites::rebuild(file);
            let Some(cold) = file.module_sites.as_ref().map(|sites| &sites.lua_exports) else {
                panic!("no module sites for {path}");
            };
            assert_eq!(Some(cold), rebuilt.as_ref().map(|sites| &sites.lua_exports));
            assert_eq!(
                cold.keys().map(String::as_str).collect::<Vec<_>>(),
                expected,
                "{path} {width} receivers, {write}"
            );
            let module = file.symbols.iter().find(|s| s.qualified_name == "M");
            let keep = file.symbols.iter().find(|s| s.qualified_name == "M.keep");
            assert!(module
                .zip(keep)
                .is_some_and(|(m, f)| f.container_id == m.id));
        }
    }
}

#[test]
fn lua_nested_exports_and_loop_limits_survive_cache_rebuild() {
    for path in ["lib.lua", "lib.luau"] {
        // Each independent loop adds one receiver and needs one revisit.
        // On the first visit x cannot reach M.sub. Skipping the last
        // revisit without discarding uncertain facts would retain sub.keep.
        for (count, complete) in [(0, true), (32, true), (33, false)] {
            let mut loops = "do local x; while c do x = M end end; ".repeat(count.min(32));
            if count > 32 {
                loops.push_str("local x = {}; while c do x.keep = nil; x = M.sub end;");
            }
            let source = format!(
                "local function ping() end; local f = ping; local M = {{ sub = {{}} }}; \
                 M.sub.drop = f; local a = M.sub; a.drop = nil; a.keep = f; \
                 {loops} M.after = function() end; return M"
            );
            let mut inv = inventory(&[("Lua", path, &source)]);
            assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
            let file = &mut inv.files[0];
            let rebuilt = syntax::module_sites::rebuild(file);
            let Some(cold) = file.module_sites.as_ref().map(|sites| &sites.lua_exports) else {
                panic!("no module sites for {path}");
            };
            assert_eq!(Some(cold), rebuilt.as_ref().map(|sites| &sites.lua_exports));
            if complete {
                assert_eq!(
                    cold.keys().map(String::as_str).collect::<Vec<_>>(),
                    ["after", "sub.keep"]
                );
            } else {
                assert!(
                    cold.is_empty(),
                    "{path} retained uncertain exports {cold:?}"
                );
            }
            let owner = file.symbols.iter().find(|s| s.qualified_name == "M");
            let after = file.symbols.iter().find(|s| s.qualified_name == "M.after");
            assert!(owner
                .zip(after)
                .is_some_and(|(m, f)| f.container_id == m.id));
        }
    }
}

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

const INTERPOLATED: &str = "--!strict
local Obj = {}
function Obj:m(): number return 1 end
local function sum(a: number, b: number): number return a + b end
local function one(): number return 1 end
local function two(): number return 2 end
local function wrap(t: any): any return t end
local function inner(x: number): number return x end

local function plain(): string
  return `x {sum(1, 2)}`
end
local function printed()
  print(`a {sum(5, 6)} b`)
end
local function several(): string
  return `{one()} and {two()}`
end
local function braces(): string
  return `{wrap({ inner(1) })}`
end
local function spanning(): string
  return `first line \\
{two()} on the second`
end
local function escaped(): string
  return `\\{one()} is literal, {two()} is not`
end
local function method(): string
  return `{Obj:m()}`
end
local function nesting(): string
  return `outer {wrap(`inner {inner(2)}`)}`
end
local function control(): string
  return `one() and sum(1, 2) stay text`
end
return Obj
";

// Calls by enclosing function to symbols of this file, with the lines of
// the call-site evidence.
fn internal_calls(inv: &Inventory) -> std::collections::BTreeMap<String, Vec<(String, usize)>> {
    let name = |id: &str| {
        inv.files
            .iter()
            .flat_map(|f| &f.symbols)
            .find(|s| s.id == id)
            .map(|s| s.qualified_name.clone())
    };
    let mut got = std::collections::BTreeMap::<String, Vec<(String, usize)>>::new();
    edges::resolve(inv, &mut |r| {
        if r.kind != "CALLS" {
            return;
        }
        if let (Some(from), Some(to)) = (name(&r.from_id), name(&r.to_id)) {
            let line = r.evidence.first().map_or(0, |e| e.start_line);
            got.entry(from).or_default().push((to, line));
        }
    });
    for calls in got.values_mut() {
        calls.sort();
    }
    got
}

// Every call inside the braces of a Luau interpolated string is a call of the
// enclosing function; text outside the braces never is.
#[test]
fn calls_inside_interpolated_strings_get_edges() {
    let inv = inventory(&[("Lua", "interp.luau", INTERPOLATED)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    let calls = internal_calls(&inv);
    let callees = |from: &str| -> Vec<&str> {
        calls
            .get(from)
            .map(|c| c.iter().map(|(to, _)| to.as_str()).collect())
            .unwrap_or_default()
    };
    assert_eq!(callees("plain"), ["sum"]);
    assert_eq!(callees("printed"), ["sum"]);
    assert_eq!(callees("several"), ["one", "two"]);
    assert_eq!(callees("braces"), ["inner", "wrap"]);
    assert_eq!(callees("spanning"), ["two"]);
    assert_eq!(callees("escaped"), ["two"]);
    assert_eq!(callees("method"), ["Obj.m"]);
    assert_eq!(callees("nesting"), ["inner", "wrap"]);
    assert!(callees("control").is_empty(), "{calls:?}");
    // Each edge carries its enclosing function's own line span.
    let symbol = |name: &str| {
        inv.files[0]
            .symbols
            .iter()
            .find(|s| s.qualified_name == name)
            .unwrap()
    };
    for (from, edges) in &calls {
        for (_, line) in edges {
            let s = symbol(from);
            assert!(
                (s.start_line..=s.end_line).contains(line),
                "{from} edge at line {line} outside {}-{}",
                s.start_line,
                s.end_line
            );
        }
    }
}

// Control: in a plain Lua file, which the Lua grammar accepts, a backtick in a
// string or comment changes nothing and reaches no dialect grammar.
#[test]
fn a_backtick_in_valid_lua_changes_no_call() {
    let source = "-- `pretend {one()}` in a comment\nlocal function one() return 1 end\nlocal function run()\n  local s = \"`{one()}`\"\n  return s\nend\nreturn run\n";
    let inv = inventory(&[("Lua", "plain-backtick.lua", source)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    assert!(internal_calls(&inv).get("run").is_none());
    assert!(
        syntax::dialect::relation_text("Lua", "plain-backtick.lua", source.as_bytes()).is_none()
    );
    assert!(!dialect_parsed(source));
}

// `import lazy` only defers loading; it binds names exactly as `import` does,
// so a call through it resolves through the import, not by name alone.
#[test]
fn arkts_lazy_import_binds_like_an_import() {
    let store =
        "export class Store {\n  static load(): void {}\n}\nexport function make(): void {}\n";
    // Same names in another file: a name-only match would be ambiguous.
    let decoy =
        "export class Store {\n  static load(): void {}\n}\nexport function make(): void {}\n";
    let page = |import: &str| {
        format!("{import} {{ Store, make }} from './store'\n@Component\nstruct Page {{\n  build() {{ Text('x') }}\n  run(): void {{\n    make()\n    Store.load()\n  }}\n}}\n")
    };
    let mut results = Vec::new();
    for import in ["import", "import lazy"] {
        let inv = inventory(&[
            ("TypeScript", "pages/store.ets", store),
            ("TypeScript", "pages/decoy.ets", decoy),
            ("TypeScript", "pages/Page.ets", &page(import)),
        ]);
        assert!(inv.failures.is_empty(), "{import}: {:?}", failures(&inv));
        let mut got = Vec::new();
        edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && r.from_id.ends_with(":method:Page.run") {
                got.push((
                    r.to_id.rsplit_once(":TypeScript:").unwrap().1.to_owned(),
                    r.resolution.clone(),
                ));
            }
        });
        got.sort();
        assert!(
            !got.is_empty() && got.iter().all(|(to, _)| to.starts_with("pages/store.ets:")),
            "{import}: {got:?}"
        );
        results.push(got);
    }
    // The lazy import resolves exactly as the plain one.
    assert_eq!(results[0], results[1]);
}

// A full index computes a file's relation text once, however many relation
// scans read it.
#[test]
fn relation_text_is_computed_once_per_file() {
    let source = "-- relation-text-once\nlocal function sum(a: number, b: number): number return a + b end\nlocal function run(): string\n  return `x {sum(1, 2)}`\nend\nreturn run\n";
    let inv = inventory(&[("Lua", "once.luau", source)]);
    let before = syntax::dialect::DIALECT_PARSES
        .lock()
        .unwrap()
        .iter()
        .filter(|seen| *seen == source.as_bytes())
        .count();
    for _ in 0..3 {
        edges::resolve(&inv, &mut |_| {});
    }
    let after = syntax::dialect::DIALECT_PARSES
        .lock()
        .unwrap()
        .iter()
        .filter(|seen| *seen == source.as_bytes())
        .count();
    // One dialect parse for the declarations, at most one for the relation
    // text, none for each further resolution.
    assert!(after - before <= 1, "{before} -> {after}");
    assert!(inv.files[0]
        .relation_text
        .get()
        .is_some_and(Option::is_some));
}

// An `if` statement's `elseif` and `else` stay as written in a Luau file; only
// an `if` expression's clauses become `or`.
#[test]
fn luau_if_statements_keep_their_clauses() {
    let source = "local function pick(n: number): number
  if n > 2 then
    return one()
  elseif n > 1 then
    return two()
  else
    return n
  end
end
local function one(): number return 1 end
local function two(): number return 2 end
local function expr(n: number): number
  return if n > 1 then one() elseif n > 0 then two() else 0
end
return pick
";
    let inv = inventory(&[("Lua", "branches.luau", source)]);
    assert!(inv.failures.is_empty(), "{:?}", failures(&inv));
    let calls = internal_calls(&inv);
    let callees =
        |from: &str| -> Vec<&str> { calls[from].iter().map(|(to, _)| to.as_str()).collect() };
    assert_eq!(callees("pick"), ["one", "two"]);
    assert_eq!(callees("expr"), ["one", "two"]);
    let mut out = source.as_bytes().to_vec();
    assert_eq!(
        syntax::dialect::Dialect::Luau.project(source.as_bytes(), &mut out),
        Some(true)
    );
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("  elseif n > 1 then\n") && text.contains("  else\n"),
        "{text}"
    );
    assert!(
        text.contains("   n > 1 and  one() or     n > 0 and  two() or   0"),
        "{text}"
    );
}

#[test]
fn rattle_contract_proof_and_ghost_bindings() {
    let source = include_str!("../../../internal/sem/testdata/langmatrix/rattle/ledger.rt");
    let mut inv = inventory(&[("Rattle", "ledger.rt", source)]);
    assert!(failures(&inv).is_empty(), "{:?}", failures(&inv));
    let names = symbols(&inv, "ledger.rt");
    for want in ["ghost Budget", "ghost cap", "ghost within", "logic l"] {
        assert!(names.iter().any(|s| s == want), "{names:?}");
    }
    assert!(!names
        .iter()
        .any(|s| s.contains("Fake") || s.contains("Fiction")));
    let mut edges = vec![];
    resolve_base_relations(&mut inv, |r| {
        if r.kind.starts_with("X-ENTIRE:") || r.kind == "CALLS" {
            edges.push(format!(
                "{} {} {}",
                r.from_id.rsplit(':').next().unwrap_or_default(),
                r.kind,
                r.to_id.rsplit(':').next().unwrap_or_default()
            ));
        }
    });
    for want in [
        "reserve X-ENTIRE:CONTRACT_REFERENCE accepts",
        "check X-ENTIRE:PROOF_REFERENCE accepts",
        "reserve X-ENTIRE:GHOST_USE within",
        "reserve X-ENTIRE:GHOST_USE cap",
        "reserve X-ENTIRE:GHOST_USE Budget",
        "ordinary CALLS accepts",
    ] {
        assert!(
            edges.iter().any(|e| e == want),
            "{want} missing in {edges:?}"
        );
    }
    assert!(
        !edges.iter().any(|s| s.contains("ignored")
            || s.starts_with("control ")
            || s.contains(" CALLS ") && !s.starts_with("ordinary ")),
        "{edges:?}"
    );
}

fn rust_shape(language: &str, path: &str, src: &str) -> Vec<String> {
    let mut inv = inventory(&[(language, path, src)]);
    let normalize = |s: String| {
        s.replace(":Rattle:", ":Rust:")
            .replace("\"Rattle\"", "\"Rust\"")
            .replace(".rt:", ".rs:")
            .replace(".rt\"", ".rs\"")
    };
    let mut rows: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| normalize(serde_json::to_string(s).unwrap()))
        .collect();
    resolve_base_relations(&mut inv, |r| {
        rows.push(normalize(serde_json::to_string(&r).unwrap()))
    });
    rows.sort();
    rows
}

#[test]
fn rattle_rust_shape_matches_rust() {
    let words = "mod ghost { pub fn ensures(requires:u8) -> u8 { requires } } fn sample() -> u8 { ghost::ensures(1) }";
    assert_eq!(
        rust_shape("Rust", "src/lib.rs", words),
        rust_shape("Rattle", "src/lib.rt", words)
    );
    let source = r#"
        mod inner { pub const N: u8 = 3; }
        use inner::N;
        type Count = u8;
        enum State { Active, Closed }
        struct Ledger { amount: Count }
        trait Read { fn get(&self) -> Count; }
        impl Read for Ledger { fn get(&self) -> Count { self.amount } }
        macro_rules! amount { () => { N } }
        fn read(x: Ledger) -> Count { x.get() }
        fn run(x: Ledger) -> Count { read(x) }
    "#;
    assert_eq!(
        rust_shape("Rust", "src/lib.rs", source),
        rust_shape("Rattle", "src/lib.rt", source)
    );
}

#[test]
fn rattle_reports_invalid_syntax() {
    for source in [
        "fn bad() requires { x ",
        "fn bad() { prove! { {- { -} x }; }",
        "fn bad() { let requires = 1; }",
        "fn bad() { x < y < z }",
        r#"fn bad() { "\q" }"#,
    ] {
        let inv = inventory(&[("Rattle", "bad.rt", source)]);
        assert!(
            inv.failures.iter().any(|d| d.code == "E_PARSE_ERROR"),
            "{source}"
        );
    }
}

#[test]
fn rattle_embedded_syntax_errors_are_reported_during_extraction() {
    // These delimiters balance in the outer grammar. Extraction must catch
    // the embedded error even when the caller never asks for relations.
    for source in [
        "fn bad() requires { ( } {}",
        "fn bad() requires { true } ensures { ) } {}",
        "fn bad() { prove! { ( }; }",
        "ghost { ( };",
        "ghost Bad: { ( } = { value };",
        "ghost Bad: { Type } = { ( };",
        "struct S { ghost bad: { ( } }",
    ] {
        let src = format!("fn kept() {{}}\n{source}");
        let parsed = syntax::parse("bad.rt", "Rattle", src.as_bytes());
        assert_eq!(parsed.failures.len(), 1, "{source}: {:?}", parsed.failures);
        let error = &parsed.failures[0];
        assert_eq!(error.code, "E_PARSE_ERROR");
        assert_eq!(error.file_path, "bad.rt");
        assert!(
            error.detail.contains("embedded AnTT") && error.detail.contains("line 2"),
            "{source}: {error:?}"
        );
        assert!(parsed.entities.iter().any(|e| e.name == "kept"));
    }

    let valid = "fn good() requires { (true) } ensures { true } { prove! { {- ( -} true }; }";
    let parsed = syntax::parse("good.rt", "Rattle", valid.as_bytes());
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
}

// Exercise each Rattle-only diagnostic in normal CI without an upstream
// checkout. Require its reason so a generic recovery error cannot pass.
#[test]
fn rattle_diagnostic_reasons_and_controls() {
    for (source, reason) in [
        (
            "fn bad() { let requires = 1; }",
            "reserved contract keyword used as a name",
        ),
        (
            "fn bad() { prove! { {- { -} x }; }",
            "unbalanced braces in an embedded proof comment",
        ),
        ("fn bad() {\n x < y < z\n}", "chained comparison"),
        (r#"fn bad() { "\q" }"#, "invalid escape sequence"),
    ] {
        let parsed = syntax::parse("bad.rt", "Rattle", source.as_bytes());
        assert!(
            parsed
                .failures
                .iter()
                .any(|d| d.code == "E_PARSE_ERROR" && d.detail.contains(reason)),
            "{reason}: {:?}",
            parsed.failures
        );
    }
    let valid = r#"fn good() { let label = "\n"; (x < y) && (y < z); prove! { {- {} -} x }; }"#;
    let parsed = syntax::parse("good.rt", "Rattle", valid.as_bytes());
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    for src in [
        "fn run() { let ghost = 1; }",
        "fn requires() {} fn run() { requires(); }",
    ] {
        assert_eq!(
            rust_shape("Rust", "src/lib.rs", src),
            rust_shape("Rattle", "src/lib.rt", src)
        );
    }
}

// Opt-in audit of an ephemeral checkout. Keep upstream source out of fixtures.
// Syntax recovery and dialect equivalence need the actual inputs because the
// distribution of macros and embedded terms changes across upstream revisions.
#[test]
#[ignore = "set RATTLE_CHECKOUT to a local checkout of anthropics/rattle"]
fn audit_upstream_dialect() {
    let root = std::path::PathBuf::from(std::env::var_os("RATTLE_CHECKOUT").unwrap());
    let files = std::process::Command::new("git")
        .current_dir(&root)
        .args(["ls-files", "-z", "*.rt", "rattle/tests/dialect/*.rs"])
        .output()
        .unwrap();
    assert!(files.status.success());
    let mut counts = [0; 3];
    let mut errors = vec![];
    let mut different = vec![];
    for path in std::str::from_utf8(&files.stdout)
        .unwrap()
        .split_terminator('\0')
    {
        let source = std::fs::read(root.join(path)).unwrap();
        if let Some(stem) = path.strip_suffix(".rs") {
            counts[0] += 1;
            let source = std::str::from_utf8(&source).unwrap();
            if rust_shape("Rust", path, source)
                != rust_shape("Rattle", &format!("{stem}.rt"), source)
            {
                different.push(path);
            }
            continue;
        }
        let negative = path.starts_with("rattle/tests/errors/");
        counts[1 + usize::from(negative)] += 1;
        let parsed = syntax::parse(path, "Rattle", &source);
        if !parsed.failures.is_empty() {
            println!("diagnostic {path} {:?}", parsed.failures);
            // This deliberately invalid mirror lies outside tests/errors.
            // Only its upstream documented syntax error is expected.
            let mirrored_error = path == "rattle/third_party/rust/tests/errors/bodies.rt"
                && parsed.failures.len() == 1
                && parsed.failures[0].code == "E_PARSE_ERROR"
                && parsed.failures[0].detail == "chained comparison at line 7";
            if !negative && !mirrored_error {
                errors.push(path);
            }
        }
    }
    println!(
        "dialect {}, ordinary {}, errors {}",
        counts[0], counts[1], counts[2]
    );
    assert!(counts.iter().all(|&n| n > 0));
    assert!(
        different.is_empty() && errors.is_empty(),
        "different {different:?}, errors {errors:?}"
    );
}

#[test]
fn rattle_extension_case_preserves_ghost_bindings_and_source_paths() {
    let src = "ghost Budget = { ℕ }; fn run() { prove! { Budget }; }";
    for path in ["spec.rt", "spec.RT", "spec.Rt", "spec.rT"] {
        let mut inv = inventory(&[("Rattle", path, src)]);
        assert!(inv.failures.is_empty(), "{path}: {:?}", inv.failures);
        assert!(
            symbols(&inv, path)
                .iter()
                .any(|name| name == "ghost Budget"),
            "{path}"
        );
        let mut kinds = Vec::new();
        resolve_base_relations(&mut inv, |r| {
            if r.kind.starts_with("X-ENTIRE:") {
                assert!(
                    r.from_id.ends_with(":run") && r.to_id.ends_with(":Budget"),
                    "{r:?}"
                );
                assert!(r.evidence.iter().any(|e| e.file_path == path), "{r:?}");
                kinds.push(r.kind);
            }
        });
        kinds.sort();
        assert_eq!(
            kinds,
            ["X-ENTIRE:GHOST_USE", "X-ENTIRE:PROOF_REFERENCE"],
            "{path}"
        );
    }
}

#[test]
fn rattle_case_variants_do_not_share_runtime_paths() {
    let mut inv = inventory(&[
        ("Rattle", "spec.rt", "fn a() {} fn first() { a(); }"),
        ("Rattle", "spec.RT", "fn b() {} fn second() { b(); }"),
    ]);
    let mut sources = Vec::new();
    resolve_base_relations(&mut inv, |r| {
        if r.kind == "CALLS" {
            for e in &r.evidence {
                assert!(r.from_id.contains(&e.file_path), "{r:?}");
                sources.push(e.file_path.clone());
            }
        }
    });
    sources.sort();
    assert_eq!(sources, ["spec.RT", "spec.rt"]);
}

#[test]
fn rattle_module_paths_preserve_sources_and_prefer_rust_siblings() {
    let root = "mod foo;\nuse crate::foo::bar;\nfn run() { bar(); }\n";
    for (lib, module, sibling) in [
        ("src/lib.rt", "src/foo.rt", false),
        ("src/lib.rt", "src/foo.rt", true),
        ("src/lib.RT", "src/foo.rT", false),
        ("src/lib.RT", "src/foo.rT", true),
    ] {
        let mut files = vec![("Rattle", lib, root), ("Rattle", module, "pub fn bar() {}")];
        if sibling {
            files.push(("Rust", "src/foo.rs", "pub fn bar() {}"));
        }
        let mut inv = inventory(&files);
        let mut edges = Vec::new();
        resolve_base_relations(&mut inv, |r| {
            if matches!(r.kind.as_str(), "CALLS" | "IMPORTS") {
                edges.push(r);
            }
        });
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for (file, (language, path, src)) in inv.files.iter().zip(files) {
            assert_eq!(file.path, path);
            assert_eq!(file.content, src.as_bytes());
            assert_eq!(file.language, language);
            assert!(file.symbols.iter().all(|s| s.file_path == path));
        }
        let target = if sibling { "src/foo.rs" } else { module };
        for kind in ["CALLS", "IMPORTS"] {
            assert!(
                edges.iter().any(|r| r.kind == kind
                    && r.to_id.contains(target)
                    && r.evidence.iter().any(|e| e.file_path == lib)),
                "{kind}: {edges:?}"
            );
        }
        assert!(edges
            .iter()
            .all(|r| r.evidence.iter().all(|e| e.file_path != "src/lib.rs")));
    }
}

#[test]
fn rattle_explicit_module_paths_preserve_bindings_and_sites() {
    for (relative, target) in [
        ("impls.rt", "src/impls.rt"),
        ("./generated/impls.RT", "src/generated/impls.RT"),
    ] {
        let root = format!(
            "#[path = \"{relative}\"]\nmod api;\nuse crate::api::target;\nfn run() {{ target(); }}"
        );
        let files = [
            ("src/lib.rt", root.as_str()),
            (target, "pub fn target() {}"),
        ];
        let mut inv = Inventory {
            full: true,
            key: "repo".into(),
            files: files
                .iter()
                .map(|(path, src)| File {
                    path: (*path).into(),
                    id: format!("repo:file:{path}"),
                    language: "Rattle".into(),
                    content: src.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        populate_for_provider(&mut inv, 1, false, true);
        let mut edges = Vec::new();
        let sites = std::cell::RefCell::new(Vec::new());
        resolve_with_sites(
            &mut inv,
            |r| {
                if matches!(r.kind.as_str(), "IMPORTS" | "CALLS") {
                    edges.push(r);
                }
            },
            Some(&|frame| {
                if frame.kind == "CALLS" {
                    for range in frame.sites {
                        sites.borrow_mut().push((
                            frame.file_path.to_owned(),
                            range,
                            frame.to_id.to_owned(),
                        ));
                    }
                }
            }),
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let callee = format!("repo:Rattle:{target}:function:target");
        assert_eq!(
            sites.into_inner(),
            [("src/lib.rt".to_owned(), [3, 11, 3, 17], callee.clone())]
        );
        for (kind, expected) in [
            ("IMPORTS", format!("repo:file:{target}")),
            ("CALLS", callee),
        ] {
            assert!(
                edges.iter().any(|r| r.kind == kind
                    && r.to_id == expected
                    && r.resolution == "import_resolved"
                    && r.evidence.iter().any(|e| e.file_path == "src/lib.rt")),
                "{kind}: {edges:?}"
            );
        }
        for (path, src) in files {
            let file = inv.files.iter().find(|f| f.path == path).unwrap();
            assert_eq!(file.content, src.as_bytes());
            assert_eq!(file.language, "Rattle");
            assert!(file.symbols.iter().all(|s| s.file_path == path));
        }
    }
}

#[test]
fn rattle_explicit_module_paths_never_guess_an_alias() {
    let root = "#[path = \"impls.rt\"]\nmod api;\nuse crate::api::target;\nfn run() { target(); }";
    for (other, sibling, present) in [
        ("Rust", "src/impls.rs", false),
        ("Rust", "src/impls.rs", true),
        ("Rattle", "src/impls.RT", true),
    ] {
        let mut files = vec![
            ("Rattle", "src/lib.rt", root),
            (other, sibling, "pub fn target() {}"),
        ];
        if present {
            files.push(("Rattle", "src/impls.rt", "pub fn target() {}"));
        }
        let mut inv = inventory(&files);
        resolve_base_relations(&mut inv, |r| {
            if matches!(r.kind.as_str(), "CALLS" | "IMPORTS") {
                assert!(!r.to_id.contains(sibling), "{r:?}");
            }
        });
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    }
}

#[test]
fn rattle_pattern_shadowing_is_branch_local() {
    let src = r#"fn accepts() {}
fn run() {
    for accepts in xs { prove! { accepts }; }
    match xs {
        Some(accepts) => { prove! { accepts }; }
        _ => { prove! { accepts }; }
    }
    if let Some(accepts) = xs { prove! { accepts }; }
    else { prove! { accepts }; }
    while let Some(accepts) = xs { prove! { accepts }; }
    prove! { accepts };
}"#;
    let mut inv = inventory(&[("Rattle", "branches.rt", src)]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut lines = Vec::new();
    resolve_base_relations(&mut inv, |r| {
        if r.kind == "X-ENTIRE:PROOF_REFERENCE" && r.to_id.ends_with(":accepts") {
            lines.extend(r.evidence.iter().map(|e| e.start_line));
        }
    });
    lines.sort_unstable();
    assert_eq!(lines, [6, 9, 11]);
}

#[test]
fn rattle_generic_shadowing_is_owner_local() {
    let src = r#"fn n() {}
fn f<const n: usize>() requires { n ≡ 1 } { prove! { n }; }
fn typed<n>() requires { n } {}
fn leveled<level n>() { prove! { n }; }
struct Wrapper<const n: usize>;
impl<const n: usize> Wrapper<n> {
    fn check() requires { n } { prove! { n }; }
}
trait Example<const n: usize> {
    fn method() requires { n } { prove! { n }; }
}
fn sibling() requires { n } { prove! { n }; }
fn lifetime<'n>() requires { n } {}
fn bound<T: n>() { prove! { n }; }
trait Defaulted<T = n> { fn visible() requires { n }; }"#;
    let mut inv = inventory(&[("Rattle", "generics.rt", src)]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut lines = Vec::new();
    resolve_base_relations(&mut inv, |r| {
        if r.kind.starts_with("X-ENTIRE:") && r.to_id.ends_with(":n") {
            lines.extend(r.evidence.iter().map(|e| (e.start_line, r.kind.clone())));
        }
    });
    lines.sort();
    assert_eq!(
        lines,
        [
            (12, "X-ENTIRE:CONTRACT_REFERENCE".into()),
            (12, "X-ENTIRE:PROOF_REFERENCE".into()),
            (13, "X-ENTIRE:CONTRACT_REFERENCE".into()),
            (14, "X-ENTIRE:PROOF_REFERENCE".into()),
            (15, "X-ENTIRE:CONTRACT_REFERENCE".into()),
        ]
    );

    let plain = "fn n() {} fn f<const n: usize>() -> usize { n } fn sibling() { n(); }";
    assert_eq!(
        rust_shape("Rust", "src/lib.rs", plain),
        rust_shape("Rattle", "src/lib.rt", plain)
    );
}

#[test]
fn rattle_import_shadowing_is_block_local() {
    let src = r#"fn accepts() {}
fn direct() { use other::accepts; prove! { accepts }; }
fn alias() { use other::item as accepts; prove! { accepts }; }
fn grouped() { use other::{item, nested::{accepts}}; prove! { accepts }; }
fn module() { use other::accepts::{self, item}; prove! { accepts }; }
fn glob() { use other::*; prove! { accepts }; }
fn before() { prove! { accepts }; use other::accepts; }
fn renamed() { use other::accepts as item; prove! { accepts }; }
fn sibling() {
    { use other::accepts; prove! { accepts }; }
    prove! { accepts };
}
fn contract() requires { accepts } { use other::accepts; prove! { accepts }; }"#;
    let mut inv = inventory(&[("Rattle", "imports.rt", src)]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut lines = Vec::new();
    resolve_base_relations(&mut inv, |r| {
        if r.kind.starts_with("X-ENTIRE:") && r.to_id.ends_with(":accepts") {
            lines.extend(r.evidence.iter().map(|e| (e.start_line, r.kind.clone())));
        }
    });
    lines.sort();
    assert_eq!(
        lines,
        [
            (8, "X-ENTIRE:PROOF_REFERENCE".into()),
            (11, "X-ENTIRE:PROOF_REFERENCE".into()),
            (13, "X-ENTIRE:CONTRACT_REFERENCE".into()),
        ]
    );
}

#[test]
fn rattle_starred_contextual_clauses_reference_their_target() {
    for keyword in ["always", "canceled", "panics_only_if", "spec", "total_if"] {
        let src = format!("fn target() {{}} fn f() {keyword} * {{ target }} {{}}");
        let mut inv = inventory(&[("Rattle", "star.rt", &src)]);
        assert!(inv.failures.is_empty(), "{keyword}: {:?}", inv.failures);
        let mut count = 0;
        resolve_base_relations(&mut inv, |r| {
            if r.kind == "X-ENTIRE:CONTRACT_REFERENCE" {
                assert!(
                    r.from_id.ends_with(":f") && r.to_id.ends_with(":target"),
                    "{r:?}"
                );
                count += 1;
            }
        });
        assert_eq!(count, 1, "{keyword}");
    }
}

#[test]
fn rattle_contract_text_is_private_to_specification_resolution() {
    let src = r#"struct Decoy;
struct Real;
fn valid() {}
fn f(x: Real) requires { valid -- Decoy
} {}
trait T {
    fn g(&self, x: Real) ensures { true -- Decoy
    };
}"#;
    let mut inv = inventory(&[("Rattle", "types.rt", src)]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let signatures = |inv: &Inventory| {
        inv.files[0]
            .symbols
            .iter()
            .map(|s| s.signature.clone())
            .collect::<Vec<_>>()
    };
    let before = signatures(&inv);
    assert_eq!(before.iter().filter(|s| s.contains("-- Decoy")).count(), 2);
    let mut real = Vec::new();
    let mut contract = false;
    resolve_base_relations(&mut inv, |r| {
        if r.kind == "X-ENTIRE:CONTRACT_REFERENCE" && r.to_id.ends_with(":valid") {
            contract = true;
        }
        if matches!(r.kind.as_str(), "USES_TYPE" | "PARAM_TYPE" | "RETURNS_TYPE") {
            assert!(!r.to_id.ends_with(":Decoy"), "{r:?}");
            if r.kind == "USES_TYPE" && r.to_id.ends_with(":Real") {
                real.push(r.from_id.clone());
            }
        }
    });
    assert!(contract);
    assert_eq!(real.len(), 2, "{real:?}");
    assert_eq!(signatures(&inv), before);
}

#[test]
fn rattle_contextual_lookahead_uses_unicode_identifiers() {
    let source = r#"
fn target() {}
fn check<level α>() logic α {}
fn f() total_if /* explanation */ α { target } {}
fn pins() { let pin α = 0; let pin ifα = 1; let pin if𐐀 = 2; }
"#;
    let mut inv = inventory(&[("Rattle", "unicode.RT", source)]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(symbols(&inv, "unicode.RT").iter().any(|s| s == "logic α"));
    let mut contracts = 0;
    resolve_base_relations(&mut inv, |r| {
        if r.kind == "X-ENTIRE:CONTRACT_REFERENCE" {
            assert!(r.from_id.ends_with(":f") && r.to_id.ends_with(":target"));
            contracts += 1;
        }
    });
    assert_eq!(contracts, 1);

    // Combining marks continue an identifier but cannot start one.
    let src = "fn f() { let pin if\u{301} = 0; }";
    let parsed = syntax::parse("pin.rt", "Rattle", src.as_bytes());
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    for invalid in ["\u{301}", "😀", "if"] {
        let src = format!("fn f() {{ let pin {invalid} = 0; }}");
        let parsed = syntax::parse("bad.rt", "Rattle", src.as_bytes());
        assert!(
            parsed.failures.iter().any(|d| d.code == "E_PARSE_ERROR"),
            "{invalid}"
        );
    }

    let plain = "fn pinα() {} fn f() { pinα(); }";
    assert_eq!(
        rust_shape("Rust", "src/lib.rs", plain),
        rust_shape("Rattle", "src/lib.rt", plain)
    );
}

#[test]
fn rattle_contextual_lookahead_skips_rust_comments() {
    for (clause, line) in [
        ("total_if /* explanation */", 1),
        ("always // ignore { decoy }\n", 2),
        ("spec/* outer /* inner */ still outer */ *", 1),
        ("canceled/**//* next */ named", 1),
        ("panics_only_if /* first */ // second\r\n *", 2),
    ] {
        let src = format!("fn target() {{}} fn decoy() {{}} fn f() {clause} {{ target }} {{}}");
        let mut inv = inventory(&[("Rattle", "comments.rt", &src)]);
        assert!(inv.failures.is_empty(), "{clause}: {:?}", inv.failures);
        let mut lines = Vec::new();
        resolve_base_relations(&mut inv, |r| {
            if r.kind == "X-ENTIRE:CONTRACT_REFERENCE" {
                assert!(
                    r.from_id.ends_with(":f") && r.to_id.ends_with(":target"),
                    "{r:?}"
                );
                lines.extend(r.evidence.iter().map(|e| e.start_line));
            }
        });
        assert_eq!(lines, [line], "{clause}");
    }

    let division =
        b"fn divide(total_if: i32) -> i32 requires { true } { total_if /* value */ / 2 }";
    let parsed = syntax::parse("division.rt", "Rattle", division);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);

    for suffix in ["/ { target } {}", "/* unclosed { target } {}", "// no body"] {
        let src = format!("fn f() total_if {suffix}");
        let parsed = syntax::parse("bad.rt", "Rattle", src.as_bytes());
        assert!(
            parsed.failures.iter().any(|d| d.code == "E_PARSE_ERROR"),
            "{suffix}"
        );
    }
}

#[test]
fn rattle_multiline_antt_braces_and_comments() {
    let src = r#"fn accepts() {}
fn hidden() {}
fn check()
    requires {
        {- hidden {- inner -} -}
        accepts
    }
{
    prove! {
        {- hidden -}
        accepts
    };
}"#;
    let mut inv = inventory(&[("Rattle", "comments.rt", src)]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut kinds = vec![];
    resolve_base_relations(&mut inv, |r| {
        if r.kind.starts_with("X-ENTIRE:") {
            assert!(r.to_id.ends_with(":accepts"), "{r:?}");
            kinds.push(r.kind);
        }
    });
    kinds.sort();
    assert_eq!(
        kinds,
        ["X-ENTIRE:CONTRACT_REFERENCE", "X-ENTIRE:PROOF_REFERENCE"]
    );
    for (body, valid) in [("{ nested }", true), ("{- unclosed", false)] {
        let src = format!("fn test() requires {{\n  {body}\n}} {{}}");
        let parsed = syntax::parse("nested.rt", "Rattle", src.as_bytes());
        assert_eq!(parsed.failures.is_empty(), valid, "{:?}", parsed.failures);
    }
}
