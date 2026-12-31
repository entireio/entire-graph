use super::*;

pub(super) fn php_returns(source: &str) -> HashMap<&str, String> {
    let mut out = HashMap::new();
    for c in re!(r"(?s)/\*\*(.*?)\*/\s*(?:(?:abstract|final|public|protected|private|static)\s+)*function\s+&?([A-Za-z_]\w*)\s*\(").captures_iter(source) {
        let Some(tag)=re!(r"@return\s+([\\\w|]+)").captures(&c[1]) else{continue};
        for spelling in tag[1].split('|'){
            let ty = last_segment(spelling);
            if !crate::unicode::capitalised(ty) || matches!(ty.to_ascii_lowercase().as_str(),
                "array"|"bool"|"boolean"|"callable"|"false"|"float"|"int"|"integer"|"iterable"|"mixed"|"never"|"null"|"object"|"resource"|"self"|"static"|"string"|"true"|"void"|"this"){continue}
            let Some(method) = c.get(2) else { continue; };
            out.entry(method.as_str()).or_insert_with(||spelling.into());
            break;
        }
    }
    out
}
