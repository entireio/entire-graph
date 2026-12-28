Scala calls now follow the declared receiver type in scope when a namesake
elsewhere defines the requested method. Qualified names and block imports
are resolved where the type is written. Calls on newly constructed objects
retain the package qualifier in expressions such as `new b.Product().run()`.
A field selector or an inner binding no longer borrows an outer local’s type.
Calls in Scala scripts follow the package and imports visible where the
receiver type is written. Calls on a factory result use the return type
visible to the factory, including abstract methods and parameterized results.
The fast profile retains local constructor calls in top-level functions.
Generic locals keep the imports visible at their declarations. Calls on a
companion object use its methods even when the class has the same name.
The Scala identity revision advances to invalidate cached call, constructor
and signature edges.
