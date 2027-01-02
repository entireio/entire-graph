//! Collect flow facts for one declaration, order them, then merge evidence
//! per directed edge before passing records to the snapshot-wide deduplicator.
use super::*;
use std::collections::BTreeMap;
#[path = "flows/patterns.rs"]
mod patterns;
use patterns::*;
// Identical evidence may occur at several lexically distinct calls.
type Facts = BTreeMap<(String, &'static str, String), Vec<usize>>;
fn clean(s: &str) -> &str {
    let s = s.trim();
    s.strip_prefix('$').unwrap_or(s)
}
fn capture<'a>(c: &regex::Captures<'a>, n: usize) -> &'a str {
    c.get(n).map_or("", |m| clean(m.as_str()))
}
fn arguments(s: &str) -> impl Iterator<Item = &str> {
    s.split(',').map(clean).filter(|s| !s.is_empty())
}
fn ignored(n: &str) -> bool {
    matches!(
        n,
        "" | "if" | "for" | "while" | "switch" | "return" | "new" | "function"
    )
}
pub(super) fn params(s: &Symbol) -> HashSet<&str> {
    if let Some(names) = &s.parameter_names {
        return names
            .iter()
            .map(|n| clean(n))
            .filter(|n| !matches!(*n, "" | "self" | "this"))
            .collect();
    }
    let Some((_, tail)) = s.signature.split_once('(') else {
        return HashSet::new();
    };
    let Some((args, _)) = tail.rsplit_once(')') else {
        return HashSet::new();
    };
    arguments(args)
        .filter_map(|part| {
            let first = part
                .split('=')
                .next()?
                .trim()
                .trim_start_matches("...")
                .split_whitespace()
                .next()?;
            let n = clean(first.split(':').next()?);
            (!matches!(n, "" | "self" | "this")).then_some(n)
        })
        .collect()
}
fn line_at(text: &str, pos: usize) -> &str {
    let start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    text[start..].split('\n').next().unwrap_or_default()
}
fn fallback(line: &str) -> bool {
    [" || ", " ?? ", " or "].iter().any(|op| line.contains(op))
        || line.contains(" if ") && line.contains(" else ")
}
// Classify right-hand sides once for all the body scans. These are
// necessary conditions only. The regexes still decide matches, ordering
// and offsets, including malformed input and Unicode identifiers.
#[derive(Default)]
struct Assignments {
    any: bool,
    call: bool,
    alias: bool,
    property: bool,
    object: bool,
    collection: bool,
    constructor: bool,
}

impl Assignments {
    fn scan(text: &str) -> Self {
        let mut found = Self::default();
        for (pos, _) in text.match_indices('=') {
            found.any = true;
            let rhs = text[pos + 1..].trim_start().as_bytes();
            match rhs.first() {
                Some(b'{') => found.object = true,
                Some(b'[') => found.collection = true,
                Some(c)
                    if c.is_ascii_alphabetic() || matches!(*c, b'_' | b'$') || !c.is_ascii() =>
                {
                    let n = rhs
                        .iter()
                        .take_while(|c| c.is_ascii_alphanumeric() || matches!(**c, b'_' | b'$'))
                        .count();
                    let (word, rest) = rhs.split_at(n);
                    if rest.first().is_some_and(|b| !b.is_ascii()) {
                        // Unicode continuation, letter or whitespace. Keep
                        // all the identifier expressions eligible.
                        found.alias = true;
                        found.call = true;
                        found.property = true;
                        found.constructor = true;
                        continue;
                    }
                    found.call |= word == b"await" || rest.trim_ascii_start().starts_with(b"(");
                    found.constructor |= word == b"new";
                    found.property |= matches!(rest.first(), Some(b'.' | b'['));
                    found.alias |= matches!(
                        rest.iter().find(|c| !matches!(**c, b' ' | b'\t')),
                        None | Some(b';' | b'\r' | b'\n')
                    );
                }
                _ => (),
            }
        }
        found
    }
}

fn collect(text: &str, from: &Symbol, out: &mut Facts) {
    let assignments = Assignments::scan(text);
    return_flows(text, &from.language, &assignments, out);
    forwarding(text, from, &assignments, out);
}

fn return_flows(text: &str, lang: &str, assignments: &Assignments, out: &mut Facts) {
    if !text.contains("return") {
        return;
    }
    for c in return_call().captures_iter(text) {
        let (Some(c_whole), Some(c_group1)) = (c.get(0), c.get(1)) else {
            continue;
        };
        let n = capture(&c, 1);
        if !fallback(line_at(text, c_whole.start())) {
            out.entry((n.into(), "return_flow", n.into()))
                .or_default()
                .push(c_group1.start());
        }
    }
    let mut events = Vec::new();
    let (ternary, py, logical, or) = match lang {
        "Go" | "Rust" | "Bash" => (false, false, true, false),
        "Python" => (false, true, false, true),
        "JavaScript" | "TypeScript" | "Java" | "C#" | "Swift" | "Dart" => {
            (true, false, true, false)
        }
        "C" | "C++" | "Ruby" | "PHP" | "Perl" => (true, false, true, true),
        "Kotlin" | "Scala" | "Elixir" => (false, false, true, true),
        "Lua" => (false, false, false, true),
        _ => (true, true, true, true),
    };
    for (enabled, ret, assign, kind, assigned_kind) in [
        (
            ternary && text.contains('?'),
            ternary_return_call(),
            ternary_assign_call(),
            "conditional_return_flow",
            "conditional_assigned_return_flow",
        ),
        (
            py && text.contains("if"),
            python_if_return(),
            python_if_assign(),
            "conditional_return_flow",
            "conditional_assigned_return_flow",
        ),
        (
            logical && (text.contains("||") || text.contains("??")),
            js_fallback_return(),
            js_fallback_assign(),
            "fallback_return_flow",
            "fallback_assigned_return_flow",
        ),
        (
            or && text.contains("or"),
            python_or_return(),
            python_or_assign(),
            "fallback_return_flow",
            "fallback_assigned_return_flow",
        ),
    ] {
        if !enabled {
            continue;
        }
        for c in ret.captures_iter(text) {
            for i in [1, 2] {
                let Some(token) = c.get(i) else {
                    continue;
                };
                let n = capture(&c, i);
                out.entry((n.into(), kind, n.into()))
                    .or_default()
                    .push(token.start());
            }
        }
        if !assignments.any {
            continue;
        }
        for c in assign.captures_iter(text) {
            let (Some(c_whole), Some(c_group2), Some(c_group3)) = (c.get(0), c.get(2), c.get(3))
            else {
                continue;
            };
            events.push((
                c_whole.start(),
                capture(&c, 1),
                assigned_kind,
                [
                    (capture(&c, 2), c_group2.start()),
                    (capture(&c, 3), c_group3.start()),
                ],
            ))
        }
    }
    if !assignments.any {
        return;
    }
    let mut assigned = HashMap::new();
    if assignments.call {
        for c in assign_call().captures_iter(text) {
            let Some(c_group2) = c.get(2) else {
                continue;
            };
            let Some(c_match0) = c.get(0) else {
                continue;
            };
            let pos = c_match0.start();
            let (v, n) = (capture(&c, 1), capture(&c, 2));
            events.push((pos, v, "", [(n, c_group2.start()), ("", 0)]));
            let line = line_at(text, pos);
            if !fallback(line) && !line.contains('?') {
                assigned.insert(v, (n, c_group2.start()));
            }
        }
        if text.contains(['[', ',']) {
            for c in destructured_assign_call().captures_iter(text) {
                let (Some(c_whole), Some(c_group3)) = (c.get(0), c.get(3)) else {
                    continue;
                };
                let Some(vars) = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()) else {
                    continue;
                };
                for v in arguments(vars) {
                    let mut v = v.trim_start_matches("...");
                    if v.contains(['{', '}', '[', ']', '=', ':']) {
                        let mut ids = destructured_assignment_variables().find_iter(v);
                        let Some(id) = ids.next() else { continue };
                        if ids.next().is_some() {
                            continue;
                        }
                        v = id.as_str()
                    }
                    if v != "_" && destructured_assignment_variables_re2().is_match(v) {
                        events.push((
                            c_whole.start(),
                            v,
                            "destructured_assigned_return_flow",
                            [(capture(&c, 3), c_group3.start()), ("", 0)],
                        ));
                    }
                }
            }
        }
    }
    let mut simple = HashMap::new();
    for (property, pattern) in [(false, return_var()), (true, return_property())] {
        if property && (assigned.is_empty() || !text.contains('.'))
            || !property && events.is_empty()
        {
            continue;
        }
        for c in pattern.captures_iter(text) {
            let Some(m) = c.get(0) else {
                continue;
            };
            if text[m.end()..]
                .trim_start_matches([' ', '\t'])
                .starts_with(['.', '(', '-', '['])
            {
                continue;
            }
            let var = capture(&c, 1);
            if let Some(&(n, offset)) = assigned.get(var) {
                if property {
                    simple.insert(
                        (n, true),
                        (
                            "assigned_property_return_flow",
                            format!("{n} -> {var}.{}", capture(&c, 2)),
                            vec![offset],
                        ),
                    );
                } else {
                    simple.insert(
                        (n, false),
                        (
                            "assigned_return_flow",
                            format!("{n} -> {var}"),
                            vec![offset],
                        ),
                    );
                }
            }
            if !property {
                if let Some(&(_, _, kind, callees)) = events
                    .iter()
                    .filter(|(pos, v, ..)| *v == var && *pos <= m.start())
                    .max_by_key(|(pos, _, k, _)| (*pos, !k.is_empty()))
                {
                    for (n, offset) in callees {
                        if !kind.is_empty() && !n.is_empty() {
                            out.entry((n.into(), kind, format!("{n} -> {var}")))
                                .or_default()
                                .push(offset);
                        }
                    }
                }
            }
        }
    }
    if text.contains("else") {
        for c in branch_assigned_return_flows_branch().captures_iter(text) {
            let v = capture(&c, 3);
            branch_assignments(&c, v, |n, offset| {
                let kind = "branch_assigned_return_flow";
                let detail = format!("{n} -> {v}");
                let entry = simple.entry((n, false)).or_default();
                if entry.0 != kind || entry.1 != detail {
                    *entry = (kind, detail, vec![]);
                }
                entry.2.push(offset);
            });
        }
    }
    for ((n, _), (kind, detail, offsets)) in simple {
        out.insert((n.into(), kind, detail), offsets);
    }
}
fn property<'a>(arg: &'a str, params: &HashSet<&str>) -> Option<(&'a str, String)> {
    if arg.ends_with(']') {
        if let Some(c) = forwarded_parameter_property_re2().captures(arg) {
            let name = c.get(1)?.as_str();
            let index = c.iter().skip(2).flatten().next()?.as_str();
            return params
                .contains(name)
                .then(|| (name, format!("{name}[{index}]")));
        }
        let c = forwarded_parameter_property_re3().captures(arg)?;
        let name = c.get(1)?.as_str();
        return params.contains(name).then(|| (name, format!("{name}[]")));
    }
    let (name, _) = arg.split_once('.')?;
    (params.contains(name) && forwarded_parameter_property().is_match(arg))
        .then(|| (name, arg.to_owned()))
}

fn literal<'a, 'b: 'a>(
    fields: &'a str,
    collection: bool,
    origin: impl Fn(&str) -> Option<&'b str> + 'a,
) -> impl Iterator<Item = &'b str> + 'a {
    arguments(fields).filter_map(move |field| {
        origin(if collection {
            field
        } else {
            clean(
                field
                    .rsplit_once(':')
                    .map_or_else(|| field.trim_start_matches("..."), |x| x.1),
            )
        })
    })
}

fn forwarding(text: &str, s: &Symbol, assignments: &Assignments, out: &mut Facts) {
    let params = params(s);
    if params.is_empty() {
        return;
    }
    let dot = text.contains('.');
    let callback = dot && (text.contains("=>") || text.contains("function"));
    let mut sites = calls(text)
        .filter(|(n, args, _)| !args.is_empty() && !ignored(n) && *n != s.name)
        .peekable();
    if sites.peek().is_none() && !callback {
        return;
    }
    let mut aliases = HashMap::new();
    let mut properties = HashMap::new();
    let mut destructured = HashMap::new();
    let mut containers: HashMap<&str, Vec<(&str, bool)>> = HashMap::new();
    if assignments.any {
        if assignments.alias {
            for c in alias_assign().captures_iter(text) {
                let (alias, src) = (capture(&c, 1), capture(&c, 2));
                let origin = if params.contains(src) {
                    src
                } else if let Some(&v) = aliases.get(src) {
                    v
                } else {
                    continue;
                };
                if origin != alias {
                    aliases.insert(alias, origin);
                }
            }
        }
        if assignments.property {
            for c in parameter_property_alias_forwarding_flows_assignment().captures_iter(text) {
                let alias = capture(&c, 1);
                if let Some((n, detail)) = property(capture(&c, 2), &params) {
                    if n != alias {
                        properties.insert(alias, detail);
                    }
                }
            }
        }
        if text.contains('{')
            && (text.contains("const") || text.contains("let") || text.contains("var"))
        {
            for c in destructured_param_alias().captures_iter(text) {
                let n = capture(&c, 2);
                if !params.contains(n) {
                    continue;
                }
                for field in arguments(capture(&c, 1)) {
                    let alias = clean(
                        field
                            .split('=')
                            .next()
                            .unwrap_or_default()
                            .rsplit(':')
                            .next()
                            .unwrap_or_default()
                            .trim_start_matches("..."),
                    );
                    if alias != n && destructured_assignment_variables_re2().is_match(alias) {
                        destructured.insert(alias, n);
                    }
                }
            }
        }
    }
    let origin = |arg: &str| {
        params
            .get(arg)
            .copied()
            .or_else(|| aliases.get(arg).copied())
    };
    if assignments.object || assignments.collection || (dot && assignments.constructor) {
        for (collection, local, lit, updates) in [
            (
                false,
                local_object_var(),
                object_literal_var(),
                &[object_field_assign()][..],
            ),
            (
                true,
                local_collection_var(),
                collection_literal_var(),
                &[collection_add(), collection_set()][..],
            ),
        ] {
            let has_literal = if collection {
                assignments.collection
            } else {
                assignments.object
            };
            if has_literal {
                for c in lit.captures_iter(text) {
                    for n in literal(capture(&c, 2), collection, origin) {
                        containers
                            .entry(capture(&c, 1))
                            .or_default()
                            .push((n, collection))
                    }
                }
            }
            if !dot || (!has_literal && !assignments.constructor) {
                continue;
            }
            let vars: HashSet<_> = local.captures_iter(text).map(|c| capture(&c, 1)).collect();
            if vars.is_empty() {
                continue;
            }
            for pattern in updates {
                for c in pattern.captures_iter(text) {
                    let name = capture(&c, 1);
                    if !vars.contains(name) {
                        continue;
                    }
                    if let Some(n) = origin(capture(&c, if collection { 2 } else { 3 })) {
                        containers.entry(name).or_default().push((n, collection))
                    }
                }
            }
        }
    }
    for (n, args, offset) in sites {
        let mut add = |kind, source: &str| {
            out.entry((n.into(), kind, format!("{source} -> {n}()")))
                .or_default()
                .push(offset);
        };
        for arg in arguments(args) {
            if params.contains(arg) {
                add("argument_forward_flow", arg)
            }
            if let Some((_, detail)) = property(arg, &params) {
                add("parameter_property_forward_flow", &detail)
            }
            if let Some(p) = properties.get(arg) {
                add(
                    "parameter_property_alias_forward_flow",
                    &format!("{p} -> {arg}"),
                )
            }
            if let Some(p) = aliases.get(arg) {
                add("alias_forward_flow", &format!("{p} -> {arg}"))
            }
            if let Some(p) = destructured.get(arg) {
                add("destructured_alias_forward_flow", &format!("{p} -> {arg}"))
            }
            if let Some(items) = containers.get(arg) {
                for (p, collection) in items {
                    if *collection {
                        add(
                            "collection_element_forward_flow",
                            &format!("{p} -> {arg}[]"),
                        )
                    } else {
                        add("object_field_forward_flow", &format!("{p} -> {arg}"))
                    }
                }
            }
            for (open, close, collection) in [('{', '}', false), ('[', ']', true)] {
                if let Some(inner) = arg.strip_prefix(open).and_then(|v| v.strip_suffix(close)) {
                    for p in literal(inner, collection, origin) {
                        add("literal_argument_forward_flow", &format!("{p} -> literal"))
                    }
                }
            }
        }
    }
    if !callback {
        return;
    }
    for c in collection_callback().captures_iter(text) {
        let Some(c_whole) = c.get(0) else {
            continue;
        };
        let Some(p) = origin(capture(&c, 1)) else {
            continue;
        };
        let tail = &text[c_whole.end()..];
        let mut depth = 1;
        let Some(end) = tail.find(|ch| {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => (),
            };
            depth == 0
        }) else {
            continue;
        };
        let callback = &tail[..end];
        let Some(param) = arrow_callback_param()
            .captures(callback)
            .or_else(|| function_callback_param().captures(callback))
        else {
            continue;
        };
        let element = capture(&param, 1);
        for (n, args, at) in calls(callback) {
            if !ignored(n) && arguments(args).any(|a| a == element) {
                out.entry((
                    n.into(),
                    "callback_element_forward_flow",
                    format!("{p}[] -> {element} -> {n}()"),
                ))
                .or_default()
                .push(c_whole.end() + at);
            }
        }
    }
}
// Only source-local work runs on workers. Target selection still observes
// the complete workspace and ordered import, scope and alias state.
pub(super) struct Body {
    pub(super) calls: Option<resolver::Prepared>,
    facts: Facts,
    php: Option<String>,
}
impl Body {
    pub(super) fn prepare(from: &Symbol, block: &str) -> Self {
        let php = (from.language == "PHP").then(|| full_calls::php_mask(block));
        let calls = php
            .is_none()
            .then(|| resolver::Prepared::new(block, &from.language));
        let text = php
            .as_deref()
            .or_else(|| calls.as_ref().map(|c| c.masked.as_str()))
            .unwrap_or(block);
        let mut facts = Facts::new();
        collect(text, from, &mut facts);
        Self { calls, facts, php }
    }
}
pub(super) fn scan(
    from: &Symbol,
    block: &str,
    prepared: Option<Body>,
    scoped: impl Fn(&str) -> bool,
    mut targets: impl FnMut(&str, &[usize], &str) -> Vec<Relation>,
    emit: &mut dyn FnMut(Relation),
) {
    if !block.contains('(') {
        return;
    }
    let Body { calls, facts, php } = prepared.unwrap_or_else(|| Body::prepare(from, block));
    let text = php
        .as_deref()
        .or_else(|| calls.as_ref().map(|c| c.masked.as_str()))
        .unwrap_or(block);
    let mut previous = String::new();
    let mut current = vec![];
    for ((name, kind, detail), offsets) in facts {
        if name == from.name {
            continue;
        }
        // PHP constructors and functions can share a name. In C++, two
        // blocks can import different targets under the same short name.
        if name != previous
            || matches!(from.language.as_str(), "PHP" | "C++")
            || (js(&from.language) && scoped(&name))
        {
            current = targets(&name, &offsets, text);
            previous = name
        }
        let forward = kind.ends_with("_forward_flow");
        for to in &current {
            if forward && to.resolution == "name_only" {
                continue;
            }
            let (a, b, cap) = if forward {
                (&from.id, &to.to_id, 0.7)
            } else {
                (&to.to_id, &from.id, 0.75)
            };
            let item = Evidence::symbol(kind, from, &detail);
            emit(Relation {
                from_id: a.clone(),
                to_id: b.clone(),
                kind: "DATA_FLOWS".into(),
                confidence: to.confidence.min(cap),
                reason: reason(kind).into(),
                relation_scope: to.relation_scope.clone(),
                resolution: to.resolution.clone(),
                target_kind: "symbol".into(),
                evidence: vec![item],
                ..Default::default()
            });
        }
    }
}
fn reason(kind: &str) -> &'static str {
    match kind {
        "alias_forward_flow" => "caller parameter alias forwarded into callee argument",
        "argument_forward_flow" => "caller parameter forwarded into callee argument",
        "assigned_property_return_flow" => {
            "callee return value assigned to local and returned through property by caller"
        }
        "assigned_return_flow" => "callee return value assigned to local and returned by caller",
        "branch_assigned_return_flow" => {
            "callee return value assigned in branch and returned by caller"
        }
        "callback_element_forward_flow" => {
            "caller collection element forwarded into callee argument"
        }
        "collection_element_forward_flow" => {
            "caller parameter inserted into collection forwarded to callee argument"
        }
        "conditional_assigned_return_flow" => {
            "callee return value assigned through conditional expression and returned by caller"
        }
        "conditional_return_flow" => "callee return value returned through conditional expression",
        "destructured_alias_forward_flow" => {
            "caller parameter destructured alias forwarded into callee argument"
        }
        "destructured_assigned_return_flow" => {
            "callee return value destructured into local and returned by caller"
        }
        "fallback_assigned_return_flow" => {
            "callee return value assigned through fallback expression and returned by caller"
        }
        "fallback_return_flow" => "callee return value returned through fallback expression",
        "literal_argument_forward_flow" => {
            "caller parameter forwarded through literal callee argument"
        }
        "object_field_forward_flow" => {
            "caller parameter assigned into object field forwarded to callee argument"
        }
        "parameter_property_alias_forward_flow" => {
            "caller parameter property alias forwarded into callee argument"
        }
        "parameter_property_forward_flow" => {
            "caller parameter property forwarded into callee argument"
        }
        "return_flow" => "callee return value flows into caller return value",
        _ => unreachable!("unknown flow {kind}"),
    }
}

// Only the two endpoints can justify an edge. Release it at the end of
// the later file, in first-producer order, with one shared evidence cap.
#[derive(Default)]
pub(super) struct Pending<'a> {
    stream: bool,
    files: HashMap<&'a str, usize>,
    groups: HashMap<usize, Group>,
}
#[derive(Default)]
struct Group {
    positions: HashMap<(String, String), usize>,
    records: Vec<Relation>,
}
impl<'a> Pending<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        let mut pending = Self {
            stream: inv.full && inv.stream_flows,
            ..Default::default()
        };
        if inv.full {
            for (index, f) in inv.files.iter().enumerate() {
                for s in &f.symbols {
                    if matches!(s.kind.as_str(), "function" | "method") || is_type(s) {
                        pending.files.insert(&s.id, index);
                    }
                }
            }
        }
        pending
    }
    // Cached frames carry the previous inventory's ordinals. Both endpoints
    // are stable IDs, so inserting or deleting a preceding path is harmless.
    pub fn reposition(&self, index: usize, r: &mut Relation) {
        let mut last = index;
        for id in [&r.from_id, &r.to_id] {
            if let Some(&other) = self.files.get(id.as_str()) {
                last = last.max(other);
            }
        }
        r.flow_file = last + 1;
    }

    pub fn add(
        &mut self,
        index: usize,
        from: &Symbol,
        mut r: Relation,
        emit: &mut dyn FnMut(Relation),
    ) {
        let other = if from.id == r.from_id {
            &r.to_id
        } else {
            &r.from_id
        };
        let last = index.max(self.files.get(other.as_str()).copied().unwrap_or(index));
        if self.stream {
            r.flow_file = last + 1;
            emit(r);
            return;
        }
        self.buffer(last, r);
    }
    fn buffer(&mut self, last: usize, r: Relation) {
        let group = self.groups.entry(last).or_default();
        let key = (r.from_id.clone(), r.to_id.clone());
        if let Some(&pos) = group.positions.get(&key) {
            let edge = &mut group.records[pos];
            for item in r.evidence {
                super::append_evidence(edge, item);
            }
        } else {
            group.positions.insert(key, group.records.len());
            group.records.push(r);
        }
    }
    pub fn flush(&mut self, index: usize, emit: &mut dyn FnMut(Relation)) {
        if self.stream {
            emit(Relation {
                record_type: "flow_end",
                flow_file: index + 1,
                ..Default::default()
            });
            return;
        }
        if let Some(group) = self.groups.remove(&index) {
            group.records.into_iter().for_each(emit);
        }
    }
}

// A standalone cache must capture flows *before* the file-level reduction.
// The provider sends these events to its host. Here the consumer is local,
// and must apply the identical endpoint order and bounded evidence merge.
pub(crate) fn resolve_cached(inv: &mut Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut pending = Pending::default();
    inv.stream_flows = true;
    crate::next::link::resolve_with_sites(
        inv,
        |mut row| {
            if row.record_type == "flow_end" {
                pending.flush(row.flow_file - 1, emit);
            } else if row.flow_file != 0 {
                let last = row.flow_file - 1;
                row.flow_file = 0;
                pending.buffer(last, row);
            } else {
                emit(row);
            }
        },
        None,
    );
    inv.stream_flows = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn resolve(block: &str, resolution: &str) -> Vec<Relation> {
        let s = Symbol {
            id: "caller".into(),
            name: "caller".into(),
            language: "TypeScript".into(),
            parameter_names: Some("abcdefghi".chars().map(|c| c.to_string()).collect()),
            ..Default::default()
        };
        let mut rows = vec![];
        let mut pending = Pending::default();
        scan(
            &s,
            block,
            None,
            |_| false,
            |name, _, _| {
                vec![Relation {
                    to_id: name.into(),
                    confidence: 0.9,
                    resolution: resolution.into(),
                    ..Default::default()
                }]
            },
            &mut |r| pending.add(0, &s, r, &mut |_| unreachable!()),
        );
        pending.flush(0, &mut |r| rows.push(r));
        rows
    }
    #[test]
    fn only_scoped_names_resolve_again_for_distinct_flow_facts() {
        let caller = Symbol {
            name: "caller".into(),
            language: "JavaScript".into(),
            parameter_names: Some(Box::new(["a".into(), "b".into()])),
            ..Default::default()
        };
        let block = "ordinary(a); ordinary(b); run(a); run(b);";
        let mut lookups = vec![];
        scan(
            &caller,
            block,
            None,
            |name| name == "run",
            |_, offsets, _| {
                lookups.push(offsets.to_vec());
                vec![]
            },
            &mut |_| {},
        );
        assert_eq!(
            lookups,
            [
                vec![0],
                vec![block.find("run(a)").unwrap()],
                vec![block.find("run(b)").unwrap()]
            ]
        );
    }
    #[test]
    fn caps_only_distinct_arguments_and_preserves_return_direction() {
        let rows = resolve("return sink(i,h,g,f,e,d,c,b,a,a);", "exact");
        assert_eq!(rows.len(), 2);
        let forward = &rows[0];
        assert_eq!(forward.from_id, "caller");
        assert_eq!(forward.evidence.len(), 8);
        assert_eq!(forward.evidence[0].detail, "a -> sink()");
        assert_eq!(forward.evidence_dropped, 1);
        assert_eq!(forward.warning_codes, ["EVIDENCE_TRUNCATED"]);
        assert_eq!(rows[1].from_id, "sink");
        assert_eq!(rows[1].evidence[0].kind, "return_flow");
    }
    #[test]
    fn weak_resolution_keeps_only_reverse_flow() {
        let rows = resolve("return sink(a);", "name_only");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].from_id, "sink");
        assert_eq!(rows[0].to_id, "caller");
    }
    #[test]
    fn spread_and_branch_evidence() {
        let rows=resolve("const opts = {...a, x:b}; sink(opts); if (ok) { result = one(); } else { result = two(); } return result;","exact");
        let sink = rows.iter().find(|r| r.to_id == "sink").unwrap();
        assert_eq!(sink.evidence.len(), 2);
        assert_eq!(sink.evidence[0].detail, "a -> opts -> sink()");
        assert_eq!(
            rows.iter()
                .filter(|r| r.evidence[0].kind == "branch_assigned_return_flow")
                .count(),
            2
        );
    }
}
