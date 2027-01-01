//! An included binary root and the library can both name a module
//! `crate::data`. Only use a literal module path declared by that root.
use super::*;

#[derive(Default)]
pub(super) struct Included {
    roots: HashMap<u32, Option<u32>>,
    modules: HashMap<(u32, String), Option<u32>>,
}

impl Resolver<'_> {
    pub(super) fn included_module(&self, file: u32, module: &str) -> Result<Option<u32>, ()> {
        let index = self.world.included.get_or_init(|| self.included_index());
        let Some(root) = index.roots.get(&file) else {
            return Ok(None);
        };
        let root = root.ok_or(())?;
        match index.modules.get(&(root, module.to_owned())) {
            Some(None) => Err(()),
            other => Ok(other.copied().flatten()),
        }
    }

    // As with regular modules, two candidates are ambiguous. All paths
    // refer to files already in this inventory.
    fn included_index(&self) -> Included {
        let mut out = Included::default();
        for (path, _) in self
            .files()
            .paths
            .iter()
            .filter(|(p, _)| p.ends_with("/main.rs"))
        {
            let Some(main) = (self.facts)(path) else {
                continue;
            };
            let Some(source) = &main.places.included else {
                continue;
            };
            let included = modules::clean(directory(path), source);
            let Some(root) = self.file(&included) else {
                continue;
            };
            let Some(facts) = (self.facts)(&included) else {
                continue;
            };
            let dir = directory(&included);
            let mut children = Vec::new();
            for (name, path) in &facts.places.modules {
                let Some(path) = path else {
                    children.push(name.clone());
                    continue;
                };
                let target = modules::clean(dir, path);
                let Some(id) = self.file(&target) else {
                    continue;
                };
                out.modules
                    .entry((root, name.clone()))
                    .and_modify(|t| *t = None)
                    .or_insert(Some(id));
                if path == "mod.rs" {
                    if let Some(sibling) = (self.facts)(&target) {
                        children.extend(
                            sibling
                                .places
                                .modules
                                .iter()
                                .filter(|(_, path)| path.is_none())
                                .map(|(name, _)| name.clone()),
                        );
                    }
                }
            }
            for child in children {
                let flat = self.file(&modules::clean(dir, &format!("{child}.rs")));
                let nested = self.file(&modules::clean(dir, &format!("{child}/mod.rs")));
                if let (Some(id), None) | (None, Some(id)) = (flat, nested) {
                    out.roots
                        .entry(id)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(root));
                }
            }
        }
        out
    }
}
