//! Select binding stages once per source view. Independent reductions run
//! concurrently and are drained in publication order.
use super::{
    blood, edge_source, imports, markdown, modules::Modules, scip, shared_lines, solidity, verilog,
};
use crate::{
    model::{Diagnostic, File, Inventory, Relation, Symbol},
    next,
    syntax::{self, registrations::Registered},
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::{self, Receiver};
use std::thread;

type Pass = fn(&Inventory, &mut dyn FnMut(Relation));

// This order is observable. Several dialects may nominate the same pass,
// but the coordinator always invokes that pass exactly once.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stage {
    Gradle,
    Legacy,
    Dotnet,
    Scripts,
    Matlab,
    Verilog,
    Solidity,
    Blood,
    Markdown,
}

impl Stage {
    fn run(self) -> Pass {
        match self {
            Self::Gradle => crate::gradle::resolve,
            Self::Legacy => crate::legacy::resolve,
            Self::Dotnet => crate::dotnet::resolve,
            Self::Scripts => crate::fallback::scripts::resolve,
            Self::Matlab => crate::matlab::resolve,
            Self::Verilog => verilog::resolve,
            Self::Solidity => solidity::resolve,
            Self::Blood => blood::resolve,
            Self::Markdown => markdown::resolve,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) enum Extent {
    #[default]
    Lines,
    Bytes,
    Members,
    StaticBlocks,
    Tasks,
}

#[derive(Clone, Copy, Default)]
pub(super) enum Receivers {
    #[default]
    Normal,
    NativeAndShared,
    MaskedDirect,
    Messages,
}

/// Exclusive file passes consume their input before shared call matching.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum FilePass {
    #[default]
    Shared,
    ProjectOnly,
    Pascal,
    Apex,
    PowerShell,
    Template,
    TemplateImports,
    Sql,
    FSharp,
    ObjCpp,
    Native,
    Go,
    Erlang,
    Haskell,
    Ocaml,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Script {
    #[default]
    None,
    Dynamic,
    Typed,
    Component,
    Vue,
}

impl Script {
    pub(super) fn standalone(self) -> bool {
        matches!(self, Self::Dynamic | Self::Typed)
    }
    pub(super) fn component(self) -> bool {
        matches!(self, Self::Component | Self::Vue)
    }
}

// Select the lexical view to read before the common name/target matcher.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Names {
    #[default]
    Ordinary,
    Python,
    Scala,
    Namespaced,
    Dart,
    Julia,
    Zig,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Recursion {
    #[default]
    Disabled,
    Direct,
    C,
    Generic,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sibling {
    #[default]
    None,
    Package,
    Directory,
}

type Mask = fn(&super::Calls<'_>, &str, usize) -> Option<String>;
// A spelling can borrow the call block or an offset-preserving masked view.
// Keep the optional backing store live through the last candidate lookup.
type Augment = for<'a> fn(&'a str, &'a mut String, &mut std::collections::BTreeMap<&'a str, bool>);

// A family can prove a whole group of bare invocations, including calls
// between distinct overloads with the same spelling. Offsets are block-local.
pub(super) type FixedCalls =
    for<'a> fn(&File, &Symbol, &str, &str, &[&'a Symbol]) -> Option<Vec<(&'a Symbol, usize)>>;

/// Family decisions are resolved once per source view. Files without an
/// override inherit the ordinary line-based, executable declaration scan.
#[derive(Clone, Copy, Default)]
pub(super) struct Rules {
    project: Option<Stage>,
    pub(super) file_scope: Option<&'static str>,
    pub(super) extent: Extent,
    pub(super) routes: bool,
    pub(super) receivers: Receivers,
    pub(super) pass: FilePass,
    pub(super) script: Script,
    pub(super) names: Names,
    pub(super) methods: bool,
    pub(super) mask: Option<Mask>,
    pub(super) augment: Option<Augment>,
    pub(super) extensions: bool,
    pub(super) java_receivers: bool,
    pub(super) fixed_calls: Option<FixedCalls>,
    pub(super) literal_overloads: Option<super::overloads::Policy>,
    pub(super) forwarded: Option<super::overloads::Parameter>,
    pub(super) recursion: Recursion,
    pub(super) sibling: Sibling,
    pub(super) stubs: Option<fn() -> &'static crate::next::pattern::Regex>,
    pub(super) candidate: Option<fn(&super::Calls<'_>, &Symbol) -> bool>,
}

impl Rules {
    fn project(stage: Stage) -> Self {
        Self {
            project: Some(stage),
            ..Self::default()
        }
    }
}

mod families {
    use super::{Extent, FilePass, Names, Receivers, Recursion, Rules, Script, Sibling, Stage};
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
    pub(super) use dotnet::candidate as constructor_candidate;
    pub(super) use javascript::{candidate as typescript_candidate, stubs as script_stubs};
    pub(in crate::edges) use javascript::{js_import_extension, js_importer};
    pub(super) use python::mask as python_mask;
    pub(super) use python::stubs as python_stubs;
    pub(super) use ruby::{augment as ruby_augment, mask as ruby_mask};
    pub(in crate::edges) use rust::generic_sites;
    pub(super) use rust::{augment as rust_augment, mask as rust_mask};
    pub(super) use shell::augment as shell_augment;
    pub(in crate::edges) use swift::swift_labels;
    pub(super) use zig::mask as zig_mask;
}

#[path = "adapter.rs"]
mod adapter;

pub(super) fn policy(language: &str) -> (bool, Rules) {
    match next::backend(language) {
        Some(backend) => (backend.scans, families::rules(language)),
        None => adapter::policy(language),
    }
}

pub(super) fn rules(language: &str) -> Rules {
    policy(language).1
}

pub(super) use families::{generic_sites, js_import_extension, js_importer, swift_labels};

// Keep the same inventory order for publication and dependency stamps.
// The first contributor owns the group's single, ordered relation fragment.
pub(crate) struct Project {
    pub(crate) stage: Stage,
    pub(crate) members: Vec<usize>,
}

impl Project {
    fn run(&self, inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
        let run = self.stage.run();
        let Some(&index) = self.members.first() else {
            return run(inv, emit);
        };
        let anchor = &inv.files[index];
        let mut slot = crate::incremental::rows(anchor, 5);
        if !crate::incremental::replay(anchor, &mut slot, emit) {
            run(inv, &mut |r| {
                crate::incremental::capture(&mut slot, emit, r)
            });
        }
    }
}

pub(crate) fn passes(inv: &Inventory) -> Vec<Project> {
    let mut languages = HashMap::new();
    let mut stages = BTreeMap::<Stage, Vec<usize>>::new();
    for (i, f) in inv.files.iter().enumerate() {
        let project = *languages
            .entry(f.language.as_str())
            .or_insert_with(|| rules(&f.language).project);
        // Gradle selects build files by path. Never give two resolvers
        // the same anchor, even for an unusual embedded script dialect.
        if crate::gradle::build(&f.path) {
            let members = stages.entry(Stage::Gradle).or_default();
            if !f.skip && project.is_none() {
                members.push(i);
            }
        }
        if let Some(stage) = project {
            if stage != Stage::Markdown || inv.full {
                let members = stages.entry(stage).or_default();
                if !f.skip {
                    members.push(i);
                }
            }
        }
    }
    stages
        .into_iter()
        .map(|(stage, members)| Project { stage, members })
        .collect()
}

fn independent(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let passes = passes(inv);
    for batch in passes.chunks(inv.workers.max(1)) {
        if batch.len() == 1 {
            batch[0].run(inv, emit);
            continue;
        }
        thread::scope(|scope| {
            // A channel for each producer prevents a later pass filling a
            // common queue while the writer is waiting on an earlier pass.
            let mut readers = Vec::new();
            for project in &batch[1..] {
                let (tx, rx) = mpsc::sync_channel(8);
                readers.push(rx);
                scope.spawn(move || {
                    project.run(inv, &mut |row| {
                        // The receiver can disappear only if the consumer unwinds.
                        let _ = tx.send(row);
                    })
                });
            }
            batch[0].run(inv, emit);
            for rows in readers {
                rows.into_iter().for_each(&mut *emit);
            }
        });
    }
}

/// File-local inputs whose computation does not consult import or flow state.
/// A worker hands off one slot per active, unsplit file. A validated replay
/// has no import or scope work. Split script views use the ordinary
/// paired, in-order binding path with their own source and declaration lists.
pub(super) struct View {
    pub(super) starts: Vec<usize>,
    pub(super) shared: HashSet<usize>,
    pub(super) filtered: Option<String>,
    pub(super) receivers: Option<Vec<u8>>,
    pub(super) bodies: HashMap<usize, super::flows::Body>,
}

impl View {
    fn prepare(f: &File, full: bool) -> Option<Self> {
        if f.skip || f.svelte_module.is_some() || (!full && !next::scans(&f.language)) {
            return None;
        }
        let source = edge_source(f);
        let mut view = Self {
            starts: std::iter::once(0)
                .chain(source.match_indices('\n').map(|(i, _)| i + 1))
                .collect(),
            shared: shared_lines(&f.symbols),
            filtered: syntax::call_sites::filtered(f, &source),
            receivers: if full {
                syntax::receiver_code::read(f)
            } else {
                None
            },
            bodies: HashMap::new(),
        };
        if full {
            // Bound overlapping nested bodies independently of the file limit.
            // Each worker has a rendezvous channel and owns one slot at a time.
            let mut remaining = 512 * 1024usize;
            let rules = rules(&f.language);
            for (i, symbol) in f.symbols.iter().enumerate() {
                if remaining == 0 || view.bodies.len() >= 2048 {
                    break;
                }
                if rules.file_scope == Some(symbol.kind.as_str())
                    || super::is_type(symbol)
                    || symbol.kind == "module"
                    || symbol.kind == "class"
                {
                    continue;
                }
                let swift = f.language == "Swift" && super::swift_span(symbol, source.len());
                let Some(range) = super::body_range(
                    symbol,
                    rules,
                    view.shared.contains(&i),
                    &view.starts,
                    source.len(),
                    swift,
                    false,
                ) else {
                    continue;
                };
                if range.len() > remaining || source.get(range.clone()).is_none() {
                    continue;
                }
                let Some(block) = view
                    .filtered
                    .as_deref()
                    .and_then(|v| v.get(range.clone()))
                    .or_else(|| source.get(range))
                else {
                    continue;
                };
                remaining -= block.len();
                if block.contains('(') {
                    view.bodies
                        .insert(i, super::flows::Body::prepare(symbol, block));
                }
            }
        }
        Some(view)
    }
}

// Binding targets borrow the inventory, never worker scratch buffers.
// A worker owns at most one unpublished file. The ordered writer retains
// import specs for evidence and for the eager-vs-deferred precedence rule.
#[derive(Default)]
pub(super) struct Slot<'a> {
    pub(super) view: Option<View>,
    pub(super) imports: Option<(imports::Bindings<'a>, imports::ImportSpecs)>,
}

impl<'a> Slot<'a> {
    // Both ends consult the same immutable decision after late invalidation.
    fn queued(file: &File) -> bool {
        !file.skip && file.svelte_module.is_none() && !crate::incremental::reused(file)
    }

    fn resolve(file: &'a File, full: bool, modules: &Modules<'a>, prebound: bool) -> Self {
        let pass = rules(&file.language).pass;
        if matches!(
            pass,
            FilePass::ProjectOnly
                | FilePass::Pascal
                | FilePass::PowerShell
                | FilePass::Apex
                | FilePass::Template
        ) {
            return Self::default();
        }
        let imports = (!prebound && pass != FilePass::TemplateImports)
            .then(|| imports::declarations(file, &edge_source(file), modules, true));
        Self {
            view: View::prepare(file, full),
            imports,
        }
    }
}

pub(super) struct Plan<'a> {
    readers: Vec<Receiver<Slot<'a>>>,
}

impl<'a> Plan<'a> {
    pub(super) fn new<'scope, 'env: 'scope>(
        scope: &'scope thread::Scope<'scope, 'env>,
        inv: &'a Inventory,
        modules: &'env Modules<'a>,
        prebound: impl Fn(&File) -> bool,
    ) -> Self
    where
        'a: 'env,
    {
        let workers = inv
            .workers
            .saturating_sub(1)
            .min(inv.files.len().saturating_sub(1));
        let mut readers = Vec::new();
        for start in 0..workers {
            let (tx, rx) = mpsc::sync_channel(0);
            readers.push(rx);
            // The owner can remove prepared entries while these workers run.
            // Capture just the admission bits, not the mutable indexes.
            let stripe = move || {
                inv.files
                    .iter()
                    .skip(start)
                    .step_by(workers)
                    .filter(|f| Slot::queued(f))
            };
            let done: Vec<_> = stripe().map(&prebound).collect();
            if done.is_empty() {
                continue;
            }
            scope.spawn(move || {
                for (file, bound) in stripe().zip(done) {
                    if tx
                        .send(Slot::resolve(file, inv.full, modules, bound))
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
        Self { readers }
    }

    pub(super) fn policy(&self, language: &str) -> (bool, Rules) {
        policy(language)
    }

    pub(super) fn indexed(&self, f: &File, full: bool) -> bool {
        let (scan, rules) = self.policy(&f.language);
        scan || full && matches!(rules.receivers, Receivers::NativeAndShared)
    }

    pub(super) fn take(&self, ordinal: usize, file: &File) -> Slot<'a> {
        if self.readers.is_empty() || !Slot::queued(file) {
            return Slot::default();
        }
        // A missing projection takes the same serial path as a single
        // worker. The thread scope still propagates worker panics on join.
        self.readers[ordinal % self.readers.len()]
            .recv()
            .unwrap_or_default()
    }
}

pub(crate) fn resolve<'a>(
    inv: &'a Inventory,
    modules: &Modules<'a>,
    emit: &mut dyn FnMut(Relation),
    routes: Registered,
    rust: super::rust_world::Parsed,
    sites: Option<&scip::Sink<'_>>,
) -> Vec<Diagnostic> {
    independent(inv, emit);
    thread::scope(|scope| {
        super::bind_workspace(
            inv,
            modules,
            emit,
            &routes.masks,
            &routes.handled,
            sites,
            rust,
            scope,
        )
    })
}

#[cfg(test)]
mod literal_overloads {
    use super::{families, syntax, File};
    use crate::edges::overloads::select;

    // Invoke the registered family policy directly so these tests are
    // independent of the process-wide ENTIRE_GRAPH_NEXT selection.
    fn assert_targets(
        path: &str,
        language: &str,
        source: &str,
        callee: &str,
        cases: &[(&str, Option<usize>)],
    ) {
        let rules = families::rules(language);
        let policy = rules.literal_overloads.unwrap();
        let file = File {
            path: path.into(),
            language: language.into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        };
        let parsed = syntax::parse(path, language, &file.content);
        let symbols = crate::symbols::records("local/test", &file, parsed.entities);
        for &(name, expected) in cases {
            let caller = symbols.iter().find(|s| s.name == name).unwrap();
            let candidates = symbols.iter().filter(|s| s.name == callee);
            let actual = select(policy, rules.forwarded, &file, caller, callee, candidates);
            assert_eq!(actual.map(|s| s.target.start_line), expected, "{name}");
        }
    }

    fn check(path: &str, language: &str, source: &str) {
        assert_targets(
            path,
            language,
            source,
            "rate",
            &[
                ("pickup", Some(1)),
                ("deliver", Some(2)),
                // One target would misrepresent a caller using both overloads.
                ("mixed", None),
                ("unknown", None),
            ],
        );
    }

    #[test]
    fn csharp_strings() {
        assert_targets(
            "Over.cs",
            "C#",
            r#"class OverC {
    void Run(string s) {}
    void Run(int x, int y) {}
    void C1() { Run("x"); }
    void C2() { Run(1, 2); }
    void Escaped() { Run("x\n"); }
    void Template(int n) { Run($"x{n}"); }
    void Mixed() { Run("x"); Run(1, 2); }
}"#,
            "Run",
            &[
                ("C1", Some(2)),
                ("C2", Some(3)),
                ("Escaped", None),
                ("Template", None),
                ("Mixed", None),
            ],
        );
    }

    #[test]
    fn kotlin_strings() {
        assert_targets(
            "Over.kt",
            "Kotlin",
            r#"class OverK {
    fun run(s: String) {}
    fun run(x: Int, y: Int) {}
    fun c1() { run("x") }
    fun c2() { run(1, 2) }
    fun escaped() { run("x\n") }
    fun template(n: Int) { run("x$n") }
    fun mixed() { run("x"); run(1, 2) }
}"#,
            "run",
            &[
                ("c1", Some(2)),
                ("c2", Some(3)),
                ("escaped", None),
                ("template", None),
                ("mixed", None),
            ],
        );
    }

    #[test]
    fn swift() {
        check(
            "Probe.swift",
            "Swift",
            "func rate(_ value: Int) -> Int { return 1 }
func rate(_ value: Double) -> Int { return 2 }
func pickup() -> Int { return rate(1) }
func deliver() -> Int { return rate(1.5) }
func mixed() -> Int { return rate(1) + rate(1.5) }
func unknown(_ n: Int) -> Int { return rate(n + 1) }",
        );
    }

    #[test]
    fn kotlin() {
        check(
            "Probe.kt",
            "Kotlin",
            "fun rate(value: Int): Int { return 1 }
fun rate(value: Double): Int { return 2 }
fun pickup(): Int { return rate(1) }
fun deliver(): Int { return rate(1.5) }
fun mixed(): Int { return rate(1) + rate(1.5) }
fun unknown(n: Int): Int { return rate(n) }",
        );
    }

    #[test]
    fn csharp() {
        check(
            "Probe.cs",
            "C#",
            "class Probe { static int rate(int value) { return 1; }
static int rate(double value) { return 2; }
static int pickup() { return rate(1); }
static int deliver() { return rate(1.5); }
static int mixed() { return rate(1) + rate(1.5); }
static int unknown(int n) { return rate(n); }
}",
        );
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;
    use crate::incremental;

    fn script(path: &str, text: &str) -> File {
        File {
            id: format!("file:{path}"),
            path: path.into(),
            language: "TypeScript".into(),
            content: text.as_bytes().to_vec(),
            ..File::default()
        }
    }

    #[test]
    fn guarded_jsx_scope_keeps_workspace_inputs_and_timeouts() {
        use syntax::js_scopes::Scan;
        let mut f = script("view.tsx", "export function Card(){ return <div/> }");
        assert!(Scan::private_jsx(&f, false, None));
        assert!(!Scan::private_jsx(&f, true, None));
        assert!(!Scan::private_jsx(&f, false, Some(&(1, "1us".into()))));
        f.content = "namespace\u{a0}UI { export function Card() {} }"
            .as_bytes()
            .to_vec();
        assert!(!Scan::private_jsx(&f, false, None));
        f.content = b"module UI { export function Card() {} }".to_vec();
        assert!(!Scan::private_jsx(&f, false, None));
        f.content = b"export const Card = new Widget()".to_vec();
        assert!(Scan::needs_instances(&f));
        assert!(!Scan::private_jsx(&f, Scan::needs_instances(&f), None));
    }

    #[test]
    fn guarded_jsx_replay_keeps_import_targets_and_order() {
        let input = || {
            let mut inv = Inventory {
                full: true,
                files: vec![
                    script("view.tsx", "export function Card(){ return <div/> }"),
                    script(
                        "namespace.tsx",
                        "namespace UI { export function render() {} }",
                    ),
                    script(
                        "first.ts",
                        "import {Card} from './view'; export function pick(){ return Card() }",
                    ),
                    script(
                        "second.ts",
                        "import {Card} from './view'; export function show(){ return Card() }",
                    ),
                ],
                ..Inventory::default()
            };
            crate::next::scheduler::prepare(&mut inv, 3, false, false);
            inv.workers = 3;
            inv
        };
        let bind = |inv: &mut Inventory| {
            incremental::prepare(inv, sha2::Sha256::default()).apply(inv, usize::MAX);
            let mut relations = Vec::new();
            crate::next::link::resolve_with_sites(
                inv,
                |mut r| {
                    r.record_type = "relation";
                    relations.push(r);
                },
                None,
            );
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            relations
        };
        let mut cold = input();
        let expected = bind(&mut cold);
        let card = cold.files[0]
            .symbols
            .iter()
            .find(|s| s.name == "Card")
            .unwrap();
        assert!(expected
            .iter()
            .any(|r| r.kind == "CALLS" && r.to_id == card.id));
        let mut mixed = input();
        for (f, old) in mixed.files.iter_mut().zip(&cold.files).take(2) {
            f.resolution = incremental::decode(
                &serde_json::to_vec(&old.resolution).unwrap(),
                f.content.len(),
            );
            f.cached = true;
            f.facts = None;
        }
        let actual = bind(&mut mixed);
        assert_eq!(
            mixed
                .files
                .iter()
                .map(incremental::reused)
                .collect::<Vec<_>>(),
            [true, true, false, false]
        );
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
}
