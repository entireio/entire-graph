use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    if language == "R" && crate::next::registered(language) {
        // R looks up a single symbol, including dots. A generic and its
        // methods can coexist without the generic owning those functions.
        return Rules {
            literal: Some(|_| true),
            ..Rules::default()
        };
    }
    Rules {
        property_accessors: language == "MATLAB",
        ..Rules::default()
    }
}

#[test]
fn r_keeps_dotted_names_without_creating_suffix_or_parent_bindings() {
    let file = crate::model::File {
        path: "sort.R".into(),
        language: "R".into(),
        ..Default::default()
    };
    let src = b"sort <- function(x) x\nsort.list <- function(x) {\n fix.by <- function() x\n fix.by()\n}\n";
    let parsed = crate::syntax::parse("sort.R", "R", src);
    let symbols = super::records("local/test", &file, parsed.entities);
    let [generic, method, nested] = symbols.as_slice() else {
        panic!("expected three R declarations");
    };
    assert_eq!(generic.name, "sort");
    assert_eq!(method.name, "sort.list");
    assert!(method.id.ends_with(":function:sort.list"));
    assert!(method.container_id.is_empty());
    assert_eq!(nested.name, "fix.by");
    assert_eq!(nested.container_id.as_str(), method.id.as_str());
}
