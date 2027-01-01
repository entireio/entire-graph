use super::{Extent, FilePass, Receivers, Recursion, Rules};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "C" => Rules {
            pass: FilePass::Native,
            extent: Extent::Bytes,
            recursion: Recursion::C,
            ..Rules::default()
        },
        "C++" => Rules {
            pass: FilePass::Native,
            file_scope: Some("namespace"),
            extent: Extent::Bytes,
            receivers: Receivers::NativeAndShared,
            methods: true,
            ..Rules::default()
        },
        "Objective-C" => Rules {
            receivers: Receivers::Messages,
            ..Rules::default()
        },
        "Objective-C++" => Rules {
            pass: FilePass::ObjCpp,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
