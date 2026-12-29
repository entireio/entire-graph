use super::*;

pub(super) fn requirement(s: &Symbol) -> bool {
    s.kind == "method" && !s.signature.trim_start().starts_with("func")
}

fn group(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[1..i], s[i + 1..].trim()));
                }
            }
            _ => {}
        }
    }
    None
}

fn parts(signature: &str) -> Option<(&str, &str, bool)> {
    let mut rest = signature
        .trim()
        .strip_prefix("func")
        .unwrap_or(signature)
        .trim();
    if rest.starts_with('(') {
        rest = group(rest)?.1;
    }
    let (params, results) = group(&rest[rest.find('(')?..])?;
    let results = results.trim_end_matches('{').trim();
    Some((
        params,
        if results.starts_with('(') {
            group(results)?.0
        } else {
            results
        },
        results.starts_with('('),
    ))
}

fn entries(list: &str, result_inference: bool) -> Vec<(&str, &str)> {
    let mut depth = 0;
    let mut entries: Vec<(&str, &str)> = list
        .split(|c| match c {
            '(' | '[' | '{' => {
                depth += 1;
                false
            }
            ')' | ']' | '}' => {
                depth -= 1;
                false
            }
            ',' => depth == 0,
            _ => false,
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.split_once(char::is_whitespace).map_or(("", s), |(k, v)| {
                if !result_inference
                    && (matches!(
                        k,
                        "chan" | "<-chan" | "struct" | "interface" | "func" | "map"
                    ) || !re!(r"^[A-Za-z_]\w*$").is_match(k))
                {
                    ("", s)
                } else {
                    (k, v.trim())
                }
            })
        })
        .collect();
    let mut carry = "";
    for (key, value) in entries.iter_mut().rev() {
        if key.is_empty() {
            if !carry.is_empty() {
                *key = *value;
                *value = carry;
            }
        } else {
            carry = *value;
        }
    }
    entries
}
pub(super) fn results(signature: &str) -> impl Iterator<Item = (&str, &str)> {
    // Factory inference uses Go declarations. Interface requirements are
    // evidence for dispatch, but are not factory declarations.
    let raw = if signature.trim_start().starts_with("func") {
        parts(signature)
    } else {
        None
    };
    let fields = match raw {
        Some((_, raw, true)) => entries(raw, true),
        Some((_, raw, false)) if !raw.is_empty() => vec![("", raw)],
        _ => Vec::new(),
    };
    fields.into_iter().map(|(key, value)| {
        let value = value
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .trim_start_matches(['*', '&', '[', ']']);
        let value = if re!(r"^[A-Za-z_]\w*$").is_match(value) && signature::likely_type(value) {
            value
        } else {
            ""
        };
        (key, value)
    })
}
fn builtin(s: &str) -> bool {
    matches!(
        s,
        "bool"
            | "byte"
            | "rune"
            | "string"
            | "error"
            | "any"
            | "float32"
            | "float64"
            | "complex64"
            | "complex128"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
    )
}

// One budget per signature. Repeated names in a field share the expansion,
// but each copy in the resulting key must fit the aggregate byte limit.
#[derive(Default)]
struct Walk {
    aliases: HashSet<String>,
    steps: usize,
    bytes: usize,
    exhausted: bool,
}
impl Walk {
    fn step(&mut self, depth: usize) -> Option<()> {
        self.steps += 1;
        self.exhausted |= depth > 64 || self.steps > 1 << 16;
        (!self.exhausted).then_some(())
    }
    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.bytes = self.bytes.saturating_add(bytes);
        self.exhausted |= self.bytes > 1 << 20;
        (!self.exhausted).then_some(())
    }
}

impl<'a> Index<'a> {
    fn signatures_match(&self, requirement: &'a Symbol, method: &'a Symbol) -> bool {
        // The same signatures recur across all methods of each interface.
        // Resolve both, including failed comparisons that report a budget.
        let mut keys = self.signature_keys.borrow_mut();
        let id = |s: &'a Symbol| (s.file_path.as_str(), s.signature.as_str());
        for s in [requirement, method] {
            keys.entry(id(s)).or_insert_with(|| self.signature_key(s));
        }
        let want = &keys[&id(requirement)];
        want.is_some() && want == &keys[&id(method)]
    }

    fn signature_key(&self, s: &'a Symbol) -> Option<String> {
        let (params, results, _) = parts(&s.signature)?;
        let mut walk = Walk::default();
        let key = self.signature_parts(&s.file_path, params, results, 0, &mut walk);
        if walk.exhausted {
            self.budget_files.borrow_mut().insert(&s.file_path);
        }
        key
    }
    fn signature_parts(
        &self,
        file: &str,
        params: &str,
        results: &str,
        depth: usize,
        walk: &mut Walk,
    ) -> Option<String> {
        walk.step(depth)?;
        let mut key = String::from("func");
        for list in [params, results] {
            // The producer declines a list whose last split element is empty.
            if list.trim_end().ends_with(',') {
                return None;
            }
            key.push('(');
            let mut fields = entries(list, false).into_iter().peekable();
            while let Some((_, value)) = fields.next() {
                let ty = self.type_key(file, value, depth + 1, walk)?;
                loop {
                    walk.charge(ty.len())?;
                    key.push_str(&ty);
                    if fields.peek().is_none() {
                        break;
                    }
                    walk.charge(1)?;
                    key.push(',');
                    if !fields
                        .peek()
                        .is_some_and(|(_, next)| std::ptr::eq(*next, value))
                    {
                        break;
                    }
                    fields.next();
                }
            }
            key.push(')');
        }
        walk.charge(key.len())?;
        Some(key)
    }
    fn type_key(&self, file: &str, value: &str, depth: usize, walk: &mut Walk) -> Option<String> {
        if let Some(func) = value
            .strip_prefix("func")
            .map(str::trim)
            .filter(|v| v.starts_with('('))
        {
            let (params, results) = group(func)?;
            let results = if results.starts_with('(') {
                group(results)?.0
            } else {
                results
            };
            return self.signature_parts(file, params, results, depth, walk);
        }
        walk.step(depth)?;
        // The provider accepts literal arrays, maps and slices, but declines
        // anonymous structs and instantiated generic types.
        if re!(r"\bstruct\s*\{").is_match(value)
            || re!(r"\b([A-Za-z_]\w*)\s*\[")
                .captures_iter(value)
                .any(|c| !matches!(&c[1], "map" | "chan"))
        {
            return None;
        }
        let imports = self.imports.get(file)?;
        let dir = directory(file);
        let package = self.packages.get(dir).map_or(dir, String::as_str);
        let mut key = String::new();
        let mut pos = 0;
        for cap in re!(r"\b(?:([a-zA-Z_]\w*)\.)?([a-zA-Z_]\w*)").captures_iter(value) {
            let span = cap.get(0)?;
            key.extend(
                value[pos..span.start()]
                    .chars()
                    .filter(|c| !c.is_whitespace()),
            );
            pos = span.end();
            let name = &cap[2];
            if cap.get(1).is_none()
                && (builtin(name)
                    || matches!(name, "map" | "chan" | "func" | "interface" | "struct"))
            {
                key.push_str(match name {
                    "byte" => "uint8",
                    "rune" => "int32",
                    "any" => "interface{}",
                    _ => name,
                });
                continue;
            }
            walk.step(depth)?;
            let owner = match cap.get(1) {
                Some(alias) => imports.get(alias.as_str())?.as_str(),
                None => package,
            };
            walk.charge(owner.len() + 1 + name.len())?;
            let qualified = format!("{owner}.{name}");
            let mut aliases = self
                .aliases
                .get(name)
                .into_iter()
                .flatten()
                .filter(|alias| {
                    let dir = directory(&alias.file);
                    self.packages.get(dir).map_or(dir, String::as_str) == owner
                });
            if let Some(alias) = aliases.next() {
                // Resolve the parsed target in the declaring file's import scope.
                if aliases.next().is_some() || !walk.aliases.insert(qualified.clone()) {
                    return None;
                }
                let source = &self.files.get(alias.file.as_str())?.content;
                let ty = std::str::from_utf8(source.get(alias.ty.clone())?).ok()?;
                let expanded =
                    self.type_key(&alias.file, &resolver::masked(ty), depth + 1, walk)?;
                walk.aliases.remove(&qualified);
                key.push_str(&expanded);
            } else {
                walk.charge(qualified.len() + 7)?;
                key.push_str("named(");
                key.push_str(&qualified);
                key.push(')');
            }
        }
        key.extend(value[pos..].chars().filter(|c| !c.is_whitespace()));
        Some(key)
    }
    pub(super) fn implementations(&self, iface: &'a Symbol) -> Vec<&'a Symbol> {
        if let Some(cached) = self.implementations.borrow().get(iface.id.as_str()) {
            return cached.clone();
        }
        let matches = self.find_implementations(iface);
        let matches = if matches.len() > INTERFACE_FANOUT_CAP {
            vec![]
        } else {
            matches
        };
        self.implementations
            .borrow_mut()
            .insert(&iface.id, matches.clone());
        matches
    }
    pub(super) fn find_implementations(&self, iface: &'a Symbol) -> Vec<&'a Symbol> {
        let Some(members) = self.methods.get(iface.container_id.as_str()) else {
            return vec![];
        };
        if members.values().any(|m| !requirement(m))
            || self
                .dispatch
                .packages
                .contains_key(iface.file_path.as_str())
                && self.dispatch.interfaces.get(iface.container_id.as_str()) != Some(&members.len())
        {
            return vec![];
        }
        let candidates = self
            .named(&iface.name)
            .iter()
            .copied()
            .filter(|s| s.kind == "method" && !requirement(s));
        let mut requirements: Vec<_> = members.iter().collect();
        requirements.sort_unstable_by_key(|(name, _)| *name);
        let mut seen = HashSet::new();
        let mut matches = Vec::new();
        for candidate in candidates {
            let id = candidate.container_id.as_str();
            if id.is_empty() || id == iface.container_id || !seen.insert(id) {
                continue;
            }
            let Some(methods) = self.methods.get(id) else {
                continue;
            };
            if requirements.iter().all(|&(k, member)| {
                let Some(method) = methods.get(k) else {
                    return false;
                };
                !requirement(method)
                    && (k.chars().next().is_some_and(char::is_uppercase)
                        || self.same_package(&member.file_path, &method.file_path))
                    && self.signatures_match(member, method)
            }) {
                matches.push(candidate);
            }
        }
        matches.sort_by_key(|s| (&s.file_path, s.start_line, &s.id));
        matches
    }
}
