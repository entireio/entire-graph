//! Literal Gradle DSL declarations shared by Groovy and Kotlin scripts.
//! Build files are module endpoints. Never infer inclusion from a directory alone.
use crate::model::*;
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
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

fn block_comment_end(src: &[u8], mut i: usize, groovy: bool) -> usize {
    let mut depth = 1;
    while depth > 0 && i < src.len() {
        match src.get(i..i + 2) {
            Some(b"/*") if !groovy => {
                depth += 1;
                i += 2;
            }
            Some(b"*/") => {
                depth -= 1;
                i += 2;
            }
            _ => i += 1,
        }
    }
    i
}

// A template expression can contain quoted strings and further templates.
// Walk the nesting iteratively, keeping the whole string opaque to the DSL.
fn quoted_end(src: &[u8], mut i: usize, groovy: bool) -> usize {
    let mut ends: Vec<&[u8]> = Vec::new();
    while i < src.len() {
        let rest = &src[i..];
        match ends.last().copied() {
            Some(end) if rest.starts_with(end) => {
                i += end.len();
                ends.pop();
                if ends.is_empty() {
                    break;
                }
            }
            Some(b"}") | None => {
                if rest.starts_with(b"//") {
                    i += rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
                } else if rest.starts_with(b"/*") {
                    i = block_comment_end(src, i + 2, groovy);
                } else if matches!(rest[0], b'"' | b'\'') {
                    let width = if rest.starts_with(&[rest[0]; 3]) {
                        3
                    } else {
                        1
                    };
                    ends.push(&rest[..width]);
                    i += width;
                } else {
                    if rest[0] == b'{' {
                        ends.push(b"}");
                    }
                    i += 1;
                }
            }
            Some(end) if end[0] == b'"' && rest.starts_with(b"${") => {
                ends.push(b"}");
                i += 2;
            }
            Some(end) if rest[0] == b'\\' && (groovy || end.len() == 1) => i += rest.len().min(2),
            _ => i += 1,
        }
    }
    i
}

// Consume comments and strings as units so braces and DSL examples inside
// them cannot open a block. Keep byte offsets into the original source.
fn tokens<'a>(path: &str, src: &'a str) -> Vec<Token<'a>> {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"//[^\n]*|/\*|`[\w-]+`|[\w$]+|\S").expect("static pattern"));
    // As in syntax/groovy.rs, distinguish slashy literals from division
    // using the preceding expression delimiter. Consume the entire literal
    // before looking for more tokens, even if it contains quotes or braces.
    static SLASHY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)^/(?:\\.|[^/\\])*(?:/|$)").expect("static pattern"));
    static DOLLAR_SLASHY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)^\$/(?:\$[$/]|.)*?(?:/\$|$)").expect("static pattern"));
    let groovy = path.ends_with(".gradle");
    let mut line = 1;
    let mut prev = 0;
    let mut cursor = 0;
    let mut result: Vec<Token> = Vec::new();
    while let Some(m) = TOKEN.find_at(src, cursor) {
        cursor = m.end();
        let mut text = m.as_str();
        if text == "/*" {
            cursor = block_comment_end(src.as_bytes(), cursor, groovy);
            continue;
        }
        if text.starts_with("//") {
            continue;
        }
        let rest = &src[m.start()..];
        if matches!(text, "\"" | "'") {
            cursor = quoted_end(src.as_bytes(), m.start(), groovy);
            text = &src[m.start()..cursor];
        } else if groovy {
            let literal = match text {
                "$" if rest.starts_with("$/") => DOLLAR_SLASHY.find(rest),
                "/" if result.last().is_some_and(|t| {
                    matches!(t.text, "=" | "(" | "," | "[" | "return" | "~" | ":")
                }) =>
                {
                    SLASHY.find(rest)
                }
                _ => None,
            };
            if let Some(value) = literal {
                cursor = m.start() + value.end();
                text = value.as_str();
            }
        }
        line += src[prev..m.start()].bytes().filter(|&b| b == b'\n').count();
        prev = m.start();
        result.push(Token {
            text,
            start: prev,
            line,
        });
    }
    result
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

// A leading string is not necessarily the entire argument. Parenthesized
// calls require a delimiter, while Groovy command syntax may end at a line.
fn complete_literal<'a>(ts: &[Token<'a>], i: usize, parens: bool) -> Option<&'a str> {
    let value = literal(at(ts, i))?;
    let next = at(ts, i + 1);
    if matches!(next, ")" | ",")
        || (!parens
            && (matches!(next, "" | ";" | "}")
                || (ts[i + 1].line > ts[i].line && !matches!(next, "." | "+" | "?" | "["))))
    {
        Some(value)
    } else {
        None
    }
}

fn arguments<'a, 'b>(ts: &'b [Token<'a>], mut i: usize) -> impl Iterator<Item = &'a str> + 'b {
    let parens = at(ts, i) == "(";
    i += usize::from(parens);
    std::iter::from_fn(move || {
        let value = complete_literal(ts, i, parens)?;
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

// Consume only this declaration's optional version and apply clauses.
// Scanning to the next id would absorb an intervening Kotlin accessor.
fn applied(ts: &[Token], mut i: usize) -> bool {
    if at(ts, i) == ")" {
        i += 1;
    }
    if at(ts, i) == "." {
        i += 1;
    }
    if at(ts, i) == "version" {
        i += 1;
        // A version may be a catalog expression such as libs.versions.jvm.get().
        // Stop before the next declaration, and decline unbounded expressions.
        let mut depth = 0usize;
        let start = i;
        while i < ts.len() {
            let token = at(ts, i);
            if depth == 0
                && (matches!(token, ";" | "}" | "apply")
                    || (i > start
                        && ts[i].line > ts[i - 1].line
                        && token != "."
                        && at(ts, i - 1) != "."))
            {
                break;
            }
            if i - start >= 128 {
                return false;
            }
            match token {
                "(" => depth += 1,
                ")" if depth > 0 => depth -= 1,
                "}" | ";" => return false,
                _ => {}
            }
            i += 1;
        }
        if depth != 0 || i == start {
            return false;
        }
    }
    at(ts, i) != "apply" || at(ts, i + 1 + usize::from(at(ts, i + 1) == "(")) == "true"
}

// Walk arguments from a configuration declaration, rather than treating
// arbitrary project lookups inside a dependencies block as dependencies.
fn project_arguments<'a>(ts: &[Token<'a>], mut i: usize, out: &mut Vec<(usize, &'a str)>) {
    i += usize::from(at(ts, i) == "(");
    loop {
        // Literal coordinates or the configuration name in add("...", ...).
        if literal(at(ts, i)).is_some() && at(ts, i + 1) == "," {
            i += 2;
            continue;
        }
        let mut wrappers = 0;
        while matches!(at(ts, i), "testFixtures" | "platform" | "enforcedPlatform")
            && at(ts, i + 1) == "("
        {
            wrappers += 1;
            i += 2;
        }
        if at(ts, i) != "project" || at(ts, i + 1) != "(" {
            break;
        }
        let line = ts[i].line;
        i += 2;
        if at(ts, i) == "path" && matches!(at(ts, i + 1), "=" | ":") {
            i += 2;
        }
        let Some(path) = complete_literal(ts, i, true) else {
            break;
        };
        i += 1;
        if at(ts, i) == "," {
            i += 1;
            if at(ts, i) == "configuration" && matches!(at(ts, i + 1), "=" | ":") {
                i += 2;
            }
            if literal(at(ts, i)).is_some() {
                i += 1;
            }
        }
        for _ in 0..=wrappers {
            if at(ts, i) != ")" {
                return;
            }
            i += 1;
        }
        if matches!(at(ts, i), "." | "?" | "[" | "+") {
            break;
        }
        out.push((line, path));
        if at(ts, i) != "," {
            break;
        }
        i += 1;
    }
}

fn configuration(name: &str) -> bool {
    matches!(
        name,
        "implementation"
            | "api"
            | "runtimeOnly"
            | "compileOnly"
            | "compileOnlyApi"
            | "annotationProcessor"
            | "kapt"
            | "ksp"
            | "compile"
            | "runtime"
            | "testCompile"
            | "testRuntime"
    ) || [
        "Implementation",
        "Api",
        "RuntimeOnly",
        "CompileOnly",
        "AnnotationProcessor",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
}

fn script<'a>(path: &str, ts: &[Token<'a>]) -> Script<'a> {
    let mut out = Script::default();
    let mut depth = 0usize;
    let mut block = "";
    let mut task_body: Option<usize> = None;
    let mut receiver = "";
    for (i, t) in ts.iter().enumerate() {
        let next = at(ts, i + 1);
        // An explicit receiver may select a different project or task.
        let unqualified = i == 0 || ts[i - 1].text != ".";
        match t.text {
            "{" => {
                // Only unqualified blocks describe the current project.
                if depth == 0 && i > 0 && (i == 1 || ts[i - 2].text != ".") {
                    block = ts[i - 1].text;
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
            "tasks" if unqualified && depth == 0 && next == "." && at(ts, i + 2) == "register" => {
                let mut j = i + 3;
                if at(ts, j) == "<" {
                    // A second opening angle starts a new candidate. Never
                    // rescan the remaining file for each unfinished header.
                    j += 1;
                    while !matches!(at(ts, j), "<" | ">" | "" | "{" | "(") {
                        j += 1;
                    }
                    if at(ts, j) != ">" {
                        continue;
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
                    // Kotlin uses a receiver lambda. Groovy closures receive
                    // the task as an implicit it or a named parameter.
                    receiver = if path.ends_with(".kts") {
                        "this"
                    } else if at(ts, j + 3) == "-" && at(ts, j + 4) == ">" {
                        at(ts, j + 2)
                    } else if at(ts, j + 4) == "-" && at(ts, j + 5) == ">" {
                        at(ts, j + 3)
                    } else {
                        "it"
                    };
                }
                out.tasks.push(Task {
                    name,
                    start: i,
                    header_end: j,
                    end: j,
                });
            }
            "dependsOn" if depth == 1 => {
                let Some(owner) = task_body else {
                    continue;
                };
                if !unqualified
                    && (i < 2 || ts[i - 2].text != receiver || (i >= 3 && ts[i - 3].text == "."))
                {
                    continue;
                }
                let task = &out.tasks[owner];
                out.dependencies
                    .extend(arguments(ts, i + 1).map(|name| (t.line, task.name, name)));
            }
            name if unqualified
                && (depth == 0 || (depth == 1 && block == "dependencies"))
                && (configuration(name)
                    || (name == "add"
                        && depth == 1
                        && next == "("
                        && literal(at(ts, i + 2)).is_some()
                        && at(ts, i + 3) == ",")) =>
            {
                project_arguments(ts, i + 1, &mut out.projects);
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
                if applied(ts, i + 1) {
                    out.plugins.push((t.line, name.trim_matches('`')));
                }
            }
            "id" if unqualified && depth == 1 && block == "plugins" => {
                let j = i + 1 + usize::from(next == "(");
                let name = if next != "(" && matches!(at(ts, j + 1), "version" | "apply") {
                    literal(at(ts, j))
                } else {
                    complete_literal(ts, j, next == "(")
                };
                let Some(name) = name else {
                    continue;
                };
                if applied(ts, j + 1) {
                    out.plugins.push((t.line, name));
                }
            }
            "apply" if unqualified && depth == 0 && matches!(next, "plugin" | "(") => {
                let j = i + 1 + usize::from(next == "(");
                if at(ts, j) == "plugin" && matches!(at(ts, j + 1), ":" | "=") {
                    if let Some(name) = complete_literal(ts, j + 2, next == "(") {
                        out.plugins.push((t.line, name));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub fn tasks(path: &str, bytes: &[u8], entities: &mut Vec<Entity>) {
    let Ok(src) = std::str::from_utf8(bytes) else {
        return;
    };
    let ts = tokens(path, src);
    let parsed = script(path, &ts);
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
            let ts = tokens(&f.path, src);
            let mut included = BTreeSet::new();
            for (i, t) in ts.iter().enumerate() {
                if t.text == "include" && (i == 0 || ts[i - 1].text != ".") {
                    for name in arguments(&ts, i + 1) {
                        let path = name.trim_start_matches(':');
                        included.insert(path.to_owned());
                    }
                }
            }
            // We only bind default directories. A descriptor override can
            // leave a build file at the old location, including descendants.
            for (i, t) in ts.iter().enumerate() {
                if t.text != "projectDir" || at(&ts, i + 1) != "=" {
                    continue;
                }
                let Some(path) = i.checked_sub(5).and_then(|j| {
                    if at(&ts, j) == "project"
                        && at(&ts, j + 1) == "("
                        && at(&ts, j + 3) == ")"
                        && at(&ts, j + 4) == "."
                    {
                        literal(at(&ts, j + 2))
                    } else {
                        None
                    }
                }) else {
                    // A dynamic project selector can change any mapping.
                    included.clear();
                    break;
                };
                let path = path.trim_start_matches(':');
                if path.is_empty() {
                    included.clear();
                    break;
                }
                let explicit = included.remove(path);
                let prefix = format!("{path}:");
                let children: Vec<_> = included
                    .range(prefix.clone()..)
                    .take_while(|name| name.starts_with(&prefix))
                    .cloned()
                    .collect();
                // The removed subtree may be the only evidence that its
                // parent was implicitly included. One entry also preserves
                // all higher ancestors through the prefix lookup below.
                if explicit || !children.is_empty() {
                    if let Some((parent, _)) = path.rsplit_once(':') {
                        included.insert(parent.to_owned());
                    }
                }
                for child in children {
                    included.remove(&child);
                }
            }
            // Two competing settings scripts are ambiguous. Retain the
            // build boundary but do not bind to either inclusion list.
            settings
                .entry(dir)
                .and_modify(|set: &mut BTreeSet<String>| set.clear())
                .or_insert(included);
        }
    }
    for f in inv.files.iter().filter(|f| !f.skip && build(&f.path)) {
        let Ok(src) = std::str::from_utf8(&f.content) else {
            continue;
        };
        let parsed = script(&f.path, &tokens(&f.path, src));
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
                    relation_scope: match target {
                        "file" => "workspace",
                        "symbol" => "file",
                        _ => "external",
                    }
                    .into(),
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
        let dir = split(&f.path).0;
        let module = if dir.is_empty() { "." } else { dir };
        for (line, owner, name) in parsed.dependencies {
            // A task path names a project as well as a task. Never attach
            // it to the local task namespace.
            if name.contains(':') {
                continue;
            }
            let Some(from) = tasks.get(owner) else {
                continue;
            };
            let (to, target) = match tasks.get(name) {
                Some(id) => ((*id).clone(), "symbol"),
                None => (
                    format!("external:config:gradle:task:{module}:{name}"),
                    "config",
                ),
            };
            edge(from, to, "RESOURCE_DEPENDS_ON", target, line, name);
        }
        let mut root = dir;
        while !root.is_empty() && !settings.contains_key(root) {
            root = split(root).0;
        }
        let Some(included) = settings.get(root) else {
            continue;
        };
        let project = dir
            .strip_prefix(root)
            .expect("root is dir or one of its ancestors")
            .trim_start_matches('/')
            .replace('/', ":");
        // Including a nested project also includes its ancestors. Check
        // the sorted names without allocating a string for every prefix.
        let member = |path: &str| {
            if included.contains(path) {
                return true;
            }
            let prefix = format!("{path}:");
            included
                .range(prefix.clone()..)
                .next()
                .is_some_and(|p| p.starts_with(&prefix))
        };
        if !project.is_empty() && !member(&project) {
            continue;
        }
        for (line, name) in parsed.projects {
            let path = match name.strip_prefix(':') {
                Some(absolute) => absolute.to_owned(),
                None if project.is_empty() => name.to_owned(),
                None => format!("{project}:{name}"),
            };
            let dir = if name == ":" {
                root.to_owned()
            } else {
                if !member(&path) || path.contains('/') || path.split(':').any(str::is_empty) {
                    continue;
                }
                let dir = path.replace(':', "/");
                if root.is_empty() {
                    dir
                } else {
                    format!("{root}/{dir}")
                }
            };
            if dir == split(&f.path).0 {
                continue;
            }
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
tasks.register('invoice.report') { dependsOn 'compileJava' }
tasks.register('allReports') { dependsOn 'invoice.report' }
"#,
            ),
            (
                "gradle.kts",
                r#"include(":app", ":rates")"#,
                r#"plugins { id("java-library") }
dependencies { implementation(project(":rates")) }
tasks.register("invoice.report") { dependsOn("compileJava") }
tasks.register<Copy>("allReports") { dependsOn("invoice.report") }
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
            let report = task("invoice.report");
            assert_eq!(report.start_line, 3);
            let has = |from: &str, kind: &str, to: &str, scope: &str| {
                edges.iter().any(|r| {
                    r.from_id == from
                        && r.kind == kind
                        && r.to_id == to
                        && r.relation_scope == scope
                })
            };
            assert!(has(
                &app.id,
                "CONFIGURES",
                "external:config:gradle:plugin:java-library",
                "external"
            ));
            assert!(has(&app.id, "RESOURCE_DEPENDS_ON", &rates.id, "workspace"));
            assert!(has(
                &report.id,
                "RESOURCE_DEPENDS_ON",
                "external:config:gradle:task:app:compileJava",
                "external"
            ));
            assert!(has(
                &task("allReports").id,
                "RESOURCE_DEPENDS_ON",
                &report.id,
                "file"
            ));
        }
    }

    #[test]
    fn unfinished_type_arguments_cannot_capture_the_next_registration() {
        let mut src = "tasks.register<".repeat(10_000);
        src.push_str(r#"tasks.register<Copy>("assets") {}"#);
        let ts = tokens("build.gradle.kts", &src);
        let parsed = script("build.gradle.kts", &ts);
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.tasks[0].name, "assets");
        assert_eq!(ts[parsed.tasks[0].start].start, src.rfind("tasks").unwrap());
    }

    #[test]
    fn project_lookups_alone_do_not_declare_dependencies() {
        let src = r#"dependencies {
    println(project(":rates").name)
    val p = project(":rates")
    println(project(":rates"))
    implementation(project(":rates").name)
    testImplementation(project(":lib"))
    add("custom", project(":other"))
    implementation(platform(project(":bom")))
    testImplementation(testFixtures(project(":fixtures")))
    implementation(project(":configured", "cfg"))
    api(project(path = ":named", configuration = "cfg"))
}"#;
        let ts = tokens("build.gradle.kts", src);
        assert_eq!(
            script("build.gradle.kts", &ts).projects,
            [
                (6, ":lib"),
                (7, ":other"),
                (8, ":bom"),
                (9, ":fixtures"),
                (10, ":configured"),
                (11, ":named")
            ]
        );
    }

    #[test]
    fn groovy_project_lists_and_wrappers() {
        let ts = tokens(
            "build.gradle",
            r#"dependencies {
    implementation project(':a'), project(':b')
    api enforcedPlatform(project(':bom'))
    implementation platform(project(':extra'))
}"#,
        );
        assert_eq!(
            script("build.gradle", &ts).projects,
            [(2, ":a"), (2, ":b"), (3, ":bom"), (4, ":extra")]
        );
    }

    #[test]
    fn foreign_blocks_do_not_configure_the_declaring_project() {
        for (path, src) in [
            (
                "build.gradle",
                r#"rootProject.dependencies { implementation project(':rates') }
dependencies { implementation project(':local') }
project(':other').dependencies { api project(':rates') }"#,
            ),
            (
                "build.gradle.kts",
                r#"rootProject.dependencies { implementation(project(":rates")) }
dependencies { implementation(project(":local")) }
project(":other").dependencies { api(project(":rates")) }"#,
            ),
        ] {
            let ts = tokens(path, src);
            assert_eq!(script(path, &ts).projects, [(2, ":local")]);
        }
    }

    #[test]
    fn skip_partial_plugin_ids_and_foreign_project_receivers() {
        for (path, src) in [
            (
                "build.gradle",
                r#"plugins { id 'a' + '-suffix'; id 'kept' version '1' }
apply plugin: 'java' + '-library'
other.apply plugin: 'foreign'
dependencies { implementation rootProject.project('rates'); implementation project(':local') }"#,
            ),
            (
                "build.gradle.kts",
                r#"plugins { id("a" + "-suffix"); id("kept") version "1" }
apply(plugin = "java" + "-library")
other.apply(plugin = "foreign")
dependencies { implementation(rootProject.project("rates")); implementation(project(":local")) }"#,
            ),
        ] {
            let ts = tokens(path, src);
            let parsed = script(path, &ts);
            assert_eq!(parsed.plugins, [(1, "kept")]);
            assert_eq!(parsed.projects, [(4, ":local")]);
        }
    }

    #[test]
    fn explicit_task_receivers_are_local() {
        let src = r#"tasks.register('a') { it.dependsOn 'compileJava' }
tasks.register('b') { t -> t.dependsOn 'a'; it.dependsOn 'foreign' }
tasks.register('c') { Copy job -> job.dependsOn 'b'; other.job.dependsOn 'foreign' }"#;
        let ts = tokens("build.gradle", src);
        assert_eq!(
            script("build.gradle", &ts).dependencies,
            [(1, "a", "compileJava"), (2, "b", "a"), (3, "c", "b")]
        );
    }

    #[test]
    fn explicit_receivers_do_not_belong_to_the_enclosing_task() {
        let ts = tokens(
            "build.gradle.kts",
            r#"tasks.register("prepare")
tasks.register("report") {
    tasks.named("prepare").get().dependsOn("compileJava")
    other?.dependsOn("foreign")
    this.dependsOn("prepare")
}
other.tasks.register("foreign") {}"#,
        );
        let parsed = script("build.gradle.kts", &ts);
        assert_eq!(parsed.tasks.len(), 2);
        assert_eq!(parsed.dependencies, [(5, "report", "prepare")]);
    }

    #[test]
    fn quoted_templates_hide_nested_dsl_examples() {
        let src = r####"val example = "${"tasks.register('fake') { dependsOn 'missing' }"}"
val raw = """${run { /* } */ "${"tasks.register('nested') {}"}" }}"""
tasks.register("real") { dependsOn("compileJava") }"####;
        let ts = tokens("build.gradle.kts", src);
        let parsed = script("build.gradle.kts", &ts);
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.dependencies, [(3, "real", "compileJava")]);
    }

    #[test]
    fn kotlin_nested_comments_hide_declarations_and_dependencies() {
        let mut inv = crate::inventory::fixture_files(&[(
            "build.gradle.kts".into(),
            r#"/* disabled /* note */
tasks.register("fake") { dependsOn("missing") } */
tasks.register("real") { /* outer /* inner */ dependsOn("fake") */ dependsOn("compileJava") }
"#
            .into(),
        )]);
        crate::populate(&mut inv);
        let tasks: Vec<_> = inv.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == "task")
            .map(|s| (s.name.as_str(), s.start_line))
            .collect();
        assert_eq!(tasks, [("real", 3)]);
        let mut targets = vec![];
        resolve(&inv, &mut |r| targets.push(r.to_id));
        assert_eq!(targets, ["external:config:gradle:task:.:compileJava"]);
    }

    #[test]
    fn groovy_slashy_strings_are_opaque() {
        let mut inv = crate::inventory::fixture_files(&[(
            "build.gradle".into(),
            r#"def example = /tasks.register("fake") {}/
def braces = $/} tasks.register("fake2") {/$
def pattern = /foo\/bar {/
def ratio = 10 / 2
tasks.register("real") { dependsOn "compileJava" }
"#
            .into(),
        )]);
        crate::populate(&mut inv);
        let tasks: Vec<_> = inv.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == "task")
            .map(|s| (s.name.as_str(), s.start_line))
            .collect();
        assert_eq!(tasks, [("real", 5)]);
        let mut targets = vec![];
        resolve(&inv, &mut |r| targets.push(r.to_id));
        assert_eq!(targets, ["external:config:gradle:task:.:compileJava"]);
    }

    #[test]
    fn moving_a_child_preserves_implicit_parent_dependencies() {
        let mut inv = crate::inventory::fixture_files(&[
            (
                "settings.gradle".into(),
                "include ':parent:child'\nproject(':parent:child').projectDir = file('elsewhere')"
                    .into(),
            ),
            (
                "build.gradle".into(),
                "dependencies { implementation project(':parent'), project(':parent:child') }"
                    .into(),
            ),
            (
                "parent/build.gradle".into(),
                "dependencies { implementation project(':') }".into(),
            ),
            ("parent/child/build.gradle".into(), "plugins {}".into()),
        ]);
        crate::populate(&mut inv);
        let id = |path: &str| {
            inv.files
                .iter()
                .find(|f| f.path == path)
                .unwrap()
                .id
                .clone()
        };
        let root = id("build.gradle");
        let parent = id("parent/build.gradle");
        let mut edges = vec![];
        resolve(&inv, &mut |r| edges.push((r.from_id, r.to_id)));
        assert_eq!(edges.len(), 2);
        assert!(edges.contains(&(root.clone(), parent.clone())));
        assert!(edges.contains(&(parent, root)));
    }

    #[test]
    fn project_dir_overrides_exclude_old_directories() {
        let mut inv = crate::inventory::fixture_files(&[
            ("settings.gradle".into(), "include ':app', ':rates', ':rates:part', ':kept'\nproject(':rates').projectDir = file('pricing')".into()),
            ("app/build.gradle".into(), "dependencies { implementation project(':rates'), project(':rates:part'), project(':kept') }".into()),
            ("rates/build.gradle".into(), "dependencies { implementation project(':app') }".into()),
            ("rates/part/build.gradle".into(), "plugins {}".into()),
            ("kept/build.gradle".into(), "plugins {}".into()),
        ]);
        crate::populate(&mut inv);
        let mut targets = vec![];
        resolve(&inv, &mut |r| targets.push(r.to_id));
        assert_eq!(
            targets,
            [inv.files
                .iter()
                .find(|f| f.path == "kept/build.gradle")
                .unwrap()
                .id
                .clone()]
        );
    }

    #[test]
    fn relative_projects_and_competing_settings() {
        let mut inv = crate::inventory::fixture_files(&[
            (
                "nested/settings.gradle".into(),
                "include ':rates', ':app:rates'".into(),
            ),
            (
                "nested/app/build.gradle".into(),
                "dependencies { implementation project('rates') }".into(),
            ),
            ("nested/app/rates/build.gradle".into(), "plugins {}".into()),
            ("nested/rates/build.gradle".into(), "plugins {}".into()),
            (
                "nested/examples/build.gradle".into(),
                "dependencies { implementation project(':rates') }".into(),
            ),
        ]);
        crate::populate(&mut inv);
        let targets = |inv: &Inventory| {
            let mut ids = vec![];
            resolve(inv, &mut |r| ids.push(r.to_id));
            ids
        };
        let target = inv
            .files
            .iter()
            .find(|f| f.path == "nested/app/rates/build.gradle")
            .unwrap();
        assert_eq!(targets(&inv), [target.id.clone()]);
        inv.files.push(File {
            path: "nested/settings.gradle.kts".into(),
            content: b"include(\":app:rates\")".to_vec(),
            ..Default::default()
        });
        assert!(targets(&inv).is_empty());
        inv.files.reverse();
        assert!(targets(&inv).is_empty());
    }

    #[test]
    fn plugin_application_is_local_to_each_declaration() {
        let ts = tokens(
            "build.gradle.kts",
            r#"plugins {
            id("kept") version "1"
            `java-library` apply false
            application.apply(false)
            id("disabled").version("2").apply(false)
            java
            id("skipped") version libs.versions.kotlin.get() apply false
            id("alsoSkipped").version(libs.versions.jvm.get()).apply(false)
            id("catalog") version libs.versions.jvm.get()
        }"#,
        );
        assert_eq!(
            script("build.gradle.kts", &ts).plugins,
            [(2, "kept"), (6, "java"), (9, "catalog")]
        );
    }

    #[test]
    fn project_colon_targets_the_build_root() {
        for prefix in ["", "nested/"] {
            let mut inv = crate::inventory::fixture_files(&[
                (format!("{prefix}settings.gradle"), "include ':app'".into()),
                (format!("{prefix}build.gradle"), "plugins {}".into()),
                (
                    format!("{prefix}app/build.gradle"),
                    "dependencies { implementation project(':') }".into(),
                ),
            ]);
            crate::populate(&mut inv);
            let mut edges = vec![];
            resolve(&inv, &mut |r| edges.push((r.from_id, r.to_id)));
            assert_eq!(edges, [(inv.files[0].id.clone(), inv.files[1].id.clone())]);
        }
    }

    #[test]
    fn root_task_namespace_excludes_project_paths() {
        let mut inv = crate::inventory::fixture_files(&[(
            "build.gradle".into(),
            "tasks.register('report') { dependsOn 'compileJava', ':rates:compileJava', 'lib:test' }".into(),
        )]);
        crate::populate(&mut inv);
        let mut targets = vec![];
        resolve(&inv, &mut |r| targets.push(r.to_id));
        assert_eq!(targets, ["external:config:gradle:task:.:compileJava"]);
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
            "build.gradle.kts",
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
        let parsed = script("build.gradle.kts", &ts);
        assert_eq!(parsed.plugins, [(4, "java")]);
        assert!(parsed.projects.is_empty());
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.dependencies, [(8, "ok", "a"), (8, "ok", "b")]);
    }
}
