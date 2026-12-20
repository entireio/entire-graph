// Placement is a property of the constructed router, including uses that
// follow its registrations. Collect evidence before emitting any edges.
use super::*;

type Binding<'a> = (&'a str, &'a str); // function and local name

#[derive(Default)]
pub(super) struct Placements<'a> {
    pub served: HashSet<Binding<'a>>,
    pub hidden: HashSet<Binding<'a>>,
    mounts: HashMap<Binding<'a>, (Binding<'a>, String)>,
}

impl<'a> Placements<'a> {
    pub fn mounted_path(&self, mut binding: Binding<'a>) -> Option<String> {
        let mut path = String::new();
        let mut seen = HashSet::new();
        while let Some((parent, prefix)) = self.mounts.get(&binding) {
            if !seen.insert(binding)
                || self.hidden.contains(&binding)
                || prefix.len() + path.len() > 2048
            {
                return None;
            }
            path = crate::edges::routes::join(prefix, &path);
            binding = *parent;
        }
        (!self.hidden.contains(&binding)).then_some(path)
    }

    pub fn collect(
        root: Node,
        src: &'a str,
        values: &mut Option<crate::edges::routes::Values>,
    ) -> Self {
        let mut result = Self::default();
        if !src.contains(".Mount") && !src.contains("ServeMux") && !src.contains("StripPrefix") {
            return result;
        }
        let text = |n: Node| &src[n.start()..n.end()];
        let mut parameters = HashMap::new();
        let functions = root.children();
        for f in &functions {
            if f.ty() != b"function_declaration" {
                continue;
            }
            let (Some(name), Some(params)) = (f.field(b"name"), f.field(b"parameters")) else {
                continue;
            };
            let mut slot = 0;
            for param in params
                .children()
                .into_iter()
                .filter(|n| n.ty() == b"parameter_declaration")
            {
                if let Some(t) = param.field(b"type") {
                    let names = param
                        .children()
                        .into_iter()
                        .filter(|n| n.ty() == b"identifier" && n.start() < t.start())
                        .collect::<Vec<_>>();
                    if text(t).ends_with("http.ServeMux") {
                        for (i, p) in names.iter().enumerate() {
                            parameters.insert((text(name), slot + i), text(*p));
                        }
                    }
                    slot += names.len().max(1);
                }
            }
        }
        let mut forwarded: HashMap<Binding, Vec<Binding>> = HashMap::new();
        let mut sources = HashMap::new();
        for f in functions {
            if !matches!(f.ty(), b"function_declaration" | b"method_declaration") {
                continue;
            }
            let Some(name) = f.field(b"name").map(text) else {
                continue;
            };
            let mut stack = vec![f];
            while let Some(n) = stack.pop() {
                stack.extend(n.children());
                if n.ty() != b"call_expression" {
                    continue;
                }
                let (Some(fun), Some(args)) =
                    (n.field(b"function").map(text), n.field(b"arguments"))
                else {
                    continue;
                };
                let args = args
                    .children()
                    .into_iter()
                    .filter(|n| n.ty() != b"comment")
                    .collect::<Vec<_>>();
                let Some(&target) = args.last() else { continue };
                let key = (name, text(target));
                if fun == "http.StripPrefix" {
                    result.hidden.insert(key);
                } else if matches!(
                    fun,
                    "http.ListenAndServe"
                        | "http.ListenAndServeTLS"
                        | "http.Serve"
                        | "httptest.NewServer"
                        | "httptest.NewTLSServer"
                        | "httptest.NewUnstartedServer"
                ) {
                    result.served.insert(key);
                } else if let Some(parent) = fun.strip_suffix(".Mount").filter(|_| args.len() == 2)
                {
                    if target.ty() == b"identifier" {
                        let prefix =
                            expression(text(args[0]), values.get_or_insert_with(|| constants(src)));
                        if let Some(prefix) = prefix.filter(|v| v.starts_with('/')) {
                            let mount = ((name, parent), prefix);
                            if result
                                .mounts
                                .insert(key, mount.clone())
                                .is_some_and(|prev| prev != mount)
                            {
                                result.hidden.insert(key);
                            }
                        } else {
                            result.hidden.insert(key);
                        }
                    } else {
                        // A wrapper may add an unknown prefix or select a
                        // different router. Never invent a bare child path.
                        result.hide_wrapped(target, src, name);
                    }
                } else if !parameters.is_empty() {
                    for (i, arg) in args.into_iter().enumerate() {
                        let Some(&param) = parameters.get(&(fun, i)) else {
                            continue;
                        };
                        let dest = (fun, param);
                        let from = (name, text(arg));
                        if arg.ty() != b"identifier"
                            || sources.insert(dest, from).is_some_and(|prev| prev != from)
                        {
                            result.hidden.insert(dest);
                        }
                        forwarded.entry(from).or_default().push(dest);
                    }
                }
            }
        }
        // Parameters with no visible caller have no constructor escape.
        for ((fun, _), param) in parameters {
            if !sources.contains_key(&(fun, param)) {
                result.served.insert((fun, param));
            }
        }
        // Propagate the known placement, including suppression, to a fixed
        // point. Each binding is enqueued at most once per pass even in cycles.
        for set in [&mut result.served, &mut result.hidden] {
            let mut todo = set.iter().copied().collect::<Vec<_>>();
            while let Some(from) = todo.pop() {
                if let Some(next) = forwarded.get(&from) {
                    todo.extend(next.iter().copied().filter(|b| set.insert(*b)));
                }
            }
        }
        result
    }

    fn hide_wrapped(&mut self, target: Node, src: &'a str, name: &'a str) {
        let mut stack = vec![(target, target.end())];
        let mut locals = Vec::new();
        while let Some((n, mut end)) = stack.pop() {
            if matches!(n.ty(), b"func_literal" | b"block") {
                end = n.end();
            }
            if matches!(n.ty(), b"parameter_declaration" | b"short_var_declaration") {
                if let Some(binding) = n.field(b"name").or_else(|| n.field(b"left")) {
                    locals.push((&src[binding.start()..binding.end()], end));
                }
            } else if n.ty() == b"identifier" {
                let key = &src[n.start()..n.end()];
                if !locals
                    .iter()
                    .any(|&(local, until)| local == key && n.start() < until)
                {
                    self.hidden.insert((name, key));
                }
            }
            stack.extend(n.children().into_iter().rev().map(|child| (child, end)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn resolve_source(content: String) -> (Registered, Vec<Relation>) {
        let mut f = File {
            path: "routes.go".into(),
            language: "Go".into(),
            content: content.into_bytes(),
            ..Default::default()
        };
        f.symbols = crate::symbols::records("local/unit", &f, crate::parse(&f).entities);
        let mut rows = vec![];
        let reg = resolve(
            &Inventory {
                files: vec![f],
                ..Default::default()
            },
            &mut |r| rows.push(r),
        );
        (reg, rows)
    }

    #[test]
    fn chi_mount_uses_only_visible_direct_prefixes() {
        for target in ["api", "wrap(api)", "api.With(auth)"] {
            let (reg, rows) = resolve_source(format!(
                r#"package example
import "github.com/go-chi/chi/v5"
func handler() {{}}
func register() {{
 root := chi.NewRouter()
 api := chi.NewRouter()
 api.Get("/child", handler)
 root.Mount("/api", {target})
 root.Get("/healthy", handler)
}}"#
            ));
            assert!(reg.failures.is_empty());
            let mut paths = rows.iter().map(|r| r.to_id.as_str());
            if target == "api" {
                assert_eq!(paths.next(), Some("external:route:/api/child"));
            }
            assert_eq!(paths.next(), Some("external:route:/healthy"));
            assert_eq!(paths.next(), None);
        }
    }

    #[test]
    fn forwarding_preserves_served_or_opaque_placement() {
        let source = r#"package example
import "net/http"
func handler(w http.ResponseWriter, r *http.Request) {}
func register(mux *http.ServeMux) { mux.HandleFunc("/child", handler) }
func forward(m *http.ServeMux) { register(m) }
func serve() { root := http.NewServeMux(); forward(root); "#;
        let (reg, rows) =
            resolve_source(format!(r#"{source}http.ListenAndServe(":8080",root) }}"#));
        assert!(reg.failures.is_empty());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].warning_codes.is_empty());
        let (_, rows) = resolve_source(format!(
            r#"{source}http.Handle("/", http.StripPrefix("/api",root)) }}"#
        ));
        assert!(!rows.iter().any(|r| r.to_id == "external:route:/child"));
    }

    #[test]
    fn malformed_file_masks_unsafe_routes_and_reports_failure() {
        let source = r#"package example
import "net/http"
func handler(w http.ResponseWriter, r *http.Request) {}
func register(mux *http.ServeMux) {
 mux.HandleFunc("/child", handler)
 mux.HandleFunc("/inline", func() {})
 g := e.Group("/api")
 g.GET("/group",handler)
}
func bad(
"#;
        let (reg, rows) = resolve_source(source.to_owned());
        assert_eq!(reg.masks["routes.go"], [(0, source.len())]);
        assert_eq!(reg.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/child");
    }
}
