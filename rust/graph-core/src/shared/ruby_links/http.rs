//! Ruby fetch also reads environment variables, hashes and caches.
//! Check the receiver of this call before considering its first argument.
use super::{literals::plain, HashMap, Node};

#[derive(Default)]
pub(super) struct Bindings {
    scopes: Vec<Scope>,
    // Visit the entire right side with the incoming bindings.
    pending: Vec<Assignment>,
    sessions: std::collections::HashSet<usize>,
}

struct Assignment {
    end: usize,
    targets: Vec<(String, Value)>,
}

struct Scope {
    end: usize,
    block: bool,
    values: HashMap<String, Value>,
}

#[derive(Clone, PartialEq)]
enum Value {
    Client,
    Text(String),
    Unknown,
}

fn client_name(name: &str) -> bool {
    let name = name.trim_start_matches('@');
    matches!(
        name,
        "client"
            | "http"
            | "http_client"
            | "api_client"
            | "HTTP"
            | "Net::HTTP"
            | "Faraday"
            | "HTTParty"
            | "RestClient"
            | "Excon"
            | "Typhoeus"
            | "HttpClient"
            | "HTTPClient"
            | "ApiClient"
            | "APIClient"
            | "WebClient"
    ) || name.ends_with("HttpClient")
        || name.ends_with("HTTPClient")
        || name.ends_with("ApiClient")
}

fn session(n: Node, src: &[u8]) -> bool {
    n.field(b"method").is_some_and(|m| m.text(src) == b"start")
        && n.field(b"receiver")
            .is_some_and(|r| matches!(r.text(src), b"Net::HTTP" | b"::Net::HTTP"))
}

impl Bindings {
    fn expire(&mut self, at: usize) {
        while self.scopes.last().is_some_and(|s| s.end <= at) {
            self.scopes.pop();
        }
    }

    fn assign(&mut self, name: String, value: Value) {
        // Block parameters and explicit block locals shadow captured names.
        // A block may run zero times, so a changed capture is no longer
        // known after it ends.
        let mut captured = false;
        for scope in self.scopes.iter_mut().rev() {
            if let Some(old) = scope.values.get_mut(&name) {
                if captured && *old != value {
                    *old = Value::Unknown;
                }
                break;
            }
            if !scope.block {
                break;
            }
            captured = true;
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.values.insert(name, value);
        }
    }

    pub(super) fn enter(&mut self, n: Node, src: &[u8]) {
        while self.pending.last().is_some_and(|a| a.end <= n.start()) {
            if let Some(assignment) = self.pending.pop() {
                self.expire(assignment.end.saturating_sub(1));
                for (name, value) in assignment.targets {
                    self.assign(name, value);
                }
            }
        }
        self.expire(n.start());
        match n.ty() {
            b"call" if session(n, src) => {
                if let Some(block) = n.field(b"block") {
                    self.sessions.insert(block.start());
                }
            }
            b"method" | b"singleton_method" | b"class" | b"module" | b"program" | b"block"
            | b"do_block" | b"lambda" => {
                let block = matches!(n.ty(), b"block" | b"do_block" | b"lambda");
                let yields_client = self.sessions.remove(&n.start());
                let mut values = HashMap::new();
                if let Some(params) = n.field(b"parameters") {
                    for (i, p) in params.children().into_iter().enumerate() {
                        if p.ty() == b"identifier" {
                            let name = p.text_str(src);
                            let client = if block {
                                yields_client && i == 0
                            } else {
                                client_name(name)
                            };
                            values.insert(
                                name.to_owned(),
                                if client {
                                    Value::Client
                                } else {
                                    Value::Unknown
                                },
                            );
                        } else if let Some(name) = p.field(b"name") {
                            let value = p
                                .field(b"value")
                                .map_or(Value::Unknown, |v| self.value(v, src));
                            values.insert(name.text_str(src).to_owned(), value);
                        }
                    }
                }
                self.scopes.push(Scope {
                    end: n.end(),
                    block,
                    values,
                });
            }
            b"assignment" | b"operator_assignment" => {
                let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) else {
                    return;
                };
                let multiple = left.ty() == b"left_assignment_list";
                let lhs = if multiple {
                    left.children()
                } else {
                    vec![left]
                };
                let rhs = if multiple {
                    right.children()
                } else {
                    vec![right]
                };
                let initialize = n.ty() == b"operator_assignment"
                    && n.field(b"operator")
                        .is_some_and(|op| op.text(src) == b"||=");
                let exact = n.ty() == b"assignment"
                    && (!multiple
                        || matches!(right.ty(), b"right_assignment_list" | b"array")
                            && lhs.len() == rhs.len());
                let mut targets = Vec::new();
                for (i, l) in lhs.into_iter().enumerate() {
                    if matches!(l.ty(), b"identifier" | b"constant" | b"instance_variable") {
                        targets.push((
                            l.text_str(src).to_owned(),
                            if initialize {
                                // A known prior non-client cannot become a client
                                // just because a fallback constructor is present.
                                match self.lookup(l, src) {
                                    Some(Value::Client) => Value::Client,
                                    Some(_) => Value::Unknown,
                                    None if self.client(right, src) => Value::Client,
                                    None => Value::Unknown,
                                }
                            } else if exact {
                                self.value(rhs[i], src)
                            } else {
                                Value::Unknown
                            },
                        ));
                    }
                }
                if !targets.is_empty() {
                    self.pending.push(Assignment {
                        end: n.end(),
                        targets,
                    });
                }
            }
            _ => {}
        }
    }

    fn lookup(&self, n: Node, src: &[u8]) -> Option<&Value> {
        let name = n.text_str(src);
        for scope in self.scopes.iter().rev() {
            if let Some(value) = scope.values.get(name) {
                return Some(value);
            }
            if !scope.block && n.ty() != b"constant" {
                break;
            }
        }
        None
    }

    fn value(&self, n: Node, src: &[u8]) -> Value {
        if self.client(n, src) {
            return Value::Client;
        }
        // Only propagate complete literal bindings. Partial paths can be
        // useful at a request site, but cannot safely seed another value.
        self.path(n, src, true).map_or(Value::Unknown, Value::Text)
    }

    fn client(&self, mut n: Node, src: &[u8]) -> bool {
        while n.ty() == b"call" {
            if session(n, src) {
                return n.field(b"block").is_none();
            }
            let (Some(method), Some(receiver)) = (n.field(b"method"), n.field(b"receiver")) else {
                return false;
            };
            if receiver.ty() == b"self" && n.field(b"arguments").is_none() {
                return client_name(method.text_str(src));
            }
            // Only follow client-preserving operations to a recognized
            // receiver. A result of get or fetch is not another client.
            match method.text(src) {
                b"new" if matches!(receiver.ty(), b"constant" | b"scope_resolution") => {}
                b"persistent" | b"headers" | b"timeout" | b"follow" | b"auth" | b"basic_auth"
                | b"cookies" | b"via" | b"accept" | b"use"
                    if n.field(b"block").is_none() => {}
                _ => return false,
            }
            n = receiver;
        }
        if !matches!(
            n.ty(),
            b"identifier" | b"constant" | b"scope_resolution" | b"instance_variable"
        ) {
            return false;
        }
        self.lookup(n, src).map_or_else(
            || client_name(n.text_str(src).trim_start_matches("::")),
            |v| matches!(v, Value::Client),
        )
    }

    pub(super) fn request(&self, call: Node, src: &[u8]) -> Option<(&'static str, Node)> {
        let method = match call.field(b"method")?.text(src) {
            b"fetch" | b"get" | b"get_response" => "GET",
            b"post" => "POST",
            b"put" => "PUT",
            b"patch" => "PATCH",
            b"delete" => "DELETE",
            b"head" => "HEAD",
            _ => return None,
        };
        if !self.client(call.field(b"receiver")?, src) {
            return None;
        }
        let arg = call
            .field(b"arguments")?
            .children()
            .into_iter()
            .find(|c| c.ty() != b"comment")?;
        Some((method, arg))
    }

    pub(super) fn request_path(&self, arg: Node, src: &[u8]) -> Option<String> {
        let path = self.path(arg, src, false)?;
        (path.starts_with('/') || path.starts_with("http://") || path.starts_with("https://"))
            .then_some(path)
    }

    // Peel only transparent wrappers. In particular, a nested key lookup
    // cannot supply a literal from its argument list.
    fn path(&self, n: Node, src: &[u8], binding: bool) -> Option<String> {
        let mut parts = vec![n];
        let mut path = String::new();
        while let Some(part) = parts.pop() {
            // Bound propagation through repeated concatenations of aliases.
            if path.len() > 8192 {
                return None;
            }
            match part.ty() {
                b"binary" if part.field(b"operator")?.text(src) == b"+" => {
                    parts.push(part.field(b"right")?);
                    parts.push(part.field(b"left")?);
                    continue;
                }
                b"parenthesized_statements" => {
                    let mut inner = part.children().into_iter().filter(|c| c.ty() != b"comment");
                    let expr = inner.next()?;
                    if inner.next().is_some() {
                        return None;
                    }
                    parts.push(expr);
                    continue;
                }
                b"chained_string" => {
                    parts.extend(
                        part.children()
                            .into_iter()
                            .rev()
                            .filter(|c| c.ty() != b"comment"),
                    );
                    continue;
                }
                b"call" => {
                    let method = part.field(b"method")?.text(src);
                    let receiver = part.field(b"receiver");
                    if method == b"join" && receiver.is_some_and(|r| r.ty() == b"array") {
                        join_array(part, receiver?, src, &mut path)?;
                        continue;
                    }
                    if method == b"freeze" && part.field(b"arguments").is_none() {
                        parts.push(receiver?);
                        continue;
                    }
                    if method == b"URI" && receiver.is_none()
                        || method == b"parse"
                            && receiver.is_some_and(|r| matches!(r.text(src), b"URI" | b"::URI"))
                    {
                        parts.push(*part.field(b"arguments")?.children().first()?);
                        continue;
                    }
                }
                b"identifier" | b"instance_variable" | b"constant" => {
                    if let Some(Value::Text(value)) = self.lookup(part, src) {
                        path.push_str(value);
                        continue;
                    }
                }
                b"string" => {
                    if let Some(value) = plain(part, src) {
                        path.push_str(&value);
                        continue;
                    }
                    if binding {
                        return None;
                    }
                    for child in part.children() {
                        match child.ty() {
                            b"string_content" => path.push_str(child.text_str(src)),
                            b"interpolation" if path.is_empty() => {}
                            b"interpolation" if path.contains('?') => {
                                path.truncate(path.find('?')?);
                                break;
                            }
                            b"interpolation"
                                if child.children().iter().all(|v| {
                                    matches!(v.ty(), b"identifier" | b"instance_variable")
                                }) =>
                            {
                                path.push_str(child.text_str(src))
                            }
                            _ => break,
                        }
                    }
                    continue;
                }
                _ => {}
            }
            if binding {
                return None;
            }
            if !path.is_empty() {
                break;
            }
        }
        (!path.is_empty() && path.len() <= 8192).then_some(path)
    }
}

// Accept only a literal array and an optional literal separator. A
// dynamic item cannot be dropped without inventing a different URL.
fn join_array(call: Node, array: Node, src: &[u8], path: &mut String) -> Option<()> {
    if call.field(b"block").is_some() {
        return None;
    }
    let mut args = call
        .field(b"arguments")
        .into_iter()
        .flat_map(|n| n.children())
        .filter(|c| c.ty() != b"comment");
    let separator = match args.next() {
        Some(arg) => plain(arg, src)?,
        None => "".into(),
    };
    if args.next().is_some() {
        return None;
    }
    for (i, item) in array
        .children()
        .into_iter()
        .filter(|c| c.ty() != b"comment")
        .enumerate()
    {
        let value = plain(item, src)?;
        let sep = if i == 0 { "" } else { separator.as_ref() };
        if path.len() + sep.len() + value.len() > 8192 {
            return None;
        }
        path.push_str(sep);
        path.push_str(&value);
    }
    Some(())
}
