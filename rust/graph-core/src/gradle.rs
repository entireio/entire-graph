//! Literal Gradle DSL declarations shared by Groovy and Kotlin scripts.
//! Build files are module endpoints. Never infer inclusion from a directory alone.
use crate::model::*;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

pub fn build(path: &str) -> bool {
    matches!(split(path).1, "build.gradle" | "build.gradle.kts")
}

struct Token<'a> {
    text: &'a str,
    start: usize,
    line: usize,
}

// Consume comments and strings as units so braces and DSL examples inside
// them cannot open a block. Keep byte offsets into the original source.
fn tokens(src: &str) -> Vec<Token<'_>> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?s)//[^\n]*|/\*.*?(?:\*/|$)|""".*?(?:"""|$)|'''.*?(?:'''|$)|"(?:\\.|[^"\\])*(?:"|$)|'(?:\\.|[^'\\])*(?:'|$)|`[\w-]+`|[\w$]+|\S"#
    ).unwrap()
    });
    let mut line = 1;
    let mut prev = 0;
    TOKEN
        .find_iter(src)
        .filter_map(|m| {
            line += src[prev..m.start()].bytes().filter(|&b| b == b'\n').count();
            prev = m.start();
            let text = m.as_str();
            (!text.starts_with("//") && !text.starts_with("/*")).then_some(Token {
                text,
                start: prev,
                line,
            })
        })
        .collect()
}

fn at<'a>(ts: &[Token<'a>], i: usize) -> &'a str {
    ts.get(i).map_or("", |t| t.text)
}

fn literal(text: &str) -> Option<&str> {
    let quote = text.chars().next()?;
    if !matches!(quote, '"' | '\'') {
        return None;
    }
    let name = text.strip_prefix(quote)?.strip_suffix(quote)?;
    (!name.is_empty() && !name.contains(['$', '\\', '\n', '"', '\''])).then_some(name)
}

fn arguments<'a, 'b>(ts: &'b [Token<'a>], mut i: usize) -> impl Iterator<Item = &'a str> + 'b {
    if at(ts, i) == "(" {
        i += 1;
    }
    std::iter::from_fn(move || {
        let value = literal(at(ts, i))?;
        if matches!(at(ts, i + 1), "+" | ".") {
            return None;
        }
        i = if at(ts, i + 1) == "," {
            i + 2
        } else {
            ts.len()
        };
        Some(value)
    })
}

struct Task<'a> {
    name: &'a str,
    start: usize,
    header_end: usize,
    end: usize,
}

#[derive(Default)]
struct Script<'a> {
    tasks: Vec<Task<'a>>,
    plugins: Vec<(usize, &'a str)>,
    projects: Vec<(usize, &'a str)>,
    dependencies: Vec<(usize, &'a str, &'a str)>,
}

fn script<'a>(ts: &[Token<'a>]) -> Script<'a> {
    let mut out = Script::default();
    let mut depth = 0usize;
    let mut block = "";
    let mut task_body: Option<usize> = None;
    for (i, t) in ts.iter().enumerate() {
        let next = at(ts, i + 1);
        match t.text {
            "{" => {
                if depth == 0 {
                    block = at(ts, i.saturating_sub(1));
                }
                depth += 1;
            }
            "}" => {
                if depth == 1 {
                    if let Some(index) = task_body.take() {
                        out.tasks[index].end = i;
                    }
                    block = "";
                }
                depth = depth.saturating_sub(1);
            }
            "tasks" if depth == 0 && next == "." && at(ts, i + 2) == "register" => {
                let mut j = i + 3;
                if at(ts, j) == "<" {
                    while !matches!(at(ts, j), ">" | "" | "{" | "(") {
                        j += 1;
                    }
                    j += 1;
                }
                if at(ts, j) != "(" {
                    continue;
                }
                let Some(name) = literal(at(ts, j + 1)) else {
                    continue;
                };
                j += 2;
                if at(ts, j) == "," {
                    while !matches!(at(ts, j), ")" | "" | "{" | "(") {
                        j += 1;
                    }
                }
                if at(ts, j) != ")" {
                    continue;
                }
                if at(ts, j + 1) == "{" {
                    task_body = Some(out.tasks.len());
                }
                out.tasks.push(Task {
                    name,
                    start: i,
                    header_end: j,
                    end: j,
                });
            }
            "dependsOn" if depth == 1 && task_body.is_some() => {
                let task = out.tasks.last().unwrap();
                out.dependencies
                    .extend(arguments(ts, i + 1).map(|name| (t.line, task.name, name)));
            }
            "project"
                if next == "("
                    && ((depth == 1 && block == "dependencies")
                        || (depth == 0
                            && matches!(
                                at(ts, i.saturating_sub(1)),
                                "implementation"
                                    | "api"
                                    | "runtimeOnly"
                                    | "compileOnly"
                                    | "testImplementation"
                            ))) =>
            {
                if let Some(name) = arguments(ts, i + 1).next() {
                    out.projects.push((t.line, name));
                }
            }
            // Kotlin DSL accessors for core Gradle plugins.
            name if depth == 1
                && block == "plugins"
                && (name.starts_with('`')
                    || matches!(
                        name,
                        "java"
                            | "application"
                            | "base"
                            | "groovy"
                            | "scala"
                            | "war"
                            | "jacoco"
                            | "checkstyle"
                    ))
                && (matches!(at(ts, i.saturating_sub(1)), "{" | ";" | ")")
                    || ts[i - 1].line < t.line) =>
            {
                out.plugins.push((t.line, name.trim_matches('`')));
            }
            "id" if depth == 1 && block == "plugins" => {
                let j = i + 1 + usize::from(next == "(");
                let Some(name) = literal(at(ts, j)) else {
                    continue;
                };
                let mut k = j + 1;
                while k < ts.len() && !matches!(at(ts, k), "id" | ";" | "}" | "apply") {
                    k += 1;
                }
                if at(ts, k) != "apply"
                    || at(ts, k + 1 + usize::from(at(ts, k + 1) == "(")) != "false"
                {
                    out.plugins.push((t.line, name));
                }
            }
            "apply" if depth == 0 && matches!(next, "plugin" | "(") => {
                let j = i + 1 + usize::from(next == "(");
                if at(ts, j) == "plugin" && matches!(at(ts, j + 1), ":" | "=") {
                    if let Some(name) = literal(at(ts, j + 2)) {
                        out.plugins.push((t.line, name));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub fn tasks(bytes: &[u8], entities: &mut Vec<Entity>) {
    let Ok(src) = std::str::from_utf8(bytes) else {
        return;
    };
    let ts = tokens(src);
    let parsed = script(&ts);
    if parsed.tasks.is_empty() {
        return;
    }
    let lines: HashSet<_> = parsed
        .tasks
        .iter()
        .map(|task| ts[task.start].line)
        .collect();
    entities.retain(|e| {
        !(e.name == "register"
            && lines.contains(&e.start_line)
            && e.signature.starts_with("tasks."))
    });
    for task in parsed.tasks {
        let first = &ts[task.start];
        let last = &ts[task.end];
        let end = last.start + last.text.len();
        let body = &src[first.start..end];
        entities.push(Entity {
            kind: "task".into(),
            name: task.name.into(),
            signature: normalize(&src[first.start..=ts[task.header_end].start]),
            start_line: first.line,
            end_line: last.line,
            source_start_byte: first.start,
            source_end_byte: end,
            // Registration arguments (e.g. Copy) are not task parameters.
            parameter_names: Some(Vec::new()),
            body_hash: hash(body),
            fingerprint: hash(&normalize(body)),
            ..Default::default()
        });
    }
    entities.sort_by_key(|e| (e.start_line, e.source_start_byte));
}

pub fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut settings = HashMap::new();
    let mut modules = HashMap::new();
    for f in inv.files.iter().filter(|f| !f.skip) {
        let (dir, name) = split(&f.path);
        if build(&f.path) {
            modules
                .entry(dir)
                .and_modify(|v| *v = None)
                .or_insert(Some(f));
        } else if matches!(name, "settings.gradle" | "settings.gradle.kts") {
            let Ok(src) = std::str::from_utf8(&f.content) else {
                continue;
            };
            let ts = tokens(src);
            let mut included = HashSet::new();
            for (i, t) in ts.iter().enumerate() {
                if t.text == "include" {
                    included.extend(
                        arguments(&ts, i + 1).map(|name| name.trim_start_matches(':').to_owned()),
                    );
                }
            }
            settings.insert(dir, included);
        }
    }
    for f in inv.files.iter().filter(|f| !f.skip && build(&f.path)) {
        let Ok(src) = std::str::from_utf8(&f.content) else {
            continue;
        };
        let parsed = script(&tokens(src));
        let mut edge =
            |from: &str, to: String, kind: &str, target: &str, line: usize, detail: &str| {
                let external = target == "config";
                emit(Relation {
                    record_type: "relation",
                    from_id: from.into(),
                    to_id: to,
                    kind: kind.into(),
                    confidence: if external { 0.9 } else { 1.0 },
                    reason: "Gradle literal declaration".into(),
                    relation_scope: if external { "external" } else { "module" }.into(),
                    resolution: if external { "pattern" } else { "exact" }.into(),
                    target_kind: target.into(),
                    provenance: "EXTRACTED".into(),
                    evidence: vec![Evidence::new("gradle", &f.path, line, line, detail)],
                    ..Default::default()
                });
            };
        for (line, name) in parsed.plugins {
            edge(
                &f.id,
                format!("external:config:gradle:plugin:{name}"),
                "CONFIGURES",
                "config",
                line,
                name,
            );
        }
        let tasks: HashMap<_, _> = f
            .symbols
            .iter()
            .filter(|s| s.kind == "task")
            .map(|s| (s.name.as_str(), &s.id))
            .collect();
        for (line, owner, name) in parsed.dependencies {
            let Some(from) = tasks.get(owner) else {
                continue;
            };
            let (to, target) = match tasks.get(name) {
                Some(id) => ((*id).clone(), "symbol"),
                None => (
                    format!("external:config:gradle:task:{}:{name}", split(&f.path).0),
                    "config",
                ),
            };
            edge(from, to, "RESOURCE_DEPENDS_ON", target, line, name);
        }
        let mut root = split(&f.path).0;
        while !root.is_empty() && !settings.contains_key(root) {
            root = split(root).0;
        }
        let Some(included) = settings.get(root) else {
            continue;
        };
        for (line, name) in parsed.projects {
            let path = name.trim_start_matches(':');
            if !included.contains(path) || path.contains('/') {
                continue;
            }
            let dir = path.replace(':', "/");
            let dir = if root.is_empty() {
                dir
            } else {
                format!("{root}/{dir}")
            };
            if let Some(Some(to)) = modules.get(dir.as_str()) {
                edge(
                    &f.id,
                    to.id.clone(),
                    "RESOURCE_DEPENDS_ON",
                    "file",
                    line,
                    name,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_module_builds() {
        for (ext, settings, app) in [
            (
                "gradle",
                "include ':app', ':rates'",
                r#"plugins { id 'java-library' }
dependencies { implementation project(':rates') }
tasks.register('invoiceReport') { dependsOn 'compileJava' }
tasks.register('allReports') { dependsOn 'invoiceReport' }
"#,
            ),
            (
                "gradle.kts",
                r#"include(":app", ":rates")"#,
                r#"plugins { id("java-library") }
dependencies { implementation(project(":rates")) }
tasks.register("invoiceReport") { dependsOn("compileJava") }
tasks.register<Copy>("allReports") { dependsOn("invoiceReport") }
"#,
            ),
        ] {
            let mut inv = crate::inventory::fixture_files(&[
                (format!("settings.{ext}"), settings.into()),
                (format!("app/build.{ext}"), app.into()),
                (format!("rates/build.{ext}"), "plugins {}".into()),
            ]);
            crate::populate(&mut inv);
            let app = &inv.files[0];
            let rates = &inv.files[1];
            let mut edges = vec![];
            crate::edges::resolve(&inv, &mut |r| edges.push(r));
            assert!(!app.symbols.iter().any(|s| s.name == "register"), "{ext}");
            let task = |name: &str| {
                app.symbols
                    .iter()
                    .find(|s| s.kind == "task" && s.name == name)
                    .unwrap()
            };
            let report = task("invoiceReport");
            assert_eq!(report.start_line, 3);
            let has = |from: &str, kind: &str, to: &str| {
                edges
                    .iter()
                    .any(|r| r.from_id == from && r.kind == kind && r.to_id == to)
            };
            assert!(has(
                &app.id,
                "CONFIGURES",
                "external:config:gradle:plugin:java-library"
            ));
            assert!(has(&app.id, "RESOURCE_DEPENDS_ON", &rates.id));
            assert!(has(
                &report.id,
                "RESOURCE_DEPENDS_ON",
                "external:config:gradle:task:app:compileJava"
            ));
            assert!(has(
                &task("allReports").id,
                "RESOURCE_DEPENDS_ON",
                &report.id
            ));
        }
    }

    #[test]
    fn typed_registration_does_not_forward_parameters_to_an_unrelated_function() {
        let mut inv = crate::inventory::fixture_files(&[(
            "build.gradle".into(),
            "tasks.register('assets', Copy) { dependsOn 'generate' }\ndef register() { 42 }".into(),
        )]);
        crate::populate(&mut inv);
        let symbols = &inv.files[0].symbols;
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].name, "assets");
        assert_eq!(symbols[1].name, "register");
        crate::edges::resolve(&inv, &mut |r| {
            assert!(
                !(r.kind == "DATA_FLOWS" && r.from_id == symbols[0].id && r.to_id == symbols[1].id)
            );
        });
    }

    #[test]
    fn nearest_settings_controls_nested_projects() {
        let mut inv = crate::inventory::fixture_files(&[
            ("settings.gradle".into(), "include ':other'".into()),
            ("other/build.gradle".into(), "plugins {}".into()),
            (
                "child/settings.gradle.kts".into(),
                r#"include("lib:rates")"#.into(),
            ),
            ("child/lib/rates/build.gradle".into(), "plugins {}".into()),
            (
                "child/build.gradle.kts".into(),
                r#"plugins { `java-library` }
dependencies {
    implementation(project(":lib:rates"))
    implementation(project(":other"))
    implementation("example:lib:1")
}"#
                .into(),
            ),
        ]);
        crate::populate(&mut inv);
        let mut edges = vec![];
        resolve(&inv, &mut |r| edges.push(r));
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].to_id, "external:config:gradle:plugin:java-library");
        assert_eq!(
            edges[1].to_id,
            inv.files
                .iter()
                .find(|f| f.path == "child/lib/rates/build.gradle")
                .unwrap()
                .id
        );
    }

    #[test]
    fn skips_unapplied_plugins_dynamic_values_comments_and_strings() {
        let ts = tokens(
            r#"plugins { id("disabled") version "2" apply false }
            // tasks.register("comment") {}
            val example = """tasks.register("text") {}"""
            apply(plugin = "java")
            dependencies { implementation(project(":$module")) }
            tasks.register("ok") {
                /* } */
                dependsOn("a", "b")
                doLast { dependsOn("other") }
            }
        "#,
        );
        let parsed = script(&ts);
        assert_eq!(parsed.plugins, [(4, "java")]);
        assert!(parsed.projects.is_empty());
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.dependencies, [(8, "ok", "a"), (8, "ok", "b")]);
    }
}
