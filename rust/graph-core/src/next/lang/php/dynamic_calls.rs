use super::*;

pub(in crate::edges) fn php_mask(source: &str) -> String {
    let mut masked = String::with_capacity(source.len());
    let mut delim: Option<&str> = None;
    for line in source.split_inclusive('\n') {
        if let Some(end) = delim {
            if line
                .trim()
                .strip_prefix(end)
                .is_some_and(|rest| matches!(rest, "" | ";" | "," | ")" | ");"))
            {
                delim = None
            }
            masked.extend(line.bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }));
        } else {
            delim = re!(r#"<<<\s*["']?([A-Za-z_]\w*)["']?\s*$"#)
                .captures(line)
                .and_then(|c| c.get(1).map(|m| m.as_str()));
            masked.push_str(line);
        }
    }
    // Preserve offsets into the original source, including after non-ASCII
    // comments. PHP's #[...] attributes do not start line comments.
    re!(r"#(?:[^\[\n\r][^\n\r]*)?")
        .replace_all(&resolver::masked(&masked), |c: &regex::Captures| {
            " ".repeat(c[0].len())
        })
        .into_owned()
}

pub(in crate::edges::full_calls) fn php_properties(source: &str) -> HashMap<String, String> {
    let code = php_mask(source);
    let mut props = HashMap::new();
    for c in re!(r"\b(?:public|private|protected)(?:\s+(?:static|readonly))*\s+\??(\\?(?:[A-Za-z_]\w*\\)*[A-Z]\w*)\s+\$(\w+)").captures_iter(&code){
        props.insert(c[2].into(),c[1].into());
    }
    for c in re!(r"@var\s+(\\?(?:[A-Za-z_]\w*\\)*[A-Z]\w*)\s*\*/\s*(?:(?:public|protected|private|static|readonly)\s+)+\$(\w+)").captures_iter(source){
        props.entry(c[2].into()).or_insert_with(||c[1].into());
    }
    for c in re!(r"\bfunction\s+__construct\s*\(([^)]*)\)\s*\{([^}]*)").captures_iter(&code) {
        let mut params = variables::Types::new();
        let Some(signature) = c.get(0) else {
            continue;
        };
        variables::parameter_types(
            signature.as_str().split('{').next().unwrap_or_default(),
            &mut params,
        );
        for m in re!(r"\$this\s*->\s*(\w+)\s*=\s*\$(\w+)").captures_iter(&c[2]) {
            if let Some((ty, _)) = params.get(&m[2]) {
                props.entry(m[1].into()).or_insert_with(|| ty.clone());
            }
        }
    }
    props
}

impl Calls<'_> {
    pub(in crate::edges::full_calls::receivers) fn php_receiver_mask(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
    ) -> String {
        let mut masked = php_mask(block);
        if let Some(spans) = idx.declared.php_interpolations.get(from.id.as_str()) {
            for span in spans {
                if span.start >= offset && span.end <= offset + block.len() {
                    let range = span.start - offset..span.end - offset;
                    if let Some(head) = block.get(range.clone()) {
                        masked.replace_range(range, head);
                    }
                }
            }
        }
        masked
    }

    pub(in crate::edges::full_calls::receivers) fn php_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        for c in re!(r"(\\?[A-Za-z_]\w*(?:\\[A-Za-z_]\w*)*)\s*::\s*(\w+)\s*\(").captures_iter(block)
        {
            let class = c[1].rsplit('\\').next().unwrap_or_default();
            let (owner, mut score, why): (&str, f64, &str) = match class {
                "self" | "static" => (
                    &from.container_id,
                    0.9,
                    "PHP self/static call resolved to the enclosing class",
                ),
                "parent" => {
                    let Some(parent) = idx.parent.get(from.container_id.as_str()) else {
                        continue;
                    };
                    (parent, 0.85, "PHP parent:: call resolved to the superclass")
                }
                _ => {
                    let Some(ty) = self.nearest(idx, from, &c[1], None) else {
                        continue;
                    };
                    (
                        &ty.id,
                        0.82,
                        "PHP static method call resolved to the named class",
                    )
                }
            };
            let Some((to, inherited)) = idx.php_lookup(owner, &c[2]) else {
                continue;
            };
            if to.id == from.id {
                continue;
            }
            let inherited_reason;
            let reason = if inherited && class != "parent" {
                score = score.min(0.82);
                inherited_reason = format!("{why} (inherited from a base type)");
                &inherited_reason
            } else {
                why
            };
            let mut r = resolved_call(from, to, score, reason, scope(from, to), "type_inferred");
            evidence(&mut r, from, "call_site", &format!("{}::{}", &c[1], &c[2]));
            emit(r);
        }
        // Resolve each spelling where the property was declared. Two
        // traits can spell the type identically but import different classes.
        let property = |name: &str, factory: bool| {
            let resolve = |declaration: &Symbol, spelling: &str| {
                let ty = if factory {
                    spelling.strip_suffix("Factory")?
                } else {
                    spelling
                };
                self.nearest(idx, declaration, ty, None)
            };
            let mut owner = from.container_id.as_str();
            if owner.is_empty() {
                let ty = idx.php_properties.get(from.file_path.as_str())?.get(name)?;
                return resolve(from, ty);
            }
            let declared = |id: &str| {
                let props = idx.declared.properties.get(id)?;
                Some((props.owner, props.types.get(name)?))
            };
            for _ in 0..32 {
                if let Some((declaration, ty)) = declared(owner) {
                    return resolve(declaration, ty);
                }
                let mut found = None;
                for (declaration, ty) in idx
                    .php_traits(owner)?
                    .into_iter()
                    .filter_map(|t| declared(&t.id))
                {
                    let target = resolve(declaration, ty)?;
                    if found.is_some_and(|other: &Symbol| other.id != target.id) {
                        return None;
                    }
                    found = Some(target);
                }
                if found.is_some() {
                    return found;
                }
                owner = idx.parent.get(owner)?;
            }
            None
        };
        for c in re!(r"\$this\s*\??->\s*(\w+)\s*\??->\s*(\w+)\s*\(").captures_iter(block) {
            let Some(ty) = property(&c[1], false) else {
                continue;
            };
            let Some((to, inherited)) = idx.php_lookup(&ty.id, &c[2]) else {
                continue;
            };
            if to.id == from.id {
                continue;
            }
            let (score, reason) = if inherited {
                (
                    0.78,
                    "method call resolved via typed property receiver (inherited from a base type)",
                )
            } else {
                (0.8, "method call resolved via typed property receiver")
            };
            let mut r = resolved_call(from, to, score, reason, scope(from, to), "type_inferred");
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("this->{}->{}", &c[1], &c[2]),
            );
            emit(r);
        }
        // A generated FooFactory.create() is a constructor for Foo.
        for c in re!(r"\$this\s*->\s*(\w+)\s*->\s*create\s*\(").captures_iter(block) {
            let Some(owner) = property(&c[1], true) else {
                continue;
            };
            let Some(call) = c.get(0) else {
                continue;
            };
            let Some(end) = idioms::after_args(block, call.end() - 1) else {
                continue;
            };
            let Some(tail) = re!(r"^\s*->\s*(\w+)\s*\(").captures(&block[end..]) else {
                continue;
            };
            let Some((to, inherited)) = idx.php_lookup(&owner.id, &tail[1]) else {
                continue;
            };
            if to.id == from.id {
                continue;
            }
            let (score, why) = if inherited {
                (0.7,"PHP factory property chain resolved via generated Factory::create product type (inherited from a base type)")
            } else {
                (0.72,"PHP factory property chain resolved via generated Factory::create product type")
            };
            let mut r = resolved_call(from, to, score, why, scope(from, to), "type_inferred");
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("this->{}->create()->{}", &c[1], &tail[1]),
            );
            emit(r);
        }
        for c in re!(r"\b(?i:new)\s+(\\?(?:[A-Za-z_]\w*\\)*[A-Za-z_]\w*)\s*\(").captures_iter(block)
        {
            let Some(call) = c.get(0) else {
                continue;
            };
            let Some(next) = idioms::after_args(block, call.end() - 1) else {
                continue;
            };
            let Some(m) = re!(r"^\s*\)?\s*->\s*(\w+)\s*\(").captures(&block[next..]) else {
                continue;
            };
            let Some(ty) = self.nearest(idx, from, &c[1], None) else {
                continue;
            };
            let Some((to, _)) = idx.php_lookup(&ty.id, &m[1]) else {
                continue;
            };
            if to.id == from.id {
                continue;
            }
            let mut r = resolved_call(
                from,
                to,
                0.8,
                "method call resolved via chained constructor type",
                scope(from, to),
                "type_inferred",
            );
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("new {}()->{}", &c[1], &m[1]),
            );
            emit(r);
        }
    }
}
