use super::*;

fn records(files: &[(&str, &str)]) -> Vec<String> {
    selected_records(files, &["CALLS", "TESTS"])
}

fn selected_records(files: &[(&str, &str)], kinds: &[&str]) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|&(path, src)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Python".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let names: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| {
            std::iter::once((f.id.clone(), f.path.clone())).chain(
                f.symbols
                    .iter()
                    .map(|s| (s.id.clone(), s.qualified_name.clone())),
            )
        })
        .collect();
    let mut rows = vec![];
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if kinds.contains(&r.kind.as_str()) {
                if let Some(from) = names.get(&r.from_id) {
                    let to = names
                        .get(&r.to_id)
                        .map(|v| v.as_str())
                        .unwrap_or_else(|| r.to_id.as_str().trim_start_matches("external:symbol:"));
                    let detail = r.evidence.last().map_or("", |e| e.detail.as_str());
                    rows.push(format!(
                        "{} {from} {to} {} {:.2} {detail}",
                        r.kind, r.resolution, r.confidence
                    ));
                }
            }
        },
        None,
    );
    rows.sort();
    rows
}

#[test]
fn imported_calls_in_formatted_expressions() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[(
        "case.py",
        r#"import shlex
from datetime import datetime
from pathlib import Path

def external(path):
    return f"""start
{shlex.quote(str(path))}
{datetime.now().strftime('%Y')}
{path.relative_to(Path.cwd())}
"""
def escaped(x):
    return f"""{{shlex.quote(x)}}"""
def shadowed(shlex, x):
    return f"""{shlex.quote(x)}"""
"#,
    )]);
    assert_eq!(
        rows,
        [
            "CALLS external datetime.now import_external 0.78 datetime.now",
            "CALLS external pathlib.cwd import_external 0.78 Path.cwd",
            "CALLS external shlex.quote import_external 0.78 shlex.quote"
        ]
    );
}

#[test]
fn examples_do_not_claim_receivers() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[(
        "case.py",
        r#"class Reader:
    def read(self):
        pass
    def process(self):
        # self.read()
        pass
    def doc(self):
        """
        self.read()
        """
        pass
    def safe(self):
        return f"{self.read()}"

def other():
    # Reader.read()
    pass

def probe():
    # Reader.read()
    instance=Reader()
    instance.read()

def factory():
    # Reader.read()
    Reader().read()
"#,
    )]);
    assert_eq!(
        rows,
        [
            "CALLS Reader.safe Reader.read type_inferred 0.90 self.read",
            "CALLS factory Reader.read type_inferred 0.80 Reader().read",
            "CALLS probe Reader.read type_inferred 0.85 instance.read"
        ]
    );
}

#[test]
fn import_alias_after_python_comment() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[
        ("lib.py", "def test_it(): pass\n"),
        (
            "test_case.py",
            "import lib as det\ndef test_it():\n    # text/*\n    det.test_it()\n",
        ),
    ]);
    assert_eq!(
        rows,
        [
            "CALLS test_it test_it import_resolved 0.84 det.test_it",
            "TESTS test_it test_it import_resolved 0.80 det.test_it"
        ]
    );
}
#[test]
fn local_receiver_beats_comment_spelling() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[(
        "case.py",
        r#"class Reader:
    def read(self): pass
    def caller(self):
        # Reader.read()
        self.read()
class Child(Reader):
    def invoke(self):
        # Reader.read()
        self.read()
"#,
    )]);
    assert_eq!(
        rows,
        [
            "CALLS Child.invoke Reader.read type_inferred 0.82 self.read",
            "CALLS Reader.caller Reader.read type_inferred 0.90 self.read"
        ]
    );
}

#[test]
fn comment_delimiters_do_not_hide_real_calls() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[
        (
            "lib.py",
            "class Reader:\n    def read(self): pass\nreader=Reader()\n",
        ),
        (
            "use.py",
            r#"from lib import Reader, reader
import shlex
def fetch():
    # text/*
    reader.read()
def choose():
    # text/*
    Reader.read(reader)
def shell(x):
    # text/*
    shlex.quote(x)
"#,
        ),
    ]);
    assert!(
        rows.iter()
            .any(|r| r == "CALLS fetch Reader.read type_inferred 0.81 reader.read"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|r| r == "CALLS choose Reader.read type_inferred 0.82 Reader.read"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|r| r == "CALLS shell shlex.quote import_external 0.78 shlex.quote"),
        "{rows:?}"
    );
}

#[test]
fn unrelated_examples_are_not_invocations() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[
        ("lib.py", "class Reader:\n    def read(self): pass\n"),
        (
            "use.py",
            r#"def comment():
    # Reader.read()
    pass
def doc():
    """
    Reader.read()
    """
    pass
"#,
        ),
    ]);
    assert!(rows.is_empty(), "{rows:?}");
}

#[test]
fn commented_constructor_is_not_the_executable_receiver() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[(
        "case.py",
        r#"class Reader:
    def read(self): pass
class Other:
    def read(self): pass
def run():
    x = Other()
    # Reader().read()
    x.read()
"#,
    )]);
    assert_eq!(rows, ["CALLS run Other.read type_inferred 0.85 x.read"]);
}
#[test]
fn nested_method_owns_its_example_call() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[(
        "case.py",
        r#"class Reader:
    def read(self): pass
    def outer(self):
        # text/*
        self.read()
def example():
    # Reader.read()
    class Child(Reader):
        def use(self):
            Reader.read(self)
    return Child
"#,
    )]);
    assert!(
        rows.iter()
            .any(|r| r == "CALLS Child.use Reader.read exact 0.82 Reader.read"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|r| r == "CALLS Reader.outer Reader.read type_inferred 0.90 self.read"),
        "{rows:?}"
    );
    assert!(
        !rows.iter().any(|r| r.starts_with("CALLS example ")),
        "{rows:?}"
    );
}

#[test]
fn single_line_formatted_imports() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[
        (
            "case.py",
            r#"import os
import lib as targets
def current():
    return f"uid:{os.getuid()}"
def run(x):
    return f"{targets.resolve(x)}"
"#,
        ),
        ("lib.py", "def resolve(x): return x\n"),
    ]);
    assert_eq!(
        rows,
        [
            "CALLS current os.getuid import_external 0.78 os.getuid",
            "CALLS run resolve import_resolved 0.84 targets.resolve"
        ]
    );
}

#[test]
fn interpolation_rejects_partial_module_suffix() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[
        (
            "case.py",
            r#"import statistics
def run(x):
    return f"{statistics.mean(x)}"
"#,
        ),
        ("other/graph_statistics.py", "def mean(x): return x\n"),
    ]);
    assert_eq!(
        rows,
        ["CALLS run statistics.mean import_external 0.78 statistics.mean"]
    );
}

#[test]
fn top_level_alias_skips_a_partial_module_suffix() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = records(&[
        (
            "case.py",
            "import statistics as st\nx = f\"{st.mean([1])}\"\ny = st.mean([2])\n",
        ),
        ("other/graph_statistics.py", "def mean(x): return x\n"),
    ]);
    assert_eq!(
        rows,
        ["CALLS case.py statistics.mean import_external 0.78 st.mean"]
    );
}

#[test]
fn python_function_value_receiver_writes() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = selected_records(
        &[
            ("helpers.py", "def work(): pass"),
            (
                "use.py",
                r#"class A:
    def __init__(obj):
        (obj).work = 0
    def work(self): pass
    def none(self): return self.work
    def pick(self):
        import helpers as self
        return self.work
class B:
    def work(self): pass
    def change(obj):
        obj = A()
        obj.work = 0
    def get(obj): return (obj).work
class Conditional:
    def work(self): pass
    def change(self, flag):
        if flag: self = A()
        self.work = 0
    def get(self): return self.work
class Captured:
    def work(self): pass
    def change(self):
        def assign(): self.work = 0
        assign()
        self = A()
    def get(self): return self.work
class C:
    @classmethod
    def work(cls): pass
    @classmethod
    def hidden(cls): pass
    @classmethod
    def change(cls): cls.hidden = 0
    @classmethod
    def get(cls): return (cls.work, cls.hidden)
"#,
            ),
        ],
        &["X-ENTIRE:REFERENCES"],
    );
    let pairs: Vec<_> = rows
        .iter()
        .map(|row| {
            let parts: Vec<_> = row.split_whitespace().collect();
            (parts[1], parts[2])
        })
        .collect();
    assert_eq!(
        pairs,
        [("A.pick", "work"), ("B.get", "B.work"), ("C.get", "C.work")]
    );
}

#[test]
fn python_function_value_alternatives() {
    if !crate::next::selected("Python") {
        return;
    }
    let rows = selected_records(
        &[(
            "use.py",
            r#"import builtins
def one(): pass
def two(): pass
def choose(flag):
    val = one or two
    return two if flag else one
def shadow(one): return one or None
class Job:
    def run(self): pass
    def pick(self, ok): return ok and self.run
    def call(self): self.run()
    def defer(self): return lambda: self.run
    def shadow(self): return lambda self: self.run
    def changed(self, other):
        def rebind():
            nonlocal self
            self = other
        rebind()
        return self.run
    @builtins.staticmethod
    def borrow(self): return self.run
    def give(self): return self.borrow
    def hidden(self, other):
        self = other
        return self.run
"#,
        )],
        &["X-ENTIRE:REFERENCES"],
    );
    let mut pairs: Vec<_> = rows
        .iter()
        .map(|row| {
            let parts: Vec<_> = row.split_whitespace().collect();
            (parts[1], parts[2])
        })
        .collect();
    pairs.sort_unstable();
    pairs.dedup();
    assert_eq!(
        pairs,
        [
            ("Job.defer", "Job.run"),
            ("Job.give", "Job.borrow"),
            ("Job.pick", "Job.run"),
            ("choose", "one"),
            ("choose", "two")
        ]
    );
}
