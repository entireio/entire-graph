use super::*;

pub(super) fn scan(src: &str, out: &mut Scan) {
    let mut section = "";
    let mut current: Option<usize> = None;
    for (i, raw) in src.lines().enumerate() {
        let line = i + 1;
        let raw = raw.trim_end();
        let cells: Vec<_> = if let Some(pipe) = raw.strip_prefix('|') {
            pipe.trim_end_matches('|')
                .split('|')
                .map(str::trim)
                .collect()
        } else {
            re!(r"(?: {2,}| *\t[ \t]*)")
                .split(raw)
                .map(str::trim)
                .collect()
        };
        let Some(&first) = cells.iter().find(|s| !s.is_empty()) else {
            continue;
        };
        if first.starts_with('#') || first == "..." {
            continue;
        }
        if first.starts_with("***") {
            section = match first.trim_matches('*').trim().to_ascii_lowercase().as_str() {
                "settings" | "setting" => "settings",
                "test cases" | "test case" | "tasks" | "task" => "test",
                "keywords" | "keyword" => "keyword",
                _ => "",
            };
            current = None;
            continue;
        }
        if section == "settings" {
            if first.eq_ignore_ascii_case("Resource") || first.eq_ignore_ascii_case("Library") {
                if let Some(target) = cells.get(1).filter(|s| !s.is_empty()) {
                    let path = target.trim_start_matches("${CURDIR}/").replace("${/}", "/");
                    if let Some((stem, _)) = path.rsplit('/').next().unwrap().rsplit_once('.') {
                        out.aliases
                            .insert(key("Robot Framework", stem), path.clone());
                    }
                    out.imports.push((path, line));
                } else {
                    out.error = Some(format!("missing {first} at line {line}"))
                }
            }
            continue;
        }
        if section.is_empty() {
            continue;
        }
        if !cells[0].is_empty() {
            current = Some(out.define(section, first, first, line))
        }
        let Some(caller) = current else { continue };
        out.defs[caller].end = line;
        let mut words = cells.iter().skip(1).copied().filter(|w| !w.is_empty());
        let Some(mut name) = words.find(|w| {
            !(w.starts_with(['$', '@', '&']) && w.trim_end_matches('=').trim_end().ends_with('}'))
        }) else {
            continue;
        };
        if name.eq_ignore_ascii_case("[Setup]") || name.eq_ignore_ascii_case("[Teardown]") {
            let Some(kw) = words.next() else { continue };
            name = kw;
        }
        if !name.starts_with(['[', '#']) && name != "..." {
            out.call(caller, name, line);
        }
    }
}
