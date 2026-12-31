use super::*;

pub(super) fn zig_types<'a>(
    types: &type_imports::Index<'a>,
    all: &ByName<'a>,
    f: &'a File,
    s: &Symbol,
    name: &str,
    kind: &str,
) -> Option<ZigTypes<'a>> {
    use crate::syntax::zig_paths::{Path, Root};
    use zig_paths::Named;
    let uses = types.zig_signature(s)?;
    let paths = zig_paths::Paths::new(types, all);
    let mut out = ZigTypes {
        found: vec![],
        bare: false,
        unknown: false,
    };
    let mut spelled = false;
    for u in uses.iter().filter(|u| match kind {
        "PARAM_TYPE" => !u.returned,
        "RETURNS_TYPE" => u.returned,
        _ => true,
    }) {
        if matches!(&u.path.root, Root::Name(root) if root == name) {
            spelled = true;
            out.bare = true;
        }
        if u.path.root == Root::Unknown {
            if u.path.members.iter().any(|m| m == name) {
                spelled = true;
                out.unknown = true;
            }
            continue;
        }
        for (k, member) in u.path.members.iter().enumerate() {
            if member != name {
                continue;
            }
            spelled = true;
            let prefix = Path {
                root: u.path.root.clone(),
                members: u.path.members[..=k].to_vec(),
                at: u.path.at,
            };
            match paths.named(f, &prefix) {
                Named::To(to) if is_type(to) && to.id != s.id => {
                    let res = if to.file_path == s.file_path {
                        "exact"
                    } else {
                        "import_resolved"
                    };
                    out.found.push((to, res));
                }
                Named::Unknown => out.unknown = true,
                _ => {}
            }
        }
    }
    out.unknown |= !spelled;
    Some(out)
}
