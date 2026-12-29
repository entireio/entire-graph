use super::{Extent, FilePass, Rules};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "OCaml" => Rules {
            extent: Extent::Bytes,
            pass: FilePass::Ocaml,
            ..Rules::default()
        },
        "Haskell" => Rules {
            pass: FilePass::Haskell,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
