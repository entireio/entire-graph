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
                .map(|c| c.get(1).unwrap().as_str());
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

pub(super) fn perl_mask(masked: &str) -> String {
    // Keep Perl's array high-water mark and hash delimiters intact.
    re!(r"#[^\n\r]*")
        .replace_all(masked, |c: &regex::Captures| {
            let before = &masked[..c.get(0).unwrap().start()];
            if before.ends_with(['$', '\\'])
                || re!(r"\b(?:q|qq|qw|qx|qr|m|s|tr|y)$").is_match(before)
            {
                c[0].to_owned()
            } else {
                " ".repeat(c[0].len())
            }
        })
        .into_owned()
}

fn package_file(path: &str, package: &str) -> bool {
    let suffix = format!("{}.pm", package.replace("::", "/"));
    let Some(prefix) = path.strip_suffix(&suffix) else {
        return false;
    };
    if !prefix.is_empty() && !prefix.ends_with('/') {
        return false;
    }
    package.contains("::")
        || !prefix
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_uppercase)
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
        variables::parameter_types(
            c.get(0).unwrap().as_str().split('{').next().unwrap(),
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

// The type parameters a Rust function, type or impl signature declares,
// e.g. `T` and `Wrapper` in `fn make<'a, T: Clone, Wrapper: Default>(...)`.
fn rust_generics(signature: &str) -> impl Iterator<Item = &str> {
    // After `fn`, or the first list of a type or impl header.
    let open = signature
        .find("fn ")
        .or_else(|| (!signature.contains('(')).then_some(0))
        .and_then(|fun| {
            let rest = &signature[fun..];
            let lt = rest.find('<')?;
            (lt < rest.find(['(', '{']).unwrap_or(usize::MAX)).then_some(fun + lt + 1)
        });
    let list = open.and_then(|start| {
        let mut depth = 0usize;
        signature[start..]
            .char_indices()
            .find_map(|(i, c)| match c {
                '<' => {
                    depth += 1;
                    None
                }
                '>' if depth == 0 => Some(&signature[start..start + i]),
                '>' => {
                    depth -= 1;
                    None
                }
                _ => None,
            })
    });
    list.into_iter()
        .flat_map(|list| list.split(','))
        .filter_map(|p| {
            let p = p.trim().strip_prefix("const ").unwrap_or(p.trim());
            p.split([':', '=', ' '])
                .next()
                .filter(|n| !n.is_empty() && !n.starts_with('\''))
        })
}

impl Calls<'_> {
    pub(in crate::edges) fn rust_paths(
        &self,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        for c in re!(r"\b([a-z_]\w*)\s*::\s*([A-Za-z_]\w*)\s*\(").captures_iter(block) {
            let Some(bound) = self.bindings.get(&c[1]) else {
                continue;
            };
            for to in self.named(&c[2]).filter(|s| {
                s.id != from.id
                    && s.kind != "field"
                    && s.name == c[2]
                    && bound.matches(&from.file_path, &s.file_path)
            }) {
                let mut r = resolved_call(
                    from,
                    to,
                    0.84,
                    "Rust module path call resolved through use binding",
                    scope(from, to),
                    "import_resolved",
                );
                evidence(&mut r, from, "call_site", &format!("{}::{}", &c[1], &c[2]));
                emit(r);
            }
        }
        // A longer path, or one rooted at crate, self, super or a child
        // module, names its module file. Resolve the item only there; an
        // unresolved module leaves the call to the other resolvers.
        for c in
            re!(r"(?:^|[^\w:])((?:[A-Za-z_]\w*\s*::\s*)+)([A-Za-z_]\w*)\s*\(").captures_iter(block)
        {
            let segments: Vec<_> = c[1]
                .split("::")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let head = segments[0];
            let bound = self.bindings.get(head).filter(|b| b.raw.len() == 1);
            // The loop above resolves a bound module; a type path needs its type.
            if segments.len() == 1 && bound.is_some() && !head.starts_with(char::is_uppercase) {
                continue;
            }
            // In an inline module a relative path starts from that module,
            // which has no file of its own. `crate::` and an external crate
            // resolve as anywhere; `super::` from a module directly in the
            // file names the file's module; anything else stays unresolved.
            // Inside the body's closing brace: within the function and any
            // block or inline module that encloses it.
            let inside = from
                .source_end_byte
                .saturating_sub(1)
                .max(from.source_start_byte);
            let depth = self.modules.rust_inline_depth(&from.file_path, inside);
            let mut segments = segments;
            // A module declared in a block around the call shadows a file-level
            // child or crate of the same name.
            if self.modules.rust_is_scoped(&from.file_path, head, inside) {
                continue;
            }
            if depth > 0 {
                match head {
                    "crate" => {}
                    "super" if depth == 1 => segments[0] = "self",
                    "self" | "super" => continue,
                    _ if bound.is_some()
                        || self.modules.rust_is_child(&from.file_path, head, inside) =>
                    {
                        continue
                    }
                    _ => {}
                }
            }
            // A generic parameter of the caller hides an imported type.
            let container = self
                .source
                .symbols
                .iter()
                .find(|s| s.id == from.container_id && !from.container_id.is_empty());
            if bound.is_some()
                && (rust_generics(&from.signature).any(|g| g == head)
                    || container.is_some_and(|c| rust_generics(&c.signature).any(|g| g == head)))
            {
                continue;
            }
            let mut spec = segments.join("::");
            if let Some(b) = bound {
                spec.replace_range(..head.len(), &b.raw[0]);
            }
            // The module is the whole path, or the path before a type name.
            let (module, owner) = match spec.rsplit_once("::") {
                Some((module, ty)) if ty.starts_with(char::is_uppercase) => (module, Some(ty)),
                None if spec.starts_with(char::is_uppercase) => continue,
                _ => (spec.as_str(), None),
            };
            let Some(file) = self.modules.rust_module(&from.file_path, module) else {
                continue;
            };
            let path = self.modules.path(file);
            // A function-local item is not a module member.
            let mut targets = self.named(&c[2]).filter(|s| {
                s.id != from.id
                    && !s.local
                    && s.file_path == path
                    && match owner {
                        Some(ty) => {
                            s.kind == "method"
                                && s.qualified_name.rsplit_once('.').is_some_and(
                                    |(container, _)| container.rsplit('.').next() == Some(ty),
                                )
                        }
                        // A function of an inline `mod` block belongs to that module.
                        None => {
                            s.kind == "function"
                                && s.container_id.is_empty()
                                && self.modules.rust_inline_depth(path, s.source_start_byte) == 0
                        }
                    }
            });
            let (Some(to), None) = (targets.next(), targets.next()) else {
                continue;
            };
            let mut r = resolved_call(
                from,
                to,
                0.86,
                "Rust path call resolved through module files",
                scope(from, to),
                "import_resolved",
            );
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("{}::{}", segments.join("::"), &c[2]),
            );
            emit(r);
        }
    }
    pub(super) fn php_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        for c in re!(r"(\\?[A-Za-z_]\w*(?:\\[A-Za-z_]\w*)*)\s*::\s*(\w+)\s*\(").captures_iter(block)
        {
            let class = c[1].rsplit('\\').next().unwrap();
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
            let Some(end) = idioms::after_args(block, c.get(0).unwrap().end() - 1) else {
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
            let Some(next) = idioms::after_args(block, c.get(0).unwrap().end() - 1) else {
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

    pub(super) fn perl_calls<'b>(
        &self,
        block: &'b str,
        from: &Symbol,
        calls: &mut Vec<Site<'b>>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let in_package = |package: &str, name: &str| {
            let mut items = self.named(name).filter(|s| {
                matches!(s.kind.as_str(), "function" | "method")
                    && package_file(&s.file_path, package)
            });
            match (items.next(), items.next()) {
                (Some(t), None) => Some(t),
                _ => None,
            }
        };
        // A single getter may change the result type. Only multi-hop
        // chains whose every hop resolves in this package are fluent.
        let fluent = |mut chain: &str, package: &str| {
            let mut hops = 0;
            chain = chain.trim();
            while !chain.is_empty() && !chain.starts_with(',') {
                let Some(hop) = re!(r"^->\s*(\w+)\s*").captures(chain) else {
                    return false;
                };
                if in_package(package, &hop[1]).is_none() {
                    return false;
                }
                chain = &chain[hop.get(0).unwrap().end()..];
                if chain.starts_with('(') {
                    let Some(end) = idioms::after_args(chain, 0) else {
                        return false;
                    };
                    chain = chain[end..].trim_start();
                }
                hops += 1;
            }
            hops >= 2
        };
        let mut vars = HashMap::new();
        let mut consumed = HashSet::new();
        let mut stale = HashSet::new();
        for c in re!(r"\$(\w+)\s*=\s*([A-Z]\w*(?:::\w+)*)\s*->\s*new\b").captures_iter(block) {
            let lhs = c.get(1).unwrap();
            let package = c.get(2).unwrap().as_str();
            let mut tail = block[c.get(0).unwrap().end()..].trim_start();
            if tail.starts_with('(') {
                let Some(end) = idioms::after_args(tail, 0) else {
                    continue;
                };
                tail = tail[end..].trim_start();
            }
            if tail.starts_with("->") && !fluent(tail.split(['\n', ';']).next().unwrap(), package) {
                continue;
            }
            if vars
                .insert(lhs.as_str(), package)
                .is_some_and(|v| v != package)
            {
                stale.insert(lhs.as_str());
            }
            consumed.insert(lhs.start());
        }
        let chains = re!(r"\$(\w+)\s*=\s*\$(\w+)([^\n;]*)")
            .captures_iter(block)
            .collect::<Vec<_>>();
        loop {
            let mut changed = false;
            for c in &chains {
                let lhs = c.get(1).unwrap();
                if vars.contains_key(lhs.as_str()) {
                    continue;
                }
                let Some(&package) = vars.get(&c[2]) else {
                    continue;
                };
                if fluent(&c[3], package) {
                    vars.insert(lhs.as_str(), package);
                    consumed.insert(lhs.start());
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for c in re!(r"\$(\w+)\s*(?:\*\*|\|\||//|&&|<<|>>|[-+*/%.x|^&])?=").captures_iter(block) {
            let lhs = c.get(1).unwrap();
            if !block[c.get(0).unwrap().end()..].starts_with(['=', '~', '>'])
                && !consumed.contains(&lhs.start())
            {
                stale.insert(lhs.as_str());
            }
        }
        for c in re!(r"\(([^()\n]*)\)\s*=").captures_iter(block) {
            if block[c.get(0).unwrap().end()..].starts_with(['=', '~', '>']) {
                continue;
            }
            for var in re!(r"\$(\w+)").captures_iter(c.get(1).unwrap().as_str()) {
                stale.insert(var.get(1).unwrap().as_str());
            }
        }
        for c in re!(r"\b(?:for|foreach)\s+(?:my\s+)?\$(\w+)\b").captures_iter(block) {
            stale.insert(c.get(1).unwrap().as_str());
        }
        vars.retain(|name, _| !stale.contains(name));
        for c in re!(r"(?:\$?[A-Za-z_]\w*|[A-Za-z_]\w*(?:::[A-Za-z_]\w*)*)[ \t]*(?:->[ \t]*[A-Za-z_]\w*[ \t]*(?:\([^()\n]*\))?[ \t]*)+").find_iter(block){
            let chain=c.as_str();
            let receiver=chain.split("->").next().unwrap().trim().trim_start_matches('$');
            let mut depth=0;
            let mut hops=Vec::new();
            for site in re!(r"\(|\)|->\s*(\w+)").captures_iter(chain){
                match &site[0] {"("=>depth+=1,")"=>depth-=1,_ if depth==0=>hops.push(site.get(1).unwrap().as_str()),_=>{}}
            }
            let Some(&method)=hops.last()else{continue};
            if method=="new"{continue}
            let mut call=Site{receiver,method,arg_open:None,resolved:false};
            if hops.len()==1{
                if let Some(to)=vars.get(receiver).and_then(|p|in_package(p,method)).filter(|s|s.id!=from.id){
                    emit(call.call(from,to,0.76,"Perl receiver call resolved via inferred package receiver type","type_inferred"));
                    call.resolved=true;
                }
            }
            calls.push(call);
        }
    }
}
