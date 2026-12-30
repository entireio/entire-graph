The graph records more functions that are used as values without being called:
JSX attributes such as `onClick={save}`, Vue and Svelte template attributes,
the branches of `?:`, `||` and `&&`, destructuring defaults and `this.method`
in JavaScript and TypeScript; `callback or default`, conditional expressions
and `self.method` in Python; `Type::method` and `this::method` in Java; method
groups in C#; and function items in Rust. Each is an `X-ENTIRE:REFERENCES`
edge, recorded only when the name means one function of the repository.

`neighbors` counts these uses below the callers and lists them in JSON as
`value_references`, so a function that is only passed on no longer looks
unused. `neighbors` and `impact` say when the fast profile does not read them
for the language (`W_VALUE_REFERENCES_NOT_READ` in JSON).
