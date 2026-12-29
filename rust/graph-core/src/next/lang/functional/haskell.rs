//! Haskell applications, module qualifiers, and imports.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Imports<'a> {
    aliases: HashMap<&'a str, &'a str>,
    named: HashSet<(&'a str, &'a str)>,
    open: HashSet<&'a str>,
}

impl<'a> Imports<'a> {
    pub fn new(source: &'a str) -> Self {
        let mut imports = Self::default();
        for cap in re!(r"(?m)^[ \t]*import\s+(qualified\s+)?([A-Z][\w'.]*)(?:[ \t]+as\s+([A-Z][\w'.]*))?(?:\s*\(([^)]*)\))?").captures_iter(source) {
            let Some(module) = cap.get(2).map(|name| name.as_str()) else { continue; };
            imports.aliases.insert(module,module);
            if let Some(alias)=cap.get(3){imports.aliases.insert(alias.as_str(),module);}
            if cap.get(1).is_none(){
                if let Some(names)=cap.get(4){
                    for m in re!(r"\b[a-z_][\w']*").find_iter(names.as_str()){
                        imports.named.insert((module,m.as_str()));
                    }
                } else { imports.open.insert(module); }
            }
        }
        imports
    }
    pub fn scan(
        &self,
        from: &Symbol,
        block: &str,
        global: &ByName,
        emit: &mut dyn FnMut(Relation),
    ) {
        if from.kind != "function" {
            return;
        }
        let masked = re!(r#"(?s)\{-.*?-\}|--[^\n]*|"(?:\\.|[^"\\])*""#).replace_all(
            block,
            |c: &regex::Captures| if c[0].starts_with('"') { "\"\"" } else { " " },
        );
        let Some((head, body)) = masked.split_once('=') else {
            return;
        };
        let ident = re!(r"\b[a-z_][A-Za-z0-9_']*");
        let mut bound: HashSet<_> = ident.find_iter(head).map(|m| m.as_str()).collect();
        for cap in re!(r"(?:\blet\s+|\\|\bwhere\s+|\bof\s+\{?\s*|[;{]\s*)([^;{}\n=]*?)(?:<-|->|=)")
            .captures_iter(body)
        {
            let Some(binding) = cap.get(1) else {
                continue;
            };
            bound.extend(ident.find_iter(binding.as_str()).map(|m| m.as_str()));
        }
        let mut sites = BTreeSet::new();
        let mut callback = false;
        for cap in re!(r"\b((?:[A-Z][\w']*\.)*)([a-z_][\w']*)").captures_iter(body) {
            let (Some(m), Some(prefix), Some(token)) = (cap.get(0), cap.get(1), cap.get(2)) else {
                continue;
            };
            let qualifier = prefix.as_str().trim_end_matches('.');
            let name = token.as_str();
            let before = &body[..m.start()];
            let after = &body[m.end()..];
            let skip = qualifier.is_empty() && bound.contains(name);
            let applied = application(before, after);
            if !skip && (applied || callback) {
                sites.insert((qualifier, name));
            }
            callback = !skip
                && applied
                && matches!(
                    name,
                    "all"
                        | "any"
                        | "filter"
                        | "find"
                        | "foldl"
                        | "foldl'"
                        | "foldr"
                        | "fmap"
                        | "map"
                        | "mapM"
                        | "mapM_"
                        | "sortOn"
                        | "traverse"
                        | "traverse_"
                )
                && !global.get(name).into_iter().flatten().any(|s| {
                    s.language == "Haskell" && matches!(s.kind.as_str(), "function" | "method")
                });
        }
        for (qualifier, name) in sites {
            let candidates = global.get(name).into_iter().flatten().filter(|s| {
                s.id != from.id
                    && s.language == "Haskell"
                    && matches!(s.kind.as_str(), "function" | "method")
            });
            for (priority,confidence,reason,scope,resolution) in [
                (0,0.92,"bare application resolved to same-file top-level binding","file","exact"),
                (1,0.86,"bare application named in an explicit import list, resolved to the imported module","module","import_resolved"),
                (2,0.80,"bare application resolved to a module imported unqualified","module","import_resolved"),
                (3,0.90,"qualified application resolved through import qualifier to defining module","module","exact")
            ] {
                if (priority==3)==qualifier.is_empty(){continue}
                let mut found=false;
                for to in candidates.clone(){
                    let defines=|module:&str| {
                        if !matches!(extension(&to.file_path),"hs"|"hsc"){return false}
                        let path=module.replace('.',"/");
                        let file=stem(&to.file_path);
                        file==path || file.strip_suffix(&path).is_some_and(|p|p.ends_with('/'))
                    };
                    if match priority {
                        0=>to.file_path==from.file_path && to.kind=="function",
                        1=>self.named.iter().any(|(m,n)|*n==name && defines(m)),
                        2=>self.open.iter().any(|m|defines(m)),
                        _=>self.aliases.get(qualifier).is_some_and(|m|defines(m)),
                    }{
                        let mut r=resolved_call(from,to,confidence,reason,scope,resolution);
                        let detail=if qualifier.is_empty(){name.to_owned()}else{format!("{qualifier}.{name}")};
                        r.evidence.push(Evidence::symbol("call_site",from,&detail));
                        emit(r);
                        found=true;
                    }
                }
                if found{break}
            }
        }
    }
}

fn application(before: &str, after: &str) -> bool {
    let left = before.trim_end();
    let right = after.trim_start();
    if before.ends_with('\x60') && after.starts_with('\x60') {
        return true;
    }
    let word = left.rsplit(char::is_whitespace).next().unwrap_or("");
    if matches!(word, ">>=" | "&" | "." | ">=>" | "<=<") {
        return true;
    }
    if !before[left.len()..].contains('\n')
        && left.ends_with(|c: char| c.is_alphanumeric() || "_')]}".contains(c))
        && !matches!(
            word,
            "if" | "then" | "else" | "case" | "of" | "do" | "in" | "let" | "where"
        )
    {
        return false;
    }
    right.starts_with(|c: char| c.is_alphanumeric() || "_([\"'".contains(c))
        || matches!(
            right.split_whitespace().next(),
            Some("$" | "$!" | "." | "=<<" | "<$>" | "<$!>" | "<*>")
        )
}
