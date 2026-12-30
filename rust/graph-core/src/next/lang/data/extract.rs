use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const SQL: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Sql,
        grammar: Grammar::Native(syntax::tree_sitter_sql),
        stages: &Stages {
            nodes: &syntax::extra::data::SQL,
            ..Stages::DEFAULT
        },
        prepare: |i| {
            let syntax::sql::Prepared {
                masked,
                mut ddl,
                invalid_hint,
                tree,
            } = syntax::sql::prepare(i.src);
            let path = i.path;
            let mut parsed = i.prepared(masked, tree, false, false);
            if let Some(at) = invalid_hint.filter(|_| parsed.failures.is_empty()) {
                parsed.failures.push(syntax::diagnostic(
                    path,
                    "E_PARSE_ERROR",
                    format!("invalid index hint at byte {at}"),
                ));
            }
            parsed.entities.append(&mut ddl);
            parsed
                .entities
                .sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));
            parsed
        },
    }),
    true,
);
pub(super) const PROTOCOL_BUFFERS: Backend =
    Backend::new(Extract::Text(syntax::parse_proto), false);
pub(super) const CUE: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Cue,
        grammar: Grammar::Native(syntax::tree_sitter_cue),
        stages: &Stages {
            nodes: &syntax::extra::data::CUE,
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    false,
);

const PROTO_STAGES: Stages = Stages {
    walk: |v, out| {
        if crate::next::selected("Protocol Buffers") {
            out.proto = Some(Box::new(syntax::references::from_tree(v.root, v.src)));
        }
        syntax::proto::walk(v.root, v.src)
    },
    ..Stages::DEFAULT
};

pub(crate) fn validate_protobuf(
    path: &str,
    src: &[u8],
    masked: &[u8],
    line_offset: usize,
) -> syntax::Parsed {
    use syntax::{parse_masked, tree_sitter_proto, ParseMode};
    parse_masked(
        path,
        src,
        (masked.into(), None),
        (
            Language::Proto,
            unsafe { tree_sitter_proto() },
            &PROTO_STAGES,
        ),
        line_offset,
        ParseMode::Source,
        None,
    )
}
