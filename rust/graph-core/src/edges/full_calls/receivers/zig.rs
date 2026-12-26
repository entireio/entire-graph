//! Zig method calls on a value whose type the syntax tree spells: a
//! parameter `l: *Lexer`, a local `var l: Lexer = ...` or `var l =
//! Lexer.init()`, a field `self.lexer`, through pointers (`*T`, `.*`) and
//! optionals (`?T`, `.?`, `if (o) |x|`). The receiver's type gives one of
//! three answers (see `zig_paths`):
//!
//! - Known: a type of the workspace. The call binds to its method, also one
//!   a `usingnamespace` in it brings in; a type that lacks the method gives
//!   no edge.
//! - Outside: a type outside the repository (`std.mem.Allocator`): no edge.
//! - Unknown: no binding, or a type the tree cannot read (`anytype`, a
//!   `comptime T: type` parameter, a generic instance, a slice): the text
//!   receiver scan decides, as without this pass.
use super::*;
use crate::syntax::zig_paths::{Facts, Layer, Receiver, Root, Step, Value, ValueType};
use zig_paths::{Named, Paths};

// The bindings, calls and fields one receiver is followed through at most.
const HOPS: usize = 8;

enum Answer<'s> {
    Known {
        owner: &'s Symbol,
        layers: Vec<Layer>,
        source: Source,
    },
    // Outside the repository, or a name that names nothing: no edge.
    Gone,
    Unknown,
}

// A method is called on a value or on a single-item pointer to it.
fn callable(layers: &[Layer]) -> bool {
    matches!(layers, [] | [Layer::Pointer])
}

// The innermost type of `file` whose declaration encloses `span`.
fn container<'s>(file: &'s File, span: &std::ops::Range<usize>) -> Option<&'s Symbol> {
    file.symbols
        .iter()
        .filter(|s| is_type(s) && s.source_start_byte <= span.start && span.end <= s.source_end_byte)
        .min_by_key(|s| s.source_end_byte - s.source_start_byte)
}

impl<'a> Calls<'a> {
    /// Emit the call edges of the Zig method calls in `from` whose
    /// receiver's type the syntax tree decides, and return the byte offset
    /// of the method name of each such call, Known or Outside alike, which
    /// the text receiver scan leaves alone.
    pub(super) fn zig_typed_calls(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) -> HashSet<usize> {
        let mut decided = HashSet::new();
        let Some((file, facts)) = self.type_imports.zig_file(&self.source.path) else {
            return decided;
        };
        // Past the walk limit a binding may be missing.
        if facts.cut || !matches!(from.kind.as_str(), "function" | "method" | "test") {
            return decided;
        }
        let span = from.source_start_byte.max(offset)
            ..from.source_end_byte.min(offset + block.len());
        // A function declared inside this one makes its own calls.
        let own = (from.kind != "test")
            .then(|| {
                facts
                    .signatures
                    .iter()
                    .map(|(decl, _)| decl)
                    .find(|d| d.start >= from.source_start_byte && d.end <= from.source_end_byte)
            })
            .flatten();
        let nested: Vec<_> = facts
            .signatures
            .iter()
            .map(|(decl, _)| decl)
            .filter(|d| span.start <= d.start && d.end <= span.end && Some(*d) != own)
            .collect();
        let paths = Paths::new(self.type_imports, self.global);
        let mut sites: Vec<_> = facts
            .receivers
            .iter()
            .filter(|(at, _)| span.contains(at) && !nested.iter().any(|d| d.contains(at)))
            .collect();
        sites.sort_unstable_by_key(|(at, _)| **at);
        // One edge per target, from its strongest site, and the method name
        // of each site that calls it.
        let mut edges: Vec<(Relation, Vec<(String, usize)>)> = vec![];
        for (&at, receiver) in sites {
            let method: String = file.content[at..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                .map(|&c| c as char)
                .collect();
            // `self.m()` is the enclosing type's, as in every language.
            if method.is_empty()
                || receiver.steps.is_empty() && matches!(receiver.name.as_str(), "self" | "this")
            {
                continue;
            }
            let (owner, source) = match self.zig_receiver(&paths, file, facts, receiver, 0) {
                Answer::Known {
                    owner,
                    layers,
                    source,
                } if callable(&layers) => (owner, source),
                Answer::Gone => {
                    decided.insert(at);
                    continue;
                }
                _ => continue,
            };
            let to = match paths.member(owner, &method) {
                Named::To(to) if matches!(to.kind.as_str(), "function" | "method") => to,
                Named::Absent | Named::Outside => {
                    decided.insert(at);
                    continue;
                }
                _ => continue,
            };
            decided.insert(at);
            if to.id == from.id {
                continue;
            }
            let (score, why) = match source {
                Source::Parameter => (0.83, "method call resolved via typed parameter receiver"),
                Source::Factory => (
                    0.77,
                    "method call resolved via assigned returned receiver type",
                ),
                Source::Property => (0.8, "method call resolved via typed property receiver"),
                Source::Local => (0.85, "method call resolved via inferred receiver type"),
            };
            let spelled = String::from_utf8_lossy(&file.content[receiver.at..at]);
            let site = Site {
                receiver: spelled.trim_end().trim_end_matches('.').trim_end(),
                method: &method,
                arg_open: None,
                resolved: true,
            };
            let edge = site.call(from, to, score, why, "type_inferred");
            match edges.iter_mut().find(|(e, _)| e.to_id == edge.to_id) {
                Some((strongest, sites)) => {
                    if edge.confidence > strongest.confidence {
                        *strongest = edge;
                    }
                    sites.push((method, at));
                }
                None => edges.push((edge, vec![(method, at)])),
            }
        }
        for (edge, sites) in edges {
            if let Some(output) = self.sites {
                for (method, at) in &sites {
                    output.token(&edge, method, *at);
                }
            }
            emit(edge);
        }
        decided
    }

    // The type of the value `receiver` spells at its byte in `file`.
    fn zig_receiver(
        &self,
        paths: &Paths<'_, 'a>,
        file: &'a File,
        facts: &Facts,
        receiver: &Receiver,
        hops: usize,
    ) -> Answer<'a> {
        if hops > HOPS {
            return Answer::Unknown;
        }
        let Some(binding) = facts.binding(&receiver.name, receiver.at) else {
            return Answer::Unknown;
        };
        let mut answer = match &binding.value {
            Value::Typed(ty) => {
                let source = if binding.local {
                    Source::Parameter
                } else {
                    Source::Local
                };
                self.zig_spelled(paths, file, facts, ty, source)
            }
            Value::Call { callee, unwrapped } => {
                match self.zig_callee(paths, file, facts, callee, hops + 1) {
                    Some(f) => self.zig_returned(paths, f, *unwrapped),
                    None => Answer::Unknown,
                }
            }
            Value::Copy(other) => self.zig_receiver(paths, file, facts, other, hops + 1),
            Value::Capture { of, pointer } => {
                match self.zig_receiver(paths, file, facts, of, hops + 1) {
                    Answer::Known {
                        owner,
                        mut layers,
                        source,
                    } if matches!(layers.first(), Some(Layer::Optional | Layer::Error)) => {
                        layers.remove(0);
                        if *pointer {
                            layers.insert(0, Layer::Pointer);
                        }
                        Answer::Known {
                            owner,
                            layers,
                            source,
                        }
                    }
                    Answer::Gone => Answer::Gone,
                    _ => Answer::Unknown,
                }
            }
            Value::Unknown => Answer::Unknown,
        };
        for step in &receiver.steps {
            let Answer::Known {
                owner,
                mut layers,
                source,
            } = answer
            else {
                return answer;
            };
            answer = match step {
                Step::Field(name) if callable(&layers) => self.zig_field(paths, owner, name),
                Step::Unwrap if layers.first() == Some(&Layer::Optional) => {
                    layers.remove(0);
                    Answer::Known {
                        owner,
                        layers,
                        source,
                    }
                }
                Step::Deref if layers.first() == Some(&Layer::Pointer) => {
                    layers.remove(0);
                    Answer::Known {
                        owner,
                        layers,
                        source,
                    }
                }
                _ => Answer::Unknown,
            };
        }
        answer
    }

    // What the type `ty`, spelled in `file`, names.
    fn zig_spelled(
        &self,
        paths: &Paths<'_, 'a>,
        file: &'a File,
        facts: &Facts,
        ty: &ValueType,
        source: Source,
    ) -> Answer<'a> {
        // A parameter or a capture, such as `comptime T: type`, may name any
        // type; the path lookup does not see it.
        if let Root::Name(name) = &ty.path.root {
            if facts.binding(name, ty.path.at).is_some_and(|b| b.local) {
                return Answer::Unknown;
            }
        }
        match paths.named(file, &ty.path) {
            Named::To(owner) if is_type(owner) => Answer::Known {
                owner,
                layers: ty.layers.clone(),
                source,
            },
            Named::Outside | Named::Absent => Answer::Gone,
            _ => Answer::Unknown,
        }
    }

    // The type of the field `name` of the container `owner`.
    fn zig_field(&self, paths: &Paths<'_, 'a>, owner: &'a Symbol, name: &str) -> Answer<'a> {
        let Some((file, facts)) = self.type_imports.zig_file(&owner.file_path) else {
            return Answer::Unknown;
        };
        if facts.cut {
            return Answer::Unknown;
        }
        let mut fields = facts
            .fields
            .get(name)
            .into_iter()
            .flatten()
            .filter(|(scope, _)| container(file, scope).is_some_and(|c| c.id == owner.id));
        match (fields.next(), fields.next()) {
            (Some((_, Some(ty))), None) => {
                self.zig_spelled(paths, file, facts, ty, Source::Property)
            }
            _ => Answer::Unknown,
        }
    }

    // The function the callee `callee` of a call in `file` names: a method
    // of a value's type (`l.clone()`), what a path names (`Lexer.init()`,
    // `L.make()`), or a function of the file's containers (`make()`).
    fn zig_callee(
        &self,
        paths: &Paths<'_, 'a>,
        file: &'a File,
        facts: &Facts,
        callee: &Receiver,
        hops: usize,
    ) -> Option<&'a Symbol> {
        let binding = facts.binding(&callee.name, callee.at);
        let function = |s: &Symbol| matches!(s.kind.as_str(), "function" | "method");
        let members: Option<Vec<String>> = callee
            .steps
            .iter()
            .map(|step| match step {
                Step::Field(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
        // A path through declarations, unless its root is a parameter or a
        // capture, which the path lookup does not see.
        if let Some(members) = members.filter(|m| !m.is_empty()) {
            if !binding.is_some_and(|b| b.local) {
                let path = crate::syntax::zig_paths::Path {
                    root: Root::Name(callee.name.clone()),
                    members,
                    at: callee.at,
                };
                if let Named::To(f) = paths.named(file, &path) {
                    return function(f).then_some(f);
                }
            }
        }
        if binding.is_some() {
            // A value: the last step is a method of its type.
            let (Step::Field(method), steps) = callee.steps.split_last()? else {
                return None;
            };
            let object = Receiver {
                steps: steps.to_vec(),
                ..callee.clone()
            };
            let Answer::Known { owner, layers, .. } =
                self.zig_receiver(paths, file, facts, &object, hops)
            else {
                return None;
            };
            return match paths.member(owner, method) {
                Named::To(f) if callable(&layers) && function(f) => Some(f),
                _ => None,
            };
        }
        if !callee.steps.is_empty() {
            return None;
        }
        // A function declared in a container enclosing the call, or at file
        // level: the innermost such declaration.
        let enclosing = |s: &Symbol| {
            if s.container_id.is_empty() {
                return Some(usize::MAX);
            }
            let c = file.symbols.iter().find(|c| c.id == s.container_id)?;
            (c.source_start_byte <= callee.at && callee.at < c.source_end_byte)
                .then(|| c.source_end_byte - c.source_start_byte)
        };
        let mut found: Vec<_> = self
            .global
            .get(callee.name.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| s.file_path == file.path && s.language == "Zig" && function(s))
            .filter_map(|s| Some((enclosing(s)?, s)))
            .collect();
        found.sort_unstable_by_key(|(span, _)| *span);
        match found.as_slice() {
            [(_, f)] => Some(*f),
            [(a, f), (b, _), ..] if a < b => Some(*f),
            _ => None,
        }
    }

    // The type the function `f` declares it returns, read in its own file;
    // with `unwrapped`, the payload of an error union.
    fn zig_returned(&self, paths: &Paths<'_, 'a>, f: &'a Symbol, unwrapped: bool) -> Answer<'a> {
        let Some((file, facts)) = self.type_imports.zig_file(&f.file_path) else {
            return Answer::Unknown;
        };
        let Some(ty) = facts.returned(f.source_start_byte..f.source_end_byte) else {
            return Answer::Unknown;
        };
        match self.zig_spelled(paths, file, facts, ty, Source::Factory) {
            Answer::Known {
                owner,
                mut layers,
                source,
            } => {
                if unwrapped && layers.first() == Some(&Layer::Error) {
                    layers.remove(0);
                }
                Answer::Known {
                    owner,
                    layers,
                    source,
                }
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CALLS edges, as "from -> to confidence reason", by file and
    /// qualified name.
    fn calls(sources: &[(&str, &str)]) -> Vec<String> {
        let files = sources
            .iter()
            .map(|&(path, text)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Zig".into(),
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
        let names: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (s.id.clone(), format!("{} {}", s.file_path, s.qualified_name)))
            .collect();
        let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_owned());
        let mut out = vec![];
        crate::edges::resolve(&inv, &mut |r: Relation| {
            if r.kind == "CALLS" {
                out.push(format!(
                    "{} -> {} {} {}",
                    name(&r.from_id),
                    name(&r.to_id),
                    r.confidence,
                    r.reason
                ));
            }
        });
        out.sort();
        out.dedup();
        out
    }

    // The `deinit` and `flush` edges of `caller`, whose own calls to
    // `init` and `open` other passes resolve.
    fn from<'a>(all: &'a [String], caller: &str) -> Vec<&'a str> {
        let needle = format!("lexer.zig {caller} -> ");
        all.iter()
            .filter(|r| r.starts_with(&needle))
            .map(|r| &r[needle.len()..])
            .filter(|r| r.contains(".deinit ") || r.contains(".flush ") || r.contains(" Make "))
            .collect()
    }

    const OTHER: &str = r#"pub const Lexer = struct {
    pub fn deinit(self: *Lexer) void {
        _ = self;
    }
    pub fn flush(self: *Lexer) void {
        _ = self;
    }
};
"#;

    const TYPES: &str = r#"const std = @import("std");
const other = @import("other.zig");
pub const Lexer = struct {
    pos: usize,
    const Self = @This();
    pub fn init() Lexer {
        return .{ .pos = 0 };
    }
    pub fn open() !Lexer {
        return .{ .pos = 0 };
    }
    pub fn clone(self: *const Self) Self {
        return self.*;
    }
    pub fn deinit(self: *Lexer) void {
        self.pos = 0;
    }
    pub fn reset(self: *Lexer) void {
        self.deinit();
    }
};
pub const Buffer = struct {
    len: usize,
    pub fn init() Buffer {
        return .{ .len = 0 };
    }
    pub fn deinit(self: *Buffer) void {
        self.len = 0;
    }
};
"#;

    fn run(body: &str) -> Vec<String> {
        calls(&[
            ("lexer.zig", &format!("{TYPES}{body}")),
            ("other.zig", OTHER),
        ])
    }

    const DEINIT: &str = "lexer.zig Lexer.deinit";

    // The five shapes of a receiver whose declared type names `Lexer`.
    #[test]
    fn each_typed_receiver_binds_the_method_of_its_type() {
        let all = run(r#"const Parser = struct {
    lexer: Lexer,
    pub fn close(self: *Parser) void {
        self.lexer.deinit();
    }
};
fn param(l: *Lexer) void {
    l.deinit();
}
fn declared() void {
    var l: Lexer = Lexer.init();
    l.deinit();
}
fn initialised() void {
    var l = Lexer.init();
    l.deinit();
}
fn imported(l: *other.Lexer, k: *const other.Lexer) void {
    l.deinit();
    k.deinit();
}
"#);
        let want = |to: &str, why: &str| format!("{to} {why}");
        assert_eq!(
            from(&all, "Parser.close"),
            [want(
                &format!("{DEINIT} 0.8"),
                "method call resolved via typed property receiver"
            )]
        );
        assert_eq!(
            from(&all, "param"),
            [want(
                &format!("{DEINIT} 0.83"),
                "method call resolved via typed parameter receiver"
            )]
        );
        assert_eq!(
            from(&all, "declared"),
            [want(
                &format!("{DEINIT} 0.85"),
                "method call resolved via inferred receiver type"
            )]
        );
        assert_eq!(
            from(&all, "initialised"),
            [want(
                &format!("{DEINIT} 0.77"),
                "method call resolved via assigned returned receiver type"
            )]
        );
        assert_eq!(
            from(&all, "imported"),
            [want(
                "other.zig Lexer.deinit 0.83",
                "method call resolved via typed parameter receiver"
            )]
        );
        // `self.m()` keeps the enclosing type's rule.
        assert_eq!(
            from(&all, "Lexer.reset"),
            [format!(
                "{DEINIT} 0.9 method call on this/self resolved to the enclosing type"
            )]
        );
    }

    fn targets<'a>(all: &'a [String], caller: &str) -> Vec<&'a str> {
        from(all, caller)
            .into_iter()
            .map(|r| r.split(" 0.").next().unwrap())
            .collect()
    }

    // Two types with a method of the same name are told apart by the
    // receiver's type: `Buffer` from `Lexer`, and the `Lexer` of another
    // file from this one's.
    #[test]
    fn the_receiver_type_tells_namesakes_apart() {
        let all = run(r#"const Parser = struct {
    buf: Buffer,
    far: *other.Lexer,
    pub fn close(self: *Parser) void {
        self.buf.deinit();
    }
    pub fn drop(self: *Parser) void {
        self.far.deinit();
    }
};
fn param(b: *Buffer) void {
    b.deinit();
}
fn local() void {
    var b = Buffer.init();
    b.deinit();
}
const L = other;
fn aliased(l: L.Lexer) void {
    l.deinit();
}
"#);
        assert_eq!(targets(&all, "Parser.close"), ["lexer.zig Buffer.deinit"]);
        assert_eq!(targets(&all, "Parser.drop"), ["other.zig Lexer.deinit"]);
        assert_eq!(targets(&all, "param"), ["lexer.zig Buffer.deinit"]);
        assert_eq!(targets(&all, "local"), ["lexer.zig Buffer.deinit"]);
        assert_eq!(targets(&all, "aliased"), ["other.zig Lexer.deinit"]);
    }

    // Through pointers and optionals: `.?`, a capture, `.*`, `?*T` fields.
    #[test]
    fn pointers_and_optionals_reach_the_type() {
        let all = run(r#"const Parser = struct {
    next: ?*Lexer,
    pub fn close(self: *Parser) void {
        self.next.?.deinit();
    }
};
fn unwrap(o: ?*Lexer) void {
    o.?.deinit();
}
fn capture(o: ?*Lexer) void {
    if (o) |x| x.deinit();
}
fn loop(o: ?Lexer) void {
    while (o) |*x| {
        x.deinit();
    }
}
fn deref(p: *Lexer) void {
    p.*.deinit();
}
fn unwrapped() !void {
    const t = try Lexer.open();
    t.deinit();
}
fn caught() void {
    const t = Lexer.open() catch unreachable;
    t.deinit();
}
fn literal() void {
    const s = Lexer{ .pos = 1 };
    s.deinit();
}
fn copied(l: *Lexer) void {
    var c = l;
    c.deinit();
}
fn returned(l: *Lexer) void {
    var c = l.clone();
    c.deinit();
}
"#);
        for caller in [
            "Parser.close",
            "unwrap",
            "capture",
            "loop",
            "deref",
            "copied",
            "returned",
        ] {
            assert!(
                targets(&all, caller).contains(&DEINIT),
                "{caller}: {:?}",
                from(&all, caller)
            );
        }
        for caller in ["unwrapped", "caught", "literal"] {
            assert!(
                targets(&all, caller).contains(&DEINIT),
                "{caller}: {:?}",
                from(&all, caller)
            );
        }
    }

    // With no known type, no edge: a type the tree cannot read, a type
    // outside the repository, a known type that lacks the method, a value
    // whose layers a method call does not reach through.
    #[test]
    fn without_a_known_type_there_is_no_edge() {
        let all = run(r#"fn generic(x: anytype, comptime T: type, v: T) void {
    x.deinit();
    v.deinit();
}
fn slices(items: []Lexer, many: [*]Lexer) void {
    items[0].deinit();
    many[0].deinit();
    for (items) |it| it.deinit();
}
fn outside(a: std.mem.Allocator) void {
    a.deinit();
}
fn lacking(l: *Lexer, v: Lexer) void {
    l.flush();
    v.flush();
}
fn wrapped(o: ?*Lexer) void {
    o.deinit();
}
fn Make(comptime T: type) T {
    return undefined;
}
fn instance() void {
    var m = Make(Lexer);
    m.deinit();
}
"#);
        for caller in ["generic", "slices", "outside", "lacking", "wrapped"] {
            assert_eq!(from(&all, caller), Vec::<&str>::new(), "{caller}");
        }
        assert_eq!(targets(&all, "instance"), ["lexer.zig Make"]);
    }

    // A method a `usingnamespace` in the type brings in binds; a call in a
    // function nested in another is the nested function's own.
    #[test]
    fn usingnamespace_methods_and_nested_functions() {
        let all = calls(&[
            (
                "lexer.zig",
                r#"const Mixin = struct {
    pub fn deinit(self: *Lexer) void {
        _ = self;
    }
};
pub const Lexer = struct {
    pub usingnamespace Mixin;
};
pub const Buffer = struct {
    pub fn deinit(self: *Buffer) void {
        _ = self;
    }
};
fn outer(l: *Lexer) void {
    const Inner = struct {
        fn run(b: *Buffer) void {
            b.deinit();
        }
    };
    _ = Inner;
    l.deinit();
}
"#,
            ),
        ]);
        assert_eq!(targets(&all, "outer"), ["lexer.zig Mixin.deinit"]);
        let run: Vec<_> = all
            .iter()
            .filter(|r| r.contains("run -> "))
            .map(|r| r.split(" 0.").next().unwrap().rsplit(" -> ").next().unwrap())
            .collect();
        assert_eq!(run, ["lexer.zig Buffer.deinit"], "{all:?}");
    }
}
