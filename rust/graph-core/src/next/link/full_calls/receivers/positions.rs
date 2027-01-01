//! Preserve the occurrences that the native receiver pass folds together.
//! A call resolved individually (shadow, assignment or overload) never
//! inherits another occurrence's target just because the names match.
use super::*;

#[derive(Clone, Copy)]
struct Occurrence {
    receiver: usize,
    method: usize,
    open: usize,
}

type Key<'a> = (&'a str, &'a str, Option<&'a str>);

pub(super) struct Positions<'a, 's> {
    output: &'a scip::Sites<'s>,
    block: &'a str,
    offset: usize,
    from: &'a Symbol,
    groups: HashMap<Key<'a>, Vec<Occurrence>>,
    python: Option<String>,
}

impl<'a, 's> Positions<'a, 's> {
    pub(super) fn new(
        output: &'a scip::Sites<'s>,
        block: &'a str,
        source: &str,
        offset: usize,
        from: &'a Symbol,
    ) -> Self {
        Self {
            output,
            block,
            offset,
            from,
            groups: HashMap::new(),
            python: (from.language == "Python").then(|| python::mask(source)),
        }
    }

    pub(super) fn push(&mut self, key: Key<'a>, c: &regex::Captures<'_>) {
        let (Some(receiver), Some(method), Some(whole)) = (c.get(1), c.get(2), c.get(0)) else {
            return;
        };
        self.groups.entry(key).or_default().push(Occurrence {
            receiver: receiver.start(),
            method: method.start(),
            open: whole.end() - 1,
        });
    }

    pub(super) fn record(
        &self,
        calls: &Calls<'_>,
        site: &Site<'_>,
        edge: &Relation,
        grouped: bool,
    ) {
        // A Site borrows the exact matched method in the byte-preserving
        // block. Other passes may synthesize methods in a different buffer.
        let start = self.block.as_ptr() as usize;
        let relative = |name: &str| {
            let pos = (name.as_ptr() as usize).checked_sub(start)?;
            (self.block.get(pos..pos.checked_add(name.len())?) == Some(name)).then_some(pos)
        };
        let Some(method) = relative(site.method) else {
            return;
        };
        let open = site.arg_open.unwrap_or(method);
        let capture = calls
            .py
            .as_ref()
            .and_then(|s| s.captures.get(&(self.offset + open)))
            .map(String::as_str);
        let single = [Occurrence {
            receiver: relative(site.receiver).unwrap_or(method),
            method,
            open,
        }];
        let group = self
            .groups
            .get(&(site.receiver, site.method, capture))
            .filter(|positions| grouped && positions[0].method == method)
            .map_or(single.as_slice(), Vec::as_slice);
        let imported = edge.resolution == "import_resolved" || edge.target_kind == "external";
        if !imported && js(&self.from.language) && group.len() > 1 {
            // A grouped receiver is resolved once for the whole caller.
            // If a block rebinds it, even the selected target may belong
            // to a later occurrence rather than the first. Do not guess.
            let binding = |pos: &Occurrence| self.output.receiver_scope(self.offset + pos.receiver);
            let first = binding(&group[0]);
            if group[1..].iter().any(|pos| binding(pos) != first) {
                self.output.omit(edge, group.len());
                return;
            }
        }
        let offsets = group.iter().filter_map(|pos| {
            if self.from.source_start_byte < self.from.source_end_byte
                && !(self.from.source_start_byte..self.from.source_end_byte)
                    .contains(&(self.offset + pos.method))
            {
                return None;
            }
            if let Some(mask) = &self.python {
                if mask.get(pos.method..pos.method + site.method.len()) != Some(site.method) {
                    return None;
                }
                if imported {
                    let (_, module) = calls
                        .py
                        .as_ref()?
                        .imported_receiver(&self.from.id, self.offset + pos.open)?;
                    if calls
                        .bindings
                        .get(site.receiver)
                        .is_some_and(|b| b.raw.len() > 1)
                    {
                        let path = calls
                            .global
                            .get(site.method)?
                            .iter()
                            .find(|s| s.id == edge.to_id)?;
                        if !imports::Binding::python(module, site.method)
                            .matches(&self.from.file_path, &path.file_path)
                        {
                            return None;
                        }
                    }
                }
            } else if imported
                && js(&self.from.language)
                && self
                    .output
                    .receiver_scope(self.offset + pos.receiver)
                    .is_some()
            {
                return None;
            }
            Some(pos.method)
        });
        self.output
            .record_offsets(edge, site.method, self.offset, offsets);
    }
}
