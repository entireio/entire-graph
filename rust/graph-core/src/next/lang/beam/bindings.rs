//! Module-qualified calls resolve by source filename or the -module attribute.
//! Calls of different arities can share a spelling in a single caller.
use super::*;
use crate::syntax::call_sites::{erlang::Facts, Exclusions};
use std::collections::BTreeMap;

fn sites(block: &str) -> BTreeMap<(String, String), Vec<usize>> {
    let code = re!(r#"(?s)\$\\?.|%[^\r\n]*|"(?:\\.|[^"\\])*(?:"|$)|'(?:\\.|[^'\\])*(?:'|$)"#)
        .replace_all(block, |c: &regex::Captures| {
            c[0].bytes()
                .map(|b| if b == b'\n' { '\n' } else { ' ' })
                .collect::<String>()
        });
    let mut sites = BTreeMap::<_, Vec<usize>>::new();
    let mut remote = HashSet::new();
    let ignored = |i| code[..i].ends_with([':', '?', '#', '.', '\'']);
    for c in re!(r"\b([a-z][A-Za-z0-9_@]*)\s*:\s*([a-z][A-Za-z0-9_@]*)\s*\(").captures_iter(&code) {
        let (Some(module), Some(function)) = (c.get(1), c.get(2)) else {
            continue;
        };
        if !ignored(module.start()) {
            remote.insert(function.start());
            sites
                .entry((module.as_str().into(), function.as_str().into()))
                .or_default()
                .push(function.start());
        }
    }
    for c in re!(r"\?MODULE\s*:\s*([a-z][A-Za-z0-9_@]*)\s*\(").captures_iter(&code) {
        let Some(function) = c.get(1) else {
            continue;
        };
        let start = function.start();
        remote.insert(start);
        sites
            .entry((String::new(), function.as_str().into()))
            .or_default()
            .push(start);
    }
    for c in re!(r"\b([a-z][A-Za-z0-9_@]*)\s*\(").captures_iter(&code) {
        let Some(function) = c.get(1) else {
            continue;
        };
        let start = function.start();
        if start == 0
            || code[..start].ends_with(['\n', '\r'])
            || ignored(start)
            || remote.contains(&start)
            || matches!(
                &c[1],
                "fun"
                    | "case"
                    | "if"
                    | "receive"
                    | "after"
                    | "begin"
                    | "end"
                    | "try"
                    | "catch"
                    | "when"
                    | "of"
                    | "andalso"
                    | "orelse"
                    | "not"
                    | "and"
                    | "or"
                    | "xor"
                    | "band"
                    | "bor"
                    | "bxor"
                    | "bnot"
                    | "bsl"
                    | "bsr"
                    | "div"
                    | "rem"
            )
        {
            continue;
        }
        sites
            .entry((String::new(), function.as_str().into()))
            .or_default()
            .push(start);
    }
    sites
}

pub(super) struct Project<'a> {
    pub(super) modules: HashSet<(&'a str, &'a str)>,
    facts: HashMap<&'a str, &'a Facts>,
    headers: HashMap<&'a str, Option<(&'a str, &'a Facts)>>,
}

impl<'a> Project<'a> {
    pub(super) fn new(files: &'a [File]) -> Self {
        let mut modules = HashSet::new();
        let mut facts = HashMap::new();
        let mut headers = HashMap::new();
        for file in files
            .iter()
            .filter(|f| bind::rules(&f.language).pass == FilePass::Erlang)
        {
            for module in file.symbols.iter().filter(|s| s.kind == "module") {
                modules.insert((module.file_path.as_str(), module.name.as_str()));
            }
            let path = file.path.as_str();
            let parsed = match &file.call_exclusions {
                Exclusions::ErlangCalls(known) => Some(known.as_ref()),
                _ => None,
            };
            if let Some(known) = parsed {
                facts.insert(path, known);
            }
            if path.ends_with(".hrl") {
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                headers
                    .entry(name)
                    .and_modify(|old| *old = None)
                    .or_insert(parsed.map(|header| (dir, header)));
            }
        }
        Self {
            modules,
            facts,
            headers,
        }
    }

    // A bare filename resolves beside the including source even when another
    // application has its own header of the same name. Without a local file,
    // use the sibling include/ convention only for a unique workspace name.
    fn header(&self, dir: &str, name: &str) -> Option<&Facts> {
        if let Some((parent, header)) = self.headers.get(name)? {
            let sibling = dir
                .strip_suffix("src")
                .filter(|p| p.is_empty() || p.ends_with('/'));
            return (*parent == dir
                || sibling.is_some_and(|p| parent.strip_prefix(p) == Some("include")))
            .then_some(*header);
        }
        if dir.is_empty() {
            return self.facts.get(name).copied();
        }
        self.facts.get(format!("{dir}/{name}").as_str()).copied()
    }

    // No expansion or recursive include search. A direct header must supply
    // one unconditional single argument. Any conflicting definition vetoes it.
    fn single_argument(&self, path: &str, name: &str, at: usize) -> Option<()> {
        let file = self.facts.get(path)?;
        if file.opaque
            || file.conditional
            || file.includes.len() > 32
            || file.defines.iter().any(|(key, _)| key == name)
        {
            return None;
        }
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut found = false;
        for (end, include) in &file.includes {
            if *end > at {
                break;
            }
            let header = self.header(dir, include)?;
            if header.opaque || !header.includes.is_empty() || header.defines.len() > 1024 {
                return None;
            }
            for (key, single) in &header.defines {
                if key == name {
                    if found || !single || header.conditional {
                        return None;
                    }
                    found = true;
                }
            }
        }
        found.then_some(())
    }

    fn declaration(&self, to: &Symbol) -> Option<usize> {
        let decls = &self.facts.get(to.file_path.as_str())?.declarations;
        let i = decls
            .binary_search_by_key(&to.source_start_byte, |d| d.0)
            .ok()?;
        Some(decls[i].1)
    }

    pub(super) fn scan(
        &self,
        from: &Symbol,
        block: &str,
        base: usize,
        global: &ByName,
        output: Option<&scip::Sites>,
        emit: &mut dyn FnMut(Relation),
    ) {
        if from.kind != "function" {
            return;
        }
        let calls = self
            .facts
            .get(from.file_path.as_str())
            .map(|f| f.calls.as_slice())
            .unwrap_or_default();
        for ((module, name), positions) in sites(block) {
            let mut candidates = Vec::new();
            for to in global.get(name.as_str()).into_iter().flatten() {
                if to.id == from.id || to.language != "Erlang" || to.kind != "function" {
                    continue;
                }
                let (confidence, reason, scope) = if module.is_empty() {
                    if to.file_path != from.file_path {
                        continue;
                    }
                    (0.92, "local call resolved to same-module function", "file")
                } else {
                    let base = to.file_path.rsplit('/').next().unwrap_or_default();
                    if base.strip_suffix(".erl") != Some(&module)
                        && !self
                            .modules
                            .contains(&(to.file_path.as_str(), module.as_str()))
                    {
                        continue;
                    }
                    (
                        0.9,
                        "remote call resolved to the module named by the qualifier",
                        "module",
                    )
                };
                let mut r = resolved_call(from, to, confidence, reason, scope, "exact");
                let detail = if module.is_empty() {
                    name.to_owned()
                } else {
                    format!("{module}:{name}")
                };
                r.evidence
                    .push(Evidence::symbol("call_site", from, &detail));
                candidates.push((r, self.declaration(to), None));
            }
            // Keep a candidate once if any occurrence can refer to it. Resolve
            // measured offsets per occurrence, never per short name. A scanner
            // hit not confirmed by the tree cannot establish an exact position.
            let competing = candidates.first().is_some_and(|(_, first, _)| {
                candidates
                    .iter()
                    .skip(1)
                    .any(|(_, n, _)| n != first || n.is_none())
            });
            for pos in positions {
                let at = base + pos;
                let site = calls.binary_search_by_key(&at, |c| c.0).ok().map(|i| {
                    calls[i].1.as_ref().and_then(|args| {
                        if let Some(name) = &args.pending {
                            self.single_argument(&from.file_path, name, at)?;
                        }
                        Some(args.count)
                    })
                });
                let mut selected = None;
                let mut ambiguous = false;
                for (edge, declared, used) in &mut candidates {
                    if matches!((site.flatten(), *declared), (Some(a), Some(b)) if a != b) {
                        continue;
                    }
                    let certain = !competing || site.flatten().is_some() && declared.is_some();
                    *used = Some(used.unwrap_or(false) || certain);
                    if selected.is_some() {
                        ambiguous = true;
                    } else {
                        selected = Some(&*edge);
                    }
                }
                if let (Some(output), Some(edge), Some(_)) = (output, selected, site) {
                    if ambiguous {
                        output.omit(edge, 1);
                    } else {
                        output.token(edge, &name, at);
                    }
                }
            }
            for (mut edge, _, used) in candidates {
                let Some(certain) = used else { continue };
                if !certain {
                    edge.resolution = "name_only".into();
                    edge.provenance = "AMBIGUOUS".into();
                    edge.reason = "Erlang call arity unresolved among same-name functions".into();
                    edge.confidence = 0.62;
                }
                emit(edge);
            }
        }
    }
}

#[test]
fn erlang_arity_survives_cached_facts_and_nested_calls() {
    let files = [
        (
            "transport.erl",
            r#"-module(transport).
new() -> empty.
new({kind, X}) when is_list(X) -> X;
new(X) -> X.
new(Module, State) -> {Module, State}.
"#,
        ),
        (
            "client.erl",
            r#"-module(client).
-define(ARGS, client, state).
local(X) -> X.
local(X, Y) -> {X, Y}.
remote(State) -> transport:new(?MODULE, State).
single() -> transport:new({kind, [<<1, 2>>, "x,y"]}).
mixed() -> {transport:new(), transport:new(local(1, 2), % comment
                                        #{key => {a, b}})}.
own() -> ?MODULE:local({a, b}).
unknown() -> transport:new(?ARGS).
partial() -> {transport:new(?ARGS), transport:new(ok)}.
"#,
        ),
        (
            "include/forms.hrl",
            "-define(FORM, {struct, [{1, string}, {2, i32}]}).\n",
        ),
        (
            "include/conditional.hrl",
            "-ifdef(SWITCH).\n-define(MAYBE, {ok, yes}).\n-endif.\n",
        ),
        (
            "src/forms.erl",
            r#"-module(forms).
-include("forms.hrl").
-include("conditional.hrl").
tuple() -> transport:new(self(), ?FORM).
conditional() -> transport:new(self(), ?MAYBE).
"#,
        ),
        (
            "sized.erl",
            r#"-module(sized).
-ifdef(TEST).
-include_lib("eunit/include/eunit.hrl").
-endif.
-define(WIDTH, 10).
-ifdef(TEST).
-define(BRANCH, {ok, 2}).
-else.
-define(BRANCH, x, y).
-endif.
sized() -> transport:new(?WIDTH).
branch() -> transport:new(?BRANCH).
-undef(WIDTH).
-define(WIDTH, a, b).
changed() -> transport:new(?WIDTH).
"#,
        ),
        ("other/defs.hrl", "-define(MAX, [x, y]).\n"),
        ("app/defs.hrl", "-define(MAX, 3).\n"),
        (
            "app/srv.erl",
            r#"-module(srv).
-include("defs.hrl").
start() -> util:fmt(?MAX), lists:map(fun util:fmt/1, []), ok.
"#,
        ),
        (
            "app/util.erl",
            "-module(util).\nfmt(X) -> fmt(X, 1).\nfmt(X, _Y) -> X.\n",
        ),
        ("alt/include/defs.hrl", "-define(MAX, 4).\n"),
        (
            "alt/src/client2.erl",
            r#"-module(client2).
-include("defs.hrl").
uncertain() -> util:fmt(?MAX).
"#,
        ),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, src)| File {
                id: format!("file:{path}"),
                path: path.into(),
                content: src.as_bytes().to_vec(),
                language: "Erlang".into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut names = HashMap::new();
    for file in &mut inv.files {
        let bytes = serde_json::to_vec(&file.call_exclusions).unwrap();
        file.call_exclusions = serde_json::from_slice(&bytes).unwrap();
        for symbol in &file.symbols {
            names.insert(
                symbol.id.clone(),
                (symbol.name.to_string(), symbol.start_line),
            );
        }
    }
    let mut edges = BTreeMap::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS" {
                let caller = names[&edge.from_id].0.as_str();
                let (target, line) = &names[&edge.to_id];
                let ambiguous = matches!(
                    caller,
                    "conditional" | "unknown" | "uncertain" | "branch" | "changed"
                ) || caller == "partial" && *line != 3;
                assert_eq!(
                    edge.resolution == "name_only",
                    ambiguous,
                    "{caller} -> {line}"
                );
                edges
                    .entry((caller, target.as_str()))
                    .or_insert_with(Vec::new)
                    .push(*line);
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for lines in edges.values_mut() {
        lines.sort_unstable();
    }
    for (caller, target, expected) in [
        ("remote", "new", vec![5]),
        ("single", "new", vec![3]),
        ("mixed", "new", vec![2, 5]),
        ("mixed", "local", vec![4]),
        ("own", "local", vec![3]),
        ("unknown", "new", vec![2, 3, 5]),
        ("partial", "new", vec![2, 3, 5]),
        ("tuple", "new", vec![5]),
        ("conditional", "new", vec![2, 3, 5]),
        ("sized", "new", vec![3]),
        ("branch", "new", vec![2, 3, 5]),
        ("changed", "new", vec![2, 3, 5]),
        ("start", "fmt", vec![2]),
        ("fmt", "fmt", vec![3]),
        ("uncertain", "fmt", vec![2, 3]),
    ] {
        assert_eq!(
            edges.get(&(caller, target)),
            Some(&expected),
            "{caller}: {edges:?}"
        );
    }
}

#[test]
fn erlang_comments_keep_one_function_and_the_first_clause_identity() {
    fn collect(gap: &str) -> (Vec<String>, Vec<(String, String)>) {
        let src = format!("-module(sample).\nleaf(X) -> X.\nwrap(X) -> wrap(X, 2).\nwrap([], _) -> [];{gap}\nwrap(X, _) -> leaf(X).\n");
        let mut inv = crate::model::Inventory {
            full: true,
            files: vec![File {
                id: "file:sample.erl".into(),
                path: "sample.erl".into(),
                language: "Erlang".into(),
                content: src.into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols = &inv.files[0].symbols;
        let wrappers: Vec<_> = symbols.iter().filter(|s| s.name == "wrap").collect();
        assert_eq!(wrappers.len(), 2);
        let first = wrappers.iter().find(|s| s.start_line == 4).unwrap();
        assert_eq!(first.end_line, 5 + gap.matches('\n').count());
        let caller = first.id.clone();
        let leaf = symbols
            .iter()
            .find(|s| s.name == "leaf")
            .unwrap()
            .id
            .clone();
        let ids = wrappers.iter().map(|s| s.id.clone()).collect();
        let mut edges = Vec::new();
        crate::next::link::resolve_with_sites(
            &mut inv,
            |r| {
                if r.kind == "CALLS" {
                    edges.push((r.from_id, r.to_id));
                }
            },
            None,
        );
        assert!(edges.contains(&(caller, leaf)), "{edges:?}");
        (ids, edges)
    }
    assert_eq!(collect(""), collect(" % handled above\n% second clause"));
}

#[cfg(test)]
mod tests {
    #[test]
    fn strip_non_calls() {
        let sites=super::sites("f(X) -> ?MODULE:g(X), other : h(X), ?macro(X), $%, local(X), \"hidden(X)\". % missing()\n");
        assert_eq!(
            {
                let mut names = sites.into_keys().collect::<Vec<_>>();
                names.sort();
                names
            },
            [
                ("".into(), "g".into()),
                ("".into(), "local".into()),
                ("other".into(), "h".into())
            ]
        );
    }
}
