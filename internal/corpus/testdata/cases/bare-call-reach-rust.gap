`fetch()` in Caller.go is a bare call, and in Rust a bare call never
reaches a method: a method needs `self.`, `Self::` or a type path. The
bare-name scan also collects `Type::name()` paths, so the resolver leaves
Rust names bound by name and links the call to Service.fetch. Correct
output would show no edge from Caller.go to Service.fetch.

check: shows CALLS Rust:unrelated.rs:method:Caller.go -> Rust:unrelated.rs:method:Service.fetch
