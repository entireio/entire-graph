//! Collect flow facts for one declaration, order them, then merge evidence
//! per directed edge before passing records to the snapshot-wide deduplicator.
use super::*;
use std::collections::BTreeMap;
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
    text[start..].split('\n').next().unwrap()
}
fn fallback(line: &str) -> bool {
    [" || ", " ?? ", " or "].iter().any(|op| line.contains(op))
        || line.contains(" if ") && line.contains(" else ")
}
fn return_flows(text: &str, lang: &str, out: &mut Facts) {
    if !text.contains("return") {
        return;
    }
    for c in return_call().captures_iter(text) {
        let n = capture(&c, 1);
        if !fallback(line_at(text, c.get(0).unwrap().start())) {
            out.entry((n.into(), "return_flow", n.into()))
                .or_default()
                .push(c.get(1).unwrap().start());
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
                let n = capture(&c, i);
                out.entry((n.into(), kind, n.into()))
                    .or_default()
                    .push(c.get(i).unwrap().start());
            }
        }
        for c in assign.captures_iter(text) {
            events.push((
                c.get(0).unwrap().start(),
                capture(&c, 1),
                assigned_kind,
                [
                    (capture(&c, 2), c.get(2).unwrap().start()),
                    (capture(&c, 3), c.get(3).unwrap().start()),
                ],
            ))
        }
    }
    if !text.contains('=') {
        return;
    }
    let mut assigned = HashMap::new();
    for c in assign_call().captures_iter(text) {
        let pos = c.get(0).unwrap().start();
        let (v, n) = (capture(&c, 1), capture(&c, 2));
        events.push((pos, v, "", [(n, c.get(2).unwrap().start()), ("", 0)]));
        let line = line_at(text, pos);
        if !fallback(line) && !line.contains('?') {
            assigned.insert(v, (n, c.get(2).unwrap().start()));
        }
    }
    for c in destructured_assign_call().captures_iter(text) {
        let vars = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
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
                    c.get(0).unwrap().start(),
                    v,
                    "destructured_assigned_return_flow",
                    [(capture(&c, 3), c.get(3).unwrap().start()), ("", 0)],
                ));
            }
        }
    }
    let mut simple = HashMap::new();
    for (property, pattern) in [(false, return_var()), (true, return_property())] {
        for c in pattern.captures_iter(text) {
            let m = c.get(0).unwrap();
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
            // Match assignments of the returned variable itself. A more
            // general assignment pattern may consume the variable as part
            // of a type annotation or an earlier expression on the line.
            let assignment=regex::Regex::new(&crate::unicode::pattern(&format!(r"(?m)(?-u:\b)(?:const|let|var)?\s*\$?{}\s*(?::\s*[^=\n]+)?\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][a-zA-Z0-9_$]*)\s*\(",regex::escape(v)))).unwrap();
            for part in [1, 2] {
                for a in assignment.captures_iter(c.get(part).unwrap().as_str()) {
                    let n = capture(&a, 1);
                    let kind = "branch_assigned_return_flow";
                    let detail = format!("{n} -> {v}");
                    let entry = simple.entry((n, false)).or_default();
                    if entry.0 != kind || entry.1 != detail {
                        *entry = (kind, detail, vec![]);
                    }
                    entry
                        .2
                        .push(c.get(part).unwrap().start() + a.get(1).unwrap().start());
                }
            }
        }
    }
    for ((n, _), (kind, detail, offsets)) in simple {
        out.insert((n.into(), kind, detail), offsets);
    }
}
fn property(arg: &str, params: &HashSet<&str>) -> Option<(String, String)> {
    for (i, p) in [
        forwarded_parameter_property(),
        forwarded_parameter_property_re2(),
        forwarded_parameter_property_re3(),
    ]
    .iter()
    .enumerate()
    {
        let Some(c) = p.captures(arg) else { continue };
        if !params.contains(&c[1]) {
            return None;
        }
        let detail = match i {
            0 => format!("{}.{}", &c[1], &c[2]),
            1 => format!("{}[{}]", &c[1], c.iter().skip(2).flatten().next()?.as_str()),
            _ => format!("{}[]", &c[1]),
        };
        return Some((c[1].into(), detail));
    }
    None
}
fn forwarding(text: &str, s: &Symbol, out: &mut Facts) {
    let params = params(s);
    if params.is_empty() {
        return;
    }
    let mut aliases = HashMap::new();
    let mut properties = HashMap::new();
    let mut destructured = HashMap::new();
    let mut containers: HashMap<&str, Vec<(&str, bool)>> = HashMap::new();
    if text.contains('=') {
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
        for c in parameter_property_alias_forwarding_flows_assignment().captures_iter(text) {
            let alias = capture(&c, 1);
            if let Some((n, detail)) = property(capture(&c, 2), &params) {
                if n != alias {
                    properties.insert(alias, detail);
                }
            }
        }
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
                        .unwrap()
                        .rsplit(':')
                        .next()
                        .unwrap()
                        .trim_start_matches("..."),
                );
                if alias != n && destructured_assignment_variables_re2().is_match(alias) {
                    destructured.insert(alias, n);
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
    let literal = |fields: &str, collection: bool| {
        arguments(fields)
            .filter_map(|field| {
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
            .collect::<Vec<_>>()
    };
    if text.contains('=') {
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
            let vars: HashSet<_> = local.captures_iter(text).map(|c| capture(&c, 1)).collect();
            for c in lit.captures_iter(text) {
                for n in literal(capture(&c, 2), collection) {
                    containers
                        .entry(capture(&c, 1))
                        .or_default()
                        .push((n, collection))
                }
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
    for c in flow_call_site().captures_iter(text) {
        let n = capture(&c, 1);
        if ignored(n) || n == s.name {
            continue;
        }
        let mut add = |kind, source: &str| {
            out.entry((n.into(), kind, format!("{source} -> {n}()")))
                .or_default()
                .push(c.get(1).unwrap().start());
        };
        for arg in arguments(capture(&c, 2)) {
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
                    for p in literal(inner, collection) {
                        add("literal_argument_forward_flow", &format!("{p} -> literal"))
                    }
                }
            }
        }
    }
    for c in collection_callback().captures_iter(text) {
        let Some(p) = origin(capture(&c, 1)) else {
            continue;
        };
        let tail = &text[c.get(0).unwrap().end()..];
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
        for call in flow_call_site().captures_iter(callback) {
            let n = capture(&call, 1);
            if !ignored(n) && arguments(capture(&call, 2)).any(|a| a == element) {
                out.entry((
                    n.into(),
                    "callback_element_forward_flow",
                    format!("{p}[] -> {element} -> {n}()"),
                ))
                .or_default()
                .push(c.get(0).unwrap().end() + call.get(1).unwrap().start());
            }
        }
    }
}
pub(super) fn scan(
    from: &Symbol,
    block: &str,
    scoped: impl Fn(&str) -> bool,
    mut targets: impl FnMut(&str, &[usize], &str) -> Vec<Relation>,
    emit: &mut dyn FnMut(Relation),
) {
    if !block.contains('(') {
        return;
    }
    let text = if from.language == "PHP" {
        full_calls::php_mask(block)
    } else {
        resolver::masked(block)
    };
    let mut facts = Facts::new();
    return_flows(&text, &from.language, &mut facts);
    forwarding(&text, from, &mut facts);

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
            current = targets(&name, &offsets, &text);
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
