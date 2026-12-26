Rust method calls on a value built in the same expression now link to the
method in the full profile: `Self {}.bar()` and `Self::new().bar()` inside an
`impl`, `(&Baz::new()).bar()` through a reference or parentheses, and
`Item::make().only_item()` through any associated function whose declared
return type names a type, also one imported only where that function is
declared, through a reference, `Box`, `Rc`, `Arc` or `Pin`, through the type an
`impl` declares for `Self::Output`, and through `?`, `.unwrap()` or
`.expect(..)` on a declared `Result` or `Option`. A receiver or return type
written as a path, such as `b::Dup::make().go()`, `-> b::Dup` or
`other_crate::Widget::new()` for another package of the repository, resolves
through the whole path, and a type declared in a block shadows an outer one.
A value bound with `let` takes the type the chained call binds. A call on a
type of a crate the repository does not declare, on a type parameter, on a
`Result` or `Option` that is not unwrapped, or on a built-in return type such
as `()` or the future of an `async fn` gets no edge instead of binding a
repository type by name; a call whose type cannot be told, such as
`impl Trait`, is resolved as before. Call chains in the arguments of
`stringify!` and other standard macros that do not evaluate them, of the
repository's own `macro_rules!` macros and of `macro_rules!` bodies no longer
give edges, and a call inside a nested function item is no longer also
attributed to the enclosing function.
The Rust identity revision rises to 2, so caches built before this change are
not served for Rust files.
