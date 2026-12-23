//! Resolve only explicit Solidity visibility paths. A unique short name
//! elsewhere in the repository is not sufficient evidence for a call.
use super::*;
use crate::syntax::solidity::{Facts, Import, Kind, Site};

struct Scope<'a> {
    facts: &'a Facts,
    by_offset: HashMap<usize, &'a Symbol>,
    names: ByName<'a>,
    imports: Vec<(&'a Import, &'a str)>,
}

#[derive(Default)]
struct Index<'a> {
    scopes: HashMap<&'a str, Scope<'a>>,
    bases: HashMap<&'a str, Vec<&'a Symbol>>,
    extensions: HashMap<&'a str, Vec<(&'a str, &'a Symbol)>>,
}

fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

impl<'a> Scope<'a> {
    fn new(
        f: &'a File,
        facts: &'a Facts,
        files: &HashMap<&str, &'a File>,
        emit: &mut dyn FnMut(Relation),
    ) -> Self {
        let mut names = ByName::new();
        let mut by_offset = HashMap::new();
        for s in &f.symbols {
            names.entry(&s.qualified_name).or_default().push(s);
            by_offset.insert(s.source_start_byte, s);
        }
        let mut imports = Vec::new();
        for import in &facts.imports {
            let relative = import.path.starts_with("./") || import.path.starts_with("../");
            let path = modules::clean(if relative { directory(&f.path) } else { "" }, &import.path);
            let mut edge = Relation {
                from_id: f.id.clone(),
                kind: "IMPORTS".into(),
                reason: "Solidity import directive".into(),
                evidence: vec![Evidence::new(
                    "import",
                    &f.path,
                    import.line,
                    import.line,
                    &import.path,
                )],
                ..Default::default()
            };
            if let Some(target) = files
                .get(path.as_str())
                .filter(|_| !import.path.starts_with('/'))
            {
                imports.push((import, target.path.as_str()));
                edge.to_id = target.id.clone();
                edge.confidence = 1.0;
                edge.relation_scope = "module".into();
                edge.target_kind = "file".into();
                edge.resolution = "import_resolved".into();
            } else {
                edge.to_id = format!("external:import:{}", import.path);
                edge.confidence = 0.8;
                edge.relation_scope = "external".into();
                edge.target_kind = "external".into();
                edge.resolution = "name_only".into();
                if relative {
                    edge.warning_codes.push("UNRESOLVED_RELATIVE_IMPORT".into());
                }
            }
            emit(edge);
        }
        Self {
            facts,
            by_offset,
            names,
            imports,
        }
    }

    fn symbol(&self, name: &str, kind: &str, args: Option<usize>) -> Option<&'a Symbol> {
        unique(self.names.get(name)?.iter().copied().filter(|s| {
            let matches_kind = if kind == "container" {
                matches!(s.kind.as_str(), "contract" | "library" | "interface")
            } else {
                s.kind == kind
            };
            matches_kind
                && args
                    .is_none_or(|arity| self.facts.arity.get(&s.source_start_byte) == Some(&arity))
        }))
    }
}

impl<'a> Index<'a> {
    fn visible(
        &self,
        path: &str,
        name: &str,
        kind: &str,
        args: Option<usize>,
    ) -> Option<&'a Symbol> {
        let scope = self.scopes.get(path)?;
        if let Some(local) = scope.symbol(name, kind, args) {
            return Some(local);
        }
        unique(scope.imports.iter().filter_map(|(import, target)| {
            let original = if let Some(namespace) = &import.namespace {
                name.strip_prefix(namespace)?.strip_prefix('.')?
            } else if !import.names.is_empty() {
                &import.names.iter().find(|(local, _)| local == name)?.1
            } else {
                name
            };
            self.scopes.get(target)?.symbol(original, kind, args)
        }))
    }

    // Solidity searches rightmost bases first. Bound the traversal by the
    // actual declarations, including when input contains inheritance cycles.
    fn member(
        &self,
        owner: &'a Symbol,
        name: &str,
        kind: &str,
        args: Option<usize>,
        skip_self: bool,
    ) -> Option<&'a Symbol> {
        let mut pending = vec![owner];
        let mut seen = HashSet::new();
        while let Some(container) = pending.pop() {
            if !seen.insert(&container.id) {
                continue;
            }
            if !skip_self || container.id != owner.id {
                let qualified = format!("{}.{name}", container.name);
                let scope = self.scopes.get(container.file_path.as_str())?;
                if scope.names.contains_key(qualified.as_str()) {
                    return scope.symbol(&qualified, kind, args);
                }
            }
            if let Some(bases) = self.bases.get(container.id.as_str()) {
                pending.extend(bases);
            }
        }
        None
    }

    fn target(&self, from: &Symbol, site: &Site) -> Option<&'a Symbol> {
        let path = from.file_path.as_str();
        let owner = from
            .qualified_name
            .split_once('.')
            .and_then(|(name, _)| self.scopes[path].symbol(name, "container", None));
        let (kind, args, local_type) = match &site.kind {
            Kind::Emit => ("event", None, None),
            Kind::Modifier => ("modifier", None, None),
            Kind::Call { local_type, args } => ("method", Some(*args), local_type.as_deref()),
            _ => return None,
        };
        let Some((receiver, name)) = site.name.rsplit_once('.') else {
            return owner
                .and_then(|s| self.member(s, &site.name, kind, args, false))
                .or_else(|| {
                    self.visible(
                        path,
                        &site.name,
                        if kind == "method" { "function" } else { kind },
                        args,
                    )
                });
        };
        if matches!(receiver, "this" | "super") {
            return self.member(owner?, name, kind, args, receiver == "super");
        }
        // An inherited field's type belongs to the declaring file, which may
        // have a different import alias than the calling file.
        let typed = local_type.map(|ty| (path, ty)).or_else(|| {
            let field = self.member(owner?, receiver, "field", None, false)?;
            let path = field.file_path.as_str();
            Some((
                path,
                self.scopes[path]
                    .facts
                    .fields
                    .get(&field.qualified_name)?
                    .as_str(),
            ))
        });
        let Some((source, ty)) = typed else {
            if let Some(container) = self.visible(path, receiver, "container", None) {
                return self.member(container, name, kind, args, false);
            }
            return self.visible(
                path,
                &site.name,
                if kind == "method" { "function" } else { kind },
                args,
            );
        };
        if let Some(container) = self.visible(source, ty, "container", None) {
            if let Some(found) = self.member(container, name, kind, args, false) {
                return Some(found);
            }
        }
        let arity = args? + 1;
        unique(
            self.extensions
                .get(owner?.id.as_str())?
                .iter()
                .filter_map(|(target, lib)| {
                    if *target != ty && *target != "*" {
                        return None;
                    }
                    self.member(lib, name, "method", Some(arity), false)
                }),
        )
    }
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let files: HashMap<_, _> = inv
        .files
        .iter()
        .filter(|f| f.language == "Solidity")
        .map(|f| (f.path.as_str(), f))
        .collect();
    if files.is_empty() {
        return;
    }
    let mut index = Index::default();
    let sources: Vec<_> = inv
        .files
        .iter()
        .filter_map(|f| Some((f, f.solidity.as_deref()?)))
        .collect();
    for &(f, facts) in &sources {
        index
            .scopes
            .insert(&f.path, Scope::new(f, facts, &files, emit));
    }
    // Bind all base classes and extensions before inspecting methods,
    // regardless of file order or declaration order within each contract.
    for declarations in [true, false] {
        for &(f, facts) in &sources {
            let scope = &index.scopes[f.path.as_str()];
            for site in &facts.sites {
                if matches!(site.kind, Kind::Base | Kind::Using(_)) != declarations {
                    continue;
                }
                let Some(from) = scope.by_offset.get(&site.from) else {
                    continue;
                };
                let (to, kind, reason) = match &site.kind {
                    Kind::Base | Kind::Using(_) => {
                        let Some(container) = index.visible(&f.path, &site.name, "container", None)
                        else {
                            continue;
                        };
                        if let Kind::Using(ty) = &site.kind {
                            if container.kind != "library" {
                                continue;
                            }
                            index
                                .extensions
                                .entry(&from.id)
                                .or_default()
                                .push((ty, container));
                            (container, "USES_TYPE", "Solidity using-for directive")
                        } else {
                            index.bases.entry(&from.id).or_default().push(container);
                            (container, "INHERITS", "Solidity inheritance specifier")
                        }
                    }
                    _ => {
                        let Some(target) = index.target(from, site) else {
                            continue;
                        };
                        match site.kind {
                            Kind::Emit => (target, "EMITS", "Solidity emit statement"),
                            Kind::Modifier => (target, "CALLS", "Solidity modifier invocation"),
                            _ => (target, "CALLS", "Solidity function call"),
                        }
                    }
                };
                if !inv.full && kind != "CALLS" {
                    continue;
                }
                let (scope, resolution) = if from.file_path == to.file_path {
                    ("file", "exact")
                } else {
                    ("module", "import_resolved")
                };
                let mut r = resolved_call(from, to, 0.9, reason, scope, resolution);
                r.kind = kind.into();
                r.evidence.push(Evidence::new(
                    "solidity_reference",
                    &f.path,
                    site.line,
                    site.line,
                    &site.name,
                ));
                emit(r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(path: &str, content: &str) -> File {
        File {
            id: path.into(),
            path: path.into(),
            language: "Solidity".into(),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn local_and_imported_types_stay_in_scope() {
        let mut inv = Inventory {
            full: true,
            files: vec![
                source(
                    "app/Main.sol",
                    r#"
                    import "../core.sol" as Lib;
                    import {Parent as Base} from "../parent.sol";
                    import "vendor/Missing.sol";
                    contract Main is Base {
                        function run(Lib.Service service) external {
                            service.save(1);
                            { Lib.Other service; service.save(); }
                            service.save(2);
                            other.save();
                            inherited();
                            // phantom();
                            string memory example = "phantom()";
                        }
                    }
                "#,
                ),
                source(
                    "core.sol",
                    r#"
                    contract Service {
                        function save(uint n) external {}
                        function save() external {}
                    }
                    interface Other { function save() external; }
                "#,
                ),
                source(
                    "parent.sol",
                    r#"
                    import {Other as Target} from "./core.sol";
                    contract Parent {
                        Target other;
                        function inherited() internal {}
                    }
                "#,
                ),
                source(
                    "unrelated.sol",
                    "function phantom() {} contract Service { function save(uint n) external {} }",
                ),
            ],
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut targets = Vec::new();
        let mut missing = false;
        resolve(&inv, &mut |edge| {
            if edge.kind == "CALLS" {
                let to = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.id == edge.to_id)
                    .unwrap();
                targets.push((
                    to.file_path.as_str(),
                    to.qualified_name.as_str(),
                    to.signature.as_str(),
                ));
            }
            if edge.target_kind == "external" && edge.to_id == "external:import:vendor/Missing.sol"
            {
                missing = true;
            }
        });
        assert!(missing);
        assert_eq!(
            targets,
            [
                ("core.sol", "Service.save", "function save(uint n) external"),
                ("core.sol", "Other.save", "function save() external"),
                ("core.sol", "Service.save", "function save(uint n) external"),
                ("core.sol", "Other.save", "function save() external"),
                (
                    "parent.sol",
                    "Parent.inherited",
                    "function inherited() internal"
                ),
            ]
        );
    }

    #[test]
    fn malformed_contract_reports_a_parse_failure() {
        let parsed = crate::parse(&source("broken.sol", "contract Missing { function f("));
        assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(parsed.failures[0].file_path, "broken.sol");
    }
}
