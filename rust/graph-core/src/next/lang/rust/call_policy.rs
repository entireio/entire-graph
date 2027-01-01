use super::*;

#[path = "call_sites.rs"]
mod sites;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        validate: Some(validate),
        ..Rules::typed()
    }
}

// Rust implements a trait outside the type's declaration. Only join a
// direct `impl Trait for Type` to a unique top-level declaration in
// the same module. The ordinary resolver may also see text in comments.
fn validate(root: Node, src: &[u8], facts: &mut Validation) {
    sites::rust_calls(root, src, facts);
    let mut owners = std::collections::HashMap::new();
    let items = root.children();
    for &item in &items {
        if matches!(
            item.ty(),
            b"struct_item" | b"enum_item" | b"type_item" | b"union_item"
        ) {
            if let Some(name) = item.field(b"name") {
                owners
                    .entry(name.text(src))
                    .and_modify(|e| *e = None)
                    .or_insert(Some(item));
            }
        }
    }
    for item in items.into_iter().filter(|n| n.ty() == b"impl_item") {
        if let (Some(ty), Some(base)) = (item.field(b"type"), item.field(b"trait")) {
            if ty.ty() == b"type_identifier" && base.ty() == b"type_identifier" {
                if let Some(&Some(owner)) = owners.get(ty.text(src)) {
                    facts.types.add(owner, base, "IMPLEMENTS");
                }
            }
        }
    }
}
