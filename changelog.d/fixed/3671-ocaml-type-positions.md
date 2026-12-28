OCaml type impact no longer lists functions just because a parameter,
local value or operand shares a type's name. Annotations still link to
the declared type through parenthesized modules, aliases, paired
interfaces and plain module includes across files.
A nested type like `Other.Hidden.t` stays distinct from `Other.t`.
Interface annotations respect earlier local module declarations. Types
inside a module type no longer shadow the enclosing module’s own types.
Repeated qualified annotations resolve in their own scopes. Grouping a
lambda preserves its parameter types. Qualified annotations can refer to
types in individual members of a recursive module group and respect
`open` and `include` inside each member. A later include that lacks a type
or child module preserves that name from an earlier include. Inline
structures export their types and nested modules in the same order.
Named and derived signatures preserve links to exported types, including
explicit functor results and types brought into scope by including a
functor application. Functor parameters shadow outer modules while their
result and body are read. Hidden types stay private. Annotations in
the case patterns of a binding’s `function` expression count as parameter
types. OCaml now advertises return-type relations. Its revision
refreshes cached relations.
