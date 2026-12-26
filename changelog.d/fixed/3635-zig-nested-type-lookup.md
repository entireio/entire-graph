Zig: a nested type name now binds from the innermost enclosing container,
function or test outwards, so two structs that each declare a nested `Inner`
keep their `Inner.init()` calls and `Inner` type relations apart, and a type
declared only in an unrelated container is no longer bound from outside it.
