In a.js the callbacks `function (value) { value(1); }` and `(config) =>
config(1)` call their own parameters. The output nonetheless records
`file:a.js -> b.js:value` and `file:a.js -> c.js:config`. a.js imports neither
file, and the callee names are shadowed locals. These CALLS edges should not
exist.
