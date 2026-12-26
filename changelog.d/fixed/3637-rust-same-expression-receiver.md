Rust method calls on a value built in the same expression now link to the
method in the full profile: `Self {}.bar()` and `Self::new().bar()` inside an
`impl`, `(&Baz::new()).bar()` through a reference or parentheses, and
`Item::make().only_item()` through any associated function whose declared
return type names a type, also one imported only where that function is
declared. A call whose return type cannot be determined gets no edge, and a
call made inside a nested function item is no longer also attributed to the
enclosing function.
