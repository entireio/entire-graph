example/src/lib.rs only depends on serde_json and uses serde_json::Value, but
handler gets a CALLS edge to Value.from_str in the unrelated server crate.
That edge crosses a crate boundary the manifests do not allow and should not
exist.

check: shows CALLS Rust:example/src/lib.rs:function:handler -> Rust:server/src/lib.rs:method:Value.from_str
