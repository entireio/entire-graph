use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        label: (language == "CUE" && crate::next::use_family(language)).then_some(cue_label),
        ..Rules::default()
    }
}

// A quoted key is a single CUE selector even when it names a module
// such as "foo.example@v0". Preserve the authored qualified name for
// compound IDs. Only the display name and parent lookup use this split.
fn cue_label(qualified: &str) -> Option<(Option<&str>, &str)> {
    let end = qualified.strip_suffix('"')?;
    let (owner, label) = match end.rsplit_once(".\"") {
        Some((owner, label)) => (Some(owner), label),
        None => (None, end.strip_prefix('"')?),
    };
    if label.is_empty() || label.contains(['"', '\\']) {
        return None;
    }
    Some((owner, label))
}

#[test]
fn cue_quoted_module_paths_are_single_selectors() {
    use crate::model::{File, Inventory};
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            language: "CUE".into(),
            path: "cue.mod/module.cue".into(),
            content: br#"deps: "foo.example@v0": v: "v0.0.1"
"other.key": 2"#
                .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty());
    let field = |name: &str| {
        inv.files[0]
            .symbols
            .iter()
            .find(|s| s.name == name)
            .expect("CUE field")
    };
    let dep = field("foo.example@v0");
    assert_eq!(dep.qualified_name, r#"deps."foo.example@v0""#);
    assert_eq!(dep.container_id, field("deps").id);
    assert_eq!(field("v").container_id, dep.id);
    assert!(field("other.key").container_id.is_empty());
}
