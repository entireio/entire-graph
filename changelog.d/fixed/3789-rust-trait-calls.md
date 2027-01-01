Graph now finds Rust calls through traits. A method call on a `dyn Trait`,
`impl Trait` or bounded type parameter links to the trait's method and, for
up to eight, its implementations. This covers parameters, fields, elements,
call results, `self` inside the trait, and paths such as `T::make()` and
`Trait::load(x)`. Default and supertrait methods are found too. An `impl` in
another file than its type now belongs to the type its path names, so a type
of the same name elsewhere no longer hides calls on `self` or takes its
methods. A call on a type parameter no longer links to a type that has the
parameter's name. A function now links to the functions declared inside it
that it calls. Both Rust engines carry type arguments through supertraits,
check the wrapped parameter's own `?Sized` bound and distinguish trait
objects with different auto traits. Method selection checks the receiver's
type arguments and local trait bounds, including traits named `Send` or
`Sync`. It distinguishes nested collection types, uses declared type
defaults and keeps a unique method when only an external bound is
unknown. Trait-qualified calls use the receiver's specialization too.
Dependent defaults, primitive field arguments, collection and blanket
implementations now participate in these checks. Const arguments keep
their positions, primitive fields and results keep their trait methods,
and each parameter keeps its own `?Sized` allowance. Intersected bounds
must hold on the same receiver. Equivalent const literals and imported
type names now select the same methods as their explicit counterparts.
Qualified calls match the named trait and the pointer layers around `Self`.
Standard type reexports keep their methods across module paths.
Union declarations now own their methods. Structs, enums and unions use
their declared generic defaults. A qualified call filters implementations
by the receiver's bounds before counting them.
Method selection distinguishes grouped types from tuples and checks
the number, order and types of tuple elements.
Method calls distinguish array lengths, slices, reference kinds and
wrapper arguments. Nested functions mark their direct recursive calls.
Scoped recursive calls retain their targets despite namesakes. Trait methods
use the complete argument and smart pointer types, including const bounds.
Dot calls skip associated functions without a receiver, including defaults
on smart pointers. Qualified calls retain the named trait and pointer type.
Methods in conditional items need a self parameter for dot calls.
Trait arguments and receiver types must agree on each implementation
parameter. A macro in a return type no longer hides a method.
Trait calls respect default arguments and repeated nested parameters.
A unique implementation remains visible with an external trait bound.
Nested type defaults and defaults referring to Self select the same
implementations as their explicit spellings.
Self in a caller’s trait arguments refers to its enclosing type, so calls
no longer select an implementation for the wrong argument.
The Rust identity revision increases to invalidate stale cached calls
and owners.
