//! Embedded references keep offsets in the original document.
use super::*;
use std::ops::Range;

#[path = "../../lang/php/blade.rs"]
mod blade;
pub(crate) use blade::{blade_style_only, blade_view_key};

#[path = "../../lang/ruby/liquid.rs"]
mod liquid;
pub(crate) use liquid::liquid_theme_key;
#[path = "../../lang/dotnet/razor.rs"]
mod razor_view;
pub(crate) use razor_view::{foreach_scopes, member_code, member_syntax, razor};

pub(crate) enum Site<'a> {
    Code(Range<usize>),
    PageMethod(&'a str),
    Using(&'a str),
    Type(&'a str, &'a str),
    Component(&'a str),
    View(&'a str),
    Snippet(&'a str),
    Section(&'a str),
}

fn after(text: &str, end: &str) -> usize {
    text.find(end).map_or(text.len(), |i| i + end.len())
}

pub(crate) fn scan<'a>(lang: &str, text: &'a str, visit: impl FnMut(usize, Site<'a>)) {
    match lang {
        "Liquid" => liquid::scan(text, visit),
        "Blade" => blade::scan(text, visit),
        _ => razor_view::scan(text, visit),
    }
}
