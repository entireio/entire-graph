The Rust engine now parses Rattle (`.rt`) and distinguishes contract,
ghost and proof references from runtime calls. Imports and calls resolve
through explicit Rattle module paths while preserving original source
locations. All profiles report embedded AnTT syntax errors.
Generic parameters shadow outer definitions in contracts and proofs.
Contract text cannot introduce runtime type dependencies.
Text impact limits apply to each specification section.
