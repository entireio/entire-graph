use super::*;

pub(super) fn js_receiver_calls() -> &'static crate::next::pattern::Regex {
    re!(r"([\w$]+)\s*\??\.\s*([\w$]+)\s*(?:<[^>\n;{}()]*>)?\s*(?:\?\.\s*)?\(")
}

impl<'a> Calls<'a> {
    pub(super) fn commonjs_visible(&self, name: &str, pos: usize) -> bool {
        !matches!(self.source.language.as_str(), "JavaScript" | "TypeScript")
            || self
                .js
                .get(self.source.path.as_str())
                .is_some_and(|scan| scan.require_visible(name, pos))
    }

    pub(in crate::edges::full_calls) fn commonjs_top_level(
        &self,
        idx: &Index<'a>,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        if !self.bindings.keys().any(|name| {
            self.commonjs_object(idx, name)
                .is_some_and(|methods| !methods.is_empty())
        }) {
            return;
        }
        let source = resolver::masked(block);
        let file = Symbol {
            id: self.source.id.clone(),
            ..Default::default()
        };
        for c in js_receiver_calls().captures_iter(&source) {
            let (Some(receiver), Some(member)) = (c.get(1), c.get(2)) else {
                continue;
            };
            let Some(to) = self
                .commonjs_object(idx, receiver.as_str())
                .and_then(|m| m.get(&c[2]))
            else {
                continue;
            };
            if selector_prefix(&source[..receiver.start()])
                || !self.commonjs_visible(receiver.as_str(), receiver.start())
            {
                continue;
            }
            let mut r = resolved_call(
                &file,
                to,
                0.84,
                "receiver call resolved through imported module path",
                "module",
                "import_resolved",
            );
            self.call_site(&mut r, None, &format!("{}.{}", &c[1], &c[2]));
            if let Some(output) = self.sites {
                output.token(&r, &c[2], member.start());
            }
            emit(r);
        }
    }
}

impl Calls<'_> {
    // A property annotation consumes the site even if the type is unknown.
    // Treating it as a local or a namespace would invent a second target.
    pub(super) fn script_property<'s, 'b>(
        &'s self,
        idx: &'s Index<'_>,
        from: &Symbol,
        c: &regex::Captures<'b>,
        offset: usize,
        prefix: &str,
        property_calls: &mut Vec<(Site<'b>, &'s str)>,
    ) -> bool {
        let Some(raw) = c.get(1) else {
            return false;
        };
        let scan = self.js.get(from.file_path.as_str());
        if from.language == "TypeScript" && from.local {
            let pos = offset + raw.start();
            if let Some(entry) = scan
                .and_then(|s| s.aliases.get(raw.as_str()))
                .and_then(|entries| entries.iter().rev().find(|e| e.scope.contains(&pos)))
                .filter(|e| {
                    e.captured
                        && e.initialized <= from.source_start_byte
                        && from.source_end_byte <= e.scope.end
                })
            {
                if !selector_prefix(prefix) {
                    if let (Some(method), Some(call)) = (c.get(2), c.get(0)) {
                        property_calls.push((
                            Site {
                                receiver: raw.as_str(),
                                method: method.as_str(),
                                arg_open: Some(call.end() - 1),
                                resolved: false,
                            },
                            entry.ty.as_str(),
                        ));
                        return true;
                    }
                }
            }
        }
        if let Some(ty) = scan.and_then(|s| {
            s.property_types
                .at(offset + raw.start(), raw.as_str(), &idx.parent)
        }) {
            use crate::syntax::js_scopes::PropertyType;
            let (Some(method), Some(call)) = (c.get(2), c.get(0)) else {
                return true;
            };
            let method = method.as_str();
            let ty = match ty {
                Some(PropertyType::Intersection { base, members }) => {
                    if members.iter().any(|key| key == method) {
                        return true;
                    }
                    base.as_str()
                }
                Some(PropertyType::Named(name)) => name.as_str(),
                Some(PropertyType::Factory(name)) => {
                    let Some([ty]) = idx
                        .returns
                        .get(from.file_path.as_str())
                        .and_then(|map| map.get(name.as_str()))
                        .map(Vec::as_slice)
                    else {
                        return true;
                    };
                    ty.as_str()
                }
                Some(PropertyType::Array(_)) | None => return true,
            };
            property_calls.push((
                Site {
                    receiver: raw.as_str(),
                    method,
                    arg_open: Some(call.end() - 1),
                    resolved: false,
                },
                ty,
            ));
            return true;
        }
        raw.as_str() == "this"
            && scan.is_some_and(|s| s.dynamic_this.contains(&(offset + raw.start())))
    }
}

impl Calls<'_> {
    // Use the same typed property dispatch as this.field.method(), but
    // require both a parsed subscript on this and a declared array element
    // type. The scan supplies offsets in the masked method for SCIP.
    pub(super) fn indexed_properties<'s, 'b>(
        &'s self,
        idx: &Index<'_>,
        from: &Symbol,
        source: &'b str,
        offset: usize,
        calls: &mut Vec<(Site<'b>, &'s str)>,
    ) {
        use crate::syntax::js_scopes::PropertyType;
        let Some(scan) = self.js.get(from.file_path.as_str()) else {
            return;
        };
        for c in re!(
            r"\bthis\s*\.\s*([\w$]+)\s*\[\s*(?:[a-zA-Z_$][\w$]*|[0-9]+)\s*\]\s*\.\s*([\w$]+)\s*\("
        )
        .captures_iter(source)
        {
            let (Some(call), Some(field), Some(method)) = (c.get(0), c.get(1), c.get(2)) else {
                continue;
            };
            let Some(Some(PropertyType::Array(element))) =
                scan.property_types
                    .at(offset + field.start(), field.as_str(), &idx.parent)
            else {
                continue;
            };
            calls.push((
                Site {
                    receiver: field.as_str(),
                    method: method.as_str(),
                    arg_open: Some(call.end() - 1),
                    resolved: false,
                },
                element,
            ));
        }
    }
}

#[test]
fn typescript_indexed_this_fields_require_unambiguous_elements() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "queue.ts".into(),
            id: "file:queue.ts".into(),
            language: "TypeScript".into(),
            content: br#"class Job { run() {} }
class Decoy { run() {} }
class Queue {
    jobs: Job[] = []
    mixed: (Job | Decoy)[] = []
    nullable: (Job | undefined)[] = []
    optional?: Job[]
    pair: [Job, Decoy]
    byIndex(i: number) { this.jobs[i].run() }
    first() { this.jobs[0].run() }
    union(i: number) { this.mixed[i].run() }
    missing(i: number) { this.nullable[i]?.run() }
    opt(i: number) { this.optional?.[i].run() }
    tuple(i: number) { this.pair[i].run() }
    conditional(i: number) { this.jobs[i ? 0 : 1].run() }
    quoted() { return "this.jobs[0].run()" }
    nested() { function unrelated(this: { jobs: Decoy[] }) { this.jobs[0].run() } }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let names: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.qualified_name.clone()))
        .collect();
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && names.get(&r.to_id).is_some_and(|n| n.ends_with(".run")) {
                calls.push((names[&r.from_id].clone(), names[&r.to_id].clone()));
            }
        },
        None,
    );
    calls.sort();
    if crate::next::selected("TypeScript") {
        assert_eq!(
            calls,
            [
                ("Queue.byIndex".into(), "Job.run".into()),
                ("Queue.first".into(), "Job.run".into())
            ]
        );
    } else {
        assert!(calls.is_empty());
    }
}

#[test]
fn typescript_captured_receiver_respects_nearest_binding() {
    if !crate::next::selected("TypeScript") {
        return;
    }
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "capture.ts".into(),
            id: "file:capture.ts".into(),
            language: "TypeScript".into(),
            content: br#"class Worker { run() {} }
class Other { run() {} }
function schedule() {
    let worker: Worker
    let mixed: Worker | Other
    const use = () => worker.run()
    const shadow = (worker: Other) => worker.run()
    const property = (o: any) => o.worker.run()
    const unknown = () => mixed.run()
    worker = new Worker()
    return use
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: std::collections::HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut callers = vec![];
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS"
                && lines.get(&r.to_id) == Some(&1)
                && lines.get(&r.from_id).is_some_and(|n| (6..=9).contains(n))
            {
                callers.push(lines[&r.from_id]);
            }
        },
        None,
    );
    assert_eq!(callers, [6]);
}
