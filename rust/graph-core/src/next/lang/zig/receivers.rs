//! Zig method calls on a value whose type the syntax tree spells: a
//! parameter `l: *Lexer`, a local `var l: Lexer = ...` or `var l =
//! Lexer.init()`, a field `self.lexer`, through pointers (`*T`, `.*`) and
//! optionals (`?T`, `.?`, `if (o) |x|`). A type is a container: a struct,
//! enum, union or opaque type, or a whole file, as `@import("Lexer.zig")`
//! names one. The receiver's type gives one of three answers (see
//! `zig_paths`):
//!
//! - Known: a type of the workspace. The call binds to its method, also one
//!   a `usingnamespace` in it brings in; a type that lacks the method gives
//!   no edge.
//! - Outside: a type outside the repository (`std.mem.Allocator`): no edge.
//! - Unknown: no binding, or a type the tree cannot read (`anytype`, a
//!   `comptime T: type` parameter, a package's type, a generic instance, a
//!   slice): the text receiver scan decides, as without this pass.
use super::*;
use crate::syntax::zig_paths::{Facts, Layer, Receiver, Root, Step, Value, ValueType};
use zig_paths::{Named, Paths};

// The bindings, calls and fields one receiver is followed through at most.
const HOPS: usize = 8;

// A container that is the type of a value.
#[derive(Clone, Copy)]
enum Owner<'s> {
    Type(&'s Symbol),
    // A whole file: its file-level fields and functions are the type's.
    File(&'s File),
}

impl<'s> Owner<'s> {
    fn path(self) -> &'s str {
        match self {
            Owner::Type(ty) => &ty.file_path,
            Owner::File(file) => &file.path,
        }
    }

    fn symbol(self) -> Option<&'s Symbol> {
        match self {
            Owner::Type(ty) => Some(ty),
            Owner::File(_) => None,
        }
    }
}

enum Answer<'s> {
    Known {
        owner: Owner<'s>,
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

fn function(s: &Symbol) -> bool {
    matches!(s.kind.as_str(), "function" | "method")
}

// Whether the method calls of `from` are bound by their receiver's type: a
// function's, a method's or a test's.
fn typed(from: &Symbol) -> bool {
    matches!(from.kind.as_str(), "function" | "method" | "test")
}

/// What the tree decides for one method call on a value.
pub(in crate::edges) enum Decided {
    /// The method of the receiver's type: its id and the name it declares,
    /// which differs from the call's when an alias in the type names it
    /// (`pub const deinit = Impl.cleanup`); how the type was found; and
    /// whether the receiver is a bare `self` or `this`.
    To {
        id: String,
        name: String,
        source: Source,
        bare: bool,
    },
    /// No edge: a type outside the repository, one that lacks the method,
    /// or one that declares it as no function the tree reads.
    Nothing,
}

/// What the tree decides for each method call on a value in a Zig file, by
/// the byte offset of its member name. A call it cannot tell has no entry.
pub(in crate::edges) type ZigSites = HashMap<usize, Decided>;

impl<'a> Calls<'a> {
    // The decisions for the calls of this source file, made once for every
    // pass that reads them.
    fn zig_sites(&self) -> &ZigSites {
        self.zig_sites.get_or_init(|| {
            let mut sites = HashMap::new();
            let Some((file, facts)) = self.type_imports.zig_file(&self.source.path) else {
                return sites;
            };
            // Past the walk limit a binding may be missing.
            if facts.cut {
                return sites;
            }
            let paths = Paths::new(self.type_imports, self.global);
            for (at, method, receiver) in &facts.receivers {
                if let Some(decided) = self.zig_decide(&paths, file, facts, method, receiver) {
                    sites.insert(*at, decided);
                }
            }
            sites
        })
    }

    /// Whether the syntax tree decides the Zig method call in `from` whose
    /// member name starts at byte `at` of the file: the call is then no
    /// call of a bare name of that member.
    pub(in crate::edges) fn zig_typed_site(&self, from: Option<&Symbol>, at: usize) -> bool {
        from.is_some_and(typed) && self.zig_sites().contains_key(&at)
    }

    // What the tree decides for the call of `method` on `receiver`, or
    // `None` when it cannot tell.
    fn zig_decide(
        &self,
        paths: &Paths<'_, 'a>,
        file: &'a File,
        facts: &Facts,
        method: &str,
        receiver: &Receiver,
    ) -> Option<Decided> {
        let (owner, source) = match self.zig_receiver(paths, file, facts, receiver, 0) {
            Answer::Known {
                owner,
                layers,
                source,
            } if callable(&layers) => (owner, source),
            Answer::Gone => return Some(Decided::Nothing),
            _ => return None,
        };
        let bare = receiver.steps.is_empty() && matches!(receiver.name.as_str(), "self" | "this");
        match paths.member(owner.path(), owner.symbol(), method) {
            Named::To(to) if function(to) => Some(Decided::To {
                id: to.id.clone(),
                name: to.name.clone(),
                source,
                bare,
            }),
            Named::Absent | Named::Outside => Some(Decided::Nothing),
            // The type declares the member itself, as an alias of something
            // the tree cannot read or of no function, or as a value: no
            // other function is the target, and none is known.
            _ if paths.declares(owner.path(), owner.symbol(), method) => Some(Decided::Nothing),
            _ => None,
        }
    }

    /// Emit the call edges of the Zig method calls in `from` whose
    /// receiver's type the syntax tree decides, and return the byte offset
    /// of the method name of each such call, Known or Outside alike, which
    /// the text receiver scan leaves alone. A bare `self.m()` that the tree
    /// binds to the method the scan's rule for `self` finds in the
    /// enclosing type is left to that rule.
    pub(super) fn zig_typed_calls(
        &self,
        idx: &Index<'_>,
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
        if facts.cut || !typed(from) {
            return decided;
        }
        let span =
            from.source_start_byte.max(offset)..from.source_end_byte.min(offset + block.len());
        // The function declarations that start in `from`, in source order:
        // its own, then each declared inside it, which makes its own calls.
        let first = facts
            .signatures
            .partition_point(|(decl, _)| decl.start < from.source_start_byte);
        let mut declared = facts.signatures[first..]
            .iter()
            .map(|(decl, _)| decl)
            .take_while(|decl| decl.start < from.source_end_byte)
            .filter(|decl| decl.end <= from.source_end_byte);
        if from.kind != "test" {
            declared.next();
        }
        // Their spans, merged, as nested declarations overlap.
        let mut nested: Vec<std::ops::Range<usize>> = vec![];
        for decl in declared {
            match nested.last_mut() {
                Some(last) if decl.start < last.end => last.end = last.end.max(decl.end),
                _ => nested.push(decl.clone()),
            }
        }
        let sites = self.zig_sites();
        let first = facts
            .receivers
            .partition_point(|(at, _, _)| *at < span.start);
        let mut inside = nested.iter().peekable();
        // One edge per target, from its strongest site, and the method name
        // of each site that calls it.
        let mut edges: Vec<(Relation, Vec<(&str, usize)>)> = vec![];
        for (at, method, receiver) in facts.receivers[first..]
            .iter()
            .take_while(|(at, _, _)| *at < span.end)
        {
            let Some(site) = sites.get(at) else {
                continue;
            };
            let at = *at;
            while inside.next_if(|d| d.end <= at).is_some() {}
            if inside.peek().is_some_and(|d| d.start <= at) {
                continue;
            }
            let (to, source, bare) = match site {
                Decided::To {
                    id,
                    name,
                    source,
                    bare,
                } => {
                    // The method the decision names, found by the name it
                    // declares, never by the call's spelling.
                    let Some(to) = self.named(name).find(|s| s.id == *id) else {
                        continue;
                    };
                    (to, *source, *bare)
                }
                Decided::Nothing => {
                    decided.insert(at);
                    continue;
                }
            };
            // The scan's rule for `self` binds only the methods its index
            // holds in a container type under the name the call spells: not
            // a function an enum declares, nor one at the level of a file
            // used as a type, nor one an alias names.
            if bare
                && to.name == *method
                && !from.container_id.is_empty()
                && idx
                    .lookup(&from.container_id, &to.name)
                    .is_some_and(|(m, _)| m.id == to.id)
            {
                continue;
            }
            decided.insert(at);
            if to.id == from.id {
                continue;
            }
            let (score, why) = source.receiver_call();
            let spelled = String::from_utf8_lossy(&file.content[receiver.at..at]);
            let call = Site {
                receiver: spelled.trim_end().trim_end_matches('.').trim_end(),
                method,
                arg_open: None,
                resolved: true,
            };
            let edge = call.call(from, to, score, why, "type_inferred");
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
                for (method, at) in sites {
                    output.token(&edge, method, at);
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
        let owner = match paths.value_type(file, &ty.path) {
            Named::To(owner) if is_type(owner) => Owner::Type(owner),
            Named::File(path) => match self.type_imports.zig_file(path) {
                Some((file, _)) => Owner::File(file),
                None => return Answer::Unknown,
            },
            Named::Outside | Named::Absent => return Answer::Gone,
            _ => return Answer::Unknown,
        };
        Answer::Known {
            owner,
            layers: ty.layers.clone(),
            source,
        }
    }

    // The type of the field `name` of the container `owner`: one declared
    // directly in the container of its type, or at the level of its file.
    fn zig_field(&self, paths: &Paths<'_, 'a>, owner: Owner<'a>, name: &str) -> Answer<'a> {
        let Some((file, facts)) = self.type_imports.zig_file(owner.path()) else {
            return Answer::Unknown;
        };
        if facts.cut {
            return Answer::Unknown;
        }
        let body = match owner {
            Owner::Type(ty) => match facts.body(ty.source_start_byte..ty.source_end_byte) {
                Some(body) => body.clone(),
                None => return Answer::Unknown,
            },
            Owner::File(_) => 0..file.content.len(),
        };
        let mut fields = facts
            .fields
            .get(name)
            .into_iter()
            .flatten()
            .filter(|(scope, _)| *scope == body);
        match (fields.next(), fields.next()) {
            (Some((_, Some(ty))), None) => {
                self.zig_spelled(paths, file, facts, ty, Source::Property)
            }
            _ => Answer::Unknown,
        }
    }

    // The function the callee `callee` of a call in `file` names: what a
    // path names (`Lexer.init()`, `L.make()`), a method of a value's type
    // (`l.clone()`), or a function of the file's containers (`make()`).
    fn zig_callee(
        &self,
        paths: &Paths<'_, 'a>,
        file: &'a File,
        facts: &Facts,
        callee: &Receiver,
        hops: usize,
    ) -> Option<&'a Symbol> {
        let binding = facts.binding(&callee.name, callee.at);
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
            return match paths.member(owner.path(), owner.symbol(), method) {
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
