use super::*;

// Nested definition headers execute in the enclosing function.
// The body still inherits the types of its own parameter defaults.
pub(super) fn defaults(from: &Symbol, local: &mut HashMap<String, String>) {
    let signature = crate::edges::python::mask(&from.signature);
    if let Some((_, mut params)) = signature.split_once('(') {
        // A keyword argument inside another default is not a parameter.
        while !params.is_empty() {
            let end = routes::delimiter(params, ',').unwrap_or(params.len());
            if let Some(c) =
                re!(r"^\s*([A-Za-z_]\w*)\s*=\s*([A-Z]\w*)\s*\(").captures(&params[..end])
            {
                local
                    .entry(c[1].to_owned())
                    .or_insert_with(|| c[2].to_owned());
            }
            if end == params.len() {
                break;
            }
            params = &params[end + 1..];
        }
    }
}
