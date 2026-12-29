use super::*;

pub(in crate::syntax) const HCL: Rules = Rules {
    metadata: crate::syntax::hcl::adjust,
    ..Rules::DEFAULT
};
