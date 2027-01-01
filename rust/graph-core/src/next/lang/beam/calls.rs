use super::{FilePass, Receivers, Rules};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Elixir" => Rules {
            receivers: Receivers::MaskedDirect,
            methods: true,
            ..Rules::default()
        },
        "Erlang" => Rules {
            pass: FilePass::Erlang,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
