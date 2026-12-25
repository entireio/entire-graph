//! Additional controller references, and the expression form of a label selector.
use super::*;

// Kubernetes service DNS names may use a custom cluster suffix. Never
// bind an arbitrary external host to its first label.
fn istio_service(host: &str) -> Option<(&str, &str)> {
    let host = clean(host);
    if host.contains('*') {
        return None;
    }
    let mut labels = host.trim_end_matches('.').split('.');
    let service = labels.next()?;
    match (labels.next(), labels.next()) {
        (None, None) => Some((service, "")),
        (Some(ns), Some("svc")) if !ns.is_empty() => Some((service, ns)),
        _ => None,
    }
}

pub(super) fn references(src: &str, add: &mut AddReference<'_>) {
    let lines = src.lines().collect::<Vec<_>>();
    let top = map_at(src, &[]);
    let kind = top.get("kind").copied().unwrap_or("");
    let api = top.get("apiVersion").copied().unwrap_or("");
    for path in [
        &["metadata", "annotations"][..],
        &["spec", "template", "metadata", "annotations"],
        &[
            "spec",
            "jobTemplate",
            "spec",
            "template",
            "metadata",
            "annotations",
        ],
    ] {
        for (key, names) in map_at(src, path) {
            let target = match key {
                "configmap.reloader.stakater.com/reload" => "configmap",
                "secret.reloader.stakater.com/reload" => "secret",
                _ => continue,
            };
            for name in names.split([',', ';', '\n']) {
                add(
                    target,
                    name,
                    "",
                    0.82,
                    if target == "configmap" {
                        "kubernetes_reloader_configmap_ref"
                    } else {
                        "kubernetes_reloader_secret_ref"
                    },
                )
            }
        }
    }
    if kind == "SealedSecret" {
        let template = map_at(src, &["spec", "template", "metadata"]);
        let meta = map_at(src, &["metadata"]);
        if let Some(name) = template.get("name").or_else(|| meta.get("name")) {
            add(
                "secret",
                name,
                "",
                0.84,
                if template.contains_key("name") {
                    "kubernetes_sealed_secret_template"
                } else {
                    "kubernetes_sealed_secret_name"
                },
            )
        }
    }
    for (i, &line) in lines.iter().enumerate() {
        let text = line.trim_start();
        let Some((key, value)) = pair(text.strip_prefix("- ").unwrap_or(text)) else {
            continue;
        };
        let children = || {
            lines[i + 1..]
                .iter()
                .filter(|l| !ignored(l))
                .take_while(|l| indent(l) > indent(line))
                .filter_map(|l| pair(l))
        };
        let nested = |name: &str| children().find_map(|(k, v)| (k == name).then_some(v));
        let cluster = || nested("clusterScope") == Some("true");
        if kind == "VirtualService" && key == "gateways" {
            for item in lines[i + 1..]
                .iter()
                .filter(|l| !ignored(l))
                .take_while(|l| indent(l) > indent(line))
            {
                if let Some(name) = item.trim().strip_prefix("- ") {
                    let name = clean(name);
                    if !name.eq_ignore_ascii_case("mesh") {
                        let (namespace, gateway) = name.split_once('/').unwrap_or(("", name));
                        add(
                            "gateway",
                            gateway,
                            namespace,
                            0.78,
                            "kubernetes_istio_gateway_ref",
                        );
                    }
                }
            }
        }
        if matches!(kind, "VirtualService" | "DestinationRule") && key == "destination" {
            if let Some((service, namespace)) = nested("host").and_then(istio_service) {
                add(
                    "service",
                    service,
                    namespace,
                    0.80,
                    "kubernetes_istio_destination_host",
                );
            }
        }
        if kind == "DestinationRule" && key == "host" {
            if let Some((service, namespace)) = istio_service(value) {
                add("service", service, namespace, 0.78, "kubernetes_istio_host");
            }
        }
        let target = match (kind, key) {
            ("ScaledObject", "scaleTargetRef") if nested("kind").is_none() => (
                "deployment",
                nested("name").unwrap_or(""),
                0.8,
                "kubernetes_keda_scale_target",
            ),
            ("Rollout" | "AnalysisRun" | "Experiment", "templateName")
                if api.starts_with("argoproj.io/") =>
            {
                (
                    if cluster() {
                        "clusteranalysistemplate"
                    } else {
                        "analysistemplate"
                    },
                    value,
                    0.84,
                    "kubernetes_argo_rollouts_analysis_template_ref",
                )
            }
            (
                "Workflow" | "CronWorkflow" | "WorkflowTemplate",
                "workflowTemplateRef" | "templateRef",
            ) => (
                if cluster() {
                    "clusterworkflowtemplate"
                } else {
                    "workflowtemplate"
                },
                nested("name").unwrap_or(""),
                if key == "templateRef" { 0.8 } else { 0.84 },
                if key == "templateRef" {
                    "kubernetes_argo_template_ref"
                } else {
                    "kubernetes_argo_workflow_template_ref"
                },
            ),
            ("Application" | "ApplicationSet", "project") if api.starts_with("argoproj.io/") => {
                ("appproject", value, 0.82, "kubernetes_argocd_project_ref")
            }
            ("Sensor" | "EventSource", "eventBusName") if api.starts_with("argoproj.io/") => (
                "eventbus",
                value,
                0.82,
                "kubernetes_argo_events_event_bus_ref",
            ),
            ("Sensor", "eventSourceName") if api.starts_with("argoproj.io/") => (
                "eventsource",
                value,
                0.84,
                "kubernetes_argo_events_event_source_ref",
            ),
            ("Trigger", "broker") if api.starts_with("eventing.knative.dev/") => {
                ("broker", value, 0.82, "kubernetes_knative_broker_ref")
            }
            ("Route" | "Service", "configurationName")
                if api.starts_with("serving.knative.dev/") =>
            {
                (
                    "configuration",
                    value,
                    0.82,
                    "kubernetes_knative_traffic_configuration_ref",
                )
            }
            ("Route" | "Service", "revisionName") if api.starts_with("serving.knative.dev/") => (
                "revision",
                value,
                0.82,
                "kubernetes_knative_traffic_revision_ref",
            ),
            ("ExternalSecret" | "ClusterExternalSecret", "target") => (
                "secret",
                nested("name").unwrap_or(""),
                0.82,
                "kubernetes_external_secret_target",
            ),
            ("Issuer" | "ClusterIssuer", _) if key.ends_with("SecretRef") => (
                "secret",
                nested("name").unwrap_or(""),
                0.82,
                "kubernetes_cert_manager_issuer_secret_ref",
            ),
            (
                "ServiceMonitor" | "PodMonitor" | "Probe" | "ScrapeConfig",
                "keySecret" | "bearerTokenSecret" | "username" | "password" | "clientSecret"
                | "credentials",
            ) if api.starts_with("monitoring.coreos.com/") => (
                "secret",
                nested("name").unwrap_or(""),
                0.82,
                "kubernetes_prometheus_monitor_secret_ref",
            ),
            _ => continue,
        };
        add(target.0, target.1, "", target.2, target.3);
    }
}

#[derive(Default)]
struct Expression<'a> {
    key: &'a str,
    operator: &'a str,
    values: Vec<&'a str>,
}
impl Expression<'_> {
    fn matches(&self, labels: &Labels) -> bool {
        let found = labels.get(self.key);
        match self.operator.to_ascii_lowercase().as_str() {
            "in" => found.is_some_and(|v| self.values.contains(v)),
            // A templated label value is unknown until rendered.
            "notin" => found.is_none_or(|v| !templated(v) && !self.values.contains(v)),
            "exists" => found.is_some(),
            "doesnotexist" => found.is_none(),
            _ => false,
        }
    }
}

pub(super) struct Selector<'a> {
    labels: Labels<'a>,
    tests: Vec<Expression<'a>>,
    pub confidence: f64,
    pub reason: &'static str,
}

impl<'a> Selector<'a> {
    /// Whether a label or expression value holds a template expression.
    pub fn templated(&self) -> bool {
        self.labels.values().any(|v| templated(v))
            || self
                .tests
                .iter()
                .any(|t| t.values.iter().any(|v| templated(v)))
    }

    pub fn matches(&self, labels: &Labels) -> bool {
        self.labels.iter().all(|(k, v)| labels.get(k) == Some(v))
            && self.tests.iter().all(|t| t.matches(labels))
    }

    pub fn parse(kind: &str, src: &'a str) -> Option<Self> {
        if !src.contains("matchExpressions:") {
            return None;
        }
        let (confidence, reason) = match kind {
            "networkpolicy" => (
                0.8,
                "Kubernetes NetworkPolicy podSelector matchExpressions matches workload labels",
            ),
            "poddisruptionbudget" => (
                0.82,
                "Kubernetes PodDisruptionBudget matchExpressions selector matches workload labels",
            ),
            "servicemonitor" => (
                0.78,
                "Kubernetes ServiceMonitor matchExpressions selector matches Service labels",
            ),
            "podmonitor" => (
                0.78,
                "Kubernetes PodMonitor matchExpressions selector matches workload labels",
            ),
            _ => return None,
        };
        let parent = if kind == "networkpolicy" {
            "podSelector"
        } else {
            "selector"
        };
        let mut stack = Vec::<(usize, &str)>::new();
        let mut tests = Vec::<Expression>::new();
        for line in src.lines().filter(|s| !ignored(s)) {
            let depth = indent(line);
            while stack.last().is_some_and(|s| s.0 >= depth) {
                stack.pop();
            }
            if stack
                .iter()
                .map(|s| s.1)
                .eq(["spec", parent, "matchExpressions"])
            {
                let text = line.trim();
                if let Some(key) = text.strip_prefix("- key:") {
                    tests.push(Expression {
                        key: clean(key),
                        ..Default::default()
                    });
                } else if let Some(test) = tests.last_mut() {
                    if let Some(op) = text.strip_prefix("operator:") {
                        test.operator = clean(op)
                    }
                    if let Some(v) = text.strip_prefix("values:") {
                        if let Some(list) =
                            v.trim().strip_prefix('[').and_then(|v| v.strip_suffix(']'))
                        {
                            test.values
                                .extend(list.split(',').map(clean).filter(|v| !v.is_empty()));
                        }
                    }
                    if let Some(item) = text.strip_prefix("- ") {
                        test.values.push(clean(item))
                    }
                }
            } else if let Some((key, _)) = pair(line) {
                stack.push((depth, key))
            }
        }
        tests.retain(|e| !e.key.is_empty() && !e.operator.is_empty());
        (!tests.is_empty()).then(|| Self {
            labels: map_at(src, &["spec", parent, "matchLabels"]),
            tests,
            confidence,
            reason,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expressions_and_labels_are_conjunctive() {
        let src = "spec:\n  selector:\n    matchLabels:\n      tier: web\n    matchExpressions:\n      - key: deploy\n        operator: In\n        values: [blue, green]\n      - key: canary\n        operator: DoesNotExist\n";
        let selector = Selector::parse("poddisruptionbudget", src).unwrap();
        let mut labels = Labels::from([("tier", "web"), ("deploy", "green")]);
        assert!(selector.matches(&labels));
        labels.insert("canary", "yes");
        assert!(!selector.matches(&labels));
        labels.remove("canary");
        labels.insert("tier", "backend");
        assert!(!selector.matches(&labels));
    }
    #[test]
    fn reloader_annotations_and_secret_names_survive_quotes() {
        let mut refs = vec![];
        references("metadata:\n  annotations:\n    secret.reloader.stakater.com/reload: 'api; token,other'\n", &mut |k,v,_,_,_|refs.push((k.to_owned(),clean(v).to_owned())));
        assert_eq!(
            refs,
            [
                ("secret".into(), "api".into()),
                ("secret".into(), "token".into()),
                ("secret".into(), "other".into())
            ]
        );
    }
}
