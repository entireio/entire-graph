use crate::model::{File, Inventory, Relation};
use std::collections::BTreeSet;

fn inventory(files: &[(&str, &str)]) -> Inventory {
    let mut inv = Inventory {
        key: "fixture".into(),
        full: true,
        files: files
            .iter()
            .map(|&(path, code)| File {
                id: format!("fixture:file:{path}"),
                path: path.into(),
                language: "Python".into(),
                content: code.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    inv.files.sort_by(|a, b| a.path.cmp(&b.path));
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
    super::super::resolve_field_fixture(inv, |r| rows.push(r), None);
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
fn global_receivers_skip_enclosing_bindings() {
    let rows = accesses(&[(
        "reader.py",
        r#"class Local: ink = 11
class Module: ink = 22
item = Module()
def direct():
    global item
    return item.ink
def factory():
    item = Local()
    def nested():
        global item
        item.ink += 1
        def deeper(): return item.ink
        return item.ink, deeper()
    def closure(): return item.ink
    def captured():
        nonlocal item
        return item.ink
    if isinstance(item, Local):
        def guarded():
            global item
            return item.ink
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "direct > Module.ink",
            "nested > Module.ink",
            "nested = Module.ink",
            "deeper > Module.ink",
            "closure > Local.ink",
            "captured > Local.ink",
            "guarded > Module.ink",
        ])
    );
}

#[test]
fn global_imports_follow_module_exports_even_when_missing() {
    let palette = "class Cyan: ink = 11\nclass Pink: ink = 22\n";
    let reader = r#"from palette import Cyan
def factory():
    Current = Cyan
    def use_import():
        global Current
        return Current.ink
    def use_local(): return Current.ink
    return use_import(), use_local()
"#;
    for (import, exports, visible) in [
        ("from palette import Pink as Current", "[]", true),
        ("from public import *", "['Current']", true),
        ("from public import *", "[]", false),
        ("", "[]", false),
    ] {
        let public = format!("from palette import Pink as Current\n__all__ = {exports}\n");
        let code = format!("{import}\n{reader}");
        let rows = accesses(&[
            ("palette.py", palette),
            ("public.py", &public),
            ("reader.py", &code),
        ]);
        let mut expected = set(&["use_local > Cyan.ink"]);
        if visible {
            expected.insert("use_import > Pink.ink".into());
        }
        assert_eq!(rows, expected, "{import} with {exports}");
    }
}

#[test]
fn global_rebinding_invalidates_only_the_module_receiver() {
    let rows = accesses(&[(
        "reader.py",
        r#"class Local: ink = 11
class Module: ink = 22
item = Module()
def factory():
    item = Local()
    def change():
        global item
        item = Local()
    def closure(): return item.ink
def read_module(): return item.ink
"#,
    )]);
    assert_eq!(rows, set(&["closure > Local.ink"]));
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
    // Classes based on each other cannot exist: neither one inherits.
    assert_eq!(rows, set(&["B.f > B.b", "S.f > S.s", "near > D0.d"]));
}

#[test]
fn private_names_belong_to_the_class_whose_code_it_is() {
    let rows = accesses(&[
        (
            "base.py",
            r#"class Base:
    def __init__(self):
        self.__key: int = 1
        self.__conn = Conn()
        self.__own__ = 1
    def get(self, other: "Base", sub: "Sub"):
        return self.__key, other.__key, sub.__key, self.__conn.host
class Conn:
    def __init__(self): self.host = 1
class Sub(Base):
    def set(self):
        self.__key = 2
        return self.__own__
class Reader(Base):
    def read(self, base: Base): return self.__key, base.__key, self.__conn.host
class Outer:
    def __init__(self):
        self.__a = 1
        def later(): return self.__a
        class Inner:
            def __init__(me): self.__b = me.__a = 1
"#,
        ),
        (
            "use.py",
            "from base import Base\ndef outside(b: Base): return b.__key, b.__own__\n",
        ),
    ]);
    assert_eq!(
        rows,
        set(&[
            "Base.__init__ = Base.__key",
            "Base.__init__ = Base.__conn",
            "Base.__init__ = Base.__own__",
            "Base.get > Base.__key",
            "Base.get > Base.__conn",
            "Base.get > Conn.host",
            "Conn.__init__ = Conn.host",
            "Sub.set = Sub.__key",
            "Sub.set > Base.__own__",
            "Outer.__init__ = Outer.__a",
            "Outer.__init__.later > Outer.__a",
            "Inner.__init__ = Inner.__a",
            "outside > Base.__own__",
        ])
    );
}

#[test]
fn descriptors_and_enum_members_are_not_what_they_were_built_from() {
    let rows = accesses(&[
        (
            "orm.py",
            r#"class Column:
    def __init__(self): self.name = ""
class Getter(Column):
    def __get__(self, obj, owner): return obj
class Named(Column):
    def __set_name__(self, owner, name): pass
class Bound(Column):
    def bind(self, model, name): pass
class Deep(Named): pass
class Socket:
    def __init__(self): self.name = ""
    def bind(self, address): pass
"#,
        ),
        (
            "use.py",
            r#"from orm import Column, Getter, Named, Bound, Deep, Socket
import enum
from enum import Enum as Base
class Book:
    plain = Column()
    a = Getter()
    b = Named()
    c = Bound()
    d = Deep()
    held: Socket = Socket()
    hidden: Getter = Getter()
    def __init__(self): self.made = Bound()
    def own(self): return self.a.name
def plain(b: Book): return b.plain.name
def getter(b: Book): return b.a.name
def named(b: Book): return b.b.name
def bound(b: Book): return b.c.name
def deep(b: Book): return b.d.name
def held(b: Book): return b.held.name
def hidden(b: Book): return b.hidden.name
def made(b: Book): return b.made.name
def through_class(): return Book.a.name
class Planet:
    def __init__(self): self.mass = 1
class Body(enum.Enum):
    EARTH = Planet()
    def __init__(self, planet): self.planet: Planet = planet
class Other(Base):
    MARS = Planet()
class Third(Other): pass
class Enum: pass
class Config(Enum):
    HOME = Planet()
def member(): return Body.EARTH.mass
def instance(b: Body): return b.EARTH.mass
def value(b: Body): return b.planet.mass
def alias(): return Other.MARS.mass, Third.MARS.mass
def config(): return Config.HOME.mass
"#,
        ),
    ]);
    let read: BTreeSet<_> = rows.into_iter().filter(|r| r.contains('>')).collect();
    assert_eq!(
        read,
        set(&[
            "plain > Book.plain",
            "plain > Column.name",
            "Book.own > Book.a",
            "getter > Book.a",
            "named > Book.b",
            "bound > Book.c",
            "deep > Book.d",
            "held > Book.held",
            "held > Socket.name",
            "hidden > Book.hidden",
            "made > Book.made",
            "made > Column.name",
            "through_class > Book.a",
            "member > Body.EARTH",
            "instance > Body.EARTH",
            "value > Body.planet",
            "value > Planet.mass",
            "alias > Other.MARS",
            "config > Config.HOME",
            "config > Planet.mass",
        ])
    );
}

#[test]
fn modules_that_import_each_other_do_not_depend_on_file_names() {
    let account = "class Account:\n    def __init__(self): self.balance = 0\n";
    let names = ["a", "b", "c", "d"];
    let mut seen = Vec::new();
    for turn in 0..names.len() {
        let n = |i: usize| names[(i + turn) % names.len()];
        let read = |m: &str| format!("def {m}(x: Account): return x.balance\n");
        let files: Vec<(String, String)> = vec![
            (
                format!("{}.py", n(0)),
                format!("from {} import *\n{}", n(1), read("one")),
            ),
            (
                format!("{}.py", n(1)),
                format!(
                    "from {} import *\nfrom {} import *\n{}",
                    n(0),
                    n(2),
                    read("two")
                ),
            ),
            (
                format!("{}.py", n(2)),
                format!(
                    "from {} import *\nfrom {} import *\n{}",
                    n(1),
                    n(3),
                    read("three")
                ),
            ),
            (format!("{}.py", n(3)), account.to_owned()),
        ];
        let mut files: Vec<_> = files
            .iter()
            .map(|(p, c)| (p.as_str(), c.as_str()))
            .collect();
        files.sort_unstable();
        seen.push(accesses(&files));
    }
    let wanted = set(&[
        "Account.__init__ = Account.balance",
        "one > Account.balance",
        "two > Account.balance",
        "three > Account.balance",
    ]);
    assert!(seen.iter().all(|rows| *rows == wanted), "{seen:?}");
}

#[test]
fn a_star_import_with_an_unknown_binding_hides_the_others() {
    let class = "class Account:\n    def __init__(self): self.balance = 0\n";
    let read = "def f(x: Account): return x.balance\n";
    let both = format!("from a import *\nfrom b import *\n{read}");
    let same = format!("from outer import *\n{read}");
    let looping = [
        (
            "pkg/__init__.py",
            "from .views import *\nfrom .models import *\n",
        ),
        ("pkg/models.py", class),
        (
            "pkg/views.py",
            "from pkg import Account\ndef f(x: Account): return x.balance\n",
        ),
    ];
    for b in [
        "Account = make()\n",
        "from elsewhere import Account\n",
        "from use import Account\nAccount = make()\n",
        "from use import Account\nif flag:\n    Account = make()\n",
    ] {
        for (first, second) in [("a.py", "b.py"), ("b.py", "a.py")] {
            let rows = accesses(&[(first, class), (second, b), ("use.py", &both)]);
            assert_eq!(rows, set(&["Account.__init__ = Account.balance"]), "{b}");
        }
        let outer = "from a import *\nfrom b import *\n";
        let rows = accesses(&[
            ("a.py", class),
            ("b.py", b),
            ("outer.py", outer),
            ("use.py", &same),
        ]);
        assert_eq!(rows, set(&["Account.__init__ = Account.balance"]), "{b}");
    }
    // A module that takes the name from the one that is asked binds nothing
    // of its own.
    assert_eq!(
        accesses(&looping),
        set(&["Account.__init__ = Account.balance", "f > Account.balance"])
    );
}

#[test]
fn only_the_builtin_isinstance_says_what_a_name_is() {
    let guard = "if not isinstance(x, A): return\n    return x.v\n";
    let class = "class A:\n    def __init__(self): self.v = 1\n";
    let wanted = set(&["A.__init__ = A.v"]);
    for code in [
        "def f(x, isinstance):\n    if isinstance(x, A): return x.v\n".to_owned(),
        "def f(x, isinstance): return x.v if isinstance(x, A) else 0\n".to_owned(),
        "def f(x, isinstance): return isinstance(x, A) and x.v\n".to_owned(),
        "def f(x, isinstance):\n    assert isinstance(x, A)\n    return x.v\n".to_owned(),
        format!("def f(x, isinstance):\n    {guard}"),
        // Bound after the check, a local name is still local.
        "def f(x):\n    if isinstance(x, A): return x.v\n    isinstance = 1\n".to_owned(),
        "def f(x):\n    def isinstance(a, b): pass\n    if isinstance(x, A): return x.v\n"
            .to_owned(),
        "def f(x):\n    from checks import isinstance\n    if isinstance(x, A): return x.v\n"
            .to_owned(),
        "def outer(isinstance):\n    def f(x):\n        if isinstance(x, A): return x.v\n"
            .to_owned(),
        "def f(x): return [x.v if isinstance(x, A) else 0 for isinstance in all]\n".to_owned(),
        format!("def f(x):\n    {guard}def isinstance(a, b): pass\n"),
        format!("from checks import isinstance\ndef f(x):\n    {guard}"),
    ] {
        assert_eq!(
            accesses(&[("m.py", &format!("{class}{code}"))]),
            wanted,
            "{code}"
        );
    }
    // A name of a class body is not visible in its methods.
    let code = format!("{class}class B:\n    isinstance = 1\n    def f(self, x):\n        if isinstance(x, A): return x.v\n");
    let rows = accesses(&[("m.py", &code)]);
    assert!(rows.contains("B.f > A.v"), "{rows:?}");
}

#[test]
fn detached_fields_are_back_however_the_resolution_ends() {
    let mut inv = inventory(&[(
        "m.py",
        "x = 1\nclass A:\n    a = 1\n    def f(self): self.b = 1\n    c = 1\n",
    )]);
    let ids = |inv: &Inventory| -> Vec<String> {
        inv.files[0].symbols.iter().map(|s| s.id.clone()).collect()
    };
    let before = ids(&inv);
    let early = |inv: &mut Inventory| {
        let inv = super::Detached::new(inv);
        if inv.files[0].symbols.iter().all(|s| s.kind != "field") {
            return inv.files[0].symbols.len();
        }
        0
    };
    assert_eq!(early(&mut inv), before.len() - 3);
    assert_eq!(ids(&inv), before);
}

#[test]
fn deep_layers_of_bases_and_star_imports_stay_bounded() {
    let mut code = String::from("class L0:\n    x = 1\nclass R0:\n    y = 1\n");
    for i in 1..400 {
        let j = i - 1;
        code.push_str(&format!(
            "class L{i}(L{j}, R{j}): pass\nclass R{i}(L{j}, R{j}): pass\n"
        ));
        // Reading one class's bases asks for those of the one before.
        code.push_str(&format!("class N{i}(N{j}.K):\n    class K(N{j}.K): pass\n"));
    }
    code.push_str("def f(a: L399, n: N399): return a.x, n.x\n");
    let mut files = vec![("m.py".to_owned(), code)];
    let all: String = (0..60).map(|i| format!("from s{i} import *\n")).collect();
    for i in 0..60 {
        files.push((
            format!("s{i}.py"),
            format!("{all}def f(a: Missing{i}, b: X): return a.x, b.x\n"),
        ));
    }
    let files: Vec<_> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let started = std::time::Instant::now();
    let rows = accesses(&files);
    assert!(started.elapsed().as_secs() < 20);
    assert!(rows.is_empty() || rows == set(&["f > L0.x"]), "{rows:?}");
}

#[test]
fn type_parameters_and_replaced_attributes_give_nothing() {
    let rows = accesses(&[(
        "m.py",
        r#"class T:
    def __init__(self): self.v = 1
class M:
    def __init__(self): self.a = T()
    def own(self):
        self.a = T()
        return self.a.v
class Box[T]:
    kept: T
    def take(self, x: T): return x.v
def tv[T](x: T): return x.v
def back[T](x) -> T: ...
def bounded[T: M, *Ts, **P](x: T): return x.v
def result(): return back(1).v
def plain(x: T): return x.v
def kept(m: M): return m.a.v
def replaced(m: M):
    m.a = other()
    return m.a.v
def looped(m: M):
    for m.a in range(3): m.a.v
def paired(m: M):
    m.a, n = other()
    def inner(): return m.a.v
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "T.__init__ = T.v",
            "M.__init__ = M.a",
            "M.own = M.a",
            "M.own > M.a",
            "M.own > T.v",
            "plain > T.v",
            "kept > M.a",
            "kept > T.v",
            "replaced = M.a",
            "replaced > M.a",
            "looped = M.a",
            "looped > M.a",
            "paired = M.a",
            "inner > M.a",
        ])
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

#[test]
fn checks_expire_when_the_condition_rebinds_the_receiver() {
    let rows = accesses(&[(
        "checks.py",
        r#"class Item:
    value = 1

def replaced(x):
    if isinstance(x, Item) and (x := unknown()):
        return x.value
def asserted(x):
    assert isinstance(x, Item) and (x := unknown())
    return x.value
def expression(x):
    return x.value if isinstance(x, Item) and (x := unknown()) else 0
def guarded(x):
    if not isinstance(x, Item) or not (x := unknown()): return 0
    return x.value
def chain(x):
    return isinstance(x, Item) and (x := unknown()) and x.value
def unrelated(x):
    if isinstance(x, Item) and (y := unknown()):
        return x.value
def before(x):
    if (x := unknown()) and isinstance(x, Item):
        return x.value
"#,
    )]);
    assert_eq!(
        rows,
        set(&["unrelated > Item.value", "before > Item.value"])
    );
}

#[test]
fn only_imported_typing_cast_supplies_a_receiver() {
    let rows = accesses(&[(
        "casts.py",
        r#"import typing as t
from typing import cast as narrow
class Item:
    value = 1
def cast(kind, x): return x
def fake(x): return cast(Item, x).value
def method(obj, x): return obj.cast(Item, x).value
def shadow(t, x): return t.cast(Item, x).value
def direct(x): return narrow(Item, x).value
def qualified(x): return t.cast(Item, x).value
def local(x):
    from typing import cast
    return cast(Item, x).value
def annotated(x):
    def cast(kind, value) -> Item: return Item()
    return cast(str, x).value
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "direct > Item.value",
            "qualified > Item.value",
            "local > Item.value",
            "annotated > Item.value"
        ])
    );
}

#[test]
fn a_partial_assignment_history_does_not_establish_a_field_type() {
    let mut code = String::from("class Item:\n    value = 1\nclass Box:\n    def reset(self):\n");
    code.push_str(&"        self.item = Item()\n".repeat(12));
    let read = "def read(b: Box): return b.item.value\n";
    let at_limit = accesses(&[("box.py", &format!("{code}{read}"))]);
    assert!(at_limit.contains("read > Item.value"), "{at_limit:?}");
    code.push_str("        self.item = unknown()\n");
    code.push_str(read);
    let rows = accesses(&[("box.py", &code)]);
    assert_eq!(rows, set(&["Box.reset = Box.item", "read > Box.item"]));
}

#[test]
fn field_ordinals_do_not_displace_signature_jobs() {
    let mut code = String::from("class Item:\n    pass\nclass Box:\n");
    // Signature jobs switch to ordinal masks at 64 symbols.
    for n in 0..64 {
        code.push_str(&format!("    field_{n} = 0\n"));
    }
    code.push_str("    def keep(self, item: Item): return self.field_0\n");
    let mut inv = inventory(&[("box.py", &code)]);
    let rows = resolved(&mut inv);
    assert!(
        rows.iter().any(|r| r.kind == "PARAM_TYPE"
            && r.from_id.ends_with(":Box.keep")
            && r.to_id.ends_with(":Item")),
        "{rows:?}"
    );
}

#[test]
fn replacement_matches_the_attribute_path_across_spacing_and_grouping() {
    let rows = accesses(&[(
        "attributes.py",
        r#"class Source:
    balance = 17

class Other:
    balance = 99

class Parcel:
    owner: Source

def spaced(p: Parcel, replacement):
    p.owner = replacement
    return p . owner.balance

def grouped(p: Parcel, replacement):
    (p) . owner = replacement
    p.owner.balance = 41
    return ((p).owner).balance

def keep(p: Parcel):
    return (p).owner.balance
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "spaced = Parcel.owner",
            "spaced > Parcel.owner",
            "grouped = Parcel.owner",
            "grouped > Parcel.owner",
            "keep > Parcel.owner",
            "keep > Source.balance"
        ])
    );
}

#[test]
fn augmented_assignment_can_replace_an_inferred_value() {
    let rows = accesses(&[(
        "updates.py",
        r#"class Item:
    value = 1
    def __iadd__(self, other):
        return other

class Box:
    def __init__(self):
        self.item = Item()
    def change(self, other):
        self.item += other

def read(box: Box):
    return box.item.value
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "Box.__init__ = Box.item",
            "Box.change = Box.item",
            "read > Box.item"
        ])
    );
}

#[test]
fn wildcard_fields_follow_each_modules_exports() {
    let rows = accesses(&[
        ("a.py", "__all__ = []\nclass Account: balance = 1\n"),
        ("b.py", "class Account: balance = 2\nclass _Hidden: balance = 3\n"),
        ("c.py", "from b import *\n__all__ = ('Cash',)\nclass Cash: balance = 4\n"),
        ("d.py", "from b import _Hidden\n__all__ = []\n__all__ += ['_Hidden']\n"),
        ("both.py", "from b import *\nfrom a import *\n__all__ = []\ndef both(x: Account): return x.balance\n"),
        ("empty.py", "from a import *\ndef empty(x: Account): return x.balance\n"),
        ("public.py", "from b import *\ndef hidden(x: _Hidden): return x.balance\n"),
        ("named.py", "from a import Account\ndef named(x: Account): return x.balance\n"),
        ("nested.py", "from c import *\ndef nested(x: Account): return x.balance\ndef cash(x: Cash): return x.balance\n"),
        ("listed.py", "from d import *\ndef listed(x: _Hidden): return x.balance\n"),
    ]);
    assert_eq!(
        rows,
        set(&[
            "both > Account.balance",
            "named > Account.balance",
            "cash > Cash.balance",
            "listed > _Hidden.balance",
        ])
    );
}

#[test]
fn subclass_updates_only_hide_the_inferred_value_on_that_branch() {
    let rows = accesses(&[
        (
            "base.py",
            r#"class Account:
    balance = 11
    def __iadd__(self, other): return other
class Root:
    def __init__(self): self.owner = Account()
"#,
        ),
        (
            "child.py",
            r#"from base import Account, Root
class Derived(Root):
    def advance(self, other): self.owner += other
class Child(Derived): pass
class Sibling(Root): pass
class Reset(Derived):
    owner = Account()
def inherited(x: Derived): return x.owner.balance
def further(x: Child): return x.owner.balance
def original(x: Root): return x.owner.balance
def sibling(x: Sibling): return x.owner.balance
def reset(x: Reset): return x.owner.balance
"#,
        ),
    ]);
    assert_eq!(
        rows,
        set(&[
            "Root.__init__ = Root.owner",
            "Derived.advance = Root.owner",
            "inherited > Root.owner",
            "further > Root.owner",
            "original > Root.owner",
            "original > Account.balance",
            "sibling > Root.owner",
            "sibling > Account.balance",
            "reset > Reset.owner",
            "reset > Account.balance",
        ])
    );
}

#[test]
fn inherited_assignments_constrain_only_the_receivers_branch() {
    let base = r#"class Account: balance = 11
class Other: balance = 22
class Base:
    def __init__(self): self.owner = Account()
"#;
    let children = r#"class Sub(Base):
    def reset(self): self.owner = unknown()
class Leaf(Sub): pass
class Sibling(Base): pass
class Same(Base):
    def reset(self): self.owner = Alias()
class Different(Base):
    def reset(self): self.owner = Other()
class Restored(Sub):
    owner = Account()
def read(x: Sub): return x.owner.balance
def below(x: Leaf): return x.owner.balance
def original(x: Base): return x.owner.balance
def sibling(x: Sibling): return x.owner.balance
def same(x: Same): return x.owner.balance
def different(x: Different): return x.owner.balance
def restored(x: Restored): return x.owner.balance
"#;
    let local = format!("{base}Alias = Account\n{children}");
    let imported = format!("from base import Base, Account, Account as Alias, Other\n{children}");
    let inv = inventory(&[("local.py", &local)]);
    assert_eq!(
        fields(&inv),
        set(&[
            "1:Account.balance",
            "2:Other.balance",
            "4:Base.owner",
            "15:Restored.owner",
        ])
    );
    let expected = set(&[
        "Base.__init__ = Base.owner",
        "Sub.reset = Base.owner",
        "Same.reset = Base.owner",
        "Different.reset = Base.owner",
        "read > Base.owner",
        "below > Base.owner",
        "original > Base.owner",
        "original > Account.balance",
        "sibling > Base.owner",
        "sibling > Account.balance",
        "same > Base.owner",
        "same > Account.balance",
        "different > Base.owner",
        "restored > Restored.owner",
        "restored > Account.balance",
    ]);
    assert_eq!(accesses(&[("local.py", &local)]), expected);
    assert_eq!(
        accesses(&[("base.py", base), ("reader.py", &imported)]),
        expected
    );
}

#[test]
fn inherited_assignments_resolve_in_the_writers_module() {
    let rows = accesses(&[
        (
            "base.py",
            r#"class Account: balance = 11
class Base:
    def __init__(self): self.owner = Account()
"#,
        ),
        (
            "child.py",
            r#"from base import Base
class Account: balance = 22
class Replaced(Base):
    def reset(self): self.owner = Account()
class Cleared(Base):
    def clear(self): self.owner = None
def replaced(x: Replaced): return x.owner.balance
def optional(x: Cleared): return x.owner.balance
"#,
        ),
    ]);
    assert_eq!(
        rows,
        set(&[
            "Base.__init__ = Base.owner",
            "Replaced.reset = Base.owner",
            "Cleared.clear = Base.owner",
            "replaced > Base.owner",
            "optional > Base.owner",
            "optional > Account.balance",
        ])
    );
}

#[test]
fn enum_members_do_not_expose_their_annotated_payload() {
    let rows = accesses(&[
        (
            "base.py",
            r#"from enum import Enum as Kind
class Owner:
    name = "owner"
    value = 42
class Palette(Kind):
    detail: Owner
    def __init__(self, raw): self.detail = raw
class Normal:
    RED: Owner = Owner()
"#,
        ),
        (
            "reader.py",
            r#"from base import Owner, Palette, Normal, Kind
from enum import Enum
import enum as types
class Color(Enum):
    RED: Owner = Owner()
    ALIAS: Owner = RED
class Extra(Palette):
    GREEN: Owner = Owner()
class Qualified(types.Enum):
    BLUE: Owner = Owner()
Alias = Kind
class Imported(Alias):
    BLACK: Owner = Owner()
class Plain(Normal): pass
def read(): return Color.RED.name
def alias(): return Color.ALIAS.value
def instance(x: Color): return x.RED.name
def inherited(): return Extra.GREEN.name
def qualified(): return Qualified.BLUE.value
def imported(): return Imported.BLACK.name
def detail(x: Extra): return x.detail.name
def normal(): return Normal.RED.name
def plain(): return Plain.RED.value
"#,
        ),
    ]);
    let reads: BTreeSet<_> = rows.into_iter().filter(|r| r.contains('>')).collect();
    assert_eq!(
        reads,
        set(&[
            "read > Color.RED",
            "alias > Color.ALIAS",
            "instance > Color.RED",
            "inherited > Extra.GREEN",
            "qualified > Qualified.BLUE",
            "imported > Imported.BLACK",
            "detail > Palette.detail",
            "detail > Owner.name",
            "normal > Normal.RED",
            "normal > Owner.name",
            "plain > Normal.RED",
            "plain > Owner.value",
        ])
    );
}

#[test]
fn only_proven_allocators_take_the_result_class_from_the_first_argument() {
    let files = [
        (
            "models.py",
            r#"class Account:
    balance: int
class Child(Account): pass
class Other:
    balance: int
class Factory:
    def __new__(cls) -> Other: return Other()
class Opaque:
    def __new__(cls): return Other()
"#,
        ),
        (
            "use.py",
            r#"from models import Account, Child, Factory, Opaque
import builtins as runtime
from builtins import object as root

def read(allocator): return allocator.__new__(Account).balance
def indirect(allocator):
    account = allocator.__new__(Account)
    account.balance += 1
def shadow(object): return object.__new__(Account).balance
def outer(object):
    def inner(): return object.__new__(Account).balance
    def module():
        global object
        return object.__new__(Account).balance
def local(allocator):
    object = allocator
    return object.__new__(Account).balance
def rebound(root): return root.__new__(Account).balance
def qualified(runtime): return runtime.object.__new__(Account).balance
def opaque(): return Opaque.__new__(Account).balance
def patched(unknown):
    Child.__new__ = unknown
    return Child.__new__(Child).balance
def imported():
    from elsewhere import object
    return object.__new__(Account).balance
def fake():
    from elsewhere import super
    return super().__new__(Account).balance
def alias(): return root.__new__(Child).balance
def direct(): return (object.__new__)(Account).balance
def renamed():
    allocate = runtime.object
    return allocate.__new__(Account).balance
def default(): return Child.__new__(Child).balance
def annotated(value: Child): return value.balance
class Derived(Factory):
    @classmethod
    def make(cls): return super().__new__(cls).balance
def factory(): return Derived.__new__(Account).balance
def annotated_factory(allocator: Factory): return allocator.__new__(Account).balance
class Visible:
    object = Opaque
    def method(self): return object.__new__(Account).balance
    def hidden(self, super): return super().__new__(Account).balance
    def nested(self):
        def invalid(): return super().__new__(Account).balance
    def wrong(self, other): return super(Visible, other).__new__(Account).balance
"#,
        ),
    ];
    assert_eq!(
        accesses(&files),
        set(&[
            "module > Account.balance",
            "alias > Account.balance",
            "direct > Account.balance",
            "renamed > Account.balance",
            "default > Account.balance",
            "annotated > Account.balance",
            "Derived.make > Other.balance",
            "factory > Other.balance",
            "annotated_factory > Other.balance",
            "Visible.method > Account.balance",
        ])
    );
}

#[test]
fn allocation_requires_a_known_base_and_does_not_declare_fields_on_unknown_results() {
    let files = [(
        "m.py",
        r#"from unknown import *
class Direct:
    def __new__(cls):
        from builtins import object as root
        result = root.__new__(cls)
        result.flag = True
        return result
    def read(self): return self.flag
class Model:
    balance: int
    def __new__(cls, allocator):
        result = allocator.__new__(cls)
        result.phantom = 0
        return result
class Derived(External):
    def test(self):
        from builtins import super
        return super().__new__(Model).balance
def unproven(): return object.__new__(Model).balance
def wildcard(): return super().__new__(Model).balance
def missing(): return Derived.__new__(Model).balance
"#,
    )];
    assert_eq!(
        accesses(&files),
        set(&["Direct.__new__ = Direct.flag", "Direct.read > Direct.flag"])
    );
    assert!(fields(&inventory(&files))
        .iter()
        .all(|f| !f.contains("phantom")));
}

#[test]
fn super_allocation_follows_the_base_implementation() {
    let files = [(
        "m.py",
        r#"class Account(object):
    balance: int
class Child(Account):
    def __new__(cls):
        instance = super().__new__(cls)
        instance.flag = 1
        return instance
    def result(self): return self.flag
    @classmethod
    def make(cls): return super(Child, cls).__new__(cls).balance
class Factory:
    def __new__(cls) -> Account: return Account()
class Derived(Factory):
    def __new__(cls):
        instance = super().__new__(cls)
        instance.extra = 1
        return instance.balance
class Shadow:
    def __new__(cls, super):
        instance = super().__new__(cls)
        instance.extra = 1
        return instance
"#,
    )];
    assert_eq!(
        accesses(&files),
        set(&[
            "Child.__new__ = Child.flag",
            "Child.result > Child.flag",
            "Child.make > Account.balance",
            "Derived.__new__ > Account.balance",
        ])
    );
    assert!(fields(&inventory(&files))
        .iter()
        .all(|f| !f.contains("extra")));
}

#[test]
fn local_annotations_collect_types_without_accessing_the_target_or_the_type() {
    let files = [(
        "annotations.py",
        r#"class Hint:
    kind = int
class Child:
    x = 1
class Account:
    balance = 0
    child = Child()
    def describe(self):
        self.extra: Child
    def read(self): return self.extra.x
def describe(a: Account): a.balance: Hint.kind
def local(a: Account):
    number: Hint.kind = a.balance
def annotated(a: Account): a.balance: Hint.kind = a.child.x
def nested(a: Account): a.child.x: Hint.kind
def kept(a: Account):
    a.child: Child
    return a.child.x
def replaced(a: Account, value):
    a.child: Child = value
    return a.child.x
"#,
    )];
    assert!(fields(&inventory(&files)).contains("9:Account.extra Child"));
    assert_eq!(
        accesses(&files),
        set(&[
            "Account.read > Account.extra",
            "Account.read > Child.x",
            "local > Account.balance",
            "annotated = Account.balance",
            "annotated > Account.child",
            "annotated > Child.x",
            "nested > Account.child",
            "kept > Account.child",
            "kept > Child.x",
            "replaced = Account.child",
            "replaced > Account.child",
        ])
    );
}

#[test]
fn nested_targets_apply_the_operation_only_to_the_terminal_attribute() {
    let files = [(
        "targets.py",
        r#"class Child:
    x = 1
class Box:
    child = Child()
    items = [0]
    index = 0
    value = 2
    def remove(self):
        del (self.missing, [self.other])
def erase(a: Box, b: Box):
    del ((a.value, [a.child.x, (a.items[b.index],)]),)
def store(a: Box):
    (a.child.x) = a.value
def unpack(a: Box, values):
    (a.value, [a.child.x, *a.items]) = values
def indexed(a: Box, b: Box):
    a.items[b.index] = 1
def note(a: Box, b: Box):
    a.items[b.index]: int
def update(a: Box, b: Box):
    (a.items[b.index]) += a.value
"#,
    )];
    assert!(fields(&inventory(&files))
        .iter()
        .all(|f| !f.contains("missing") && !f.contains("other")));
    assert_eq!(
        accesses(&files),
        set(&[
            "erase = Box.value",
            "erase > Box.child",
            "erase = Child.x",
            "erase > Box.items",
            "erase > Box.index",
            "store > Box.child",
            "store = Child.x",
            "store > Box.value",
            "unpack = Box.value",
            "unpack > Box.child",
            "unpack = Child.x",
            "unpack = Box.items",
            "indexed > Box.items",
            "indexed > Box.index",
            "note > Box.items",
            "note > Box.index",
            "update > Box.items",
            "update > Box.index",
            "update > Box.value",
        ])
    );
}

#[test]
fn grouped_targets_keep_the_assignment_and_operator_on_the_correct_branch() {
    let files = [(
        "grouped.py",
        r#"class Child:
    x = 1
    def __iadd__(self, other): return other
class Root:
    def __init__(self):
        ((self.child)) = Child()
class Derived(Root):
    def replace(self, other): ((self.child)) += other
class Own:
    def __init__(self): self.child = Child()
    def replace(self, other): (self.child) += other
def original(a: Root): return a.child.x
def derived(a: Derived): return a.child.x
def own(a: Own): return a.child.x
"#,
    )];
    assert_eq!(
        accesses(&files),
        set(&[
            "Root.__init__ = Root.child",
            "Derived.replace = Root.child",
            "Own.__init__ = Own.child",
            "Own.replace = Own.child",
            "original > Root.child",
            "original > Child.x",
            "derived > Root.child",
            "own > Own.child",
        ])
    );
}

#[test]
fn constructor_calls_follow_the_allocator_result_in_its_defining_module() {
    let rows = accesses(&[
        (
            "models.py",
            r#"class Other:
    balance = 22
class Account:
    balance = 11
    def __new__(cls) -> "Other": return Other()
    @classmethod
    def fresh(cls): return cls().balance
"#,
        ),
        (
            "reader.py",
            r#"from models import Account
class Local:
    balance = 0
class Other(Local): pass
class Derived(Account):
    balance = 55
class Wallet:
    item = Account()
Alias = Account
def read(): return Account().balance
def write(): Derived().balance = 1
def assigned():
    x = Alias()
    return x.balance
def result_type(): return type(Account()).balance
def explicit(): return Account.__new__(Account).balance
def stored(w: Wallet): return w.item.balance
def annotated(a: Account): return a.balance
def class_field(): return Account.balance
def bypass(): return object.__new__(Account).balance
def parameter(cls: type[Account]): return cls().balance
"#,
        ),
    ]);
    assert_eq!(
        rows,
        set(&[
            "Account.fresh > Other.balance",
            "read > Other.balance",
            "write = Other.balance",
            "assigned > Other.balance",
            "result_type > Other.balance",
            "explicit > Other.balance",
            "stored > Wallet.item",
            "stored > Other.balance",
            "annotated > Account.balance",
            "class_field > Account.balance",
            "bypass > Account.balance",
            "parameter > Other.balance",
        ])
    );
}

#[test]
fn opaque_allocators_stop_constructor_inference_even_when_inherited() {
    let rows = accesses(&[(
        "unknown.py",
        r#"class Other:
    balance = 22
class Opaque:
    balance = 11
    def __new__(cls): return Other()
class Inherited(Opaque): pass
class Missing:
    balance = 44
    def __new__(cls) -> Undefined: return make()
class Split:
    balance = 55
    def __new__(cls, flag):
        if flag: return Other()
        return object.__new__(cls)
class External(Unknown):
    balance = 66
def read(): return Opaque().balance
def write(): Inherited().balance = 1
def missing(): return Missing().balance
def indirect(): return type(Opaque()).balance
def split(flag): return Split(flag).balance
def external(): return External().balance
def patched(allocator):
    Other.__new__ = allocator
    return Other().balance
def ordinary(): return Other().balance
def typed(x: Inherited): return x.balance
"#,
    )]);
    assert_eq!(
        rows,
        set(&["ordinary > Other.balance", "typed > Opaque.balance"])
    );
}

#[test]
fn default_forwarding_and_self_results_keep_the_constructed_subclass() {
    let rows = accesses(&[(
        "allocate.py",
        r#"from typing import Self
class Base:
    balance = 5
    def __new__(cls) -> Self: return object.__new__(cls)
class Child(Base):
    balance = 6
class Ticket:
    def __new__(cls):
        item = super().__new__(cls)
        item.number = 1
        return item
    @classmethod
    def first(cls): return cls().number
class Explicit:
    balance = 8
    def __new__(cls): return object.__new__(cls)
class Derived(Explicit):
    balance = 9
class Default:
    balance = 10
def child(): return Child().balance
def fresh(): return Ticket().number
def derived(): return Derived().balance
def plain(): return Default().balance
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "Ticket.__new__ = Ticket.number",
            "Ticket.first > Ticket.number",
            "child > Child.balance",
            "fresh > Ticket.number",
            "derived > Derived.balance",
            "plain > Default.balance",
        ])
    );
}

#[test]
fn replacements_hide_return_annotations_on_local_and_imported_calls() {
    let rows = accesses(&[
        (
            "models.py",
            r#"class Account:
    balance = 11
class Other:
    balance = 22
def replace(fn): return lambda *args: Other()
def wrap(): return replace
@replace
def make() -> Account: return Account()
@wrap()
def factory() -> Account: return Account()
def plain() -> Account: return Account()
def read(): return make().balance
def called(): return factory().balance
def nested():
    @replace
    def inner() -> Account: return Account()
    alias = inner
    return alias().balance
def local():
    def inner() -> Account: return Account()
    return inner().balance
"#,
        ),
        (
            "reader.py",
            r#"from models import make, plain
alias = make
def write(): make().balance = 1
def assigned():
    item = alias()
    return item.balance
def read_plain(): return plain().balance
"#,
        ),
    ]);
    assert_eq!(
        rows,
        set(&["local > Account.balance", "read_plain > Account.balance"])
    );
}

#[test]
fn every_decorator_must_preserve_the_result_including_on_descriptors() {
    let rows = accesses(&[(
        "models.py",
        r#"from typing import final
class Account:
    balance = 11
class Other:
    balance = 22
def replace(fn): return lambda *args: Other()
class Factory:
    @staticmethod
    @replace
    def build() -> Account: return Account()
    @replace
    @classmethod
    def create(cls) -> Account: return Account()
    @property
    @replace
    def current(self) -> Account: return Account()
    @replace
    @property
    def changed(self) -> Account: return Account()
    @replace
    def __new__(cls) -> Account: return Account()
@final
@replace
def make() -> Account: return Account()
def read(f: Factory):
    return (Factory.build().balance, Factory.create().balance, f.current.balance,
            f.changed().balance, Factory().balance, make().balance)
def shadow(final):
    @final
    def local() -> Account: return Account()
    return local().balance
class Custom:
    staticmethod = replace
    @staticmethod
    def make() -> Account: return Account()
def qualified(): return Custom.make().balance
@Custom.staticmethod
def custom() -> Account: return Account()
def lookalike(): return custom().balance
"#,
    )]);
    assert!(rows.is_empty(), "{rows:?}");
}

#[test]
fn known_decorators_preserve_result_types_through_aliases_and_properties() {
    let rows = accesses(&[(
        "models.py",
        r#"import typing as t
import functools as tools
from builtins import staticmethod as static
from typing import final as marker
class Account:
    balance = 11
class Other:
    balance = 22
@marker
def make() -> Account: return Account()
class Factory:
    @static
    @t.final
    def build() -> Account: return Account()
    @classmethod
    def create(cls) -> Account: return Account()
    @property
    def current(self) -> Account: return Account()
    @current.setter
    def current(self, value) -> Other: return Other()
    @tools.cached_property
    def cached(self) -> Account: return Account()
def read(): return make().balance
def plain(): return Factory.build().balance
def cls(): return Factory.create().balance
def prop(): return Factory().current.balance
def cached(): return Factory().cached.balance
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "read > Account.balance",
            "plain > Account.balance",
            "cls > Account.balance",
            "prop > Account.balance",
            "cached > Account.balance",
        ])
    );
}

#[test]
fn wildcard_decorators_do_not_turn_arguments_into_owners() {
    let files = [
        ("base.py", "classmethod = staticmethod\n"),
        (
            "model.py",
            r#"from base import *
class Other:
    balance = 22
class Account:
    balance = 11
    @staticmethod
    def read(row: Other): return row.balance
    @classmethod
    def shadowed(row: Other): row.balance = 1
    @staticmethod
    def unknown(row):
        row.extra = 1
        return row.balance
    def ordinary(self): return self.balance
"#,
        ),
    ];
    assert_eq!(
        fields(&inventory(&files)),
        set(&["3:Other.balance", "5:Account.balance"])
    );
    assert_eq!(
        accesses(&files),
        set(&[
            "Account.read > Other.balance",
            "Account.shadowed = Other.balance",
            "Account.ordinary > Account.balance",
        ])
    );
}

#[test]
fn unknown_wrappers_preserve_parameter_types_without_implicit_ownership() {
    let files = [(
        "model.py",
        r#"class Other:
    balance = 22
def wrap(fn): return staticmethod(fn)
class Account:
    balance = 11
    @wrap
    def unknown(row):
        row.extra = 1
        return row.balance
    @wrap
    @classmethod
    def typed(row: Other): return row.balance
    @property
    @wrap
    def changed(row): return row.balance
    @wrap
    def supplied(row: Account):
        row.missing = 1
        return row.balance
    @classmethod
    def cls(cls): return cls.balance
    @staticmethod
    def static(row: Other): return row.balance
"#,
    )];
    assert_eq!(
        fields(&inventory(&files)),
        set(&["2:Other.balance", "5:Account.balance"])
    );
    assert_eq!(
        accesses(&files),
        set(&[
            "Account.typed > Other.balance",
            "Account.supplied > Account.balance",
            "Account.cls > Account.balance",
            "Account.static > Other.balance",
        ])
    );
}

#[test]
fn only_a_verified_property_getter_replaces_the_exposed_type() {
    let rows = accesses(&[(
        "model.py",
        r#"class Account:
    balance = 11
class Other:
    balance = 22
class Factory:
    source = 33
    @property
    def current(self) -> Other: return Other()
    @current.getter
    def current(self) -> Account:
        print(self.source)
        return Account()
    @current.setter
    def current(self, value) -> Other: self.source = value
    @current.deleter
    def current(self) -> Other: del self.source
    @property
    def missing(self) -> Account: return Account()
    @missing.getter
    def missing(self): return Other()
class Lookalike:
    source = 44
    current = descriptor()
    @current.getter
    def current(row) -> Account:
        print(row.source)
        return Account()
def read(f: Factory): return f.current.balance
def missing(f: Factory): return f.missing.balance
def unknown(f: Lookalike): return f.current.balance
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "Factory.current > Factory.source",
            "Factory.current = Factory.source",
            "read > Account.balance",
        ])
    );
}

#[test]
fn method_aliases_use_the_value_before_any_target_is_bound() {
    let files = [(
        "model.py",
        r#"class C:
    def run(self): return 11
    a = b = run
    (left) = (right) = (run)
    run = other = run
    again = other
    first = second = lambda self: 1
    class Inner: pass
    x = y = Inner
def read(c: C):
    return c.a, c.b, c.left, c.right, c.other, c.again, c.first, c.second, c.x, c.y
def write(c: C): c.a = c.b
"#,
    )];
    assert!(fields(&inventory(&files)).is_empty());
    assert!(accesses(&files).is_empty());
}

#[test]
fn chained_data_fields_keep_their_value_and_the_binding_at_assignment() {
    let files = [(
        "model.py",
        r#"class Item:
    ink = 22
class C:
    def run(self): return 11
    alias = copy = run
    run = 5
    data = number = run
    saved = copy
    first = (second) = Item()
    def fill(self):
        self.left = self.right = Item()
def read(c: C): return c.data, c.number, c.alias, c.copy, c.saved
def typed(c: C): return c.first.ink
def grouped(c: C): return c.second.ink
def items(c: C): return c.left.ink, c.right.ink
"#,
    )];
    assert_eq!(
        accesses(&files),
        set(&[
            "read > C.data",
            "read > C.number",
            "typed > C.first",
            "typed > Item.ink",
            "grouped > C.second",
            "grouped > Item.ink",
            "C.fill = C.left",
            "C.fill = C.right",
            "items > C.left",
            "items > C.right",
            "items > Item.ink",
        ])
    );
}

#[test]
fn chained_descriptors_require_the_resolved_factory() {
    let files = [(
        "model.py",
        r#"from builtins import property as prop
import functools
class C:
    def run(self): return 1
    a = b = property(run)
    c = d = (prop)(run)
    e = f = staticmethod(run)
    g = h = classmethod(run)
    i = functools.cached_property(run)
class Shadow:
    def property(value): return value
    left = right = property(11)
def read(s: Shadow): return s.left, s.right
"#,
    )];
    assert_eq!(
        fields(&inventory(&files)),
        set(&["12:Shadow.left", "12:Shadow.right"])
    );
    assert_eq!(
        accesses(&files),
        set(&["read > Shadow.left", "read > Shadow.right"])
    );
}

#[test]
fn parameters_use_the_declaration_scope_before_function_locals() {
    let files = [(
        "model.py",
        r#"class Account:
    balance = 11
class Other:
    balance = 22
def read(a: Account):
    Account = Other
    return a.balance
def write(a: Account):
    Account = Other
    a.balance = 33
def quoted(a: "Account", Account): return a.balance
def same(Account: Account): return Account.balance
def generic[Account](a: Account):
    Account = Other
    return a.balance
class Scope:
    Alias = Account
    def view(self, a: Alias):
        Alias = Other
        return a.balance
    def typed[T](self, a: Alias): return a.balance
    def hidden[Alias](self, a: Alias): return a.balance
"#,
    )];
    assert_eq!(
        accesses(&files),
        set(&[
            "read > Account.balance",
            "write = Account.balance",
            "quoted > Account.balance",
            "same > Account.balance",
            "Scope.view > Account.balance",
            "Scope.typed > Account.balance",
        ])
    );
}

#[test]
fn wildcard_descriptor_candidates_stay_unknown_without_hiding_data() {
    let model = r#"from builtins import property as prop
from functools import cached_property
factory = prop
from base import *
class Item:
    ink = 7
class C:
    def run(self): return 4
    a = b = (property)(run)
    y = classmethod(run)
    z = staticmethod(run)
    alias = a
    cached = cached_property(run)
    renamed = prop(run)
    indirect = factory(run)
    data = Item()
class Known:
    def property(value): return value
    p = q = property(11)
def fields(c: C): return c.a, c.b, c.y, c.z, c.alias, c.cached, c.renamed, c.indirect, c.data.ink
def update(c: C): c.a = 2
def known(k: Known): return k.p, k.q
def property(value): return value
class Explicit:
    ordinary = property(22)
def confirmed(e: Explicit): return e.ordinary
"#;
    for exports in ["__all__ = []\n", "def property(value): return 42\n"] {
        let files = [("base.py", exports), ("model.py", model)];
        assert_eq!(
            fields(&inventory(&files)),
            set(&[
                "6:Item.ink",
                "16:C.data",
                "19:Known.p",
                "19:Known.q",
                "25:Explicit.ordinary",
            ])
        );
        assert_eq!(
            accesses(&files),
            set(&[
                "fields > C.data",
                "fields > Item.ink",
                "known > Known.p",
                "known > Known.q",
                "confirmed > Explicit.ordinary",
            ])
        );
    }
}

#[test]
fn a_replaced_class_keeps_its_fields_but_does_not_expose_its_identity() {
    let files = [
        (
            "model.py",
            r#"class Other:
    balance = 22
def replace(cls): return Other
@replace
class Account:
    balance = 11
    def own(self): return self.balance
Alias = Account
def read(): return Account().balance
def write(): Account.balance = 5
def typed(a: Account): return a.balance
def quoted(a: "Account"): return a.balance
def via_alias(): return Alias().balance
class Sub(Account): pass
def inherited(): return Sub().balance
def plain(): return Other().balance
def local():
    @replace
    class Local:
        balance = 44
    return Local().balance
class Outer:
    @replace
    class Inner:
        balance = 55
    Copy = Inner
def nested(): return Outer.Inner().balance
"#,
        ),
        (
            "use.py",
            "from model import Account as A\ndef imported(): return A().balance\n",
        ),
    ];
    assert_eq!(
        fields(&inventory(&files)),
        set(&[
            "2:Other.balance",
            "6:Account.balance",
            "20:Local.balance",
            "25:Outer.Inner.balance",
        ])
    );
    assert_eq!(
        accesses(&files),
        set(&["Account.own > Account.balance", "plain > Other.balance"])
    );
}

#[test]
fn preserving_class_decorators_require_the_whole_resolved_stack() {
    let files = [
        (
            "model.py",
            r#"from dataclasses import dataclass as record
import dataclasses as dc
from typing import final
@final
@record(frozen=True)
class Entry:
    balance: int = 1
@dc.dataclass()
class Holder:
    entry: Entry
def known(h: Holder): return h.entry.balance
def built(): return Entry().balance
def replace(cls): return Entry
@final
@replace
class First:
    balance = 2
@replace
@record
class Second:
    balance: int = 3
def dataclass(cls): return Entry
@dataclass
class Shadow:
    balance = 4
class Capture:
    target: object
    balance = 7
@record(Capture)
class Applied:
    balance = 5
def unknown(): return First().balance, Second().balance, Shadow().balance, Applied.balance
"#,
        ),
        (
            "wild.py",
            r#"from model import *
@dataclass
class Wrapped:
    balance = 6
def wildcard(): return Wrapped().balance
"#,
        ),
    ];
    assert_eq!(
        accesses(&files),
        set(&[
            "known > Holder.entry",
            "known > Entry.balance",
            "built > Entry.balance",
        ])
    );
}

#[test]
fn later_exports_replace_only_the_module_binding_visible_at_the_read() {
    let files = [
        ("first.py", "class Blue: ink = 11\n"),
        ("second.py", "__all__ = ['Pen']\nclass Red: ink = 22\nPen = Red\n"),
        ("use.py", r#"from first import Blue as Pen
Saved = Pen
def early(p: Pen): return p.ink
def late(): return Pen().ink
from second import *
def read(): return Pen().ink
def write(p: Pen): p.ink = 3
def saved(): return Saved().ink
def local():
    from first import Blue as Pen
    return Pen().ink
"#),
        ("client.py", "from use import Pen\ndef forwarded(): return Pen().ink\n"),
        ("reverse.py", "from second import *\nfrom first import Blue as Pen\ndef reverse(): return Pen().ink\n"),
        ("again.py", r#"from first import Blue as Pen
from second import *
Before = Pen
from first import Blue as Pen
def before(): return Before().ink
def after(): return Pen().ink
"#),
        ("assign.py", r#"from first import Blue
from second import *
Pen = Blue
def assigned(): return Pen().ink
"#),
        ("define.py", r#"from second import *
class Pen: ink = 33
def defined(): return Pen().ink
"#),
    ];
    assert_eq!(
        accesses(&files),
        set(&[
            "late > Red.ink",
            "read > Red.ink",
            "write = Red.ink",
            "saved > Blue.ink",
            "local > Blue.ink",
            "forwarded > Red.ink",
            "reverse > Blue.ink",
            "before > Red.ink",
            "after > Blue.ink",
            "assigned > Blue.ink",
            "defined > Pen.ink",
        ])
    );
}

#[test]
fn only_proven_absence_allows_fallback_past_a_wildcard() {
    let first = ("first.py", "class Blue: ink = 11\n");
    let read = (
        "read.py",
        "from first import Blue as Pen\nfrom other import *\ndef read(): return Pen().ink\n",
    );
    for (other, expected) in [
        ("__all__ = []\nclass Pen: ink = 22\n", true),
        ("class Unrelated: ink = 33\n", true),
        ("__all__ = exports()\nclass Pen: ink = 22\n", false),
        ("Pen = make()\n", false),
        ("__all__ = ['Pen']\n", false),
        ("if flag:\n    class Pen: ink = 22\n", false),
        ("from absent import *\n", false),
        ("if flag:\n    from first import Blue as Pen\n", false),
    ] {
        let rows = accesses(&[first, ("other.py", other), read]);
        let wanted = if expected {
            set(&["read > Blue.ink"])
        } else {
            set(&[])
        };
        assert_eq!(rows, wanted, "{other}");
    }
    assert!(accesses(&[first, read]).is_empty());
}

#[test]
fn class_calls_require_a_known_metaclass_call_path() {
    let files = [
        (
            "extra.py",
            "__all__ = ['Meta', 'type']\nfrom meta import Plain as Meta, Redirect as type\n",
        ),
        (
            "meta.py",
            r#"class Other: balance = 22
class Redirect(type):
    def __call__(cls): return Other()
class Indirect(Redirect): pass
class Plain(type): pass
"#,
        ),
        (
            "use.py",
            r#"from meta import Redirect as Meta, Indirect, Plain
class Account(metaclass=Meta): balance = 11
class Child(Account): pass
class Proxy(metaclass=Indirect): balance = 33
class Unknown(metaclass=external): balance = 44
class Dynamic(**options): balance = 55
class Ordinary(metaclass=Plain):
    balance = 66
    def __call__(self): return Account()
class Default(metaclass=type): balance = 77
def delayed():
    class Local(metaclass=type): balance = 88
    return Local().balance
from extra import *
def read(): return Account().balance
def write(): Child().balance = 1
def proxy(): return Proxy().balance
def unknown(): return Unknown().balance
def dynamic(): return Dynamic().balance
def typed(a: Account): return a.balance
def allocated(): return Account.__new__(Account).balance
def ordinary(): return Ordinary().balance
def default(): return Default().balance
"#,
        ),
    ];
    assert_eq!(
        accesses(&files),
        set(&[
            "typed > Account.balance",
            "allocated > Account.balance",
            "ordinary > Ordinary.balance",
            "default > Default.balance",
        ])
    );
}

#[test]
fn inherited_declarations_use_the_binding_at_the_class_header() {
    let files = [
        ("extra.py", "__all__ = ['Base']\nclass Base: pass\n"),
        (
            "use.py",
            r#"class Base:
    def __init__(self):
        self.x: int = 1
        self.y = 10
class Child(Base):
    def __init__(self):
        self.x = 2
        self.y = 20
    def read(self): return self.x
from extra import *
class Later(Base):
    def __init__(self): self.x = 3
"#,
        ),
    ];
    // Only x has an explicit declaration. Two unannotated initializers
    // still declare separate fields for y.
    assert_eq!(
        fields(&inventory(&files)),
        set(&["3:Base.x int", "4:Base.y", "8:Child.y", "12:Later.x"])
    );
    assert_eq!(
        accesses(&files),
        set(&[
            "Base.__init__ = Base.x",
            "Base.__init__ = Base.y",
            "Child.__init__ = Base.x",
            "Child.__init__ = Child.y",
            "Child.read > Base.x",
            "Later.__init__ = Later.x",
        ])
    );
}

#[test]
fn class_lookup_does_not_follow_the_stored_descriptor() {
    let rows = accesses(&[(
        "model.py",
        r#"class Other: name = 22
class Descriptor:
    name = 11
    def __get__(self, obj, owner): return Other()
class Derived(Descriptor): pass
class Plain:
    name = 33
    def __set_name__(self, owner, name): pass
    def bind(self): pass
class C:
    value = Descriptor()
    annotated: Derived = Derived()
    plain = Plain()
    def __init__(self): self.stored = Descriptor()
class Child(C): pass
def read(): return C.value.name
def inherited(): return Child.annotated.name
def write(): Child.value.name = 0
def stored(c: C): return c.stored.name
def ordinary(): return C.plain.name
"#,
    )]);
    assert_eq!(
        rows,
        set(&[
            "C.__init__ = C.stored",
            "read > C.value",
            "inherited > C.annotated",
            "write > C.value",
            "stored > C.stored",
            "stored > Descriptor.name",
            "ordinary > C.plain",
            "ordinary > Plain.name",
        ])
    );
}

#[test]
fn annotation_wrappers_follow_the_binding_in_the_declaration_scope() {
    let rows = accesses(&[
        (
            "models.py",
            r#"class Optional[T]: value = 1
class Union[T]: value = 3
class Type[T]: value = 4
class Self: value = 5
"#,
        ),
        (
            "use.py",
            r#"import models
import typing as t
from typing import Optional as Maybe, Union as Either, Type as Kind
from models import Optional, Self
class Account: value = 2
class Box:
    value = 6
    def other(self) -> Self: return Self()
    def same(self) -> t.Self: return self
def read(x: Optional[Account]): return x.value
def quoted(x: "Optional[Account]"): return x.value
def write(x: models.Union[Account]): x.value = 9
def factory(x: models.Type[Account]): return x.value
def alias(x: Maybe[Account]): return x.value
def qualified(x: t.Optional[Account]): return x.value
def forward(x: "t.Optional[Account]"): return x.value
def union(x: Either[Account, None]): return x.value
def kind(x: Kind[Account]): return x.value
def generic[Maybe](x: Maybe[Account]): return x.value
def other(x: Box): return x.other().value
def same(x: Box): return x.same().value
"#,
        ),
    ]);
    assert_eq!(
        rows,
        set(&[
            "read > Optional.value",
            "quoted > Optional.value",
            "write = Union.value",
            "factory > Type.value",
            "alias > Account.value",
            "qualified > Account.value",
            "forward > Account.value",
            "union > Account.value",
            "kind > Account.value",
            "other > Self.value",
            "same > Box.value",
        ])
    );
}

#[test]
fn fallback_imports_must_agree_on_the_annotation_form() {
    let rows = accesses(&[
        (
            "model.py",
            r#"try:
    import typing as t
    from builtins import type as Kind
    from typing import Self, Optional as Maybe, Union as Choice
except ImportError:
    import typing_extensions as t
    from typing_extensions import Type as Kind
    from typing_extensions import Self, Optional as Maybe, Union as Choice
class Item:
    value = 1
    def copy(self) -> Self: return self
    def again(self) -> "Self": return self
Alias = Maybe
def read(x: Alias[Item]): return x.value
def quoted(x: "Maybe[Item]"): return x.value
def kind(x: Kind[Item]): return x.value
def choice(x: Choice[Item, None]): return x.value
def write(x: "t.Optional[Item]"): x.value = 2
def copy(x: Item): return x.copy().value
def again(x: Item): return x.again().value
"#,
        ),
        (
            "conflict.py",
            r#"from model import Item
try:
    from typing import Optional as Mixed, Optional as Opaque
except ImportError:
    from typing import Type as Mixed
    from missing import Optional as Opaque
def mixed(x: Mixed[Item]): return x.value
def unknown(x: "Opaque[Item]"): return x.value
"#,
        ),
        (
            "wild.py",
            r#"try:
    from typing import Optional
except ImportError:
    from typing_extensions import Optional
from outside import *
from model import Item
def hidden(x: Optional[Item]): return x.value
def late(x: "Optional[Item]"): return x.value
def known(x: Item): return x.value
"#,
        ),
    ]);
    assert_eq!(
        rows,
        set(&[
            "read > Item.value",
            "quoted > Item.value",
            "kind > Item.value",
            "choice > Item.value",
            "write = Item.value",
            "copy > Item.value",
            "again > Item.value",
            "known > Item.value",
        ])
    );
}
