//! Resolve Dart package paths, library parts and re-export visibility.
use super::*;
impl Modules<'_> {
    pub(super) fn dart_package(&self, f: &File, spec: &str) -> Option<usize> {
        let local = |path: &str| {
            self.local
                .file(path)
                .filter(|&i| self.inv.files[i].language == f.language)
        };
        let (name, file) = spec.strip_prefix("package:")?.split_once('/')?;
        if name.is_empty() || file.split('/').any(|c| matches!(c, "" | "." | "..")) {
            return None;
        }
        let mut root = directory(&f.path);
        loop {
            if let Some(package) = self.pubspecs.get(root) {
                return if *package == name {
                    local(&clean(root, &format!("lib/{file}")))
                } else {
                    None
                };
            }
            if root.is_empty() {
                return None;
            }
            root = directory(root);
        }
    }
    // The Dart library a file belongs to: the file named by its `part of`,
    // or the file itself, with the part files that library declares.
    pub(super) fn dart_library(&self, f: &File) -> Vec<usize> {
        fn sites(f: &File) -> Option<&crate::syntax::module_sites::Sites> {
            f.module_sites.as_deref()
        }
        let Some(here) = self.local.file(&f.path) else {
            return vec![];
        };
        let root = sites(f)
            .and_then(|s| s.part_of.as_deref())
            .and_then(|spec| self.module_file(f, spec))
            .unwrap_or(here);
        let library = &self.inv.files[root];
        let mut files = vec![root];
        for spec in sites(library).map_or(&[][..], |s| &s.parts[..]) {
            if let Some(part) = self.module_file(library, spec) {
                files.push(part);
            }
        }
        files.sort_unstable();
        files.dedup();
        files
    }

    // Files that can declare `name` as seen through an import of `target`:
    // its library, and the libraries it re-exports without hiding the name.
    pub(super) fn dart_exported(&self, target: usize, name: &str) -> Vec<usize> {
        let mut out = vec![];
        let mut queue = vec![target];
        let mut seen = HashSet::new();
        while let Some(i) = queue.pop() {
            if !seen.insert(i) || seen.len() > 32 {
                continue;
            }
            let file = &self.inv.files[i];
            let library = self.dart_library(file);
            // A library's own declaration hides a re-exported namesake.
            let declared = library.iter().any(|&j| {
                self.inv.files[j]
                    .symbols
                    .iter()
                    .any(|s| s.name == name && s.container_id.is_empty() && !s.local)
            });
            out.extend(library);
            let Some(sites) = file.module_sites.as_deref().filter(|_| !declared) else {
                continue;
            };
            for export in &sites.exports {
                if export
                    .filters
                    .iter()
                    .all(|(show, names)| *show == names.iter().any(|n| n == name))
                {
                    queue.extend(self.module_file(file, &export.spec));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

impl Modules<'_> {
    pub(super) fn dart_part_owner(
        &self,
        f: &File,
        sites: &crate::syntax::module_sites::Sites,
    ) -> Option<&File> {
        (f.language == "Dart")
            .then(|| sites.part_of.as_deref())
            .flatten()
            .and_then(|spec| self.module_file(f, spec))
            .map(|i| &self.inv.files[i])
            .filter(|l| l.id != f.id)
    }

    pub(super) fn dart_methods<'s>(
        &self,
        owner: Option<&Symbol>,
        candidates: impl Iterator<Item = &'s Symbol>,
        selected: &mut Vec<&'s Symbol>,
    ) {
        if let Some(owner) = owner.filter(|s| s.kind == "method" && !s.container_id.is_empty()) {
            selected.extend(candidates.filter(|s| {
                s.kind == "method"
                    && s.container_id == owner.container_id
                    && !s
                        .qualified_name
                        .rsplit_once('.')
                        .is_some_and(|(class, name)| class == name)
            }));
        }
    }
    pub(super) fn dart_part_declarations<'s>(
        &self,
        f: &File,
        candidates: impl Iterator<Item = &'s Symbol>,
        selected: &mut Vec<&'s Symbol>,
    ) {
        // A library and its parts share one scope.
        let library = self.dart_library(f);
        selected
            .extend(candidates.filter(|s| library.iter().any(|&i| self.path(i) == s.file_path)));
    }
}

// A parameterized superclass can be followed by implements, but a mixin
// changes super dispatch. A bound on a type parameter is not a superclass.
fn direct_parent(header: &str) -> Option<&str> {
    let mut depth = 0;
    let mut parent = None;
    for (at, ch) in header.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth = usize::checked_sub(depth, 1)?,
            ' ' if depth == 0 => {
                let rest = &header[at + 1..];
                if rest.starts_with("with ") {
                    return None;
                }
                if let Some(rest) = rest.strip_prefix("extends ") {
                    let name = rest.split(['<', ' ', '\n', '\t']).next()?;
                    if name.is_empty() || name.contains('.') || parent.replace(name).is_some() {
                        return None;
                    }
                }
            }
            _ => {}
        }
    }
    parent
}

impl Modules<'_> {
    fn dart_owns_candidate(&self, f: &File, library: &[usize], candidate: &Symbol) -> bool {
        let spec = f.module_sites.as_ref().and_then(|s| s.part_of.as_deref());
        if library.iter().any(|&i| self.path(i) == candidate.file_path) {
            return true;
        }
        // SDK parts refer to their library by dart: URI. Require the
        // other part to have the same explicit URI in the same directory.
        if !spec.is_some_and(|s| s.starts_with("dart:"))
            || directory(&candidate.file_path) != directory(&f.path)
        {
            return false;
        }
        self.local
            .file(&candidate.file_path)
            .and_then(|idx| self.inv.files[idx].module_sites.as_deref())
            .and_then(|s| s.part_of.as_deref())
            == spec
    }

    pub(super) fn dart_super_method<'s>(
        &self,
        f: &File,
        owner: Option<&Symbol>,
        candidates: impl Iterator<Item = &'s Symbol>,
    ) -> Option<&'s Symbol> {
        let method = owner.filter(|m| m.kind == "method")?;
        let class = f
            .symbols
            .iter()
            .find(|c| c.kind == "class" && c.id == method.container_id)?;
        let base = direct_parent(&class.signature)?;
        let library = self.dart_library(f);
        let mut options = candidates.filter(|candidate| {
            if candidate.kind != "method"
                || candidate
                    .qualified_name
                    .rsplit_once('.')
                    .is_none_or(|(owner, name)| owner != base || name == base)
                || candidate
                    .signature
                    .split_whitespace()
                    .any(|word| word == "static")
            {
                return false;
            }
            self.dart_owns_candidate(f, &library, candidate)
        });
        let hit = options.next()?;
        options.next().is_none().then_some(hit)
    }
}

#[test]
fn dart_superclass_ignores_type_bounds_and_declines_mixins() {
    assert_eq!(
        direct_parent("class Encoder<T extends A> extends Converter<List<T>, int> implements Foo"),
        Some("Converter")
    );
    assert_eq!(
        direct_parent("class Encoder<T extends A> implements Foo"),
        None
    );
    assert_eq!(
        direct_parent("class Encoder extends Converter with Pretty"),
        None
    );
    assert_eq!(direct_parent("class Encoder extends lib.Converter"), None);
}

// A single implemented interface can supply the static member when a class
// has no explicit superclass. Avoid linearising multiple interfaces or mixins.
fn field_base(header: &str) -> Option<&str> {
    if let Some(base) = direct_parent(header) {
        return Some(base);
    }
    let (class, interface) = header.split_once(" implements ")?;
    if class.contains(" with ") || class.contains(" extends ") {
        return None;
    }
    let name = interface.split('<').next()?.trim();
    if !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !interface.contains(',')
    {
        Some(name)
    } else {
        None
    }
}

impl Modules<'_> {
    pub(super) fn dart_field_method<'s>(
        &self,
        file: &File,
        owner: Option<&Symbol>,
        call: &crate::syntax::module_sites::Call,
        global: &ByName<'s>,
    ) -> Option<&'s Symbol> {
        let sites = file.module_sites.as_deref()?;
        let (name, method) = call.name.split_once('.')?;
        if !sites.dart_fields.iter().any(|(_, field, _)| field == name)
            || sites.locals.get(name).is_some_and(|locals| {
                locals
                    .iter()
                    .any(|local| local.scope.contains(&call.span.start))
            })
        {
            return None;
        }
        let caller = owner.filter(|caller| {
            caller.kind == "method"
                && !caller.local
                && !caller.signature.split_whitespace().any(|w| w == "static")
        })?;
        let (mut class, _) = caller.qualified_name.rsplit_once('.')?;
        let mut receiver = None;
        for _ in 0..8 {
            let mut fields = sites
                .dart_fields
                .iter()
                .filter(|(c, f, _)| c == class && f == name);
            if let Some((_, _, ty)) = fields.next() {
                if fields.next().is_some() {
                    return None;
                }
                receiver = Some(ty.as_str());
                break;
            }
            let current = file
                .symbols
                .iter()
                .find(|s| s.kind == "class" && s.name == class)?;
            class = direct_parent(&current.signature)?;
        }
        let mut ty = receiver?;
        let library = self.dart_library(file);
        let methods = global.get(method)?;
        for _ in 0..8 {
            let mut classes = global.get(ty)?.iter().copied().filter(|s| {
                s.language == "Dart"
                    && s.kind == "class"
                    && self.dart_owns_candidate(file, &library, s)
            });
            let class = classes.next()?;
            if classes.next().is_some() {
                return None;
            }
            let mut targets = methods
                .iter()
                .copied()
                .filter(|s| s.container_id == class.id && s.kind == "method" && !s.local);
            if let Some(hit) = targets.next() {
                return (targets.next().is_none()
                    && hit.name != class.name
                    && !hit.signature.split_whitespace().any(|w| w == "static"))
                .then_some(hit);
            }
            ty = field_base(&class.signature)?;
        }
        None
    }
}

#[test]
fn dart_nominal_receiver_inherits_only_a_single_interface() {
    assert_eq!(
        field_base("class Sink implements Sender<List<int>>"),
        Some("Sender")
    );
    assert_eq!(field_base("class Multiple implements A, B"), None);
    assert_eq!(
        field_base("class Other extends X with M implements A"),
        None
    );
    assert_eq!(field_base("class Other implements lib.Sink"), None);
}
