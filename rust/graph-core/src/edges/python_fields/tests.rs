use crate::model::{File, Inventory, Relation};
use std::collections::BTreeSet;

fn inventory(files: &[(&str, &str)]) -> Inventory {
    let files: Vec<_> = files
        .iter()
        .map(|(path, code)| ((*path).to_owned(), (*code).to_owned()))
        .collect();
    let mut inv = crate::inventory::fixture_files(&files);
    inv.full = true;
    crate::populate(&mut inv);
    inv
}

fn fields(inv: &Inventory) -> BTreeSet<String> {
    inv.files
        .iter()
        .flat_map(|f| &f.symbols)
        .filter(|s| s.kind == "field")
        .map(|s| {
            assert_eq!(
                s.signature.split(' ').next(),
                Some(s.name.as_str()),
                "{}",
                s.id
            );
            assert!(!s.container_id.is_empty(), "{}", s.id);
            format!(
                "{}:{} {}",
                s.start_line,
                s.qualified_name,
                s.signature[s.name.len()..].trim()
            )
            .trim_end()
            .to_owned()
        })
        .collect()
}

fn resolved(inv: &mut Inventory) -> Vec<Relation> {
    let mut rows = Vec::new();
    crate::resolve_base_relations(inv, |r| rows.push(r));
    rows
}

// `reader > Class.field` for a read, `writer = Class.field` for a write.
fn accesses(files: &[(&str, &str)]) -> BTreeSet<String> {
    let mut inv = inventory(files);
    let rows = resolved(&mut inv);
    let name = |id: &str| {
        inv.files
            .iter()
            .flat_map(|f| &f.symbols)
            .find(|s| s.id == id)
            .map_or_else(|| id.to_owned(), |s| s.qualified_name.clone())
    };
    rows.iter()
        .filter_map(|r| {
            let sign = match r.kind.as_str() {
                "READS_FIELD" => ">",
                "WRITES_FIELD" => "=",
                _ => return None,
            };
            Some(format!("{} {sign} {}", name(&r.from_id), name(&r.to_id)))
        })
        .collect()
}

fn set(rows: &[&str]) -> BTreeSet<String> {
    rows.iter().map(|r| (*r).to_owned()).collect()
}

#[test]
fn class_bodies_and_initializers_declare_fields_once() {
    let inv = inventory(&[(
        "m.py",
        r#"class Account:
    RATE = 0.1
    kind: str = "x"
    note: "Note"
    low, high = 1, 2
    _ = 3
    alias = describe = None
    __slots__ = ("extra", "owner", "__dict__")

    def __init__(self, owner, /):
        self.owner = owner
        self.balance: float = 0
        self.first, (self.second, *self.rest) = owner
        self.kind = "y"; self.__class__ = self.__dict__ = owner
        other = self
        other.same = 1
        owner.fake = 1
        self.nested.fake = 1
        self.items[0] = 1
        def later():
            self.lazy = 1

    def __post_init__(this):
        this.ready = True

    def deposit(self, n):
        self.balance += n
        self.seen = n
        for self.step in n:
            pass
        with n as self.file:
            pass
"#,
    )]);
    assert_eq!(
        fields(&inv),
        set(&[
            "2:Account.RATE",
            "3:Account.kind str",
            "4:Account.note \"Note\"",
            "5:Account.low",
            "5:Account.high",
            "7:Account.alias",
            "7:Account.describe",
            "8:Account.extra",
            "11:Account.owner",
            "12:Account.balance float",
            "13:Account.first",
            "13:Account.second",
            "13:Account.rest",
            "16:Account.same",
            "21:Account.lazy",
            "24:Account.ready",
            "28:Account.seen",
            "29:Account.step",
            "31:Account.file",
        ])
    );
}

#[test]
fn methods_properties_and_foreign_receivers_declare_no_field() {
    let inv = inventory(&[(
        "m.py",
        r#"import functools
class Base:
    @property
    def total(self): return 1
    def close(self): pass

class C(Base):
    from os import path
    class Meta:
        ordering = 1
    run = Base.close
    def close(self): pass
    stop = close
    half = property(close)
    make = staticmethod(len)
    key = lambda self: 1
    for i in range(3): pass

    def __init__(self):
        self.close = None
        self.total = 5
        self.value = 1
        self.made: int

    @functools.cached_property
    def value(self): return 1

    @staticmethod
    def build(self):
        self.static = 1

    def reassigned(self, other):
        self = other
        self.gone = 1

    def nested(self):
        def inner(self):
            self.inner = 1
        class Local:
            def set(self):
                self.local = 1
        return lambda self: self.x

    def splat(*args):
        args.nothing = 1

def free(self):
    self.free = 1
"#,
    )]);
    assert_eq!(
        fields(&inv),
        set(&[
            "10:C.Meta.ordering",
            "11:C.run",
            "23:C.made int",
            "41:Local.local",
        ])
    );
}

#[test]
fn receivers_with_a_known_class_read_and_write_fields() {
    let rows = accesses(&[(
        "m.py",
        r#"from dataclasses import dataclass
from enum import Enum

class Account:
    RATE = 0.1
    def __init__(self):
        self.balance = 0
        self.hook = None
    def deposit(self, n): self.balance += n
    def show(self): return self.balance
    def rate(cls): return cls.RATE
    def drop(self): del self.balance
    def fire(self): self.hook(1)
    def log(self): self.balance.append(1)
    def store(self): self.balance[0] = 1
    def closure(self): return lambda: self.balance
    def shadow(self): return lambda self: self.balance
    @classmethod
    def make(cls): return cls().balance
    def me(self) -> "Account": return self

class Color(Enum):
    RED = 1

@dataclass
class Holder:
    account: Account
    spare: "Account | None" = None

def annotated(a: Account): return a.balance
def quoted(a: "Account"): a.balance = 1
def optional(a: Account | None = None): return a.balance
def built():
    a = Account()
    a.balance += 1
def chained(h: Holder): return h.account.balance + h.spare.RATE
def returned(a: Account): return a.me().balance
def constant(): return Account.RATE
def member(c): return c == Color.RED
def checked(a):
    if isinstance(a, Account):
        return a.balance
def guarded(a):
    if not isinstance(a, Account):
        return None
    return a.balance
def matched(c):
    match c:
        case Color.RED: return 1
def text(a: Account): return f"{a.balance}"
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "Account.__init__ = Account.balance",
            "Account.__init__ = Account.hook",
            "Account.deposit = Account.balance",
            "Account.show > Account.balance",
            "Account.rate > Account.RATE",
            "Account.drop = Account.balance",
            "Account.fire > Account.hook",
            "Account.log > Account.balance",
            "Account.store > Account.balance",
            "Account.closure > Account.balance",
            "Account.make > Account.balance",
            "annotated > Account.balance",
            "quoted = Account.balance",
            "optional > Account.balance",
            "built = Account.balance",
            "chained > Holder.account",
            "chained > Holder.spare",
            "chained > Account.balance",
            "chained > Account.RATE",
            "returned > Account.balance",
            "constant > Account.RATE",
            "member > Color.RED",
            "checked > Account.balance",
            "guarded > Account.balance",
            "matched > Color.RED",
            "text > Account.balance",
        ])
    );
}

#[test]
fn unknown_or_changing_receivers_give_nothing() {
    let rows = accesses(&[(
        "m.py",
        r#"class A:
    x = 1
    @property
    def size(self): return 1
class B:
    x = 2
class Child(A):
    size = 3
def untyped(a): return a.x
def both(a: A | B): return a.x
def either(flag):
    a = A() if flag else B()
    return a.x
def rebound(a: A):
    a = other(a)
    return a.x
def looped(items):
    a = A()
    for i in items:
        a.x
        a = i
def item(items: list[A]):
    for a in items: a.x
    return items.x, items[0].x
def hidden(A): return A.x
def shadowed():
    A = 1
    return A.x
def outside():
    global shared
    shared = B()
def uses(): return shared.x
shared = A()
def prop(a: A): return a.size
def loops(a: A):
    a = a.x
    return a.x
def missing(a: A): return a.y
async def later() -> A: ...
def coroutine(): return later().x
"#,
    )]);
    assert_eq!(rows, BTreeSet::new());
}

#[test]
fn bases_in_the_workspace_are_followed_in_python_order() {
    let rows = accesses(&[
        (
            "app/base.py",
            r#"class Root:
    level = 0
    @property
    def total(self): return 1
class Left(Root):
    def __init__(self): self.owner = 1
class Right(Root):
    level = 1
"#,
        ),
        ("app/__init__.py", "from .base import Left as Exported\n"),
        ("app/star.py", "from .base import *\n"),
        (
            "app/use.py",
            r#"import app.base as base
from app import Exported
from .star import Right
from . import base as again

class Both(Exported, Right):
    def __init__(self):
        super().__init__()
        self.total = 5
    def read(self): return self.level + super().owner
    def reset(self): self.owner = None

class Last(Both):
    def put(self): self.total = self.owner = 1

class Deep(base.Left):
    def read(self): return self.owner
    def level(self): return self.level

def generic(r: again.Right): return r.level
"#,
        ),
    ]);
    assert_eq!(
        rows,
        set(&[
            "Left.__init__ = Left.owner",
            "Both.read > Right.level",
            "Both.read > Left.owner",
            "Both.reset = Left.owner",
            // `total` leads past `Both` to the property of `Root`.
            "Last.put = Left.owner",
            "Deep.read > Left.owner",
            "generic > Right.level",
        ])
    );
}

#[test]
fn cyclic_and_deep_bases_stay_bounded() {
    let mut code = String::from(
        "class A(B):\n    a = 1\nclass B(A):\n    b = 1\n    def f(self): return self.a, self.b\nclass S(S):\n    s = 1\n    def f(self): return self.s\nclass D0:\n    d = 1\n",
    );
    for i in 1..3000 {
        code.push_str(&format!("class D{i}(D{}): pass\n", i - 1));
    }
    code.push_str("def near(x: D9): return x.d\ndef far(x: D2999): return x.d\n");
    let rows = accesses(&[("m.py", &code)]);
    assert_eq!(
        rows,
        set(&["B.f > A.a", "B.f > B.b", "S.f > S.s", "near > D0.d"])
    );
}

#[test]
fn many_assignments_and_fields_stay_bounded() {
    let mut code = String::from("class A:\n    def __init__(self):\n");
    for i in 0..4000 {
        code.push_str(&format!("        self.f{i} = self.f{}\n", i / 2));
    }
    code.push_str("def f(x: A):\n    y = x\n");
    for i in 0..4000 {
        code.push_str(&format!("    y = y.f{i} or y.f{i} or y\n"));
    }
    code.push_str("def g(x: A): return x.f3999\n");
    let mut inv = inventory(&[("m.py", &code)]);
    assert_eq!(fields(&inv).len(), 4000);
    let started = std::time::Instant::now();
    let rows = resolved(&mut inv);
    assert!(started.elapsed().as_secs() < 20);
    assert!(rows.iter().any(|r| r.from_id.ends_with(":g")
        && r.kind == "READS_FIELD"
        && r.to_id.ends_with(":A.f3999")));
}

#[test]
fn fields_leave_every_other_symbol_and_relation_alone() {
    let files = [(
        "m.py",
        "LIMIT = 3\ndef make(): return LIMIT\nclass A:\n    size = make()\n    top = LIMIT\n    def __init__(self): self.x = make()\n    def g(self):\n        self.y = lambda: make()\n        def inner(): return make()\n        return inner\n",
    )];
    let mut inv = inventory(&files);
    let order: Vec<_> = inv.files[0].symbols.iter().map(|s| s.id.clone()).collect();
    assert!(order.iter().any(|id| id.ends_with(":field:A.y")));
    let with: BTreeSet<_> = resolved(&mut inv)
        .into_iter()
        .filter(|r| !r.from_id.contains(":field:") && !r.to_id.contains(":field:"))
        .map(|r| format!("{} {} {}", r.from_id, r.kind, r.to_id))
        .collect();
    // Resolution puts the fields back where they were.
    let after: Vec<_> = inv.files[0].symbols.iter().map(|s| s.id.clone()).collect();
    assert_eq!(order, after);
    let mut plain = inventory(&files);
    let file: &mut File = &mut plain.files[0];
    file.symbols.retain(|s| s.kind != "field");
    let without: BTreeSet<_> = resolved(&mut plain)
        .into_iter()
        .map(|r| format!("{} {} {}", r.from_id, r.kind, r.to_id))
        .collect();
    assert_eq!(with, without);
}
