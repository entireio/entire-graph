use super::*;

pub(in crate::edges::full_calls::receivers) fn perl_mask(masked: &str) -> String {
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
            .chars()
            .next()
            .is_some_and(|c| c.is_uppercase() || crate::unicode::caseless(c))
}

impl Calls<'_> {
    pub(in crate::edges::full_calls::receivers) fn perl_calls<'b>(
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
