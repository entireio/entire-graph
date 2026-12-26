Rust method calls on a value built in the same expression now link to the
method in the full profile: `Self {}.bar()` and `Self::new().bar()` inside an
`impl`, `(&Baz::new()).bar()` through a reference or parentheses, and
`Item::make().only_item()` through any associated function whose declared
return type names a type, also one imported only where that function is
declared. A receiver or return type written as a path, such as
`b::Dup::make().go()` or `-> b::Dup`, resolves through the whole path, and a
type declared in a block shadows an outer one; when more than one type of that
name remains possible, the call gets no edge instead of binding the first by
name. Call chains inside a macro are read only in the arguments of standard
macros that evaluate them, such as `println!` and `assert_eq!`; tokens of
`stringify!`, of custom macros and of `macro_rules!` bodies no longer give
edges. A call whose type cannot be determined, such as `impl Trait`,
`Self::Output`, a type parameter or the future of an `async fn`, gets no edge,
and such a call inside a nested function item is no longer also attributed to
the enclosing function.
