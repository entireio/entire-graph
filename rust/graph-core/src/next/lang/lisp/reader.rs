//! A reader dereference always refers to the dialect's core namespace.
//! Keep the source exclusions and a sparse set of callers on the same
//! extraction frame. Offsets are local to this file, including on replay.
use super::*;

#[derive(Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Module {
    pub(crate) namespace: String,
    pub(crate) exports: Vec<String>,
    pub(crate) calls: Vec<(usize, String, String)>,
}

#[derive(Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Facts {
    pub(crate) module: Option<Box<Module>>,
    pub(crate) native: Vec<Range<usize>>,
    pub(crate) target: Option<usize>,
    pub(crate) callers: Vec<usize>,
}

impl Facts {
    pub(crate) fn store(mut self, masks: &mut Exclusions) {
        if self.module.is_none() && self.target.is_none() && self.callers.is_empty() {
            return;
        }
        match masks {
            Exclusions::Native(r) => {
                self.native.append(r);
                self.native.sort_unstable_by_key(|range| range.start);
                *masks = Exclusions::LispReader(Box::new(self));
            }
            Exclusions::Measured(v) => {
                v.native.append(&mut self.native);
                v.native.sort_unstable_by_key(|range| range.start);
                v.lisp_reader = Some(Box::new(self));
            }
            _ => {}
        }
    }

    pub(crate) fn get(masks: &Exclusions) -> Option<&Self> {
        match masks {
            Exclusions::LispReader(f) => Some(f),
            Exclusions::Measured(v) => v.lisp_reader.as_deref(),
            _ => None,
        }
    }
}
