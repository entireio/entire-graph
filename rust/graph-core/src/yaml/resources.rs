//! Resolve Dockerfile stages, Kubernetes references, workload labels and Kustomize paths.
mod controllers;
use super::*;
use std::collections::{BTreeMap, HashMap};
type Labels<'a> = HashMap<&'a str, &'a str>;

pub(super) fn map_at<'a>(content: &'a str, path: &[&str]) -> Labels<'a> {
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
            // Small manifests often use a flat flow mapping for metadata
            // or selectors. Nested maps need their own path, never flatten them.
            if let Some(fields) = value.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
                if !fields.contains(['{', '}', '[', ']'])
                    && stack.iter().map(|(_, k)| *k).eq(path.iter().copied())
                {
                    values.extend(fields.split(',').filter_map(pair));
                }
            }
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
            | "clusterrole"
            | "clusterrolebinding"
            | "ingressclass"
            | "gatewayclass"
            | "volumesnapshotclass"
            | "volumesnapshotcontent"
            | "compositionrevision"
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
    evidence: &'static str,
}
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    compile([
        (
            "configmap",
            r"(?is)\bconfigMapRef:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
            "kubernetes_configmap_ref",
        ),
        (
            "configmap",
            r"(?is)\bconfigMapKeyRef:[ \t]*\n(?:[ \t]+[A-Za-z0-9_-]+:[^\n]*\n)*[ \t]+name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
            "kubernetes_configmap_key_ref",
        ),
        (
            "configmap",
            r"(?im)^\s*(?:-\s*)?configMap:\s*\n\s+name:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
            "kubernetes_configmap_volume",
        ),
        (
            "secret",
            r"(?is)\bsecretRef:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
            "kubernetes_secret_ref",
        ),
        (
            "secret",
            r"(?is)\bsecretKeyRef:[ \t]*\n(?:[ \t]+[A-Za-z0-9_-]+:[^\n]*\n)*[ \t]+name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
            "kubernetes_secret_key_ref",
        ),
        (
            "secret",
            r"(?im)^\s*(?:-\s*)?secret:\s*\n\s+name:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
            "kubernetes_secret_volume",
        ),
        (
            "secret",
            r"(?im)^\s*secretName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
            "kubernetes_secret_name",
        ),
        (
            "secret",
            r"(?is)\bimagePullSecrets:\s*\n(?:\s+-\s*)?name:\s*([A-Za-z0-9_.-]+)",
            0.8,
            "",
            "kubernetes_image_pull_secret",
        ),
        (
            "serviceaccount",
            r"(?im)^\s*serviceAccountName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
            "kubernetes_service_account",
        ),
        (
            "persistentvolumeclaim",
            r"(?im)^\s*claimName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
            "kubernetes_pvc_claim",
        ),
        (
            "storageclass",
            r"(?im)^\s*storageClassName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
            "kubernetes_storage_class",
        ),
        (
            "persistentvolume",
            r"(?im)^\s*volumeName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
            "kubernetes_persistent_volume",
        ),
        (
            "persistentvolumeclaim",
            r"(?im)^\s*persistentVolumeClaimName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.82,
            "volumesnapshot",
            "kubernetes_volume_snapshot_pvc_ref",
        ),
        (
            "ingressclass",
            r"(?im)^\s*ingressClassName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
            "kubernetes_ingress_class",
        ),
        (
            "runtimeclass",
            r"(?im)^\s*runtimeClassName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
            "kubernetes_runtime_class",
        ),
        (
            "priorityclass",
            r"(?im)^\s*priorityClassName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.78,
            "",
            "kubernetes_priority_class",
        ),
        (
            "",
            r"(?is)\bscaleTargetRef:\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+(?:-\s*)?kind:\s*([A-Za-z][A-Za-z0-9_.-]+)\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.84,
            "",
            "kubernetes_hpa_scale_target",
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
            "kubernetes_owner_reference",
        ),
        (
            "service",
            r"(?is)\bservice:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)",
            0.82,
            "",
            "kubernetes_ingress_service",
        ),
        (
            "service",
            r"(?im)^\s*serviceName:\s*([A-Za-z0-9_.-]+)\s*$",
            0.8,
            "",
            "kubernetes_ingress_service_name",
        ),
    ])
});

fn compile<const N: usize>(
    patterns: [(&'static str, &str, f64, &'static str, &'static str); N],
) -> Vec<Rule> {
    patterns
        .into_iter()
        .map(|(kind, pat, confidence, guard, evidence)| Rule {
            kind,
            expr: Regex::new(pat).expect("static pattern"),
            confidence,
            guard,
            evidence,
        })
        .collect()
}

// A list entry begins a new reference. As in the provider, only indented
// children belong to a named block and explicit kinds take precedence.
fn named_refs(content: &str, emit: &mut AddReference<'_>) {
    let lines = content.lines().collect::<Vec<_>>();
    let kinds = lines
        .iter()
        .filter_map(|s| pair(s))
        .filter(|(k, _)| k.eq_ignore_ascii_case("kind"))
        .map(|(_, v)| v.trim().to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let has = |names: &[&str]| names.iter().any(|&v| kinds.contains(v));
    for (i, &line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let key = trimmed.strip_prefix("- ").unwrap_or(trimmed);
        let Some((key, inline)) = pair(key) else {
            continue;
        };
        if trimmed.starts_with("- ") && key != "backendRefs" {
            continue;
        }
        let (default, confidence, evidence) = match key {
            "subjects" if has(&["rolebinding", "clusterrolebinding"]) => {
                ("", 0.82, "kubernetes_rbac_subject")
            }
            "roleRef" => ("", 0.82, "kubernetes_rbac_role_ref"),
            "dependsOn" if has(&["helmrelease"]) => {
                ("helmrelease", 0.82, "kubernetes_flux_depends_on")
            }
            "dependsOn" if has(&["kustomization"]) => {
                ("kustomization", 0.82, "kubernetes_flux_depends_on")
            }
            "providerConfigRef" => (
                "providerconfig",
                0.84,
                "kubernetes_crossplane_provider_config_ref",
            ),
            "compositionRef" => ("composition", 0.84, "kubernetes_crossplane_composition_ref"),
            "compositionRevisionRef" => (
                "compositionrevision",
                0.82,
                "kubernetes_crossplane_composition_revision_ref",
            ),
            "writeConnectionSecretToRef" => (
                "secret",
                0.82,
                "kubernetes_crossplane_connection_secret_ref",
            ),
            "resourceRef" | "resourceRefs" => ("", 0.82, "kubernetes_crossplane_resource_ref"),
            "backendRefs" => ("service", 0.82, "kubernetes_gateway_backend_ref"),
            "parentRefs" => ("gateway", 0.82, "kubernetes_gateway_parent_ref"),
            "dataSource" | "dataSourceRef" if has(&["persistentvolumeclaim"]) => {
                ("", 0.82, "kubernetes_pvc_data_source_ref")
            }
            "volumeSnapshotRef" if has(&["volumesnapshotcontent"]) => (
                "volumesnapshot",
                0.82,
                "kubernetes_volume_snapshot_content_ref",
            ),
            "targetRef" if has(&["verticalpodautoscaler"]) => {
                ("deployment", 0.84, "kubernetes_vpa_target_ref")
            }
            "targetRef" | "targetRefs"
                if content.contains("gateway.networking.k8s.io/")
                    && kinds.iter().any(|k| k.ends_with("policy")) =>
            {
                ("", 0.84, "kubernetes_gateway_policy_target_ref")
            }
            "certificateRefs" if has(&["gateway"]) => {
                ("secret", 0.84, "kubernetes_gateway_certificate_ref")
            }
            "secretStoreRef" if has(&["externalsecret", "clusterexternalsecret", "pushsecret"]) => {
                ("secretstore", 0.84, "kubernetes_external_secret_store_ref")
            }
            "issuerRef" if has(&["certificate", "certificaterequest"]) => {
                ("issuer", 0.84, "kubernetes_cert_manager_issuer_ref")
            }
            "authenticationRef" if has(&["scaledobject", "scaledjob"]) => (
                "triggerauthentication",
                0.84,
                "kubernetes_keda_authentication_ref",
            ),
            "pipelineRef" if has(&["pipelinerun", "taskrun", "pipeline"]) => {
                ("pipeline", 0.84, "kubernetes_tekton_pipeline_ref")
            }
            "taskRef" if has(&["pipelinerun", "taskrun", "pipeline"]) => {
                ("task", 0.82, "kubernetes_tekton_task_ref")
            }
            "service" if has(&["servicebinding"]) => {
                ("service", 0.84, "kubernetes_service_binding_service_ref")
            }
            "workload" if has(&["servicebinding"]) => (
                "deployment",
                0.84,
                "kubernetes_service_binding_workload_ref",
            ),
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
                ("", 0.84, "kubernetes_flux_source_ref")
            }
            "chartRef" if has(&["helmrelease"]) => ("helmchart", 0.84, "kubernetes_flux_chart_ref"),
            "valuesFrom" if has(&["helmrelease"]) => ("", 0.82, "kubernetes_flux_values_from"),
            "subscriber" if has(&["subscription"]) => (
                "service",
                0.82,
                "kubernetes_knative_subscription_subscriber_ref",
            ),
            "reply" if has(&["subscription"]) => {
                ("service", 0.82, "kubernetes_knative_subscription_reply_ref")
            }
            "channel" if has(&["subscription"]) => {
                ("", 0.84, "kubernetes_knative_subscription_channel_ref")
            }
            "ref" if has(&["trigger"]) => ("service", 0.82, "kubernetes_knative_subscriber_ref"),
            _ => continue,
        };
        let mut flush = |kind: &str, name: &str, namespace: &str| {
            if key == "subjects" && !kind.eq_ignore_ascii_case("serviceaccount") {
                return;
            }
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
            emit(kind, name, namespace, confidence, evidence);
        };
        let (mut kind, mut name, mut namespace) = ("", "", "");
        let body = lines[i + 1..]
            .iter()
            .copied()
            .filter(|l| !ignored(l))
            .take_while(|l| {
                indent(l) > indent(line)
                    || (indent(l) == indent(line) && l.trim_start().starts_with("- "))
            });
        for l in std::iter::once(inline).chain(body) {
            let mut trimmed = l.trim();
            if let Some(t) = trimmed.strip_prefix("- ") {
                flush(kind, name, namespace);
                (kind, name, namespace) = ("", "", "");
                trimmed = t.trim();
            }
            let fields = trimmed.trim_matches(['{', '}']);
            for field in fields.split(',') {
                match pair(field) {
                    Some(("name", v)) => name = clean(v),
                    Some(("kind", v)) => kind = clean(v),
                    Some(("namespace", v)) => namespace = clean(v),
                    _ => (),
                }
            }
        }
        flush(kind, name, namespace);
    }
}
type References = BTreeMap<(String, String, String), (f64, &'static str)>;
type AddReference<'a> = dyn FnMut(&str, &str, &str, f64, &'static str) + 'a;

fn references(content: &str) -> References {
    let mut refs = References::new();
    let mut add =
        |kind: &str, name: &str, namespace: &str, confidence: f64, evidence: &'static str| {
            let name = clean(name);
            if !name.is_empty() {
                let kind = kind.to_lowercase();
                let scope = if namespaced(&kind) { namespace } else { "" };
                refs.entry((kind, name.into(), scope.into()))
                    .or_insert((confidence, evidence));
            }
        };
    let scan = |rules: &[Rule], add: &mut AddReference<'_>| {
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
                    add(&m[1], &m[2], "", rule.confidence, rule.evidence)
                } else {
                    add(rule.kind, &m[1], "", rule.confidence, rule.evidence)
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
fn first<'a>(symbols: &'a [Symbol], names: &[&str]) -> Option<&'a Symbol> {
    names
        .iter()
        .find_map(|n| symbols.iter().find(|s| s.name.eq_ignore_ascii_case(n)))
        .or_else(|| symbols.first())
}
fn kustomize(file: &File, emit: &mut dyn FnMut(Relation)) {
    let Some(source) = first(&file.symbols, &["resources", "patches", "components"]) else {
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
            "kustomize_file_reference",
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
    evidence: Evidence,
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
        evidence: vec![evidence],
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
// An omitted namespace may be set later by kubectl or Kustomize.
// Explicit monitor selectors override the default of the monitor's namespace.
enum Namespaces<'a> {
    Same(&'a str),
    Any,
    Named(Vec<&'a str>),
}

impl<'a> Namespaces<'a> {
    fn matches(&self, target: &str) -> bool {
        target.is_empty()
            || match self {
                Self::Same(source) => source.is_empty() || *source == target,
                Self::Any => true,
                Self::Named(names) => names.contains(&target),
            }
    }

    fn for_selector(kind: &str, namespace: &'a str, src: &'a str) -> Self {
        let fallback = Self::Same(namespace);
        if !matches!(kind, "servicemonitor" | "podmonitor") || !src.contains("namespaceSelector") {
            return fallback;
        }
        let lines: Vec<_> = src.lines().collect();
        let Some(selector) = blocks(&lines, 0, lines.len(), 0)
            .iter()
            .find(|b| b.key == "spec")
            .and_then(|spec| {
                children(&lines, spec)
                    .into_iter()
                    .find(|b| b.key == "namespaceSelector")
            })
        else {
            return fallback;
        };
        let mut names = vec![];
        let mut read_names = false;
        // A flow mapping can put both keys on one line. Split outside
        // quoted scalars and sequences so matchNames stays intact.
        let mut rest = selector.value.trim_matches(['{', '}']);
        let fields = std::iter::from_fn(|| {
            if rest.is_empty() {
                return None;
            }
            let end = separator(rest, b',').unwrap_or(rest.len());
            let field = &rest[..end];
            rest = rest.get(end + 1..).unwrap_or_default();
            Some(field)
        });
        let source = fields.chain(lines[selector.start + 1..selector.end].iter().copied());
        for line in source {
            let line = line[..separator(line, b'#').unwrap_or(line.len())].trim();
            if read_names {
                if let Some(name) = line.strip_prefix("- ") {
                    names.push(unquote(name));
                    continue;
                }
            }
            match pair(line) {
                Some(("any", "true")) => return Self::Any,
                Some(("matchNames", value)) => {
                    read_names = value.is_empty();
                    names.extend(
                        value
                            .trim_matches(['[', ']'])
                            .split(',')
                            .map(unquote)
                            .filter(|n| !n.is_empty()),
                    );
                }
                Some(_) => read_names = false,
                None => (),
            }
        }
        if names.is_empty() {
            fallback
        } else {
            Self::Named(names)
        }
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

fn selector_evidence(source: &Symbol, target: &Symbol, expression: bool) -> Evidence {
    let (kind, from) = source
        .qualified_name
        .split_once('.')
        .unwrap_or(("", &source.qualified_name));
    let (_, to) = target
        .qualified_name
        .split_once('.')
        .unwrap_or(("", &target.qualified_name));
    let kind = match kind.to_ascii_lowercase().as_str() {
        "poddisruptionbudget" => "pdb",
        "networkpolicy" => "network_policy",
        "servicemonitor" => "service_monitor",
        "podmonitor" => "pod_monitor",
        _ => "service",
    };
    let suffix = if expression {
        "match_expression_selector"
    } else {
        "selector"
    };
    Evidence::symbol(
        &format!("kubernetes_{kind}_{suffix}"),
        source,
        &format!("{from} -> {to}"),
    )
}
fn dockerfile(file: &File, emit: &mut dyn FnMut(Relation)) {
    static COPY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?im)^\s*COPY\s+(?:--[^\s=]+(?:=\S+)?\s+)*--from=([A-Za-z0-9_.-]+)\b")
            .expect("static pattern")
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
                if source.id != target.id && seen.insert(name.clone()) {
                    emit(local(
                        source,
                        target,
                        "file",
                        0.9,
                        "Dockerfile stage copies artifacts from another stage",
                        Evidence::symbol("dockerfile_copy_from", source, &name),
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
    workflows::resolve(&files, emit);
    let docs = files
        .iter()
        .filter(|f| f.language == "YAML")
        .map(|f| (*f, String::from_utf8_lossy(&f.content)))
        .collect::<Vec<_>>();
    let mut resources = HashMap::new();
    let mut named = Vec::new();
    let mut workloads = Vec::new();
    let mut selectors = Vec::new();
    let mut expressions = Vec::new();
    for (file, text) in &docs {
        for (symbols, src) in
            scoped_documents(file, text).filter(|(_, doc)| manifest(&file.path, doc))
        {
            let metadata = map_at(src, &["metadata"]);
            let namespace = metadata.get("namespace").copied().unwrap_or("");
            let mut deps = references(src);
            if !namespace.is_empty() {
                deps.insert(
                    ("namespace".into(), namespace.into(), String::new()),
                    (0.84, "kubernetes_metadata_namespace"),
                );
            }
            if let Some(source) = first(symbols, &["spec", "template", "metadata"]) {
                for ((kind, name, explicit), &(confidence, evidence)) in &deps {
                    let namespace = if explicit.is_empty() {
                        namespace
                    } else {
                        explicit
                    };
                    for prefix in ["", namespace].into_iter().take(
                        if !namespace.is_empty() && namespaced(kind) {
                            2
                        } else {
                            1
                        },
                    ) {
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
                            evidence,
                            true,
                        ));
                    }
                }
            }
            for symbol in symbols.iter().filter(|s| s.kind == "resource") {
                let Some((kind, name)) = symbol.qualified_name.split_once('.') else {
                    continue;
                };
                let kind = kind.trim().to_lowercase();
                let scope = if namespaced(&kind) { namespace } else { "" };
                resources
                    .entry((kind.clone(), clean(name)))
                    .or_insert_with(HashMap::new)
                    .entry(scope)
                    .and_modify(|target| *target = None)
                    .or_insert(Some(symbol));
                // A selector value holding a template expression is unknown
                // until rendered, so the whole selector matches nothing: its
                // literal matchLabels alone would match too much.
                match controllers::Selector::parse(&kind, src) {
                    Some(sel) if sel.templated() => (),
                    Some(sel) => expressions.push((
                        symbol,
                        Namespaces::for_selector(&kind, namespace, src),
                        kind == "servicemonitor",
                        sel,
                    )),
                    None => match selector(&kind, src) {
                        Some((labels, ..)) if labels.values().any(|v| templated(v)) => (),
                        Some(sel) => selectors.push((
                            symbol,
                            Namespaces::for_selector(&kind, namespace, src),
                            kind == "servicemonitor",
                            sel,
                        )),
                        None => (),
                    },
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
                        workloads.push((symbol, namespace, kind == "service", map));
                    }
                }
            }
            named.push((symbols, namespace, deps));
        }
    }
    for (symbols, namespace, deps) in named {
        for source in symbols
            .iter()
            .filter(|s| s.kind == "resource" && s.qualified_name.contains('.'))
        {
            for (key, (confidence, evidence)) in &deps {
                let scope = if !namespaced(&key.0) {
                    ""
                } else if key.2.is_empty() {
                    namespace
                } else {
                    key.2.as_str()
                };
                let Some(candidates) = resources.get(&(key.0.clone(), key.1.as_str())) else {
                    continue;
                };
                // Prefer a literal match. An unknown source namespace can only
                // resolve a named dependency if the target is unambiguous.
                let target = if scope.is_empty() && namespaced(&key.0) {
                    if candidates.len() != 1 {
                        continue;
                    }
                    candidates.values().next()
                } else {
                    candidates.get(scope).or_else(|| candidates.get(""))
                };
                if let Some(target) = target.copied().flatten().filter(|t| t.id != source.id) {
                    emit(local(
                        source,
                        target,
                        "workspace",
                        (confidence + 0.08).min(0.9),
                        "Kubernetes resource reference resolved to local resource manifest",
                        Evidence::symbol(evidence, source, &format!("{}/{}", key.0, key.1)),
                    ));
                }
            }
        }
    }
    for (source, namespace, service, (sel, confidence, reason)) in selectors {
        for (target, target_namespace, is_service, labels) in &workloads {
            if namespace.matches(target_namespace)
                && service == *is_service
                && target.id != source.id
                && sel.iter().all(|(k, v)| labels.get(k) == Some(v))
            {
                emit(local(
                    source,
                    target,
                    "file",
                    confidence,
                    reason,
                    selector_evidence(source, target, false),
                ));
            }
        }
    }
    for (source, namespace, service, selector) in expressions {
        for (target, target_namespace, is_service, labels) in &workloads {
            if namespace.matches(target_namespace)
                && service == *is_service
                && target.id != source.id
                && selector.matches(labels)
            {
                emit(local(
                    source,
                    target,
                    "file",
                    selector.confidence,
                    selector.reason,
                    selector_evidence(source, target, true),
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
        assert_eq!(
            refs[&("pod".into(), "example".into(), String::new())],
            (0.82, "kubernetes_pvc_data_source_ref")
        );
    }
    #[test]
    fn istio_service_references_include_the_dns_namespace() {
        for host in [
            "api.backend.svc.cluster.local",
            "api.backend.svc",
            "api.backend.svc.custom.",
        ] {
            for body in [
                format!("kind: DestinationRule\nspec:\n  host: {host}\n"),
                format!("kind: VirtualService\nspec:\n  destination:\n    host: {host}\n"),
            ] {
                let refs = references(&body);
                assert!(
                    refs.contains_key(&("service".into(), "api".into(), "backend".into())),
                    "{body}: {refs:?}"
                );
                assert!(!refs.keys().any(|k| k.1 == "api" && k.2.is_empty()));
            }
        }
        for host in ["*.backend.svc.cluster.local", "api.example.org"] {
            let refs = references(&format!("kind: DestinationRule\nspec:\n  host: {host}\n"));
            assert!(!refs.keys().any(|k| k.0 == "service"));
        }
    }

    #[test]
    fn scoped_references_keep_first_evidence_per_namespace() {
        let refs = references(
            "kind: VirtualService\nspec:\n  backendRefs:\n    - name: api\n      namespace: blue\n  route:\n    - destination:\n        host: api.blue.svc\n    - destination:\n        host: api.red.svc\n",
        );
        assert_eq!(refs.len(), 2);
        assert_eq!(
            refs[&("service".into(), "api".into(), "blue".into())],
            (0.82, "kubernetes_gateway_backend_ref")
        );
        assert_eq!(
            refs[&("service".into(), "api".into(), "red".into())],
            (0.80, "kubernetes_istio_destination_host")
        );
    }

    #[test]
    fn explicit_istio_gateway_namespaces_survive_reference_collection() {
        let deps = references("kind: VirtualService\nmetadata:\n  namespace: app\nspec:\n  gateways:\n    - infra/edge\n    - local\n    - mesh\n");
        assert!(
            deps.contains_key(&("gateway".into(), "edge".into(), "infra".into())),
            "{deps:?}"
        );
        assert!(deps.contains_key(&("gateway".into(), "local".into(), "".into())));
        assert!(!deps
            .keys()
            .any(|k| k.1 == "mesh" || (k.1 == "edge" && k.2.is_empty())));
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
