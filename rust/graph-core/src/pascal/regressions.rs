use super::*;

fn workspace(files: &[(&str, &str)]) -> Inventory {
    let mut inv = Inventory {
        full: true,
        ..Default::default()
    };
    for (path, source) in files {
        inv.files.push(File {
            path: path.to_string(),
            id: path.to_string(),
            language: "Pascal".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        });
    }
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    inv
}

fn links(inv: &Inventory, kind: &str) -> Vec<(String, String)> {
    let p = Project::new(inv);
    let mut links = vec![];
    let name = |id: &str| id.rsplit_once(':').unwrap().1.to_owned();
    for f in &inv.files {
        p.scan(f, &mut |r| {
            if r.kind == kind {
                links.push((name(&r.from_id), name(&r.to_id)))
            }
        });
    }
    links
}

#[test]
fn shared_extensions_require_pascal_syntax() {
    for source in [
        "type UserId = String;",
        "function foo(String $arg) { notice($arg) };",
        "function foo(): string { return 'x'; }",
        "<?php function foo() { }",
        "#include <iostream>",
        "SECTION .text",
        "SELECT * FROM table;",
        "SRC_URI = \"foo\"",
    ] {
        assert!(!is_source(source.as_bytes()), "{source}");
        assert!(unrelated_include("sample.INC", source.as_bytes()));
    }
    for source in [
        "type TValue = record x: Integer; end;",
        "function Value: Integer; begin end;",
        "(* Pascal *) procedure Run; begin end;",
        "unit Tools; interface implementation end.",
        "TList<T> = class end;",
    ] {
        assert!(is_source(source.as_bytes()), "{source}");
        assert!(!unrelated_include("sample.inc", source.as_bytes()));
    }
}

#[test]
fn nested_routines_and_variant_records_keep_their_scope() {
    let source = r"unit Test;
interface
type TV = record
  case Boolean of False: (X: Integer); True: (Y: Integer);
end;
procedure Outer;
implementation
procedure First; begin end;
procedure Second; begin end;
procedure Outer;
type TLocal = record Data: TV; end;
  procedure Inner;
    function Read: Integer;
    begin First; end;
  begin Read; end;
begin
  case 1 of 1: Inner; end;
  Second;
end;
procedure Other;
  procedure Inner; begin Second; end;
begin Inner; end;
end.";
    let inv = workspace(&[("test.pas", source)]);
    let symbols = &inv.files[0].symbols;
    let symbol = |name: &str| symbols.iter().find(|s| s.qualified_name == name).unwrap();
    assert_eq!(symbol("TV").end_line, 5);
    assert_eq!(symbol("Outer").end_line, 19);
    assert_eq!(symbol("Outer.TLocal").container_id, symbol("Outer").id);
    assert_eq!(symbol("Outer.Inner").container_id, symbol("Outer").id);
    assert_eq!(
        symbol("Outer.Inner.Read").container_id,
        symbol("Outer.Inner").id
    );
    assert_eq!(symbols.iter().filter(|s| s.name == "Outer").count(), 1);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("Outer".into(), "Outer.Inner".into()),
            ("Outer".into(), "Second".into()),
            ("Outer.Inner".into(), "Outer.Inner.Read".into()),
            ("Outer.Inner.Read".into(), "First".into()),
            ("Other".into(), "Other.Inner".into()),
            ("Other.Inner".into(), "Second".into()),
        ]
    );
}

#[test]
fn generic_owners_and_bases_bind_to_declarations() {
    let source = r"unit Lists;
interface
type
    TBase<T> = class end;
    IView = interface end;
    TList<T> = class(TBase<T>, IView)
      procedure Add(item:T);
    end;
implementation
procedure TList<T>.Add(item: T);
begin end;
end.";
    let inv = workspace(&[
        ("Lists.pas", source),
        (
            "app.dpr",
            "program App; uses Lists; var L: TList<Integer>; begin L.Add(1); end.",
        ),
    ]);
    let methods: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .filter(|s| s.kind == "method")
        .collect();
    assert_eq!(methods.len(), 1);
    assert_eq!(methods[0].qualified_name, "TList.Add");
    assert!(!methods[0].bodyless);
    assert!(methods[0].signature.contains("TList<T>.Add"));
    assert_eq!(links(&inv, "EXTENDS"), [("TList".into(), "TBase".into())]);
    assert_eq!(
        links(&inv, "IMPLEMENTS"),
        [("TList".into(), "IView".into())]
    );
    assert_eq!(links(&inv, "CALLS"), [("App".into(), "TList.Add".into())]);
}

#[test]
fn implementation_only_routines_stay_private() {
    let inv=workspace(&[
        ("A.pas","unit A; interface procedure Refresh; implementation procedure Refresh; begin end; end."),
        ("B.pas","unit B; interface procedure Work; implementation procedure Refresh; begin end; procedure Work; begin Refresh; end; end."),
        ("app.dpr","program App; uses A,B; begin Refresh; B.Refresh; end."),
    ]);
    let mut targets = vec![];
    let p = Project::new(&inv);
    for f in &inv.files {
        p.scan(f, &mut |r| {
            if r.kind == "CALLS" {
                targets.push((r.from_id, r.to_id));
            }
        });
    }
    assert_eq!(
        targets,
        [
            (
                ":Pascal:B.pas:procedure:Work".into(),
                ":Pascal:B.pas:procedure:Refresh".into()
            ),
            (
                ":Pascal:app.dpr:program:App".into(),
                ":Pascal:A.pas:procedure:Refresh".into()
            ),
        ]
    );
}

#[test]
fn aliases_only_route_when_followed_by_pascal_declarations() {
    let source = b"type TCount = Integer; TIndex = TCount; procedure Extra; begin end;";
    assert!(!unrelated_include("extra.inc", source));
    let result = parse("extra.inc", source);
    assert!(result.failures.is_empty());
    assert_eq!(result.entities[0].name, "Extra");
    assert!(!is_source(b"type UserId = String; type GroupId = Integer;"));
    assert!(!is_source(b"type UserId = String; # procedure Extra;"));
}

#[test]
fn procedural_types_are_not_routines() {
    let source = r"unit Events;
interface
type
  TThreadMethod = procedure of object;
  TWidget = class
    OnChange: procedure OF object;
    procedure Run;
  end;
implementation
type TCallback = procedure of object;
var Callback: procedure of object;
procedure TWidget.Run;
begin end;
procedure Execute;
var W: TWidget;
begin W.Run; end;
end.";
    let inv = workspace(&[("events.pas", source)]);
    let names: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| s.qualified_name.as_str())
        .collect();
    assert_eq!(names, ["Events", "TWidget", "TWidget.Run", "Execute"]);
    assert_eq!(
        links(&inv, "CALLS"),
        [("Execute".into(), "TWidget.Run".into())]
    );
}

#[test]
fn routine_directives_do_not_steal_following_bodies() {
    let source = r"program App;
procedure Ext; cdecl; external 'x';
function MessageBoxA(h: Integer): Integer; stdcall; external user32;
procedure Later; overload; forward;
procedure Execute;
begin
  Ext;
  MessageBoxA(1);
  Later;
end;
procedure Later; overload;
begin end;
begin Execute; end.";
    let inv = workspace(&[("App.dpr", source)]);
    let routines: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.qualified_name.as_str(), s.bodyless))
        .collect();
    assert_eq!(
        routines,
        [
            ("App", false),
            ("Ext", true),
            ("MessageBoxA", true),
            ("Execute", false),
            ("Later", false)
        ]
    );
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("Execute".into(), "Ext".into()),
            ("Execute".into(), "MessageBoxA".into()),
            ("Execute".into(), "Later".into()),
            ("App".into(), "Execute".into()),
        ]
    );
}

#[test]
fn method_container_ignores_case_and_keeps_the_original_spelling() {
    let source = r"unit Widgets;
interface
type TFoo = class procedure Bar; end;
implementation
procedure tfoo.Bar; begin end;
end.";
    let mut inv = workspace(&[("widgets.pas", source)]);
    let class = inv.files[0].symbols[1].id.clone();
    let method = &inv.files[0].symbols[2];
    assert_eq!(method.qualified_name, "tfoo.Bar");
    assert_eq!(method.container_id, class);
    let id = method.id.clone();
    let mut contains = vec![];
    let mut collect = |r: Relation| {
        if r.kind == "CONTAINS" && r.to_id == id {
            contains.push(r.from_id)
        }
    };
    crate::symbols::syntax_only(&inv, &mut collect);
    crate::symbols::structural(&mut inv, &mut collect);
    assert_eq!(contains, [class.clone(), class]);
}

#[test]
fn separate_implementation_uses_pascal_owner_lookup() {
    let mut inv = workspace(&[
        (
            "Widgets.pas",
            "unit Widgets; interface type TFoo = class procedure Bar; end; implementation end.",
        ),
        ("Widgets.inc", "procedure tFOO.Bar; begin end;"),
    ]);
    let class = inv.files[0].symbols[1].id.clone();
    let method = inv.files[1].symbols[0].id.clone();
    let mut containers = vec![];
    crate::symbols::structural(&mut inv, &mut |r| {
        if r.kind == "CONTAINS" && r.to_id == method {
            containers.push(r.from_id);
        }
    });
    assert_eq!(inv.files[1].symbols[0].container_id, class);
    assert_eq!(containers, [class]);
}

#[test]
fn nested_routines_inherit_and_shadow_receiver_bindings() {
    let source = r"program App;
type
  TWorker = class procedure Run; end;
  TOther = class procedure Run; end;
procedure TWorker.Run; begin end;
procedure TOther.Run; begin end;
var worker: TOther;
procedure Outer(worker: TWorker);
  type TLocal = record count: Integer; end;
  var other: TOther;
  procedure Inner;
    procedure Deep; begin other.Run; end;
  begin worker.Run; end;
  procedure Shadow(worker: TOther); begin worker.Run; end;
  procedure Sibling; begin worker.Run; end;
begin end;
procedure Outside; begin worker.Run; end;
begin end.";
    let inv = workspace(&[("app.dpr", source)]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("Outer.Inner".into(), "TWorker.Run".into()),
            ("Outer.Inner.Deep".into(), "TOther.Run".into()),
            ("Outer.Shadow".into(), "TOther.Run".into()),
            ("Outer.Sibling".into(), "TWorker.Run".into()),
            ("Outside".into(), "TOther.Run".into()),
        ]
    );
}

#[test]
fn implemented_overload_keeps_external_alternative_ambiguous() {
    let source = r"unit Tools;
interface
procedure Run(x: Integer = 0); overload;
procedure Run(x,y: String); overload;
implementation
procedure Run(X: string; Y: String); overload; external 'lib';
procedure Run(x: INTEGER); overload; begin end;
procedure UseIt; begin Run('a', 'b'); end;
end.";
    let inv = workspace(&[("tools.pas", source)]);
    let routines: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .filter(|s| s.name == "Run")
        .map(|s| (s.start_line, s.bodyless, s.local))
        .collect();
    assert_eq!(routines, [(6, true, false), (7, false, false)]);
    assert!(links(&inv, "CALLS").is_empty());
}

#[test]
fn legacy_directives_preserve_external_and_forward_declarations() {
    for directive in [
        "winapi", "export", "far", "near", "noreturn", "unsafe", "local",
    ] {
        let source = format!(
            "program App;
function GetTickCount: DWORD; {directive}; external kernel32;
procedure Later; {directive}; forward;
procedure Execute; begin GetTickCount; Later; end;
procedure Later; begin end;
begin Execute; end."
        );
        let inv = workspace(&[("app.dpr", &source)]);
        assert_eq!(
            links(&inv, "CALLS"),
            [
                ("Execute".into(), "GetTickCount".into()),
                ("Execute".into(), "Later".into()),
                ("App".into(), "Execute".into()),
            ],
            "{directive}"
        );
    }
}

#[test]
fn abbreviated_bodies_reuse_unique_class_interface_and_forward_declarations() {
    let source = r"unit Widgets;
interface
type TWorker = class
  procedure Run;
  procedure Click(Sender: TWorker);
end;
procedure Execute(worker: TWorker);
implementation
procedure TWorker.Run; begin end;
procedure TWorker.Click; begin Sender.Run; end;
procedure Later(arg: Integer); forward;
procedure Execute;
  procedure Inner; begin worker.Run; end;
begin Later(1); Inner; end;
procedure Later; begin end;
end.";
    let inv = workspace(&[
        ("Widgets.pas", source),
        ("app.dpr", "program App; uses Widgets; var w: TWorker; begin w.Click(w); Execute(w); Later(1); end."),
    ]);
    let routines: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .filter(|s| s.kind == "procedure" || s.kind == "method")
        .map(|s| (s.qualified_name.as_str(), s.start_line, s.bodyless, s.local))
        .collect();
    assert_eq!(
        routines,
        [
            ("TWorker.Run", 9, false, false),
            ("TWorker.Click", 10, false, false),
            ("Execute", 12, false, false),
            ("Execute.Inner", 13, false, true),
            ("Later", 15, false, true),
        ]
    );
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("TWorker.Click".into(), "TWorker.Run".into()),
            ("Execute".into(), "Later".into()),
            ("Execute".into(), "Execute.Inner".into()),
            ("Execute.Inner".into(), "TWorker.Run".into()),
            ("App".into(), "TWorker.Click".into()),
            ("App".into(), "Execute".into()),
        ]
    );
}

#[test]
fn zero_argument_overload_does_not_replace_a_parameterized_prototype() {
    let source = r"unit Tools;
interface
procedure Run(x: Integer); overload;
procedure Run; overload;
implementation
procedure Run; overload; begin end;
procedure Run(x: Integer); overload; external 'lib';
procedure Caller; begin Run; end;
end.";
    let inv = workspace(&[("tools.pas", source)]);
    let routines: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .filter(|s| s.name == "Run")
        .map(|s| (s.start_line, s.bodyless, s.local))
        .collect();
    assert_eq!(routines, [(6, false, false), (7, true, false)]);
    assert!(links(&inv, "CALLS").is_empty());
}

#[test]
fn inherited_calls_target_the_base_instead_of_recursing() {
    let source = r"unit Actions;
interface
type
  TBase = class
    procedure Run; virtual;
    procedure Reset; virtual;
  end;
  TChild = class(TBase)
    procedure Run; override;
    procedure Reset; override;
  end;
  TUnknown = class(TMissing)
    procedure Run; override;
  end;
implementation
procedure TBase.Run; begin end;
procedure TBase.Reset; begin end;
procedure TChild.Run; begin inherited Run(); end;
procedure TChild.Reset; begin inherited; end;
procedure TUnknown.Run; begin inherited Run(); end;
end.";
    for body in [
        "inherited;",
        "inherited",
        "if True then inherited else Exit",
        "repeat inherited until True",
        "try inherited finally end",
    ] {
        let variant = source.replace("begin inherited; end;", &format!("begin {body} end;"));
        let inv = workspace(&[("actions.pas", &variant)]);
        assert_eq!(
            links(&inv, "CALLS"),
            [
                ("TChild.Run".into(), "TBase.Run".into()),
                ("TChild.Reset".into(), "TBase.Reset".into()),
            ]
        );
    }
}

#[test]
fn method_and_interface_parameters_never_become_fields_or_globals() {
    let source = r"unit Controllers;
interface
type
  TService = class procedure Run; end;
  TOther = class procedure Run; end;
  TController = class
    First, Second: TService;
    procedure Foo(Worker: TOther; First: TOther);
    function Inspect(Second: TOther): Integer;
    procedure Bar;
  end;
var Worker, Global: TService;
procedure Visit(Global: TOther);
implementation
procedure TService.Run; begin end;
procedure TOther.Run; begin end;
procedure TController.Foo(Worker: TOther; First: TOther);
begin Worker.Run; First.Run; Self.First.Run; end;
function TController.Inspect(Second: TOther): Integer;
begin Second.Run; end;
procedure TController.Bar;
begin Worker.Run; First.Run; Second.Run; Global.Run; Self.Worker.Run; end;
procedure Visit(Global: TOther); begin Global.Run; end;
end.";
    let inv = workspace(&[("controllers.pas", source)]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("TController.Foo".into(), "TOther.Run".into()),
            ("TController.Foo".into(), "TOther.Run".into()),
            ("TController.Foo".into(), "TService.Run".into()),
            ("TController.Inspect".into(), "TOther.Run".into()),
            ("TController.Bar".into(), "TService.Run".into()),
            ("TController.Bar".into(), "TService.Run".into()),
            ("TController.Bar".into(), "TService.Run".into()),
            ("TController.Bar".into(), "TService.Run".into()),
            ("Visit".into(), "TOther.Run".into()),
        ]
    );
}

#[test]
fn property_indices_and_callback_parameters_do_not_introduce_fields() {
    let source = r"unit Callbacks;
interface
type
  TWorker = class procedure Run; end;
  TController = class
    OnDone: procedure(CallbackArg: TWorker) of object;
    FWorker: TWorker;
    property Items[Index: TWorker]: TWorker read GetItem;
    property Worker: TWorker read FWorker;
    procedure Unknown;
    procedure Call;
  end;
implementation
procedure TWorker.Run; begin end;
procedure TController.Unknown;
begin CallbackArg.Run; Index.Run; end;
procedure TController.Call;
begin Worker.Run; Self.FWorker.Run; end;
end.";
    let inv = workspace(&[("callbacks.pas", source)]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("TController.Call".into(), "TWorker.Run".into()),
            ("TController.Call".into(), "TWorker.Run".into()),
        ]
    );
}

#[test]
fn fields_and_properties_shadow_unit_functions_but_not_nested_routines() {
    let source = r"unit Counters;
interface
uses Metrics;
function Count: Integer;
function Total: Integer;
type
  TView = class
    Count, Value: Integer;
    property Total: Integer read Count;
    procedure Display;
    procedure Nested;
    procedure Refresh;
  end;
  TOther = class procedure Display; end;
var Refresh: Integer;
implementation
function Count: Integer; begin Result := 1; end;
function Total: Integer; begin Result := 2; end;
procedure TView.Display;
  procedure Inner; begin WriteLn(Total); end;
begin
  WriteLn(cOuNt, Total, Self.Count, Value);
  WriteLn(Metrics.Value);
  Refresh;
  Inner;
end;
procedure TView.Refresh; begin end;
procedure TView.Nested;
  function Count: Integer; begin Result := 3; end;
begin WriteLn(Count); end;
procedure TOther.Display;
begin WriteLn(Count, Total, Value); end;
end.";
    let inv = workspace(&[
        ("counters.pas", source),
        ("metrics.pas", "unit Metrics; interface function Value: Integer; implementation function Value: Integer; begin Result := 4; end; end."),
    ]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("TView.Display".into(), "Value".into()),
            ("TView.Display".into(), "TView.Refresh".into()),
            ("TView.Display".into(), "TView.Display.Inner".into()),
            ("TView.Nested".into(), "TView.Nested.Count".into()),
            ("TOther.Display".into(), "Count".into()),
            ("TOther.Display".into(), "Total".into()),
            ("TOther.Display".into(), "Value".into()),
        ]
    );
}

#[test]
fn recursive_procedures_and_function_result_reads_are_distinct() {
    let source = r"program App;
type TJob = class
  procedure Retry;
  function Value: Integer;
end;
procedure Retry;
begin if Failed then Retry; Retry(); end;
function Value: Integer;
begin Value := 1; WriteLn(Value); Result := Value(); end;
procedure TJob.Retry;
begin if Failed then Retry; Self.Retry(); end;
function TJob.Value: Integer;
begin Value := 1; WriteLn(Value); Result := Value(); end;
begin end.";
    let inv = workspace(&[("app.dpr", source)]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("Retry".into(), "Retry".into()),
            ("Retry".into(), "Retry".into()),
            ("Value".into(), "Value".into()),
            ("Value".into(), "Value".into()),
            ("TJob.Retry".into(), "TJob.Retry".into()),
            ("TJob.Retry".into(), "TJob.Retry".into()),
            ("TJob.Value".into(), "TJob.Value".into()),
            ("TJob.Value".into(), "TJob.Value".into()),
        ]
    );
}

#[test]
fn inherited_methods_follow_receiver_types_across_units_and_stop_at_overrides() {
    let base = r"unit Base;
interface
type TBase = class procedure Run; virtual; end;
implementation
procedure TBase.Run; begin end;
end.";
    let child = r"unit Children;
interface
uses Base;
type
  TMiddle = class(TBase) end;
  TChild = class(TMiddle)
    Worker: TMiddle;
    procedure Execute;
  end;
  TOverride = class(TChild) procedure Run; override; end;
implementation
procedure TChild.Execute;
var C: TChild;
begin C.Run(); Worker.Run; Self.Worker.Run; Self.Run; Run; inherited Run; end;
procedure TOverride.Run; begin inherited Run; end;
end.";
    let app = r"program App; uses Children;
var C: TChild; O: TOverride;
begin C.Run(); O.Run(); end.";
    let inv = workspace(&[
        ("base.pas", base),
        ("children.pas", child),
        ("app.dpr", app),
    ]);
    let mut expected = vec![("TChild.Execute".into(), "TBase.Run".into()); 6];
    expected.extend([
        ("TOverride.Run".into(), "TBase.Run".into()),
        ("App".into(), "TBase.Run".into()),
        ("App".into(), "TOverride.Run".into()),
    ]);
    assert_eq!(links(&inv, "CALLS"), expected);
}

#[test]
fn ambiguous_overrides_and_cycles_never_fall_through_to_a_base_method() {
    let source = r"program App;
type
  TBase = class procedure Run; end;
  TChild = class(TBase)
    procedure Run(N: Integer); overload;
    procedure Run(S: String); overload;
  end;
  TOne = class(TTwo) end;
  TTwo = class(TOne) end;
procedure TBase.Run; begin end;
procedure TChild.Run(N: Integer); begin end;
procedure TChild.Run(S: String); begin end;
var C: TChild; O: TOne;
begin C.Run(1); O.Run(); end.";
    let inv = workspace(&[("app.dpr", source)]);
    assert!(links(&inv, "CALLS").is_empty());
}

#[test]
fn local_constants_hide_imported_functions_only_in_their_scope() {
    let unit = r"unit Helpers;
interface
function Count: Integer;
function Size: Integer;
implementation
function Count: Integer; begin Result := 1; end;
function Size: Integer; begin Result := 2; end;
end.";
    let app = r"program App;
uses Helpers;
procedure View;
const Count = 3; SIZE = 4;
  procedure Nested; begin WriteLn(Count, Size); end;
begin WriteLn(Count, Size); end;
procedure Other; begin WriteLn(Count, Size); end;
begin end.";
    let inv = workspace(&[("Helpers.pas", unit), ("app.dpr", app)]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("Other".into(), "Count".into()),
            ("Other".into(), "Size".into())
        ]
    );
}

#[test]
fn nested_types_preserve_outer_members_and_qualified_implementations() {
    let source = r"unit Views;
interface
type TOuter = class
  type
    TInner = class
      procedure Show;
    end;
    TData = record
      Hidden: TInner;
    end;
    IView = interface
      procedure Display;
    end;
    TReference = class of TInner;
  private
    Child: TInner;
  public
    class procedure Reset;
    procedure Run;
end;
implementation
procedure TOuter.TInner.Show; begin end;
procedure TOuter.Run;
begin
  Child.Show;
  Hidden.Show;
  Self.Reset;
end;
end.";
    let inv = workspace(&[("views.pas", source)]);
    let symbols = &inv.files[0].symbols;
    let symbol = |name: &str| symbols.iter().find(|s| s.qualified_name == name).unwrap();
    let outer = symbol("TOuter");
    assert_eq!(outer.end_line, 20);
    for child in [
        "TOuter.TInner",
        "TOuter.TData",
        "TOuter.IView",
        "TOuter.Reset",
        "TOuter.Run",
    ] {
        assert_eq!(symbol(child).container_id, outer.id, "{child}");
    }
    assert_eq!(
        symbol("TOuter.TInner.Show").container_id,
        symbol("TOuter.TInner").id
    );
    assert_eq!(
        symbol("TOuter.IView.Display").container_id,
        symbol("TOuter.IView").id
    );
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("TOuter.Run".into(), "TOuter.TInner.Show".into()),
            ("TOuter.Run".into(), "TOuter.Reset".into()),
        ]
    );
}

#[test]
fn with_scopes_prefer_the_innermost_receiver_and_expire_after_the_statement() {
    let source = r"program Views;
type
  TChild = class procedure Show; end;
  TMain = class
    Child: TChild;
    procedure Show;
    procedure Ping;
    procedure Run(Other: TChild; Unknown: TMissing);
  end;
procedure TMain.Run(Other: TChild; Unknown: TMissing);
begin
  with Other do Show;
  Show;
  with Self.Child do begin
    Show;
    with Self do Show;
    Show;
    Self.Show;
  end;
  with Unknown do Show;
  with Other do Ping;
  with Self, Other do Show;
  Show;
end;
begin end.";
    let inv = workspace(&[("views.dpr", source)]);
    let calls = links(&inv, "CALLS");
    let targets = calls
        .iter()
        .map(|(_, target)| target.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        targets,
        [
            "TChild.Show",
            "TMain.Show",
            "TChild.Show",
            "TMain.Show",
            "TChild.Show",
            "TMain.Show",
            "TMain.Ping",
            "TChild.Show",
            "TMain.Show"
        ]
    );
}

#[test]
fn nested_repeat_and_computed_with_receivers_do_not_leak() {
    let inv = workspace(&[(
        "app.dpr",
        r"program App;
type
  TOver = class procedure Show(i: Integer); overload; procedure Show(s: String); overload; end;
  TChild = class procedure Show; function Ready: Boolean; end;
  TMain = class procedure Show; function Ready: Boolean; procedure Run; end;
procedure TMain.Run;
var Other: TChild; Overloaded: TOver;
begin
  with Other do repeat
    Show;
    repeat Show; Show until Ready;
    Show
  until Ready;
  Show;
  repeat with Other do Show until Ready;
  if ok then with Other do Show else Show;
  with Items[i] do Show;
  with Overloaded do Show(1);
  with Unknown(Sender) do Show;
  with Sender as TChild do Show;
  with TChild(Sender) do Show;
  with Other, Items[f(1,2)] do Show;
  Show;
end;
begin end.",
    )]);
    let calls = links(&inv, "CALLS");
    let targets = calls
        .iter()
        .map(|(_, target)| target.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        targets,
        [
            "TChild.Show",
            "TChild.Show",
            "TChild.Show",
            "TChild.Ready",
            "TChild.Show",
            "TChild.Ready",
            "TMain.Show",
            "TChild.Show",
            "TMain.Ready",
            "TChild.Show",
            "TMain.Show",
            "TChild.Show",
            "TChild.Show",
            "TMain.Show"
        ]
    );
}

#[test]
fn malformed_class_headers_stop_at_the_next_declaration() {
    let ts = tokens("class ( TBase; X = class ( TSecond )").collect::<Vec<_>>();
    assert_eq!(type_header_end(&ts, 0), None);
    let source = format!(
        "unit U; type A = class {} end.",
        "B = class ( ".repeat(4096)
    );
    let parsed = parse("bad.pas", source.as_bytes());
    assert!(!parsed.failures.is_empty());
}

#[test]
fn nested_base_names_resolve_in_the_enclosing_class_for_edges_and_calls() {
    let source = r"program P;
type TBase = class procedure Show; end;
  IView = interface end;
  TOuter = class
    type TBase = class procedure Show; end;
    IView = interface end;
    TChild = class(tBASE, iview)
      procedure Run;
    end;
  end;
procedure TOuter.TChild.Run;
begin
  Show;
  inherited Show;
end;
begin end.";
    let inv = workspace(&[("app.dpr", source)]);
    for kind in ["INHERITS", "EXTENDS"] {
        assert_eq!(
            links(&inv, kind),
            [("TOuter.TChild".into(), "TOuter.TBase".into())]
        );
    }
    assert_eq!(
        links(&inv, "IMPLEMENTS"),
        [("TOuter.TChild".into(), "TOuter.IView".into())]
    );
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("TOuter.TChild.Run".into(), "TOuter.TBase.Show".into()),
            ("TOuter.TChild.Run".into(), "TOuter.TBase.Show".into()),
        ]
    );
}

#[test]
fn long_with_chains_and_unmatched_repeats_are_scanned_once_per_body() {
    for clause in ["with Other do ", "with Other do repeat "] {
        let source = format!(
            "program App;
            type TChild = class procedure Show; end;
              TMain = class procedure Show; procedure Run; end;
            procedure TMain.Run;
            var Other: TChild;
            begin
              begin {}Show; end;
              Show;
            end;
            begin end.",
            clause.repeat(8192)
        );
        let inv = workspace(&[("app.dpr", &source)]);
        assert_eq!(
            links(&inv, "CALLS"),
            [
                ("TMain.Run".into(), "TChild.Show".into()),
                ("TMain.Run".into(), "TMain.Show".into()),
            ]
        );
    }
}

#[test]
fn structured_with_scopes_end_at_the_right_else_or_handler() {
    let inv = workspace(&[(
        "app.dpr",
        r"program App;
type TChild = class procedure Show; end;
  TMain = class procedure Show; procedure Run; end;
procedure TMain.Run;
var Other: TChild;
begin
  if flag then with Other do if flag then Show else Show else Show;
  with Other do begin
    with Self do begin Show; Show; end;
    Show;
  end;
  try with Other do Show finally Show end;
  with Other do repeat Show; repeat Show until flag until flag;
  Show;
end;
begin end.",
    )]);
    let calls = links(&inv, "CALLS");
    let targets = calls
        .iter()
        .map(|(_, target)| target.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        targets,
        [
            "TChild.Show",
            "TChild.Show",
            "TMain.Show",
            "TMain.Show",
            "TMain.Show",
            "TChild.Show",
            "TChild.Show",
            "TMain.Show",
            "TChild.Show",
            "TChild.Show",
            "TMain.Show",
        ]
    );
}

#[test]
fn with_receiver_calls_are_resolved_before_the_body_binding() {
    let inv = workspace(&[(
        "app.dpr",
        r"program App;
type
  TWorker = class procedure Run; end;
  TFactory = class function MakeWorker: TWorker; end;
function MakeWorker: TWorker; begin end;
function Pick: Integer; begin end;
procedure Run; begin end;
procedure Test(Factory: TFactory);
begin
  with MakeWorker() do Run;
  with Items[Pick()] do Run;
  with TWorker(MakeWorker()) do Run;
  with Factory do with MakeWorker() do Run;
  with Factory.MakeWorker() do Run;
  Run;
end;
begin end.",
    )]);
    let calls = links(&inv, "CALLS");
    let targets = calls
        .iter()
        .map(|(_, target)| target.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        targets,
        [
            "MakeWorker",
            "Pick",
            "MakeWorker",
            "TWorker.Run",
            "TFactory.MakeWorker",
            "TFactory.MakeWorker",
            "Run"
        ]
    );
}

#[test]
fn inherited_receivers_keep_the_declaring_units_types_and_shadowing() {
    let workers = r"unit Workers;
interface
type TWorker = class procedure Execute; end;
implementation
procedure TWorker.Execute; begin end;
end.";
    let base = r"unit Base;
interface
uses Workers;
type TBase = class
  Worker: TWorker;
  property Service: TWorker read Worker;
end;
implementation
end.";
    let child = r"unit Children;
interface
uses Base;
type
  TWorker = class procedure Execute; end;
  TMiddle = class(TBase) end;
  TChild = class(TMiddle) procedure Run; end;
  TOther = class(TMiddle) Worker: TWorker; procedure Run; end;
  TScoped = class(TMiddle) procedure Run(Worker: TWorker); end;
implementation
procedure TWorker.Execute; begin end;
procedure TChild.Run;
begin
  Self.Worker.Execute;
  Worker.Execute;
  Self.Service.Execute;
  Service.Execute;
  with Self.Worker do Execute;
  with Service do Execute;
end;
procedure TOther.Run; begin Worker.Execute; Self.Worker.Execute; end;
procedure TScoped.Run(Worker: TWorker); begin Worker.Execute; Self.Worker.Execute; end;
end.";
    let inv = workspace(&[
        ("children.pas", child),
        ("base.pas", base),
        ("workers.pas", workers),
    ]);
    let project = Project::new(&inv);
    let mut targets = vec![];
    project.scan(&inv.files[0], &mut |r| {
        if r.kind == "CALLS" {
            targets.push(r.to_id);
        }
    });
    let worker = |i: usize| {
        inv.files[i]
            .symbols
            .iter()
            .find(|s| s.qualified_name == "TWorker.Execute")
            .unwrap()
            .id
            .clone()
    };
    let mut expected = vec![worker(2); 6];
    expected.extend([worker(0), worker(0), worker(0), worker(2)]);
    assert_eq!(targets, expected);
}

#[test]
fn inherited_receiver_search_stops_at_unknown_fields_and_cycles() {
    let source = r"program App;
type
  TWorker = class procedure Execute; end;
  TBase = class Worker: TWorker; end;
  TChild = class(TBase) procedure Run; end;
  TShadow = class(TChild) Worker: TMissing; procedure Run; end;
  TA = class(TB) procedure Run; end;
  TB = class(TA) end;
procedure TWorker.Execute; begin end;
procedure TChild.Run; begin Self.Worker.Execute; Worker.Execute; end;
procedure TShadow.Run; begin Worker.Execute; Self.Worker.Execute; end;
procedure TA.Run; begin Self.Worker.Execute; end;
begin end.";
    let inv = workspace(&[("app.dpr", source)]);
    assert_eq!(
        links(&inv, "CALLS"),
        vec![("TChild.Run".into(), "TWorker.Execute".into()); 2]
    );
}

#[test]
fn with_fields_precede_outer_receivers_and_respect_scope_exit() {
    let source = r"program App;
type
  TOuter = class procedure Execute; end;
  TWorker = class procedure Execute; end;
  TController = class Worker: TWorker; property Service: TWorker read Worker; end;
  TUnknown = class Worker: Missing; end;
  TEmpty = class end;
  TMain = class Worker: TOuter; procedure Run; end;
procedure TMain.Run;
var C: TController; Unknown: TUnknown; Empty: TEmpty; Worker: TOuter;
begin
  with C do begin
    Worker.Execute;
    Self.Worker.Execute;
    with Empty do Worker.Execute;
    with Unknown do Worker.Execute;
    with Worker do Execute;
    Service.Execute;
  end;
  Worker.Execute;
  with Unknown do Worker.Execute;
  with Unknown, C do Worker.Execute;
end;
begin end.";
    let mut inv = workspace(&[("app.dpr", source)]);
    for full in [false, true] {
        inv.full = full;
        let calls = links(&inv, "CALLS");
        let targets = calls
            .iter()
            .map(|(_, target)| target.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            targets,
            [
                "TWorker.Execute",
                "TOuter.Execute",
                "TWorker.Execute",
                "TWorker.Execute",
                "TWorker.Execute",
                "TOuter.Execute",
                "TWorker.Execute"
            ],
            "full={full}"
        );
    }
}

#[test]
fn with_fields_use_declaring_unit_across_inheritance_and_stop_at_cycles() {
    let workers =
        "unit Workers; interface type TWorker = class procedure Execute; end; implementation end.";
    let base = "unit Base; interface uses Workers; type TBase = class Worker: TWorker; property Service: TWorker read Worker; end; implementation end.";
    let child = "unit Controllers; interface uses Base; type TController = class(TBase) end; implementation end.";
    let app = r"program App;
uses Controllers, Base;
type TWorker = class procedure Execute; end;
  TA = class(TB) end;
  TB = class(TA) end;
procedure Run(C: TController; B: TBase; Cycle: TA; Worker: TWorker);
begin
  with C do Worker.Execute;
  with B do Service.Execute;
  with C do with Service do Execute;
  with Cycle do Worker.Execute;
  Worker.Execute;
end;
begin end.";
    let inv = workspace(&[
        ("app.dpr", app),
        ("controllers.pas", child),
        ("base.pas", base),
        ("workers.pas", workers),
    ]);
    let project = Project::new(&inv);
    let mut calls = vec![];
    project.scan(&inv.files[0], &mut |edge| {
        if edge.kind == "CALLS" {
            calls.push(edge.to_id);
        }
    });
    let worker = |i: usize| {
        inv.files[i]
            .symbols
            .iter()
            .find(|s| s.qualified_name == "TWorker.Execute")
            .unwrap()
            .id
            .clone()
    };
    assert_eq!(calls, [worker(3), worker(3), worker(3), worker(0)]);
}

#[test]
fn inherited_form_handlers_obey_overrides_ambiguity_and_cycles() {
    let base = r"unit Base;
interface
type TBase = class
  procedure HandleClick;
  procedure HandleShow;
  procedure HandleClose;
end;
implementation
end.";
    let child = r"unit Views;
interface
uses Base;
type TMiddle = class(TBase) end;
  TChild = class(TMiddle)
    procedure HandleShow;
    procedure HandleClose(i:Integer); overload;
    procedure HandleClose(s:String); overload;
  end;
  TA = class(TB) end;
  TB = class(TA) end;
implementation
end.";
    let mut inv = workspace(&[
        ("base.pas",base), ("views.pas",child),
        ("views.dfm","inherited View: TChild\n OnClick = handleCLICK\n OnShow = HandleShow\n OnClose = HandleClose\nend"),
        ("cycle.lfm","inherited Cycle: TA\n OnClick = HandleClick\nend"),
    ]);
    for full in [false, true] {
        inv.full = full;
        let calls = links(&inv, "CALLS");
        let targets = calls
            .iter()
            .map(|(_, target)| target.as_str())
            .collect::<Vec<_>>();
        if full {
            assert_eq!(targets, ["TBase.HandleClick", "TChild.HandleShow"]);
        } else {
            assert_eq!(targets, ["TChild.HandleShow"]);
        }
    }
}

#[test]
fn ambiguous_with_field_type_does_not_fall_back_to_a_local_receiver() {
    let inv = workspace(&[
        ("first.pas", "unit First; interface type TWorker = class procedure Execute; end; implementation end."),
        ("second.pas", "unit Second; interface type TWorker = class procedure Execute; end; implementation end."),
        ("controller.pas", "unit Controller; interface uses First, Second; type TController = class Worker: TWorker; end; implementation end."),
        ("app.dpr", "program App; uses Controller; type TOuter = class procedure Execute; end; procedure Test(C: TController; Worker: TOuter); begin with C do Worker.Execute; Worker.Execute; end; begin end."),
    ]);
    assert_eq!(
        links(&inv, "CALLS"),
        [("Test".into(), "TOuter.Execute".into())]
    );
}

#[test]
fn nested_type_qualifiers_resolve_constructors_and_class_methods() {
    let source = r"program App;
type
  TInner = class constructor Create; class procedure Reset; end;
  TWorker = class procedure Reset; end;
  TOuter = class
    type TInner = class constructor Create; class procedure Reset; end;
    TData = record class procedure Clear; end;
    procedure Run;
    procedure Local(TInner: TWorker);
  end;
  TShadow = class(TOuter) TInner: TWorker; procedure Run; end;
  TUnknown = class(TOuter) TInner: TMissing; procedure Run; end;
procedure TOuter.Run;
begin
  TInner.Create;
  tINNER.Reset();
  TData.Clear;
  TOuter.TInner.Reset;
end;
procedure TOuter.Local(TInner: TWorker);
begin TInner.Reset; end;
procedure TShadow.Run; begin TInner.Reset; end;
procedure TUnknown.Run; begin TInner.Reset; end;
procedure Use(Outer: TOuter; TInner: TWorker);
begin with Outer do TInner.Reset; TInner.Reset; end;
begin end.";
    let mut inv = workspace(&[("app.dpr", source)]);
    for full in [false, true] {
        inv.full = full;
        let calls = links(&inv, "CALLS");
        let targets = calls
            .iter()
            .map(|(_, target)| target.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            targets,
            [
                "TOuter.TInner.Create",
                "TOuter.TInner.Reset",
                "TOuter.TData.Clear",
                "TOuter.TInner.Reset",
                "TWorker.Reset",
                "TWorker.Reset",
                "TOuter.TInner.Reset",
                "TWorker.Reset"
            ],
            "full={full}"
        );
    }
}

#[test]
fn inherited_and_ambiguous_nested_types_do_not_bind_to_a_global_homonym() {
    let base = r"unit Base; interface
type TBase = class
  type TInner = class class procedure Run; end;
end;
implementation end.";
    let child = r"unit Child; interface uses Base;
type
  TInner = class class procedure Run; end;
  TChild = class(TBase) procedure Test; end;
  TAmbiguous = class
    type TInner = class class procedure Run; end;
    TINNER = class end;
    procedure Test;
  end;
implementation
procedure TChild.Test; begin TInner.Run; end;
procedure TAmbiguous.Test; begin TInner.Run; end;
procedure Check(C: TChild; A: TAmbiguous);
begin with C do TInner.Run; with A do TInner.Run; end;
end.";
    let inv = workspace(&[("child.pas", child), ("base.pas", base)]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("TChild.Test".into(), "TBase.TInner.Run".into()),
            ("Check".into(), "TBase.TInner.Run".into()),
        ]
    );
}

#[test]
fn dotted_receivers_follow_typed_fields_without_restarting_at_unknown_segments() {
    let workers = r"unit Workers;
interface
type TWorker = class procedure Execute; end;
  TController = class
    Worker: TWorker;
    property Service: TWorker read Worker;
    Next: TController;
  end;
implementation end.";
    let source = r"program App;
uses Workers;
type TWorker = class procedure Execute; end;
  TDerived = class(TController) end;
  TContainer = class
    Controller: TController;
    procedure Run(C: TController; D: TDerived; Worker: TWorker);
  end;
procedure TContainer.Run(C: TController; D: TDerived; Worker: TWorker);
begin
  C.Worker.Execute;
  c.Next.Service.Execute;
  Self.Controller.Worker.Execute;
  with C.Next.Service do Execute;
  with Self do Controller.Next.Worker.Execute;
  C.Missing.Worker.Execute;
  Worker.Execute;
  D.Next.Worker.Execute;
end;
begin end.";
    let mut inv = workspace(&[("app.dpr", source), ("workers.pas", workers)]);
    let worker = |i: usize| {
        inv.files[i]
            .symbols
            .iter()
            .find(|s| s.qualified_name == "TWorker.Execute")
            .unwrap()
            .id
            .clone()
    };
    let outer = worker(0);
    let imported = worker(1);
    for full in [false, true] {
        inv.full = full;
        let mut calls = Vec::new();
        Project::new(&inv).scan(&inv.files[0], &mut |edge| {
            if edge.kind == "CALLS" {
                calls.push(edge.to_id);
            }
        });
        let mut expected = vec![imported.clone(); 5];
        expected.push(outer.clone());
        if full {
            expected.push(imported.clone());
        }
        assert_eq!(calls, expected, "full={full}");
    }
}

#[test]
fn nested_routines_and_variables_shadow_each_other_by_lexical_depth() {
    let source = r"program App;
type TWorker = class procedure Run; end;
procedure Ping; begin end;
procedure Outer;
  var Ping: TWorker;
  procedure Inner;
    procedure Ping; begin end;
    procedure Sibling; begin pING; end;
    procedure Shadow(Ping: TWorker); begin Ping; Ping.Run; end;
  begin Ping; Ping(); Ping.Run; end;
  procedure Other; begin Ping; Ping.Run; end;
begin Ping.Run; end;
procedure Ambiguous;
  procedure Ping(I: Integer); overload; begin end;
  procedure Ping(S: String); overload; begin end;
begin Ping(1); end;
procedure Outside; begin Ping; end;
begin end.";
    let mut inv = workspace(&[("app.dpr", source)]);
    for full in [false, true] {
        inv.full = full;
        assert_eq!(
            links(&inv, "CALLS"),
            [
                ("Outer".into(), "TWorker.Run".into()),
                ("Outer.Inner".into(), "Outer.Inner.Ping".into()),
                ("Outer.Inner".into(), "Outer.Inner.Ping".into()),
                ("Outer.Inner.Sibling".into(), "Outer.Inner.Ping".into()),
                ("Outer.Inner.Shadow".into(), "TWorker.Run".into()),
                ("Outer.Other".into(), "TWorker.Run".into()),
                ("Outside".into(), "Ping".into()),
            ],
            "full={full}"
        );
    }
}

#[test]
fn nested_procedures_capture_result_variables_but_can_call_enclosing_functions() {
    let source = r"{$mode objfpc} program App;
type TJob = class
  function Total: Integer;
  procedure Report;
end;
function Result: Integer; begin Result := 0; end;
function Total: Integer;
  procedure Add;
    procedure Deep; begin Total := tOTal + 1; Result := RESULT + 1; end;
  begin Total := Total + 1; Deep; end;
  procedure Recur; begin Result := Total(); end;
  procedure Shadow;
    procedure Total; begin end;
  begin Total; end;
begin Add; end;
function TJob.Total: Integer;
  procedure Add; begin Total := Total + Result; end;
  procedure Recur; begin Result := Total(); Self.Total; end;
begin Add; end;
procedure TJob.Report; begin WriteLn(Total); WriteLn(Result); end;
begin end.";
    let mut inv = workspace(&[("app.dpr", source)]);
    for full in [false, true] {
        inv.full = full;
        assert_eq!(
            links(&inv, "CALLS"),
            [
                ("Total".into(), "Total.Add".into()),
                ("Total.Add".into(), "Total.Add.Deep".into()),
                ("Total.Recur".into(), "Total".into()),
                ("Total.Shadow".into(), "Total.Shadow.Total".into()),
                ("TJob.Total".into(), "TJob.Total.Add".into()),
                ("TJob.Total.Recur".into(), "TJob.Total".into()),
                ("TJob.Total.Recur".into(), "TJob.Total".into()),
                ("TJob.Report".into(), "TJob.Total".into()),
                ("TJob.Report".into(), "Result".into()),
            ],
            "full={full}"
        );
    }
}

#[test]
fn typed_function_results_and_aliases_bind_to_the_nearest_function() {
    let source = r"program App;
type TWorker = class procedure Run; end;
  TOther = class procedure Run; end;
function Make(I: Integer): TWorker;
  function Inner: TOther;
    procedure Apply; begin Result.Run; Make.Run; end;
  begin end;
  procedure Apply; begin Result.Run; Make.Run; end;
begin Result.Run; end;
begin end.";
    let inv = workspace(&[("app.pas", source)]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("Make".into(), "TWorker.Run".into()),
            ("Make.Inner.Apply".into(), "TOther.Run".into()),
            ("Make.Inner.Apply".into(), "TWorker.Run".into()),
            ("Make.Apply".into(), "TWorker.Run".into()),
            ("Make.Apply".into(), "TWorker.Run".into()),
        ]
    );
}

#[test]
fn bare_function_reads_follow_the_active_pascal_mode() {
    let body = r"
function Result: Integer; begin Result := 0; end;
function Total: Integer;
  procedure Add;
    procedure Deep; begin Total := tOtal + 1; Result := Result + 1; end;
  begin Total := Total(); Deep; end;
begin
  Total := Total + 1;
  Result := Total();
  WriteLn('not a directive: {$mode Delphi}', '(*$mode fpc*)');
  WriteLn('{$ifdef FPC}{$mode delphi}{$endif}');
  Add;
end;
begin end.";
    for (path, mode, recursive) in [
        ("app.pas", "", false),
        ("app.pp", "", false),
        ("app.lpr", "", false),
        ("app.DPR", "", true),
        ("app.dpk", "", true),
        ("app.pas", "{$MoDe   DeLpHi}", true),
        ("app.pas", "(*$mode TP*)", true),
        ("app.pp", "{$mode delphiunicode}", true),
        ("app.dpr", "{$mode objfpc}", false),
        ("app.dpk", "(*$MODE FPC*)", false),
        ("app.pas", "{$mode DelphiX} {$modeswitch delphi}", false),
        ("app.pas", "(* {$mode delphi} *) // {$mode tp}", false),
        ("app.dpr", "{ (*$mode fpc*) } // {$mode objfpc}", true),
        ("app.pas", "{$ifdef IGNORE}{$mode tp}{$endif}", false),
        ("app.pas", "{$IFDEF FPC}{$MODE DELPHI}{$ENDIF}", true),
        (
            "app.pas",
            "(*$IfDef   fpc*)\n{$mode Delphi} (*$endif*)",
            true,
        ),
        (
            "app.pas",
            "{$mode objfpc}{$ifdef FPC}{$mode delphi}{$endif}",
            false,
        ),
        (
            "app.pas",
            "{$ifdef FPC}{$mode delphi}{$endif}{$mode fpc}",
            false,
        ),
        (
            "app.pas",
            "{$ifdef OTHER}{$ifdef FPC}{$mode delphi}{$endif}{$endif}",
            false,
        ),
        (
            "app.pas",
            "{$ifdef FPC}{$mode delphi}{$else}{$endif}",
            false,
        ),
        ("app.pas", "{$ifdef FPC}{$mode tp}{$endif}", false),
        ("app.pas", "{$ifdef FPCX}{$mode delphi}{$endif}", false),
        (
            "app.pas",
            "{$ifdef FPC}{$mode delphi}var X: Integer;{$endif}",
            false,
        ),
        ("app.pas", "// {$ifdef FPC}{$mode delphi}{$endif}", false),
        ("app.dpr", "{$ifdef IGNORE}{$mode objfpc}{$endif}", true),
        (
            "app.pas",
            "{$ifdef IGNORE}{$mode fpc}{$else}{$mode tp}{$endif}",
            true,
        ),
    ] {
        let source = format!("program App;\n{mode}\n{body}");
        let mut inv = workspace(&[(path, &source)]);
        let mut expected = vec![
            ("Total".into(), "Total".into()),
            ("Total".into(), "Total.Add".into()),
            ("Total.Add".into(), "Total".into()),
            ("Total.Add".into(), "Total.Add.Deep".into()),
        ];
        if recursive {
            expected.insert(0, ("Total".into(), "Total".into()));
            expected.push(("Total.Add.Deep".into(), "Total".into()));
        }
        for full in [false, true] {
            inv.full = full;
            assert_eq!(links(&inv, "CALLS"), expected, "{path} {mode} full={full}");
        }
    }
}

#[test]
fn exported_variables_keep_their_declaring_units_types() {
    let workers = r"unit Workers; interface
type TWorker = class procedure Run; end;
implementation end.";
    let forms = r"unit UI.Forms; interface uses Workers;
type TCollection<Constraint: TWorker> = class end;
TForm = class
  Child: TWorker;
  procedure Show;
end;
var Worker, Other: TWorker;
    MainForm: TForm;
    Unknown: TMissing;
    Duplicate: TWorker;
    DUPLICATE: TWorker;
procedure Visit(var Arg: TWorker);
implementation
type TMissing = class procedure Run; end;
var Hidden: TWorker;
end.";
    let app = r"program App;
uses UI.Forms;
type TWorker = class procedure Run; end;
  TMissing = class procedure Run; end;
procedure Use;
begin
  worker.Run;
  Other.Run;
  UI.Forms.Worker.Run;
  MainForm.Show;
  MainForm.Child.Run;
  with Worker do Run;
  with UI.Forms.MainForm do Child.Run;
  Hidden.Run;
  UI.Forms.Hidden.Run;
  Child.Run;
  Arg.Run;
  Duplicate.Run;
  Constraint.Run;
  Unknown.Run;
end;
procedure Local(Worker: TWorker);
begin Worker.Run; UI.Forms.Worker.Run; end;
begin end.";
    let mut inv = workspace(&[
        ("app.dpr", app),
        ("forms.pas", forms),
        ("workers.pas", workers),
    ]);
    for full in [false, true] {
        inv.full = full;
        let mut calls = Vec::new();
        Project::new(&inv).scan(&inv.files[0], &mut |edge| {
            if edge.kind == "CALLS" {
                calls.push(edge.to_id);
            }
        });
        let imported = ":Pascal:workers.pas:method:TWorker.Run";
        assert_eq!(
            calls,
            [
                imported,
                imported,
                imported,
                ":Pascal:forms.pas:method:TForm.Show",
                imported,
                imported,
                imported,
                ":Pascal:app.dpr:method:TWorker.Run",
                imported,
            ],
            "full={full}"
        );
    }
}

#[test]
fn exported_variables_require_a_unique_import_or_an_explicit_unit() {
    let first = r"unit First; interface
type TA = class procedure Run; end;
var Worker: TA;
implementation end.";
    let second = r"unit Second; interface
type TB = class procedure Run; end;
var Worker: TB;
implementation end.";
    let consumer = r"program App; uses First, Second;
procedure Use;
begin Worker.Run; with Worker do Run; First.Worker.Run; Second.Worker.Run; end;
begin end.";
    let global = r"program Local; uses First;
type TLocal = class procedure Run; end;
var Worker: TLocal;
procedure Use;
begin Worker.Run; First.Worker.Run; end;
begin end.";
    let inv = workspace(&[
        ("app.dpr", consumer),
        ("first.pas", first),
        ("second.pas", second),
        ("local.dpr", global),
    ]);
    assert_eq!(
        links(&inv, "CALLS"),
        [
            ("Use".into(), "TA.Run".into()),
            ("Use".into(), "TB.Run".into()),
            ("Use".into(), "TLocal.Run".into()),
            ("Use".into(), "TA.Run".into()),
        ]
    );
}

#[test]
fn delphi_forms_hint_at_bare_recursion_only_for_the_matching_unit() {
    let form = "object MainForm: TMainForm\nend";
    for (unit, sibling, mode, recursive) in [
        ("src/Main.pas", "src/Main.dfm", "", true),
        ("src/Main.PAS", "src/main.DFM", "", true),
        ("src/Main.pas", "other/Main.dfm", "", false),
        ("src/Main.pas", "src/Other.dfm", "", false),
        ("src/Main.pas", "src/Main.lfm", "", false),
        ("src/Main.pp", "src/Main.dfm", "", false),
        ("src/Main.pas", "src/Main.dfm", "{$mode objfpc}", false),
        ("src/Main.pas", "src/Main.dfm", "{$mode fpc}", false),
        (
            "src/Main.pas",
            "src/Main.dfm",
            "{$ifdef OTHER}{$mode fpc}{$endif}",
            true,
        ),
    ] {
        let source = format!(
            r"unit Main; {mode}
interface
function Value: Integer;
implementation
function Value: Integer;
  procedure Deep; begin Value := Value + Result; end;
begin Value := 1; WriteLn(Value); Result := Value(); end;
end."
        );
        let mut inv = workspace(&[(unit, &source), (sibling, form)]);
        let mut expected = vec![("Value".into(), "Value".into())];
        if recursive {
            expected.push(("Value".into(), "Value".into()));
            expected.push(("Value.Deep".into(), "Value".into()));
        }
        for full in [false, true] {
            inv.full = full;
            assert_eq!(
                links(&inv, "CALLS"),
                expected,
                "{unit} {sibling} {mode} full={full}"
            );
        }
    }
}

#[test]
fn interface_members_and_bases_ignore_implementation_only_names_and_imports() {
    let workers = r"unit Workers; interface
type TWorker = class procedure Run; end;
     TService = class procedure Check; end;
implementation end.";
    let extra = r"unit Extra; interface
type TService = class procedure Check; end;
     TPrivate = class procedure Hide; end;
implementation end.";
    let ui = r"unit UI; interface uses Workers;
type TView = class(TWorker)
  Worker: TWorker;
  Service: TService;
  Hidden: TPrivate;
  property Current: TWorker read Worker;
  procedure Draw;
end;
var View: TView;
implementation uses Extra;
type TWorker = class procedure Run; end;
     TInternal = class(TWorker)
       Worker: TWorker;
       Hidden: TPrivate;
       procedure Draw;
     end;
procedure TView.Draw;
begin Worker.Run; Self.Current.Run; Service.Check; Hidden.Hide; inherited Run; end;
procedure TInternal.Draw;
begin Worker.Run; Hidden.Hide; inherited Run; end;
end.";
    let app = r"program App; uses UI;
begin View.Worker.Run; View.Service.Check; View.Hidden.Hide; end.";
    let mut inv = workspace(&[
        ("ui.pas", ui),
        ("app.dpr", app),
        ("workers.pas", workers),
        ("extra.pas", extra),
    ]);
    for full in [false, true] {
        inv.full = full;
        let p = Project::new(&inv);
        let mut calls = Vec::new();
        let mut bases = Vec::new();
        for file in &inv.files[..2] {
            p.scan(file, &mut |edge| {
                let target = inv
                    .files
                    .iter()
                    .find(|f| f.symbols.iter().any(|s| s.id == edge.to_id));
                if edge.kind == "CALLS" {
                    calls.push(target.unwrap().path.as_str());
                } else if edge.kind == "EXTENDS" {
                    bases.push(target.unwrap().path.as_str());
                }
            });
        }
        let mut expected = vec!["workers.pas"; 3];
        if full {
            expected.push("workers.pas");
            assert_eq!(bases, ["workers.pas", "ui.pas"]);
        } else {
            assert!(bases.is_empty());
        }
        expected.extend(["ui.pas", "extra.pas"]);
        if full {
            expected.push("ui.pas");
        }
        expected.extend(["workers.pas", "workers.pas"]);
        assert_eq!(calls, expected, "full={full}");
    }
}

#[test]
fn modified_class_headers_keep_bases_interfaces_and_inherited_calls() {
    let base = r"unit Base; interface
type TBase<T> = class procedure Run; end;
     ITask = interface end;
implementation end.";
    for header in ["class abstract", "class SeAlEd", "packed class"] {
        let source = format!(
            r"unit Child; interface uses Base;
type TChild = {header}(Base.TBase<Integer>, ITask)
    procedure Test;
  end;
implementation
procedure TChild.Test; begin Run; inherited Run; end;
end."
        );
        let mut inv = workspace(&[("base.pas", base), ("child.pas", &source)]);
        for full in [false, true] {
            inv.full = full;
            for kind in ["INHERITS", "EXTENDS", "IMPLEMENTS", "CALLS"] {
                let expected = match kind {
                    _ if !full => vec![],
                    "CALLS" => vec![("TChild.Test".into(), "TBase.Run".into()); 2],
                    "IMPLEMENTS" => vec![("TChild".into(), "ITask".into())],
                    _ => vec![("TChild".into(), "TBase".into())],
                };
                assert_eq!(links(&inv, kind), expected, "{header} {kind} full={full}");
            }
        }
        let child = inv.files[1]
            .symbols
            .iter()
            .find(|s| s.name == "TChild")
            .unwrap();
        assert_eq!(
            child.signature,
            format!("TChild = {header}(Base.TBase<Integer>, ITask)")
        );
    }
}

#[test]
fn modified_nested_aliases_and_baseless_classes_keep_their_header_boundaries() {
    let source = r"program App;
type TBase = class procedure Run; end;
     TOuter = class
       type TInner = class sealed(TBase);
       procedure Test;
     end;
     TPlain = class abstract
       procedure Other(A: TBase);
     end;
procedure TOuter.Test;
var Inner: TOuter.TInner;
begin Inner.Run; end;
begin end.";
    let inv = workspace(&[("app.dpr", source)]);
    assert_eq!(
        links(&inv, "EXTENDS"),
        [("TOuter.TInner".into(), "TBase".into())]
    );
    assert_eq!(
        links(&inv, "CALLS"),
        [("TOuter.Test".into(), "TBase.Run".into())]
    );
    let plain = inv.files[0]
        .symbols
        .iter()
        .find(|s| s.name == "TPlain")
        .unwrap();
    assert_eq!(plain.signature, "TPlain = class abstract");
    for modifier in ["abstract", "sealed"] {
        let broken = format!("class {modifier} ( TBase; X = class ( TSecond )");
        let ts = tokens(&broken).collect::<Vec<_>>();
        assert_eq!(type_header_end(&ts, 0), None);
    }
}

#[test]
fn shortened_modified_classes_do_not_capture_later_unit_declarations() {
    let mut baseline = None;
    for suffix in ["sealed(TBase) end;", "sealed(TBase);", "abstract(TBase);"] {
        let source = format!(
            r"unit U;
interface
type TBase = class end;
     TChild = class {suffix}
     TOther = class procedure Work; end;
procedure Start;
implementation
procedure TOther.Work; begin end;
procedure Start; begin end;
end."
        );
        let inv = workspace(&[("u.pas", &source)]);
        let ids = inv.files[0]
            .symbols
            .iter()
            .map(|s| (s.id.clone(), s.container_id.clone()))
            .collect::<Vec<_>>();
        assert!(ids
            .iter()
            .any(|(id, owner)| id.ends_with(":method:TOther.Work")
                && owner.ends_with(":class:TOther")));
        assert!(ids
            .iter()
            .any(|(id, owner)| id.ends_with(":procedure:Start") && owner.ends_with(":unit:U")));
        assert_eq!(
            baseline.get_or_insert_with(|| ids.clone()),
            &ids,
            "{suffix}"
        );
    }
}
