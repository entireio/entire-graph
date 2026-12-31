//! Rust method calls on a place whose declared type decides them: the
//! method of a known type, or a trait's method with its implementations.
use super::*;
use crate::edges::rust_world::{At, Call, Resolver, Through};
use crate::syntax::rust_receivers::places::{Bare, Site};

/// Whether a `(` after `before` opens the arguments of a call.
fn argument_list(before: &str) -> bool {
    let before = before.trim_end();
    if before.ends_with("=>") || before.ends_with("->") {
        return false;
    }
    let start = before
        .rfind(|c: char| !c.is_alphanumeric() && c != '_')
        .map_or(0, |i| i + 1);
    match before.get(start..) {
        Some("") | None => before.ends_with(['>', ')', ']', '!', '?']),
        Some(word) => !matches!(
            word,
            "as" | "break"
                | "else"
                | "if"
                | "in"
                | "let"
                | "match"
                | "mut"
                | "ref"
                | "return"
                | "while"
                | "yield"
        ),
    }
}

impl<'a> Calls<'a> {
    pub(super) fn with_rust_world<R>(&self, read: impl FnOnce(&Resolver<'_>) -> R) -> R {
        read(&Resolver {
            inv: self.modules.inventory(),
            registry: self.modules.rust_registry(),
            world: self.rust_world,
            facts: &|path| self.rust_facts(path),
        })
    }

    fn rust_symbol(&self, at: At) -> &'a Symbol {
        &self.modules.inventory().files[at.0 as usize].symbols[at.1 as usize]
    }

    /// Visit the calls in `from` that declared types decide, each with the
    /// offset in `block` of its method name.
    fn rust_sites(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        path: bool,
        visit: &mut dyn FnMut(&Site, usize, Call),
    ) {
        let Some(facts) = self.rust_facts(&self.source.path) else {
            return;
        };
        let content = &self.source.content;
        let text = |r: &std::ops::Range<usize>| std::str::from_utf8(content.get(r.clone())?).ok();
        let sites = &facts.places.sites;
        let first = sites.partition_point(|s| s.method.start < offset);
        self.with_rust_world(|world| {
            let Some(file) = world.file(&self.source.path) else {
                return;
            };
            for site in sites[first..]
                .iter()
                .take_while(|s| s.method.end <= offset + block.len())
            {
                let at = site.method.start - offset;
                // As for chains: the text must be the tree's, unmasked.
                if path && !site.path
                    || text(&site.method) != Some(&site.name)
                    || block.get(at..at + site.name.len()) != Some(&site.name)
                    || self.rust_shadowed(&facts, site.method.start)
                {
                    continue;
                }
                // A function nested in this one makes its own calls.
                let nested = site.function.as_ref().is_some_and(|f| {
                    from.source_end_byte > from.source_start_byte && f.end != from.source_end_byte
                });
                match world.call(file, &facts, site) {
                    Call::Undecided => {}
                    _ if nested => visit(site, at, Call::Nothing),
                    call => visit(site, at, call),
                }
            }
        });
    }

    /// `block` without the function names of the path calls declared types
    /// decide, such as `T::make()`: they are not calls of whatever else the
    /// file names `make`. `None` when it holds none.
    pub(in crate::edges::full_calls) fn rust_typed_paths(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
    ) -> Option<String> {
        if from.language != "Rust" || !block.contains("::") {
            return None;
        }
        let mut names = Vec::new();
        self.rust_sites(from, block, offset, true, &mut |site, at, _| {
            names.push(at..at + site.name.len());
        });
        if names.is_empty() {
            return None;
        }
        let mut out = String::with_capacity(block.len());
        let mut end = 0;
        for name in names {
            if name.start < end {
                continue;
            }
            out.push_str(&block[end..name.start]);
            out.extend(std::iter::repeat_n(' ', name.len()));
            end = name.end;
        }
        out.push_str(&block[end..]);
        Some(out)
    }

    /// Emit the calls in `from` that declared types decide. The result
    /// holds the offset in `block` of each decided method name, which the
    /// passes that read names must leave alone.
    pub(super) fn rust_typed_calls(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) -> HashSet<usize> {
        let mut decided = HashSet::new();
        let content = &self.source.content;
        self.rust_sites(from, block, offset, false, &mut |site, at, call| {
            decided.insert(at);
            let (method, others, inherited, through) = match call {
                Call::Undecided | Call::Nothing => return,
                Call::Method {
                    method,
                    inherited,
                    through,
                } => (method, Vec::new(), inherited, through),
                Call::Trait(reach, through) => {
                    (reach.method, reach.implementations, false, through)
                }
            };
            let (confidence, reason) = match through {
                Through::Own => (
                    0.9,
                    "method call on this/self resolved to the enclosing type",
                ),
                Through::Parameter => Source::Parameter.receiver_call(),
                Through::Local => Source::Local.receiver_call(),
                Through::Field => (0.81, "method call resolved from declared receiver type"),
                Through::Result => Source::Factory.receiver_call(),
                Through::Path | Through::Named => {
                    (0.82, "static method call resolved to the named type")
                }
            };
            let detail = content
                .get(site.call.clone())
                .and_then(|call| std::str::from_utf8(call).ok())
                .unwrap_or(&site.name);
            let detail = detail.split_whitespace().collect::<String>();
            let mut send = |at: At, confidence: f64, reason: &str, resolution: &str| {
                let to = self.rust_symbol(at);
                if to.id == from.id {
                    return;
                }
                let mut r =
                    resolved_call(from, to, confidence, reason, scope(from, to), resolution);
                evidence(&mut r, from, "call_site", &detail);
                if let Some(output) = self.sites {
                    output.token(&r, &site.name, site.method.start);
                }
                emit(r);
            };
            if through == Through::Named {
                // The path names the declaration: as sure as a call by a
                // plain name.
                let to = self.rust_symbol(method);
                if to.file_path == from.file_path {
                    let reason = "direct call expression resolved to same-file symbol";
                    send(method, 0.92, reason, "exact");
                } else {
                    let reason = "direct call expression resolved through import path";
                    send(method, 0.86, reason, "import_resolved");
                }
            } else if inherited {
                let reason = format!("{reason}{INHERITED}");
                send(method, confidence.min(0.82), &reason, "type_inferred");
            } else {
                send(method, confidence, reason, "type_inferred");
            }
            for to in others {
                send(to, confidence.min(0.7), INTERFACE_IMPL, "type_inferred");
            }
        });
        decided
    }

    /// Emit the calls `from` makes of the function items directly in it,
    /// called or passed on as arguments, which a scan by name cannot tell
    /// from their declarations. Returns the names this decides: a call where
    /// a variable or an import hides the function is none of it, and one
    /// outside the function's block is one of a function around `from`, or
    /// of the one the file imports under that name.
    pub(in crate::edges::full_calls) fn rust_nested_calls(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) -> HashSet<String> {
        if block.matches("fn ").nth(1).is_none() {
            return HashSet::new();
        }
        let masked = crate::edges::resolver::masked(block);
        let declared: HashSet<&str> = re!(r"\bfn\s+([A-Za-z_]\w*)")
            .captures_iter(&masked)
            .filter_map(|c| Some(c.get(1)?.as_str()))
            .collect();
        let mut inner: Vec<&Symbol> = declared
            .into_iter()
            .filter_map(|name| self.file.get(name))
            .flatten()
            .copied()
            .filter(|s| {
                matches!(s.kind.as_str(), "function" | "method")
                    && s.id != from.id
                    && from.source_start_byte <= s.source_start_byte
                    && s.source_end_byte <= from.source_end_byte
            })
            .collect();
        inner.sort_by_key(|s| (s.source_start_byte, std::cmp::Reverse(s.source_end_byte)));
        inner.dedup_by_key(|s| &s.id);
        let mut end = 0;
        inner.retain(|s| {
            let direct = s.source_start_byte >= end;
            end = end.max(s.source_end_byte);
            direct
        });
        let named: HashSet<&str> = inner
            .iter()
            .filter(|s| s.kind == "function")
            .map(|s| s.name.as_str())
            .collect();
        let by_end: HashMap<(&str, usize), &Symbol> = inner
            .iter()
            .map(|s| ((s.name.as_str(), s.source_end_byte), *s))
            .collect();
        let mut found = HashSet::new();
        let mut sites: BTreeMap<(&str, usize), (&Symbol, Vec<usize>)> = BTreeMap::new();
        if named.is_empty() {
            return found;
        }
        // Without the tree the names are left to the scan.
        let Some(facts) = self.rust_facts(&from.file_path) else {
            return found;
        };
        // The one function of a name outside every function of this file.
        let mut outside: HashMap<&str, Option<&Symbol>> = HashMap::new();
        let mut imported: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        // The brackets around the text read so far: whether each is the
        // argument list of a call, not a tuple, an array or a block.
        let mut around: Vec<bool> = Vec::new();
        let mut read = 0;
        for word in re!(r"\b[A-Za-z_]\w*").find_iter(&masked) {
            if !named.contains(word.as_str()) {
                continue;
            }
            let at = word.start();
            for (i, c) in masked[read..at].bytes().enumerate() {
                match c {
                    b'(' => around.push(argument_list(&masked[..read + i])),
                    b'[' | b'{' => around.push(false),
                    b')' | b']' | b'}' => {
                        around.pop();
                    }
                    _ => {}
                }
            }
            read = at;
            let before = masked[..at].trim_end();
            let after = masked[word.end()..].trim_start();
            // `apply(name, x)` hands it on, to be called there.
            let used = after.starts_with('(')
                || after
                    .strip_prefix("::")
                    .is_some_and(|rest| rest.trim_start().starts_with('<'))
                || around.last() == Some(&true)
                    && before.ends_with(['(', ','])
                    && after.starts_with([',', ')']);
            let last = inner.partition_point(|s| s.source_start_byte <= offset + at);
            if !used
                || before.ends_with(['.', ':'])
                || before.ends_with("fn") && before.len() < at
                || last > 0 && offset + at < inner[last - 1].source_end_byte
            {
                continue;
            }
            let name = word.as_str();
            found.insert(name.to_owned());
            let to = match facts.places.bare(name, offset + at) {
                Bare::Function(end) => by_end.get(&(name, end)).copied(),
                Bare::Other => None,
                Bare::Outside => {
                    let mut all = self.file.get(name).into_iter().flatten().filter(|s| {
                        s.kind == "function" && !facts.places.in_block(name, s.source_end_byte)
                    });
                    match (self.bindings.contains_key(name), outside.get(name)) {
                        (_, Some(&found)) => found,
                        // The scan would take the nested function for it.
                        (true, None) if all.next().is_none() => {
                            imported.entry(name).or_default().push(at);
                            None
                        }
                        (bound, None) => {
                            let only = all.next().filter(|_| !bound && all.next().is_none());
                            *outside.entry(name).or_insert(only.copied())
                        }
                    }
                }
            };
            if let Some(to) = to {
                let site = sites.entry((name, to.source_start_byte));
                site.or_insert_with(|| (to, Vec::new())).1.push(at);
            }
        }
        for ((name, _), (to, at)) in sites {
            let mut r = resolved_call(
                from,
                to,
                0.92,
                "direct call expression resolved to same-file symbol",
                "file",
                "exact",
            );
            evidence(&mut r, from, "call_site", name);
            if let Some(output) = self.sites {
                output.record_offsets(&r, name, offset, at);
            }
            emit(r);
        }
        for (name, at) in imported {
            let Some(binding) = self.bindings.get(name) else {
                continue;
            };
            let mut send = |r: Relation| {
                if let Some(output) = self.sites {
                    output.record_offsets(&r, name, offset, at.iter().copied());
                }
                emit(r);
            };
            let member = binding.member.as_deref().unwrap_or(name);
            let targets = self.bound_targets(Some(from), member, false, Some(binding), None);
            if targets.is_empty() {
                for module in &binding.raw {
                    external(from, module, name, name, &mut send);
                }
            }
            for mut r in targets {
                self.call_site(&mut r, Some(from), name);
                send(r);
            }
        }
        found
    }

    /// The default method a trait gives the Rust type `owner`.
    pub(super) fn rust_default_method(
        &self,
        from: &Symbol,
        owner: &str,
        name: &str,
    ) -> Option<&'a Symbol> {
        if from.language != "Rust" {
            return None;
        }
        self.with_rust_world(|world| world.default_method(owner, name))
            .map(|at| self.rust_symbol(at))
    }

    /// A call resolved by name to a trait's method can run any
    /// implementation: one relation for each.
    pub(super) fn rust_implementations(&self, call: &Relation, emit: &mut dyn FnMut(Relation)) {
        // Only a receiver whose type is known is one of the trait; a default
        // method called on a type that inherits it has one target.
        if call.kind != "CALLS"
            || call.resolution != "type_inferred"
            || call.reason.ends_with(INHERITED)
        {
            return;
        }
        for at in self.with_rust_world(|world| world.implementations(&call.to_id)) {
            let to = self.rust_symbol(at);
            if to.id != call.from_id {
                let mut r = call.clone();
                r.to_id = to.id.clone();
                r.confidence = r.confidence.min(0.7);
                r.reason = INTERFACE_IMPL.into();
                r.resolution = "type_inferred".into();
                emit(r);
            }
        }
    }
}
