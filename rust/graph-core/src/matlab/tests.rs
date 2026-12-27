use super::*;

fn inventory(sources: &[(&str, &str)]) -> (Inventory, Vec<String>) {
    let mut inv = Inventory {
        full: true,
        ..Default::default()
    };
    let mut failures = Vec::new();
    for &(path, source) in sources {
        let parsed = parse(path, source.as_bytes());
        failures.extend(parsed.failures.into_iter().map(|d| d.detail));
        let mut f = File {
            language: "MATLAB".into(),
            path: path.into(),
            id: path.into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        };
        f.symbols = crate::symbols::records("test", &f, parsed.entities);
        inv.files.push(f);
    }
    (inv, failures)
}

fn symbols(sources: &[(&str, &str)]) -> Vec<String> {
    let (inv, failures) = inventory(sources);
    assert!(failures.is_empty(), "{failures:?}");
    inv.files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| format!("{}:{}", s.kind, s.qualified_name))
        .collect()
}

fn edges(sources: &[(&str, &str)]) -> Vec<String> {
    let (inv, failures) = inventory(sources);
    assert!(failures.is_empty(), "{failures:?}");
    let names: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| f.symbols.iter())
        .map(|s| (s.id.clone(), s.qualified_name.clone()))
        .collect();
    let mut out = Vec::new();
    resolve(&inv, &mut |e| {
        assert!(e.evidence[0].start_line > 0);
        out.push(format!(
            "{} {} {}",
            names[&e.from_id], e.kind, names[&e.to_id]
        ));
    });
    out
}

const COMPUTE: &str = "function y = compute(x)
% compute doubles, then scales
y = helper(x);
y = scale(y, 2);
y = inner(y);
  function z = inner(w)
    if w > 0
      z = w(end) + 1;
    else
      z = 0;
    end
  end
end

function r = helper(v)
r = v * 2;
end
";

#[test]
fn function_file_has_primary_nested_and_local_functions() {
    assert_eq!(
        symbols(&[("compute.m", COMPUTE)]),
        [
            "function:compute",
            "function:compute.inner",
            "function:helper"
        ]
    );
}

#[test]
fn calls_bind_to_nested_local_and_path_functions() {
    let scale = "function out = scale(v, k)\nout = v * k;\nend\n";
    assert_eq!(
        edges(&[("compute.m", COMPUTE), ("lib/scale.m", scale)]),
        [
            "compute CALLS helper",
            "compute CALLS scale",
            "compute CALLS compute.inner"
        ]
    );
}

#[test]
fn functions_without_end_close_at_the_next_function() {
    let src = "function a()\nb();\nfunction b()\ndisp(1)\n";
    let (inv, failures) = inventory(&[("a.m", src)]);
    assert!(failures.is_empty(), "{failures:?}");
    let lines: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.qualified_name.clone(), s.start_line, s.end_line))
        .collect();
    assert_eq!(lines, [("a".into(), 1, 2), ("b".into(), 3, 4)]);
    assert_eq!(edges(&[("a.m", src)]), ["a CALLS b"]);
}

const ACCOUNT: &str = "classdef Account < handle & Base
  properties
    Balance (1,1) double = 0
  end
  properties (Access = private)
    Owner
  end
  methods
    function obj = Account(owner)
      obj.Owner = owner;
    end
    function deposit(obj, amount)
      obj.Balance = obj.Balance + amount;
      obj.log(amount);
      audit(obj, amount);
      record(amount);
    end
    function audit(obj, v)
      notify(obj, 'Changed');
    end
  end
  methods (Static)
    function a = create()
      a = Account('me');
    end
  end
end

function record(v)
disp(v);
end
";

const BASE: &str = "classdef Base < handle
  methods
    function log(obj, v)
      disp(v);
    end
  end
end
";

#[test]
fn classdef_has_methods_properties_and_local_functions() {
    assert_eq!(
        symbols(&[("Account.m", ACCOUNT)]),
        [
            "class:Account",
            "property:Account.Balance",
            "property:Account.Owner",
            "method:Account.Account",
            "method:Account.deposit",
            "method:Account.audit",
            "method:Account.create",
            "function:record",
        ]
    );
}

#[test]
fn methods_bind_on_the_own_object_and_parents_read() {
    assert_eq!(
        edges(&[("Account.m", ACCOUNT), ("Base.m", BASE)]),
        [
            "Account EXTENDS Base",
            "Account INHERITS Base",
            "Account.deposit CALLS Base.log",
            "Account.deposit CALLS Account.audit",
            "Account.deposit CALLS record",
            "Account.create CONSTRUCTS Account",
        ]
    );
}

#[test]
fn a_parent_that_is_not_read_hides_inherited_methods() {
    // Without Base.m, `obj.log` could be defined by Base: no edge.
    assert_eq!(
        edges(&[("Account.m", ACCOUNT)]),
        [
            "Account.deposit CALLS Account.audit",
            "Account.deposit CALLS record",
            "Account.create CONSTRUCTS Account",
        ]
    );
}

#[test]
fn variables_commands_scripts_and_evaluation_bind_nothing() {
    let helper = "function helper()\nend\n";
    let on = "function on()\nend\n";
    // `helper` is a variable here, `hold on` is a command, and `eval`
    // can create any variable.
    let a = "function a()\nhelper = 3;\nx = helper(1);\nhold on\nend\n";
    let b = "function b()\neval('helper = 1;');\nhelper(1);\nend\n";
    // Script code shares the caller's workspace.
    let script = "% run\nhelper(1);\n";
    assert!(edges(&[
        ("helper.m", helper),
        ("on.m", on),
        ("a.m", a),
        ("b.m", b),
        ("run_all.m", script)
    ])
    .is_empty());
}

#[test]
fn scripts_are_symbols_and_local_functions_bind() {
    let src = "% setup\ndata = [1 2 3];\nr = twice(data);\n\nfunction y = twice(x)\ny = 2 * x;\nhalf(y);\nend\nfunction half(v)\nend\n";
    assert_eq!(
        symbols(&[("setup.m", src)]),
        ["script:setup", "function:twice", "function:half"]
    );
    assert_eq!(edges(&[("setup.m", src)]), ["twice CALLS half"]);
}

#[test]
fn competing_files_and_dispatching_names_bind_nothing() {
    let f = "function f()\nend\n";
    let caller = "function caller(x)\nf();\ndeposit(x, 1);\nend\n";
    let deposit = "function deposit(a, b)\nend\n";
    let cls = "classdef C\n methods\n  function deposit(obj, v)\n  end\n end\nend\n";
    assert!(edges(&[
        ("a/f.m", f),
        ("b/f.m", f),
        ("caller.m", caller),
        ("deposit.m", deposit),
        ("C.m", cls),
    ])
    .is_empty());
}

#[test]
fn private_and_package_functions_bind() {
    let caller = "function caller()\nhelp();\npkg.sub.tool(1);\ny = pkg.Shape(2);\nend\n";
    let private = "function help()\nend\n";
    let other = "function help()\nend\n";
    let tool = "function tool(x)\nend\n";
    let shape = "classdef Shape\nend\n";
    assert_eq!(
        edges(&[
            ("src/caller.m", caller),
            ("src/private/help.m", private),
            ("help.m", other),
            ("src/+pkg/+sub/tool.m", tool),
            ("src/+pkg/Shape.m", shape),
        ]),
        [
            "caller CALLS help",
            "caller CALLS tool",
            "caller CONSTRUCTS Shape"
        ]
    );
}

#[test]
fn comments_strings_and_continuations_hide_calls() {
    let helper = "function helper()\nend\n";
    let src = "function a()\n%{\nhelper();\n%}\ns = 'helper()';\nt = \"helper\";\nx = [1, ... helper()\n 2]';\nend\n";
    assert!(edges(&[("helper.m", helper), ("a.m", src)]).is_empty());
    let (_, failures) = inventory(&[("a.m", src)]);
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn unbalanced_blocks_report_a_partial_parse() {
    let (inv, failures) = inventory(&[("a.m", "function a()\nif x\nend\nend\nend\n")]);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(inv.files[0].symbols.len(), 1);
}

#[test]
fn locally_bound_names_bind_nothing() {
    let data = "function d = data()\nend\n";
    let opts = "function o = opts()\nend\n";
    let color = "classdef Color\nend\n";
    let helper = "function helper()\nend\n";
    // An anonymous function's parameter, a dynamic field assignment, an
    // assignment after `else` on its line, a name=value option and a
    // continuation right after a number.
    let a = "function r = a(v)\nf = @(data) data(1) + 1;\nr = f(v);\nend\n";
    let b =
        "function r = b(keys)\nfor k = 1:numel(keys)\nopts.(keys{k}) = k;\nend\nr = opts;\nend\n";
    let c = "function c()\nif true\nelse data = 3;\nend\nr = data(1);\nend\n";
    let d = "function d2(x)\nplot(x, Color=\"r\");\nend\n";
    let e = "function e()\ny = 1... see helper(2)\n+ 2;\nend\n";
    assert!(edges(&[
        ("data.m", data),
        ("opts.m", opts),
        ("Color.m", color),
        ("helper.m", helper),
        ("a.m", a),
        ("b.m", b),
        ("c.m", c),
        ("d2.m", d),
        ("e.m", e),
    ])
    .is_empty());
}

#[test]
fn a_nested_parameter_hides_the_object() {
    let src = "classdef A < handle\n methods\n  function run(obj, other)\n   inner(other);\n   function inner(obj)\n    obj.go();\n   end\n  end\n  function go(obj)\n  end\n end\nend\n";
    assert_eq!(edges(&[("A.m", src)]), ["A.run CALLS A.run.inner"]);
}

#[test]
fn builtins_and_dot_matlab_files_answer_no_name() {
    let caller = "function c(x)\nstrsplit(x);\nfoo(x);\nend\n";
    let shim = "function strsplit(x)\nend\n";
    let foo = "function foo(x)\nend\n";
    assert!(edges(&[
        ("c.m", caller),
        ("compat/strsplit.m", shim),
        ("foo.matlab", foo)
    ])
    .is_empty());
}

#[test]
fn signature_only_methods_are_declared_and_dispatch() {
    let shape = "classdef (Abstract) Shape\n methods (Abstract)\n  a = area(obj)\n end\n methods\n  function d = describe(obj)\n   d = obj.area();\n  end\n  [w, h] = extent(obj)\n end\nend\n";
    let extent = "function [w, h] = extent(obj)\nw = 1; h = 1;\nend\n";
    let area = "function area(x)\nend\n";
    let user = "function u(s)\narea(s);\nend\n";
    assert_eq!(
        symbols(&[("@Shape/Shape.m", shape)]),
        [
            "class:Shape",
            "method:Shape.area",
            "method:Shape.describe",
            "method:Shape.extent"
        ]
    );
    let shape_user = "function v(s)\nShape.extent(s);\nend\n";
    assert_eq!(
        edges(&[
            ("@Shape/Shape.m", shape),
            ("@Shape/extent.m", extent),
            ("area.m", area),
            ("u.m", user),
            ("v.m", shape_user),
        ]),
        ["Shape.describe CALLS Shape.area", "v CALLS extent"]
    );
}

#[test]
fn accessors_and_events_parse_and_are_not_dispatch_names() {
    let acc = "classdef Acc < handle\n properties (Dependent)\n  Balance\n end\n events\n  Changed\n end\n methods\n  function v = get.Balance(obj)\n   v = obj.total();\n  end\n  function t = total(obj)\n   t = 1;\n  end\n end\nend\n";
    let balance = "function Balance(x)\nend\n";
    let caller = "function c(x)\nBalance(x);\nend\n";
    assert_eq!(
        edges(&[("Acc.m", acc), ("Balance.m", balance), ("c.m", caller)]),
        ["Acc.get.Balance CALLS Acc.total", "c CALLS Balance"]
    );
}

#[test]
fn malformed_headers_and_command_words_do_not_break_the_file() {
    let (inv, failures) = inventory(&[("A.m", "classdef (A]\nB < C\n")]);
    assert_eq!(inv.files[0].symbols.len(), 0);
    assert_eq!(failures.len(), 1, "{failures:?}");
    let src = "function a()\nhelp function\nb();\nend\nfunction b()\nend\n";
    assert_eq!(edges(&[("a.m", src)]), ["a CALLS b"]);
}

#[test]
fn a_lattice_of_parents_is_searched_once_per_class() {
    // Each level has two classes that both inherit from both classes of the
    // next level; a lookup that misses must not visit 2^levels paths.
    let mut sources = Vec::new();
    for level in 0..40 {
        for side in ["a", "b"] {
            let name = format!("L{level}{side}");
            let parents = if level == 39 {
                "handle".to_owned()
            } else {
                format!("L{}a & L{}b", level + 1, level + 1)
            };
            let body = if level == 0 && side == "a" {
                "  methods\n    function f(obj)\n      obj.missing();\n    end\n  end\n"
            } else {
                ""
            };
            sources.push((
                format!("{name}.m"),
                format!("classdef {name} < {parents}\n{body}end\n"),
            ));
        }
    }
    let refs: Vec<_> = sources
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let found = edges(&refs);
    assert_eq!(found.iter().filter(|e| e.contains("CALLS")).count(), 0);
}

const HELPER: &str = "function helper()\nend\n";

#[test]
fn names_in_strings_and_comments_bind_nothing() {
    // A doubled quote in either quoting form, `%` and `#` comments, and
    // block comments in both forms.
    let src = "function a(x)\ns = 'it''s helper()';\nt = \"say \"\"helper()\"\" \";\n% helper()\n# helper()\n%{\nhelper()\n%}\n#{\nhelper()\n#}\nend\n";
    assert!(edges(&[("helper.m", HELPER), ("a.m", src)]).is_empty());
}

#[test]
fn a_quote_after_a_value_is_a_transpose() {
    // Were a quote read as a string here, it would hide the call after it.
    let src = "function b(x)\ny = x'; helper();\nz = x(1)'; helper();\nw = [x]'; helper();\nv = x.'; helper();\nu = \"ab\"'; helper();\nend\n";
    assert_eq!(
        edges(&[("helper.m", HELPER), ("b.m", src)]),
        ["b CALLS helper"; 5]
    );
}

#[test]
fn a_string_two_dialects_end_apart_leaves_the_file_unbound() {
    // `"path\"` ends at the backslash's quote in one dialect and escapes it
    // in the other, so `helper(1)` may be code or text; nothing in the
    // file binds, though its functions are declared.
    let doubt = "function c()\ns = \"path\\\" helper(1) \";\nend\nfunction d()\nhelper();\nend\n";
    let (inv, failures) = inventory(&[("helper.m", HELPER), ("c.m", doubt)]);
    let names: Vec<_> = inv.files[1].symbols.iter().map(|s| &s.name).collect();
    assert_eq!(names, ["c", "d"]);
    // The file says so in a diagnostic.
    assert_eq!(failures.len(), 1, "{failures:?}");
    let mut found = Vec::new();
    resolve(&inv, &mut |e| found.push(e));
    assert!(found.is_empty());
    // Escapes both dialects end alike leave the file certain.
    let plain = "function e()\ns = \"a\\\\\"; helper();\nt = \"x\\n\"; helper();\nend\n";
    assert_eq!(
        edges(&[("helper.m", HELPER), ("e.m", plain)]),
        ["e CALLS helper"; 2]
    );
}

#[test]
fn crlf_line_endings_read_like_lf() {
    let crlf = COMPUTE.replace('\n', "\r\n");
    let scale = "function out = scale(v, k)\r\nout = v * k;\r\nend\r\n";
    let (inv, failures) = inventory(&[("compute.m", &crlf)]);
    assert!(failures.is_empty(), "{failures:?}");
    let lines: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.qualified_name.clone(), s.start_line, s.end_line))
        .collect();
    assert_eq!(
        lines,
        [
            ("compute".into(), 1, 13),
            ("compute.inner".into(), 6, 12),
            ("helper".into(), 15, 17)
        ]
    );
    let cmd = "function a()\r\nhold on\r\nhelper();\r\n%{\r\nscale(1, 2);\r\n%}\r\nend\r\n";
    assert_eq!(
        edges(&[
            ("compute.m", &crlf),
            ("lib/scale.m", scale),
            ("helper.m", HELPER),
            ("on.m", "function on()\r\nend\r\n"),
            ("a.m", cmd),
        ]),
        [
            "compute CALLS helper",
            "compute CALLS scale",
            "compute CALLS compute.inner",
            "a CALLS helper"
        ]
    );
}

#[test]
fn alternative_closers_end_their_blocks() {
    let src = "function a(x)\n if x\n  b();\n endif\n for k = 1:2\n  b();\n endfor\nendfunction\nfunction b()\n while true\n  helper();\n endwhile\n try\n  helper();\n catch err\n end_try_catch\nendfunction\n";
    assert_eq!(symbols(&[("a.m", src)]), ["function:a", "function:b"]);
    assert_eq!(
        edges(&[("helper.m", HELPER), ("a.m", src)]),
        ["a CALLS b", "a CALLS b", "b CALLS helper", "b CALLS helper"]
    );
    let class = "classdef K < handle\n properties\n  N\n endproperties\n methods\n  function go(obj)\n   obj.stop();\n  endfunction\n  function stop(obj)\n  endfunction\n endmethods\nendclassdef\n";
    assert_eq!(edges(&[("K.m", class)]), ["K.go CALLS K.stop"]);
}

#[test]
fn a_function_file_without_end_closes_at_the_file_end() {
    let src = "function a()\nhelper();\nx = 1;\n% a trailing comment\n";
    let (inv, failures) = inventory(&[("a.m", src)]);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(inv.files[0].symbols[0].end_line, 3);
    assert_eq!(
        edges(&[("helper.m", HELPER), ("a.m", src)]),
        ["a CALLS helper"]
    );
}

#[test]
fn closed_and_unclosed_functions_mixed_declare_and_bind_nothing() {
    // `a` closes with `end` and `b` does not: where each function ends is
    // not certain. The functions are declared; no call binds.
    let mixed = "function a()\nb();\nend\nfunction b()\nhelper();\n";
    // A block still open where the next function starts.
    let open = "function c()\nif true\nhelper();\nfunction d()\nhelper();\nend\n";
    for (path, src, names) in [("a.m", mixed, ["a", "b"]), ("c.m", open, ["c", "d"])] {
        let (inv, failures) = inventory(&[(path, src), ("helper.m", HELPER)]);
        assert_eq!(failures.len(), 1, "{failures:?}");
        let declared: Vec<_> = inv.files[0]
            .symbols
            .iter()
            .map(|s| s.qualified_name.as_str())
            .collect();
        assert_eq!(declared, names);
        let mut found = Vec::new();
        resolve(&inv, &mut |e| found.push(e));
        assert!(found.is_empty(), "{path}");
    }
}

#[test]
fn a_file_named_like_a_builtin_is_never_bound_by_a_call() {
    // `disp` is on the fixed builtin list: its one path file binds nothing.
    // `foo` binds to its one path file; `bar` has two, so it binds nothing.
    let caller = "function c(x)\ndisp(x);\nfoo(x);\nbar(x);\nend\n";
    let f = |name: &str| format!("function {name}(x)\nend\n");
    let (disp, foo, bar) = (f("disp"), f("foo"), f("bar"));
    assert_eq!(
        edges(&[
            ("c.m", caller),
            ("disp.m", &disp),
            ("foo.m", &foo),
            ("a/bar.m", &bar),
            ("b/bar.m", &bar),
        ]),
        ["c CALLS foo"]
    );
}

#[test]
fn a_method_a_read_subclass_may_override_binds_nothing() {
    let shape = "classdef Shape < handle\n methods\n  function describe(obj)\n   obj.area();\n   render(obj);\n   obj.label();\n   obj.edges();\n   area(obj);\n  end\n  function area(obj)\n  end\n  function render(obj)\n  end\n  function label(obj)\n  end\n  function edges(obj)\n  end\n end\nend\n";
    // Circle overrides `area` directly, Square overrides `label` through
    // Rect, and Tri's parent was not read, so it may extend Shape.
    let circle = "classdef Circle < Shape\n methods\n  function area(obj)\n  end\n end\nend\n";
    let rect = "classdef Rect < Shape\nend\n";
    let square = "classdef Square < Rect\n methods\n  function label(obj)\n  end\n end\nend\n";
    let tri = "classdef Tri < Polygon\n methods\n  function edges(obj)\n  end\n end\nend\n";
    assert_eq!(
        edges(&[
            ("Shape.m", shape),
            ("Circle.m", circle),
            ("Rect.m", rect),
            ("Square.m", square),
            ("Tri.m", tri),
        ]),
        [
            "Shape.describe CALLS Shape.render",
            "Circle EXTENDS Shape",
            "Circle INHERITS Shape",
            "Rect EXTENDS Shape",
            "Rect INHERITS Shape",
            "Square EXTENDS Rect",
            "Square INHERITS Rect",
        ]
    );
    // A method file in a class folder whose class was not read may override.
    let folder = "function label(obj)\nend\n";
    assert_eq!(
        edges(&[("Shape.m", shape), ("@Other/label.m", folder)])
            .iter()
            .filter(|e| e.contains("label"))
            .count(),
        0
    );
}

#[test]
fn accessors_have_their_class_as_container() {
    // Methods named `get` and `set` come first: the accessors are still
    // the class's, not theirs.
    let acc = "classdef Acc < handle\n properties (Dependent)\n  Balance\n end\n methods\n  function r = get(obj)\n   r = 0;\n  end\n  function set(obj, v)\n  end\n  function v = get.Balance(obj)\n   v = 1;\n  end\n  function set.Balance(obj, v)\n  end\n end\nend\n";
    let (inv, failures) = inventory(&[("Acc.m", acc)]);
    assert!(failures.is_empty(), "{failures:?}");
    let syms = &inv.files[0].symbols;
    let class = syms
        .iter()
        .find(|s| s.kind == "class")
        .map(|s| s.id.clone());
    let accessors: Vec<_> = syms
        .iter()
        .filter(|s| s.qualified_name.contains(".get.") || s.qualified_name.contains(".set."))
        .collect();
    assert_eq!(accessors.len(), 2);
    for s in accessors {
        assert_eq!(
            Some(s.container_id.as_str()),
            class.as_deref(),
            "{}",
            s.qualified_name
        );
    }
}

#[test]
fn a_large_file_resolves_in_linear_time() {
    // Each lookup reads indexes built once per file; scanning every
    // definition per call would take minutes here.
    let n = 100_000;
    let mut src = String::from("function f0()\nend\n");
    for i in 1..n {
        src.push_str(&format!("function f{i}()\nf{}();\nend\n", i - 1));
    }
    let start = std::time::Instant::now();
    let found = edges(&[("f0.m", &src)]);
    assert_eq!(found.len(), n - 1);
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}

#[test]
fn a_class_folder_class_is_constructed_by_name() {
    // The class file of `@Pen/` is the class, not a method name of it.
    let pen = "classdef Pen\n methods\n  function obj = Pen()\n  end\n end\nend\n";
    let ink = "function ink(obj)\nend\n";
    let caller = "function c()\np = Pen();\nend\n";
    assert_eq!(
        edges(&[("@Pen/Pen.m", pen), ("@Pen/ink.m", ink), ("c.m", caller)]),
        ["c CONSTRUCTS Pen"]
    );
}

#[test]
fn a_metaclass_query_constructs_nothing() {
    let cls = "classdef Probe\nend\n";
    let src = "function t()\nmc = ?Probe;\nm2 = ?pkg.Probe;\nend\n";
    assert!(edges(&[("Probe.m", cls), ("+pkg/Probe.m", cls), ("t.m", src)]).is_empty());
}

#[test]
fn arguments_blocks_close_with_their_own_end() {
    let f = "function y = f(x)\narguments\n  x (1,1) double {mustBePositive}\nend\ny = helper(x);\nend\n";
    let (inv, failures) = inventory(&[("f.m", f)]);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(inv.files[0].symbols[0].end_line, 6);
    let positive = "function mustBePositive(x)\nend\n";
    assert_eq!(
        edges(&[
            ("f.m", f),
            ("helper.m", HELPER),
            ("mustBePositive.m", positive)
        ]),
        ["f CALLS helper"]
    );
    let class = "classdef C\n methods\n  function obj = C(x)\n   arguments (Repeating)\n    x double\n   end\n   y = helper(x);\n  end\n end\nend\n";
    assert_eq!(symbols(&[("C.m", class)]), ["class:C", "method:C.C"]);
    assert_eq!(
        edges(&[("C.m", class), ("helper.m", HELPER)]),
        ["C.C CALLS helper"]
    );
}

#[test]
fn unbalanced_brackets_are_reported_and_bind_nothing() {
    let src = "function a()\nfoo(1\nfunction b()\nbar()\n";
    let bar = "function bar()\nend\n";
    let (inv, failures) = inventory(&[("a.m", src), ("bar.m", bar)]);
    assert_eq!(failures.len(), 1, "{failures:?}");
    let mut found = Vec::new();
    resolve(&inv, &mut |e| found.push(e));
    assert!(found.is_empty());
    let (_, failures) = inventory(&[("c.m", "function c()\nx = 1];\nend\n")]);
    assert_eq!(failures.len(), 1, "{failures:?}");
}

#[test]
fn wrongly_closed_groups_cost_one_statement() {
    // Each `(` closed by `]` must not search the rest of its statement:
    // here one statement of 100,000 groups.
    let mut src = String::from("function a()\nx = 0");
    for _ in 0..100_000 {
        src.push_str(" + a(1]");
    }
    src.push_str(";\nend\n");
    let start = std::time::Instant::now();
    let _ = inventory(&[("a.m", &src)]);
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}

#[test]
fn dotted_commands_and_do_as_a_name_bind_nothing() {
    let verbose = "function verbose()\nend\n";
    let doer = "function do(x)\nend\n";
    let a = "function a()\nmypkg.setup verbose\nend\n";
    let b = "function b()\ndo = 5;\ny = do(2);\nend\n";
    assert!(edges(&[
        ("verbose.m", verbose),
        ("do.m", doer),
        ("a.m", a),
        ("b.m", b)
    ])
    .is_empty());
}

// Each header: its name, signature, outputs and parameters.
#[test]
fn headers_read_from_their_tokens() {
    let cases: &[(&str, &str, &str, &[&str], &[&str])] = &[
        (
            "function [a, b] = split(x)\nend\n",
            "split",
            "function [a, b] = split(x)",
            &["a", "b"],
            &["x"],
        ),
        (
            "function [a,b,c]=split3(x,y)\nend\n",
            "split3",
            "function [a,b,c]=split3(x,y)",
            &["a", "b", "c"],
            &["x", "y"],
        ),
        (
            "function show(x, y)\nend\n",
            "show",
            "function show(x, y)",
            &[],
            &["x", "y"],
        ),
        (
            "function run_all\nend\n",
            "run_all",
            "function run_all",
            &[],
            &[],
        ),
        (
            "function y = twice\nend\n",
            "twice",
            "function y = twice",
            &["y"],
            &[],
        ),
        (
            "function [a, ...\n   b] = pair(x, ... first\n   y)\nend\n",
            "pair",
            "function [a, b] = pair(x, y)",
            &["a", "b"],
            &["x", "y"],
        ),
        (
            "function y = f(x) % doubles x, then; more\ny = 2 * x;\nend\n",
            "f",
            "function y = f(x)",
            &["y"],
            &["x"],
        ),
        (
            "function y = g(x), y = x; end\n",
            "g",
            "function y = g(x)",
            &["y"],
            &["x"],
        ),
        (
            "function h(x); disp(x); end\n",
            "h",
            "function h(x)",
            &[],
            &["x"],
        ),
        (
            "function varargout = v(~, varargin)\nend\n",
            "v",
            "function varargout = v(~, varargin)",
            &["varargout"],
            &["~", "varargin"],
        ),
        (
            "function [m, s] = stats(x)\nend\n",
            "stats",
            "function [m, s] = stats(x)",
            &["m", "s"],
            &["x"],
        ),
    ];
    for &(src, name, signature, outputs, params) in cases {
        let scan = scan(src);
        assert!(scan.error.is_none(), "{src}: {:?}", scan.error);
        let d = &scan.defs[0];
        assert_eq!(
            (d.name.as_str(), d.signature.as_str()),
            (name, signature),
            "{src}"
        );
        assert_eq!(d.outputs, outputs, "{src}");
        assert_eq!(d.params, params, "{src}");
    }
    // Methods, accessors and signatures without a body in a class.
    let class = "classdef (Sealed) Box < pkg.sub.Base & handle % a box
 properties
  Value double = 1
 end
 methods
  function v = get.Value(obj) % read
   v = obj.Value;
  end
  function obj = set.Value(obj, v)
   obj.Value = v;
  end
  [w, h] = extent(obj)
  function [w, h] = size2(obj, ...
     dim)
  end
 end
end
";
    let scan = scan(class);
    assert!(scan.error.is_none(), "{:?}", scan.error);
    let defs: Vec<_> = scan
        .defs
        .iter()
        .map(|d| {
            (
                d.name.as_str(),
                d.signature.as_str(),
                d.last.as_str(),
                d.accessor,
            )
        })
        .collect();
    assert_eq!(
        defs,
        [
            (
                "Box",
                "classdef (Sealed) Box < pkg.sub.Base & handle",
                "Box",
                false
            ),
            ("Box.Value", "Value double = 1", "Value", false),
            (
                "Box.get.Value",
                "function v = get.Value(obj)",
                "Value",
                true
            ),
            (
                "Box.set.Value",
                "function obj = set.Value(obj, v)",
                "Value",
                true
            ),
            ("Box.extent", "[w, h] = extent(obj)", "extent", false),
            (
                "Box.size2",
                "function [w, h] = size2(obj, dim)",
                "size2",
                false
            ),
        ]
    );
    assert_eq!(
        scan.parents,
        [
            (
                vec!["pkg".to_owned(), "sub".to_owned(), "Base".to_owned()],
                1
            ),
            (vec!["handle".to_owned()], 1)
        ]
    );
}

// Block keywords as a command's arguments are text: the file balances
// and its calls bind, closed by `end` or not.
#[test]
fn command_arguments_are_never_block_syntax() {
    let lines = [
        "help end",
        "help function",
        "doc if",
        "disp for while end",
        "hold on",
        "warning off all",
        "disp end;",
        "disp 'end', disp(1)",
        "if true, help end, end",
        "if true\nelse help end\nend",
        "mypkg.setup end",
        "disp [ end",
        "disp -end",
        "format long % end",
    ];
    for line in lines {
        for closed in [true, false] {
            let close = if closed { "end\n" } else { "" };
            let src = format!("function a()\n{line}\nhelper();\n{close}");
            let (inv, failures) = inventory(&[("a.m", &src), ("helper.m", HELPER)]);
            assert!(failures.is_empty(), "{line:?}: {failures:?}");
            let mut found = Vec::new();
            resolve(&inv, &mut |e| found.push(e.kind));
            assert_eq!(found, ["CALLS"], "{line:?} closed={closed}");
        }
    }
    // An operator between blanks makes an expression, so `helper` is read.
    let src = "function a(x)\nx - helper(1);\nend\n";
    assert_eq!(
        edges(&[("a.m", src), ("helper.m", HELPER)]),
        ["a CALLS helper"]
    );
}

// A command may define the names it takes, or any name, in the workspace.
#[test]
fn names_a_command_may_define_bind_nothing() {
    for line in [
        "syms helper",
        "syms x helper real",
        "global helper",
        "persistent helper",
        "load data",
        "run setup",
        "run('setup')",
        "evalin base x",
    ] {
        let src = format!("function a()\n{line}\nhelper(1);\nend\n");
        assert!(
            edges(&[("a.m", &src), ("helper.m", HELPER)]).is_empty(),
            "{line}"
        );
    }
}

// A continuation in command text leaves its end unknown.
#[test]
fn a_continuation_in_command_text_leaves_the_file_unbound() {
    let src = "function a()\ndisp x...\nhelper();\nend\n";
    let (inv, failures) = inventory(&[("a.m", src), ("helper.m", HELPER)]);
    assert_eq!(failures.len(), 1, "{failures:?}");
    let mut found = Vec::new();
    resolve(&inv, &mut |e| found.push(e));
    assert!(found.is_empty());
}

// `send(obj)` dispatches on the object; a parent that was not read may
// define `send`, so the one `send.m` on the path is not the answer.
#[test]
fn a_dispatch_a_parent_not_read_may_answer_binds_nothing() {
    let ledger = "classdef Ledger < Remote\n methods\n  function post(obj)\n   send(obj);\n  end\n end\nend\n";
    let send = "function send(x)\nend\n";
    assert!(edges(&[("Ledger.m", ledger), ("send.m", send)])
        .iter()
        .all(|e| !e.contains("send")));
    // With a parent that is read and lacks it, the path function answers.
    let local = "classdef Ledger < handle\n methods\n  function post(obj)\n   send(obj);\n  end\n end\nend\n";
    assert_eq!(
        edges(&[("Ledger.m", local), ("send.m", send)]),
        ["Ledger.post CALLS send"]
    );
}

// Nesting past the limit stops the reader with a diagnostic, in time and
// space linear in the file.
#[test]
fn deep_nesting_stops_at_the_limit() {
    let depth = 50_000;
    let src = "function a\n".repeat(depth) + &"end\n".repeat(depth);
    let start = std::time::Instant::now();
    let parsed = parse("a.m", src.as_bytes());
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(parsed.failures.len(), 1);
    assert_eq!(parsed.failures[0].code, "E_PARSE_DEPTH_EXCEEDED");
    assert!(parsed.entities.len() <= NESTING + 1);
    let deep = "if x\n".repeat(depth) + "helper();\n" + &"end\n".repeat(depth);
    let src = format!("function a(x)\n{deep}end\n");
    let (inv, failures) = inventory(&[("a.m", &src), ("helper.m", HELPER)]);
    assert_eq!(failures.len(), 1);
    let mut found = Vec::new();
    resolve(&inv, &mut |e| found.push(e));
    assert!(found.is_empty());
}

// Only the MATLAB resolver binds MATLAB code: an array parameter called
// like a local function gains no flow from the shared passes.
#[test]
fn the_shared_passes_add_nothing_to_matlab() {
    let src = "function f(helper, x)\ny = helper(x);\nz = other(y);\nend\nfunction helper(v)\nend\nfunction r = other(v)\nr = v;\nend\n";
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:f.m".into(),
            path: "f.m".into(),
            language: "MATLAB".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.files[0].symbols.len() >= 3);
    let mut all = Vec::new();
    crate::resolve_base_relations(&mut inv, |r| all.push(r));
    let mut own = Vec::new();
    resolve(&inv, &mut |r| own.push(r));
    let key = |r: &Relation| (r.from_id.clone(), r.to_id.clone(), r.kind.clone());
    let mut all: Vec<_> = all
        .iter()
        .filter(|r| r.kind != "CONTAINS" && r.kind != "DEFINES")
        .map(key)
        .collect();
    let mut own: Vec<_> = own.iter().map(key).collect();
    all.sort();
    own.sort();
    assert_eq!(all, own);
    assert_eq!(own.len(), 1);
}

// Declarations with validators and values keep their brackets whole, so
// the class balances and its calls bind.
#[test]
fn declarations_with_commas_in_brackets_balance() {
    let class = "classdef Gauge\n properties\n  Value double {mustBeInRange(Value,0,1)} = 0.5\n  Data double = [1, 2]\n  Names = {'a', 'b'}\n end\n methods\n  function show(obj, opts)\n   arguments\n    obj\n    opts.Name string {mustBeMember(opts.Name,[\"a\",\"b\"])} = \"a\"\n   end\n   helper();\n  end\n end\nend\n";
    assert_eq!(
        edges(&[("Gauge.m", class), ("helper.m", HELPER)]),
        ["Gauge.show CALLS helper"]
    );
}

// A command word in any script is a name, as the lexer reads names.
#[test]
fn non_ascii_command_words_are_names() {
    let src = "function a()\nsyms \u{e9}\n\u{e9}(1);\nend\n";
    let target = "function \u{e9}(x)\nend\n";
    assert!(edges(&[("a.m", src), ("\u{e9}.m", target)]).is_empty());
}

// Where the lexer could not decide command syntax, nothing binds.
#[test]
fn undecided_command_syntax_binds_nothing() {
    let on = "function on()\nend\n";
    for src in [
        "function f(x) hold on\nend\n",
        "function f(x)\nif x else hold on, end\nend\n",
    ] {
        assert!(edges(&[("f.m", src), ("on.m", on)]).is_empty(), "{src}");
    }
    let src = "function f(x)\nhold ...\n on\nend\n";
    let (inv, failures) = inventory(&[("f.m", src), ("on.m", on)]);
    assert_eq!(failures.len(), 1, "{failures:?}");
    let mut found = Vec::new();
    resolve(&inv, &mut |e| found.push(e));
    assert!(found.is_empty());
}

// A header that names no function, or a dotted name that is no accessor,
// declares nothing.
#[test]
fn headers_without_a_name_declare_nothing() {
    let src = "function outer\n function\n end\nend\n";
    assert_eq!(symbols(&[("outer.m", src)]), ["function:outer"]);
    let class = "classdef Cls\n properties\n  V\n end\n methods\n  function\n  end\n  function r = V.get.x(obj)\n  end\n  function r = get.V(obj)\n  end\n end\nend\n";
    assert_eq!(
        symbols(&[("Cls.m", class)]),
        ["class:Cls", "property:Cls.V", "method:Cls.get.V"]
    );
}

// A chain of classes that each override a method resolves without a walk
// per definer.
#[test]
fn a_long_chain_of_overrides_resolves_quickly() {
    let n = 1500;
    let files: Vec<(String, String)> = (0..n)
        .map(|k| {
            let parent = if k == 0 { "handle".to_owned() } else { format!("C{}", k - 1) };
            (
                format!("C{k}.m"),
                format!("classdef C{k} < {parent}\n methods\n  function m(obj)\n   obj.m();\n  end\n end\nend\n"),
            )
        })
        .collect();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let (inv, _) = inventory(&refs);
    let start = std::time::Instant::now();
    let mut calls = 0;
    resolve(&inv, &mut |e| calls += usize::from(e.kind == "CALLS"));
    assert!(
        start.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    // More classes define `m` than an override check reads, so no call
    // binds; below the bound only the last class, which nothing extends,
    // would bind its own.
    assert_eq!(calls, 0);
}

// Declarations whose bracketed values span lines balance; `syms f(t)`
// defines `f`; a `!` escape leaves the file unbound.
#[test]
fn multiline_values_symbolic_functions_and_shell_escapes() {
    let class = "classdef A\n properties\n  M double = [1 2\n   3 4]\n  C double = [0 0 1; ... first row\n   1 0 0]\n  Opts struct = struct('a', 1, ...\n   'b', 2) % options\n end\n methods\n  function f(obj)\n   helper();\n  end\n end\nend\n";
    assert_eq!(
        edges(&[("A.m", class), ("helper.m", HELPER)]),
        ["A.f CALLS helper"]
    );
    let syms = "function a()\nsyms helper(t)\nhelper(1);\nend\n";
    assert!(edges(&[("a.m", syms), ("helper.m", HELPER)]).is_empty());
    let shell = "function a()\n!make helper\nhelper();\nend\n";
    let (inv, failures) = inventory(&[("a.m", shell), ("helper.m", HELPER)]);
    assert_eq!(failures.len(), 1, "{failures:?}");
    let mut found = Vec::new();
    resolve(&inv, &mut |e| found.push(e));
    assert!(found.is_empty());
}

#[test]
fn a_blank_before_the_parenthesis_still_dispatches_on_the_object() {
    // `audit (obj, x)` is a call with `obj` first; inside brackets the
    // blank parts two elements, so `[audit (obj)]` names no argument.
    let base = "classdef Base < handle\n methods\n  function audit(obj, x)\n  end\n end\nend\n";
    let acc = "classdef Acc < Base\n methods\n  function run(obj, x)\n   audit (obj, x);\n  end\n  function v = list(obj)\n   v = [audit (obj)];\n  end\n end\nend\n";
    let got = edges(&[("Acc.m", acc), ("Base.m", base)]);
    assert!(
        got.contains(&"Acc.run CALLS Base.audit".to_owned()),
        "{got:?}"
    );
    assert!(
        !got.iter().any(|e| e.starts_with("Acc.list CALLS")),
        "{got:?}"
    );
}

#[test]
fn a_section_word_called_in_a_method_opens_no_declarations() {
    // `properties(obj)` in a method body is a call; `hold on` after it is
    // still a command, so `on` binds nothing.
    let cls = "classdef Plot\n properties(Access = private)\n  H\n end\n methods\n  function draw(obj)\n   properties(obj);\n   events(obj);\n   hold on\n  end\n end\nend\n";
    let on = "function on()\nend\n";
    let got = edges(&[("Plot.m", cls), ("on.m", on)]);
    assert!(!got.iter().any(|e| e.ends_with("CALLS on")), "{got:?}");
    assert!(symbols(&[("Plot.m", cls)]).contains(&"property:Plot.H".to_owned()));
    // A section whose attributes follow on the next line still opens.
    let cont = cls.replace(
        "properties(Access = private)",
        "properties ...\n  (Access = private)",
    );
    let got = edges(&[("Plot.m", &cont), ("on.m", on)]);
    assert!(!got.iter().any(|e| e.ends_with("CALLS on")), "{got:?}");
}

#[test]
fn an_uncertain_class_file_guards_every_name_it_declares() {
    // The string ends apart in two dialects, so `tally` may be a method.
    let widget = "classdef Widget\n  methods\n    function r = draw(obj)\n      if obj.on, s = \"a\\\"; end\n      r = 1;\n    end\n    function r = tally(obj)\n      r = 2;\n    end\n  end\nend\n";
    let use_ = "function use(w)\ntally(w);\nend\n";
    let tally = "function r = tally(x)\nr = x;\nend\n";
    let (inv, _) = inventory(&[("Widget.m", widget), ("use.m", use_), ("tally.m", tally)]);
    let mut out = Vec::new();
    resolve(&inv, &mut |e| out.push(e.from_id.clone()));
    assert!(!out.iter().any(|f| f.contains("use")), "{out:?}");
}

#[test]
fn a_call_with_more_arguments_binds_only_a_name_no_other_class_defines() {
    // `merge(obj, a)` may run `Audit.merge` when `a` is an Audit.
    let ledger = "classdef Ledger < handle\n methods\n  function post(obj, a)\n   merge(obj, a);\n   check(obj, a);\n  end\n  function merge(obj, x)\n  end\n  function check(obj, x)\n  end\n end\nend\n";
    let audit = "classdef (InferiorClasses = {?Ledger}) Audit\n methods\n  function merge(a, b)\n  end\n end\nend\n";
    let got = edges(&[("Ledger.m", ledger), ("Audit.m", audit)]);
    assert!(
        !got.iter().any(|e| e == "Ledger.post CALLS Ledger.merge"),
        "{got:?}"
    );
    assert!(
        got.iter().any(|e| e == "Ledger.post CALLS Ledger.check"),
        "{got:?}"
    );
}

#[test]
fn a_long_chain_of_parents_neither_recurses_without_bound_nor_binds() {
    let n = 5_000;
    let mut files = vec![("C0.m".to_owned(), "classdef C0 < handle\nend\n".to_owned())];
    for k in 1..n {
        files.push((
            format!("C{k}.m"),
            format!("classdef C{k} < C{}\nend\n", k - 1),
        ));
    }
    files.push((
        "Last.m".to_owned(),
        format!("classdef Last < C{}\n methods\n  function run(obj)\n   obj.missing();\n  end\n end\nend\n", n - 1),
    ));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let start = std::time::Instant::now();
    let got = edges(&refs);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
    assert!(!got.iter().any(|e| e.contains("CALLS")), "{got:?}");
}

#[test]
fn a_wrong_closer_ends_its_group_at_once() {
    // `(` closed by `]`: the group ends there, not at the statement end.
    let (ts, _) = lex("x = a(1] + b\n");
    let open = ts.iter().position(|t| t.is("(")).unwrap();
    assert!(ts[open + 2].is("]"));
    assert_eq!(postfix_end(&ts, open), open + 3);
}

#[test]
fn a_long_list_of_spaced_groups_lexes_in_linear_time() {
    let mut src = String::from("function a()\nx = [");
    for _ in 0..100_000 {
        src.push_str("f (1) ");
    }
    src.push_str("];\ny = g(");
    for _ in 0..100_000 {
        src.push_str("f (1), ");
    }
    src.push_str("0);\nend\nfunction r = f(v)\nr = v;\nend\n");
    let start = std::time::Instant::now();
    let _ = inventory(&[("a.m", &src)]);
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}

#[test]
fn an_anonymous_parameter_in_a_condition_is_no_call() {
    let a = "function a(xs)\nif any(cellfun(@(helper) helper(1), xs))\n  disp(1);\nend\nwhile all(arrayfun(@(helper) helper > 0, xs)), break, end\nend\nfunction r = helper(v)\nr = v;\nend\n";
    let got = edges(&[("a.m", a)]);
    assert!(
        !got.iter()
            .any(|e| e.ends_with("CALLS a.helper") || e.ends_with("CALLS helper")),
        "{got:?}"
    );
}

#[test]
fn a_closer_of_another_kind_leaves_the_file_unbound() {
    // `helper(1]` closes `(` with `]`: declarations stay, nothing binds.
    let a = "function a()\nhelper(1];\nend\nfunction helper(x)\nend\n";
    let (inv, failures) = inventory(&[("a.m", a)]);
    assert!(!failures.is_empty(), "no parse failure reported");
    let syms: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| s.qualified_name.clone())
        .collect();
    assert!(syms.contains(&"helper".to_owned()), "{syms:?}");
    let mut calls = 0;
    resolve(&inv, &mut |e| calls += usize::from(e.kind == "CALLS"));
    assert_eq!(calls, 0);
    // A named closer of another block kind is also a parse failure.
    let b = "function b()\nif true\n  helper(1);\nendfunction\nend\nfunction helper(x)\nend\n";
    let (_, failures) = inventory(&[("b.m", b)]);
    assert!(!failures.is_empty(), "no parse failure reported");
}

#[test]
fn indices_on_the_left_of_a_list_assignment_are_read() {
    let a = "function a(x)\n[q(indexer()), b] = split(x);\nend\nfunction r = indexer()\nr = 1;\nend\nfunction [p, r] = split(v)\np = v; r = v;\nend\n";
    let got = edges(&[("a.m", a)]);
    assert!(got.contains(&"a CALLS indexer".to_owned()), "{got:?}");
    assert!(got.contains(&"a CALLS split".to_owned()), "{got:?}");
}

#[test]
fn a_parent_listed_many_times_is_read_once() {
    let n = 200_000;
    let parents = vec!["P"; n].join(" & ");
    let c = format!("classdef C < {parents}\nend\n");
    let p = "classdef P < handle\n methods (Static)\n  function x()\n  end\n end\nend\n";
    let mut use_ = String::from("function u()\n");
    for _ in 0..n {
        use_.push_str("C.x();\n");
    }
    use_.push_str("end\n");
    let start = std::time::Instant::now();
    let got = edges(&[("C.m", &c), ("P.m", p), ("u.m", &use_)]);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(
        got.iter().filter(|e| e.as_str() == "C EXTENDS P").count(),
        1,
        "{:?}",
        &got[..got.len().min(8)]
    );
}

#[test]
fn any_lexical_or_structural_doubt_leaves_the_file_unbound() {
    // Each row puts one malformed piece into a function that otherwise
    // calls `helper`, a real function file: the declarations stay, no
    // edge binds, and the file reports one parse failure.
    for (case, body) in [
        ("single-quoted string that does not close", "s = 'oops\n"),
        ("double-quoted string that does not close", "s = \"oops\n"),
        ("string in command text that does not close", "disp 'oops\n"),
        ("block comment that does not close", "%{\nhelper(2);\n"),
        ("closer without its opener", "x = 1);\n"),
        ("closer of another kind", "x = helper(1];\n"),
        ("opener without its closer", "x = [1, 2;\n"),
        ("continuation at the end of the file", "x = 1 ..."),
        ("character no rule reads", "x = 1 $ 2;\n"),
        ("backtick", "x = `ls`;\n"),
        (
            "dialects end a string apart",
            "s = \"path\\\" helper(1) \";\n",
        ),
        ("shell escape", "!ls\n"),
        ("end without a block", "end\nend\n"),
    ] {
        let a = format!("function a()\nhelper(1);\n{body}\nend\n");
        let (inv, failures) = inventory(&[("helper.m", HELPER), ("a.m", &a)]);
        assert_eq!(failures.len(), 1, "{case}: {failures:?}");
        assert!(
            inv.files[1].symbols.iter().any(|s| s.name == "a"),
            "{case}: declarations lost"
        );
        let mut found = Vec::new();
        resolve(&inv, &mut |e| found.push(e.kind.clone()));
        assert!(found.is_empty(), "{case}: {found:?}");
    }
    // The control binds.
    let a = "function a()\nhelper(1);\nend\n";
    assert_eq!(
        edges(&[("helper.m", HELPER), ("a.m", a)]),
        ["a CALLS helper"]
    );
}

#[test]
fn a_quote_after_a_value_is_a_transpose_outside_lists_with_a_blank_too() {
    for (case, line) in [
        ("name", "y = x ';"),
        ("number", "y = 2 ';"),
        ("closing parenthesis", "y = (x) ';"),
        ("closing bracket", "y = [x] ';"),
        ("closing brace", "c = {x}; y = c{1} ';"),
        ("transpose", "y = x' ';"),
        ("end as an index", "y = x(end');"),
        ("end as an index with a blank", "y = x(end ');"),
    ] {
        let a = format!("function a(x)\n{line}\nhelper(1);\nend\n");
        assert_eq!(
            edges(&[("helper.m", HELPER), ("a.m", &a)]),
            ["a CALLS helper"],
            "{case}"
        );
    }
    // Inside a list a blank parts elements: `[x 'a']` holds a string.
    let a = "function a(x)\ny = [x 'a'];\nhelper(1);\nend\n";
    assert_eq!(
        edges(&[("helper.m", HELPER), ("a.m", a)]),
        ["a CALLS helper"]
    );
}

#[test]
fn an_option_name_is_never_a_call_in_any_expression() {
    let flag = "function r = Flag()\nr = 1;\nend\n";
    for (case, line) in [
        ("condition", "if ok(Flag=true)\n  disp(1);\nend"),
        ("while condition", "while ok(Flag=true), break, end"),
        ("statement", "ok(Flag=true);"),
        ("list assignment", "[p, q] = ok(Flag=true);"),
        ("anonymous body", "f = @() ok(Flag=true);"),
    ] {
        let a = format!("function a()\n{line}\nend\n");
        let got = edges(&[
            ("Flag.m", flag),
            ("ok.m", "function r = ok(varargin)\nr = 1;\nend\n"),
            ("a.m", &a),
        ]);
        assert!(
            !got.iter().any(|e| e.ends_with("CALLS Flag")),
            "{case}: {got:?}"
        );
    }
}

#[test]
fn statements_start_where_the_lexer_says_and_commands_are_text() {
    let on = "function on()\nend\n";
    let hi = "function r = hi(x)\nr = x;\nend\n";
    let show = "function show(x)\nend\n";
    let b = "function r = b()\nr = 1;\nend\n";
    let c = "function r = c()\nr = 1;\nend\n";
    let hold = "function hold(x)\nend\n";
    for (case, line, want) in [
        ("command after a condition", "if (x) hold on, end", &[][..]),
        (
            "command after a loop header",
            "for k = 1:3 hold on, end",
            &[][..],
        ),
        (
            "command string after a condition",
            "if (x) disp 'hi', end",
            &[][..],
        ),
        (
            "call after a spaced transpose",
            "y = x '; z = hi(x) ';",
            &["f CALLS hi"][..],
        ),
        (
            "quoted argument after a transpose",
            "y = x '; show('hi');",
            &["f CALLS show"][..],
        ),
        ("transpose after a blank", "y = x ';", &[][..]),
        ("transpose of end after a blank", "v = x(end ');", &[][..]),
        (
            "binary minus with blanks",
            "a = b - c;",
            &["f CALLS b", "f CALLS c"][..],
        ),
        (
            "binary minus before an operand",
            "a = b -c;",
            &["f CALLS b", "f CALLS c"][..],
        ),
        (
            "command after catch's identifier",
            "try\n  x = 1;\ncatch err hold on\nend",
            &[][..],
        ),
        (
            "call after catch's identifier",
            "try\n  x = 1;\ncatch err show(err)\nend",
            &["f CALLS show"][..],
        ),
        (
            "call on the line after catch",
            "try\n  x = 1;\ncatch\n  show(1);\nend",
            &["f CALLS show"][..],
        ),
        ("command", "hold on", &[][..]),
        (
            "call after a condition",
            "if (x) show(1), end",
            &["f CALLS show"][..],
        ),
    ] {
        let f = format!("function f(x)\n{line}\nend\n");
        let (inv, failures) = inventory(&[
            ("on.m", on),
            ("hi.m", hi),
            ("show.m", show),
            ("b.m", b),
            ("c.m", c),
            ("hold.m", hold),
            ("f.m", &f),
        ]);
        assert!(failures.is_empty(), "{case}: {failures:?}");
        let names: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .map(|s| (s.id.clone(), s.qualified_name.clone()))
            .collect();
        let mut got = Vec::new();
        resolve(&inv, &mut |e| {
            got.push(format!(
                "{} {} {}",
                names[&e.from_id], e.kind, names[&e.to_id]
            ))
        });
        assert_eq!(got, want, "{case}");
    }
}

#[test]
fn parameters_outputs_and_argument_counts_are_variables() {
    let names = "function r = varargin()\nr = 1;\nend\nfunction r = varargout()\nr = 1;\nend\nfunction r = nargin()\nr = 1;\nend\nfunction r = nargout()\nr = 1;\nend\n";
    let f = format!("function varargout = f(varargin)\nx = varargin{{1}};\ny = varargout;\nn = nargin + nargout;\nend\n{names}");
    let got = edges(&[("f.m", &f)]);
    assert!(!got.iter().any(|e| e.starts_with("f CALLS")), "{got:?}");
}

#[test]
fn a_long_condition_line_is_walked_once() {
    let mut src = String::from("function f(a)\nif a");
    for _ in 0..200_000 {
        src.push_str(" elseif a");
    }
    src.push_str("\nend\nend\n");
    let start = std::time::Instant::now();
    let _ = inventory(&[("f.m", &src)]);
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}

#[test]
fn accessors_on_one_line_keep_their_own_calls() {
    let acc = "classdef Acc < handle\n properties (Dependent)\n  X\n end\n methods\n  function v = get.X(obj), v = fetch(); end; function set.X(obj, v), store(v); end\n end\nend\n";
    let fetch = "function r = fetch()\nr = 1;\nend\n";
    let store = "function store(v)\nend\n";
    let got = edges(&[("Acc.m", acc), ("fetch.m", fetch), ("store.m", store)]);
    assert!(got.contains(&"Acc.get.X CALLS fetch".to_owned()), "{got:?}");
    assert!(got.contains(&"Acc.set.X CALLS store".to_owned()), "{got:?}");
    assert!(
        !got.contains(&"Acc.get.X CALLS store".to_owned()),
        "{got:?}"
    );
}

#[test]
fn a_body_that_runs_a_read_script_binds_nothing() {
    let setup = "helper = [1 2];\n";
    let helper = "function r = helper(x)\nr = x;\nend\n";
    let tool = "function r = tool(x)\nr = x;\nend\n";
    for (case, body, want) in [
        ("script before the call", "setup;\nhelper(1);", &[][..]),
        ("call before the script", "helper(1);\nsetup;", &[][..]),
        (
            "script inside an if",
            "if true\n  setup\nend\nhelper(1);",
            &[][..],
        ),
        ("script as a command", "setup now\nhelper(1);", &[][..]),
        (
            "function file named bare",
            "tool\nhelper(1);",
            &["caller CALLS tool", "caller CALLS helper"][..],
        ),
    ] {
        let src = format!("function caller()\n{body}\nend\nfunction other()\nhelper(2);\nend\n");
        let mut got = edges(&[
            ("setup.m", setup),
            ("helper.m", helper),
            ("tool.m", tool),
            ("caller.m", &src),
        ]);
        // The sibling that runs no script binds as before.
        assert!(
            got.contains(&"other CALLS helper".to_owned()),
            "{case}: {got:?}"
        );
        got.retain(|e| !e.starts_with("other "));
        assert_eq!(got, want, "{case}");
    }
}

#[test]
fn a_local_or_private_function_named_like_a_script_binds() {
    let setup = "helper = [1 2];\n";
    let helper = "function r = helper(x)\nr = x;\nend\n";
    // A local `setup` comes before the path, so the script never runs.
    let local = "function caller()\nsetup();\nhelper(1);\nend\nfunction setup()\nend\n";
    assert_eq!(
        edges(&[
            ("scripts/setup.m", setup),
            ("helper.m", helper),
            ("caller.m", local)
        ]),
        ["caller CALLS setup", "caller CALLS helper"]
    );
    // A private function of the same name binds as well.
    let caller = "function caller()\nsetup();\nhelper(1);\nend\n";
    let private = "function setup()\nend\n";
    assert_eq!(
        edges(&[
            ("scripts/setup.m", setup),
            ("helper.m", helper),
            ("lib/caller.m", caller),
            ("lib/private/setup.m", private),
        ]),
        ["caller CALLS setup", "caller CALLS helper"]
    );
}

#[test]
fn a_script_any_file_of_the_name_may_be_makes_the_body_opaque() {
    let setup = "helper = [1 2];\n";
    let helper = "function r = helper(x)\nr = x;\nend\n";
    let caller = "function caller()\nsetup;\nhelper(1);\nend\n";
    let method = "classdef Box < handle\n methods\n  function setup(obj)\n  end\n end\nend\n";
    let function = "function setup()\nend\n";
    for (case, extra) in [
        (
            "two scripts of the name",
            vec![("a/setup.m", setup), ("b/setup.m", setup)],
        ),
        (
            "a script and a class method of the name",
            vec![("setup.m", setup), ("Box.m", method)],
        ),
        (
            "a script and a function file of the name",
            vec![("a/setup.m", setup), ("b/setup.m", function)],
        ),
    ] {
        let mut files = vec![("helper.m", helper), ("caller.m", caller)];
        files.extend(extra);
        let got: Vec<_> = edges(&files)
            .into_iter()
            .filter(|e| e.starts_with("caller "))
            .collect();
        assert!(got.is_empty(), "{case}: {got:?}");
    }
}

#[test]
fn a_proven_call_on_the_own_object_is_no_script() {
    let setup = "helper = [1 2];\n";
    let helper = "function r = helper()\nr = 1;\nend\n";
    let with = "classdef Box < handle\n methods\n  function go(obj)\n   setup(obj);\n   helper();\n  end\n  function setup(obj)\n  end\n end\nend\n";
    assert_eq!(
        edges(&[
            ("scripts/setup.m", setup),
            ("helper.m", helper),
            ("Box.m", with)
        ]),
        ["Box.go CALLS Box.setup", "Box.go CALLS helper"]
    );
    // Without the object the name may run the script: nothing binds.
    let without = with.replace("setup(obj);", "setup;");
    let got: Vec<_> = edges(&[
        ("scripts/setup.m", setup),
        ("helper.m", helper),
        ("Box.m", &without),
    ])
    .into_iter()
    .filter(|e| e.starts_with("Box.go "))
    .collect();
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn a_name_reaching_a_file_not_read_as_matlab_makes_the_body_opaque() {
    let helper = "function r = helper(x)\nr = x;\nend\n";
    let f = "function f()\nsetup\nhelper(1);\nend\n";
    // `setup.m` holds commands alone, which no language claims, so it is
    // not read as MATLAB; it may still create `helper` when run.
    let (mut inv, _) = inventory(&[("helper.m", helper), ("f.m", f)]);
    inv.files.push(File {
        language: "Objective-C".into(),
        path: "setup.m".into(),
        id: "setup.m".into(),
        content: b"clear all\nclose all\nload params\n".to_vec(),
        ..Default::default()
    });
    let mut calls = 0;
    resolve(&inv, &mut |e| calls += usize::from(e.kind == "CALLS"));
    assert_eq!(calls, 0);
    // A name that reaches only a function file binds as before.
    let tool = "function tool()\nend\n";
    let g = "function g()\ntool\nhelper(1);\nend\n";
    assert_eq!(
        edges(&[("helper.m", helper), ("tool.m", tool), ("g.m", g)]),
        ["g CALLS tool", "g CALLS helper"]
    );
}

#[test]
fn which_reached_files_may_run_as_a_script() {
    let helper = "function r = helper(x)\nr = x;\nend\n";
    // A read file that defines a function runs as it, whatever its name.
    let foo = "function bar()\nend\n";
    let caller = "function caller()\nfoo\nhelper(1);\nend\n";
    assert_eq!(
        edges(&[("helper.m", helper), ("foo.m", foo), ("caller.m", caller)]),
        ["caller CALLS helper"]
    );
    // A private or package file not read as MATLAB may be a script.
    for (case, other, call) in [
        ("private", "lib/private/setup.m", "setup"),
        ("package", "+pkg/setup.m", "pkg.setup"),
    ] {
        let caller = format!("function caller()\n{call}\nhelper(1);\nend\n");
        let (mut inv, _) = inventory(&[("helper.m", helper), ("lib/caller.m", &caller)]);
        inv.files.push(File {
            language: "Objective-C".into(),
            path: other.into(),
            id: other.into(),
            content: b"clear all\n".to_vec(),
            ..Default::default()
        });
        let mut calls = 0;
        resolve(&inv, &mut |e| calls += usize::from(e.kind == "CALLS"));
        assert_eq!(calls, 0, "{case}");
    }
}

#[test]
fn a_declaration_ends_on_its_last_line() {
    let src = "classdef Box < handle\n properties\n  A = 1\n  B = [1 2 ...\n   3 4]\n  C = {\n   'x'\n  }\n end\n methods (Abstract)\n  [p, q] = split(obj, ...\n   x)\n  run(obj)\n end\nend\n";
    let (inv, failures) = inventory(&[("Box.m", src)]);
    assert!(failures.is_empty(), "{failures:?}");
    let ranges: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .filter(|s| s.kind != "class")
        .map(|s| (s.qualified_name.as_str(), s.start_line, s.end_line))
        .collect();
    assert_eq!(
        ranges,
        [
            ("Box.A", 3, 3),
            ("Box.B", 4, 5),
            ("Box.C", 6, 8),
            ("Box.split", 11, 12),
            ("Box.run", 13, 13),
        ]
    );
}

#[test]
fn a_call_only_script_read_as_matlab_makes_the_body_opaque() {
    // In a MATLAB repository a `.m` file of calls alone is read as MATLAB:
    // a script, which may assign `helper` in the caller's workspace.
    let setup = "X(red)\nX(green)\n";
    let helper = "function r = helper(x)\nr = x;\nend\n";
    let f = "function f()\nsetup\nhelper(1);\nend\n";
    let (inv, failures) = inventory(&[("setup.m", setup), ("helper.m", helper), ("f.m", f)]);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(inv.files[0].symbols[0].kind, "script");
    let mut calls = 0;
    resolve(&inv, &mut |e| calls += usize::from(e.kind == "CALLS"));
    assert_eq!(calls, 0);
}

#[test]
fn a_class_folder_method_file_calls_on_its_object() {
    // `@C/run.m` is the method `run` that `C` declares: `obj` is a `C`.
    let class =
        "classdef C < handle\n methods\n  run(obj)\n  function audit(obj)\n  end\n end\nend\n";
    let run = "function run(obj)\nobj.audit();\nend\n";
    assert_eq!(
        edges(&[("@C/C.m", class), ("@C/run.m", run)]),
        ["C.run CALLS C.audit"]
            .iter()
            .map(|s| s.replace("C.run", "run"))
            .collect::<Vec<_>>()
    );
    // An inherited method, called the same way.
    let base = "classdef B < handle\n methods\n  function audit(obj)\n  end\n end\nend\n";
    let child = "classdef C < B\n methods\n  run(obj)\n end\nend\n";
    assert_eq!(
        edges(&[("B.m", base), ("@C/C.m", child), ("@C/run.m", run)]),
        ["C EXTENDS B", "C INHERITS B", "run CALLS B.audit"]
    );
    // A function file of the folder the class does not declare: unchanged.
    let helper = "function helper(obj)\nobj.audit();\nend\n";
    let got = edges(&[("@C/C.m", class), ("@C/helper.m", helper)]);
    assert!(
        !got.iter().any(|e| e.starts_with("helper CALLS")),
        "{got:?}"
    );
}
