//! A name a declaration binds as a type parameter is never a repository type.
//! Each case declares real types named like the parameters, and a control
//! that uses the real types keeps its edges.
use crate::model::*;

fn type_edges(language: &str, files: &[(&str, &str)]) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        ..Default::default()
    };
    for (path, text) in files {
        inv.files.push(File {
            path: (*path).into(),
            language: language.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        });
    }
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = || inv.files.iter().flat_map(|f| &f.symbols);
    let mut edges = Vec::new();
    super::resolve(&inv, &mut |r| {
        if !matches!(r.kind.as_str(), "USES_TYPE" | "PARAM_TYPE" | "RETURNS_TYPE") {
            return;
        }
        let from = symbols().find(|s| s.id == r.from_id).unwrap();
        let to = symbols().find(|s| s.id == r.to_id).unwrap();
        edges.push(format!("{} {} {}", from.qualified_name, r.kind, to.name));
    });
    edges.sort();
    edges.dedup();
    edges
}

// The control's edges, as `type_edges` reports them.
fn control(from: &str, param: &str, result: &str) -> Vec<String> {
    let mut edges = vec![
        format!("{from} PARAM_TYPE {param}"),
        format!("{from} RETURNS_TYPE {result}"),
        format!("{from} USES_TYPE {param}"),
        format!("{from} USES_TYPE {result}"),
    ];
    edges.sort();
    edges
}

#[test]
fn typescript_type_parameters() {
    let edges = type_edges(
        "TypeScript",
        &[
            (
                "types.ts",
                "export class T {}\nexport class K {}\nexport class V {}\nexport class U {}\n",
            ),
            (
                "box.ts",
                r#"import { T, K, V, U } from "./types";
export class Box<T> {
  get(): T { return null as any }
  put(item: T): void {}
}
export interface Repo<T> { find(id: string): T }
export function first<K, V>(key: K, m: Map<K, V>): V { return m.get(key)! }
export const ident = <U,>(x: U): U => x;
export function control(t: T): V { return new V() }
"#,
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn java_type_parameters() {
    let edges = type_edges(
        "Java",
        &[
            ("p/T.java", "package p; public class T {}"),
            ("p/K.java", "package p; public class K {}"),
            ("p/V.java", "package p; public class V {}"),
            (
                "p/Box.java",
                r#"package p;
public class Box<T> {
  public Box(T seed) {}
  public T get() { return null; }
  public void put(T item) {}
  public <K, V> V lookup(K key) { return null; }
  static class Nested { V real(K key) { return null; } }
}
"#,
            ),
            (
                "p/Control.java",
                "package p;\npublic class Control {\n  public V use(T t) { return null; }\n}\n",
            ),
        ],
    );
    // A static nested class cannot see Box's T, so its K and V are the real
    // types; `lookup` binds its own K and V only for itself.
    let mut want = control("Control.use", "T", "V");
    want.extend(control("Nested.real", "K", "V"));
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn csharp_type_parameters() {
    let edges = type_edges(
        "C#",
        &[
            (
                "Types.cs",
                "namespace P { public class T {} public class K {} public class V {} }",
            ),
            (
                "Box.cs",
                r#"namespace P {
  public class Box<T> {
    public T Get() { return default; }
    public void Put(T item) {}
    public V Lookup<K, V>(K key) { return default; }
  }
  public interface IRepo<T> { T Find(); }
  public class Control { public V Use(T t) { return null; } }
}
"#,
            ),
        ],
    );
    assert_eq!(edges, control("Control.Use", "T", "V"));
}

#[test]
fn go_type_parameters_and_generic_receivers() {
    let files = [
        (
            "g/types.go",
            "package g\ntype T struct{}\ntype K struct{}\ntype V struct{}\n",
        ),
        (
            "g/box.go",
            r#"package g
type Box[T any] struct{ item T }
func (b *Box[T]) Get() T { return b.item }
type Queue[K comparable, V any] struct{ m map[K]V }
func (q *Queue[K, V]) Push(k K, v V) {}
func (q Queue[_, _]) Len() int { return 0 }
func First[K comparable, V any](k K, m map[K]V) V { return m[k] }
func Control(t T) V { return V{} }
"#,
        ),
    ];
    let edges = type_edges("Go", &files);
    // The receiver type is a real use of Box and Queue.
    let mut want = control("Control", "T", "V");
    want.extend([
        "Box.Get USES_TYPE Box".into(),
        "Queue.Push USES_TYPE Queue".into(),
    ]);
    want.push("Queue.Len USES_TYPE Queue".into());
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn go_generic_receivers_name_the_receiver_type() {
    let parsed = crate::syntax::parse(
        "box.go",
        "Go",
        b"package g\ntype Box[T any] struct{}\nfunc (b *Box[T]) Get() T { var t T; return t }\ntype Queue[K comparable, V any] struct{}\nfunc (q *Queue[K, V]) Push(k K, v V) {}\nfunc (Queue[K, V]) Peek() {}\n",
    );
    let methods: Vec<_> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(methods, ["Box.Get", "Queue.Push", "Queue.Peek"]);
    // A comment in the receiver list is not the receiver type.
    let parsed = crate::syntax::parse(
        "box.go",
        "Go",
        b"package g\ntype Box struct{}\nfunc (b /* see [Box] */ *Box) Get() {}\nfunc (b *Box /* (x) */) Put() {}\nfunc (b *pkg.Box) Ext() {}\n",
    );
    let methods: Vec<_> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(methods, ["Box.Get", "Box.Put", "Box.Ext"]);
}

#[test]
fn rust_type_parameters() {
    let edges = type_edges(
        "Rust",
        &[(
            "lib.rs",
            r#"pub struct T;
pub struct K;
pub struct V;
pub struct U;
pub struct Boxed<T> { item: T }
impl<T> Boxed<T> {
    pub fn get(&self) -> T { todo!() }
    pub fn put(&mut self, item: T) {}
}
pub trait Repo<T> { fn find(&self) -> T; }
pub struct Wrap<X>(X);
impl<U> Repo<U> for Wrap<U> { fn find(&self) -> U { todo!() } }
pub fn first<K, V>(k: K, m: std::collections::HashMap<K, V>) -> V { todo!() }
pub fn outer<K>(k: K) { fn inner(k: K) -> V { todo!() } }
pub fn control(t: T) -> V { V }
"#,
        )],
    );
    // A nested fn item cannot use the outer item's K, so it names the real K.
    let mut want = control("control", "T", "V");
    want.extend(control("inner", "K", "V"));
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn kotlin_type_parameters() {
    let edges = type_edges(
        "Kotlin",
        &[
            ("p/Types.kt", "package p\nclass T\nclass K\nclass V\n"),
            (
                "p/Box.kt",
                r#"package p
class Box<T> {
    fun get(): T? = null
    fun put(item: T) {}
}
class Holder<out T>(val x: T) { fun get(): T = x }
interface Repo<T> { fun find(): T }
fun <K, V> first(key: K, m: Map<K, V>): V? = m[key]
fun control(t: T): V = V()
"#,
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn scala_type_parameters() {
    let edges = type_edges(
        "Scala",
        &[
            ("p/Types.scala", "package p\nclass T\nclass K\nclass V\n"),
            (
                "p/Box.scala",
                r#"package p
class Box[T] {
  def get(): T = ???
  def put(item: T): Unit = ()
}
trait Repo[+T] { def find(): T }
object Fns {
  def first[K, V](key: K, m: Map[K, V]): V = m(key)
  def control(t: T): V = new V
}
"#,
            ),
        ],
    );
    assert_eq!(edges, control("Fns.control", "T", "V"));
}

#[test]
fn cpp_type_parameters() {
    let edges = type_edges(
        "C++",
        &[
            ("types.h", "class T {};\nclass K {};\nclass V {};\n"),
            (
                "box.cpp",
                r#"#include "types.h"
template <typename T>
class Box {
public:
  T get() { return item; }
  void put(T item) {}
  T peek();
  T item;
};
template <class T> T Box<T>::peek() { return item; }
template <typename K, typename V>
V first(K key) { return V(); }
template <int N> V fixed(T t) { return V(); }
V control(T t) { return V(); }
"#,
            ),
        ],
    );
    // `int N` is a value parameter, so `fixed` still names the real T. The
    // out-of-line `Box<T>::peek` really uses Box.
    let mut want = control("control", "T", "V");
    want.extend(control("fixed", "T", "V"));
    want.push("peek USES_TYPE Box".into());
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn swift_type_parameters() {
    let edges = type_edges(
        "Swift",
        &[
            ("Types.swift", "class T {}\nclass K {}\nclass V {}\n"),
            (
                "Box.swift",
                r#"class Box<T> {
    func get() -> T? { return nil }
    func put(item: T) {}
}
struct Stack<T> { func peek() -> T? { return nil } }
func first<K, V>(key: K, m: [K: V]) -> V? { return m[key] }
func control(t: T) -> V { return V() }
"#,
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn python_type_parameters() {
    let edges = type_edges(
        "Python",
        &[
            ("types_.py", "class T: pass\nclass K: pass\nclass V: pass\n"),
            (
                "box.py",
                r#"from typing import Generic, TypeVar
from types_ import V
T = TypeVar("T")
class Box(Generic[T]):
    def get(self) -> T: ...
    def put(self, item: T) -> None: ...
class Pep695[K]:
    def get(self) -> K: ...
def first[K](key: K) -> K: ...
"#,
            ),
            (
                "control.py",
                "from types_ import T, V\ndef control(t: T) -> V: ...\n",
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn qualified_types_named_like_a_parameter_keep_their_edges() {
    let edges = type_edges(
        "TypeScript",
        &[
            ("types.ts", "export class T {}\n"),
            (
                "box.ts",
                r#"import * as types from "./types";
export class Box<T> {
  get(x: types.T): types.T { return x }
  mixed(x: T): types.T { return new types.T() }
  bare(x: T): T { return x }
}
"#,
            ),
        ],
    );
    // `types.T` names the imported class even where the bare `T` is the parameter.
    let mut want = control("Box.get", "T", "T");
    want.extend([
        "Box.mixed RETURNS_TYPE T".to_string(),
        "Box.mixed USES_TYPE T".to_string(),
    ]);
    want.sort();
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn spaced_and_multi_line_type_parameter_lists() {
    let edges = type_edges(
        "TypeScript",
        &[
            ("types.ts", "export class K {}\nexport class V {}\n"),
            (
                "first.ts",
                "import { K, V } from \"./types\";\nexport function first<\n  K,\n  V,\n>(key: K): V { return null as any }\nexport function control(k: K): V { return new V() }\n",
            ),
        ],
    );
    assert_eq!(edges, control("control", "K", "V"));
    let edges = type_edges(
        "C++",
        &[
            ("types.h", "class T {};\nclass V {};\n"),
            (
                "box.cpp",
                "#include \"types.h\"\ntemplate< class T >\nT ident(T x) { return x; }\nV control(T t) { return V(); }\n",
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn python_class_members_shadow_module_type_vars() {
    let edges = type_edges(
        "Python",
        &[
            (
                "box.py",
                r#"from typing import TypeVar
T = TypeVar("T")
class C:
    class T: pass
    def use(self, x: T) -> T: ...
    def own[T](self, x: T) -> T: ...
class D:
    V = TypeVar("V")
    def get(self, x: V) -> V: ...
    def outer(self):
        def inner(x: V) -> V: ...
        def nested(x: T) -> T: ...
def free(x: T) -> T: ...
"#,
            ),
            ("v.py", "class V: pass\n"),
        ],
    );
    // In C's methods `T` is the nested class; elsewhere it is the TypeVar. A
    // TypeVar assigned in D's body binds V for D's methods only: a function
    // nested in a method skips the class namespace and sees the module's V.
    let mut want = control("C.use", "T", "T");
    want.extend(control("D.outer.inner", "V", "V"));
    want.sort();
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn nested_type_declarations_shadow_type_parameters() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "box.ts",
            r#"export class T {}
export class Box<T> {
  make() {
    class T { use(x: T): T { return x } }
    return new T()
  }
  get(x: T): T { return x }
}
"#,
        )],
    );
    // Inside `make` the local class shadows Box's parameter; `get` still sees
    // the parameter. The local class's own edges match a nongeneric Box.
    let plain = type_edges(
        "TypeScript",
        &[(
            "box.ts",
            "export class T {}\nexport class Box {\n  make() {\n    class T { use(x: T): T { return x } }\n    return new T()\n  }\n}\n",
        )],
    );
    assert_eq!(edges, plain);
    let edges = type_edges(
        "Java",
        &[(
            "p/Box.java",
            r#"package p;
class Box<T> {
  void make() {
    class T { T use(T x) { return x; } }
  }
  T get(T x) { return x; }
}
"#,
        )],
    );
    let mut want = control("T.use", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn typescript_type_queries_name_the_value() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "box.ts",
            r#"export class T {}
export class Box<T> {
  get(): typeof T { return T }
  mixed(x: T): typeof T { return T }
  bare(x: T): T { return x }
}
"#,
        )],
    );
    // `typeof T` reads the class T from the value namespace, never the parameter.
    let mut want = vec![
        "Box.get RETURNS_TYPE T".to_string(),
        "Box.get USES_TYPE T".to_string(),
        "Box.mixed RETURNS_TYPE T".to_string(),
        "Box.mixed USES_TYPE T".to_string(),
    ];
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn python_local_imports_shadow_module_type_vars() {
    let edges = type_edges(
        "Python",
        &[
            ("models.py", "class T: pass\n"),
            (
                "box.py",
                r#"from typing import TypeVar
from models import T as Model
T = TypeVar("T")
def outer():
    from models import T
    def inner(x: T) -> T: ...
def free(x: T) -> T: ...
"#,
            ),
        ],
    );
    // `inner` sees the nearer import; `free` sees the module TypeVar.
    let mut want = control("inner", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn local_namespace_types_named_like_a_parameter_keep_their_edges() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "box.ts",
            r#"namespace types { export class T {} }
export class Box<T> {
  get(x: types.T): types.T { return x }
  bare(x: T): T { return x }
}
"#,
        )],
    );
    // `types.T` names the namespace's class even without an import.
    let mut want = control("Box.get", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn python_pep695_parameters_beat_module_imports() {
    let edges = type_edges(
        "Python",
        &[
            ("models.py", "class T: pass\n"),
            (
                "box.py",
                "from models import T\ndef f[T](x: T) -> T: ...\nclass Box[T]:\n    def get(self) -> T: ...\ndef control(x: T) -> T: ...\n",
            ),
        ],
    );
    // A module-level import is farther than a PEP 695 list; `control` sees the import.
    let mut want = control("control", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn python_function_locals_shadow_module_type_vars() {
    let edges = type_edges(
        "Python",
        &[(
            "box.py",
            r#"from typing import TypeVar
T = TypeVar("T")
def outer(x: T) -> T:
    class T: pass
    def inner(x: T) -> T: ...
    def own[T](x: T) -> T: ...
def free(x: T) -> T: ...
"#,
        )],
    );
    // In outer's body `T` is the local class; outer's own header and `free`
    // see the TypeVar, and `own` its PEP 695 parameter.
    let mut want = control("inner", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn python_nearer_imports_beat_enclosing_type_var_assignments() {
    let edges = type_edges(
        "Python",
        &[
            ("models.py", "class T: pass\n"),
            (
                "box.py",
                r#"from typing import TypeVar
def outer():
    T = TypeVar("T")
    def middle():
        from models import T
        def inner(x: T) -> T: ...
        def own[T](x: T) -> T: ...
    def sibling(x: T) -> T: ...
"#,
            ),
        ],
    );
    // `inner` sees middle's import; `sibling` sees outer's TypeVar and `own`
    // its PEP 695 parameter.
    let mut want = control("inner", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn root_qualified_types_named_like_a_parameter_keep_their_edges() {
    // C++ `::T` names the global class even where `T` is a template parameter.
    let edges = type_edges(
        "C++",
        &[(
            "box.cpp",
            "class T {};\ntemplate <class T> ::T concrete(::T x) { return x; }\ntemplate <class T> T bare(T x) { return x; }\n",
        )],
    );
    let mut want = control("concrete", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
    // Rust `crate::T` names the crate-root struct; a 2018 `::T` names an
    // external crate, so it stays unresolved like the bare parameter.
    let edges = type_edges(
        "Rust",
        &[(
            "lib.rs",
            "pub struct T;\npub fn rooted<T>(x: ::T) -> ::T { x }\npub fn krate<T>(x: crate::T) -> crate::T { x }\npub fn bare<T>(x: T) -> T { x }\n",
        )],
    );
    let mut want = control("krate", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
    // C# `global::T` names the global class.
    let edges = type_edges(
        "C#",
        &[(
            "Box.cs",
            "public class T {}\npublic class Box<T> {\n  public global::T Get(global::T x) { return x; }\n  public T Bare(T x) { return x; }\n}\n",
        )],
    );
    let mut want = control("Box.Get", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn go_receiver_base_type_named_like_its_parameter() {
    let edges = type_edges(
        "Go",
        &[(
            "box.go",
            "package p\n\ntype Box[T any] struct{}\n\nfunc (b Box[Box]) Get() {}\n\nfunc (b Box[Box]) Peek() Box { var z Box; return z }\n\nfunc (b *Box[T]) Put(x T) T { return x }\n",
        )],
    );
    // The receiver's base type is the named type, never the parameter written
    // inside its brackets; `Peek`'s result is that parameter.
    let want: Vec<String> = [
        "Box.Get USES_TYPE Box",
        "Box.Peek USES_TYPE Box",
        "Box.Put USES_TYPE Box",
    ]
    .map(String::from)
    .into();
    assert_eq!(edges, want);
}

#[test]
fn go_receiver_base_type_named_like_its_parameter_in_every_receiver_form() {
    let edges = type_edges(
        "Go",
        &[(
            "pair.go",
            "package p\n\ntype Pair[K comparable, V any] struct{}\n\nfunc (p *Pair[Pair, V]) Ptr() {}\n\nfunc (p (*Pair[Pair, V])) Paren() {}\n\nfunc (Pair[Pair, V]) Unnamed() {}\n\nfunc (p Pair[K, Pair]) Second() Pair { var z Pair; return z }\n\nfunc (p *Pair[K, V]) Control(k K) V { var v V; return v }\n",
        )],
    );
    // Pointer, parenthesized and unnamed receivers, and a parameter in either
    // position: the base is always the named type. `Second`'s result is the
    // parameter, so it gets no RETURNS_TYPE.
    let want: Vec<String> = [
        "Pair.Control USES_TYPE Pair",
        "Pair.Paren USES_TYPE Pair",
        "Pair.Ptr USES_TYPE Pair",
        "Pair.Second USES_TYPE Pair",
        "Pair.Unnamed USES_TYPE Pair",
    ]
    .map(String::from)
    .into();
    assert_eq!(edges, want);
}

#[test]
fn python_every_type_var_form_binds_only_later_declarations() {
    let edges = type_edges(
        "Python",
        &[(
            "m.py",
            r#"import typing
from typing import ParamSpec, TypeVarTuple

class T: pass
class P: pass
class Ts: pass

def early_t(x: T) -> T: ...

@staticmethod
def early_p(x: P) -> P: ...

class Holder:
    def early_ts(self, x: Ts) -> Ts: ...

T = typing.TypeVar("T")
P = ParamSpec("P")
Ts = TypeVarTuple("Ts")

def late_t(x: T) -> T: ...

@staticmethod
def late_p(x: P) -> P: ...

class Later:
    def late_ts(self, x: Ts) -> Ts: ...
"#,
        )],
    );
    // Qualified `typing.TypeVar`, ParamSpec and TypeVarTuple bind from their
    // own statement on, as a bare TypeVar does; a decorated function and a
    // method declared earlier keep their edges to the real class.
    let mut want = control("early_t", "T", "T");
    want.extend(control("early_p", "P", "P"));
    want.extend(control("Holder.early_ts", "Ts", "Ts"));
    want.sort();
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn python_type_vars_bind_only_later_declarations() {
    let edges = type_edges(
        "Python",
        &[(
            "m.py",
            r#"from typing import TypeVar

class T: pass

def concrete(x: T) -> T: ...

T = TypeVar("T")

def generic(x: T) -> T: ...

def outer():
    def early(x: T) -> T: ...
    T = TypeVar("T")
    def late(x: T) -> T: ...

class Box:
    def early(self) -> T: ...
    T = TypeVar("T")
    def late(self) -> T: ...
"#,
        )],
    );
    // An eagerly evaluated annotation names what T is when the declaration
    // runs. `outer.early` and `Box.early` already see the module TypeVar.
    let mut want = control("concrete", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn typescript_variable_annotations_name_the_outer_type() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "a.ts",
            "class T {}\nexport const f: (x: T) => T = <T>(x: T): T => x\nexport const id = <T,>(x: T): T => x\nexport const g = { h: <T,>(x: T): T => x }\n",
        )],
    );
    // The annotation sits before the initializer's parameter list; `id` and
    // `h` use only the parameter.
    let want: Vec<String> = ["f PARAM_TYPE T", "f RETURNS_TYPE T", "f USES_TYPE T"]
        .map(String::from)
        .into();
    assert_eq!(edges, want);
}

#[test]
fn kotlin_parameter_list_skips_annotation_arguments() {
    for (signature, want) in [
        ("fun f(Fallback: Other)", "Fallback: Other"),
        (
            "@Throws(IOException::class) fun f(@Named(\"x\") Fallback: Other)",
            "@Named(\"x\") Fallback: Other",
        ),
        (
            "@field:Inject fun f(a: (Int) -> Unit, b: B)",
            "a: (Int) -> Unit, b: B",
        ),
        ("@Broken(", ""),
    ] {
        assert_eq!(super::parameter_list(signature), want, "{signature}");
    }
    let names = |list| {
        super::kotlin_parameters(list)
            .into_iter()
            .map(|(_, name, ty)| format!("{name}:{ty}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names("@Named(\"x\") Fallback: Other, vararg rest: Int, cb: (Int) -> Unit, last: Last"),
        ["Fallback:Other", "rest:Int", "cb:", "last:Last"]
    );
}

#[test]
fn typescript_only_type_positions_refer_to_types() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "positions.ts",
            r#"type t = number
interface user { id: string }
class Token {}
function f(t: number) { return t + 1 }
function h(user: string) { const t = user; return t }
function control(t: user): t { return 0 }
function nested(arg: { t: string, cb: (user: string) => Token }) {}
function constrained<T extends Token>(arg: T) {}
function cast(value: unknown) { return value as t }
function make() { return new Token() }
function shadow(Token: any) { return new Token() }
function valueQuery(Token: any): typeof Token { return Token }
function outer() { function inner(x: user) { return x } }
const arrow = (t: string, user = t) => user
"#,
        )],
    );
    let mut want = control("control", "user", "t");
    want.extend(
        [
            "cast USES_TYPE t",
            "constrained USES_TYPE Token",
            "make USES_TYPE Token",
            "nested PARAM_TYPE Token",
            "nested USES_TYPE Token",
            "inner PARAM_TYPE user",
            "inner USES_TYPE user",
        ]
        .map(String::from),
    );
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn typescript_mapped_keys_are_local_to_the_index_signature() {
    let got = type_edges(
        "TypeScript",
        &[(
            "mapped.ts",
            r#"
type K = number;
type P = string;
type Keys = "id";
interface Model { id: string }
function f(x: unknown) { return x as { [K in "id"]: string } }
function read(x: { [K in Keys as K]: Model[K] }) {}
function nested(): { [K in Keys]: { [P in K]: [K, P] } } { throw 0 }
function outside(x: K, y: { [K in "id"]: K }): K { return x }
function index(x: { [K: string]: K }) {}
namespace Types { export interface Q {} }
function qualified(x: { [Q in "id"]: Types.Q }) {}
class C {}
function query(x: { [C in "id"]: typeof C }) {}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "index PARAM_TYPE K",
            "index USES_TYPE K",
            "nested RETURNS_TYPE Keys",
            "nested USES_TYPE Keys",
            "outside PARAM_TYPE K",
            "outside RETURNS_TYPE K",
            "outside USES_TYPE K",
            "qualified PARAM_TYPE Q",
            "qualified USES_TYPE Q",
            "query PARAM_TYPE C",
            "query USES_TYPE C",
            "read PARAM_TYPE Keys",
            "read PARAM_TYPE Model",
            "read USES_TYPE Keys",
            "read USES_TYPE Model",
        ]
    );
}

#[test]
fn typescript_body_types_need_a_visible_declaration() {
    let edges = type_edges(
        "TypeScript",
        &[
            ("types.ts", "export class URL {}\nexport class Client {}"),
            (
                "use.ts",
                r#"import { Client } from "./types"
function make() { new URL("https://example.org"); return new Client() }
"#,
            ),
        ],
    );
    assert_eq!(edges, ["make USES_TYPE Client"]);
}

#[test]
fn typescript_anonymous_callbacks_use_the_nearest_owner() {
    let got = type_edges(
        "TypeScript",
        &[(
            "callbacks.ts",
            r#"
interface User {}
interface Other {}
function f(cb = (u: User) => u) {}
function outer() {
    const inner = (arg: Other) => arg;
    return [1].map(n => n as unknown as User);
}
function plain(cb = (User: number) => User) {}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "f USES_TYPE User",
            "inner PARAM_TYPE Other",
            "inner USES_TYPE Other",
            "outer USES_TYPE User"
        ]
    );
}

#[test]
fn typescript_local_classes_are_value_targets() {
    let got = type_edges(
        "TypeScript",
        &[(
            "local.ts",
            r#"
function outer() {
    class Local {}
    function make(): typeof Local { return Local }
    function create() { return new Local() }
    function hidden(Local: any): typeof Local { return new Local() }
}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "create USES_TYPE Local",
            "make RETURNS_TYPE Local",
            "make USES_TYPE Local"
        ]
    );
}

#[test]
fn typescript_callable_timeout_names_the_skipped_relations() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "timeout.ts".into(),
            language: "TypeScript".into(),
            content: format!(
                "class T {{}}\nfunction f(x: T) {{ {} }}",
                "x;\n".repeat(2000)
            )
            .into_bytes(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty());
    inv.scope_timeout = Some((1, "1µs".into()));
    let failures = super::resolve(&inv, &mut |_| {});
    let timeouts: Vec<_> = failures
        .iter()
        .filter(|d| {
            d.effect_on_semantic_completeness
                .contains("TypeScript callable type relations")
        })
        .collect();
    assert_eq!(timeouts.len(), 1, "{failures:?}");
    assert_eq!(timeouts[0].file_path, "timeout.ts");
    assert_eq!(timeouts[0].code, "E_PARSE_TIMEOUT");
    assert!(timeouts[0].detail.contains("1µs"));
}

#[test]
fn typescript_qualified_names_require_their_owner() {
    let got = type_edges(
        "TypeScript",
        &[(
            "qualified.ts",
            r#"
interface User {}
class Token {}
namespace Models { export interface Other {} }
function bad(x: Models.User) { return new holder.Token() }
function good(x: Models.Other) { return x }
"#,
        )],
    );
    assert_eq!(got, ["good PARAM_TYPE Other", "good USES_TYPE Other"]);
}

#[test]
fn typescript_relative_namespace_types_use_the_nearest_owner() {
    let got = type_edges(
        "TypeScript",
        &[(
            "nested.ts",
            r#"
namespace Models { export interface Other {} }
namespace Outer {
  export namespace Models { export interface User {} }
  export function f(x: Models.User) {}
  export namespace Inner {
    export function pass(x: Models.User): Models.User { return x }
    export function hidden(x: Models.Other) {}
  }
}
function root(x: Models.Other) {}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "f PARAM_TYPE User",
            "f USES_TYPE User",
            "pass PARAM_TYPE User",
            "pass RETURNS_TYPE User",
            "pass USES_TYPE User",
            "root PARAM_TYPE Other",
            "root USES_TYPE Other",
        ]
    );
}

#[test]
fn typescript_outer_annotations_distinguish_results() {
    let got = type_edges(
        "TypeScript",
        &[(
            "roles.ts",
            r#"
interface Input {}
interface Output {}
type Transform = (x: Input) => Output;
const f: (x: Input) => Output = x => x;
const g: Transform = x => x;
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "f PARAM_TYPE Input",
            "f RETURNS_TYPE Output",
            "f USES_TYPE Input",
            "f USES_TYPE Output",
            "g USES_TYPE Transform"
        ]
    );
}

#[test]
fn typescript_generic_headers_and_tsx_recovery() {
    let got = type_edges(
        "TypeScript",
        &[
            (
                "generic.ts",
                r#"
type T = number;
interface Constraint {}
function run() {
    return [
        <T extends Constraint>(
            x: T
        ) => x
    ];
}
function outside(x: T): T { return x; }
"#,
            ),
            (
                "view.tsx",
                r#"
interface Props {}
function view(p: Props) { return <div>cats & dogs</div>; }
"#,
            ),
        ],
    );
    assert_eq!(
        got,
        [
            "outside PARAM_TYPE T",
            "outside RETURNS_TYPE T",
            "outside USES_TYPE T",
            "run USES_TYPE Constraint",
            "view PARAM_TYPE Props",
            "view USES_TYPE Props"
        ]
    );
}

#[test]
fn typescript_inline_imports_check_the_module() {
    let got = type_edges(
        "TypeScript",
        &[
            ("types.ts", "export interface Item {}"),
            ("other.ts", "export interface Other {}"),
            (
                "main.ts",
                r#"
function good(x: import("./types").Item): import('./types').Item { return x }
function bad(x: import("./other").Item) {}
"#,
            ),
        ],
    );
    assert_eq!(
        got,
        [
            "good PARAM_TYPE Item",
            "good RETURNS_TYPE Item",
            "good USES_TYPE Item"
        ]
    );
}

#[test]
fn typescript_inline_imports_select_before_name_matching() {
    let mut inv = Inventory {
        full: true,
        files: [
            (
                "types.ts",
                r#"export interface Item {}
export interface Unique {}
export namespace Other { export interface User {} }
export namespace Models {
    export interface User {}
    interface Private {}
    export namespace Inner { export interface Profile {} }
}
namespace Hidden { export interface User {} }"#,
            ),
            ("other.ts", "export interface Item {}"),
            (
                "main.ts",
                r#"
function f(x: unknown) { return x as import("./types").Unique }
function g(x: import("./types").Item) {}
function h(x: unknown) { return x as import("./other").Item }
function nested(x: import("./types").Models.User) {}
function deep(x: import("./types").Models.Inner.Profile) {}
function missing(x: import("./types").Missing.User) {}
function privateType(x: import("./types").Models.Private) {}
function hidden(x: import("./types").Hidden.User) {}
"#,
            ),
        ]
        .into_iter()
        .map(|(path, text)| File {
            path: path.into(),
            language: "TypeScript".into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut got = Vec::new();
    let symbols = || inv.files.iter().flat_map(|f| &f.symbols);
    super::resolve(&inv, &mut |r| {
        if matches!(r.kind.as_str(), "PARAM_TYPE" | "USES_TYPE") {
            let from = symbols().find(|s| s.id == r.from_id).unwrap();
            let to = symbols().find(|s| s.id == r.to_id).unwrap();
            if to.name == "User" {
                assert_eq!(to.start_line, 5, "expected Models.User, not Other.User");
            }
            got.push(format!(
                "{} {} {} {} {}",
                from.name, r.kind, to.file_path, to.name, r.resolution
            ));
        }
    });
    got.sort();
    assert_eq!(
        got,
        [
            "deep PARAM_TYPE types.ts Profile import_resolved",
            "deep USES_TYPE types.ts Profile import_resolved",
            "f USES_TYPE types.ts Unique import_resolved",
            "g PARAM_TYPE types.ts Item import_resolved",
            "g USES_TYPE types.ts Item import_resolved",
            "h USES_TYPE other.ts Item import_resolved",
            "nested PARAM_TYPE types.ts User import_resolved",
            "nested USES_TYPE types.ts User import_resolved",
        ]
    );
}

#[test]
fn typescript_module_values_shadow_only_value_references() {
    let got = type_edges(
        "TypeScript",
        &[(
            "values.ts",
            r#"
type Token = number;
const Token = Date;
function make() { return new Token(); }
function inspect(x: typeof Token) {}
function annotated(x: Token) {}
export class Real {}
function build() { return new Real(); }
export enum Status { Ready }
function state(x: typeof Status) {}
function hidden(Real: any) { return new Real(); }
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "annotated PARAM_TYPE Token",
            "annotated USES_TYPE Token",
            "build USES_TYPE Real",
            "state PARAM_TYPE Status",
            "state USES_TYPE Status",
        ]
    );
}

#[test]
fn typescript_value_references_keep_the_class_initializer() {
    let got = type_edges(
        "TypeScript",
        &[(
            "values.ts",
            r#"
const Token = class Token {};
function f(x: typeof Token) {}
function make() { return new Token(); }
function hidden(Token: any, x: typeof Token) { return new Token(); }
const Alias = (class Actual { static run() {} });
function member(x: typeof Alias.run) {}
const { name } = class Other {};
function destructured(x: typeof name) {}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "f PARAM_TYPE Token",
            "f USES_TYPE Token",
            "make USES_TYPE Token",
            "member PARAM_TYPE Actual",
            "member USES_TYPE Actual",
        ]
    );
}

#[test]
fn typescript_import_and_inline_type_share_the_declaration_file() {
    for (spec, path) in [
        ("./ambient", "ambient.d.ts"),
        ("./x.js", "x.d.ts"),
        ("./dir", "dir/index.d.ts"),
        ("./esm.mjs", "esm.d.mts"),
        ("./modern", "modern.d.mts"),
        ("./common.cjs", "common.d.cts"),
    ] {
        let main = format!(
            r#"import {{ Api }} from "{spec}";
function use(x: import("{spec}").Api) {{}}"#
        );
        let mut inv = crate::inventory::fixture_bytes(&[
            ("main.ts", main.as_bytes()),
            (path, b"export declare class Api {}"),
        ]);
        inv.full = true;
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut got = Vec::new();
        let mut collect = |r: Relation| {
            if matches!(r.kind.as_str(), "IMPORTS" | "USES_TYPE" | "PARAM_TYPE") {
                assert_eq!(r.resolution, "import_resolved", "{spec} {}", r.kind);
                got.push((r.kind, r.to_id));
            }
        };
        let modules = super::modules::Modules::new(&inv);
        let importer = inv.files.iter().find(|f| f.path == "main.ts").unwrap();
        super::imports::scan(importer, &main, &modules, &mut collect);
        super::resolve(&inv, &mut collect);
        got.sort();
        let api = format!("{}:TypeScript:{path}:class:Api", inv.key);
        assert_eq!(
            got,
            [
                ("IMPORTS".into(), format!("{}:file:{path}", inv.key)),
                ("PARAM_TYPE".into(), api.clone()),
                ("USES_TYPE".into(), api),
            ],
            "{spec}"
        );
    }
}

#[test]
fn typescript_inline_imports_require_a_unique_star_export() {
    let got = type_edges(
        "TypeScript",
        &[
            (
                "a.ts",
                "export class Unique {} export class Clash {} export default class Named {}",
            ),
            ("b.ts", "export class Clash {}"),
            ("barrel.ts", r#"export * from "./a"; export * from "./b";"#),
            (
                "main.ts",
                r#"
function unique(x: import("./barrel").Unique) {}
function ambiguous(x: import("./barrel").Clash) {}
function blocked(x: import("./barrel").default) {}
function direct(x: import("./a").default) {}
"#,
            ),
        ],
    );
    assert_eq!(
        got,
        [
            "direct PARAM_TYPE Named",
            "direct USES_TYPE Named",
            "unique PARAM_TYPE Unique",
            "unique USES_TYPE Unique",
        ]
    );
}

#[test]
fn typescript_type_queries_keep_the_class_owner() {
    let got = type_edges(
        "TypeScript",
        &[
            ("remote.ts", "export class Remote { static handle() {} }"),
            (
                "query.ts",
                r#"
import { Remote } from "./remote";
import * as lib from "./remote";
class Service { static handle() {} }
type handle = string;
function query(cb: typeof Service.handle): typeof Service.handle { return cb }
function shadow(Service: any, cb: typeof Service.handle) {}
function imported(cb: typeof Remote.handle) {}
function viaNamespace(cb: typeof lib.Remote.handle) {}
function outer() {
    class Local { static handle() {} }
    function inner(cb: typeof Local.handle) {}
}
function construct() { return new Service.handle() }
"#,
            ),
        ],
    );
    assert_eq!(
        got,
        [
            "imported PARAM_TYPE Remote",
            "imported USES_TYPE Remote",
            "inner PARAM_TYPE Local",
            "inner USES_TYPE Local",
            "query PARAM_TYPE Service",
            "query RETURNS_TYPE Service",
            "query USES_TYPE Service",
            "viaNamespace PARAM_TYPE Remote",
            "viaNamespace USES_TYPE Remote",
        ]
    );
}

#[test]
fn typescript_imports_follow_only_public_bindings() {
    let got = type_edges(
        "TypeScript",
        &[
            (
                "remote.ts",
                r#"
class Remote { static handle() {} }
class Hidden { static handle() {} }
class Defaulted { static handle() {} }
export { Remote, Hidden as Public };
export default Defaulted;
"#,
            ),
            (
                "direct.ts",
                r#"
export default class Named { static handle() {} }
export namespace Open { interface Private {} }
class Internal { static handle() {} }
export { Internal as External };
"#,
            ),
            ("direct.d.ts", "export declare class Internal {}"),
            (
                "ambient.d.ts",
                r#"
export declare class Api { static handle(): void; }
export declare namespace Models {
    interface User {}
    namespace Nested { interface Profile {} }
}
"#,
            ),
            (
                "main.ts",
                r#"
import Def, { Remote, Public } from "./remote";
import * as lib from "./remote";
import * as direct from "./direct";
import NamedDefault from "./direct";
import { Api } from "./ambient";
function listed(cb: typeof Remote.handle) {}
function namespaceQuery(cb: typeof lib.Remote) {}
function aliased(cb: typeof Public.handle) {}
function localDefault(cb: typeof Def.handle) {}
function namedDefault(cb: typeof NamedDefault.handle) {}
function ambient(cb: typeof Api.handle) {}
function nested(x: import("./ambient").Models.User) {}
function deep(x: import("./ambient").Models.Nested.Profile) {}
function leaked(cb: typeof lib.Hidden) {}
function localLeak(cb: typeof lib.Defaulted) {}
function defaultLeak(cb: typeof direct.Named) {}
function hidden(x: import("./direct").Open.Private) {}
function leakedInline(x: import("./direct").Internal) {}
function keptInline(x: import("./direct").External) {}
"#,
            ),
        ],
    );
    let mut want = Vec::new();
    for (function, target) in [
        ("listed", "Remote"),
        ("namespaceQuery", "Remote"),
        ("aliased", "Hidden"),
        ("localDefault", "Defaulted"),
        ("namedDefault", "Named"),
        ("ambient", "Api"),
        ("nested", "User"),
        ("deep", "Profile"),
        ("keptInline", "Internal"),
    ] {
        want.push(format!("{function} PARAM_TYPE {target}"));
        want.push(format!("{function} USES_TYPE {target}"));
    }
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn typescript_infer_binds_only_in_its_consequence() {
    let got = type_edges(
        "TypeScript",
        &[(
            "infer.ts",
            r#"
type T = number;
type V = string;
interface Bound {}
function inferred(x: unknown) { return x as (unknown extends infer T ? T : never); }
function constrained(x: unknown) { return x as (unknown extends infer T extends Bound ? T : never); }
function otherwise(x: unknown) { return x as (unknown extends infer T ? T : T); }
function outside(x: T): T { return x; }
function nestedInfer(x: unknown) { return x as (unknown extends infer T ? (T extends infer V ? V : T) : never); }
function nestedElse(x: unknown) { return x as (unknown extends infer T ? (T extends infer V ? V : V) : never); }
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "constrained USES_TYPE Bound",
            "nestedElse USES_TYPE V",
            "otherwise USES_TYPE T",
            "outside PARAM_TYPE T",
            "outside RETURNS_TYPE T",
            "outside USES_TYPE T",
        ]
    );
}

#[test]
fn typescript_export_timeout_names_the_exporter() {
    // Keep the consumer small enough to parse. Only the exporting file
    // should exceed the scope budget during the lazy export lookup.
    let mut inv = Inventory {
        full: true,
        files: vec![
            File {
                path: "main.ts".into(),
                language: "TypeScript".into(),
                content: br#"function f(x: import("./slow").Ns.User) {}"#.to_vec(),
                ..Default::default()
            },
            File {
                path: "slow.ts".into(),
                language: "TypeScript".into(),
                content: format!(
                    "export namespace Ns {{ export interface User {{}} }}\n{}",
                    ";\n".repeat(30000)
                )
                .into_bytes(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    inv.scope_timeout = Some((1000, "1ms".into()));
    let failures = super::resolve(&inv, &mut |_| {});
    let timeouts: Vec<_> = failures
        .iter()
        .filter(|d| {
            d.effect_on_semantic_completeness
                .contains("TypeScript exported type paths")
        })
        .collect();
    assert_eq!(timeouts.len(), 1, "{failures:?}");
    assert_eq!(timeouts[0].file_path, "slow.ts");
    assert_eq!(timeouts[0].code, "E_PARSE_TIMEOUT");
    assert!(timeouts[0].detail.contains("1ms"));
}
