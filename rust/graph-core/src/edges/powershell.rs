//! PowerShell command resolution is case insensitive and limited to the
//! current scope and explicitly loaded repository files.
use super::*;
use crate::syntax::powershell::Invocation;

#[derive(Default)]
pub(super) struct Index<'a> {
    paths: HashMap<String, Option<&'a File>>,
    modules: HashMap<String, Option<&'a File>>,
}

fn literal(text: &str) -> Option<String> {
    let path = match text.chars().next()? {
        quote @ ('\'' | '"') => text[1..].strip_suffix(quote)?,
        _ => text,
    };
    let mut path = path.replace('\\', "/").to_lowercase();
    if !text.starts_with('\'') {
        for prefix in ["$psscriptroot/", "${psscriptroot}/"] {
            if path.starts_with(prefix) {
                // Preserve the explicit directory. A missing rooted path
                // must never fall back to name-only module resolution.
                path.replace_range(..prefix.len(), "./");
                break;
            }
        }
    }
    (!path.is_empty()
        && !path.starts_with('/')
        && !path.contains(['$', '`', '*', '?', ':', '"', '\'']))
    .then_some(path)
}

impl<'a> Index<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let mut index = Self::default();
        for file in inv
            .files
            .iter()
            .filter(|f| f.language == "PowerShell" && !f.skip)
        {
            let path = file.path.to_lowercase();
            if path.ends_with(".psm1") {
                let name = stem(&path).rsplit('/').next().unwrap();
                index
                    .modules
                    .entry(name.into())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(file));
            }
            index
                .paths
                .entry(path)
                .and_modify(|v| *v = None)
                .or_insert(Some(file));
        }
        index
    }

    fn target(&self, from: &File, invocation: &Invocation) -> Option<&'a File> {
        let (spec, module) = match invocation {
            Invocation::Source(path) => (literal(path)?, false),
            Invocation::Module(path) => (literal(path)?, true),
            Invocation::Call(_) => return None,
        };
        let path = modules::clean(&directory(&from.path).to_lowercase(), &spec);
        if let Some(target) = self.paths.get(&path) {
            return *target;
        }
        if module {
            let name = spec.rsplit('/').next()?;
            for candidate in [format!("{path}.psm1"), format!("{path}/{name}.psm1")] {
                if let Some(target) = self.paths.get(&candidate) {
                    return *target;
                }
            }
            if !spec.contains('/') {
                return self
                    .modules
                    .get(spec.strip_suffix(".psm1").unwrap_or(&spec))
                    .copied()
                    .flatten();
            }
        }
        None
    }

    pub(super) fn resolve(&self, file: &File, emit: &mut dyn FnMut(Relation)) {
        let mut imported = HashSet::new();
        let mut bindings = HashMap::<(Option<usize>, String), Option<&Symbol>>::new();
        for cmd in &file.powershell {
            let Some(target) = self.target(file, &cmd.kind) else {
                continue;
            };
            if target.id == file.id || !imported.insert((cmd.owner, &target.path)) {
                continue;
            }
            emit(Relation {
                record_type: "relation",
                from_id: file.id.clone(),
                to_id: target.id.clone(),
                kind: "IMPORTS".into(),
                confidence: 0.95,
                reason: "PowerShell command resolved to repository file".into(),
                relation_scope: "module".into(),
                resolution: "import_resolved".into(),
                target_kind: "file".into(),
                evidence: vec![Evidence::new(
                    "import",
                    &file.path,
                    cmd.line,
                    cmd.line,
                    &target.path,
                )],
                provenance: "EXTRACTED".into(),
                ..Default::default()
            });
            for s in target
                .symbols
                .iter()
                .filter(|s| s.kind == "function" && !s.local)
            {
                bindings
                    .entry((cmd.owner, s.name.to_lowercase()))
                    .and_modify(|v| *v = None)
                    .or_insert(Some(s));
            }
        }
        let mut locals = HashMap::new();
        let ids: HashMap<_, _> = file
            .symbols
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect();
        for s in file.symbols.iter().filter(|s| s.kind == "function") {
            let owner = ids.get(s.container_id.as_str()).copied();
            locals
                .entry((owner, s.name.to_lowercase()))
                .and_modify(|v| *v = None)
                .or_insert(Some(s));
        }
        for cmd in &file.powershell {
            let Invocation::Call(name) = &cmd.kind else {
                continue;
            };
            let lookup = |owner| {
                let key = (owner, name.clone());
                locals.get(&key).or_else(|| bindings.get(&key))
            };
            let Some(Some(target)) = lookup(cmd.owner).or_else(|| lookup(None)) else {
                continue;
            };
            let local = target.file_path == file.path;
            let from = cmd.owner.map_or(&file.id, |i| &file.symbols[i].id);
            emit(Relation {
                record_type: "relation",
                from_id: from.clone(),
                to_id: target.id.clone(),
                kind: "CALLS".into(),
                confidence: if local { 0.95 } else { 0.9 },
                reason: "PowerShell command resolved to visible function".into(),
                relation_scope: if local { "file" } else { "module" }.into(),
                resolution: if local { "exact" } else { "import_resolved" }.into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new("call", &file.path, cmd.line, cmd.line, name)],
                provenance: "EXTRACTED".into(),
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(sources: &[(&str, &str)]) -> Vec<Relation> {
        let mut inv = Inventory {
            files: sources
                .iter()
                .map(|&(path, source)| File {
                    id: path.into(),
                    path: path.into(),
                    language: "PowerShell".into(),
                    content: source.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut edges = Vec::new();
        crate::edges::resolve(&inv, &mut |r| edges.push(r));
        edges
    }

    #[test]
    fn relative_dot_sources_and_module_names() {
        let edges = run(&[
            (
                "run/main.ps1",
                r#". $PSScriptRoot/../src/lib.ps1
Import-Module -Force Jobs
function Run { get-job | Send-Result }
"#,
            ),
            ("src/lib.ps1", "filter Get-Job { $_ }"),
            ("src/Jobs.psm1", "function Send-Result {}"),
            ("unrelated.ps1", "function Get-Job {}"),
        ]);
        let targets: Vec<_> = edges
            .iter()
            .map(|r| (r.kind.as_str(), r.to_id.as_str()))
            .collect();
        assert_eq!(
            targets,
            [
                ("IMPORTS", "src/lib.ps1"),
                ("IMPORTS", "src/Jobs.psm1"),
                ("CALLS", ":PowerShell:src/lib.ps1:function:Get-Job"),
                ("CALLS", ":PowerShell:src/Jobs.psm1:function:Send-Result"),
            ]
        );
    }

    #[test]
    fn no_dynamic_external_or_unrelated_commands() {
        let edges = run(&[
            (
                "deploy.ps1",
                r#"
# . ./unrelated.ps1
. '$PSScriptRoot/unrelated.ps1'
Import-Module $target
Import-Module Missing
Import-Module $PSScriptRoot/Other.psm1
function Test-Local { Write-Host "Invoke-Hidden" }
function Run {
    & 'Test-Local'
    Invoke-Expression "Test-Local"
    Write-Host 'Test-Local'
    Invoke-Hidden
}
"#,
            ),
            ("unrelated.ps1", "function Invoke-Hidden {}"),
            ("src/Other.psm1", "function Invoke-Other {}"),
        ]);
        assert!(edges.is_empty(), "{edges:?}");
    }

    #[test]
    fn local_import_is_scoped_and_ambiguous_calls_are_omitted() {
        let edges = run(&[
            (
                "main.ps1",
                r#"function Run {
    . ./lib.ps1
    Import-Module $PSScriptRoot/Other.psm1
    Start-Work
    Get-Value
}
Start-Work
"#,
            ),
            ("lib.ps1", "function Start-Work {}\nfunction Get-Value {}"),
            ("Other.psm1", "function Get-Value {}"),
        ]);
        let calls: Vec<_> = edges.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(calls.len(), 1, "{edges:?}");
        assert!(calls[0].from_id.ends_with(":Run"));
        assert!(calls[0].to_id.ends_with(":Start-Work"));
    }

    #[test]
    fn malformed_script_surfaces_a_partial_failure() {
        let parsed = crate::syntax::powershell::parse("bad.ps1", b"function Bad {");
        assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(parsed.failures[0].file_path, "bad.ps1");
    }
}
