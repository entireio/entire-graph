//! Ruby fetch also reads environment variables, hashes and caches.
//! Check the receiver of this call before considering its first argument.
use super::{literals::plain, HashMap, Node};

#[derive(Default)]
pub(super) struct Bindings {
    scopes: Vec<Scope>,
}

struct Scope {
    end: usize,
    block: bool,
    clients: HashMap<String, bool>,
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
            | "requests"
            | "httpx"
            | "axios"
    ) || name.ends_with("HttpClient")
        || name.ends_with("HTTPClient")
        || name.ends_with("ApiClient")
}

impl Bindings {
    pub(super) fn enter(&mut self, n: Node, src: &[u8]) {
        while self
            .scopes
            .last()
            .is_some_and(|scope| scope.end <= n.start())
        {
            self.scopes.pop();
        }
        match n.ty() {
            b"method" | b"singleton_method" | b"class" | b"module" | b"program" | b"block"
            | b"do_block" | b"lambda" => {
                let block = matches!(n.ty(), b"block" | b"do_block" | b"lambda");
                let mut clients = HashMap::new();
                if let Some(params) = n.field(b"parameters") {
                    for p in params.children() {
                        if p.ty() == b"identifier" && block {
                            clients.insert(p.text_str(src).to_owned(), false);
                        }
                        if let (Some(name), Some(value)) = (p.field(b"name"), p.field(b"value")) {
                            clients.insert(name.text_str(src).to_owned(), self.client(value, src));
                        }
                    }
                }
                self.scopes.push(Scope {
                    end: n.end(),
                    block,
                    clients,
                });
            }
            b"assignment" | b"operator_assignment" => {
                if let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) {
                    if matches!(
                        left.ty(),
                        b"identifier" | b"instance_variable" | b"constant"
                    ) {
                        let client = self.client(right, src);
                        if let Some(scope) = self.scopes.last_mut() {
                            scope.clients.insert(left.text_str(src).to_owned(), client);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn client(&self, mut n: Node, src: &[u8]) -> bool {
        if n.ty() == b"call" {
            let Some(method) = n.field(b"method") else {
                return false;
            };
            if method.text(src) != b"new" {
                return false;
            }
            let Some(class) = n.field(b"receiver") else {
                return false;
            };
            n = class;
        }
        if !matches!(
            n.ty(),
            b"identifier" | b"constant" | b"scope_resolution" | b"instance_variable"
        ) {
            return false;
        }
        let name = n.text_str(src);
        for scope in self.scopes.iter().rev() {
            if let Some(value) = scope.clients.get(name) {
                return *value;
            }
            if !scope.block {
                break;
            }
        }
        client_name(name.trim_start_matches("::"))
    }

    pub(super) fn request<'a>(&self, call: Node, src: &'a [u8]) -> Option<(&'static str, &'a str)> {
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
        Some((method, path(arg, src)?))
    }
}

// A base address or a trailing parameter can be dynamic. Never walk
// through an arbitrary nested call to borrow a path from its arguments.
fn path(mut n: Node, src: &[u8]) -> Option<&str> {
    if n.ty() == b"call"
        && n.field(b"method")?.text(src) == b"URI"
        && n.field(b"receiver").is_none()
    {
        n = *n.field(b"arguments")?.children().first()?;
    }
    let mut parts = vec![n];
    while let Some(part) = parts.pop() {
        if part.ty() == b"binary" && part.field(b"operator")?.text(src) == b"+" {
            parts.push(part.field(b"right")?);
            parts.push(part.field(b"left")?);
        } else if let Some(value) = plain(part, src) {
            if value.starts_with('/')
                || value.starts_with("http://")
                || value.starts_with("https://")
            {
                return Some(value);
            }
        }
    }
    None
}
