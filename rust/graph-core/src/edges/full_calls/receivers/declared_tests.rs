//! Parse real source before resolution so the tests exercise compound IDs,
//! emitted field signatures and C++ declaration/definition mapping.
use super::*;

fn check(language: &str, sources: &[(&str, &str)], expected: &[(&str, &str)]) {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: language.into(),
            content: text.into(),
            ..Default::default()
        })
        .collect();
    let mut inv = Inventory {
        files,
        full: true,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s.qualified_name.as_str()))
        .collect::<HashMap<_, _>>();
    let mut edges = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            edges.push((
                symbols.get(r.from_id.as_str()).copied().unwrap_or(""),
                symbols.get(r.to_id.as_str()).copied().unwrap_or(""),
                r.resolution,
            ));
        }
    });
    for &(from, target) in expected {
        let actual = edges
            .iter()
            .filter(|(f, to, _)| *f == from && to.rsplit('.').next() == target.rsplit('.').next())
            .map(|(_, to, r)| (*to, r.as_str()))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            actual,
            [(target, "type_inferred")].into_iter().collect(),
            "{language} {from}: {edges:?}"
        );
    }
    assert!(
        !edges
            .iter()
            .any(|(f, t, _)| f.ends_with("unknown") && t.ends_with("hit")),
        "{edges:?}"
    );
}

#[test]
fn java_fields_and_enum_constants() {
    check(
        "Java",
        &[(
            "Demo.java",
            r#"
class Worker {
 void hit(){}
}
class Wrong { void hit(){} }
enum Mode { READY, SLEEP; void hit(){} }
class Job {
 private final Worker worker = new Worker();
 void inside(){ worker.hit(); }
 void inside2(){ this.worker.hit(); }
 void run(Job job){ job.worker.hit(); }
 void unknown(Worker worker, Object x){ x.worker.hit(); Mode.MISSING.hit(); }
 void viaEnum(){ Mode.READY.hit(); }
 Worker build(){ return new Worker(); }
 void viaReturn(){ build().hit(); }
}
"#,
        )],
        &[
            ("Job.inside", "Worker.hit"),
            ("Job.inside2", "Worker.hit"),
            ("Job.run", "Worker.hit"),
            ("Job.viaEnum", "Mode.hit"),
            ("Job.viaReturn", "Worker.hit"),
        ],
    );
}

#[test]
fn rust_fields_and_constructors() {
    check(
        "Rust",
        &[(
            "demo.rs",
            r#"
struct Worker {}
impl Worker {
 fn hit(&self){}
 fn new() -> Self { Self {} }
}
struct Wrong {}
impl Wrong { fn hit(&self){} }
struct Job { worker: Worker }
impl Job {
 fn inside(&self){ self.worker.hit(); }
 fn run(&self, job: &Job){ job.worker.hit(); }
 fn literal(&self){ Worker {}.hit(); }
 fn ctor(&self){ Worker::new().hit(); }
 fn local(&self){ let x = Worker::new(); x.hit(); }
}
fn unknown(){ missing().hit(); }
"#,
        )],
        &[
            ("Job.inside", "Worker.hit"),
            ("Job.run", "Worker.hit"),
            ("Job.literal", "Worker.hit"),
            ("Job.ctor", "Worker.hit"),
            ("Job.local", "Worker.hit"),
        ],
    );
}

#[test]
fn cpp_references_and_out_of_line_members() {
    check(
        "C++",
        &[(
            "demo.cpp",
            r#"
class Worker { public: void hit(); };
void Worker::hit(){}
class Wrong { public: void hit(){} };
class Job {
 Worker worker;
 public:
 void inside();
 void run(const Worker& item) { item.hit(); }
 void nested(Job& job) { job.worker.hit(); }
};
void Job::inside(){ this->worker.hit(); }
Worker& make() { static Worker w; return w; }
void returned(){ make().hit(); }
"#,
        )],
        &[
            ("Job.run", "hit"),
            ("Job.nested", "hit"),
            ("inside", "hit"),
            ("returned", "hit"),
        ],
    );
}

#[test]
fn objective_c_typed_message_receivers() {
    check(
        "Objective-C",
        &[(
            "demo.m",
            r#"
@interface Worker : NSObject
- (void)hit;
@end
@implementation Worker
- (void)hit {}
@end
@implementation Wrong
- (void)hit {}
@end
@interface Job : NSObject
@property (nonatomic, strong) Worker *worker;
@end
@implementation Job
- (void)run:(Worker *)worker { [worker hit]; }
- (void)inside { Worker *x = [Worker new]; [x hit]; }
- (void)property { [self.worker hit]; }
@end
"#,
        )],
        &[
            ("Job.run", "Worker.hit"),
            ("Job.inside", "Worker.hit"),
            ("Job.property", "Worker.hit"),
        ],
    );
}

#[test]
fn csharp_generic_and_base() {
    check(
        "C#",
        &[(
            "demo.cs",
            r#"
class Worker<T> { public void Hit(){} }
class Wrong { public void Hit(){} }
class Parent { public void Hit(){} }
class Job : Parent {
 private Worker<int> worker;
 void Inside() { worker.Hit(); }
 void Nested(Job job) { job.worker.Hit(); }
 void Generic() { new Worker<int>().Hit(); }
 void ParentCall() { base.Hit(); }
}
"#,
        )],
        &[
            ("Job.Inside", "Worker.Hit"),
            ("Job.Nested", "Worker.Hit"),
            ("Job.Generic", "Worker.Hit"),
            ("Job.ParentCall", "Parent.Hit"),
        ],
    );
}

#[test]
fn php_annotations_nullsafe_trait_and_late_static() {
    check(
        "PHP",
        &[(
            "demo.php",
            r#"
<?php
class Worker {
 function hit(){}
 static function make(){ return new static(); }
}
class Wrong { function hit(){} }
trait Actions { function start(){} }
class Job {
 use Actions;
 /** @var Worker */
 private $worker;
 function inside(){ $this->worker->hit(); }
 function guarded(){ $this->worker?->hit(); }
 /** @param Worker $item */
 function run($item){ $item->hit(); }
 function maybe(?Worker $item){ $item?->hit(); }
 function mix(){ $this->start(); }
 function create(){ Worker::make()->hit(); }
}
"#,
        )],
        &[
            ("Job.inside", "Worker.hit"),
            ("Job.run", "Worker.hit"),
            ("Job.maybe", "Worker.hit"),
            ("Job.guarded", "Worker.hit"),
            ("Job.mix", "Actions.start"),
            ("Job.create", "Worker.hit"),
        ],
    );
}

#[test]
fn kotlin_super() {
    check(
        "Kotlin",
        &[(
            "demo.kt",
            r#"
open class Parent {
 open fun hit(){}
}
class Wrong {
 fun hit(){}
}
class Job: Parent() {
 override fun hit(){ super.hit() }
}
"#,
        )],
        &[("Job.hit", "Parent.hit")],
    );
}

#[test]
fn python_inherited_initializer() {
    check(
        "Python",
        &[(
            "demo.py",
            r#"
class Worker:
    def hit(self): pass
class Wrong:
    def hit(self): pass
class Parent:
    def __init__(self):
        self.worker = Worker()
class Job(Parent):
    def run(self):
        self.worker.hit()
def make():
    Job()
class Other(Parent):
    def __init__(self): pass
    def unknown(self): self.worker.hit()
"#,
        )],
        &[("Job.run", "Worker.hit"), ("make", "Parent.__init__")],
    );
}

#[test]
fn javascript_imported_singleton_and_this_alias() {
    check(
        "JavaScript",
        &[
            (
                "api.js",
                r#"
export class Worker { hit(){} }
export class Wrong { hit(){} }
export const singleton = new Worker();
"#,
            ),
            (
                "demo.js",
                r#"
import {singleton} from './api';
function run(){ singleton.hit(); }
class Job {
 hit(){}
 inside(){ const that = this; that.hit(); }
}
"#,
            ),
        ],
        &[("run", "Worker.hit"), ("Job.inside", "Job.hit")],
    );
}

#[test]
fn python_imported_singleton() {
    check(
        "Python",
        &[
            (
                "api.py",
                r#"
class Client:
    def call(self): pass
class Decoy:
    def call(self): pass
client = Client()
"#,
            ),
            (
                "use.py",
                r#"
from api import client
def use():
    client.call()
"#,
            ),
        ],
        &[("use", "Client.call")],
    );
}

#[test]
fn unknown_rust_return_does_not_guess_a_unique_method() {
    check(
        "Rust",
        &[(
            "lib.rs",
            "struct Decoy;\nimpl Decoy {fn hit(&self){}}\nfn unknown(){ missing().hit(); }",
        )],
        &[],
    );
}

#[test]
fn cpp_extern_singleton_uses_the_declared_type() {
    check("C++",&[
        ("api.cpp","class Worker { public: void hit(){} };\nclass Wrong { public: void hit(){} };\nWorker singleton;"),
        ("use.cpp","extern Worker singleton;\nvoid use() {singleton.hit();}")
    ],&[("use","Worker.hit")]);
}
