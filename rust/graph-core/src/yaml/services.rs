//! Docker Compose uses service-local blocks for both dependency and configuration edges.
use super::*;
use std::collections::BTreeMap;

pub(super) fn relations(
    file: &File,
    src: &str,
    dependencies: bool,
    emit: &mut dyn FnMut(Relation),
) {
    let services: BTreeMap<_, _> = file
        .symbols
        .iter()
        .filter(|s| s.kind == "resource")
        .filter_map(|s| Some((s.qualified_name.strip_prefix("compose.service.")?, s)))
        .collect();
    let lines: Vec<_> = src.split('\n').collect();
    for s in &file.symbols {
        let Some(name) = s.qualified_name.strip_prefix("compose.service.") else {
            continue;
        };
        let Some(lines) = lines.get(s.start_line.saturating_sub(1)..s.end_line) else {
            continue;
        };
        let mut refs = BTreeMap::new();
        let mut env = BTreeSet::new();
        let mut ports = BTreeSet::new();
        let mut parent = None;
        let mut child = None;
        for &line in lines.iter().filter(|line| !ignored(line)) {
            let depth = indent(line);
            let pair = pair(line);
            if parent.is_some_and(|(level, _)| depth <= level) {
                parent = None;
                child = None;
            }
            if let Some((key, value)) = pair {
                if key == "network_mode" && value.starts_with("service:") {
                    refs.insert(
                        (reference(value), "network_mode"),
                        (
                            0.76,
                            "Docker Compose service network_mode references another service",
                        ),
                    );
                }
                if matches!(
                    key,
                    "environment" | "depends_on" | "links" | "ports" | "extends"
                ) {
                    parent = Some((depth, key));
                    child = None;
                    if matches!(value, "" | "[]" | "{}") || key == "extends" {
                        continue;
                    }
                }
            }
            let Some((level, key)) = parent else { continue };
            let value = if level == depth {
                let Some((_, value)) = pair else { continue };
                value
            } else if let Some(v) = line.trim().strip_prefix('-') {
                unquote(v)
            } else if let Some((k, v)) = pair {
                if key == "extends" && k == "service" {
                    refs.insert(
                        (reference(v), "extends"),
                        (0.82, "Docker Compose service extends another service"),
                    );
                }
                if !matches!(key, "environment" | "depends_on")
                    || *child.get_or_insert(depth) != depth
                {
                    continue;
                }
                k
            } else {
                continue;
            };
            if value.is_empty() {
                continue;
            }
            match key {
                "environment" => {
                    let v = unquote(value.split('=').next().unwrap_or_default());
                    if !v.is_empty() {
                        env.insert(v);
                    }
                }
                "ports" => {
                    ports.insert(value);
                }
                "links" => {
                    refs.insert(
                        (reference(value), "link"),
                        (
                            0.78,
                            "Docker Compose service link references another service",
                        ),
                    );
                }
                "depends_on" => {
                    refs.insert(
                        (reference(value), "depends_on"),
                        (
                            0.9,
                            "Docker Compose service depends_on references another service",
                        ),
                    );
                }
                _ => (),
            }
        }
        if dependencies {
            for ((dep, key), (confidence, reason)) in refs {
                if let Some(target) = services.get(dep).filter(|t| t.id != s.id) {
                    emit(resources::local(
                        s,
                        target,
                        "file",
                        confidence,
                        reason,
                        Evidence::symbol(&format!("compose_{key}"), s, &format!("{name} -> {dep}")),
                    ));
                }
            }
            continue;
        }
        emit(external(
            s,
            &format!("compose/service/{name}"),
            0.9,
            "Docker Compose file declares a service",
            "compose_service",
            false,
        ));
        static IMAGE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?im)^\s*image:\s*["']?([^"'\s#]+)"#).expect("static pattern")
        });
        let block = lines.join("\n");
        for image in IMAGE
            .captures_iter(&block)
            .filter_map(|c| c.get(1))
            .map(|m| m.as_str())
            .collect::<BTreeSet<_>>()
        {
            emit(external(
                s,
                &format!("compose/image/{image}"),
                0.82,
                "Docker Compose service references a container image",
                "compose_image",
                false,
            ));
        }
        for var in env {
            emit(external(
                s,
                &format!("compose/env/{var}"),
                0.78,
                "Docker Compose service declares an environment variable",
                "compose_env",
                false,
            ));
        }
        for port in ports {
            emit(external(
                s,
                &format!("compose/port/{port}"),
                0.78,
                "Docker Compose service declares a port mapping",
                "compose_port",
                false,
            ));
        }
    }
}

fn reference(value: &str) -> &str {
    unquote(
        value
            .strip_prefix("service:")
            .unwrap_or(value)
            .split(':')
            .next()
            .unwrap_or_default(),
    )
}
