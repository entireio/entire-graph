use super::*;
pub(super) fn dockerfile(text: &str, out: &mut Vec<Entity>) {
    let lines: Vec<_> = text.split('\n').collect();
    let mut stages = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.split_whitespace()
                .next()
                .is_some_and(|x| x.eq_ignore_ascii_case("from"))
        })
        .peekable();
    while let Some((i, line)) = stages.next() {
        let end = stages.peek().map_or(lines.len(), |x| x.0);
        let fields: Vec<_> = line.split_whitespace().skip(2).collect();
        let name = fields
            .windows(2)
            .find(|a| a[0].eq_ignore_ascii_case("as"))
            .map(|a| a[1].to_owned())
            .unwrap_or_else(|| format!("stage{}", out.len() + 1));
        out.push(Entity {
            kind: "stage".into(),
            name,
            signature: normalize(line),
            start_line: i + 1,
            end_line: end,
            body_hash: hash(&normalize(&lines[i..end].join("\n"))),
            ..Default::default()
        });
    }
}
pub(super) fn make(line: &str, record: &mut Line<'_>) {
    if let Some(c) = re!(r"^([A-Za-z0-9_.%/-]+)\s*:").captures(line) {
        record.add("target", &c[1], format!("make target {}", &c[1]), false)
    }
}
