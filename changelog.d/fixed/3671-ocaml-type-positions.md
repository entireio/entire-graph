OCaml type impact no longer lists functions just because a parameter,
local value or operand shares a type's name. Annotations still link to
the declared type through module aliases and paired interfaces. A nested
interface type like `Other.Hidden.t` stays distinct from `Other.t`.
Interface annotations respect earlier local module declarations.
OCaml now advertises return-type relations. Its revision refreshes cached
relations.
