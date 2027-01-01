use super::*;
pub(super) fn json(line: &str, record: &mut Line<'_>) {
    if let Some(c) = re!(r#"^\s*["']?([A-Za-z_][A-Za-z0-9_.-]*)["']?\s*:"#).captures(line) {
        record.add("section", &c[1], format!("json key {}", &c[1]), true)
    }
}
pub(super) fn toml(line: &str, record: &mut Line<'_>) {
    if let Some(c) = re!(r"^\s*\[+\s*([A-Za-z0-9_.-]+)\s*\]+").captures(line) {
        record.add("section", &c[1], format!("section {}", &c[1]), true)
    } else if let Some(c) = re!(r"^\s*([A-Za-z_][A-Za-z0-9_.-]*)\s*=").captures(line) {
        record.add("setting", &c[1], format!("setting {}", &c[1]), true)
    }
}
