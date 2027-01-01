use super::*;

/// Package identity distinguishes external test files from the package under test.
pub(super) struct Packages<'a> {
    files: HashMap<&'a str, &'a File>,
    packages: std::cell::RefCell<HashMap<&'a str, Option<String>>>,
}
impl<'a> Packages<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let files = inv
            .files
            .iter()
            .filter(|f| f.language == "Go")
            .map(|f| (f.path.as_str(), f))
            .collect();
        Self {
            files,
            packages: Default::default(),
        }
    }
}

impl<'p, 'a> Pass<'p, 'a> {
    // A bare Go name reads a constant of its own package.
    pub(super) fn package_constant(&mut self, name: &str) -> Option<MemberTarget<'a>> {
        let dir = directory(&self.f.path);
        let test = self.f.path.ends_with("_test.go");
        let micros = self.budget.map(|(micros, _)| *micros);
        let budget = self.budget;
        let Packages { files, packages } = self.go_packages?;
        let mut timed_out = Vec::new();
        let mut package = |path: &str| -> Option<String> {
            let file = *files.get(path)?;
            packages
                .borrow_mut()
                .entry(file.path.as_str())
                .or_insert_with(|| {
                    crate::syntax::local_bindings::go_package(file, micros).unwrap_or_else(|| {
                        // A parse out of time names no package: reported once.
                        timed_out.push(scope_timeout(&file.path, budget, "package constant reads"));
                        None
                    })
                })
                .clone()
        };
        let own = package(&self.f.path);
        let candidates: Vec<&'a Symbol> = match &own {
            Some(own) => self
                .constants
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(|c| {
                    c.language == "Go"
                        && directory(&c.file_path) == dir
                        && (test || !c.file_path.ends_with("_test.go"))
                        && package(&c.file_path).as_deref() == Some(own.as_str())
                })
                .collect(),
            None => Vec::new(),
        };
        self.failures.extend(timed_out);
        let [first] = candidates[..] else {
            return None;
        };
        Some((
            first,
            if first.file_path == self.f.path {
                "exact"
            } else {
                "package"
            },
        ))
    }
}
