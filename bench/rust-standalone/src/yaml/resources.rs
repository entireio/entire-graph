//! Resolve Dockerfile stages, Kubernetes references, workload labels and Kustomize paths.
mod controllers;
use super::*;
use std::collections::{BTreeMap, HashMap};
type Labels<'a> = HashMap<&'a str, &'a str>;

fn map_at<'a>(content: &'a str, path: &[&str]) -> Labels<'a> {
    let mut stack = Vec::<(usize, &str)>::new();
    let mut values = Labels::new();
    for line in content.lines().filter(|l| !ignored(l)) {
        let depth = indent(line);
        while stack.last().is_some_and(|(n, _)| *n >= depth) {
            stack.pop();
        }
        if let Some((key, value)) = pair(line) {
            let value = clean(value);
            if !value.is_empty() && stack.iter().map(|(_, k)| *k).eq(path.iter().copied()) {
                values.insert(key, value);
            }
            stack.push((depth, key));
        }
    }
    values
}
fn clean(v: &str) -> &str {
    v.trim().trim_matches(['\'', '"'])
}
fn namespaced(kind: &str) -> bool {
    !matches!(
        kind,
        "" | "namespace"
            | "node"
            | "persistentvolume"
            | "storageclass"
            | "runtimeclass"
            | "priorityclass"
            | "clusterissuer"
            | "clustersecretstore"
            | "clustertriggerauthentication"
            | "clusterworkflowtemplate"
            | "clusteranalysistemplate"
            | "providerconfig"
            | "composition"
    )
}
struct Rule {
    kind: &'static str,
    expr: Regex,
    confidence: f64,
    guard: &'static str,
}
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    compile([
        (
            "configmap",
            r"(?is)\bconfigMapRef:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
        ),
        (
            "configmap",
            r"(?is)\bconfigMapKeyRef:[ \t]*\n(?:[ \t]+[A-Za-z0-9_-]+:[^\n]*\n)*[ \t]+name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
        ),
        (
            "configmap",
            r"(?im)^\s*(?:-\s*)?configMap:\s*\n\s+name:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
        ),
        (
            "secret",
            r"(?is)\bsecretRef:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
        ),
        (
            "secret",
            r"(?is)\bsecretKeyRef:[ \t]*\n(?:[ \t]+[A-Za-z0-9_-]+:[^\n]*\n)*[ \t]+name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
        ),
        (
            "secret",
            r"(?im)^\s*(?:-\s*)?secret:\s*\n\s+name:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
        ),
        (
            "secret",
            r"(?im)^\s*secretName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
        ),
        (
            "secret",
            r"(?is)\bimagePullSecrets:\s*\n(?:\s+-\s*)?name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
        ),
        (
            "serviceaccount",
            r"(?im)^\s*serviceAccountName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
        ),
        (
            "persistentvolumeclaim",
            r"(?im)^\s*claimName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
        ),
        (
            "storageclass",
            r"(?im)^\s*storageClassName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
        ),
        (
            "persistentvolume",
            r"(?im)^\s*volumeName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
        ),
        (
            "persistentvolumeclaim",
            r"(?im)^\s*persistentVolumeClaimName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.82,
            "volumesnapshot",
        ),
        (
            "ingressclass",
            r"(?im)^\s*ingressClassName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
        ),
        (
            "runtimeclass",
            r"(?im)^\s*runtimeClassName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
        ),
        (
            "priorityclass",
            r"(?im)^\s*priorityClassName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
        ),
        (
            "",
            r"(?is)\broleRef:\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+(?:-\s*)?kind:\s*([A-Za-z][A-Za-z0-9_.-]+)\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.82,
            "",
        ),
        (
            "",
            r"(?is)\bscaleTargetRef:\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+(?:-\s*)?kind:\s*([A-Za-z][A-Za-z0-9_.-]+)\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.84,
            "",
        ),
    ])
});
// First evidence wins in production. A structured dataSource reference
// must be considered before a less specific ownerReferences match.
static OWNER_AND_SERVICE_RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    compile([
        (
            "",
            r"(?is)\bownerReferences:\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+(?:-\s*)?kind:\s*([A-Za-z][A-Za-z0-9_.-]+)\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.78,
            "",
        ),
        (
            "serviceaccount",
            r"(?is)\bsubjects:\s*\n(?:\s+-\s*)?kind:\s*ServiceAccount\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.82,
            "",
        ),
        (
            "service",
            r"(?is)\bservice:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.82,
            "",
        ),
        (
            "service",
            r"(?im)^\s*serviceName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
        ),
    ])
});

fn compile<const N: usize>(patterns: [(&'static str, &str, f64, &'static str); N]) -> Vec<Rule> {
    patterns
        .into_iter()
        .map(|(kind, pat, confidence, guard)| Rule {
            kind,
            expr: Regex::new(pat).unwrap(),
            confidence,
            guard,
        })
        .collect()
}

// A list entry begins a new reference. As in the provider, only indented
// children belong to a named block and explicit kinds take precedence.
fn named_refs(content: &str, mut emit: impl FnMut(&str, &str, f64)) {
    let lines = content.lines().collect::<Vec<_>>();
    let kinds = lines
        .iter()
        .filter_map(|s| s.trim().split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case("kind"))
        .map(|(_, v)| v.trim().to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let has = |names: &[&str]| names.iter().any(|&v| kinds.contains(v));
    for (i, &line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let key = trimmed.strip_prefix("- ").unwrap_or(trimmed);
        let Some((key, _)) = pair(key) else { continue };
        if trimmed.starts_with("- ") && key != "backendRefs" {
            continue;
        }
        let (default, confidence) = match key {
            "dependsOn" if has(&["helmrelease"]) => ("helmrelease", 0.82),
            "dependsOn" if has(&["kustomization"]) => ("kustomization", 0.82),
            "providerConfigRef" => ("providerconfig", 0.84),
            "compositionRef" => ("composition", 0.84),
            "compositionRevisionRef" => ("compositionrevision", 0.82),
            "writeConnectionSecretToRef" => ("secret", 0.82),
            "resourceRef" | "resourceRefs" => ("", 0.82),
            "backendRefs" => ("service", 0.82),
            "parentRefs" => ("gateway", 0.82),
            "dataSource" | "dataSourceRef" if has(&["persistentvolumeclaim"]) => ("", 0.82),
            "volumeSnapshotRef" if has(&["volumesnapshotcontent"]) => ("volumesnapshot", 0.82),
            "targetRef" if has(&["verticalpodautoscaler"]) => ("deployment", 0.84),
            "targetRef" | "targetRefs"
                if content.contains("gateway.networking.k8s.io/")
                    && kinds.iter().any(|k| k.ends_with("policy")) =>
            {
                ("", 0.84)
            }
            "certificateRefs" if has(&["gateway"]) => ("secret", 0.84),
            "secretStoreRef" if has(&["externalsecret", "clusterexternalsecret", "pushsecret"]) => {
                ("secretstore", 0.84)
            }
            "issuerRef" if has(&["certificate", "certificaterequest"]) => ("issuer", 0.84),
            "authenticationRef" if has(&["scaledobject", "scaledjob"]) => {
                ("triggerauthentication", 0.84)
            }
            "pipelineRef" if has(&["pipelinerun", "taskrun", "pipeline"]) => ("pipeline", 0.84),
            "taskRef" if has(&["pipelinerun", "taskrun", "pipeline"]) => ("task", 0.82),
            "service" if has(&["servicebinding"]) => ("service", 0.84),
            "workload" if has(&["servicebinding"]) => ("deployment", 0.84),
            "sourceRef"
                if has(&[
                    "helmrelease",
                    "helmchart",
                    "kustomization",
                    "imagerepository",
                    "imagepolicy",
                    "imageupdateautomation",
                ]) =>
            {
                ("", 0.84)
            }
            "chartRef" if has(&["helmrelease"]) => ("helmchart", 0.84),
            "valuesFrom" if has(&["helmrelease"]) => ("", 0.82),
            "subscriber" | "reply" if has(&["subscription"]) => ("service", 0.82),
            "channel" if has(&["subscription"]) => ("", 0.84),
            "ref" if has(&["trigger"]) => ("service", 0.82),
            _ => continue,
        };
        let mut flush = |kind: &str, name: &str| {
            let kind = if kind.is_empty() { default } else { kind };
            if kind.is_empty() || name.is_empty() {
                return;
            }
            if matches!(key, "parentRefs" | "backendRefs" | "certificateRefs")
                && !kind.eq_ignore_ascii_case(default)
            {
                return;
            }
            if key == "valuesFrom" && !matches!(&*kind.to_lowercase(), "secret" | "configmap") {
                return;
            }
            emit(kind, name, confidence);
        };
        let mut kind = "";
        let mut name = "";
        for l in lines[i + 1..]
            .iter()
            .filter(|l| !ignored(l))
            .take_while(|l| indent(l) > indent(line))
        {
            let mut trimmed = l.trim();
            if let Some(t) = trimmed.strip_prefix("- ") {
                flush(kind, name);
                kind = "";
                name = "";
                trimmed = t.trim();
            }
            match pair(trimmed) {
                Some(("name", v)) => name = clean(v),
                Some(("kind", v)) => kind = clean(v),
                _ => (),
            }
        }
        flush(kind, name);
    }
}
type References = BTreeMap<(String, String), f64>;
fn references(content: &str) -> References {
    let mut refs = References::new();
    let mut add = |kind: &str, name: &str, confidence: f64| {
        let name = clean(name);
        if !name.is_empty() {
            refs.entry((kind.to_lowercase(), name.into()))
                .or_insert(confidence);
        }
    };
    let scan = |rules: &[Rule], add: &mut dyn FnMut(&str, &str, f64)| {
        for rule in rules {
            if !rule.guard.is_empty()
                && !content.lines().any(|l| {
                    l.trim().split_once(':').is_some_and(|(k, v)| {
                        k.eq_ignore_ascii_case("kind") && v.trim().eq_ignore_ascii_case(rule.guard)
                    })
                })
            {
                continue;
            }
            for m in rule.expr.captures_iter(content) {
                if rule.kind.is_empty() {
                    add(&m[1], &m[2], rule.confidence)
                } else {
                    add(rule.kind, &m[1], rule.confidence)
                }
            }
        }
    };
    scan(&RULES, &mut add);
    named_refs(content, &mut add);
    controllers::references(content, &mut add);
    scan(&OWNER_AND_SERVICE_RULES, &mut add);
    refs
}
fn first<'a>(file: &'a File, names: &[&str]) -> Option<&'a Symbol> {
    names
        .iter()
        .find_map(|n| file.symbols.iter().find(|s| s.name.eq_ignore_ascii_case(n)))
        .or_else(|| file.symbols.first())
}
fn kustomize(file: &File, emit: &mut dyn FnMut(Relation)) {
    let Some(source) = first(file, &["resources", "patches", "components"]) else {
        return;
    };
    let text = String::from_utf8_lossy(&file.content);
    let mut in_list = false;
    let mut paths = BTreeSet::new();
    for line in text.lines().map(str::trim) {
        if matches!(line, "resources:" | "patches:" | "components:") {
            in_list = true;
            continue;
        }
        if line.split_once(':').is_some_and(|(k, _)| {
            !k.is_empty()
                && k.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        }) {
            in_list = false;
        }
        if in_list {
            if let Some(path) = line.strip_prefix('-').map(clean).filter(|v| !v.is_empty()) {
                paths.insert(path);
            }
        }
    }
    for p in paths {
        emit(external(
            source,
            &format!("kustomize/file/{p}"),
            0.82,
            "Kustomize manifest references another resource file",
            true,
        ));
    }
}

pub(super) fn local(
    source: &Symbol,
    target: &Symbol,
    scope: &str,
    confidence: f64,
    reason: &str,
) -> Relation {
    Relation {
        record_type: "relation",
        from_id: source.id.clone(),
        to_id: target.id.clone(),
        kind: "RESOURCE_DEPENDS_ON".into(),
        confidence,
        reason: reason.into(),
        relation_scope: scope.into(),
        resolution: "exact".into(),
        target_kind: "symbol".into(),
        provenance: "EXTRACTED".into(),
        ..Default::default()
    }
}
fn labels<'a>(kind: &str, src: &'a str) -> Labels<'a> {
    if kind == "cronjob" {
        let map = map_at(
            src,
            &[
                "spec",
                "jobTemplate",
                "spec",
                "template",
                "metadata",
                "labels",
            ],
        );
        if !map.is_empty() {
            return map;
        }
    }
    let map = map_at(src, &["spec", "template", "metadata", "labels"]);
    if map.is_empty() {
        map_at(src, &["metadata", "labels"])
    } else {
        map
    }
}
fn selector<'a>(kind: &str, src: &'a str) -> Option<(Labels<'a>, f64, &'static str)> {
    let common = &["spec", "selector", "matchLabels"][..];
    let (keys, weight, reason) = match kind {
        "service" => (
            &["spec", "selector"][..],
            0.88,
            "Kubernetes Service selector matches workload labels",
        ),
        "poddisruptionbudget" => (
            common,
            0.84,
            "Kubernetes PodDisruptionBudget selector matches workload labels",
        ),
        "networkpolicy" => (
            &["spec", "podSelector", "matchLabels"][..],
            0.82,
            "Kubernetes NetworkPolicy podSelector matches workload labels",
        ),
        "servicemonitor" => (
            common,
            0.8,
            "Kubernetes ServiceMonitor selector matches Service labels",
        ),
        "podmonitor" => (
            common,
            0.8,
            "Kubernetes PodMonitor selector matches workload labels",
        ),
        _ => return None,
    };
    let map = map_at(src, keys);
    (!map.is_empty()).then_some((map, weight, reason))
}

fn dockerfile(file: &File, emit: &mut dyn FnMut(Relation)) {
    static COPY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?im)^\s*COPY\s+(?:--[^\s=]+(?:=\S+)?\s+)*--from=([A-Za-z0-9_.-]+)\b").unwrap()
    });
    let stages = file.symbols.iter().filter(|s| s.kind == "stage");
    let mut targets = HashMap::new();
    for s in stages.clone() {
        targets.insert(s.name.to_lowercase(), s);
        targets.insert(s.qualified_name.to_lowercase(), s);
    }
    let text = String::from_utf8_lossy(&file.content);
    let lines = text.split('\n').collect::<Vec<_>>();
    for source in stages {
        let Some(block) = lines.get(source.start_line.saturating_sub(1)..source.end_line) else {
            continue;
        };
        let body = block.join("\n");
        let mut seen = BTreeSet::new();
        for m in COPY.captures_iter(&body) {
            let name = m[1].to_lowercase();
            if let Some(target) = targets.get(&name) {
                if source.id != target.id && seen.insert(name) {
                    emit(local(
                        source,
                        target,
                        "file",
                        0.9,
                        "Dockerfile stage copies artifacts from another stage",
                    ));
                }
            }
        }
    }
}

pub fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut files = inv
        .files
        .iter()
        .filter(|f| {
            matches!(f.language.as_str(), "YAML" | "Kustomize" | "Dockerfile")
                && !f.symbols.is_empty()
        })
        .collect::<Vec<_>>();
    files.sort_by_key(|f| &f.path);
    for file in files.iter().filter(|f| f.language == "Dockerfile") {
        dockerfile(file, emit);
    }
    let docs = files
        .iter()
        .filter(|f| f.language == "YAML")
        .map(|f| (*f, String::from_utf8_lossy(&f.content)))
        .filter(|(f, s)| manifest(&f.path, s))
        .collect::<Vec<_>>();
    let mut resources = HashMap::new();
    let mut named = Vec::new();
    let mut workloads = Vec::new();
    let mut selectors = Vec::new();
    let mut expressions = Vec::new();
    for (file, src) in &docs {
        let metadata = map_at(src, &["metadata"]);
        let namespace = metadata.get("namespace").copied().unwrap_or("");
        let mut deps = references(src);
        if !namespace.is_empty() {
            deps.insert(("namespace".into(), namespace.into()), 0.84);
        }
        if let Some(source) = first(file, &["spec", "template", "metadata"]) {
            for ((kind, name), &confidence) in &deps {
                for prefix in
                    ["", namespace]
                        .into_iter()
                        .take(if !namespace.is_empty() && namespaced(kind) {
                            2
                        } else {
                            1
                        })
                {
                    let path = if prefix.is_empty() {
                        format!("kubernetes/{kind}/{name}")
                    } else {
                        format!("kubernetes/{kind}/{prefix}/{name}")
                    };
                    emit(external(
                        source,
                        &path,
                        confidence,
                        "Kubernetes manifest references another resource",
                        true,
                    ));
                }
            }
        }
        for symbol in file.symbols.iter().filter(|s| s.kind == "resource") {
            let Some((kind, name)) = symbol.qualified_name.split_once('.') else {
                continue;
            };
            let kind = kind.trim().to_lowercase();
            resources.insert((kind.clone(), clean(name).to_owned()), symbol);
            if let Some(sel) = controllers::Selector::parse(&kind, src) {
                expressions.push((symbol, kind == "servicemonitor", sel));
            }
            if let Some(sel) = selector(&kind, src) {
                selectors.push((symbol, kind == "servicemonitor", sel));
            }
            if matches!(
                kind.as_str(),
                "pod"
                    | "deployment"
                    | "statefulset"
                    | "daemonset"
                    | "replicaset"
                    | "replicationcontroller"
                    | "job"
                    | "cronjob"
                    | "rollout"
                    | "service"
            ) {
                let map = labels(&kind, src);
                if !map.is_empty() {
                    workloads.push((symbol, kind == "service", map));
                }
            }
        }
        named.push((*file, deps));
    }
    for (file, deps) in named {
        for source in file
            .symbols
            .iter()
            .filter(|s| s.kind == "resource" && s.qualified_name.contains('.'))
        {
            for (key, confidence) in &deps {
                if let Some(target) = resources.get(key).filter(|t| t.id != source.id) {
                    emit(local(
                        source,
                        target,
                        "workspace",
                        (confidence + 0.08).min(0.9),
                        "Kubernetes resource reference resolved to local resource manifest",
                    ));
                }
            }
        }
    }
    for (source, service, (sel, confidence, reason)) in selectors {
        for (target, is_service, labels) in &workloads {
            if service == *is_service
                && target.id != source.id
                && sel.iter().all(|(k, v)| labels.get(k) == Some(v))
            {
                emit(local(source, target, "file", confidence, reason));
            }
        }
    }
    for (source, service, selector) in expressions {
        for (target, is_service, labels) in &workloads {
            if service == *is_service && target.id != source.id && selector.matches(labels) {
                emit(local(
                    source,
                    target,
                    "file",
                    selector.confidence,
                    selector.reason,
                ));
            }
        }
    }
    for file in files
        .iter()
        .filter(|f| f.language == "YAML" && super::compose(&f.path))
    {
        super::services::relations(file, &String::from_utf8_lossy(&file.content), true, emit);
    }
    for f in files.into_iter().filter(|f| f.language == "Kustomize") {
        kustomize(f, emit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_recognizes_flags_and_deduplicates_names() {
        let file=File{
            language:"Dockerfile".into(),
            content:b"FROM base AS a\nFROM base AS b\nCOPY --chown=1000 --from=A /src /dest\nCOPY --from=a /other /target\nCOPY --from=b /skip /same\n".to_vec(),
            symbols:[("a",1,1),("b",2,5)].into_iter().map(|(name,start_line,end_line)|Symbol{
                kind:"stage".into(),qualified_name:name.into(),name:name.into(),id:name.into(),start_line,end_line,..Default::default()
            }).collect(),..Default::default()
        };
        let mut edges = Vec::new();
        dockerfile(&file, &mut |e| edges.push((e.from_id, e.to_id)));
        assert_eq!(edges, [("b".into(), "a".into())]);
    }
    #[test]
    fn data_source_wins_over_owner() {
        let refs=references("kind: PersistentVolumeClaim\nmetadata:\n  ownerReferences:\n    - kind: Pod\n      name: example\nspec:\n  dataSource:\n    name: example\n    kind: Pod\n");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[&("pod".into(), "example".into())], 0.82);
    }
    #[test]
    fn namespace_expansion_and_local_link() {
        let file = File {
            language: "YAML".into(),
            path: "k8s/test.yaml".into(),
            content: b"metadata:\n  namespace: demo\nspec:\n  serviceAccountName: bot\n".to_vec(),
            symbols: [("Pod.job", "pod"), ("ServiceAccount.bot", "bot")]
                .into_iter()
                .map(|(name, id)| Symbol {
                    kind: "resource".into(),
                    qualified_name: name.into(),
                    id: id.into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let mut edges = Vec::new();
        resolve(
            &Inventory {
                files: vec![file],
                ..Default::default()
            },
            &mut |e| edges.push(e.to_id),
        );
        assert_eq!(
            edges,
            [
                "external:config:kubernetes/namespace/demo",
                "external:config:kubernetes/serviceaccount/bot",
                "external:config:kubernetes/serviceaccount/demo/bot",
                "bot"
            ]
        );
    }
}
