use super::*;

pub(in super::super) fn objc_methods(src: &[u8], entities: &mut Vec<Entity>) {
    let mut seen: HashSet<_> = entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.name.clone())
        .collect();
    // A method the declaration walk already read keeps its name.
    let read: HashSet<_> = entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.start_line)
        .collect();
    let mut offset = 0;
    let lines: Vec<_> = src
        .split_inclusive(|&b| b == b'\n')
        .map(|raw| {
            let start = offset;
            offset += raw.len();
            (start, raw)
        })
        .collect();
    let mut owner = String::new();
    for (i, &(offset, raw)) in lines.iter().enumerate() {
        let text = trim(raw);
        if let Some(cap) = CONTAINER.captures(text) {
            owner = String::from_utf8_lossy(&cap[1]).into_owned();
            continue;
        }
        if text == b"@end" {
            owner.clear();
            continue;
        }
        if !text.starts_with(b"- (") && !text.starts_with(b"+ (") || read.contains(&(i + 1)) {
            continue;
        }
        let mut header = Vec::new();
        let mut open = None;
        for &(at, part) in lines[i..].iter().take(40) {
            if !header.is_empty() {
                header.push(b' ')
            }
            header.extend_from_slice(trim(part));
            if let Some(k) = part.iter().position(|&b| matches!(b, b';' | b'{')) {
                if part[k] == b'{' {
                    open = Some(at + k)
                }
                break;
            }
        }
        let Some(open) = open else { continue };
        let Some(selector) = SELECTOR.captures(&header) else {
            continue;
        };
        // Name it by its full selector, as the declaration walk does, when
        // the header parses on its own; otherwise by its first part.
        let head = header.split(|&b| b == b'{').next().unwrap_or_default();
        let mut name = super::super::objc::header_selector(head)
            .unwrap_or_else(|| String::from_utf8_lossy(&selector[1]).into_owned());
        if !owner.is_empty() {
            name = format!("{owner}.{name}")
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        let close = delimiter(src, open, b'{', b'}');
        let start = offset
            + raw
                .iter()
                .take_while(|&&b| matches!(b, b' ' | b'\t'))
                .count();
        let signature = String::from_utf8_lossy(trim(
            header.split(|&b| b == b'{').next().unwrap_or_default(),
        ))
        .into_owned();
        let mut entity = Entity {
            kind: "method".into(),
            name,
            signature,
            start_line: i + 1,
            end_line: close.map_or(i + 1, |p| line(src, p)),
            ..Default::default()
        };
        set_block(&mut entity, &src[start..=close.unwrap_or(open)]);
        entities.push(entity);
    }
}
