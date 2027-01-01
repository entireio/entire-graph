use super::*;

pub(super) fn enum_cases(masked: &str, start: usize, found: &mut Vec<(usize, usize)>) {
    let Some(open) = masked.find('{') else {
        return;
    };
    let Some(close) = balanced(masked, open, b'{', b'}') else {
        return;
    };
    let depth = depths(masked);
    for m in re!(r"\bcase\b").find_iter(&masked[open..close]) {
        let at = open + m.start();
        if depth[at] != 1 {
            continue;
        }
        let line_end = masked[at..close].find('\n').map_or(close, |o| at + o);
        let mut i = at;
        while let Some(o) = masked[i..line_end].find('(') {
            let p = i + o;
            let Some(e) = balanced(masked, p, b'(', b')') else {
                break;
            };
            found.push((start + p + 1, start + e));
            i = e.min(line_end);
        }
    }
}
