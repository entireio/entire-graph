use super::*;
pub(super) fn section(line: &str, record: &mut Line<'_>) {
    if let Some(c) = re!(r"^([A-Za-z_][A-Za-z0-9_-]*):").captures(line.trim()) {
        record.add(
            "section",
            &format!("kustomize/{}", &c[1]),
            format!("section {}", &c[1]),
            false,
        )
    }
}
