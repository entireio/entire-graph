//! Each thread leases one disposable native parser process. It can return
//! immutable trees, never pointers, callbacks, or partially extracted facts.
use super::*;
use std::cell::{Cell, RefCell};
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

extern "C" {
    fn tree_sitter_c() -> *const c_void;
    fn tree_sitter_cpp() -> *const c_void;
    fn tree_sitter_antt() -> *const c_void;
    fn graph_ruby_start(
        data: *mut c_void,
        shift: Option<unsafe extern "C" fn(*mut c_void, u32) -> bool>,
        content: Option<unsafe extern "C" fn(*mut c_void, u32, u32)>,
    );
    #[cfg(test)]
    static ts_current_malloc: unsafe extern "C" fn(usize) -> *mut c_void;
    fn graph_worker_init();
    fn graph_worker_begin(bytes: usize);
    fn graph_worker_check();
    fn graph_worker_timeout() -> !;
    fn graph_release_buffer(data: *mut u64);
    fn graph_queue_tree(
        tree: *const c_void,
        data: *mut *mut u64,
        cap: *mut usize,
        root: *mut u64,
    ) -> usize;
    fn graph_pack_chunk(
        data: *const u64,
        index: *mut usize,
        offset: *mut usize,
        output: *mut u64,
        len: usize,
    );
    fn graph_unpack_tree(lang: *const c_void, data: *mut u64, len: usize) -> *mut c_void;
    fn graph_free_tree(tree: *mut c_void);
}

// Resolve by an ordinal in the same executable, independent of load address.
fn grammars() -> [*const c_void; 43] {
    unsafe {
        [
            tree_sitter_python(),
            tree_sitter_go(),
            tree_sitter_typescript(),
            tree_sitter_tsx(),
            tree_sitter_javascript(),
            tree_sitter_rust(),
            tree_sitter_java(),
            tree_sitter_c(),
            tree_sitter_cpp(),
            tree_sitter_ruby(),
            tree_sitter_php(),
            tree_sitter_c_sharp(),
            tree_sitter_bash(),
            tree_sitter_antt(),
            tree_sitter_blood(),
            tree_sitter_clojure(),
            tree_sitter_cue(),
            tree_sitter_dart(),
            tree_sitter_elixir(),
            tree_sitter_erlang(),
            tree_sitter_fsharp(),
            tree_sitter_haskell(),
            tree_sitter_hcl(),
            tree_sitter_julia(),
            tree_sitter_kotlin(),
            tree_sitter_lua(),
            tree_sitter_objc(),
            tree_sitter_ocaml(),
            tree_sitter_perl(),
            tree_sitter_proto(),
            tree_sitter_r(),
            tree_sitter_rattle(),
            tree_sitter_scala(),
            tree_sitter_sql(),
            tree_sitter_swift(),
            tree_sitter_yaml(),
            tree_sitter_zig(),
            tree_sitter_zsh(),
            tree_sitter_arkts::LANGUAGE.into_raw()().cast(),
            tree_sitter_luau::LANGUAGE.into_raw()().cast(),
            tree_sitter_qmljs::LANGUAGE.into_raw()().cast(),
            tree_sitter_powershell::LANGUAGE.into_raw()().cast(),
            tree_sitter_solidity::LANGUAGE.into_raw()().cast(),
        ]
    }
}

pub(crate) type Fault = (&'static str, String);
thread_local! {
    static PRIMARY: Cell<bool> = const { Cell::new(false) };
    static SECONDARY_TIMEOUT: Cell<bool> = const { Cell::new(false) };
    static SECONDARY_FAULT: RefCell<Option<Fault>> = const { RefCell::new(None) };
    static LANGUAGES: [*const c_void; 43] = grammars();
    static WORKER: RefCell<Option<Worker>> = const {RefCell::new(None)};
    static REMAINING: Cell<Option<u64>> = const {Cell::new(None)};
    #[cfg(test)]
    static INJECT: Cell<u8> = const {Cell::new(0)};
}

pub(crate) fn retain_declarations() {
    PRIMARY.set(false);
}

pub(crate) fn secondary_timeout() -> bool {
    SECONDARY_TIMEOUT.get()
}

// Optional relation scans can discard errors. A provider serves one
// snapshot, but library callers may build another in the same process.
// Bound the fallback to failures observed during the current request.
static WORKER_FAILURES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn worker_failures() -> usize {
    WORKER_FAILURES.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn check_workers(before: usize, inv: &mut Inventory) {
    // Secondary scans can parse an embedded grammar and only carry a path.
    // Use the inventory language before similarity consumes the files.
    let failures = &mut inv.failures;
    let mut languages = None;
    for d in failures.iter_mut().filter(|d| {
        d.language.is_empty()
            && d.effect_scope == "file"
            && matches!(
                d.code.as_str(),
                "E_PARSE_WORKER" | "E_PARSE_CRASH" | "E_PARSE_MEMORY"
            )
    }) {
        let by_path = languages.get_or_insert_with(|| {
            inv.files
                .iter()
                .map(|f| (f.path.as_str(), f.language.as_str()))
                .collect::<std::collections::HashMap<_, _>>()
        });
        if let Some(language) = by_path.get(d.file_path.as_str()) {
            d.language = (*language).into();
        }
    }
    if worker_failures() != before && !failures.iter().any(|d| d.code == "E_PARSE_WORKER") {
        failures.push(Diagnostic {
            code: "E_PARSE_WORKER".into(),
            severity: "warning".into(),
            effect_scope: "snapshot".into(),
            detail: "parser worker unavailable during a secondary scan".into(),
            effect_on_semantic_completeness: "relation facts may be missing".into(),
            ..Default::default()
        });
    }
}

pub(crate) fn secondary_fault(path: &str) -> Option<Diagnostic> {
    let (code, detail) = SECONDARY_FAULT.take()?;
    Some(crate::worker_failure(path, "", code, detail))
}

// Share a file budget across masks, projections and nested parses. An
// unwind here is purely Rust, after the failed child has been reaped.
pub(crate) fn guard<T>(f: impl FnOnce() -> T) -> Result<T, Fault> {
    SECONDARY_FAULT.set(None);
    let primary = PRIMARY.replace(true);
    let expired = SECONDARY_TIMEOUT.replace(false);
    let previous = REMAINING.replace(Some(TIMEOUT_MICROS));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    REMAINING.set(previous);
    PRIMARY.set(primary);
    SECONDARY_TIMEOUT.set(expired);
    result.map_err(|reason| match reason.downcast::<Fault>() {
        Ok(fault) => *fault,
        Err(_) => ("E_PARSE_ERROR", "file worker panicked".into()),
    })
}

pub(super) struct Parser {
    grammar: *const c_void,
    pub(super) micros: u64,
}

// The vector owns the aligned subtree arena referenced by the native header.
pub(crate) struct Tree(pub(super) *mut c_void, #[allow(dead_code)] Vec<u64>);
impl Drop for Tree {
    fn drop(&mut self) {
        unsafe { graph_free_tree(self.0) }
    }
}

impl Parser {
    pub(super) fn new(grammar: *const c_void) -> Self {
        Self {
            grammar,
            micros: TIMEOUT_MICROS,
        }
    }

    pub(super) fn parse(&mut self, src: &[u8]) -> Option<Tree> {
        SECONDARY_FAULT.set(None);
        let primary = PRIMARY.replace(false);
        let remaining = REMAINING.get();
        let micros = self.micros.min(remaining.unwrap_or(TIMEOUT_MICROS));
        let result = WORKER.with_borrow_mut(|slot| {
            if micros == 0 {
                return Err(timeout());
            }
            #[cfg(test)]
            if INJECT.get() == 3 {
                INJECT.set(0);
                return Err(unavailable(io::Error::other("spawn failed")));
            }
            if slot.is_none() {
                *slot = Some(Worker::start().map_err(unavailable)?);
            }
            let worker = slot
                .as_mut()
                .ok_or_else(|| unavailable(io::Error::other("no child")))?;
            let start = Instant::now();
            let result = worker.exchange(self.grammar, micros, src);
            if let Some(left) = remaining {
                REMAINING.set(Some(
                    left.saturating_sub(start.elapsed().as_micros() as u64),
                ));
            }
            match result {
                Ok(None) if remaining == Some(micros) => Err(timeout()),
                Ok(tree) => Ok(tree),
                Err(error) => {
                    let fault = worker.failure(error);
                    *slot = None;
                    Err(fault)
                }
            }
        });
        match result {
            Ok(tree) => tree,
            Err(("E_PARSE_BUDGET", _)) if !primary => {
                if remaining.is_some() {
                    REMAINING.set(Some(0));
                    SECONDARY_TIMEOUT.set(true);
                }
                None
            }
            Err(fault) if remaining.is_some() => std::panic::resume_unwind(Box::new(fault)),
            Err(fault) => {
                if fault.0 == "E_PARSE_WORKER" {
                    WORKER_FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                SECONDARY_FAULT.set(Some(fault));
                None
            }
        }
    }
}

fn unavailable(error: io::Error) -> Fault {
    (
        "E_PARSE_WORKER",
        format!("cannot run parser worker: {error}"),
    )
}

fn timeout() -> Fault {
    (
        "E_PARSE_BUDGET",
        "native parsing exceeded the 5s file deadline".into(),
    )
}

/// Library hosts that do not implement `--parse-worker` must supply
/// their matching companion executable before the first snapshot.
pub static PARSER_EXECUTABLE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Worker {
    fn start() -> io::Result<Self> {
        let mut cmd = match PARSER_EXECUTABLE.get() {
            Some(path) => Command::new(path),
            None => Command::new(std::env::current_exe()?),
        };
        #[cfg(not(test))]
        cmd.arg("--parse-worker");
        #[cfg(test)]
        cmd.env("GRAPH_NATIVE_TEST_CHILD", "1").args([
            "--exact",
            "syntax::isolation::worker_process",
            "--nocapture",
        ]);
        #[cfg(windows)]
        crate::inventory::console::hide_if_detached(&mut cmd);
        let mut worker = Self(
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let out = worker
            .0
            .stdout
            .as_mut()
            .ok_or_else(|| io::Error::other("no worker output"))?;
        // A unit test child has a short test harness preamble.
        let mut byte = [0];
        for _ in 0..1024 {
            out.read_exact(&mut byte)?;
            if byte[0] == 0xff {
                return Ok(worker);
            }
        }
        Err(io::Error::other("missing worker greeting"))
    }

    fn failure(&mut self, error: io::Error) -> Fault {
        if !matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
        ) {
            return unavailable(error);
        }
        match self.0.wait() {
            Ok(status) => match status.code() {
                Some(81) => (
                    "E_PARSE_MEMORY",
                    "native parser exceeded its memory budget".into(),
                ),
                Some(82) => timeout(),
                Some(83) => unavailable(error),
                _ => (
                    "E_PARSE_CRASH",
                    format!("native parser terminated ({status})"),
                ),
            },
            Err(e) => unavailable(e),
        }
    }

    fn exchange(
        &mut self,
        grammar: *const c_void,
        micros: u64,
        src: &[u8],
    ) -> io::Result<Option<Tree>> {
        let id = LANGUAGES
            .with(|languages| languages.iter().position(|&g| g == grammar))
            .ok_or_else(|| io::Error::other("unknown grammar"))?;
        let input = self
            .0
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("no worker input"))?;
        let out = self
            .0
            .stdout
            .as_mut()
            .ok_or_else(|| io::Error::other("no worker output"))?;
        let mut header = [0; 14];
        header[0] = id as u8;
        #[cfg(test)]
        {
            header[1] = INJECT.replace(0);
        }
        header[2..6].copy_from_slice(&(micros as u32).to_ne_bytes());
        let deadline = REMAINING.get().unwrap_or(TIMEOUT_MICROS);
        header[10..].copy_from_slice(&(deadline as u32).to_ne_bytes());
        header[6..10].copy_from_slice(
            &u32::try_from(src.len())
                .map_err(io::Error::other)?
                .to_ne_bytes(),
        );
        input.write_all(&header)?;
        input.write_all(src)?;
        let mut bytes = [0; 4];
        out.read_exact(&mut bytes)?;
        let len = u32::from_ne_bytes(bytes) as usize;
        if len == 0 {
            return Ok(None);
        }
        if len > 1 << 25 {
            return Err(io::Error::other("oversized parser frame"));
        }
        let mut data = vec![0u64; len];
        // Each slot is eight bytes. The arena remains allocated until Drop.
        unsafe {
            out.read_exact(std::slice::from_raw_parts_mut(
                data.as_mut_ptr().cast(),
                len * 8,
            ))?;
            let ptr = graph_unpack_tree(grammar, data.as_mut_ptr(), len);
            if ptr.is_null() {
                return Err(io::Error::other("invalid parser frame"));
            }
            Ok(Some(Tree(ptr, data)))
        }
    }
}

#[test]
fn worker_process() {
    if std::env::var_os("GRAPH_NATIVE_TEST_CHILD").is_some() {
        let _ = serve();
    }
}

// The shift-only tree can treat the contents of a literal as executable
// code, even pairing a real "def" with a literal "end". Keep scope entry,
// exit and declaration positions independent until the scanner reaches them.
#[derive(Clone, Copy)]
enum Operand<'a> {
    Command,
    Value,
    Name(&'a [u8]),
}

enum Binding<'a> {
    Enter { inherits: bool },
    Nest,
    Leave,
    Declare(&'a [u8]),
}

#[derive(Default)]
struct RubyScope<'a> {
    inherits: bool,
    locals: std::collections::HashSet<&'a [u8]>,
    // A conditional or loop consumes an end but shares the local scope.
    nested: usize,
}

#[derive(Default)]
struct RubyBindings<'a> {
    quotes: std::collections::HashMap<u32, Operand<'a>>,
    events: std::collections::VecDeque<(u32, Binding<'a>)>,
    scopes: Vec<RubyScope<'a>>,
    rediscover_from: Option<u32>,
}

impl RubyBindings<'_> {
    // The worker owns this context throughout synchronous parsing.
    // No callback outlives the parse or runs on the watchdog thread.
    unsafe extern "C" fn discover(data: *mut c_void, pos: u32) -> bool {
        let bindings = &mut *data.cast::<Self>();
        bindings.quotes.insert(pos, Operand::Command);
        true
    }

    fn advance(&mut self, until: u32) {
        while self.events.front().is_some_and(|(p, _)| *p < until) {
            let Some((_, event)) = self.events.pop_front() else {
                break;
            };
            let Some(scope) = self.scopes.last_mut() else {
                break;
            };
            match event {
                Binding::Enter { inherits } => self.scopes.push(RubyScope {
                    inherits,
                    ..Default::default()
                }),
                Binding::Nest => scope.nested += 1,
                Binding::Leave if scope.nested > 0 => scope.nested -= 1,
                Binding::Leave => {
                    if self.scopes.len() > 1 {
                        self.scopes.pop();
                    }
                }
                Binding::Declare(name) => {
                    scope.locals.insert(name);
                }
            }
        }
    }

    unsafe extern "C" fn content(data: *mut c_void, start: u32, end: u32) {
        let bindings = &mut *data.cast::<Self>();
        bindings.advance(start);
        // Discard events only in scanned literal tokens. Interpolations
        // are executable and can contain their own blocks and heredocs.
        while bindings.events.front().is_some_and(|(p, _)| *p < end) {
            bindings.events.pop_front();
        }
    }

    fn shift(&mut self, pos: u32) -> bool {
        self.advance(pos);
        let Some(op) = self.quotes.get_mut(&pos) else {
            return false;
        };
        let Operand::Name(name) = *op else {
            return matches!(op, Operand::Value);
        };
        for scope in self.scopes.iter().rev() {
            if scope.locals.contains(name) {
                *op = Operand::Value;
                return true;
            }
            if !scope.inherits {
                break;
            }
        }
        *op = Operand::Command;
        false
    }

    // A quote inside literal text can hide real source in a provisional
    // string. At the first newly visible operand, discover the entire
    // remaining suffix as shifts. Its assignments may have been hidden too.
    unsafe extern "C" fn replay(data: *mut c_void, pos: u32) -> bool {
        let bindings = &mut *data.cast::<Self>();
        if bindings.rediscover_from.is_some_and(|start| pos >= start)
            || !bindings.quotes.contains_key(&pos)
        {
            bindings.rediscover_from = Some(bindings.rediscover_from.map_or(pos, |p| p.min(pos)));
            bindings.quotes.insert(pos, Operand::Command);
            return true;
        }
        bindings.shift(pos)
    }

    unsafe extern "C" fn is_shift(data: *mut c_void, pos: u32) -> bool {
        (&mut *data.cast::<Self>()).shift(pos)
    }
}

// An unmatched opener in provisional text can leave a real opener as
// an anonymous keyword directly under ERROR instead of a complete node.
fn ruby_recovered_keywords<'a>(
    node: Node,
    events: &mut std::collections::VecDeque<(u32, Binding<'a>)>,
) {
    unsafe {
        let mut cursor = ts_tree_cursor_new(node);
        if ts_tree_cursor_goto_first_child(&mut cursor) {
            loop {
                let child = ts_tree_cursor_current_node(&cursor);
                if !ts_node_is_named(child) {
                    let event = match child.ty() {
                        b"def" | b"class" | b"module" => Some(Binding::Enter { inherits: false }),
                        b"do" => Some(Binding::Enter { inherits: true }),
                        b"if" | b"unless" | b"case" | b"begin" | b"for" | b"while" | b"until" => {
                            Some(Binding::Nest)
                        }
                        b"end" => Some(Binding::Leave),
                        _ => None,
                    };
                    if let Some(event) = event {
                        events.push_back((ts_node_start_byte(child), event));
                    }
                }
                if !ts_tree_cursor_goto_next_sibling(&mut cursor) {
                    break;
                }
            }
        }
        ts_tree_cursor_delete(&mut cursor);
    }
}

fn ruby_needs_replay<'a>(root: Node, src: &'a [u8], bindings: &mut RubyBindings<'a>) -> bool {
    let mut todo = vec![root];
    let events = &mut bindings.events;
    while let Some(node) = todo.pop() {
        let children = node.children();
        let start = unsafe { ts_node_start_byte(node) };
        let last = unsafe { ts_node_end_byte(node) }.saturating_sub(1);
        if matches!(
            node.ty(),
            b"if" | b"unless" | b"case" | b"case_match" | b"begin" | b"for" | b"while" | b"until"
        ) {
            events.push_back((start, Binding::Nest));
            events.push_back((last, Binding::Leave));
        }
        let mut declare = |n: Node| {
            events.push_back((
                unsafe { ts_node_start_byte(n) },
                Binding::Declare(n.text(src)),
            ));
        };
        match node.ty() {
            b"method" | b"singleton_method" | b"class" | b"module" | b"singleton_class"
            | b"block" | b"do_block" | b"lambda" => {
                let inherits = matches!(node.ty(), b"block" | b"do_block" | b"lambda");
                events.push_back((start, Binding::Enter { inherits }));
                events.push_back((last, Binding::Leave));
            }
            b"ERROR" => ruby_recovered_keywords(node, events),
            b"program" | b"body_statement" => {
                // After a literal end paired with a real opener, the
                // grammar can recover the actual closing keyword as a
                // standalone identifier. Never inspect call names here.
                for child in &children {
                    if child.ty() == b"identifier" && child.text(src) == b"end" {
                        events.push_back((unsafe { ts_node_start_byte(*child) }, Binding::Leave));
                    }
                }
            }
            b"assignment" | b"operator_assignment" | b"for" => {
                if let Some(left) = node.field(b"left").or_else(|| node.field(b"pattern")) {
                    if left.ty() == b"identifier" {
                        declare(left);
                    }
                }
            }
            b"method_parameters"
            | b"block_parameters"
            | b"lambda_parameters"
            | b"left_assignment_list"
            | b"destructured_parameter" => {
                for child in &children {
                    if child.ty() == b"identifier" {
                        declare(*child);
                    } else if let Some(name) = child.field(b"name") {
                        declare(name);
                    }
                }
            }
            b"binary" => {
                if let (Some(left), Some(op)) = (node.field(b"left"), node.field(b"operator")) {
                    // A receiver-qualified command can also take a heredoc.
                    // With an explicit argument list the call is already complete.
                    if op.ty() == b"<<" {
                        if let Some(decision) =
                            bindings.quotes.get_mut(&unsafe { ts_node_end_byte(op) })
                        {
                            *decision = match left.ty() {
                                b"identifier" => Operand::Name(left.text(src)),
                                b"call"
                                    if left.field(b"arguments").is_none()
                                        && left.field(b"block").is_none() =>
                                {
                                    Operand::Command
                                }
                                _ => Operand::Value,
                            };
                        }
                    }
                }
            }
            _ => {}
        }
        todo.extend(children.into_iter().rev());
    }
    events.make_contiguous().sort_by_key(|(pos, _)| *pos);
    bindings.scopes.push(RubyScope::default());
    // Decide only through the first command. Beyond it only replay knows
    // which events belong to code. Cache each decision for parser backtracking.
    let mut positions: Vec<_> = bindings.quotes.keys().copied().collect();
    positions.sort_unstable();
    positions.into_iter().any(|pos| !bindings.shift(pos))
}

fn ruby_remaining(micros: u64, elapsed: u64) -> u64 {
    micros.saturating_sub(elapsed)
}

pub fn serve() -> io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static DEADLINE: AtomicU64 = AtomicU64::new(0);
    unsafe { graph_worker_init() };
    let origin = Instant::now();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(10));
        let deadline = DEADLINE.load(Relaxed);
        if deadline != 0 {
            if origin.elapsed().as_micros() >= deadline as u128
                && DEADLINE.load(Relaxed) == deadline
            {
                unsafe { graph_worker_timeout() };
            }
            unsafe { graph_worker_check() };
        }
    });
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    let mut src = Vec::new();
    let (mut data, mut cap) = (std::ptr::null_mut(), 0);
    let mut chunk = [0u64; 8192];
    let languages = grammars();
    out.write_all(&[0xff])?;
    out.flush()?;
    loop {
        let mut id = [0; 2];
        if input.read(&mut id[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut id[1..])?;
        let grammar = *languages
            .get(id[0] as usize)
            .ok_or_else(|| io::Error::other("invalid grammar"))?;
        let mut word = [0; 4];
        input.read_exact(&mut word)?;
        let micros = u32::from_ne_bytes(word) as u64;
        input.read_exact(&mut word)?;
        let size = u32::from_ne_bytes(word) as usize;
        input.read_exact(&mut word)?;
        let budget = u32::from_ne_bytes(word) as u64;
        if size > 128 << 20 {
            std::process::exit(81);
        }
        src.resize(size, 0);
        input.read_exact(&mut src)?;
        let started = origin.elapsed().as_micros() as u64;
        let budget = budget.min(TIMEOUT_MICROS);
        DEADLINE.store(started + budget, Relaxed);

        // Only this thread touches the parser, allocator and scanner globals.
        unsafe {
            graph_worker_begin(size);
            // Lua keeps scanner state in process globals. Deserializing
            // empty input does nothing, so explicitly reset both bytes.
            if grammar == tree_sitter_lua() {
                tree_sitter_lua_external_scanner_deserialize(
                    std::ptr::null_mut(),
                    b"\0\0".as_ptr().cast(),
                    2,
                );
            }
            let parser = ts_parser_new();
            if !ts_parser_set_language(parser, grammar) {
                std::process::exit(83);
            }
            #[cfg(test)]
            if grammar == tree_sitter_python() {
                match id[1] {
                    1 => std::process::abort(),
                    4 => graph_worker_timeout(),
                    5 => {
                        // The allocator must reject this before requesting memory.
                        ts_current_malloc(usize::MAX);
                    }
                    2 => std::thread::sleep(std::time::Duration::from_secs(30)),
                    _ => {}
                }
            }
            let parse = |limit| {
                // A zero native timeout would disable the limit.
                if limit == 0 {
                    return std::ptr::null_mut();
                }
                ts_parser_set_timeout_micros(parser, limit);
                ts_parser_parse_string(parser, std::ptr::null(), src.as_ptr().cast(), size as u32)
            };
            let tree = if grammar == tree_sitter_ruby() {
                let mut bindings = RubyBindings::default();
                let micros = micros.min(budget);
                let elapsed = || origin.elapsed().as_micros() as u64 - started;
                graph_ruby_start(
                    std::ptr::addr_of_mut!(bindings).cast(),
                    Some(RubyBindings::discover),
                    None,
                );
                let mut tree = parse(ruby_remaining(micros, elapsed()));
                // One normal replay and at most one correction for a
                // newly visible suffix. Never restart per operand.
                for pass in 0..2 {
                    if tree.is_null()
                        || bindings.quotes.is_empty()
                        || !ruby_needs_replay(ts_tree_root_node(tree), &src, &mut bindings)
                    {
                        break;
                    }
                    ts_tree_delete(tree);
                    graph_ruby_start(
                        std::ptr::addr_of_mut!(bindings).cast(),
                        Some(if pass == 0 {
                            RubyBindings::replay
                        } else {
                            RubyBindings::is_shift
                        }),
                        Some(RubyBindings::content),
                    );
                    let spent = elapsed();
                    #[cfg(test)]
                    let spent = if id[1] == 6 + pass { micros } else { spent };
                    tree = parse(ruby_remaining(micros, spent));
                    if bindings.rediscover_from.is_none() {
                        break;
                    }
                    bindings.events.clear();
                    bindings.scopes.clear();
                    bindings.rediscover_from = None;
                }
                graph_ruby_start(std::ptr::null_mut(), None, None);
                tree
            } else {
                parse(micros.max(1))
            };
            ts_parser_delete(parser);
            let len = if tree.is_null() {
                0
            } else {
                graph_queue_tree(tree, &mut data, &mut cap, &mut chunk[0])
            };
            out.write_all(&(len as u32).to_ne_bytes())?;
            let (mut index, mut offset, mut start) = (0, 0, 1);
            let mut left = len;
            while left != 0 {
                let n = left.min(chunk.len());
                graph_pack_chunk(
                    data,
                    &mut index,
                    &mut offset,
                    chunk[start..].as_mut_ptr(),
                    n - start,
                );
                out.write_all(std::slice::from_raw_parts(chunk.as_ptr().cast(), n * 8))?;
                left -= n;
                start = 0;
            }
            if !tree.is_null() {
                ts_tree_delete(tree);
            }
            DEADLINE.store(0, Relaxed);
            out.flush()?;
            if cap > 8192 {
                graph_release_buffer(data);
                data = std::ptr::null_mut();
                cap = 0;
            }
        }
    }
}

#[test]
fn ruby_replay_shares_timeout() {
    assert_eq!(ruby_remaining(100, 73), 27);
    assert_eq!(ruby_remaining(100, 101), 0);
    // Exhaust the budget at replay without depending on machine speed.
    // Ordinary appends must complete in one pass. A command needs replay
    // and must return a native timeout without losing the worker.
    let mut worker = Worker::start().unwrap();
    let mut parse = |src: &[u8]| {
        worker
            .exchange(unsafe { tree_sitter_ruby() }, TIMEOUT_MICROS, src)
            .unwrap()
    };
    let appends = format!("items = []\n{}", "items <<'end'\n".repeat(256));
    INJECT.set(6);
    assert!(parse(appends.as_bytes()).is_some());
    let command = b"puts <<'A'\nhello\nA\n";
    INJECT.set(6);
    assert!(parse(command).is_none());
    assert!(parse(command).is_some());
    // Ordinary commands need no correction. A newly visible append
    // gets only the remaining time, even when discovery missed it.
    INJECT.set(7);
    assert!(parse(command).is_some());
    let hidden = b"puts <<'A'\ndon't\nA\nout = []\nout <<'x'\n";
    INJECT.set(7);
    assert!(parse(hidden).is_none());
    assert!(parse(hidden).is_some());
}

#[test]
fn python_fault_is_confined_to_the_active_file() {
    for (fault, code) in [(1, "E_PARSE_CRASH"), (5, "E_PARSE_MEMORY")] {
        let mut file = File {
            path: "fault.py".into(),
            language: "Python".into(),
            content: b"def answer(): return 42\n".to_vec(),
            ..Default::default()
        };
        let parse = |f: &mut File| {
            Parser::new(unsafe { tree_sitter_python() })
                .parse(&f.content)
                .is_some()
        };
        assert!(crate::process_guarded(&mut file, parse));
        INJECT.set(fault);
        assert!(!crate::process_guarded(&mut file, parse));
        assert!(file.skip);
        assert_eq!(file.failures.len(), 1);
        assert_eq!(file.failures[0].code, code);
        assert_eq!(file.failures[0].file_path, "fault.py");
        let mut other = File {
            path: "healthy.py".into(),
            language: "Python".into(),
            content: b"def other(): return 1\n".to_vec(),
            ..Default::default()
        };
        assert!(crate::process_guarded(&mut other, parse));
        assert!(other.failures.is_empty());
    }
}

#[test]
fn stalled_scanner_cannot_ignore_the_deadline() {
    INJECT.set(2);
    let result = guard(|| {
        let _ = Parser::new(unsafe { tree_sitter_python() }).parse(b"pass");
    });
    assert!(matches!(result, Err(("E_PARSE_BUDGET", _))));
}

#[test]
fn secondary_deadlines_retain_fresh_and_cached_declarations() {
    for cached in [false, true] {
        let mut file = File {
            path: "partial.py".into(),
            language: "Python".into(),
            cached,
            ..Default::default()
        };
        let kept = crate::process_guarded(&mut file, |file| {
            let mut parser = Parser::new(unsafe { tree_sitter_python() });
            if !cached {
                assert!(parser.parse(b"def live(): pass").is_some());
            }
            file.symbols.push(Symbol {
                name: "live".into(),
                ..Default::default()
            });
            INJECT.set(4);
            assert!(parser.parse(b"pass").is_none());
            true
        });
        assert!(kept && !file.skip);
        assert_eq!(file.symbols[0].name, "live");
        assert_eq!(file.failures.len(), 1);
        assert_eq!(file.failures[0].code, "E_PARSE_TIMEOUT");
    }
}

#[test]
fn grouped_native_deadline_enters_retry_queue() {
    let mut file = File {
        path: "busy.py".into(),
        language: "Python".into(),
        ..Default::default()
    };
    INJECT.set(4);
    let retry = crate::process_guarded(&mut file, |f| {
        let (parsed, _) = crate::grouped_declarations::<()>(true, f, |_| {
            let _ = Parser::new(unsafe { tree_sitter_python() }).parse(b"pass");
            (Parsed::default(), None)
        });
        crate::retryable_timeout(&parsed)
    });
    assert!(retry && !file.skip);
    assert!(crate::process_guarded(&mut file, |_| {
        Parser::new(unsafe { tree_sitter_python() })
            .parse(b"pass")
            .is_some()
    }));
}

#[test]
fn secondary_start_failure_is_not_a_timeout() {
    let before = worker_failures();
    let mut inv = Inventory::default();
    inv.files.push(File {
        path: "scan.py".into(),
        language: "Python".into(),
        ..Default::default()
    });
    INJECT.set(3);
    assert!(Parser::new(unsafe { tree_sitter_python() })
        .parse(b"pass")
        .is_none());
    inv.failures.push(super::diagnostic(
        "scan.py",
        "E_PARSE_TIMEOUT",
        "expired".into(),
    ));
    check_workers(before, &mut inv);
    assert_eq!(inv.failures.len(), 1);
    let diagnostic = &inv.failures[0];
    assert_eq!(diagnostic.code, "E_PARSE_WORKER");
    assert_eq!(diagnostic.file_path, "scan.py");
    assert_eq!(diagnostic.language, "Python");
    assert!(diagnostic.detail.contains("spawn failed"));
    inv.failures.clear();
    check_workers(before, &mut inv);
    assert_eq!(inv.failures[0].code, "E_PARSE_WORKER");
    assert_eq!(inv.failures[0].effect_scope, "snapshot");
}

#[test]
fn receiver_worker_failure_uses_the_inventory_language() {
    let before = worker_failures();
    let mut inv = Inventory::default();
    inv.files.push(File {
        path: "scan".into(),
        language: "Ruby".into(),
        ..Default::default()
    });
    INJECT.set(3);
    let Err(failure) = super::receiver_tree(&inv.files[0], "puts 1", None) else {
        panic!("injected worker startup failure was ignored");
    };
    inv.failures.push(failure);
    check_workers(before, &mut inv);
    assert_eq!(inv.failures.len(), 1);
    let d = &inv.failures[0];
    assert_eq!(d.code, "E_PARSE_WORKER");
    assert_eq!(d.file_path, "scan");
    assert_eq!(d.language, "Ruby");
    assert_eq!(d.effect_scope, "file");
}

// Count lexer advances and parser actions independently. This catches both
// repeated suffix scans and an expanding recovery stack without depending
// on machine speed. Keep the native allocator and parser in a child.
#[test]
fn regex_recovery_work_is_linear() {
    const CHILD: &str = "GRAPH_TEST_REGEX_WORK";
    if std::env::var_os(CHILD).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "syntax::isolation::regex_recovery_work_is_linear",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    #[repr(C)]
    struct Logger {
        payload: *mut [u64; 2],
        log: unsafe extern "C" fn(*mut [u64; 2], i32, *const c_char),
    }
    unsafe extern "C" fn count(payload: *mut [u64; 2], kind: i32, _: *const c_char) {
        (*payload)[usize::from(kind != 0)] += 1;
    }
    extern "C" {
        fn ts_parser_set_logger(parser: *mut c_void, logger: Logger);
    }
    unsafe {
        graph_worker_init();
        for grammar in [
            tree_sitter_javascript(),
            tree_sitter_typescript(),
            tree_sitter_tsx(),
        ] {
            for unit in ["x=/[;", "x=/[;\n", "x=/a[;", "x=/\\d[;\n"] {
                let work = |n| {
                    let src = unit.repeat(n);
                    graph_worker_begin(src.len());
                    let parser = ts_parser_new();
                    assert!(ts_parser_set_language(parser, grammar));
                    ts_parser_set_timeout_micros(parser, TIMEOUT_MICROS);
                    let mut totals = [0; 2];
                    ts_parser_set_logger(
                        parser,
                        Logger {
                            payload: &mut totals,
                            log: count,
                        },
                    );
                    let tree = ts_parser_parse_string(
                        parser,
                        std::ptr::null(),
                        src.as_ptr().cast(),
                        src.len() as u32,
                    );
                    assert!(!tree.is_null() && ts_node_has_error(ts_tree_root_node(tree)));
                    ts_tree_delete(tree);
                    ts_parser_delete(parser);
                    totals
                };
                let small = work(64);
                let large = work(256);
                for (a, b) in small.into_iter().zip(large) {
                    assert!(
                        a > 0 && b > a && b <= 5 * a,
                        "{unit:?}: {small:?} -> {large:?}"
                    );
                }
            }
        }
    }
}
