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
